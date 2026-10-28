use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use super::reg;
use crate::count;
use crate::model::{ExecCtx, SingleValue, SysState};
use crate::util::any_to_string;
use crate::value::{DicVal, ErrorValue, Val, Value};

/// 空值判定集合。
fn is_null_like(s: &str) -> bool {
    matches!(
        s,
        "null" | "nil" | "false" | "{}" | "[]" | "空" | "NaN" | "undefined" | " " | ""
    )
}

/// 整段可解析为 i64（对齐原生 int_ok）：供 匹配整数 用。
fn is_int_like(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Int(_)) | Some(Value::Float(_)) => true,
        Some(Value::Str(s)) => s.parse::<i64>().is_ok(),
        _ => false,
    }
}

/// 整段可解析为 f64（对齐原生 float_ok）：供 匹配数字 用。
fn is_num_like(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Int(_)) | Some(Value::Float(_)) => true,
        Some(Value::Str(s)) => s.parse::<f64>().is_ok(),
        _ => false,
    }
}

fn bool_text(b: bool) -> String {
    if b { "true" } else { "false" }.to_string()
}

pub fn register() {
    reg("判断", 1, true, |d| {
        let raw_after = match &d.raw {
            Some(r) => r.string_after(1),
            None => d.inputs.string_after(1),
        };
        let resolve = |operand: &str| -> String {
            let c = count::run_count_text(&d.v, &Value::Str(operand.to_string()), None);
            any_to_string(&crate::template::dic_val_text(&d.v, &c))
        };
        match crate::cond::eval(&raw_after, &resolve) {
            Ok(true) => Ok(Value::Str("true".to_string())),
            Ok(false) => Ok(Value::Str("false".to_string())),
            Err(e) => Err(super::err(e)),
        }
    });

    reg("判断空值", 1, false, |d| {
        Ok(Value::Str(
            if is_null_like(&d.inputs.string(1)) {
                "true"
            } else {
                "false"
            }
            .to_string(),
        ))
    });

    reg("判断值", 1, false, |d| {
        Ok(Value::Str(
            if is_null_like(&d.inputs.string(1)) {
                "false"
            } else {
                "true"
            }
            .to_string(),
        ))
    });

    // L4：严格区分 Null 与空文本；旧 判断空值 保留启发式集合。
    reg("是空", 1, false, |d| {
        Ok(Value::Bool(matches!(d.inputs.get(1), Some(Value::Null))))
    });

    reg("是空文本", 1, false, |d| {
        Ok(Value::Bool(match d.inputs.get(1) {
            Some(Value::Null) => true,
            Some(Value::Str(s)) => s.is_empty(),
            _ => false,
        }))
    });

    reg("匹配整数", 1, false, |d| {
        Ok(Value::Str(bool_text(is_int_like(d.inputs.get(1)))))
    });

    reg("匹配数字", 1, false, |d| {
        Ok(Value::Str(bool_text(is_num_like(d.inputs.get(1)))))
    });

    reg("STOP", 0, false, |_d| Err(super::err("STOP")));

    reg("报错", 1, false, |d| {
        let msg = if d.inputs.len() >= 1 {
            d.inputs.string(1)
        } else {
            String::new()
        };
        if msg.is_empty() {
            Err(super::err("主动报错"))
        } else {
            Err(super::err(msg))
        }
    });

    // $抛出 信息$ 等价于 $报错 信息$；$抛出 类型 信息 [详情]$ 带上结构化字段；
    // $抛出 %错误%$ 原样重抛（保留位置与原因链）。
    reg("抛出", 3, false, |d| {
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
                Value::Map(m) => Some((**m).clone()),
                Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
                    Ok(serde_json::Value::Object(o)) => {
                        let mut m = indexmap::IndexMap::new();
                        for (k, val) in o {
                            m.insert(k, crate::util::json_to_value(&val));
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
    });

    // $错误链 %错误%$：外层错误在前，用 <- 连接原因。
    reg("错误链", 1, false, |d| match d.inputs.get(1) {
        Some(Value::Error(e)) => Ok(Value::Str(e.chain_text())),
        Some(v) => Ok(Value::Str(any_to_string(v))),
        None => Ok(Value::Str(String::new())),
    });

    reg("跳行", 1, false, |_d| Ok(Value::Str(String::new())));

    reg("回调", 1, true, |d| {
        let trigger = d.inputs.string_after(1);
        let list = match d.v.scope.get("Class") {
            Some(Value::Class(c)) => c.dic_funcs.get("内部").cloned().unwrap_or_default(),
            _ => d.dic.dic_funcs.get("内部").cloned().unwrap_or_default(),
        };
        let m = crate::interp::run_for(&list, &trigger, 0);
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
            funcv.set_parent(Some(crate::runner::lib_module(name)));
        }
        funcv.set("触发词", Value::Str(trigger.clone()));
        funcv.set("触发", Value::Str(tstr));
        let ctx = child_ctx(d.dic.clone(), d.v.root().clone(), funcv, owner);
        let out = crate::interp::dic_run_line(&ctx, &text, &[]);
        Ok(Value::Str(out))
    });

    reg("重定向触发词", 1, false, |d| {
        if !d.dic.in_header.load(Ordering::Relaxed) {
            return Err(super::err("重定向触发词：仅允许在词库头部使用"));
        }
        let text = d.inputs.string(1);
        if text.is_empty() {
            return Err(super::err("重定向触发词：触发词不能为空"));
        }
        d.v.scope.set("触发词", Value::Str(text.clone()));
        crate::interp::run_trigger(&text, &text, &d.v.scope);
        Ok(Value::Str(String::new()))
    });

    reg("继续执行", 0, false, |d| {
        if !d.in_trigger {
            return Err(super::err("继续执行：仅允许在正则触发词下使用"));
        }
        let cur = match d.v.scope.get_raw("_触发词下标_") {
            Some(Value::Int(n)) => n,
            _ => 0,
        };
        let trigger = d.v.scope.get_str("触发词");
        let data = d.dic.clone();
        let idx = data.get_trigger_index();
        let list = &data.dic;
        let (_text, mt, next_idx) =
            match crate::interp::run_for_indexed(&idx, list, &trigger, (cur + 1).max(0) as usize) {
                Some(t) => t,
                None => return Ok(Value::Str(String::new())),
            };
        d.v.scope
            .set_raw("_触发词下标_", Value::Int(next_idx as i64));
        d.v.scope.set("触发", Value::Str(mt));
        let owner = list.get(next_idx).and_then(|e| e.owner.clone());
        let entry = list.get(next_idx).cloned();
        let ctx = child_ctx(data, d.v.root().clone(), d.v.scope.clone(), owner);
        Ok(Value::Str(match entry {
            Some(entry) => crate::interp::dic_run_entry(&ctx, &entry),
            None => String::new(),
        }))
    });
}

/// 当前执行上下文所属的库模块名：优先命中词条的 owner，其次按 _词库路径_ 归属。
fn module_name(
    d: &crate::inputs::DicInputs,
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
        Some(Value::Str(p)) => crate::runner::lib_name_of_path(&p),
        _ => None,
    }
}

/// 以共享作用域基座构造子执行上下文（owner 为所进入词条的库归属）。
fn child_ctx(
    dic: std::sync::Arc<crate::model::BuildValue>,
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
        assert_eq!(isint("99999999999999999999"), "false");
        assert_eq!(isint("٣"), "false");

        let isnum = |s: &str| run(&format!("\n[f]main\nh:{}\n$匹配数字 %h%$\n", s));
        assert_eq!(isnum("1.5"), "true");
        assert_eq!(isnum("123"), "true");
        assert_eq!(isnum("1e3"), "true");
        assert_eq!(isnum("abc"), "false");
        assert_eq!(isnum(""), "false");
    }
}
