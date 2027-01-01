use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use crate::runtime::num::count;
use crate::runtime::core::model::{ExecCtx, SingleValue, SysState};
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::{DicVal, ErrorValue, ResultValue, Val, Value};

/// 空值判定集合。
fn is_null_like(s: &str) -> bool {
    matches!(
        s,
        "null" | "false" | "{}" | "[]" | "NaN" | "undefined" | " " | ""
    )
}

/// 匹配整数：Number 须为整数，文本按 i64 解析（D11）。
fn is_int_like(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(n)) => crate::runtime::core::value::number::is_integer(n),
        Some(Value::Str(s)) => s.trim().parse::<i64>().is_ok(),
        _ => false,
    }
}

/// 匹配数字：Number 恒真，文本按 number::parse 解析（D11）。
fn is_num_like(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(_)) => true,
        Some(Value::Str(s)) => crate::runtime::core::value::number::parse(s).is_some(),
        _ => false,
    }
}

/// 内置函数「判断」实现。
pub(crate) fn eval_cond(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw_after = match &d.raw {
        Some(r) => r.string_after(1),
        None => d.inputs.string_after(1),
    };
    let resolve = |operand: &str| -> String {
        let c = count::run_count_text(&d.v, &Value::Str(operand.to_string()), None);
        any_to_string(&crate::runtime::render::template::dic_val_text(&d.v, &c))
    };
    match crate::lang::cond::eval(&raw_after, &resolve) {
        Ok(v) => Ok(Value::Bool(v)),
        Err(e) => Err(super::err(e)),
    }
}

/// 内置函数「判断空值」实现。
pub(crate) fn is_null_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(is_null_like(&d.inputs.string(1))))
}

/// 内置函数「判断值」实现。
pub(crate) fn has_text_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(!is_null_like(&d.inputs.string(1))))
}

/// 内置函数「是空」实现。
pub(crate) fn is_empty_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(matches!(d.inputs.get(1), Some(Value::Null))))
}

/// 内置函数「是空文本」实现。
pub(crate) fn is_empty_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(match d.inputs.get(1) {
        Some(Value::Null) => true,
        Some(Value::Str(s)) => s.is_empty(),
        _ => false,
    }))
}

/// 内置函数「匹配整数」实现。
pub(crate) fn match_int(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(is_int_like(d.inputs.get(1))))
}

/// 内置函数「匹配数字」实现。
pub(crate) fn match_number(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(is_num_like(d.inputs.get(1))))
}

/// 内置函数「STOP」实现。
pub(crate) fn STOP(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Err(super::err("STOP"))
}

/// 内置函数「报错」实现。
pub(crate) fn report_error(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // 消息按空格拼回整段：`$报错 全局数据库未连接：请先设置全局变量$` 这类多词消息不能被切成多参。
    let msg = d.inputs.string_after(1);
    let msg = msg.trim();
    if msg.is_empty() {
        Err(super::err("主动报错"))
    } else {
        Err(super::err(msg))
    }
}

/// 内置函数「抛出」实现。
pub(crate) fn throw_error(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if let Some(Value::Error(e)) = d.inputs.get(1) {
        return Err(super::err(e.encode()));
    }
    let a = d.inputs.string(1);
    let b = d.inputs.string(2);
    if a.is_empty() && b.is_empty() {
        return Err(super::err("主动报错"));
    }
    let (kind, msg) = if b.is_empty() {
        (String::new(), a)
    } else {
        (a, b)
    };
    let mut err = ErrorValue::new(kind, msg);
    if let Some(v) = d.inputs.get(3) {
        let map = match v {
            Value::Map(m) => Some(m.snapshot()),
            Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
                Ok(serde_json::Value::Object(o)) => {
                    let mut m = indexmap::IndexMap::new();
                    for (k, val) in o {
                        m.insert(k, crate::runtime::core::value::convert::json_to_value(&val));
                    }
                    Some(m)
                }
                _ => None,
            },
            _ => None,
        };
        match map {
            Some(m) => err.details = m,
            None => return Err(super::err("抛出：详情必须是 JSON 对象")),
        }
    }
    Err(super::err(err.encode()))
}

