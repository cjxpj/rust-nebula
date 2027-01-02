//! DAP 变量视图与受限表达式求值。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::host::settings;
use crate::lang::cond;
use crate::runtime::core::model::{ClassInstance, ExecCtx};
use crate::runtime::core::value::{Val, Value};
use crate::runtime::num::count;
use crate::runtime::render::template;
use crate::toolkit::debug::{EvalOutcome, PauseHost, ScopeSnapshot, VarSnapshot};

/// 暂停帧宿主：把解释器现场接到调试器的 [PauseHost] 回调上。
pub struct CtxHost<'a>(pub &'a ExecCtx);

impl PauseHost for CtxHost<'_> {
    fn scopes(&self) -> Vec<ScopeSnapshot> {
        scopes(self.0)
    }

    fn evaluate(&self, expr: &str) -> Result<EvalOutcome, String> {
        eval(self.0, expr)
    }

    fn set_variable(&self, scope: &str, name: &str, value: &str) -> Result<VarSnapshot, String> {
        set_variable(self.0, scope, name, value)
    }
}

/// 调试变量列表不展示的引擎内部变量（触发信息 / 行号 / 库路径）。
const INTERNAL_VARS: [&str; 4] = ["触发词", "触发", "行数", "库目录"];

/// 抓取暂停帧的作用域快照：当前函数（函数名做分组名）、文件作用域、库作用域。
///
/// 函数作用域只含正在执行的函数帧（参数也在这个帧里）；顶层词条 / 触发词里
/// 的赋值属于文件作用域，库模块里的变量属于库作用域，三者分开列出。
pub fn scopes(ctx: &ExecCtx) -> Vec<ScopeSnapshot> {
    scopes_with_limits(
        ctx,
        settings::dap_vars_max_depth(),
        settings::dap_vars_max_per_level(),
        usize::MAX,
    )
}

/// 运行监听用的完整作用域快照：展开类实例 / 映射 / 列表内容（更深层数、更多项数、总量封顶）。
pub fn scopes_detailed(ctx: &ExecCtx) -> Vec<ScopeSnapshot> {
    scopes_with_limits(ctx, 8, 200, 4000)
}

fn scopes_with_limits(
    ctx: &ExecCtx,
    max_depth: usize,
    max_per: usize,
    budget: usize,
) -> Vec<ScopeSnapshot> {
    let frame = &ctx.val.scope;
    let this = frame.self_class();
    let mut limits = SnapLimits {
        max_depth,
        max_per,
        remaining: budget,
    };
    let mut out = vec![build_scope_limited(
        &func_scope_name(frame),
        "func",
        visible_vars(frame.get_all()),
        this.as_ref(),
        &mut limits,
    )];
    if let Some(file) = file_scope_of(frame) {
        let vars = visible_vars(file.get_all());
        if !vars.is_empty() {
            out.push(build_scope_limited(
                "文件作用域变量",
                "file",
                vars,
                this.as_ref(),
                &mut limits,
            ));
        }
    }
    if let Some(module) = frame.nearest_module() {
        let vars = visible_vars(module.get_all());
        if !vars.is_empty() {
            out.push(build_scope_limited(
                "库作用域变量",
                "lib",
                vars,
                this.as_ref(),
                &mut limits,
            ));
        }
    }
    out
}

/// 当前函数作用域的分组名：优先调用栈帧名，其次当前帧的触发词。
fn func_scope_name(frame: &Arc<Val>) -> String {
    let name = crate::runtime::exec::interp::current_frame_name();
    if !name.trim().is_empty() {
        return name;
    }
    let trigger = frame.get_str("触发");
    if !trigger.trim().is_empty() {
        return trigger;
    }
    "函数".to_string()
}

/// 执行链上的文件作用域：最外层的非模块帧（当前帧本身直接挂在模块下时不单独给）。
fn file_scope_of(start: &Arc<Val>) -> Option<Arc<Val>> {
    let mut top: Option<Arc<Val>> = None;
    let mut cur = Some(start.clone());
    let mut depth = 0usize;
    while let Some(v) = cur {
        depth += 1;
        if depth > 128 || v.is_module() {
            break;
        }
        top = Some(v.clone());
        cur = v.parent();
    }
    top.filter(|v| !Arc::ptr_eq(v, start))
}

