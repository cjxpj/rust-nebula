use super::*;

/// 调用注入函数值（函数列表索引 / 目标库公开命名空间的导出函数）。
fn call_injected_func(
    ctx: &ExecCtx,
    f: &Arc<FuncBox>,
    args: &Args,
    display: &str,
    capture_err: bool,
) -> Value {
    let inputs = resolve_call_args(ctx, &reorder_named_args(args, &f.params));
    run_func_box(ctx, f, &inputs, display, capture_err)
}

/// 从函数列表值里按索引取函数并调用；索引不存在时返回明确错误。
fn call_func_list_value(
    ctx: &ExecCtx,
    list: &Value,
    list_name: &str,
    index: &str,
    args: &Args,
    display: &str,
    capture_err: bool,
) -> Value {
    match crate::runtime::core::value::func_list_get(list, index) {
        Some(Value::Func(f)) => call_injected_func(ctx, &f, args, display, capture_err),
        Some(_) => Value::Str(handle_func_error(
            ctx,
            display,
            &format!("JSON{{函数}}「{}」的索引「{}」不是函数", list_name, index),
            capture_err,
        )),
        None => Value::Str(handle_func_error(
            ctx,
            display,
            &format!("JSON{{函数}}「{}」中不存在函数：{}", list_name, index),
            capture_err,
        )),
    }
}

/// `//@注入` 相关调用：`$a.a$`（本库函数列表）与 `$C.A.a$`（目标库函数列表）。
/// 不是这两类形态时返回 None，交回原有类 / 类型方法分派。
pub(super) fn try_injected_call(
    ctx: &ExecCtx,
    name: &str,
    args: &Args,
    capture_err: bool,
) -> Option<Value> {
    if name.len() <= 2 || name.starts_with('.') || name.starts_with('%') {
        return None;
    }
    let segs: Vec<&str> = name.split('.').collect();
    match segs.as_slice() {
        [var, index] if !var.is_empty() && !index.is_empty() => {
            let recv = ctx.val.get(var)?;
            if !crate::runtime::core::value::is_func_list(&recv) {
                return None;
            }
            Some(call_func_list_value(
                ctx, &recv, var, index, args, name, capture_err,
            ))
        }
        [lib, var, index] if !lib.is_empty() && !var.is_empty() && !index.is_empty() => {
            let module = ctx
                .val
                .root()
                .module_named_chain(lib)
                .or_else(|| crate::runtime::dict::runner::lib_module_get(lib))?;
            let Some(cur) = module.get_raw(var) else {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!(
                        "库「{}」没有函数列表变量「{}」（请确认库已初始化并声明 `.{}={}`）",
                        lib, var, var, crate::lang::types::FUNC_LIST_TYPE
                    ),
                    capture_err,
                )));
            };
            let same_lib = ctx.owner.as_deref() == Some(lib)
                || super::ctx_lib_name(ctx).as_deref() == Some(lib);
            if !same_lib && !module.is_public_var(var) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!(
                        "库「{}」的函数列表变量「{}」是私有的，不能跨库调用（请在库内用 `pub .{}={}` 声明公开）",
                        lib, var, var, crate::lang::types::FUNC_LIST_TYPE
                    ),
                    capture_err,
                )));
            }
            if !crate::runtime::core::value::is_func_list(&cur) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!(
                        "库「{}」的变量「{}」不是 {} 类型",
                        lib,
                        var,
                        crate::lang::types::FUNC_LIST_TYPE
                    ),
                    capture_err,
                )));
            }
            let list_name = format!("{}.{}", lib, var);
            Some(call_func_list_value(
                ctx,
                &cur,
                &list_name,
                index,
                args,
                name,
                capture_err,
            ))
        }
        _ => None,
    }
}

/// 目标库公开命名空间注入调用（`$C.say$`）：原有类 / 静态方法都没命中时回退到注入导出表。
pub(super) fn try_injected_lib_method(
    ctx: &ExecCtx,
    alias: &str,
    member: &str,
    args: &Args,
    display: &str,
    capture_err: bool,
) -> Option<Value> {
    let f = crate::runtime::dict::runner::injected_lib_func(alias, member)?;
    Some(call_injected_func(ctx, &f, args, display, capture_err))
}
