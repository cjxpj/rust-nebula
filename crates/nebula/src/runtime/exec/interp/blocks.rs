use super::*;

pub(super) fn try_block(
    ctx: &ExecCtx,
    text: &str,
    lines: &[String],
    line_nums: &[i64],
    finally_lines: &[String],
    finally_line_nums: &[i64],
) -> String {
    let mut value_name = String::new();
    let (op, vp, vs) = val_text_test(text);
    if op == Some(AssignOp::Value) && !vp.is_empty() && vs.starts_with(crate::lang::syntax::TRY_OPEN) {
        value_name = vp;
    }
    if !value_name.is_empty() {
        put_var_slot_str(ctx, &value_name, Value::Str(String::new()));
    }
    ctx.val.scope.set("报错", Value::Str(String::new()));

    let sub = ExecCtx {
        dic: ctx.dic.clone(),
        val: ctx.val.clone(),
        sys: SysState::new(),
        output: crate::runtime::core::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: ctx.owner.clone(),
        caller_p: ctx.caller_p.clone(),
    };
    sub.sys
        .in_try
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let out = dic_run_line(&sub, lines, line_nums);
    let body_err = if sub.stop() {
        ctx.val
            .scope
            .get("报错")
            .unwrap_or(Value::Str(String::new()))
    } else {
        Value::Str(String::new())
    };

    let mut fin_out = String::new();
    let mut fin_error = false;
    let mut fin_halted = false;
    let mut fin_ret_result = None;
    if !finally_lines.is_empty() {
        let fsub = ExecCtx {
            dic: ctx.dic.clone(),
            val: ctx.val.clone(),
            sys: SysState::new(),
            output: crate::runtime::core::model::SingleValue::arc(),
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: ctx.owner.clone(),
            caller_p: ctx.caller_p.clone(),
        };
        fsub.sys.in_try.store(ctx.in_try(), Ordering::Relaxed);
        fin_out = dic_run_line(&fsub, finally_lines, finally_line_nums);
        fin_halted = fsub.halted();
        fin_ret_result = fsub.sys.take_ret_result();
        // 返回 是正常结束，不应被当成错误；清理块的报错则覆盖原错误。
        fin_error = fsub.stop() && !fin_halted;
    }

    fn merge_out(ctx: &ExecCtx, out: &str, fin_out: &str) {
        if !out.is_empty() {
            ctx.output.add(out);
        }
        if !fin_out.is_empty() {
            ctx.output.add(fin_out);
        }
    }

    // 清理块自身报错：覆盖原错误并终止后续语句，不由同一个 try 捕获。
    // 正文已经报错时，把正文错误挂到新错误的「原因」上，形成错误链。
    if fin_error {
        let body_cause = match &body_err {
            Value::Error(e) => Some(e.clone()),
            Value::Str(s) if !s.is_empty() => Some(Arc::new(ErrorValue::new("运行时", s.clone()))),
            _ => None,
        };
        let fin_val = ctx.val.scope.get("报错");
        if let (Some(body), Some(Value::Error(fin))) = (body_cause, fin_val) {
            if fin.cause.is_none() {
                let mut outer = (*fin).clone();
                outer.cause = Some(body);
                ctx.val.scope.set("报错", Value::Error(Arc::new(outer)));
            }
        }
        merge_out(ctx, &out, &fin_out);
        ctx.set_stop(true);
        return String::new();
    }
    // 清理块里的 返回 覆盖原有控制流。
    if fin_halted {
        merge_out(ctx, &out, &fin_out);
        if let Some(r) = fin_ret_result {
            ctx.sys.set_ret_result(r);
        }
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }

    if sub.halted() {
        merge_out(ctx, &out, &fin_out);
        // try 内的 `$?$` 提前返回不触发 catch，但把失败结果带出当前函数边界。
        if let Some(r) = sub.sys.take_ret_result() {
            ctx.sys.set_ret_result(r);
        }
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }
    if sub.stop() {
        merge_out(ctx, &out, &fin_out);
        if !value_name.is_empty() {
            put_var_slot_str(ctx, &value_name, body_err);
            ctx.val
                .scope
                .set_local_type(&value_name, Some(&crate::lang::types::Type::Error));
        }
        return String::new();
    }
    merge_out(ctx, &out, &fin_out);
    String::new()
}