/// 变量表过滤 + 排序：去掉内部变量与 `_` 前缀的隐藏变量。
fn visible_vars(map: HashMap<String, Value>) -> Vec<(String, Value)> {
    let mut vars: Vec<(String, Value)> = map
        .into_iter()
        .filter(|(name, _)| !name.starts_with('_') && !INTERNAL_VARS.contains(&name.as_str()))
        .collect();
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    vars
}

/// 运行结束后的变量快照：没有暂停帧时，用执行帧 / 文件实例根 / 库模块的变量表构造
/// 与暂停现场同名的三组作用域（函数名 / 文件作用域 / 库作用域），供面板「调试运行」复用。
pub fn scopes_from_maps(
    func_name: &str,
    locals: &HashMap<String, Value>,
    file_vars: &HashMap<String, Value>,
    lib_vars: &HashMap<String, Value>,
) -> Vec<ScopeSnapshot> {
    let name = if func_name.trim().is_empty() {
        "函数".to_string()
    } else {
        func_name.trim().to_string()
    };
    let mut out = vec![build_scope(
        &name,
        "func",
        visible_vars(locals.clone()),
        None,
    )];
    let file: Vec<(String, Value)> = visible_vars(file_vars.clone());
    if !file.is_empty() {
        out.push(build_scope("文件作用域变量", "file", file, None));
    }
    let lib_raw: Vec<(String, Value)> = visible_vars(lib_vars.clone());
    if !lib_raw.is_empty() {
        out.push(build_scope("库作用域变量", "lib", lib_raw, None));
    }
    out
}

/// 在暂停现场改写一个变量，返回改写后的快照。
///
/// 值按「JSON 字面量 → `%变量%` 引用 → 裸文本」三级解析，与调试控制台的输入习惯一致：
/// `1` / `true` / `[1,2]` / `"文本"` 得到对应类型，`%甲%` 取现有变量，其余按文本写入。
pub fn set_variable(
    ctx: &ExecCtx,
    scope: &str,
    name: &str,
    value_text: &str,
) -> Result<VarSnapshot, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("变量名不能为空".to_string());
    }
    if name.starts_with('_') {
        return Err("不能修改以 _ 开头的内部变量".to_string());
    }
    if is_sensitive(name) {
        return Err("敏感字段不允许在调试器里改写（避免把脱敏值写回真实变量）".to_string());
    }
    let text = value_text.trim();
    if text.is_empty() {
        return Err("值不能为空：清空请显式写成 null".to_string());
    }
    let max_chars = settings::dap_eval_max_chars();
    if text.chars().count() > max_chars {
        return Err(format!("值过长：最多 {max_chars} 个字符"));
    }
    let value = parse_set_value(ctx, text)?;
    // 文件作用域写文件实例根，库作用域写库模块；函数作用域在当前执行帧
    // （assign 会沿链写最近的定义处）。
    let frame = &ctx.val.scope;
    let target = match scope {
        "func" => frame.clone(),
        "file" => file_scope_of(frame).unwrap_or_else(|| ctx.val.root()),
        "lib" => frame.nearest_module().unwrap_or_else(|| ctx.val.root()),
        other => return Err(format!("未知作用域「{other}」：只支持 func / file / lib")),
    };
    target.assign(name, value.clone());
    let this = frame.self_class();
    Ok(snapshot(name, &value, 1, this.as_ref()))
}

fn parse_set_value(ctx: &ExecCtx, text: &str) -> Result<Value, String> {
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
        return Ok(crate::runtime::core::value::convert::json_to_value(&parsed));
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > 2 && chars[0] == '%' && chars[chars.len() - 1] == '%' {
        let inner: String = chars[1..chars.len() - 1].iter().collect();
        if let Some(value) = ctx.val.get(&inner) {
            return Ok(value);
        }
        return Err(format!("变量不存在：{inner}"));
    }
    Ok(Value::Str(text.to_string()))
}