/// 内置函数「错误链」实现。
pub(crate) fn error_chain(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match d.inputs.get(1) {
        Some(Value::Error(e)) => Ok(Value::Str(e.chain_text())),
        Some(v) => Ok(Value::Str(any_to_string(v))),
        None => Ok(Value::Str(String::new())),
    }
}

/// 内置函数「成功」实现。
pub(crate) fn make_success(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let value = match d.inputs.get(2) {
        Some(_) => Value::Str(d.inputs.string_after(1)),
        None => match d.inputs.get(1) {
            Some(v) => v.clone(),
            None => Value::Str(String::new()),
        },
    };
    Ok(Value::Result(ResultValue::ok(value)))
}

/// 内置函数「失败」实现。
pub(crate) fn make_failure(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if let Some(Value::Error(e)) = d.inputs.get(1) {
        return Ok(Value::Result(ResultValue::fail(e.clone())));
    }
    let a = d.inputs.string(1);
    let b = d.inputs.string(2);
    let (kind, msg) = if b.is_empty() {
        ("运行时".to_string(), a)
    } else {
        (a, b)
    };
    let msg = if msg.is_empty() {
        "失败".to_string()
    } else {
        msg
    };
    let mut err = ErrorValue::new(kind, msg);
    if let Some(v) = d.inputs.get(3) {
        let map = match v {
            Value::Map(m) => Some(m.snapshot()),
            Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
                Ok(serde_json::Value::Object(o)) => {
                    let mut m = indexmap::IndexMap::new();
                    for (k, val) in o {
                        m.insert(k, crate::runtime::core::value::convert::json_to_value(&val));
                    }
                    Some(m)
                }
                _ => None,
            },
            _ => None,
        };
        match map {
            Some(m) => err.details = m,
            None => return Err(super::err("失败：详情必须是 JSON 对象")),
        }
    }
    Ok(Value::Result(ResultValue::fail(std::sync::Arc::new(err))))
}

/// 内置函数「跳行」实现。
pub(crate) fn skip_line(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(String::new()))
}

/// 内置函数「回调」实现。
pub(crate) fn invoke_callback(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let trigger = d.inputs.string_after(1);
    let list = match d.v.scope.get("Class") {
        Some(Value::Class(c)) => c.dic_funcs.get("内部").cloned().unwrap_or_default(),
        _ => d.dic.dic_funcs.get("内部").cloned().unwrap_or_default(),
    };
    let m = crate::runtime::exec::interp::run_for(&list, &trigger, 0);
    let hit = match &m {
        Some((_, _, i)) => list.get(*i),
        None => None,
    };
    let owner = hit.and_then(|e| e.owner.clone());
    let source_lib = hit.and_then(|e| e.source_lib.clone());
    let (text, tstr) = match m {
        Some((t, tt, _)) => (t, tt),
        None => (Vec::new(), String::new()),
    };
    let funcv = Val::arc();
    funcv.set_call_frame(true);
    funcv.reset(d.v.scope.get_all());
    let module_name = module_name(d, owner.as_deref(), source_lib.as_deref());
    if let Some(name) = module_name.as_deref() {
        funcv.set_parent(Some(crate::runtime::dict::runner::lib_module(name)));
    }
    funcv.set("触发词", Value::Str(trigger.clone()));
    funcv.set("触发", Value::Str(tstr.clone()));
    crate::runtime::exec::interp::run_trigger(&trigger, &tstr, &funcv);
    let ctx = child_ctx(d.dic.clone(), d.v.root().clone(), funcv, owner);
    let out = crate::runtime::exec::interp::dic_run_line_boundary(&ctx, &text, &[]);
    Ok(Value::Str(out))
}

