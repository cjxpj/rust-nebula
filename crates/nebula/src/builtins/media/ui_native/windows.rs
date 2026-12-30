//! Windows 原生窗口外壳：Win32 窗口 + 共享引擎帧缓冲上屏 + 原生 Edit 输入法覆盖层。
//!
//! 布局、样式、动画、控件绘制全部复用 [`super::engine`]（与 Linux / macOS 同一套）；
//! 本文件只负责：
//! - 创建普通 Win32 窗口、处理消息循环与 DPI；
//! - 把 `SoftUi` 输出的 BGRA 帧用 `StretchDIBits` 上屏；
//! - 输入框获得焦点时叠加一个无边框原生 Edit 控件（保留中文输入法 / 剪贴板 / 多行编辑）；
//! - 窗口图标、光标与滚动 / 鼠标 / 键盘事件转发。

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows_sys::core::BOOL;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ReleaseDC, ScreenToClient, SelectObject,
    SetBkColor, SetTextColor, StretchDIBits, UpdateWindow, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    MONITOR_DEFAULTTONEAREST,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT,
    HGDIOBJ, HMONITOR, MONITORINFO, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetForegroundWindow, GetParent,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, IsZoomed, KillTimer, LoadCursorW, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, SwitchToThisWindow,
    SystemParametersInfoW, TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, HTCLIENT,
    HTCAPTION, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, ICONINFO, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MINMAXINFO,
    MONITORINFOF_PRIMARY, MSG,
    NCCALCSIZE_PARAMS,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SIZE_MAXIMIZED, SIZE_MINIMIZED,
    SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
    WM_QUIT, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETFONT, WM_TIMER,
    WM_SETICON, WM_SIZE, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP,
    WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};

use crate::base::error::Result;
use crate::builtins::err;
use crate::builtins::ui::model::{
    ImageData, InputType, UiActionHandler, UiDoc, WindowDirection, WindowPlacement,
};

use super::engine::{FocusedInput, Key, SoftUi, WindowCommand};

const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_WANTRETURN: u32 = 0x1000;
/// 悬停轮询定时器：分层窗口透明区不派发鼠标消息，用定时器按窗口矩形统一判断悬停/离开。
const HOVER_TIMER_ID: usize = 0x4E42;
const WM_APP_SYNC: u32 = WM_APP + 2;
const WM_APP_COMMIT: u32 = WM_APP + 3;
/// 唤醒窗口线程消息等待：有新的窗口更新 / 移动命令入队时投递。
const WM_APP_WAKE: u32 = WM_APP + 4;

/// 等待下一次桌面合成帧（垂直同步）；DWM 合成不可用时返回 false，由调用方退化睡眠。
pub(crate) fn wait_vsync() -> bool {
    unsafe { DwmFlush() >= 0 }
}

/// 投递唤醒消息，让阻塞在消息等待上的窗口线程立即处理命令。
fn wake_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_APP_WAKE, 0, 0) };
    }
}

enum WinCmd {
    Update {
        title: String,
        doc: UiDoc,
        action: UiActionHandler,
        raise: bool,
    },
    Move {
        x: i32,
        y: i32,
    },
    Close,
}

struct Entry {
    tx: mpsc::Sender<WinCmd>,
    alive: Arc<AtomicBool>,
    hwnd: isize,
}

fn registry() -> &'static Mutex<HashMap<u64, Entry>> {
    static REG: OnceLock<Mutex<HashMap<u64, Entry>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 显示窗口：已存在则更新内容并置前，否则新开窗口线程。
pub(crate) fn show(
    id: u64,
    title: &str,
    doc: UiDoc,
    width: i32,
    height: i32,
    action: UiActionHandler,
) -> Result<()> {
    {
        let mut reg = registry().lock().unwrap();
        if reg.len() >= 64 {
            reg.retain(|_, e| e.alive.load(Ordering::SeqCst));
        }
        if let Some(entry) = reg.get(&id) {
            if entry.alive.load(Ordering::SeqCst) {
                let _ = entry.tx.send(WinCmd::Update {
                    title: title.to_string(),
                    doc,
                    action,
                    raise: true,
                });
                wake_window(entry.hwnd);
                return Ok(());
            }
            reg.remove(&id);
        }
    }
    let title = title.to_string();
    let alive = Arc::new(AtomicBool::new(false));
    let alive_thread = alive.clone();
    super::input::reset(id);
    let (tx, rx) = mpsc::channel::<WinCmd>();
    let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();
    std::thread::Builder::new()
        .name(format!("nebula-window-{id}"))
        .spawn(move || {
            let code = run_window(id, title, doc, width, height, action, rx, alive_thread, ready_tx);
            if code != 0 {
                // 窗口线程异常（错误已在 ready 通道或日志中呈现）。
            }
        })
        .map_err(|e| err(format!("创建窗口线程失败: {e}")))?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(hwnd)) => {
            registry().lock().unwrap().insert(
                id,
                Entry {
                    tx,
                    alive,
                    hwnd,
                },
            );
            Ok(())
        }
        Ok(Err(e)) => Err(err(e)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(err("创建原生窗口超时")),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(err("创建原生窗口失败：窗口线程已退出"))
        }
    }
}

/// 更新已显示窗口；窗口不存在或已关闭时报错。
pub(crate) fn update(id: u64, title: &str, doc: UiDoc, action: UiActionHandler) -> Result<()> {
    let reg = registry().lock().unwrap();
    let Some(entry) = reg.get(&id) else {
        return Err(err("窗口未显示，请先调用 $窗口.显示$"));
    };
    if !entry.alive.load(Ordering::SeqCst) {
        return Err(err("窗口已关闭，请重新调用 $窗口.显示$"));
    }
    entry
        .tx
        .send(WinCmd::Update {
            title: title.to_string(),
            doc,
            action,
            raise: false,
        })
        .map_err(|_| err("窗口已关闭，请重新调用 $窗口.显示$"))?;
    wake_window(entry.hwnd);
    Ok(())
}

