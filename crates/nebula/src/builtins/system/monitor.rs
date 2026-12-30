//! 运行监听内置函数：`$开启运行监听$` / `$关闭运行监听$` / `$运行监听状态$` /
//! `$运行监听数据$` / `$清空运行监听$`。

use crate::runtime::core::value::Value;

/// 内置函数「开启运行监听」实现。
pub(crate) fn 开启运行监听(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::toolkit::monitor::set_enabled(true);
    Ok(Value::Str(crate::toolkit::monitor::status_json()))
}

/// 内置函数「关闭运行监听」实现。
pub(crate) fn 关闭运行监听(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::toolkit::monitor::set_enabled(false);
    Ok(Value::Str(crate::toolkit::monitor::status_json()))
}

/// 内置函数「运行监听状态」实现。
pub(crate) fn 运行监听状态(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::toolkit::monitor::status_json()))
}

/// 内置函数「运行监听数据」实现。
pub(crate) fn 运行监听数据(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::toolkit::monitor::snapshot_json()))
}

/// 内置函数「清空运行监听」实现。
pub(crate) fn 清空运行监听(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::toolkit::monitor::clear_history();
    Ok(Value::Str("{\"ok\":true}".to_string()))
}
