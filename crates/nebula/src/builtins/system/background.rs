//! 后台模式：控制关闭星云窗口后是否隐藏到系统托盘继续运行。

use std::sync::atomic::{AtomicBool, Ordering};

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

static BACKGROUND: AtomicBool = AtomicBool::new(false);


/// 设置后台：true 开启（关闭窗口后驻留托盘），false 关闭；返回设置后的状态。
pub(crate) fn set_background(d: &mut DicInputs) -> Result<Value> {
    let enable = d.inputs.bool(1);
    BACKGROUND.store(enable, Ordering::SeqCst);
    Ok(Value::Bool(enable))
}

/// 取自后台：当前是否开启后台模式。
pub(crate) fn get_background(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Bool(enabled()))
}

/// 后台模式是否开启（供启动器判断关闭窗口后是否驻留托盘）。
pub fn enabled() -> bool {
    BACKGROUND.load(Ordering::SeqCst)
}