/// 查询窗口是否仍处于打开状态。
pub(crate) fn is_open(id: u64) -> bool {
    let reg = registry().lock().unwrap();
    reg.get(&id)
        .is_some_and(|entry| entry.alive.load(Ordering::SeqCst))
}

/// 移动已显示窗口到屏幕坐标（逻辑像素，左上角原点）。
pub(crate) fn move_window(id: u64, x: i32, y: i32) -> Result<()> {
    let reg = registry().lock().unwrap();
    let Some(entry) = reg.get(&id) else {
        return Err(err("窗口未显示，请先调用 $窗口.显示$"));
    };
    if !entry.alive.load(Ordering::SeqCst) {
        return Err(err("窗口已关闭，请重新调用 $窗口.显示$"));
    }
    entry
        .tx
        .send(WinCmd::Move { x, y })
        .map_err(|_| err("窗口已关闭，请重新调用 $窗口.显示$"))?;
    wake_window(entry.hwnd);
    Ok(())
}

/// 主屏可用工作区尺寸（逻辑像素，宽, 高）。
pub(crate) fn screen_size() -> Option<(i32, i32)> {
    unsafe {
        let mut work = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut RECT as *mut c_void,
            0,
        ) == 0
        {
            return None;
        }
        let dpi = GetDpiForSystem().max(96) as f32 / 96.0;
        let w = ((work.right - work.left) as f32 / dpi).round() as i32;
        let h = ((work.bottom - work.top) as f32 / dpi).round() as i32;
        Some((w.max(1), h.max(1)))
    }
}

unsafe extern "system" fn collect_monitor_work(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = &mut *(data as *mut Vec<(RECT, bool)>);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT::default(),
        rcWork: RECT::default(),
        dwFlags: 0,
    };
    if GetMonitorInfoW(hmon, &mut info) != 0 {
        list.push((info.rcWork, (info.dwFlags & MONITORINFOF_PRIMARY) != 0));
    }
    1
}

/// 所有显示器可用工作区（逻辑像素；坐标为虚拟桌面坐标，支持负数）。
pub(crate) fn screens() -> Vec<super::ScreenInfo> {
    let mut raw: Vec<(RECT, bool)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect_monitor_work),
            &mut raw as *mut Vec<(RECT, bool)> as LPARAM,
        );
        let dpi = GetDpiForSystem().max(96) as f32 / 96.0;
        raw.into_iter()
            .map(|(work, primary)| {
                let x = (work.left as f32 / dpi).round() as i32;
                let y = (work.top as f32 / dpi).round() as i32;
                let w = (((work.right - work.left) as f32) / dpi).round() as i32;
                let h = (((work.bottom - work.top) as f32) / dpi).round() as i32;
                super::ScreenInfo {
                    x,
                    y,
                    w: w.max(1),
                    h: h.max(1),
                    primary,
                }
            })
            .collect()
    }
}

/// 关闭窗口（幂等）。
pub(crate) fn close(id: u64) -> Result<()> {
    let mut reg = registry().lock().unwrap();
    if let Some(entry) = reg.remove(&id) {
        let _ = entry.tx.send(WinCmd::Close);
    }
    Ok(())
}

struct EditOverlay {
    hwnd: usize,
    name: String,
    multiline: bool,
    password: bool,
    font: HFONT,
}

struct DragState {
    /// 按下时的屏幕物理坐标。
    cursor: (i32, i32),
    /// 按下时的窗口左上角物理坐标。
    win: (i32, i32),
    /// 是否已越过拖动阈值（越过才算拖动，否则按点击处理）。
    moved: bool,
}

/// 分层窗口复用的 DIB 缓冲：尺寸不变时反复上屏不再每帧新建 / 销毁 GDI 位图。
struct LayerDib {
    w: i32,
    h: i32,
    mem_dc: HDC,
    hbmp: HGDIOBJ,
    old: HGDIOBJ,
    bits: *mut c_void,
}

impl Drop for LayerDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old);
            DeleteObject(self.hbmp);
            DeleteDC(self.mem_dc);
        }
    }
}

struct WinCtx {
    id: u64,
    ui: SoftUi,
    action: UiActionHandler,
    rx: mpsc::Receiver<WinCmd>,
    edit: Option<EditOverlay>,
    icons: (usize, usize),
    updating_edit: bool,
    edit_brush: Option<(u32, HBRUSH)>,
    layered: bool,
    frameless: bool,
    draggable: bool,
    drag: Option<DragState>,
    hover: bool,
    snap: bool,
    snap_margin: i32,
    snap_zone: i32,
    layer_premul: Vec<u8>,
    layer_dib: Option<LayerDib>,
}

impl WinCtx {
    fn destroy_edit(&mut self, parent: HWND) {
        if let Some(edit) = self.edit.take() {
            unsafe {
                DestroyWindow(edit.hwnd as HWND);
                if !edit.font.is_null() {
                    DeleteObject(edit.font as HGDIOBJ);
                }
                let _ = parent;
            }
        }
    }