#[derive(Clone, Copy)]
struct SnapLimits {
    max_depth: usize,
    max_per: usize,
    remaining: usize,
}

impl SnapLimits {
    fn default_dap() -> SnapLimits {
        SnapLimits {
            max_depth: settings::dap_vars_max_depth(),
            max_per: settings::dap_vars_max_per_level(),
            remaining: usize::MAX,
        }
    }

    fn take(&mut self) -> bool {
        if self.remaining == 0 {
            return false;
        }
        if self.remaining != usize::MAX {
            self.remaining -= 1;
        }
        true
    }
}

fn build_scope(
    name: &str,
    key: &str,
    vars: Vec<(String, Value)>,
    this: Option<&Arc<ClassInstance>>,
) -> ScopeSnapshot {
    let mut limits = SnapLimits::default_dap();
    build_scope_limited(name, key, vars, this, &mut limits)
}

fn build_scope_limited(
    name: &str,
    key: &str,
    vars: Vec<(String, Value)>,
    this: Option<&Arc<ClassInstance>>,
    limits: &mut SnapLimits,
) -> ScopeSnapshot {
    let total = vars.len();
    let max_per = limits.max_per;
    let mut snap = ScopeSnapshot {
        name: name.to_string(),
        key: key.to_string(),
        vars: Vec::new(),
        note: None,
    };
    for (var_name, value) in vars.into_iter().take(max_per) {
        snap.vars
            .push(snapshot_limited(&var_name, &value, 1, this, limits));
    }
    if total > max_per {
        snap.note = Some(format!(
            "变量较多（共 {} 个），只列出前 {} 个；请继续用断点缩小范围",
            total, max_per
        ));
    }
    snap
}

fn snapshot(
    name: &str,
    value: &Value,
    depth: usize,
    this: Option<&Arc<ClassInstance>>,
) -> VarSnapshot {
    snapshot_limited(name, value, depth, this, &mut SnapLimits::default_dap())
}

