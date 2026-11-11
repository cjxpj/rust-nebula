//! 编译期类型检查：把能在编译期证明的类型错误提前报出来。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::diagnostic::{self, code};
use crate::inputs::{parse_param_spec, split_once_top_level, ParamSpec};
use crate::model::{BuildDic, BuildWarning, DicClass};
use crate::types::{
    bind_value, check_value, parse_type, parse_type_in, substitute, Type, TypeBindings,
};
use crate::value::Value;

#[derive(Clone, PartialEq)]
struct Sig {
    params: ParamSpec,
    ret: Option<Type>,
    type_params: Vec<String>,
}

struct Checker<'a> {
    file: &'a str,
    lines: &'a [String],
    sigs: HashMap<String, Option<Sig>>,
    classes: &'a HashMap<String, Arc<DicClass>>,
    seen: HashSet<(String, i64, String)>,
    out: Vec<BuildWarning>,
}

/// 编译期类型检查入口；`funcs` 是 `chajian_text`，`entries` 是普通触发词词条。
pub fn check_build(
    funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    entries: &[Arc<BuildDic>],
    classes: &HashMap<String, Arc<DicClass>>,
    dic_path: &str,
    lines: &[String],
    warnings: &mut Vec<BuildWarning>,
) {
    let sigs = build_sigs(funcs);
    let mut checker = Checker {
        file: dic_path,
        lines,
        sigs,
        classes,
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
    checker.check_members();
    warnings.extend(checker.out);
}

fn build_sigs(funcs: &HashMap<String, Vec<Arc<BuildDic>>>) -> HashMap<String, Option<Sig>> {
    let mut out: HashMap<String, Option<Sig>> = HashMap::new();
    for cat in ["函数", "公开函数", "私有函数", "静态函数"] {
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
        if let Some((lhs, rhs)) = split_once_top_level(arg, '=') {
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
        for (i, raw) in e.text.iter().enumerate() {
            let line = e.line_nums.get(i).copied().unwrap_or(e.trigger_line);
            self.check_typed_decl(raw, line, class);
            self.check_calls(raw, line);
        }
        self.check_returns(e);
    }

    fn check_typed_decl(&mut self, raw: &str, line: i64, class: Option<&str>) {
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            return;
        }
        if let Some(cname) = class {
            if let Some(rest) = t.strip_prefix('.') {
                if !rest.starts_with("::") {
                    if let Some((member, value)) = rest.split_once(':') {
                        let member = member.trim();
                        let value = value.trim();
                        if !member.is_empty()
                            && !member.contains(['.', '-', '>'])
                            && !value.is_empty()
                            && !value.starts_with(':')
                        {
                            if let Some(ty) =
                                crate::model::class_member_type(self.classes, cname, member)
                            {
                                if let Some(text) = static_text(value) {
                                    if let Err(e) = check_static(&text, &ty) {
                                        self.warn(
                                            code_for_error(&e),
                                            line,
                                            format!(
                                                "成员「{}.{}」赋值类型不符：{}；实际值「{}」",
                                                cname,
                                                member,
                                                e,
                                                truncate(&text, 30)
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        return;
                    }
                }
            }
        }
        let Some(a) = crate::syntax::lex_assign(t) else {
            return;
        };
        if a.decl == crate::syntax::Decl::None
            || a.op != crate::syntax::AssignOp::Value
            || a.key.contains(',')
        {
            return;
        }
        let Some(raw_ty) = a.ty.as_deref() else {
            return;
        };
        let Ok(ty) = parse_type(raw_ty) else {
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
        let args = crate::interp::split_with_escape(inner);
        let Some(name) = args.first() else {
            return;
        };
        let name = name.trim();
        if name.starts_with('!') || name.contains('.') || name.contains('%') {
            return;
        }
        let Some(Some(sig)) = self.sigs.get(name) else {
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
            let Ok(ty) = parse_type_in(raw_ty, &sig.type_params) else {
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
        if let Some(a) = crate::syntax::lex_assign(t) {
            if a.op == crate::syntax::AssignOp::RawText {
                return;
            }
            if a.op == crate::syntax::AssignOp::New {
                ctor_open = crate::syntax::new_ctor_open(t);
                if let Some(mut args) = crate::interp::whole_call_args(a.value.trim()) {
                    args.insert(0, "new".to_string());
                    self.check_constructor(&args, line);
                }
            }
        }
        for (start, end) in crate::interp::func_spans(t) {
            if ctor_open == start.checked_sub(1) {
                continue;
            }
            if start >= end || end > t.len() {
                continue;
            }
            let inner = &t[start..end];
            let args = crate::interp::split_with_escape(inner);
            let Some(first) = args.first() else {
                continue;
            };
            let name = first.trim();
            if name.is_empty() || name.starts_with('!') || name.starts_with('@') {
                continue;
            }
            if name.contains('.') || name.contains('%') || name.contains('$') {
                continue;
            }
            let Some(sig) = self.sigs.get(name).and_then(|s| s.as_ref()).cloned() else {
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
        let Some((method, _)) = crate::model::class_find_method(self.classes, class_name, "new")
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
            let Ok(ty) = parse_type_in(raw_ty, &sig.type_params) else {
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
        if e.text.iter().any(|l| l.contains("[函数=")) {
            // 函数框里的 返回 属于内层函数，不能按外层返回类型检查。
            return;
        }
        for (i, raw) in e.text.iter().enumerate() {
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
            .map(|l| l.trim())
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

    fn check_members(&mut self) {
        let mut classes: Vec<(&String, &Arc<DicClass>)> = self.classes.iter().collect();
        classes.sort_by(|a, b| a.0.cmp(b.0));
        for (cname, cls) in classes {
            for cat in ["成员", "私有成员"] {
                let Some(list) = cls.dic_funcs.get(cat) else {
                    continue;
                };
                for m in list {
                    if m.source_path.as_ref() != self.file {
                        continue;
                    }
                    let Some(ty) = &m.member_type else {
                        continue;
                    };
                    let body = m.text.join("\n");
                    if body.trim().is_empty() {
                        continue;
                    }
                    if let Some(text) = static_text(&body) {
                        if let Err(e) = check_static(&text, ty) {
                            self.warn(
                                code_for_error(&e),
                                m.trigger_line,
                                format!(
                                    "成员「{}.{}」默认值类型不符：{}；实际值「{}」",
                                    cname,
                                    m.trigger,
                                    e,
                                    truncate(&text, 30)
                                ),
                            );
                        }
                    }
                }
            }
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

/// 能静态确定的字面量：不含插值 / 调用 / 算术；JSON 数组整体按字面量处理。
fn static_text(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(raw) = crate::interp::raw_arg_text(t) {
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
        Value::Map(m) => Some((**m).clone()),
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => match crate::util::json_to_value(&j) {
                Value::Map(m) => Some((*m).clone()),
                _ => None,
            },
            Err(_) => None,
        },
        _ => None,
    }
}

fn as_list(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::List(l) => Some((**l).clone()),
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => match crate::util::json_to_value(&j) {
                Value::List(l) => Some((*l).clone()),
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
        "结束",
        "try",
        "finally",
        "并发",
        "JSON",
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

fn provably_incompatible(declared: &Type, ret: &Type) -> Option<String> {
    if matches!(
        declared,
        Type::Any | Type::Json | Type::Optional(_) | Type::Union(_)
    ) {
        return None;
    }
    if matches!(
        ret,
        Type::Any | Type::Json | Type::Optional(_) | Type::Union(_) | Type::Text
    ) {
        return None;
    }
    if matches!(declared, Type::Text) {
        return None;
    }
    let d = kind(declared);
    let r = kind(ret);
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

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}