/// 内置函数「重定向触发词」实现。
pub(crate) fn redirect_trigger(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if !d.dic.in_header.load(Ordering::Relaxed) {
        return Err(super::err("重定向触发词：仅允许在词库头部使用"));
    }
    let text = d.inputs.string(1);
    if text.is_empty() {
        return Err(super::err("重定向触发词：触发词不能为空"));
    }
    d.v.scope.set("触发词", Value::Str(text.clone()));
    crate::runtime::exec::interp::run_trigger(&text, &text, &d.v.scope);
    Ok(Value::Str(String::new()))
}

/// 内置函数「继续执行」实现。
pub(crate) fn continue_exec(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if !d.in_trigger {
        return Err(super::err("继续执行：仅允许在正则触发词下使用"));
    }
    let cur = match d.v.scope.get_raw("_触发词下标_") {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64_lossy(&n).unwrap_or(0),
        _ => 0,
    };
    let trigger = d.v.scope.get_str("触发词");
    let data = d.dic.clone();
    let idx = data.get_trigger_index();
    let list = &data.dic;
    let (_text, mt, next_idx) =
        match crate::runtime::exec::interp::run_for_indexed(&idx, list, &trigger, (cur + 1).max(0) as usize) {
            Some(t) => t,
            None => return Ok(Value::Str(String::new())),
        };
    d.v.scope
        .set_raw("_触发词下标_", Value::number(next_idx));
    d.v.scope.set("触发", Value::Str(mt.clone()));
    crate::runtime::exec::interp::run_trigger(&trigger, &mt, &d.v.scope);
    let owner = list.get(next_idx).and_then(|e| e.owner.clone());
    let entry = list.get(next_idx).cloned();
    let ctx = child_ctx(data, d.v.root().clone(), d.v.scope.clone(), owner);
    Ok(Value::Str(match entry {
        Some(entry) => crate::runtime::exec::interp::dic_run_entry(&ctx, &entry),
        None => String::new(),
    }))
}

/// 当前执行上下文所属的库模块名：优先命中词条的 owner，其次按 _词库路径_ 归属。
fn module_name(
    d: &crate::runtime::core::inputs::DicInputs,
    owner: Option<&str>,
    source_lib: Option<&str>,
) -> Option<String> {
    if let Some(o) = owner {
        return Some(o.to_string());
    }
    if let Some(s) = source_lib {
        return Some(s.to_string());
    }
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(p)) => crate::runtime::dict::runner::lib_name_of_path(&p),
        _ => None,
    }
}

/// 以共享作用域基座构造子执行上下文（owner 为所进入词条的库归属）。
fn child_ctx(
    dic: std::sync::Arc<crate::runtime::core::model::BuildValue>,
    parent: std::sync::Arc<Val>,
    p: std::sync::Arc<Val>,
    owner: Option<std::sync::Arc<str>>,
) -> ExecCtx {
    if p.parent().is_none() {
        p.set_parent(Some(parent));
    }
    ExecCtx {
        dic,
        val: DicVal { scope: p },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: AtomicI64::new(0),
        owner,
        caller_p: None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn match_int_and_match_num_predicates() {
        let isint = |s: &str| run(&format!("\n[f]main\nh:{}\n$匹配整数 %h%$\n", s));
        assert_eq!(isint("123"), "true");
        assert_eq!(isint("-45"), "true");
        assert_eq!(isint("+7"), "true");
        assert_eq!(isint("007"), "true");
        assert_eq!(isint("1.5"), "false");
        assert_eq!(isint("abc"), "false");
        assert_eq!(isint(""), "false");
        // 数字字面量已统一为 f64 数值：有限且无小数即为整数（D11）。
        assert_eq!(isint("99999999999999999999"), "true");
        assert_eq!(isint("٣"), "false");

        let isnum = |s: &str| run(&format!("\n[f]main\nh:{}\n$匹配数字 %h%$\n", s));
        assert_eq!(isnum("1.5"), "true");
        assert_eq!(isnum("123"), "true");
        assert_eq!(isnum("1e3"), "true");
        assert_eq!(isnum("abc"), "false");
        assert_eq!(isnum(""), "false");
    }
}
