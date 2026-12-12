//! DAP 变量视图与受限表达式求值。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::cond;
use crate::count;
use crate::debug::{EvalOutcome, PauseHost, ScopeSnapshot, VarSnapshot};
use crate::model::{ClassInstance, ExecCtx};
use crate::settings;
use crate::template;
use crate::util;
use crate::value::Value;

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

/// 抓取暂停帧的作用域快照：局部、参数（有才给）、全局。
pub fn scopes(ctx: &ExecCtx) -> Vec<ScopeSnapshot> {
    let frame = &ctx.val.scope;
    let all = frame.get_all();
    let this = frame.self_class();

    let mut locals: Vec<(String, Value)> = Vec::new();
    let mut params: Vec<(String, Value)> = Vec::new();
    for (name, value) in all {
        if is_param_name(&name) {
            params.push((name, value));
        } else {
            locals.push((name, value));
        }
    }
    locals.sort_by(|a, b| a.0.cmp(&b.0));
    params.sort_by(|a, b| a.0.cmp(&b.0));

    // 词库顶层赋值会落到模块作用域而不是实例根帧，必须沿链合并才能看到。
    let mut globals: Vec<(String, Value)> = ctx
        .val
        .root()
        .get_all_chain()
        .into_iter()
        .filter(|(name, _)| !name.starts_with('_'))
        .collect();
    globals.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = vec![build_scope("局部", "local", locals, this.as_ref())];
    if !params.is_empty() {
        out.push(build_scope("参数", "args", params, this.as_ref()));
    }
    out.push(build_scope("全局", "global", globals, this.as_ref()));
    out
}

/// 运行结束后的变量快照：没有暂停帧时，用执行帧与实例根的变量表构造
/// 与 DAP 同名的作用域（局部 / 参数 / 全局），供面板「调试运行」变量列表复用。
pub fn scopes_from_maps(
    locals: &HashMap<String, Value>,
    globals: &HashMap<String, Value>,
) -> Vec<ScopeSnapshot> {
    let mut local_vars: Vec<(String, Value)> = Vec::new();
    let mut params: Vec<(String, Value)> = Vec::new();
    for (name, value) in locals {
        let pair = (name.clone(), value.clone());
        if is_param_name(name) {
            params.push(pair);
        } else {
            local_vars.push(pair);
        }
    }
    local_vars.sort_by(|a, b| a.0.cmp(&b.0));
    params.sort_by(|a, b| a.0.cmp(&b.0));

    let mut global_vars: Vec<(String, Value)> = globals
        .iter()
        .filter(|(name, _)| !name.starts_with('_'))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    global_vars.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = vec![build_scope("局部", "local", local_vars, None)];
    if !params.is_empty() {
        out.push(build_scope("参数", "args", params, None));
    }
    out.push(build_scope("全局", "global", global_vars, None));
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
        return Err("值不能为空：清空请显式写成 空 或 null".to_string());
    }
    if text.chars().count() > settings::DAP_EVAL_MAX_CHARS {
        return Err(format!(
            "值过长：最多 {} 个字符",
            settings::DAP_EVAL_MAX_CHARS
        ));
    }
    let value = parse_set_value(ctx, text)?;
    // 全局作用域写实例根；局部与参数都在当前执行帧（assign 会沿链写最近的定义处）。
    let target = if scope == "global" {
        ctx.val.root()
    } else {
        ctx.val.scope.clone()
    };
    target.assign(name, value.clone());
    let this = ctx.val.scope.self_class();
    Ok(snapshot(name, &value, 1, this.as_ref()))
}

