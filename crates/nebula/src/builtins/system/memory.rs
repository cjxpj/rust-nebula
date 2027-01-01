//! 累计内存配额查询：`$内存用量$` 与 `$内存上限$`。

use crate::runtime::core::value::Value;

/// 内置函数「内存用量」实现。
pub(crate) fn memory_usage(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(crate::security::quota::memory_used() as f64))
}

/// 内置函数「内存上限」实现。
pub(crate) fn memory_limit(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(crate::security::quota::memory_limit() as f64))
}