#[allow(clippy::only_used_in_recursion)]
fn snapshot_limited(
    name: &str,
    value: &Value,
    depth: usize,
    this: Option<&Arc<ClassInstance>>,
    limits: &mut SnapLimits,
) -> VarSnapshot {
    let mut snap = VarSnapshot {
        name: name.to_string(),
        shown: String::new(),
        type_name: type_name(value).to_string(),
        has_children: false,
        children: Vec::new(),
        note: None,
    };
    if is_sensitive(name) {
        snap.shown = "<已脱敏>".to_string();
        snap.note = Some("敏感字段不显示具体值".to_string());
        return snap;
    }
    if !limits.take() {
        snap.note = Some("变量内容过多，已省略部分项".to_string());
        return snap;
    }
    match value {
        Value::List(items) => {
            let len = items.len();
            snap.shown = format!("列表（{} 项）", len);
            if len == 0 {
                return snap;
            }
            snap.has_children = true;
            if depth >= limits.max_depth {
                snap.note = Some(depth_note(limits.max_depth));
                return snap;
            }
            let mut kids = Vec::new();
            for (index, item) in items.iter().take(limits.max_per).enumerate() {
                kids.push(snapshot_limited(
                    &index.to_string(),
                    &item,
                    depth + 1,
                    this,
                    limits,
                ));
            }
            snap.children = kids;
            if len > limits.max_per {
                snap.note = Some(limit_note(len, limits.max_per));
            }
        }
        Value::Tuple(items) => {
            let len = items.len();
            snap.shown = format!("列表（{} 项）", len);
            if len == 0 {
                return snap;
            }
            snap.has_children = true;
            if depth >= limits.max_depth {
                snap.note = Some(depth_note(limits.max_depth));
                return snap;
            }
            let mut kids = Vec::new();
            for (index, item) in items.iter().take(limits.max_per).enumerate() {
                kids.push(snapshot_limited(
                    &index.to_string(),
                    item,
                    depth + 1,
                    this,
                    limits,
                ));
            }
            snap.children = kids;
            if len > limits.max_per {
                snap.note = Some(limit_note(len, limits.max_per));
            }
        }
        Value::Map(map) => {
            let len = map.len();
            snap.shown = format!("映射（{} 项）", len);
            if len == 0 {
                return snap;
            }
            snap.has_children = true;
            if depth >= limits.max_depth {
                snap.note = Some(depth_note(limits.max_depth));
                return snap;
            }
            let mut kids = Vec::new();
            for (key, item) in map.iter().take(limits.max_per) {
                kids.push(snapshot_limited(&key, &item, depth + 1, this, limits));
            }
            snap.children = kids;
            if len > limits.max_per {
                snap.note = Some(limit_note(len, limits.max_per));
            }
        }
        Value::Class(class) => {
            snap.shown = match class.local_value.class_name() {
                Some(class_name) => format!("类 {}", class_name),
                None => "类实例".to_string(),
            };
            let mut members: Vec<(String, Value)> =
                class.local_value.get_all().into_iter().collect();
            members.sort_by(|a, b| a.0.cmp(&b.0));
            if members.is_empty() {
                return snap;
            }
            snap.has_children = true;
            if depth >= limits.max_depth {
                snap.note = Some(depth_note(limits.max_depth));
                return snap;
            }
            let mut kids = Vec::new();
            for (key, item) in members.into_iter().take(limits.max_per) {
                kids.push(snapshot_limited(&key, &item, depth + 1, this, limits));
            }
            snap.children = kids;
        }
        Value::Error(error) => {
            snap.shown = error.text();
            snap.has_children = !error.details.is_empty();
            if snap.has_children && depth >= limits.max_depth {
                snap.note = Some(depth_note(limits.max_depth));
                snap.has_children = false;
            }
        }
        other => {
            snap.shown = scalar_text(other);
        }
    }
    snap
}

fn scalar_text(value: &Value) -> String {
    let text = match value {
        Value::Null => "null".to_string(),
        Value::Str(s) => s.clone(),
        Value::Bytes(bytes) => format!("<二进制 {} 字节>", bytes.len()),
        Value::Func(_) => "<函数>".to_string(),
        Value::Ptr(_) => "<指针>".to_string(),
        Value::Task(_) => "<任务>".to_string(),
        Value::Ctx(_) => "<上下文>".to_string(),
        other => crate::runtime::core::value::convert::any_to_string(other),
    };
    truncate(text)
}

fn truncate(text: String) -> String {
    const MAX: usize = 512;
    let count = text.chars().count();
    if count <= MAX {
        return text;
    }
    let head: String = text.chars().take(MAX).collect();
    format!("{}…（共 {} 个字符）", head, count)
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "空值",
        Value::Bool(_) => "布尔",
        Value::Number(_) => "数值",
        Value::Str(_) => "文本",
        Value::Bytes(_) => "二进制",
        Value::List(_) => "列表",
        Value::Tuple(_) => "参数组",
        Value::Map(_) => "映射",
        Value::Class(_) => "类",
        Value::Func(_) => "函数",
        Value::Ptr(_) => "指针",
        Value::Time(_) => "时间",
        Value::Error(_) => "错误",
        Value::Result(_) => "结果",
        Value::Task(_) => "任务",
        Value::Ctx(_) => "上下文",
    }
}

fn depth_note(max_depth: usize) -> String {
    format!("超过深度限制（{} 层），仅展开到此", max_depth)
}

fn limit_note(total: usize, max_per: usize) -> String {
    format!("超过每层上限（共 {} 项，最多显示 {} 项）", total, max_per)
}