/// `事务: 连接` 块：正文自然执行到结尾提交，报错或提前退出则回滚。
///
/// `提交:` / `回滚 变量:` 是 `事务:` 的同级兄弟块，编译层已把它们合并进同一条指令。
#[allow(clippy::too_many_arguments)]
pub(super) fn tx_block(
    ctx: &ExecCtx,
    text: &str,
    lines: &[String],
    line_nums: &[i64],
    commit_lines: &[String],
    commit_line_nums: &[i64],
    rollback_lines: &[String],
    rollback_line_nums: &[i64],
    rollback_var: &str,
) -> String {
    /// 在独立子上下文里跑一个块，返回 (输出, 是否 返回, 是否报错)。
    fn run_sub(
        ctx: &ExecCtx,
        lines: &[String],
        nums: &[i64],
        in_try: bool,
    ) -> (String, bool, bool) {
        let sub = ExecCtx {
            dic: ctx.dic.clone(),
            val: ctx.val.clone(),
            sys: SysState::new(),
            output: crate::runtime::core::model::SingleValue::arc(),
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: ctx.owner.clone(),
            caller_p: ctx.caller_p.clone(),
        };
        sub.sys.in_try.store(in_try, Ordering::Relaxed);
        let out = dic_run_line(&sub, lines, nums);
        let halted = sub.halted();
        (out, halted, sub.stop() && !halted)
    }
    fn merge(ctx: &ExecCtx, out: &str) {
        if !out.is_empty() {
            ctx.output.add(out);
        }
    }
    fn fail(ctx: &ExecCtx, msg: &str) -> String {
        let ev = error_value_from_text(ctx, msg);
        handle_error_value(ctx, "事务", ev, false)
    }

    let expr = text
        .strip_prefix("事务:")
        .or_else(|| text.strip_prefix(crate::lang::syntax::TX_OPEN))
        .unwrap_or("")
        .trim();
    if expr.is_empty() {
        return fail(ctx, "事务块缺少连接表达式：写成 `事务: %连接%`");
    }
    let conn = runs(ctx, expr);
    if ctx.stop() {
        return String::new();
    }
    if let Err(e) = tx_db::begin(&conn) {
        return fail(ctx, &e);
    }

    let (out, halted, errored) = run_sub(ctx, lines, line_nums, true);

    // 返回 等提前离开：任何非正常退出都必须回滚，再继续传播控制流。
    if halted {
        if let Err(e) = tx_db::rollback(&conn) {
            merge(ctx, &out);
            return fail(ctx, &e);
        }
        merge(ctx, &out);
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }

    if errored {
        if let Err(e) = tx_db::rollback(&conn) {
            merge(ctx, &out);
            return fail(ctx, &e);
        }
        if rollback_lines.is_empty() {
            // 没有 `回滚` 块：回滚后继续上抛原错误。
            merge(ctx, &out);
            ctx.set_stop(true);
            return String::new();
        }
        // 把错误对象绑定到 `回滚 变量:` 的变量上，供 `%变量.信息%` 读取。
        let err_val = match ctx.val.scope.get("报错") {
            Some(Value::Error(e)) => Value::Error(e),
            Some(Value::Str(s)) if !s.is_empty() => Value::Error(error_value_from_text(ctx, &s)),
            other => other.unwrap_or(Value::Str(String::new())),
        };
        if !rollback_var.is_empty() {
            put_var_slot_str(ctx, rollback_var, err_val);
        }
        let (rb_out, rb_halted, rb_errored) =
            run_sub(ctx, rollback_lines, rollback_line_nums, ctx.in_try());
        merge(ctx, &out);
        merge(ctx, &rb_out);
        if rb_halted {
            ctx.sys.halted.store(true, Ordering::Relaxed);
            ctx.set_stop(true);
            return String::new();
        }
        if rb_errored {
            ctx.set_stop(true);
            return String::new();
        }
        // 回滚块正常结束：错误视为已处理，不再上抛。
        ctx.set_stop(false);
        return String::new();
    }

    // 正文自然执行到结尾才算成功：先提交；提交块自身报错不回滚已提交的事务。
    if let Err(e) = tx_db::commit(&conn) {
        merge(ctx, &out);
        return fail(ctx, &e);
    }
    if commit_lines.is_empty() {
        merge(ctx, &out);
        return String::new();
    }
    let (c_out, c_halted, c_errored) = run_sub(ctx, commit_lines, commit_line_nums, ctx.in_try());
    merge(ctx, &out);
    merge(ctx, &c_out);
    if c_halted {
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
    } else if c_errored {
        ctx.set_stop(true);
    }
    String::new()
}
