//! 编译期类型检查：把能在编译期证明的类型错误提前报出来。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::lang::diagnostic::{self, code};
use crate::lang::types::{
    bind_value, check_value, parse_single_type, parse_single_type_in, parse_type_in,
    parse_type_with_structs, substitute, Type, TypeBindings,
};
use crate::runtime::core::inputs::{parse_param_spec, split_once_top_level, ParamSpec};
use crate::runtime::core::model::{BuildDic, BuildWarning, DicClass};

use crate::runtime::core::value::struct_schema::{coerce_text_leaf, record_fields};
use crate::runtime::core::value::Value;

#[derive(Clone, PartialEq)]
struct Sig {
    params: ParamSpec,
    ret: Option<Type>,
    type_params: Vec<String>,
}

/// 同包其它成员文件的类方法签名（参数规则 + 返回类型原文），
/// 供每个文件单独做预编译类型检查时解析 `类名.方法` 调用。
#[derive(Clone, Default)]
pub(crate) struct ExtraClassSig {
    pub param_rule: String,
    pub ret: Option<String>,
    pub type_params: Vec<String>,
}

/// 类方法全名 `类名.方法` → 签名。
pub(crate) type ExtraClassSigs = HashMap<String, ExtraClassSig>;

/// 扫描源码里的类方法头，补入同包签名表（只收第一个定义，与包合并保留先出现者一致）。
pub(crate) fn scan_class_sigs_from_lines(lines: &[String], out: &mut ExtraClassSigs) {
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    for (i, raw) in lines.iter().enumerate() {
        if in_text_box.get(i).copied().unwrap_or(false) {
            continue;
        }
        let Some(head) = crate::lang::syntax::parse_entry_head(raw) else {
            continue;
        };
        if head.class.is_empty() || !matches!(head.category.as_str(), "函数" | "公开函数") {
            continue;
        }
        let (name, type_params) = crate::lang::syntax::split_type_params(&head.name);
        if name.is_empty() {
            continue;
        }
        let key = format!("{}.{}", head.class, name);
        if out.contains_key(&key) {
            continue;
        }
        let (_, ret_raw) = crate::lang::syntax::split_return_annotation(raw.trim());
        out.insert(
            key,
            ExtraClassSig {
                param_rule: head.param,
                ret: ret_raw.filter(|s| !s.trim().is_empty()),
                type_params,
            },
        );
    }
}

/// 已知的具名结构体：结构体名 + 字段类型。
#[derive(Clone, PartialEq)]
struct StructRef {
    name: String,
    fields: Vec<(String, Type)>,
}

impl StructRef {
    fn label(&self) -> String {
        if self.name.is_empty() {
            "结构体".to_string()
        } else {
            format!("结构体「{}」", self.name)
        }
    }
}

/// 单个变量的候选结构类型：出现多种或无法确定类型时不报错，避免误报。
#[derive(Default)]
struct StructCand {
    types: Vec<StructRef>,
    unknown: bool,
}

impl StructCand {
    fn add(&mut self, sr: StructRef) {
        if !self.types.contains(&sr) {
            self.types.push(sr);
        }
    }

    fn poison(&mut self) {
        self.unknown = true;
    }
}

#[derive(Clone, Copy)]
enum WriteMode {
    Set,
    Append,
    Delete,
}

struct Checker<'a> {
    file: &'a str,
    lines: &'a [String],
    sigs: HashMap<String, Option<Sig>>,
    classes: &'a HashMap<String, Arc<DicClass>>,
    extra_class_sigs: &'a ExtraClassSigs,
    structs: &'a HashMap<String, Vec<(String, Type)>>,
    struct_types: HashMap<String, Type>,
    seen: HashSet<(String, i64, String)>,
    out: Vec<BuildWarning>,
}

/// 编译期类型检查上下文：聚合全部只读输入，`warnings` 作为输出单独传递。
pub(crate) struct TypeCheckCtx<'a> {
    pub funcs: &'a HashMap<String, Vec<Arc<BuildDic>>>,
    pub entries: &'a [Arc<BuildDic>],
    pub classes: &'a HashMap<String, Arc<DicClass>>,
    pub structs: &'a HashMap<String, Vec<(String, Type)>>,
    pub dic_path: &'a str,
    pub lines: &'a [String],
    pub extra_class_sigs: &'a ExtraClassSigs,
}

/// 编译期类型检查入口；`funcs` 是 `chajian_text`，`entries` 是普通触发词词条。
pub fn check_build(
    funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    entries: &[Arc<BuildDic>],
    classes: &HashMap<String, Arc<DicClass>>,
    structs: &HashMap<String, Vec<(String, Type)>>,
    dic_path: &str,
    lines: &[String],
    warnings: &mut Vec<BuildWarning>,
) {
    let extra = ExtraClassSigs::new();
    check_build_with_class_sigs(
        &TypeCheckCtx {
            funcs,
            entries,
            classes,
            structs,
            dic_path,
            lines,
            extra_class_sigs: &extra,
        },
        warnings,
    );
}

/// 带同包类方法签名表的编译期类型检查（库内多文件分别编译时补齐兄弟文件的方法签名）。
pub(crate) fn check_build_with_class_sigs(
    ctx: &TypeCheckCtx<'_>,
    warnings: &mut Vec<BuildWarning>,
) {
    let TypeCheckCtx {
        funcs,
        entries,
        classes,
        structs,
        dic_path,
        lines,
        extra_class_sigs,
    } = ctx;
    // 解构自 `&TypeCheckCtx`，字段是双重引用，这里剥掉一层。
    let (funcs, entries, classes, structs, dic_path, lines, extra_class_sigs) = (
        *funcs,
        *entries,
        *classes,
        *structs,
        *dic_path,
        *lines,
        *extra_class_sigs,
    );
    let sigs = build_sigs(funcs);
    let struct_types = structs
        .iter()
        .map(|(name, fields)| (name.clone(), Type::Record(fields.clone())))
        .collect();
    let mut checker = Checker {
        file: dic_path,
        lines,
        sigs,
        classes,
        extra_class_sigs,
        structs,
        struct_types,
        seen: HashSet::new(),
        out: Vec::new(),
    };
    let mut checked: HashSet<usize> = HashSet::new();
    for e in entries {
        checker.check_entry(e, None, &mut checked);
    }
    for list in funcs.values() {
        for e in list {
            checker.check_entry(e, None, &mut checked);
        }
    }
    for (cname, c) in classes {
        for list in c.dic_funcs.values() {
            for e in list {
                checker.check_entry(e, Some(cname), &mut checked);
            }
        }
    }
    warnings.extend(checker.out);
}

