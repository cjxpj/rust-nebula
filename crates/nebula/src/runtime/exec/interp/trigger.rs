use super::*;

impl ExecCtx {
    /// 子执行实例共享同一词库。
    pub fn child(&self, val: Arc<Val>, trigger: bool) -> ExecCtx {
        if val.parent().is_none() {
            val.set_parent(Some(self.val.root()));
        }
        ExecCtx {
            dic: self.dic.clone(),
            val: DicVal { scope: val },
            sys: SysState::new(),
            output: crate::runtime::core::model::SingleValue::arc(),
            trigger,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: self.owner.clone(),
            caller_p: None,
        }
    }
}

/// RunTrigger：按触发词生成 括号N 与 参数N 变量。
pub fn run_trigger(msg: &str, trigger: &str, v: &Val) {
    v.set("括号0", Value::Str(msg.to_string()));
    if !crate::runtime::core::model::is_plain_trigger(trigger) {
        if let Ok(re) = regex::Regex::new(&format!("^{}$", trigger)) {
            if let Some(caps) = re.captures(msg) {
                for (i, cap) in caps.iter().enumerate().skip(1) {
                    if let Some(m) = cap {
                        v.set(&format!("括号{}", i), Value::Str(m.as_str().to_string()));
                    }
                }
            }
        }
    }
    for (i, part) in msg.split(' ').enumerate() {
        v.set(&format!("参数{}", i), Value::Str(part.to_string()));
    }
}

/// ValRunTrigger：本地函数调用时生成 括号N/参数N，并对 msg 与各参数再做一次 %变量% 插值（不含 $函数$）； 顶层触发词走 [run_trigger]（不插值）。
pub fn run_trigger_interp(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let interp = |s: &str| -> String {
        any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(s.to_string()),
        ))
    };
    v.set("括号0", Value::Str(interp(msg)));
    if !crate::runtime::core::model::is_plain_trigger(trigger) {
        if let Ok(re) = regex::Regex::new(&format!("^{}$", trigger)) {
            if let Some(caps) = re.captures(msg) {
                for (i, cap) in caps.iter().enumerate().skip(1) {
                    if let Some(m) = cap {
                        v.set(&format!("括号{}", i), Value::Str(interp(m.as_str())));
                    }
                }
            }
        }
    }
    for (i, part) in msg.split(' ').enumerate() {
        v.set(&format!("参数{}", i), Value::Str(interp(part)));
    }
}

/// 本地函数 / 类方法实参求值：先对整体做 [算术]（count），再 %变量% 插值， 然后生成 括号N / 参数N。
pub(super) fn run_trigger_eval(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let evaluated = any_to_string(&count::run_count_text(
        &ctx.val,
        &Value::Str(msg.to_string()),
        None,
    ));
    run_trigger_interp(ctx, &evaluated, trigger, v);
}
