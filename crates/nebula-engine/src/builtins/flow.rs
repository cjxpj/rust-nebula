//! 流程控制类内置函数。

use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use super::reg;
use crate::count;
use crate::model::{ExecCtx, SingleValue, SysState};
use crate::util::any_to_string;
use crate::value::{DicVal, Val, Value};

/// 空值判定集合。
fn is_null_like(s: &str) -> bool {
    matches!(
        s,
        "null" | "nil" | "false" | "{}" | "[]" | "空" | "NaN" | "undefined" | " " | ""
    )
}

/// 整段可解析为 i64（对齐原生 `int_ok`）：供 `匹配整数` 用。
fn is_int_like(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Int(_)) | Some(Value::Float(_)) => true,
        Some(Value::Str(s)) => s.parse::<i64>().is_ok(),
        _ => false,
    }
}

/// 整段可解析为 f64（对齐原生 `float_ok`）：供 `匹配数字` 用。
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
    // 判断 <条件...>：支持 等于/不等于/大于/小于/或/且/() 等条件语法。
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

    // 判断空值 <值>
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

    // 判断值 <值>（非空返回 true）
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

    // 匹配整数 <文本>：整段可解析为 i64 时返回 "true"（对齐原生 int_ok）。
    reg("匹配整数", 1, false, |d| {
        Ok(Value::Str(bool_text(is_int_like(d.inputs.get(1)))))
    });

    // 匹配数字 <文本>：整段可解析为数字（f64）时返回 "true"（对齐原生 float_ok）。
    reg("匹配数字", 1, false, |d| {
        Ok(Value::Str(bool_text(is_num_like(d.inputs.get(1)))))
    });

    // STOP：以特殊错误 "stop" 终止执行（不输出格式化错误）。
    reg("STOP", 0, false, |_d| Err(super::err("stop")));

    // 报错 [文案]：抛出错误，交由运行时格式化。
    reg("报错", 1, false, |d| {
        let msg = if d.inputs.len() >= 1 {
            d.inputs.string(1)
        } else {
            String::new()
        };
        if msg.is_empty() {
            Err(super::err("stop"))
        } else {
            Err(super::err(msg))
        }
    });

    // 跳行：占位实现（绝对跳行在编译期整行拦截为 OpJumpAbs）。
    reg("跳行", 1, false, |_d| Ok(Value::Str(String::new())));

    // ===================== 触发与流转 =====================

    // 回调 <触发词...>：以触发词在当前词库（或类实例）的 [内部] 词条中查找并执行正文。
    reg("回调", 1, true, |d| {
        let trigger = d.inputs.string_after(1);
        // 类实例内：优先用 Class 的 [内部]；否则用当前词库的 [内部]。
        let list = match d.v.p.get("Class") {
            Some(Value::Class(c)) => c.dic_funcs.get("内部").cloned().unwrap_or_default(),
            _ => d.dic.dic_funcs.get("内部").cloned().unwrap_or_default(),
        };
        let (text, tstr) = match crate::interp::run_for(&list, &trigger, 0) {
            Some((t, tt, _)) => (t, tt),
            None => (Vec::new(), String::new()),
        };
        let funcv = Val::arc();
        funcv.reset(d.v.p.get_all());
        funcv.set("触发词", Value::Str(trigger.clone()));
        funcv.set("触发", Value::Str(tstr));
        let ctx = child_ctx(d.dic.clone(), d.v.g.clone(), funcv);
        Ok(Value::Str(crate::interp::dic_run_line(&ctx, &text, &[])))
    });

    // 重定向触发词 <触发词>：仅词库头部可用；改写当前触发词并刷新触发变量。
    reg("重定向触发词", 1, false, |d| {
        if !d.dic.in_header.load(Ordering::Relaxed) {
            return Err(super::err("重定向触发词：仅允许在词库头部使用"));
        }
        let text = d.inputs.string(1);
        if text.is_empty() {
            return Err(super::err("重定向触发词：触发词不能为空"));
        }
        d.v.p.set("触发词", Value::Str(text.clone()));
        crate::interp::run_trigger(&text, &text, &d.v.p);
        Ok(Value::Str(String::new()))
    });

    // 继续执行：从当前触发词命中的下一个词条开始，仅级联执行下一个命中词条。
    reg("继续执行", 0, false, |d| {
        if !d.in_trigger {
            return Err(super::err("继续执行：仅允许在正则触发词下使用"));
        }
        // `_触发词下标_` 为原始键（由 runner 以 set_raw 写入），须用 get_raw 读取。
        let cur = match d.v.p.get_raw("_触发词下标_") {
            Some(Value::Int(n)) => n,
            _ => 0,
        };
        let trigger = d.v.p.get_str("触发词");
        let data = d.dic.clone();
        let idx = data.get_trigger_index();
        let list = &data.dic;
        let (text, mt, next_idx) =
            match crate::interp::run_for_indexed(&idx, list, &trigger, (cur + 1).max(0) as usize) {
                Some(t) => t,
                None => return Ok(Value::Str(String::new())),
            };
        d.v.p.set_raw("_触发词下标_", Value::Int(next_idx as i64));
        d.v.p.set("触发", Value::Str(mt));
        let line_nums = if next_idx < list.len() {
            list[next_idx].line_nums.clone()
        } else {
            Vec::new()
        };
        let ctx = child_ctx(data, d.v.g.clone(), d.v.p.clone());
        Ok(Value::Str(crate::interp::dic_run_line(
            &ctx, &text, &line_nums,
        )))
    });
}

/// 以共享全局变量表 G 构造子执行上下文。
fn child_ctx(
    dic: std::sync::Arc<crate::model::BuildValue>,
    g: std::sync::Arc<Val>,
    p: std::sync::Arc<Val>,
) -> ExecCtx {
    ExecCtx {
        dic,
        val: DicVal { g, p },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: AtomicI64::new(0),
    }
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "Main")
    }

    #[test]
    fn match_int_and_match_num_predicates() {
        // 匹配整数：对齐原生 int_ok（i64 严格）。
        let isint = |s: &str| run(&format!("\nMain\nh:{}\n$匹配整数 %h%$\n", s));
        assert_eq!(isint("123"), "true");
        assert_eq!(isint("-45"), "true");
        assert_eq!(isint("+7"), "true");
        assert_eq!(isint("007"), "true");
        assert_eq!(isint("1.5"), "false");
        assert_eq!(isint("abc"), "false");
        assert_eq!(isint(""), "false");
        assert_eq!(isint("99999999999999999999"), "false"); // 超出 i64
        assert_eq!(isint("٣"), "false"); // 非 ASCII 数字

        // 匹配数字：对齐原生 float_ok（f64）。
        let isnum = |s: &str| run(&format!("\nMain\nh:{}\n$匹配数字 %h%$\n", s));
        assert_eq!(isnum("1.5"), "true");
        assert_eq!(isnum("123"), "true");
        assert_eq!(isnum("1e3"), "true");
        assert_eq!(isnum("abc"), "false");
        assert_eq!(isnum(""), "false");
    }
}