fn build_sigs(funcs: &HashMap<String, Vec<Arc<BuildDic>>>) -> HashMap<String, Option<Sig>> {
    let mut out: HashMap<String, Option<Sig>> = HashMap::new();
    for cat in ["函数", "公开函数", "静态函数"] {
        let Some(list) = funcs.get(cat) else {
            continue;
        };
        for f in list {
            if f.trigger.is_empty() {
                continue;
            }
            let sig = Sig {
                params: parse_param_spec(&f.param_rule),
                ret: f.ret_type.clone(),
                type_params: f.type_params.clone(),
            };
            match out.get(&f.trigger) {
                None => {
                    out.insert(f.trigger.clone(), Some(sig));
                }
                Some(Some(existing)) if *existing == sig => {}
                Some(_) => {
                    // 同名多份不同签名：运行期解析可能落到任意一份，静态检查跳过。
                    out.insert(f.trigger.clone(), None);
                }
            }
        }
    }
    out
}

/// 按命名 / 位置规则把调用实参分配到形参槽位。
fn assign_args(params: &ParamSpec, args: &[String]) -> Vec<Option<String>> {
    let mut assigned: Vec<Option<String>> = vec![None; params.names.len()];
    let mut next = 0usize;
    for arg in args {
        let mut named = false;
        if let Some((lhs, rhs)) = split_once_top_level(arg, ':') {
            if let Some(idx) = params.names.iter().position(|p| p.name == lhs.trim()) {
                assigned[idx] = Some(rhs.trim().to_string());
                named = true;
            }
        }
        if named {
            continue;
        }
        while next < assigned.len() && assigned[next].is_some() {
            next += 1;
        }
        if next < assigned.len() {
            assigned[next] = Some(arg.clone());
            next += 1;
        }
    }
    assigned
}

