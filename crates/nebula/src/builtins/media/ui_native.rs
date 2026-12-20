//! 原生窗口渲染：统一组件树 → 三个桌面平台的原生窗口。
//!
//! 架构（标准化分层）：
//! - [`engine`]：跨平台共享引擎（布局、软件光栅、输入编辑、表单状态、动画、滚动、动作派发）；
//! - [`windows`]：Win32 窗口外壳（GDI 帧缓冲上屏 + 原生 Edit 输入法覆盖层 + 图标）；
//! - [`linux`]：X11 窗口外壳（动态加载 `libX11.so.6` + `XPutImage` 上屏 + `_NET_WM_ICON`）；
//! - [`macos`]：AppKit 窗口外壳（ObjC 运行时 + CoreGraphics 图层内容 + 主线程泵）。
//!
//! 其余平台（Android 等）保留同签名桩函数，提示改用 `$窗口.获取$` 输出网页 HTML。

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
mod engine;
mod input;
#[cfg(windows)]
mod windows;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;

#[cfg(windows)]
pub(crate) use windows::{close, is_open, move_window, screen_size, show, update};
#[cfg(target_os = "linux")]
pub(crate) use linux::{close, is_open, move_window, screen_size, show, update};
#[cfg(target_os = "macos")]
pub(crate) use macos::{close, is_open, move_window, screen_size, show, update, pump_main_thread};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn screen_size() -> Option<(i32, i32)> {
    None
}

/// 窗口是否仍处于打开状态（词库循环查询用）。
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn is_open(_id: u64) -> bool {
    false
}

/// 查询窗口当前是否按下了指定按键。
pub(crate) fn key_down(id: u64, key: &str) -> bool {
    input::key_down(id, key)
}

/// 读取窗口鼠标逻辑坐标。
pub(crate) fn pointer_position(id: u64) -> (i32, i32) {
    input::pointer(id)
}

/// 查询窗口鼠标左键是否按下。
pub(crate) fn pointer_down(id: u64) -> bool {
    input::pointer_down(id)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use super::ui::model::{UiActionHandler, UiDoc};
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use crate::base::error::Result;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn show(
    _id: u64,
    _title: &str,
    _doc: UiDoc,
    _w: i32,
    _h: i32,
    _action: UiActionHandler,
) -> Result<()> {
    Err(crate::builtins::err(
        "原生窗口渲染仅支持 Windows / Linux / macOS；当前平台请用 $窗口.获取$ 输出网页 HTML",
    ))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn update(_id: u64, _title: &str, _doc: UiDoc, _action: UiActionHandler) -> Result<()> {
    Err(crate::builtins::err(
        "原生窗口渲染仅支持 Windows / Linux / macOS",
    ))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn close(_id: u64) -> Result<()> {
    Err(crate::builtins::err(
        "原生窗口渲染仅支持 Windows / Linux / macOS",
    ))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn move_window(_id: u64, _x: i32, _y: i32) -> Result<()> {
    Err(crate::builtins::err(
        "原生窗口渲染仅支持 Windows / Linux / macOS",
    ))
}

/// 等待下一次显示刷新（垂直同步）：Windows 用 `DwmFlush` 对齐桌面合成帧；
/// 合成不可用或其他平台按 60fps 睡眠兜底，避免无节制空转。
pub(crate) fn wait_vsync() {
    #[cfg(windows)]
    {
        if windows::wait_vsync() {
            return;
        }
    }
    let _ = crate::security::quota::sleep_ms(16);
}