/// 敏感字段名：命中后只显示脱敏占位，绝不把值写入日志或 trace。
pub fn is_sensitive(name: &str) -> bool {
    let lower = name.to_lowercase();
    const KEYS: [&str; 12] = [
        "password",
        "passwd",
        "pwd",
        "secret",
        "token",
        "authorization",
        "cookie",
        "session",
        "apikey",
        "api_key",
        "credential",
        "private_key",
    ];
    if KEYS.iter().any(|key| lower.contains(key)) {
        return true;
    }
    const CN: [&str; 5] = ["密码", "密钥", "秘钥", "令牌", "凭证"];
    CN.iter().any(|key| name.contains(key))
}
/// 在暂停线程上执行一个受限表达式。
///
/// 允许的写法：普通变量名、%变量% 插值、`[算术]` 表达式、条件表达式。禁止
/// $函数...$ 调用与赋值；任何失败都返回中文错误，不会影响正在调试的会话。
pub fn eval(ctx: &ExecCtx, expr: &str) -> Result<EvalOutcome, String> {
    let text = expr.trim();
    if text.is_empty() {
        return Err("表达式为空：请提供变量名或算式".to_string());
    }
    let max_chars = settings::dap_eval_max_chars();
    if text.chars().count() > max_chars {
        return Err(format!("表达式过长：最多 {max_chars} 个字符"));
    }
    if text.contains('$') {
        return Err("调试求值不支持 $函数…$ 调用：只能读取变量、做算术或条件判断".to_string());
    }
    if has_assignment(text) {
        return Err("调试求值不支持赋值：只能读取变量或计算表达式".to_string());
    }

    let wall_ms = settings::dap_eval_wall_ms();
    let quota = Arc::new(crate::security::quota::Quota::new(
        settings::dap_eval_fuel(),
        wall_ms,
        0,
    ));
    let _guard = crate::security::quota::enter(quota.clone());
    let started = Instant::now();
    let result = if text.starts_with('[') {
        eval_arith(ctx, text)
    } else if looks_like_condition(text) {
        eval_condition(ctx, text)
    } else if needs_arith(text) {
        eval_arith(ctx, &format!("[{}]", text))
    } else {
        eval_text(ctx, text)
    };
    if started.elapsed() > Duration::from_millis(wall_ms) {
        return Err(format!("求值超时：超过 {wall_ms}ms 限制"));
    }
    if let Some(kind) = quota.exceeded() {
        return Err(format!("求值被中止：{}", kind.message()));
    }
    result
}

fn eval_arith(ctx: &ExecCtx, text: &str) -> Result<EvalOutcome, String> {
    let errors: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let reporter = |_line: &str, message: &str| {
        errors.borrow_mut().push(message.to_string());
    };
    let value = count::run_count_text(&ctx.val, &Value::Str(text.to_string()), Some(&reporter));
    if let Some(message) = errors.borrow_mut().pop() {
        return Err(format!("表达式求值失败：{}", message));
    }
    let shown = crate::runtime::core::value::convert::any_to_string(&value);
    if matches!(value, Value::Str(_)) && shown == text {
        return Err(format!("无法识别的表达式：{}", text));
    }
    Ok(EvalOutcome {
        text: shown,
        type_name: type_name(&value).to_string(),
    })
}

fn eval_text(ctx: &ExecCtx, text: &str) -> Result<EvalOutcome, String> {
    // 裸变量名直接沿作用域链取值；日志点的 {x} 就属于这种写法。
    if !text.contains('%') {
        if let Some(value) = ctx.val.get(text) {
            return Ok(EvalOutcome {
                text: crate::runtime::core::value::convert::any_to_string(&value),
                type_name: type_name(&value).to_string(),
            });
        }
    }
    let value = template::dic_val_text(&ctx.val, &Value::Str(text.to_string()));
    let shown = crate::runtime::core::value::convert::any_to_string(&value);
    if matches!(value, Value::Str(_)) && shown == text && text.contains('%') {
        return Err(format!("无法识别的表达式：{}（变量可能不存在）", text));
    }
    Ok(EvalOutcome {
        text: shown,
        type_name: type_name(&value).to_string(),
    })
}

