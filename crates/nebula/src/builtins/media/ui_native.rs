//! 原生窗口渲染：统一组件树 → 三个桌面平台的原生窗口。
//!
//! 架构（标准化分层）：
//! - [`engine`]：跨平台共享引擎（布局、软件光栅、输入编辑、表单状态、动画、滚动、动作派发）；
//! - [`windows`]：Win32 窗口外壳（GDI 帧缓冲上屏 + 原生 Edit 输入法覆盖层 + 图标）；
//! - [`linux`]：X11 窗口外壳（动态加载 `libX11.so.6` + `XPutImage` 上屏 + `_NET_WM_ICON`）；
//! - [`macos`]：AppKit 窗口外壳（ObjC 运行时 + CoreGraphics 图层内容 + 主线程泵）。
//!
//! 其余平台（Android 等）保留同签名桩函数，提示改用 `$窗口.获取$` 输出网页 HTML。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 原生窗口归属表：窗口 id → 创建它的库名，供 `$回收库$` 卸载时关闭该库窗口。
static WINDOW_OWNERS: OnceLock<Mutex<HashMap<u64, String>>> = OnceLock::new();

fn window_owners() -> &'static Mutex<HashMap<u64, String>> {
    WINDOW_OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
mod engine;
// 无原生窗口的平台只保留少量输入查询入口，其余桌面壳共享接口在 Android 等平台允许未使用。
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos", test)),
    allow(dead_code)
)]
mod input;
#[cfg(windows)]
mod windows;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;

/// 单个显示器的可用工作区（逻辑像素；x / y 为相对虚拟桌面原点的位置，可为负）。
#[derive(Clone, Debug)]
pub(crate) struct ScreenInfo {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

#[cfg(windows)]
pub(crate) use windows::{close, is_open, move_window, screen_size, screens, show, update};
#[cfg(target_os = "linux")]
pub(crate) use linux::{close, is_open, move_window, screen_size, screens, show, update};
#[cfg(target_os = "macos")]
pub(crate) use macos::{
    close, is_open, move_window, screen_size, screens, show, update, pump_main_thread,
};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn screen_size() -> Option<(i32, i32)> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn screens() -> Vec<ScreenInfo> {
    Vec::new()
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

/// 登记窗口所属库（`None` 或空串表示清除归属）。
pub(crate) fn set_window_owner(id: u64, owner: Option<&str>) {
    let mut map = window_owners().lock().unwrap_or_else(|e| e.into_inner());
    match owner.map(str::trim).filter(|s| !s.is_empty()) {
        Some(owner) => {
            map.insert(id, owner.to_string());
        }
        None => {
            map.remove(&id);
        }
    }
}

/// 清除单个窗口的归属登记（词库显式关闭窗口时调用）。
pub(crate) fn clear_window_owner(id: u64) {
    window_owners()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

/// 关闭指定库创建的全部原生窗口并清理归属登记，返回关闭数量。
pub(crate) fn close_windows_of_owner(owner: &str) -> usize {
    let owner = owner.trim();
    if owner.is_empty() {
        return 0;
    }
    let ids: Vec<u64> = {
        let mut map = window_owners().lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<u64> = map
            .iter()
            .filter(|(_, o)| o.as_str() == owner)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            map.remove(id);
        }
        ids
    };
    for id in &ids {
        let _ = close(*id);
    }
    ids.len()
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
