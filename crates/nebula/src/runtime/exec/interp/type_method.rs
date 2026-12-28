use super::*;

/// 拆分 `模块.方法` / `实例.方法`；任一侧为空时返回 None。
pub(super) fn split_member_call(name: &str) -> Option<(&str, &str)> {
    let (head, tail) = name.split_once('.')?;
    let head = head.trim();
    let tail = tail.trim();
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    Some((head, tail))
}

/// 类型方法调用：`$变量.方法$`。
///
/// 分派顺序固定为「内置方法 → 词库自定义方法 → 明确报错」：
/// 自定义方法不能覆盖同名内置方法（与「禁止覆盖系统内置函数」一致）。
pub(super) fn type_method_call(
    ctx: &ExecCtx,
    recv: &Value,
    member: &str,
    args: &Args,
    capture_err: bool,
) -> Result<Value> {
    let kind = crate::lang::types::value_kind(recv);
    if member.contains('.') {
        return Ok(Value::Str(handle_func_error(
            ctx,
            member,
            &format!(
                "类型方法不支持链式调用：`{kind}.{member}`；先把中间结果赋给变量再调用"
            ),
            capture_err,
        )));
    }
    let raw_args = args.string_after_list(1);
    if let Some(def) = crate::runtime::registry::type_methods::get(kind, member) {
        if raw_args.len() > def.args as usize {
            return Ok(Value::Str(handle_func_error(
                ctx,
                member,
                &format!(
                    "参数数量错误(需要{}，实际{})",
                    def.args,
                    raw_args.len()
                ),
                capture_err,
            )));
        }
        let values: Vec<Value> = raw_args.iter().map(|raw| eval_arg_text(ctx, raw)).collect();
        return match (def.call)(recv, &values) {
            Ok(v) => Ok(v),
            Err(e) => Ok(Value::Str(handle_func_error(
                ctx,
                member,
                &e.message,
                capture_err,
            ))),
        };
    }
    if let Some(entry) = find_custom_type_method(ctx, kind, member) {
        let mut method_args = vec![member.to_string()];
        method_args.extend(raw_args);
        return Ok(run_type_method(
            ctx,
            &entry,
            recv,
            &method_args,
            capture_err,
        ));
    }
    Ok(Value::Str(handle_func_error(
        ctx,
        member,
        &format!("{kind} 不存在类型函数：{member}"),
        capture_err,
    )))
}

/// 按接收者类别查词库自定义类型方法：私有（本库）优先，其次公开。
pub(super) fn find_custom_type_method(
    ctx: &ExecCtx,
    kind: &str,
    member: &str,
) -> Option<Arc<BuildDic>> {
    for category in ["类型函数", "公开类型函数"] {
        let key = format!("{category}::{kind}");
        let Some(list) = ctx.dic.dic_funcs.get(&key) else {
            continue;
        };
        for entry in list {
            if entry.trigger != member {
                continue;
            }
            if entry.private && entry.owner.as_deref() != ctx.owner.as_deref() {
                continue;
            }
            return Some(entry.clone());
        }
    }
    None
}

/// 执行一个词库自定义类型方法；接收者通过 `本值` 注入原始 `Value`。
pub(super) fn run_type_method(
    ctx: &ExecCtx,
    entry: &Arc<BuildDic>,
    recv: &Value,
    method_args: &[String],
    capture_err: bool,
) -> Value {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let ordered_args = reorder_named_args(&Args::from_strings(method_args.to_vec()), cap_rule);
    let method_args = ordered_args.string_list();
    let method_args = method_args.as_slice();
    let t_str = method_args.join(" ");
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        if method_args.len() - 1 > cap {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &format!(
                    "参数数量错误(需要{}，实际{})",
                    cap_rule,
                    method_args.len() - 1
                ),
                capture_err,
            ));
        }
    }
    let funcv = pooled_val();
    funcv.set_call_frame(true);
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| entry.source_lib.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
    // 接收者不占形参位，固定通过 `本值` 读取原始值。
    funcv.set("本值", recv.clone());
    funcv.set("触发", Value::Str(method_args[0].clone()));
    funcv.set("触发词", Value::Str(t_str.clone()));
    run_trigger_eval(ctx, &t_str, &method_args[0], &funcv);
    let bound = apply_positional_args(ctx, &method_args[1..], &funcv);
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        for i in method_args.len()..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
            funcv.set(&format!("括号{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::lang::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        method_args.len() - 1,
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &crate::lang::types::encode_error(&err),
                capture_err,
            ))
        }
    };
    let child = PooledFrame::new(
        ctx.dic.clone(),
        ctx.val.root(),
        funcv,
        entry.owner.clone(),
    );
    let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
    let _source = crate::runtime::dict::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(&method_args[0], entry.source_path.as_ref(), ctx.line());
    let res = {
        let _dbg_frame = DebugFrameGuard::enter(&method_args[0]);
        let _result_fn = ResultFnGuard::enter();
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Value::Str(handle_error_value(ctx, &method_args[0], e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Value::Str(handle_func_error(
            ctx,
            &method_args[0],
            &msg,
            capture_err,
        ));
    }
    if !child.stop() && !child.halted() {
        if let Some(enc) = entry.ret_type.as_ref().and_then(|ty| {
            check_return_bound(&child.sys, &method_args[0], &res, ty, &type_bindings)
        }) {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &enc,
                capture_err,
            ));
        }
    }
    if let Some(enc) = result_return_type_error(&child.sys, &method_args[0], entry.ret_type.as_ref())
    {
        return Value::Str(handle_func_error(ctx, &method_args[0], &enc, capture_err));
    }
    bind_return_value(
        take_call_result(
            &child.sys,
            res,
            child.halted(),
            force_text_return(entry.ret_type.as_ref()),
        ),
        entry.ret_type.as_ref(),
    )
}