fn eval_condition(ctx: &ExecCtx, text: &str) -> Result<EvalOutcome, String> {
    let resolve = |name: &str| -> String {
        crate::runtime::core::value::convert::any_to_string(&template::dic_val_text(
            &ctx.val,
            &Value::Str(name.to_string()),
        ))
    };
    let text = crate::runtime::exec::interp::strip_cond_brackets(text.trim());
    let ok = cond::eval(text, &resolve).map_err(|e| format!("条件表达式无效：{}", e))?;
    Ok(EvalOutcome {
        text: if ok {
            "真".to_string()
        } else {
            "假".to_string()
        },
        type_name: "布尔".to_string(),
    })
}

/// 去掉 %变量% 之后剩下的字面部分，用于判断运算符是否出现在变量名之外。
fn outside_percent(text: &str) -> String {
    let mut out = String::new();
    let mut in_var = false;
    for ch in text.chars() {
        if ch == '%' {
            in_var = !in_var;
            continue;
        }
        if !in_var {
            out.push(ch);
        }
    }
    out
}

fn needs_arith(text: &str) -> bool {
    outside_percent(text)
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^'))
}

fn looks_like_condition(text: &str) -> bool {
    let plain = outside_percent(text);
    ["==", "!=", ">=", "<=", "~=", "'", ">", "<", "&", "|"]
        .iter()
        .any(|op| plain.contains(op))
}

fn has_assignment(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut prev = '\0';
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '=' {
            let next = chars.get(index + 1).copied().unwrap_or('\0');
            let before_ok = !matches!(prev, '=' | '<' | '>' | '!' | '~');
            if before_ok && next != '=' {
                return true;
            }
        }
        prev = ch;
        index += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    fn map_var(items: Vec<(&str, Value)>) -> Value {
        let mut map = IndexMap::new();
        for (key, value) in items {
            map.insert(key.to_string(), value);
        }
        Value::map(map)
    }

    #[test]
    fn nested_map_redacts_sensitive_member() {
        let value = map_var(vec![
            ("名字", Value::Str("小明".to_string())),
            ("密码", Value::Str("secret".to_string())),
        ]);
        let snap = snapshot("账号", &value, 1, None);
        assert_eq!(snap.shown, "映射（2 项）");
        assert!(snap.has_children);
        let name = snap
            .children
            .iter()
            .find(|item| item.name == "名字")
            .expect("名字成员");
        assert_eq!(name.shown, "小明");
        let secret = snap
            .children
            .iter()
            .find(|item| item.name == "密码")
            .expect("密码成员");
        assert_eq!(secret.shown, "<已脱敏>");
        assert_eq!(secret.note.as_deref(), Some("敏感字段不显示具体值"));
    }

    #[test]
    fn detailed_snapshot_expands_nested_maps() {
        let inner = map_var(vec![
            ("甲", Value::Str("一".to_string())),
            ("密码", Value::Str("secret".to_string())),
        ]);
        let outer = map_var(vec![("账号", inner)]);
        let mut limits = SnapLimits {
            max_depth: 8,
            max_per: 200,
            remaining: 4000,
        };
        let snap = snapshot_limited("数据", &outer, 1, None, &mut limits);
        let inner_snap = &snap.children[0];
        assert_eq!(inner_snap.name, "账号");
        assert!(inner_snap
            .children
            .iter()
            .any(|v| v.name == "甲" && v.shown == "一"));
        assert!(inner_snap
            .children
            .iter()
            .any(|v| v.name == "密码" && v.shown == "<已脱敏>"));
    }

    #[test]
    fn list_children_stop_at_configured_depth() {
        let inner = Value::list(vec![Value::Str("a".to_string())]);
        let value = Value::list(vec![inner]);
        let snap = snapshot("items", &value, 1, None);
        assert_eq!(snap.shown, "列表（1 项）");
        let child = &snap.children[0];
        assert!(child.has_children);
        assert!(child.children.is_empty(), "深度 2 是上限，不再展开");
        assert!(child.note.as_deref().unwrap_or("").contains("深度限制"));
    }
}