fn parse_set_value(ctx: &ExecCtx, text: &str) -> Result<Value, String> {
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
        return Ok(util::json_to_value(&parsed));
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

fn build_scope(
    name: &str,
    key: &str,
    vars: Vec<(String, Value)>,
    this: Option<&Arc<ClassInstance>>,
) -> ScopeSnapshot {
    let total = vars.len();
    let mut snap = ScopeSnapshot {
        name: name.to_string(),
        key: key.to_string(),
        vars: Vec::new(),
        note: None,
    };
    for (var_name, value) in vars.into_iter().take(settings::DAP_VARS_MAX_PER_LEVEL) {
        snap.vars.push(snapshot(&var_name, &value, 1, this));
    }
    if total > settings::DAP_VARS_MAX_PER_LEVEL {
        snap.note = Some(format!(
            "变量较多（共 {} 个），只列出前 {} 个；请继续用断点缩小范围",
            total,
            settings::DAP_VARS_MAX_PER_LEVEL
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
    match value {
        Value::List(items) | Value::Tuple(items) => {
            snap.shown = format!("列表（{} 项）", items.len());
            if items.is_empty() {
                return snap;
            }
            snap.has_children = true;
            if depth >= settings::DAP_VARS_MAX_DEPTH {
                snap.note = Some(depth_note());
                return snap;
            }
            let mut kids = Vec::new();
            for (index, item) in items
                .iter()
                .take(settings::DAP_VARS_MAX_PER_LEVEL)
                .enumerate()
            {
                kids.push(snapshot(&index.to_string(), item, depth + 1, this));
            }
            snap.children = kids;
            if items.len() > settings::DAP_VARS_MAX_PER_LEVEL {
                snap.note = Some(limit_note(items.len()));
            }
        }
        Value::Map(map) => {
            snap.shown = format!("映射（{} 项）", map.len());
            if map.is_empty() {
                return snap;
            }
            snap.has_children = true;
            if depth >= settings::DAP_VARS_MAX_DEPTH {
                snap.note = Some(depth_note());
                return snap;
            }
            let mut kids = Vec::new();
            for (key, item) in map.iter().take(settings::DAP_VARS_MAX_PER_LEVEL) {
                kids.push(snapshot(key, item, depth + 1, this));
            }
            snap.children = kids;
            if map.len() > settings::DAP_VARS_MAX_PER_LEVEL {
                snap.note = Some(limit_note(map.len()));
            }
        }
        Value::Class(class) => {
            snap.shown = match class.local_value.class_name() {
                Some(class_name) => format!("类 {}", class_name),
                None => "类实例".to_string(),
            };
            let mut members: Vec<(String, Value)> = class.local_value.get_all().into_iter().collect();
            members.sort_by(|a, b| a.0.cmp(&b.0));
            if members.is_empty() {
                return snap;
            }
            snap.has_children = true;
            if depth >= settings::DAP_VARS_MAX_DEPTH {
                snap.note = Some(depth_note());
                return snap;
            }
            let mut kids = Vec::new();
            for (key, item) in members.into_iter().take(settings::DAP_VARS_MAX_PER_LEVEL) {
                kids.push(snapshot(&key, &item, depth + 1, this));
            }
            snap.children = kids;
        }
        Value::Error(error) => {
            snap.shown = error.text();
            snap.has_children = !error.details.is_empty();
            if snap.has_children && depth >= settings::DAP_VARS_MAX_DEPTH {
                snap.note = Some(depth_note());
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
        Value::Null => "空".to_string(),
        Value::Str(s) => s.clone(),
        Value::Bytes(bytes) => format!("<二进制 {} 字节>", bytes.len()),
        Value::Func(_) => "<函数>".to_string(),
        Value::Ptr(_) => "<指针>".to_string(),
        other => util::any_to_string(other),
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
        Value::Int(_) => "整数",
        Value::Float(_) => "浮点数",
        Value::Decimal(_) => "十进制",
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
        Value::Task(_) => "任务",
    }
}

fn depth_note() -> String {
    format!(
        "超过调试器深度限制（{} 层），请先继续运行再展开",
        settings::DAP_VARS_MAX_DEPTH
    )
}

fn limit_note(total: usize) -> String {
    format!(
        "超过调试器每层上限（共 {} 项，最多显示 {} 项），请用分页参数 start/count 查看",
        total,
        settings::DAP_VARS_MAX_PER_LEVEL
    )
}

/// 参数在函数帧里的名字是 参数1、参数2…（命名参数用括号1、括号2…）。
fn is_param_name(name: &str) -> bool {
    let rest = match name
        .strip_prefix("参数")
        .or_else(|| name.strip_prefix("括号"))
    {
        Some(rest) => rest,
        None => return false,
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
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
/// 允许的写法：普通变量名、%变量% 插值、[算术] 表达式、条件表达式。禁止
/// $函数...$ 调用与赋值；任何失败都返回中文错误，不会影响正在调试的会话。
pub fn eval(ctx: &ExecCtx, expr: &str) -> Result<EvalOutcome, String> {
    let text = expr.trim();
    if text.is_empty() {
        return Err("表达式为空：请提供变量名或算式".to_string());
    }
    if text.chars().count() > settings::DAP_EVAL_MAX_CHARS {
        return Err(format!(
            "表达式过长：最多 {} 个字符",
            settings::DAP_EVAL_MAX_CHARS
        ));
    }
    if text.contains('$') {
        return Err("调试求值不支持 $函数…$ 调用：只能读取变量、做算术或条件判断".to_string());
    }
    if has_assignment(text) {
        return Err("调试求值不支持赋值：只能读取变量或计算表达式".to_string());
    }

    let quota = Arc::new(crate::quota::Quota::new(
        settings::DAP_EVAL_FUEL,
        settings::DAP_EVAL_WALL_MS,
        0,
    ));
    let _guard = crate::quota::enter(quota.clone());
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
    if started.elapsed() > Duration::from_millis(settings::DAP_EVAL_WALL_MS) {
        return Err(format!(
            "求值超时：超过 {}ms 限制",
            settings::DAP_EVAL_WALL_MS
        ));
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
    let shown = util::any_to_string(&value);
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
                text: util::any_to_string(&value),
                type_name: type_name(&value).to_string(),
            });
        }
    }
    let value = template::dic_val_text(&ctx.val, &Value::Str(text.to_string()));
    let shown = util::any_to_string(&value);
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
        util::any_to_string(&template::dic_val_text(
            &ctx.val,
            &Value::Str(name.to_string()),
        ))
    };
    let text = crate::interp::strip_cond_brackets(text.trim());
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

    #[test]
    fn probe_tmp_scope() {
        let text = "\n[JSON]a\na=@b[]\nb=?\n\n[JSON]b\na:a\n\n[函数]初始化\nc:yes\n\n[函数]main\na:@a\na.a+:@b{}\n%c%\\r\nc:no\n%c%\\r\n$b$\\r\n%a%\n\n[函数]b\n%a%\\r\na:bbb\n%c%";
        let run = crate::runner::dic_run_snapshot_timeout(text, "main", 0);
        let mut p_keys: Vec<String> = run.p.keys().cloned().collect();
        p_keys.sort();
        let mut g_keys: Vec<String> = run.globals.keys().cloned().collect();
        g_keys.sort();
        println!("OUTPUT={:?}", run.output);
        println!("P={:?}", p_keys);
        println!("G={:?}", g_keys);
        for s in scopes_from_maps(&run.p, &run.globals) {
            println!("SCOPE {} {:?}", s.name, s.vars.iter().map(|v| v.name.clone()).collect::<Vec<_>>());
        }
    }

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
