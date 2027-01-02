//! 上下文内置函数：`创建上下文` / `当前上下文` / `在上下文中执行`。

use super::err;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;
use crate::runtime::state::context;

/// 内置函数「创建上下文」实现：返回一个新的根上下文（无父、无截止、空值表）。
pub(crate) fn create_context(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Ctx(context::ContextNode::root()))
}

/// 内置函数「当前上下文」实现：返回当前线程生效的上下文；没有时返回一个临时根上下文。
pub(crate) fn current_context(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Ctx(context::current_or_root()))
}

/// 内置函数「在上下文中执行」实现：`$在上下文中执行 上下文 函数名 参数...$`。
///
/// 在指定上下文作用域内按名调用当前词库函数，参数按值传递、返回值保留结构化值；
/// 函数内部（含它调用的函数、派生的任务）都通过 `%当前上下文%` / `$当前上下文$`
/// 看到该上下文；执行完毕恢复原上下文。
pub(crate) fn run_in_context(d: &mut DicInputs) -> Result<Value> {
    let node = match d.inputs.get_cloned(1) {
        Value::Ctx(node) => node,
        Value::Null => context::current_or_root(),
        other => {
            return Err(err(format!(
                "在上下文中执行：需要上下文对象，实际为 {}",
                crate::runtime::core::value::convert::any_to_string(&other)
            )))
        }
    };
    let func = match d.inputs.get_cloned(2) {
        Value::Str(s) => s,
        Value::Null => String::new(),
        other => crate::runtime::core::value::convert::any_to_string(&other),
    };
    let func = func.trim().to_string();
    if func.is_empty() {
        return Err(err("在上下文中执行：函数名不能为空"));
    }
    let total = d.inputs.len();
    let mut args = Vec::new();
    for i in 3..=total {
        args.push(d.inputs.get_cloned(i));
    }
    let _guard = context::enter(node);
    crate::runtime::dict::runner::call_func_values(&d.dic, &d.v.root(), &func, &args).map_err(err)
}