impl Checker<'_> {
    fn check_entry(
        &mut self,
        e: &Arc<BuildDic>,
        class: Option<&str>,
        checked: &mut HashSet<usize>,
    ) {
        if e.source_path.as_ref() != self.file {
            return;
        }
        let key = Arc::as_ptr(e) as usize;
        if !checked.insert(key) {
            return;
        }
        let in_text_box =
            crate::lang::parser::shared::text_box_body_mask(e.text.iter().map(String::as_str));
        for (i, raw) in e.text.iter().enumerate() {
            if in_text_box.get(i).copied().unwrap_or(false) {
                continue;
            }
            let line = e.line_nums.get(i).copied().unwrap_or(e.trigger_line);
            self.check_typed_decl(raw, line, class);
            self.check_calls(raw, line);
        }
        self.check_binding_flow(e);
        self.check_struct_writes(e);
        self.check_returns(e);
    }

    /// 查找调用签名：同文件 / 平铺引入的裸名，或 `模块.函数` / `类名.方法` 的跨库成员签名。
    fn sig_for(&self, name: &str) -> Option<Sig> {
        match self.sigs.get(name) {
            Some(Some(sig)) => Some(sig.clone()),
            Some(None) => None,
            None if name.contains('.') => member_sig(self.classes, name).or_else(|| {
                let raw = self.extra_class_sigs.get(name)?;
                let ret = raw.ret.as_deref().and_then(|r| {
                    parse_type_in(r, &raw.type_params)
                        .ok()
                        .or_else(|| parse_type_with_structs(r, &self.struct_types).ok())
                });
                Some(Sig {
                    params: parse_param_spec(&raw.param_rule),
                    ret,
                    type_params: raw.type_params.clone(),
                })
            }),
            None => None,
        }
    }

    /// T-G5 保守绑定类型表：类型化声明记录类型，后续可证明的字面量写入 / 实参 / 返回报 NEB0051。
    fn check_binding_flow(&mut self, e: &Arc<BuildDic>) {
        let mut types: HashMap<String, Type> = HashMap::new();
        // 由右值结构体 / JSON 对象推断出的变量类型（未写类型标注）；重新赋值时随右值更新或清除。
        let mut inferred: HashSet<String> = HashSet::new();
        let spec = parse_param_spec(&e.param_rule);
        for p in spec.names.iter().chain(spec.rest.iter()) {
            let Some(raw) = p.ty.as_deref() else {
                continue;
            };
            if let Ok(ty) = parse_single_type_in(raw, &e.type_params) {
                if !has_type_var(&ty) {
                    types.insert(p.name.clone(), ty);
                }
            }
        }
        let ret_ty = e.ret_type.clone();
        let in_text_box =
            crate::lang::parser::shared::text_box_body_mask(e.text.iter().map(String::as_str));
        for (i, raw) in e.text.iter().enumerate() {
            if in_text_box.get(i).copied().unwrap_or(false) {
                continue;
            }
            let line = e.line_nums.get(i).copied().unwrap_or(e.trigger_line);
            let t = raw.trim();
            if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
                continue;
            }
            let mut assign_key: Option<String> = None;
            if let Some(a) = crate::lang::syntax::lex_assign(t) {
                let key = a.key.trim();
                if !a.key.contains(',')
                    && plain_ident(key)
                    && !key.starts_with(['*', '.'])
                    && a.op != crate::lang::syntax::AssignOp::RawText
                {
                    assign_key = Some(key.to_string());
                    if a.decl != crate::lang::syntax::Decl::None
                        && a.op == crate::lang::syntax::AssignOp::Value
                    {
                        // 声明式写入：带类型标注记录声明类型；无标注 / `任意` 建立无约束新绑定。
                        let declared = a.ty.as_deref().and_then(|raw_ty| {
                            parse_single_type(raw_ty)
                                .ok()
                                .filter(|ty| !matches!(ty, Type::Any) && !has_type_var(ty))
                        });
                        inferred.remove(key);
                        match declared {
                            Some(ty) => {
                                types.insert(key.to_string(), ty);
                            }
                            None => {
                                types.remove(key);
                                if let Some(ty) = self.infer_value_type(&a.value, &types) {
                                    types.insert(key.to_string(), ty);
                                    inferred.insert(key.to_string());
                                }
                            }
                        }
                    } else if a.op == crate::lang::syntax::AssignOp::Value {
                        // 结构化右值（`@结构体` / `@{}` / `[]`）不是标量文本，不按标量字面量校验。
                        let structured = self.infer_value_type(&a.value, &types);
                        // 隐式写入：已知类型绑定的静态字面量写入按声明类型校验；
                        // 由 JSON解析 推断的动态 JSON 变量允许改写成普通文本。
                        if let Some(ty) = types.get(key).cloned() {
                            if structured.is_none() {
                                if let Some(text) = static_text(&a.value) {
                                    let inferred_json =
                                        inferred.contains(key) && matches!(ty, Type::Json);
                                    if !inferred_json {
                                        if let Err(err) = check_static(&text, &ty) {
                                            self.warn(
                                                code_for_error(&err),
                                                line,
                                                format!(
                                                    "变量「{}」类型标注不符：{}；实际值「{}」",
                                                    key,
                                                    err,
                                                    truncate(&text, 30)
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        // 未声明类型的变量首次写入可确定的结构化右值时记录推断类型；
                        // 推断类型变量重新赋值后按新右值刷新，无法确定时清除，避免陈旧误报。
                        if !types.contains_key(key) {
                            if let Some(ty) = structured {
                                types.insert(key.to_string(), ty);
                                inferred.insert(key.to_string());
                            }
                        } else if inferred.contains(key) {
                            match structured {
                                Some(ty) => {
                                    types.insert(key.to_string(), ty);
                                }
                                None => {
                                    types.remove(key);
                                    inferred.remove(key);
                                }
                            }
                        }
                    }
                }
            }
            // 返回已知类型变量：返回类型与变量声明类型可证明不兼容时报告。
            if let Some(rest) = t.strip_prefix("返回") {
                if rest.chars().next().is_some_and(char::is_whitespace) {
                    if let (Some(ty), Some(var)) = (&ret_ty, exact_var_ref(rest.trim())) {
                        if let Some(var_ty) = types.get(var) {
                            if let Some(reason) = provably_incompatible(ty, var_ty) {
                                self.warn(
                                    code::TYPE_MISMATCH,
                                    line,
                                    format!(
                                        "函数「{}」返回类型不符：变量「{}」声明为 {}，函数返回 {}：{}",
                                        e.trigger,
                                        var,
                                        var_ty.display(),
                                        ty.display(),
                                        reason
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            if !t.contains('$') {
                continue;
            }
            for (start, end) in crate::runtime::exec::interp::func_spans(t) {
                if start >= end || end > t.len() {
                    continue;
                }
                let args = crate::runtime::exec::interp::split_with_escape(&t[start..end]);
                let Some(name) = args
                    .first()
                    .map(|s| s.trim().trim_start_matches(['!', '?']))
                else {
                    continue;
                };
                if name.is_empty() || name.starts_with('@') {
                    continue;
                }
                if name.contains(['%', '$']) || !dotted_plain(name) {
                    continue;
                }
                let Some(sig) = self.sig_for(name) else {
                    continue;
                };
                let assigned = assign_args(&sig.params, &args[1..]);
                for (idx, p) in sig.params.names.iter().enumerate() {
                    let Some(raw_ty) = p.ty.as_deref() else {
                        continue;
                    };
                    let Ok(param_ty) = parse_single_type_in(raw_ty, &sig.type_params) else {
                        continue;
                    };
                    let Some(arg) = assigned.get(idx).and_then(|a| a.as_deref()) else {
                        continue;
                    };
                    let Some(var) = exact_var_ref(arg.trim()) else {
                        continue;
                    };
                    if Some(var) == assign_key.as_deref() {
                        continue;
                    }
                    let Some(var_ty) = types.get(var) else {
                        continue;
                    };
                    if let Some(reason) = provably_incompatible(&param_ty, var_ty) {
                        self.warn(
                            code::TYPE_MISMATCH,
                            line,
                            format!(
                                "调用「{}」参数「{}」类型不符：变量「{}」声明为 {}，参数期望 {}：{}",
                                name,
                                p.name,
                                var,
                                var_ty.display(),
                                param_ty.display(),
                                reason
                            ),
                        );
                    }
                }
            }
        }
    }

    /// 从未声明类型的右值推断结构化类型：`@结构体` / `@结构体{…}` / 展开后的匿名对象 `{}`、数组 `[]`。
    fn infer_value_type(&self, raw: &str, types: &HashMap<String, Type>) -> Option<Type> {
        let v = raw.trim();
        if v == "{}" {
            return Some(Type::Map(Box::new(Type::Text), Box::new(Type::Any)));
        }
        if v == "[]" {
            return Some(Type::List(Box::new(Type::Any)));
        }
        let rest = match v.strip_prefix('@') {
            Some(rest) => rest,
            None => return self.infer_call_value_type(v, types),
        };
        if rest.starts_with('{') {
            return Some(Type::Map(Box::new(Type::Text), Box::new(Type::Any)));
        }
        if rest.starts_with('[') {
            return Some(Type::List(Box::new(Type::Any)));
        }
        let name = read_ident(rest);
        if name.is_empty() {
            return None;
        }
        Some(
            self.struct_types
                .get(name)
                .cloned()
                .unwrap_or_else(|| Type::Map(Box::new(Type::Text), Box::new(Type::Any))),
        )
    }

    /// 从整段函数调用右值推断结果类型：`$读配置 文件$`（不带节点）返回 JSON 对象；
    /// `$JSON设置/追加/删` 沿用首参数容器的类型（映射或列表），输入类型未知时不推断。
    /// 带节点的读配置返回文本，其余调用无法静态确定。
    fn infer_call_value_type(&self, raw: &str, types: &HashMap<String, Type>) -> Option<Type> {
        let args = crate::runtime::exec::interp::whole_call_args(raw.trim())?;
        let name = args
            .first()
            .map(|s| s.trim().trim_start_matches(['!', '?']))
            .unwrap_or("");
        let argc = args.len().saturating_sub(1);
        if (name == "读配置" && argc == 1) || (name == "读配置文本" && argc == 2) {
            return Some(Type::Map(Box::new(Type::Text), Box::new(Type::Any)));
        }
        if matches!(name, "JSON解析" | "json解析") {
            return Some(self.infer_json_parse_type(&args[1..], types));
        }
        if matches!(
            name,
            "JSON设置" | "JSON设置文本" | "JSON追加" | "JSON追加文本" | "JSON删"
        ) {
            let first = args.get(1)?.trim();
            if let Some(var) = exact_var_ref(first) {
                return match types.get(var) {
                    Some(ty) if matches!(ty, Type::Map(_, _) | Type::List(_)) => Some(ty.clone()),
                    _ => None,
                };
            }
            // 字面量容器：`{}` / `@{}` 为映射，`[]` / `@[]` 为列表。
            let lit = first.strip_prefix('@').unwrap_or(first);
            if lit.starts_with('{') {
                return Some(Type::Map(Box::new(Type::Text), Box::new(Type::Any)));
            }
            if lit.starts_with('[') {
                return Some(Type::List(Box::new(Type::Any)));
            }
        }
        // 内置函数 `=> 返回类型` 元数据：未命中上面特例时按声明返回类型推断。
        if let Some(ty) = crate::builtins::return_type(name) {
            return Some(ty);
        }
        None
    }

    /// `$JSON解析 %源% 键…$` 的结果类型：源类型已知时按字面键逐层取值；
    /// 带键取值且来源未知时退回任意类型，整段解析或对象字段未知时按任意 JSON 处理。
    fn infer_json_parse_type(&self, args: &[String], types: &HashMap<String, Type>) -> Type {
        let Some(source) = args.first().map(|s| s.trim()) else {
            return Type::Json;
        };
        let has_keys = args.len() > 1;
        let Some(var) = exact_var_ref(source) else {
            return if has_keys { Type::Any } else { Type::Json };
        };
        let Some(ty) = types.get(var) else {
            return if has_keys { Type::Any } else { Type::Json };
        };
        let mut current = ty.clone();
        for key in &args[1..] {
            let key = key.trim();
            if !crate::toolkit::precompile::checks::plain_json_key(key) {
                return Type::Any;
            }
            let Some(next) = json_path_type(&current, key) else {
                return Type::Any;
            };
            current = next;
        }
        current
    }

    fn check_typed_decl(&mut self, raw: &str, line: i64, _class: Option<&str>) {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            return;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            return;
        };
        if a.decl == crate::lang::syntax::Decl::None
            || a.op != crate::lang::syntax::AssignOp::Value
            || a.key.contains(',')
        {
            return;
        }
        let Some(raw_ty) = a.ty.as_deref() else {
            return;
        };
        let Ok(ty) = parse_single_type(raw_ty) else {
            return;
        };
        if let Some(text) = static_text(&a.value) {
            if let Err(e) = check_static(&text, &ty) {
                self.warn(
                    code_for_error(&e),
                    line,
                    format!(
                        "变量「{}」类型标注不符：{}；实际值「{}」",
                        a.key,
                        e,
                        truncate(&text, 30)
                    ),
                );
            }
        } else if is_single_call(&a.value) {
            self.check_call_return(&a.key, &ty, &a.value, line);
        }
    }

    fn check_call_return(&mut self, key: &str, declared: &Type, value: &str, line: i64) {
        let v = value.trim();
        if v.len() < 3 || !v.starts_with('$') || !v.ends_with('$') || v.matches('$').count() != 2 {
            return;
        }
        let inner = &v[1..v.len() - 1];
        let args = crate::runtime::exec::interp::split_with_escape(inner);
        let Some(name) = args.first() else {
            return;
        };
        let name = name.trim();
        if name.starts_with('!') || name.contains('%') || !dotted_plain(name) {
            return;
        }
        let Some(sig) = self.sig_for(name) else {
            return;
        };
        let Some(ret) = &sig.ret else {
            return;
        };
        let assigned = assign_args(&sig.params, &args[1..]);
        let mut bindings = TypeBindings::new();
        for (i, p) in sig.params.names.iter().enumerate() {
            let Some(raw_ty) = p.ty.as_deref() else {
                continue;
            };
            let Ok(ty) = parse_single_type_in(raw_ty, &sig.type_params) else {
                continue;
            };
            let text = assigned[i]
                .as_deref()
                .and_then(static_text)
                .or_else(|| p.default.as_deref().and_then(static_text));
            if let Some(text) = text {
                bind_value(&Value::Str(text), &ty, &mut bindings);
            }
        }
        let ret = substitute(ret, &bindings);
        if let Some(reason) = provably_incompatible(declared, &ret) {
            self.warn(
                code::TYPE_MISMATCH,
                line,
                format!(
                    "变量「{}」标注 {}，但函数「{}」返回 {}：{}",
                    key,
                    declared.display(),
                    name,
                    ret.display(),
                    reason
                ),
            );
        }
    }

    fn check_calls(&mut self, raw: &str, line: i64) {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || !t.contains('$') {
            return;
        }
        let mut ctor_open = None;
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::RawText {
                return;
            }
            if a.op == crate::lang::syntax::AssignOp::New {
                ctor_open = crate::lang::syntax::new_ctor_open(t);
                if let Some(mut args) =
                    crate::runtime::exec::interp::whole_call_args(a.value.trim())
                {
                    args.insert(0, "new".to_string());
                    self.check_constructor(&args, line);
                }
            }
        }
        for (start, end) in crate::runtime::exec::interp::func_spans(t) {
            if ctor_open == start.checked_sub(1) {
                continue;
            }
            if start >= end || end > t.len() {
                continue;
            }
            let inner = &t[start..end];
            let args = crate::runtime::exec::interp::split_with_escape(inner);
            let Some(first) = args.first() else {
                continue;
            };
            let name = first.trim().trim_start_matches(['!', '?']);
            if name.is_empty() || name.starts_with('@') {
                continue;
            }
            if name.contains(['%', '$']) || !dotted_plain(name) {
                continue;
            }
            let Some(sig) = self.sig_for(name) else {
                continue;
            };
            self.check_sig(name, &sig, &args[1..], line);
        }
    }

    fn check_constructor(&mut self, args: &[String], line: i64) {
        let Some(class_name) = args.get(1).map(|s| s.trim()) else {
            return;
        };
        if class_name.is_empty() || class_name.contains('%') || class_name.contains('$') {
            return;
        }
        if !self.classes.contains_key(class_name) {
            return;
        }
        let Some(method) =
            crate::runtime::core::model::class_find_method(self.classes, class_name, "new")
        else {
            return;
        };
        let sig = Sig {
            params: parse_param_spec(&method.param_rule),
            ret: method.ret_type.clone(),
            type_params: method.type_params.clone(),
        };
        self.check_sig(
            &format!("new {}", class_name),
            &sig,
            args.get(2..).unwrap_or(&[]),
            line,
        );
    }

    fn check_sig(&mut self, display: &str, sig: &Sig, args: &[String], line: i64) {
        if sig.params.names.is_empty() {
            return;
        }
        let assigned = assign_args(&sig.params, args);
        let mut bindings = TypeBindings::new();
        for (i, p) in sig.params.names.iter().enumerate() {
            let Some(raw_ty) = p.ty.as_deref() else {
                continue;
            };
            let Ok(ty) = parse_single_type_in(raw_ty, &sig.type_params) else {
                continue;
            };
            if let Some(raw) = &assigned[i] {
                if let Some(text) = static_text(raw) {
                    bind_value(&Value::Str(text.clone()), &ty, &mut bindings);
                    if let Err(e) = check_static(&text, &substitute(&ty, &bindings)) {
                        self.warn(
                            code_for_error(&e),
                            line,
                            format!(
                                "调用「{}」参数「{}」类型不符：{}；实际值「{}」",
                                display,
                                p.name,
                                e,
                                truncate(&text, 30)
                            ),
                        );
                    }
                }
            } else if let Some(d) = &p.default {
                if let Some(text) = static_text(d) {
                    bind_value(&Value::Str(text.clone()), &ty, &mut bindings);
                    if let Err(e) = check_static(&text, &substitute(&ty, &bindings)) {
                        self.warn(
                            code_for_error(&e),
                            line,
                            format!("函数「{}」参数「{}」默认值类型不符：{}", display, p.name, e),
                        );
                    }
                }
            } else if !ty.allows_missing() {
                self.warn(
                    code::TYPE_MISMATCH,
                    line,
                    format!(
                        "调用「{}」缺少参数「{}」，期望 {}",
                        display,
                        p.name,
                        ty.display()
                    ),
                );
            }
        }
    }

    fn check_returns(&mut self, e: &BuildDic) {
        let Some(ty) = &e.ret_type else {
            return;
        };
        let in_text_box =
            crate::lang::parser::shared::text_box_body_mask(e.text.iter().map(String::as_str));
        if e.text
            .iter()
            .enumerate()
            .any(|(i, l)| !in_text_box.get(i).copied().unwrap_or(false) && l.contains("[函数]"))
        {
            // 函数框里的 返回 属于内层函数，不能按外层返回类型检查。
            return;
        }
        for (i, raw) in e.text.iter().enumerate() {
            if in_text_box.get(i).copied().unwrap_or(false) {
                continue;
            }
            let line = e.line_nums.get(i).copied().unwrap_or(e.trigger_line);
            let t = raw.trim();
            let Some(rest) = t.strip_prefix("返回") else {
                continue;
            };
            if !rest.chars().next().is_some_and(|c| c.is_whitespace()) {
                continue;
            }
            let value = rest.trim();
            if value.is_empty() {
                continue;
            }
            if let Some(text) = static_text(value) {
                if let Err(err) = check_static(&text, ty) {
                    self.warn(
                        code_for_error(&err),
                        line,
                        format!(
                            "函数「{}」返回类型不符：{}；实际值「{}」",
                            e.trigger,
                            err,
                            truncate(&text, 30)
                        ),
                    );
                }
            }
        }
        let code_lines: Vec<&str> = e
            .text
            .iter()
            .enumerate()
            .filter(|(i, _)| !in_text_box.get(*i).copied().unwrap_or(false))
            .map(|(_, l)| l.trim())
            .filter(|t| !t.is_empty() && !t.starts_with("//") && !t.starts_with("/*"))
            .collect();
        if code_lines.len() == 1 {
            let t = code_lines[0];
            if !starts_with_block_or_jump(t) && !t.contains('$') && !t.contains('%') {
                if let Some(text) = static_text(t) {
                    if let Err(err) = check_static(&text, ty) {
                        let line = e.line_nums.first().copied().unwrap_or(e.trigger_line);
                        self.warn(
                            code_for_error(&err),
                            line,
                            format!(
                                "函数「{}」返回类型不符：{}；实际值「{}」",
                                e.trigger,
                                err,
                                truncate(&text, 30)
                            ),
                        );
                    }
                }
            }
        }
    }

    /// 结构体字段写入的编译期检查：变量类型可确定时校验未知键 / 类型不符 / 追加目标。
    fn check_struct_writes(&mut self, e: &BuildDic) {
        let mut cand: HashMap<String, StructCand> = HashMap::new();
        let mut copies: Vec<(String, String)> = Vec::new();
        let spec = parse_param_spec(&e.param_rule);
        for p in spec.names.iter().chain(spec.rest.iter()) {
            let Some(raw_ty) = p.ty.as_deref() else {
                continue;
            };
            if let Some(sr) = self.resolve_struct_type_expr(raw_ty) {
                cand.entry(p.name.clone()).or_default().add(sr);
            }
        }
        let in_text_box =
            crate::lang::parser::shared::text_box_body_mask(e.text.iter().map(String::as_str));
        for (i, raw) in e.text.iter().enumerate() {
            if in_text_box.get(i).copied().unwrap_or(false) {
                continue;
            }
            let t = raw.trim();
            if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
                continue;
            }
            let Some(a) = crate::lang::syntax::lex_assign(t) else {
                continue;
            };
            let key = a.key.trim();
            if key.is_empty() || key.contains(',') || !plain_ident(key) {
                continue;
            }
            if a.op != crate::lang::syntax::AssignOp::Value {
                cand.entry(key.to_string()).or_default().poison();
                continue;
            }
            if let Some(raw_ty) = a.ty.as_deref() {
                match self.resolve_struct_type_expr(raw_ty) {
                    Some(sr) => cand.entry(key.to_string()).or_default().add(sr),
                    None => cand.entry(key.to_string()).or_default().poison(),
                }
                continue;
            }
            let value = a.value.trim();
            if let Some(src) = exact_var_ref(value) {
                if src != key {
                    copies.push((key.to_string(), src.to_string()));
                    continue;
                }
            }
            match self.infer_struct_rhs(value) {
                Some(sr) => cand.entry(key.to_string()).or_default().add(sr),
                None => cand.entry(key.to_string()).or_default().poison(),
            }
        }
        for _ in 0..=copies.len() {
            let mut changed = false;
            for (dst, src) in &copies {
                let src_cand = match cand.get(src) {
                    Some(c) if !c.unknown && c.types.len() == 1 => Some(c.types[0].clone()),
                    _ => None,
                };
                let entry = cand.entry(dst.clone()).or_default();
                match src_cand {
                    Some(sr) => {
                        if !entry.types.contains(&sr) {
                            entry.add(sr);
                            changed = true;
                        }
                    }
                    None => {
                        if !entry.unknown {
                            entry.poison();
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let vars: HashMap<String, StructRef> = cand
            .into_iter()
            .filter_map(|(name, c)| {
                if !c.unknown && c.types.len() == 1 {
                    Some((name, c.types[0].clone()))
                } else {
                    None
                }
            })
            .collect();
        if vars.is_empty() {
            return;
        }
        for (i, raw) in e.text.iter().enumerate() {
            if in_text_box.get(i).copied().unwrap_or(false) {
                continue;
            }
            let line = e.line_nums.get(i).copied().unwrap_or(e.trigger_line);
            self.check_struct_line(raw.trim(), &vars, line);
        }
    }

    /// 解析类型表达式里的具名结构体（仅根是对象结构时返回）。
    fn resolve_struct_type_expr(&self, raw: &str) -> Option<StructRef> {
        let s = raw.trim();
        if !s.contains('@') && !self.structs.contains_key(s) {
            return None;
        }
        let ty = parse_type_with_structs(s, &self.struct_types).ok()?;
        let Type::Record(fields) = &ty else {
            return None;
        };
        if fields.is_empty() {
            return None;
        }
        let name = match s.strip_prefix('@') {
            Some(rest) => {
                let n = read_ident(rest);
                if n.is_empty() {
                    String::new()
                } else {
                    n.to_string()
                }
            }
            None => s.to_string(),
        };
        Some(StructRef {
            name: self.struct_name_for(name, fields),
            fields: fields.clone(),
        })
    }

    /// 右值能确定为具名结构体时返回其结构（复制 / 带参构造 / 创建JSON / 返回结构体的函数调用）。
    fn infer_struct_rhs(&self, value: &str) -> Option<StructRef> {
        let v = value.trim();
        if v.is_empty() {
            return None;
        }
        if let Some(rest) = v.strip_prefix('@') {
            if rest.starts_with('{') || rest.starts_with('[') {
                return None;
            }
            let name = read_ident(rest);
            if name.is_empty() {
                return None;
            }
            let tail = &rest[name.len()..];
            let after = tail.trim_start();
            if !tail.is_empty()
                && !tail.chars().next().is_some_and(char::is_whitespace)
                && !after.starts_with('{')
            {
                return None;
            }
            let fields = self.structs.get(name)?;
            return Some(StructRef {
                name: name.to_string(),
                fields: fields.clone(),
            });
        }
        if v.starts_with('$') && v.ends_with('$') && v.matches('$').count() == 2 {
            let inner = &v[1..v.len() - 1];
            let args = crate::runtime::exec::interp::split_with_escape(inner);
            let fname = args.first()?.trim();
            if fname == "创建JSON" {
                let name = args.get(1)?.trim();
                let fields = self.structs.get(name)?;
                return Some(StructRef {
                    name: name.to_string(),
                    fields: fields.clone(),
                });
            }
            if fname.is_empty()
                || fname.starts_with('!')
                || fname.contains('.')
                || fname.contains('%')
                || fname.contains('$')
            {
                return None;
            }
            let sig = self.sigs.get(fname)?.as_ref()?;
            let ret = sig.ret.as_ref()?;
            return self.struct_from_ret_type(ret);
        }
        None
    }

    /// 返回类型里的结构体（跳过可空外壳）。
    fn struct_from_ret_type(&self, ty: &Type) -> Option<StructRef> {
        let fields = match ty {
            Type::Record(fields) if !fields.is_empty() => fields,
            Type::Optional(inner) => return self.struct_from_ret_type(inner),
            _ => return None,
        };
        Some(StructRef {
            name: self.struct_name_for(String::new(), fields),
            fields: fields.clone(),
        })
    }

    /// 字段表对应的结构体名；找不到同名定义时保持原名称（空串按「结构体」显示）。
    fn struct_name_for(&self, hint: String, fields: &[(String, Type)]) -> String {
        if !hint.is_empty() && self.structs.get(&hint).is_some_and(|f| f == fields) {
            return hint;
        }
        self.structs
            .iter()
            .find(|(_, f)| *f == fields)
            .map(|(n, _)| n.clone())
            .unwrap_or(hint)
    }

    /// 单行上的结构体字段写入 / 追加 / 删除检查。
    fn check_struct_line(&mut self, t: &str, vars: &HashMap<String, StructRef>, line: i64) {
        if let Some((base, path, value_at, str_)) = crate::lang::syntax::json_member_write_path(t) {
            if let Some(root) = vars.get(base.trim()) {
                let leaf = static_written_value(&t[value_at..], str_);
                self.check_struct_path(root, &path, leaf, WriteMode::Set, line);
            }
            return;
        }
        if let Some((base, path, value_at, str_)) = crate::lang::syntax::json_member_append_path(t)
        {
            if let Some(root) = vars.get(base.trim()) {
                let leaf = static_written_value(&t[value_at..], str_);
                self.check_struct_path(root, &path, leaf, WriteMode::Append, line);
            }
            return;
        }
        if !t.contains('$') {
            return;
        }
        for (start, end) in crate::runtime::exec::interp::func_spans(t) {
            if start >= end || end > t.len() {
                continue;
            }
            let args = crate::runtime::exec::interp::split_with_escape(&t[start..end]);
            let Some(fname) = args.first().map(|s| s.trim()) else {
                continue;
            };
            if !matches!(fname, "JSON设置" | "JSON设置文本" | "JSON追加" | "JSON删") {
                continue;
            }
            let Some(base) = args.get(1).and_then(|s| exact_var_ref(s.trim())) else {
                continue;
            };
            let Some(root) = vars.get(base) else {
                continue;
            };
            let root = root.clone();
            match fname {
                "JSON删" => {
                    if args.len() != 3 {
                        continue;
                    }
                    let key = args[2].trim();
                    if !plain_ident(key) {
                        continue;
                    }
                    self.check_struct_path(&root, &[key], None, WriteMode::Delete, line);
                }
                "JSON追加" => {
                    if args.len() != 4 {
                        continue;
                    }
                    let key = args[2].trim();
                    if !plain_ident(key) {
                        continue;
                    }
                    let leaf = static_written_value(&args[3], false);
                    self.check_struct_path(&root, &[key], leaf, WriteMode::Append, line);
                }
                _ => {
                    if args.len() != 4 {
                        continue;
                    }
                    let key = args[2].trim();
                    if !plain_ident(key) {
                        continue;
                    }
                    let str_ = fname == "JSON设置文本";
                    let leaf = static_written_value(&args[3], str_);
                    self.check_struct_path(&root, &[key], leaf, WriteMode::Set, line);
                }
            }
        }
    }

    /// 沿结构体字段路径校验：未知键、写入值类型、追加目标、删除字段。
    fn check_struct_path(
        &mut self,
        root: &StructRef,
        path: &[&str],
        leaf: Option<Value>,
        mode: WriteMode,
        line: i64,
    ) {
        let mut cur_label = root.label();
        let mut cur_ty = Type::Record(root.fields.clone());
        for (i, key) in path.iter().enumerate() {
            let Some(fields) = record_fields(&cur_ty) else {
                return;
            };
            let Some((_, field_ty)) = fields.iter().find(|(n, _)| n == key) else {
                let msg = format!("{cur_label}没有字段「{key}」");
                self.warn(code::EXTRA_FIELD, line, msg);
                return;
            };
            let field_ty = field_ty.clone();
            if i + 1 < path.len() {
                cur_label = format!("{cur_label}字段「{key}」");
                cur_ty = field_ty;
                continue;
            }
            match mode {
                WriteMode::Set => {
                    if let Some(leaf) = leaf {
                        if let Err(e) = validate_written_leaf(leaf, &field_ty) {
                            let c = code_for_error(&e);
                            self.warn(c, line, format!("{cur_label}字段「{key}」类型不符：{e}"));
                        }
                    }
                }
                WriteMode::Append => match append_kind(&field_ty) {
                    AppendKind::Any | AppendKind::Text => {}
                    AppendKind::List(inner) => {
                        if let Some(leaf) = leaf {
                            if let Err(e) = validate_written_leaf(leaf, &inner) {
                                let c = code_for_error(&e);
                                self.warn(
                                    c,
                                    line,
                                    format!("{cur_label}字段「{key}」类型不符：{e}"),
                                );
                            }
                        }
                    }
                    AppendKind::Denied => {
                        self.warn(
                            code::TYPE_MISMATCH,
                            line,
                            format!("{cur_label}字段「{key}」不是数组，不能追加"),
                        );
                    }
                },
                WriteMode::Delete => {
                    self.warn(
                        code::TYPE_MISMATCH,
                        line,
                        format!("{cur_label}字段「{key}」不能删除"),
                    );
                }
            }
            return;
        }
    }

    fn warn(&mut self, code: &str, line: i64, msg: String) {
        if !self.seen.insert((code.to_string(), line, msg.clone())) {
            return;
        }
        let column = if line > 0 {
            self.lines
                .get(line.saturating_sub(1) as usize)
                .map(|l| diagnostic::indent_column(l))
                .unwrap_or(1)
        } else {
            1
        };
        self.out.push(BuildWarning::new(
            code, "warning", self.file, line, column, msg,
        ));
    }
}

/// 纯变量名：字母 / 数字 / 下划线（汉字算字母）。
fn plain_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 裸名 `函数` 或 `模块.函数` / `类名.方法` 形式的成员名。
fn dotted_plain(name: &str) -> bool {
    if plain_ident(name) {
        return true;
    }
    match name.split_once('.') {
        Some((a, b)) => plain_ident(a) && plain_ident(b),
        None => false,
    }
}

/// 类型表达式里是否含泛型变量（泛型函数签名不能直接当作具体类型参与静态判断）。
fn has_type_var(ty: &Type) -> bool {
    match ty {
        Type::Var(_) => true,
        Type::List(t) | Type::Optional(t) | Type::Result(t) | Type::Ptr(t) => has_type_var(t),
        Type::Map(k, v) => has_type_var(k) || has_type_var(v),
        Type::Record(fields) => fields.iter().any(|(_, t)| has_type_var(t)),
        Type::Tuple(ts) | Type::Union(ts) => ts.iter().any(has_type_var),
        _ => false,
    }
}

/// 跨库 / 类成员调用签名：`模块.函数` 解析引入库公开函数，`类名.方法` 解析类方法 / 静态方法。
fn member_sig(classes: &HashMap<String, Arc<DicClass>>, name: &str) -> Option<Sig> {
    let (owner, method) = name.split_once('.')?;
    if owner.is_empty() || method.is_empty() {
        return None;
    }
    let entry =
        crate::runtime::core::model::class_find_method(classes, owner, method).or_else(|| {
            crate::runtime::core::model::class_find_static_method(classes, owner, method, None)
        })?;
    Some(Sig {
        params: parse_param_spec(&entry.param_rule),
        ret: entry.ret_type.clone(),
        type_params: entry.type_params.clone(),
    })
}

/// 读取开头的标识符片段。
fn read_ident(s: &str) -> &str {
    let end = s
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    &s[..end]
}

/// `%变量%` 精确引用（不含点路径 / 插值）时返回变量名。
fn exact_var_ref(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('%')?.strip_suffix('%')?;
    plain_ident(inner).then_some(inner)
}

/// 写入值的静态还原：按 `json_leaf_value` 的规则解析字面量（`::` 按原样文本）。
fn static_written_value(raw: &str, str_: bool) -> Option<Value> {
    // `@结构体` / 结构块副本等运行期复制的值无法静态还原，跳过类型判断。
    if raw.trim_start().starts_with('@') {
        return None;
    }
    let text = static_text(raw)?;
    if str_ {
        let t = text.trim();
        let unquoted = t
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(t);
        return Some(Value::Str(unquoted.to_string()));
    }
    Some(
        match serde_json::from_str::<serde_json::Value>(text.trim()) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => Value::Str(text),
        },
    )
}

/// 按字段类型校验静态叶子值（文本字段接受数字 / 布尔，与运行期一致）。
fn validate_written_leaf(leaf: Value, ty: &Type) -> Result<(), String> {
    let leaf = coerce_text_leaf(leaf, ty);
    check_value(&leaf, ty)?;
    if let Some(extra) = extra_field(&leaf, ty) {
        return Err(format!("结构类型含多余字段「{}」", extra));
    }
    Ok(())
}

enum AppendKind {
    List(Type),
    Any,
    Text,
    Denied,
}

/// 字段类型对应的追加目标，与运行期 `append_target` 保持一致。
fn append_kind(ty: &Type) -> AppendKind {
    match ty {
        Type::List(inner) => AppendKind::List((**inner).clone()),
        Type::Optional(inner) => append_kind(inner),
        Type::Any | Type::Json => AppendKind::Any,
        Type::Text => AppendKind::Text,
        Type::Union(ts) => {
            if let Some(inner) = ts.iter().find_map(|branch| match branch {
                Type::List(sub) => Some((**sub).clone()),
                _ => None,
            }) {
                AppendKind::List(inner)
            } else if ts
                .iter()
                .any(|branch| matches!(branch, Type::Any | Type::Json))
            {
                AppendKind::Any
            } else if ts.iter().any(|branch| matches!(branch, Type::Text)) {
                AppendKind::Text
            } else {
                AppendKind::Denied
            }
        }
        _ => AppendKind::Denied,
    }
}

/// 能静态确定的字面量：不含插值 / 调用 / 算术；JSON 数组整体按字面量处理。
fn static_text(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(raw) = crate::runtime::exec::interp::raw_arg_text(t) {
        return Some(raw);
    }
    if t.starts_with('[') {
        return serde_json::from_str::<serde_json::Value>(t)
            .ok()
            .map(|_| t.to_string());
    }
    if t.contains('%') || t.contains('$') || t.contains(']') {
        return None;
    }
    Some(t.to_string())
}

fn check_static(raw: &str, ty: &Type) -> Result<(), String> {
    let value = Value::Str(raw.to_string());
    check_value(&value, ty)?;
    if let Some(extra) = extra_field(&value, ty) {
        return Err(format!("结构类型含多余字段「{}」", extra));
    }
    Ok(())
}

fn extra_field(value: &Value, ty: &Type) -> Option<String> {
    match ty {
        Type::Record(fields) => {
            let map = as_map(value)?;
            for (key, item) in map.iter() {
                match fields.iter().find(|(name, _)| name == key) {
                    Some((_, field_ty)) => {
                        if let Some(inner) = extra_field(item, field_ty) {
                            return Some(format!("字段「{}」里的{}", key, inner));
                        }
                    }
                    None => return Some(key.clone()),
                }
            }
            None
        }
        Type::List(inner) => {
            let list = as_list(value)?;
            for item in list.iter() {
                if let Some(inner) = extra_field(item, inner) {
                    return Some(inner);
                }
            }
            None
        }
        Type::Tuple(types) => {
            let list = as_list(value)?;
            for (i, item) in list.iter().enumerate() {
                if let Some(t) = types.get(i) {
                    if let Some(inner) = extra_field(item, t) {
                        return Some(format!("[{}] {}", i, inner));
                    }
                }
            }
            None
        }
        Type::Map(_, value_ty) => {
            let map = as_map(value)?;
            for (key, item) in map.iter() {
                if let Some(inner) = extra_field(item, value_ty) {
                    return Some(format!("键「{}」{}", key, inner));
                }
            }
            None
        }
        Type::Optional(inner) => {
            if nullish(value) {
                None
            } else {
                extra_field(value, inner)
            }
        }
        _ => None,
    }
}

fn as_map(value: &Value) -> Option<IndexMap<String, Value>> {
    match value {
        Value::Map(m) => Some(m.snapshot()),
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => match crate::runtime::core::value::convert::json_to_value(&j) {
                Value::Map(m) => Some(m.snapshot()),
                _ => None,
            },
            Err(_) => None,
        },
        _ => None,
    }
}

fn as_list(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::List(l) => Some(l.snapshot()),
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => match crate::runtime::core::value::convert::json_to_value(&j) {
                Value::List(l) => Some(l.snapshot()),
                _ => None,
            },
            Err(_) => None,
        },
        _ => None,
    }
}

fn nullish(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::Str(s) if s.is_empty())
}

fn is_single_call(value: &str) -> bool {
    let t = value.trim();
    t.len() >= 3 && t.starts_with('$') && t.ends_with('$') && t.matches('$').count() == 2
}

fn starts_with_block_or_jump(t: &str) -> bool {
    [
        "返回",
        "如果",
        "否则",
        "循环",
        "遍历",
        "条件循环",
        "匹配",
        "结尾",
        "try",
        "finally",
        "并发",
        ">",
        "#",
        "[",
        "}",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

fn code_for_error(msg: &str) -> &'static str {
    if msg.contains("多余字段") {
        code::EXTRA_FIELD
    } else if msg.contains("缺少") && msg.contains("字段") {
        code::MISSING_FIELD
    } else {
        code::TYPE_MISMATCH
    }
}

/// 按字面键从已知类型逐层取值，用于 `$JSON解析$` 结果推断。
fn json_path_type(ty: &Type, key: &str) -> Option<Type> {
    let unknown_json = |t: &Type| match t {
        Type::Any => Type::Json,
        other => other.clone(),
    };
    match ty {
        Type::Optional(inner) => json_path_type(inner, key),
        Type::Record(fields) => fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, field_ty)| unknown_json(field_ty)),
        Type::Map(_, value_ty) => Some(unknown_json(value_ty)),
        Type::List(inner) => key.parse::<usize>().ok().map(|_| match inner.as_ref() {
            Type::Any => Type::Any,
            other => other.clone(),
        }),
        Type::Tuple(items) => key
            .parse::<usize>()
            .ok()
            .and_then(|i| items.get(i).cloned()),
        Type::Json => Some(Type::Json),
        _ => None,
    }
}

fn provably_incompatible(declared: &Type, ret: &Type) -> Option<String> {
    if matches!(
        declared,
        Type::Any | Type::Json | Type::Optional(_) | Type::Union(_)
    ) {
        return None;
    }
    if matches!(ret, Type::Json) {
        return matches!(declared, Type::Text)
            .then(|| format!("{} 与 {} 不兼容", ret.display(), declared.display()));
    }
    if matches!(ret, Type::Any | Type::Optional(_) | Type::Union(_)) {
        return None;
    }
    // 指针只在两侧都是指针时比较指向类型；指针与非指针互不兼容。
    match (declared, ret) {
        (Type::Ptr(a), Type::Ptr(b)) => return provably_incompatible(a, b),
        (Type::Ptr(_), _) | (_, Type::Ptr(_)) => {
            return Some(format!(
                "{} 与 {} 不兼容",
                ret.display(),
                declared.display()
            ));
        }
        _ => {}
    }
    let d = kind(declared);
    let r = kind(ret);
    // 标量文本 / 数值 / 布尔在传参边界可转文本；列表、映射、结构体等结构化值不能当文本。
    if matches!(declared, Type::Text) {
        return match r {
            Kind::List | Kind::Map => Some(format!(
                "{} 与 {} 不兼容",
                ret.display(),
                declared.display()
            )),
            Kind::None => None,
        };
    }
    if matches!(ret, Type::Text) {
        return None;
    }
    match (d, r) {
        (Kind::None, Kind::None) | (Kind::List, Kind::List) | (Kind::Map, Kind::Map) => None,
        _ => Some(format!(
            "{} 与 {} 不兼容",
            ret.display(),
            declared.display()
        )),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    List,
    Map,
    None,
}

fn kind(ty: &Type) -> Kind {
    match ty {
        Type::List(_) | Type::Tuple(_) => Kind::List,
        Type::Map(_, _) | Type::Record(_) | Type::Enum => Kind::Map,
        _ => Kind::None,
    }
}

/// T2 迁移审计：以严格转换策略编译词库，只返回严格档下会失败的类型诊断（不改变运行行为）。
pub fn audit_strict_text(path: &str, text: &str) -> Vec<BuildWarning> {
    let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let warnings = crate::lang::strict::with_types_strict(true, || {
        crate::lang::parser::build_dic(path, &lines).warnings
    });
    warnings
        .into_iter()
        .filter(|w| matches!(w.code.as_str(), "NEB0051" | "NEB0053" | "NEB0054"))
        .collect()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}