    fn destroy_icons(&mut self) {
        for icon in [self.icons.0, self.icons.1] {
            if icon != 0 {
                unsafe {
                    DestroyIcon(icon as _);
                }
            }
        }
        self.icons = (0, 0);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_window(
    id: u64,
    title: String,
    doc: UiDoc,
    width: i32,
    height: i32,
    action: UiActionHandler,
    rx: mpsc::Receiver<WinCmd>,
    alive: Arc<AtomicBool>,
    ready: mpsc::Sender<std::result::Result<isize, String>>,
) -> i32 {
    let placement = doc.placement;
    let position = doc.position;
    let frameless = doc.frameless;
    let topmost = doc.topmost;
    let transparent = doc.transparent;
    let draggable = doc.draggable;
    let snap = doc.snap;
    let snap_margin = doc.snap_margin;
    let snap_zone = doc.snap_zone;
    let min_w = if frameless { 1 } else { 320 };
    let min_h = if frameless { 1 } else { 240 };
    unsafe {
        if let Err(e) = ensure_class() {
            let _ = ready.send(Err(e));
            return 1;
        }
        let dpi = GetDpiForSystem().max(96);
        let scale = dpi as f32 / 96.0;
        let style = if frameless {
            if transparent {
                WS_POPUP
            } else {
                // 无边框窗口保留 WS_THICKFRAME + 最小化 / 最大化样式，非客户区在 WM_NCCALCSIZE 清零；
                // 这样 Windows 才会播放原生最小化 / 还原 / 最大化动画。
                WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
            }
        } else {
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
        };
        let mut ex_style = 0u32;
        if transparent {
            ex_style |= WS_EX_LAYERED;
        }
        if topmost {
            ex_style |= WS_EX_TOPMOST;
        }
        if frameless {
            if transparent || topmost {
                ex_style |= WS_EX_TOOLWINDOW;
            } else {
                ex_style |= WS_EX_APPWINDOW;
            }
        }
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: ((width.max(min_w) as f32) * scale).round() as i32,
            bottom: ((height.max(min_h) as f32) * scale).round() as i32,
        };
        if !frameless {
            AdjustWindowRectExForDpi(&mut rc, style, 0, 0, dpi);
        }
        let win_w = (rc.right - rc.left).max(min_w);
        let win_h = (rc.bottom - rc.top).max(min_h);
        let mut work = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
        let mut x = work.left + ((work.right - work.left - win_w) / 2).max(0);
        let mut y = work.top + ((work.bottom - work.top - win_h) / 2).max(0);
        let mut explicit = false;
        if let Some((px, py)) = position {
            x = (px as f32 * scale).round() as i32;
            y = (py as f32 * scale).round() as i32;
            explicit = true;
        } else if let Some(rect) = placement_rect(placement, win_w, win_h) {
            x = rect.0;
            y = rect.1;
        }
        if !explicit {
            x = x.clamp(work.left, (work.right - win_w).max(work.left));
            y = y.clamp(work.top, (work.bottom - win_h).max(work.top));
        }
        let mut ui = SoftUi::new(doc, width.max(min_w), height.max(min_h));
        ui.set_scale(scale);
        let ctx = Box::new(WinCtx {
            id,
            ui,
            action,
            rx,
            edit: None,
            icons: (0, 0),
            updating_edit: false,
            edit_brush: None,
            layered: transparent,
            frameless,
            draggable,
            drag: None,
            hover: false,
            snap,
            snap_margin,
            snap_zone,
            layer_premul: Vec::new(),
            layer_dib: None,
        });
        let ctx_ptr = Box::into_raw(ctx);
        let class = wide("NebulaUiWindow");
        let title_w = wide(&title);
        let hwnd = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            title_w.as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance(),
            ctx_ptr as *const c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(ctx_ptr));
            let code = GetLastError();
            let _ = ready.send(Err(format!("创建窗口失败: {code}")));
            return 1;
        }
        // 用窗口实际 DPI / 客户区大小校正引擎。
        let dpi = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let ctx = &mut *ctx_ptr;
        ctx.ui.set_scale(dpi);
        let client = client_size(hwnd);
        ctx.ui.resize(
            (client.0 as f32 / dpi).round().max(1.0) as i32,
            (client.1 as f32 / dpi).round().max(1.0) as i32,
        );
        apply_icon(hwnd, ctx);
        sync_edit(hwnd, ctx);
        if frameless && topmost {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            force_foreground(hwnd);
        }
        if topmost {
            SetWindowPos(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        InvalidateRect(hwnd, std::ptr::null(), 0);
        UpdateWindow(hwnd);
        SetTimer(hwnd, HOVER_TIMER_ID, 120, None);
        let frame_len = ctx.ui.frame().len();
        let _ = frame_len;
        alive.store(true, Ordering::SeqCst);
        if ready.send(Ok(hwnd as isize)).is_err() {
            // 调用方已超时放弃：销毁窗口并退出，避免留下无人管理的窗口线程。
            alive.store(false, Ordering::SeqCst);
            DestroyWindow(hwnd);
            drop(Box::from_raw(ctx_ptr));
            return 1;
        }

        let mut running = true;
        while running {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    running = false;
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if IsWindow(hwnd) == 0 {
                    running = false;
                    break;
                }
            }
            if !running {
                break;
            }
            let ctx = &mut *ctx_ptr;
            while let Ok(cmd) = ctx.rx.try_recv() {
                match cmd {
                    WinCmd::Update {
                        title,
                        doc,
                        action,
                        raise,
                    } => {
                        ctx.action = action;
                        ctx.snap = doc.snap;
                        ctx.snap_margin = doc.snap_margin;
                        ctx.snap_zone = doc.snap_zone;
                        ctx.ui.set_doc(doc);
                        let t = wide(&title);
                        SetWindowTextW(hwnd, t.as_ptr());
                        apply_icon(hwnd, ctx);
                        if raise {
                            ShowWindow(hwnd, SW_SHOW);
                            force_foreground(hwnd);
                        }
                        sync_edit(hwnd, ctx);
                    }
                    WinCmd::Move { x, y } => {
                        let scale = ctx.ui.scale().max(0.5);
                        let px = (x as f32 * scale).round() as i32;
                        let py = (y as f32 * scale).round() as i32;
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            px,
                            py,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    WinCmd::Close => {
                        DestroyWindow(hwnd);
                        running = false;
                        // 窗口销毁会派发 WM_NCDESTROY，此时不能再通过 ctx 读取命令队列。
                        break;
                    }
                }
            }
            if !running || IsWindow(hwnd) == 0 {
                break;
            }
            let ctx = &mut *ctx_ptr;
            if ctx.ui.poll_async() {
                apply_icon(hwnd, ctx);
                sync_edit(hwnd, ctx);
            }
            if ctx.ui.dirty() || ctx.ui.animating() {
                sync_edit(hwnd, ctx);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                UpdateWindow(hwnd);
            }
            if ctx.ui.animating() {
                // 界面内容动画按显示器刷新率逐帧上屏。
                if !wait_vsync() {
                    std::thread::sleep(Duration::from_millis(8));
                }
            } else {
                // 空闲等待新消息 / 命令唤醒（最多 8ms）。
                MsgWaitForMultipleObjectsEx(
                    0,
                    std::ptr::null(),
                    8,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
        alive.store(false, Ordering::SeqCst);
        // WinCtx 由窗口线程自己回收，避免 WM_NCDESTROY 释放后线程循环再访问悬垂指针。
        drop(Box::from_raw(ctx_ptr));
        0
    }
}

/// 计算相对锚点窗口贴靠后的窗口左上角（屏幕物理坐标）；锚点不存在 / 已关闭返回 None。
fn placement_rect(placement: Option<WindowPlacement>, win_w: i32, win_h: i32) -> Option<(i32, i32)> {
    let p = placement?;
    let anchor_hwnd = {
        let reg = registry().lock().unwrap();
        let entry = reg.get(&p.anchor)?;
        if !entry.alive.load(Ordering::SeqCst) || entry.hwnd == 0 {
            return None;
        }
        entry.hwnd
    };
    unsafe {
        if IsWindow(anchor_hwnd as HWND) == 0 {
            return None;
        }
        let mut ar = RECT::default();
        if GetWindowRect(anchor_hwnd as HWND, &mut ar) == 0 {
            return None;
        }
        let (ax, ay, aw, ah) = (ar.left, ar.top, ar.right - ar.left, ar.bottom - ar.top);
        Some(match p.direction {
            WindowDirection::Up => (ax + (aw - win_w) / 2, ay - win_h),
            WindowDirection::Down => (ax + (aw - win_w) / 2, ay + ah),
            WindowDirection::Left => (ax - win_w, ay + (ah - win_h) / 2),
            WindowDirection::Right => (ax + aw, ay + (ah - win_h) / 2),
        })
    }
}

unsafe fn ensure_class() -> std::result::Result<(), String> {
    static ONCE: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let name = wide("NebulaUiWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            let code = GetLastError();
            if code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!("注册窗口类失败: {code}"));
            }
        }
        Ok(())
    })
    .clone()
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinCtx;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ptr;
    match msg {
        WM_SIZE => {
            if wparam == SIZE_MINIMIZED as usize {
                return 0;
            }
            ctx.ui
                .set_window_maximized(wparam == SIZE_MAXIMIZED as usize);
            let (cw, ch) = client_size(hwnd);
            let _ = cw;
            let _ = ch;
            let scale = ctx.ui.scale().max(0.5);
            let lw = (cw as f32 / scale).round().max(1.0) as i32;
            let lh = (ch as f32 / scale).round().max(1.0) as i32;
            ctx.ui.resize(lw, lh);
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_DPICHANGED => {
            let dpi = (wparam & 0xFFFF) as i32;
            let scale = dpi.max(96) as f32 / 96.0;
            ctx.ui.set_scale(scale);
            let suggested = &*(lparam as *const RECT);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let (cw, ch) = client_size(hwnd);
            ctx.ui.resize(
                (cw as f32 / scale).round().max(1.0) as i32,
                (ch as f32 / scale).round().max(1.0) as i32,
            );
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_NCCALCSIZE => {
            if !ctx.frameless {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            // 无边框窗口把整个窗口矩形作为客户区，不绘制系统标题栏 / 边框。
            // 最大化时 Windows 会按系统边框把窗口外扩，客户区改贴显示器工作区避免内容被裁。
            if wparam != 0 && lparam != 0 && IsZoomed(hwnd) != 0 {
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                if !mon.is_null() {
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        rcMonitor: RECT::default(),
                        rcWork: RECT::default(),
                        dwFlags: 0,
                    };
                    if GetMonitorInfoW(mon, &mut mi) != 0 {
                        let p = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                        p.rgrc[0] = mi.rcWork;
                    }
                }
            }
            0
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam as *mut MINMAXINFO);
            let min = if ctx.frameless { 16 } else { 360 };
            info.ptMinTrackSize.x = min;
            info.ptMinTrackSize.y = if ctx.frameless { 16 } else { 240 };
            // 最大化限制在所在显示器的工作区（不遮住任务栏）。
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !mon.is_null() {
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    rcMonitor: RECT::default(),
                    rcWork: RECT::default(),
                    dwFlags: 0,
                };
                if GetMonitorInfoW(mon, &mut mi) != 0 {
                    info.ptMaxPosition.x = mi.rcWork.left - mi.rcMonitor.left;
                    info.ptMaxPosition.y = mi.rcWork.top - mi.rcMonitor.top;
                    info.ptMaxSize.x = mi.rcWork.right - mi.rcWork.left;
                    info.ptMaxSize.y = mi.rcWork.bottom - mi.rcWork.top;
                }
            }
            0
        }
        WM_NCHITTEST => {
            if !ctx.frameless || ctx.layered {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let mut pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            let scale = ctx.ui.scale().max(0.5);
            let (pw, ph) = ctx.ui.pixel_size();
            let lx = (pt.x as f32 / scale).round() as i32;
            let ly = (pt.y as f32 / scale).round() as i32;
            // 内置窗口按钮优先命中，避免被边缘缩放区域抢走。
            if ctx.ui.window_button_at(lx, ly) {
                return HTCLIENT as LRESULT;
            }
            // 窗口边缘交给系统处理缩放 / 贴靠。
            if IsZoomed(hwnd) == 0 {
                let border = (6.0 * scale).round().max(4.0) as i32;
                let on_left = pt.x < border;
                let on_right = pt.x >= pw - border;
                let on_top = pt.y < border;
                let on_bottom = pt.y >= ph - border;
                if on_top && on_left {
                    return HTTOPLEFT as LRESULT;
                }
                if on_top && on_right {
                    return HTTOPRIGHT as LRESULT;
                }
                if on_bottom && on_left {
                    return HTBOTTOMLEFT as LRESULT;
                }
                if on_bottom && on_right {
                    return HTBOTTOMRIGHT as LRESULT;
                }
                if on_left {
                    return HTLEFT as LRESULT;
                }
                if on_right {
                    return HTRIGHT as LRESULT;
                }
                if on_top {
                    return HTTOP as LRESULT;
                }
                if on_bottom {
                    return HTBOTTOM as LRESULT;
                }
            }
            // 顶部标题栏区域交给系统处理拖动、双击最大化与贴靠；内置按钮保留给引擎。
            if ctx.draggable && ly >= 0 && ly < 36 {
                return HTCAPTION as LRESULT;
            }
            HTCLIENT as LRESULT
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if ctx.layered {
                let _ = paint_layered(hwnd, ctx);
            } else if !hdc.is_null() {
                let (cw, ch) = client_size(hwnd);
                let (pw, ph) = ctx.ui.pixel_size();
                let frame = ctx.ui.frame();
                if frame.len() >= (pw as usize * ph as usize * 4) {
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: pw,
                            biHeight: -ph,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB,
                            biSizeImage: 0,
                            biXPelsPerMeter: 0,
                            biYPelsPerMeter: 0,
                            biClrUsed: 0,
                            biClrImportant: 0,
                        },
                        ..Default::default()
                    };
                    StretchDIBits(
                        hdc,
                        0,
                        0,
                        cw.max(1),
                        ch.max(1),
                        0,
                        0,
                        pw,
                        ph,
                        frame.as_ptr() as *const c_void,
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
            }
            if !hdc.is_null() {
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            let fg = ctx.ui.theme().text;
            let bg = ctx.ui.theme().surface;
            SetTextColor(hdc, colorref(fg));
            SetBkColor(hdc, colorref(bg));
            let brush = match ctx.edit_brush {
                Some((c, b)) if c == bg => b,
                _ => {
                    if let Some((_, old)) = ctx.edit_brush.take() {
                        DeleteObject(old as HGDIOBJ);
                    }
                    let b = CreateSolidBrush(colorref(bg));
                    ctx.edit_brush = Some((bg, b));
                    b
                }
            };
            brush as LRESULT
        }
        WM_COMMAND => {
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let ctl = lparam as HWND;
            if code == EN_CHANGE && !ctl.is_null() {
                if let Some(edit) = &ctx.edit {
                    if edit.hwnd == ctl as usize && !ctx.updating_edit {
                        let text = edit_text(ctl);
                        let name = edit.name.clone();
                        ctx.ui.set_input_value(&name, &text);
                    }
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = logical_xy(ctx, lparam);
            super::input::set_pointer(ctx.id, x, y);
            super::input::set_pointer_down(ctx.id, true);
            let handler = ctx.action.clone();
            ctx.ui.emit_window_event("按下", x, y, Some(&handler));
            if ctx.draggable && !ctx.ui.window_button_at(x, y) {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                let mut wr = RECT::default();
                GetWindowRect(hwnd, &mut wr);
                ctx.drag = Some(DragState {
                    cursor: (pt.x, pt.y),
                    win: (wr.left, wr.top),
                    moved: false,
                });
            }
            let handler = ctx.action.clone();
            ctx.ui.mouse_down(x, y, Some(&handler));
            SetCapture(hwnd);
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = logical_xy(ctx, lparam);
            super::input::set_pointer(ctx.id, x, y);
            super::input::set_pointer_down(ctx.id, false);
            let handler = ctx.action.clone();
            if let Some(drag) = ctx.drag.take() {
                ReleaseCapture();
                if drag.moved {
                    let scale = ctx.ui.scale().max(0.5);
                    if ctx.snap {
                        let mut work = RECT::default();
                        SystemParametersInfoW(
                            SPI_GETWORKAREA,
                            0,
                            &mut work as *mut RECT as *mut c_void,
                            0,
                        );
                        let mut wr = RECT::default();
                        GetWindowRect(hwnd, &mut wr);
                        let zone = (ctx.snap_zone as f32 * scale).round() as i32;
                        let margin = (ctx.snap_margin as f32 * scale).round() as i32;
                        let (nx, ny) = snap_to_work_area(wr, work, zone, margin);
                        if nx != wr.left || ny != wr.top {
                            SetWindowPos(
                                hwnd,
                                std::ptr::null_mut(),
                                nx,
                                ny,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    let mut wr = RECT::default();
                    GetWindowRect(hwnd, &mut wr);
                    let sx = (wr.left as f32 / scale).round() as i32;
                    let sy = (wr.top as f32 / scale).round() as i32;
                    ctx.ui.emit_window_event("拖动结束", sx, sy, Some(&handler));
                } else {
                    ctx.ui.emit_window_event("松开", x, y, Some(&handler));
                    ctx.ui.emit_window_event("点击", x, y, Some(&handler));
                }
            } else {
                ctx.ui.emit_window_event("松开", x, y, Some(&handler));
                ctx.ui.emit_window_event("点击", x, y, Some(&handler));
            }
            let handler = ctx.action.clone();
            ctx.ui.mouse_up(x, y, Some(&handler));
            if let Some(cmd) = ctx.ui.take_window_command() {
                match cmd {
                    WindowCommand::Minimize => {
                        ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    WindowCommand::Maximize => {
                        if IsZoomed(hwnd) != 0 {
                            ShowWindow(hwnd, SW_RESTORE);
                        } else {
                            ShowWindow(hwnd, SW_MAXIMIZE);
                        }
                    }
                    WindowCommand::Close => {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                }
            }
            ReleaseCapture();
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_TIMER => {
            if wparam == HOVER_TIMER_ID && GetCapture() != hwnd && ctx.drag.is_none() {
                let mut pt = POINT::default();
                let mut wr = RECT::default();
                GetCursorPos(&mut pt);
                GetWindowRect(hwnd, &mut wr);
                let inside =
                    pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
                if inside && !ctx.hover {
                    ctx.hover = true;
                    let scale = ctx.ui.scale().max(0.5);
                    let lx = ((pt.x - wr.left) as f32 / scale).round() as i32;
                    let ly = ((pt.y - wr.top) as f32 / scale).round() as i32;
                    let handler = ctx.action.clone();
                    ctx.ui.emit_window_event("悬停", lx, ly, Some(&handler));
                } else if !inside && ctx.hover {
                    ctx.hover = false;
                    let handler = ctx.action.clone();
                    ctx.ui.emit_window_event("离开", 0, 0, Some(&handler));
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = logical_xy(ctx, lparam);
            super::input::set_pointer(ctx.id, x, y);
            if let Some(mut drag) = ctx.drag.take() {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                let dx = pt.x - drag.cursor.0;
                let dy = pt.y - drag.cursor.1;
                if !drag.moved && dx * dx + dy * dy > 9 {
                    drag.moved = true;
                    let handler = ctx.action.clone();
                    ctx.ui.emit_window_event("拖动开始", x, y, Some(&handler));
                }
                if drag.moved {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        drag.win.0 + dx,
                        drag.win.1 + dy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                ctx.drag = Some(drag);
                return 0;
            }
            if ctx.ui.mouse_move(x, y) {
                sync_edit(hwnd, ctx);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_RBUTTONUP => {
            let (x, y) = logical_xy(ctx, lparam);
            let handler = ctx.action.clone();
            ctx.ui.emit_window_event("右键", x, y, Some(&handler));
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32;
            let mut pt = POINT {
                x: (lparam & 0xFFFF) as i16 as i32,
                y: ((lparam >> 16) & 0xFFFF) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            let step = -delta / 120 * 60;
            let _ = pt;
            if ctx.ui.scroll_by(step) {
                sync_edit(hwnd, ctx);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            if let Some(label) = key_label(wparam as u16) {
                super::input::set_key(ctx.id, &label, true);
            }
            let key = wparam as u16;
            let action = match key {
                VK_PRIOR => Some(Key::Up),
                VK_NEXT => Some(Key::Down),
                VK_HOME => Some(Key::Home),
                VK_END => Some(Key::End),
                VK_TAB => Some(Key::Tab),
                VK_ESCAPE => Some(Key::Escape),
                _ => None,
            };
            let handled = match key {
                VK_PRIOR => ctx.ui.scroll_by(-(ctx.ui.height() - 60).max(40)),
                VK_NEXT => ctx.ui.scroll_by((ctx.ui.height() - 60).max(40)),
                VK_HOME => ctx.ui.scroll_by(i32::MIN / 2),
                VK_END => ctx.ui.scroll_by(i32::MAX / 2),
                VK_TAB => {
                    // 无 Edit 覆盖层时由主窗口接管焦点切换。
                    ctx.edit.is_none() && ctx.ui.key(Key::Tab)
                }
                _ => false,
            };
            let _ = action;
            if handled {
                sync_edit(hwnd, ctx);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_KEYUP => {
            if let Some(label) = key_label(wparam as u16) {
                super::input::set_key(ctx.id, &label, false);
            }
            0
        }
        WM_KILLFOCUS => {
            super::input::clear_keys(ctx.id);
            0
        }
        WM_APP_WAKE => 0,
        WM_APP_SYNC => {
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_APP_COMMIT => {
            let handler = ctx.action.clone();
            ctx.ui.commit_focus(Some(&handler), 0, 0);
            sync_edit(hwnd, ctx);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_SETCURSOR => {
            if ((lparam as u32) & 0xFFFF) == HTCLIENT {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                let scale = ctx.ui.scale().max(0.5);
                let x = (pt.x as f32 / scale).round() as i32;
                let y = (pt.y as f32 / scale).round() as i32;
                let cursor = if ctx.ui.hand_at(x, y) {
                    LoadCursorW(std::ptr::null_mut(), IDC_HAND)
                } else {
                    LoadCursorW(std::ptr::null_mut(), IDC_ARROW)
                };
                SetCursor(cursor);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            super::input::remove(ctx.id);
            KillTimer(hwnd, HOVER_TIMER_ID);
            ctx.destroy_edit(hwnd);
            ctx.destroy_icons();
            if let Some((_, brush)) = ctx.edit_brush.take() {
                DeleteObject(brush as HGDIOBJ);
            }
            PostQuitMessage(0);
            0
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 把新窗口提到前台并取得键盘焦点，避免从资源管理器启动后按键仍落在后台窗口。
unsafe fn force_foreground(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let fg_thread = if fg.is_null() {
        0
    } else {
        GetWindowThreadProcessId(fg, std::ptr::null_mut())
    };
    let cur_thread = GetCurrentThreadId();
    let attached = fg_thread != 0 && fg_thread != cur_thread;
    if attached {
        AttachThreadInput(cur_thread, fg_thread, 1);
    }
    BringWindowToTop(hwnd);
    SetForegroundWindow(hwnd);
    if GetForegroundWindow() != hwnd {
        SwitchToThisWindow(hwnd, 1);
    }
    SetFocus(hwnd);
    if attached {
        AttachThreadInput(cur_thread, fg_thread, 0);
    }
}

/// 虚拟键码 → 规范按键名（字母 / 数字 / 方向键 / 常用功能键）。
fn key_label(vk: u16) -> Option<String> {
    let name = match vk {
        VK_LEFT => "left".to_string(),
        VK_RIGHT => "right".to_string(),
        VK_UP => "up".to_string(),
        VK_DOWN => "down".to_string(),
        VK_SPACE => "space".to_string(),
        VK_RETURN => "enter".to_string(),
        VK_ESCAPE => "escape".to_string(),
        VK_TAB => "tab".to_string(),
        VK_BACK => "backspace".to_string(),
        VK_DELETE => "delete".to_string(),
        VK_SHIFT => "shift".to_string(),
        VK_CONTROL => "ctrl".to_string(),
        VK_MENU => "alt".to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        vk if (0x41..=0x5A).contains(&vk) => ((vk as u8) as char).to_ascii_lowercase().to_string(),
        _ => return None,
    };
    Some(name)
}

/// 分层窗口上屏：把软件帧（直通 alpha BGRA）预乘后交给 UpdateLayeredWindow。
/// 预乘缓冲与 DIB 位图按窗口尺寸复用，逐帧刷新不再反复分配内存与创建 / 销毁 GDI 对象。
unsafe fn paint_layered(hwnd: HWND, ctx: &mut WinCtx) -> bool {
    let (pw, ph) = ctx.ui.pixel_size();
    let need = pw as usize * ph as usize * 4;
    if ctx.ui.frame().len() < need {
        return false;
    }
    ctx.layer_premul.resize(need, 0);
    {
        let frame = ctx.ui.frame();
        for (src, dst) in frame[..need]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(ctx.layer_premul.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = src[3] as u32;
            if a == 0 {
                dst.copy_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                dst.copy_from_slice(src);
            } else {
                for c in 0..3 {
                    let t = src[c] as u32 * a + 128;
                    dst[c] = ((t + (t >> 8)) >> 8) as u8;
                }
                dst[3] = src[3];
            }
        }
    }
    let screen_dc = GetDC(std::ptr::null_mut());
    if screen_dc.is_null() {
        return false;
    }
    let need_new = match &ctx.layer_dib {
        Some(d) => d.w != pw || d.h != ph,
        None => true,
    };
    if need_new {
        ctx.layer_dib = None;
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return false;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: pw,
                biHeight: -ph,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp as HGDIOBJ);
            }
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return false;
        }
        let old = SelectObject(mem_dc, hbmp as HGDIOBJ);
        ctx.layer_dib = Some(LayerDib {
            w: pw,
            h: ph,
            mem_dc,
            hbmp: hbmp as HGDIOBJ,
            old,
            bits,
        });
    }
    let mut wr = RECT::default();
    GetWindowRect(hwnd, &mut wr);
    let dst = POINT {
        x: wr.left,
        y: wr.top,
    };
    let size = windows_sys::Win32::Foundation::SIZE {
        cx: pw,
        cy: ph,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = match &ctx.layer_dib {
        Some(dib) => {
            std::ptr::copy_nonoverlapping(
                ctx.layer_premul.as_ptr(),
                dib.bits as *mut u8,
                need,
            );
            UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &dst,
                &size,
                dib.mem_dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            )
        }
        None => 0,
    };
    ReleaseDC(std::ptr::null_mut(), screen_dc);
    ok != 0
}

fn logical_xy(ctx: &WinCtx, lparam: LPARAM) -> (i32, i32) {
    let scale = ctx.ui.scale().max(0.5);
    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    (
        (x as f32 / scale).round() as i32,
        (y as f32 / scale).round() as i32,
    )
}

/// 拖动结束后计算窗口吸附位置（物理像素）：距工作区边缘 `zone` 内贴边并保留 `margin` 留白，
/// 其余情况把窗口夹取回工作区（窗口大于工作区时贴左上角）。
fn snap_to_work_area(win: RECT, work: RECT, zone: i32, margin: i32) -> (i32, i32) {
    let w = win.right - win.left;
    let h = win.bottom - win.top;
    let zone = zone.max(0);
    let margin = margin.max(0);
    let mut x = win.left;
    let mut y = win.top;
    if win.left - work.left <= zone {
        x = work.left + margin;
    } else if work.right - win.right <= zone {
        x = work.right - w - margin;
    }
    if win.top - work.top <= zone {
        y = work.top + margin;
    } else if work.bottom - win.bottom <= zone {
        y = work.bottom - h - margin;
    }
    let min_x = work.left + margin;
    let max_x = (work.right - w - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - h - margin).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut rc);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

fn wide(text: &str) -> Vec<u16> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    units
}

fn colorref(color: u32) -> windows_sys::Win32::Foundation::COLORREF {
    ((color & 0x0000FF) << 16) | (color & 0x00FF00) | ((color >> 16) & 0x0000FF)
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

fn edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; (len.max(0) as usize) + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

fn apply_icon(hwnd: HWND, ctx: &mut WinCtx) {
    let Some(icon) = ctx.ui.doc_icon() else {
        return;
    };
    unsafe {
        ctx.destroy_icons();
        if let Some(hicon) = create_hicon(&icon) {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, hicon as LPARAM);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, hicon as LPARAM);
            ctx.icons = (hicon, 0);
        }
    }
}

unsafe fn create_hicon(data: &ImageData) -> Option<usize> {
    let w = data.width.max(1) as usize;
    let h = data.height.max(1) as usize;
    let need = w.checked_mul(h)?.checked_mul(4)?;
    if data.bgra.len() < need {
        return None;
    }
    let w = w as i32;
    let h = h as i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let color = CreateDIBSection(
        std::ptr::null_mut(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits,
        std::ptr::null_mut(),
        0,
    );
    if color.is_null() || bits.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(
        data.bgra.as_ptr(),
        bits as *mut u8,
        need,
    );
    let mask_stride = (((w + 15) / 16) * 2) as usize;
    let mask_bits = vec![0u8; mask_stride * h as usize];
    let mask = CreateBitmap(w, h, 1, 1, mask_bits.as_ptr() as *const c_void);
    if mask.is_null() {
        DeleteObject(color as HGDIOBJ);
        return None;
    }
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info);
    DeleteObject(mask as HGDIOBJ);
    DeleteObject(color as HGDIOBJ);
    if icon.is_null() {
        None
    } else {
        Some(icon as usize)
    }
}

fn sync_edit(hwnd: HWND, ctx: &mut WinCtx) {
    let focused = ctx.ui.focused_input();
    let Some(f) = focused.as_ref().filter(|f| !f.readonly && !f.disabled) else {
        ctx.destroy_edit(hwnd);
        return;
    };
    let need_new = match &ctx.edit {
        Some(e) => e.name != f.name || e.multiline != f.multiline || e.password != f.password,
        None => true,
    };
    if need_new {
        ctx.destroy_edit(hwnd);
        if let Some(edit) = create_overlay_edit(hwnd, ctx, f) {
            ctx.edit = Some(edit);
        }
    }
    let Some(edit) = &ctx.edit else {
        return;
    };
    let edit_hwnd = edit.hwnd as HWND;
    let scale = ctx.ui.scale().max(0.5);
    let x = (f.rect.x as f32 * scale).round() as i32;
    let y = (f.rect.y as f32 * scale).round() as i32;
    let w = (f.rect.w as f32 * scale).round().max(10.0) as i32;
    let h = (f.rect.h as f32 * scale).round().max(10.0) as i32;
    unsafe {
        SetWindowPos(edit_hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        let current = edit_text(edit_hwnd);
        if current != f.value {
            ctx.updating_edit = true;
            let text = wide(&f.value);
            SetWindowTextW(edit_hwnd, text.as_ptr());
            ctx.updating_edit = false;
        }
        ShowWindow(edit_hwnd, SW_SHOW);
        if GetFocus() != edit_hwnd {
            SetFocus(edit_hwnd);
        }
    }
}

fn create_overlay_edit(hwnd: HWND, ctx: &mut WinCtx, f: &FocusedInput) -> Option<EditOverlay> {
    unsafe {
        let scale = ctx.ui.scale().max(0.5);
        let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
        if f.multiline {
            style |= WS_VSCROLL | ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL;
        } else {
            style |= ES_AUTOHSCROLL as u32;
            if f.password {
                style |= ES_PASSWORD as u32;
            }
        }
        let class = wide("Edit");
        let body = wide(&f.value);
        let x = (f.rect.x as f32 * scale).round() as i32;
        let y = (f.rect.y as f32 * scale).round() as i32;
        let w = (f.rect.w as f32 * scale).round().max(10.0) as i32;
        let h = (f.rect.h as f32 * scale).round().max(10.0) as i32;
        let edit_hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            body.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            hwnd,
            std::ptr::null_mut(),
            instance(),
            std::ptr::null(),
        );
        if edit_hwnd.is_null() {
            return None;
        }
        let px = ((f.size.max(1) as f32) * scale).round().max(8.0) as i32;
        let face = wide(if f.multiline { "Consolas" } else { "Microsoft YaHei UI" });
        let font = CreateFontW(
            -px,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face.as_ptr(),
        );
        SendMessageW(edit_hwnd, WM_SETFONT, font as usize, 1);
        if !f.placeholder.is_empty() && !f.multiline {
            let hint = wide(&f.placeholder);
            SendMessageW(edit_hwnd, EM_SETCUEBANNER, 1, hint.as_ptr() as isize);
        }
        SetWindowSubclass(
            edit_hwnd,
            Some(edit_proc),
            1,
            if f.multiline { 1 } else { 0 },
        );
        Some(EditOverlay {
            hwnd: edit_hwnd as usize,
            name: f.name.clone(),
            multiline: f.multiline,
            password: f.password,
            font,
        })
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let parent = GetParent(hwnd);
    if data == 0 && msg == WM_MOUSEWHEEL && !parent.is_null() {
        return SendMessageW(parent, WM_MOUSEWHEEL, wparam, lparam);
    }
    if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_CHAR && data == 0 {
        if let Some(ch) = char::from_u32(wparam as u32) {
            if ch >= ' ' {
                let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut WinCtx;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(f) = ctx.ui.focused_input() {
                        if f.input_type == InputType::Number
                            && !(ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+'))
                        {
                            return 0;
                        }
                    }
                }
            }
        }
    }
    if msg == WM_KEYDOWN {
        let vk = wparam as u16;
        if vk == VK_RETURN && data == 0 {
            let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut WinCtx;
            if !ptr.is_null() {
                PostMessageW(parent, WM_APP_COMMIT, 0, 0);
            }
            return 0;
        }
        if vk == VK_ESCAPE || vk == VK_TAB {
            let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut WinCtx;
            if !ptr.is_null() {
                let ctx = &mut *ptr;
                ctx.ui.key(if vk == VK_ESCAPE {
                    Key::Escape
                } else {
                    Key::Tab
                });
                PostMessageW(parent, WM_APP_SYNC, 0, 0);
                return 0;
            }
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::snap_to_work_area;
    use windows_sys::Win32::Foundation::RECT;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn snap_flush_to_near_edges() {
        let work = rect(0, 0, 2560, 1380);
        // 距右/下边 30 物理像素内 → 贴右、贴下。
        let win = rect(2190, 982, 2565, 1557);
        assert_eq!(snap_to_work_area(win, work, 60, 0), (2185, 805));
        // 距左/上边 30 物理像素内 → 贴左、贴上。
        let win2 = rect(25, 20, 400, 595);
        assert_eq!(snap_to_work_area(win2, work, 60, 0), (0, 0));
    }

    #[test]
    fn snap_keeps_margin_and_clamps_inside_work_area() {
        let work = rect(0, 0, 2560, 1380);
        let win = rect(2190, 800, 2565, 1375);
        assert_eq!(snap_to_work_area(win, work, 60, 25), (2160, 780));
        // 拖出屏幕外也夹回工作区。
        let off = rect(-200, 900, 175, 1475);
        assert_eq!(snap_to_work_area(off, work, 60, 0), (0, 805));
        // 中屏松手保持原地。
        let mid = rect(1000, 400, 1375, 975);
        assert_eq!(snap_to_work_area(mid, work, 60, 0), (1000, 400));
    }
}
