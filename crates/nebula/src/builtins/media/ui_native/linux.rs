//! Linux 自绘原生窗口：动态加载 libX11（不引入编译期依赖）+ 软件帧缓冲。
//!
//! 窗口线程负责 X11 事件循环：把鼠标 / 键盘事件转成 `SoftUi` 的状态变更，
//! 再把 `SoftUi` 输出的 BGRA 帧通过 `XPutImage` 上屏。

#![allow(dead_code, unused_unsafe)]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, Once, OnceLock};
use std::time::Duration;

use libloading::Library;

use crate::base::error::Result;
use crate::builtins::err;
use crate::builtins::ui::model::{
    UiActionHandler, UiDoc, WindowDirection, WindowPlacement,
};

use super::engine::{Key, SoftUi};

type XDisplay = c_void;
// X11 协议的 Window / Atom 在 64 位桌面 Linux 上是 64 位标识；显式固定宽度，
// 避免在 Windows 测试构建里因 `c_ulong` 宽度不同而类型不匹配。
type XWindow = u64;
type XAtom = u64;
type XGc = *mut c_void;
type XImage = *mut c_void;
type Visual = c_void;

const KEY_PRESS: c_int = 2;
const KEY_RELEASE: c_int = 3;
const BUTTON_PRESS: c_int = 4;
const BUTTON_RELEASE: c_int = 5;
const MOTION_NOTIFY: c_int = 6;
const FOCUS_OUT: c_int = 10;
const EXPOSE: c_int = 12;
const CONFIGURE_NOTIFY: c_int = 22;
const CLIENT_MESSAGE: c_int = 33;

const EXPOSURE_MASK: c_long = 1 << 15;
const STRUCTURE_NOTIFY_MASK: c_long = 1 << 17;
const FOCUS_CHANGE_MASK: c_long = 1 << 21;
const BUTTON_PRESS_MASK: c_long = 1 << 2;
const BUTTON_RELEASE_MASK: c_long = 1 << 3;
const POINTER_MOTION_MASK: c_long = 1 << 6;
const KEY_PRESS_MASK: c_long = 1 << 0;
const KEY_RELEASE_MASK: c_long = 1 << 1;

const XK_BACKSPACE: c_ulong = 0xff08;
const XK_TAB: c_ulong = 0xff09;
const XK_RETURN: c_ulong = 0xff0d;
const XK_ESCAPE: c_ulong = 0xff1b;
const XK_HOME: c_ulong = 0xff50;
const XK_LEFT: c_ulong = 0xff51;
const XK_UP: c_ulong = 0xff52;
const XK_RIGHT: c_ulong = 0xff53;
const XK_DOWN: c_ulong = 0xff54;
const XK_PAGE_UP: c_ulong = 0xff55;
const XK_PAGE_DOWN: c_ulong = 0xff56;
const XK_END: c_ulong = 0xff57;
const XK_KP_ENTER: c_ulong = 0xff8d;
const XK_DELETE: c_ulong = 0xffff;
const XK_SHIFT_L: c_ulong = 0xffe1;
const XK_SHIFT_R: c_ulong = 0xffe2;
const XK_CONTROL_L: c_ulong = 0xffe3;
const XK_CONTROL_R: c_ulong = 0xffe4;
const XK_ALT_L: c_ulong = 0xffe9;
const XK_ALT_R: c_ulong = 0xffea;
const XK_SPACE: c_ulong = 0x0020;

#[repr(C)]
#[derive(Clone, Copy)]
union XEvent {
    pad: [c_long; 24],
}

#[repr(C)]
struct XAnyEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
}

#[repr(C)]
struct XMotionEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    is_hint: c_char,
    same_screen: c_int,
}

#[repr(C)]
struct XButtonEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    button: c_uint,
    same_screen: c_int,
}

#[repr(C)]
struct XKeyEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    keycode: c_uint,
    same_screen: c_int,
}

#[repr(C)]
struct XConfigureEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    event: XWindow,
    window: XWindow,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    above: XWindow,
    override_redirect: c_int,
}

#[repr(C)]
struct XClientMessageEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut XDisplay,
    window: XWindow,
    message_type: XAtom,
    format: c_int,
    data: [c_long; 5],
}

struct X11 {
    _libx11: Library,
    _libc: Library,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut XDisplay,
    close_display: unsafe extern "C" fn(*mut XDisplay) -> c_int,
    default_screen: unsafe extern "C" fn(*mut XDisplay) -> c_int,
    display_width: unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int,
    display_height: unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int,
    root_window: unsafe extern "C" fn(*mut XDisplay, c_int) -> XWindow,
    default_visual: unsafe extern "C" fn(*mut XDisplay, c_int) -> *mut Visual,
    default_depth: unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int,
    create_simple_window: unsafe extern "C" fn(
        *mut XDisplay,
        XWindow,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_uint,
        c_ulong,
        c_ulong,
    ) -> XWindow,
    destroy_window: unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int,
    map_window: unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int,
    raise_window: unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int,
    move_window: unsafe extern "C" fn(*mut XDisplay, XWindow, c_int, c_int) -> c_int,
    select_input: unsafe extern "C" fn(*mut XDisplay, XWindow, c_long) -> c_int,
    flush: unsafe extern "C" fn(*mut XDisplay) -> c_int,
    pending: unsafe extern "C" fn(*mut XDisplay) -> c_int,
    next_event: unsafe extern "C" fn(*mut XDisplay, *mut XEvent) -> c_int,
    intern_atom: unsafe extern "C" fn(*mut XDisplay, *const c_char, c_int) -> XAtom,
    set_wm_protocols: unsafe extern "C" fn(*mut XDisplay, XWindow, *mut XAtom, c_int) -> c_int,
    change_property: unsafe extern "C" fn(
        *mut XDisplay,
        XWindow,
        XAtom,
        XAtom,
        c_int,
        c_int,
        *const u8,
        c_int,
    ) -> c_int,
    store_name: unsafe extern "C" fn(*mut XDisplay, XWindow, *const c_char) -> c_int,
    get_geometry: unsafe extern "C" fn(
        *mut XDisplay,
        XWindow,
        *mut XWindow,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> c_int,
    translate_coords: unsafe extern "C" fn(
        *mut XDisplay,
        XWindow,
        XWindow,
        c_int,
        c_int,
        *mut c_int,
        *mut c_int,
        *mut XWindow,
    ) -> c_int,
    create_gc: unsafe extern "C" fn(*mut XDisplay, XWindow, c_ulong, *mut c_void) -> XGc,
    free_gc: unsafe extern "C" fn(*mut XDisplay, XGc) -> c_int,
    create_image: unsafe extern "C" fn(
        *mut XDisplay,
        *mut Visual,
        c_uint,
        c_int,
        c_int,
        *mut c_void,
        c_uint,
        c_uint,
        c_int,
        c_int,
    ) -> XImage,
    destroy_image: unsafe extern "C" fn(XImage) -> c_int,
    put_image: unsafe extern "C" fn(
        *mut XDisplay,
        XWindow,
        XGc,
        XImage,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
    ) -> c_int,
    lookup_string: unsafe extern "C" fn(
        *mut XKeyEvent,
        *mut c_char,
        c_int,
        *mut c_ulong,
        *mut c_void,
    ) -> c_int,
    set_error_handler: Option<unsafe extern "C" fn(Option<unsafe extern "C" fn(*mut XDisplay, *mut c_void) -> c_int>) -> Option<unsafe extern "C" fn(*mut XDisplay, *mut c_void) -> c_int>>,
    malloc: unsafe extern "C" fn(usize) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
}

unsafe extern "C" fn ignore_x_error(_display: *mut XDisplay, _event: *mut c_void) -> c_int {
    0
}

impl X11 {
    fn load() -> std::result::Result<X11, String> {
        let libx11 = unsafe { Library::new("libX11.so.6") }
            .or_else(|_| unsafe { Library::new("libX11.so") })
            .map_err(|e| format!("无法加载 libX11（原生窗口需要 X11 桌面）：{e}"))?;
        let libc = unsafe { Library::new("libc.so.6") }
            .map_err(|e| format!("无法加载 libc：{e}"))?;
        // Xlib 在多个窗口线程 / 主线程屏幕尺寸查询并发使用前必须先调用 XInitThreads。
        static XINIT_THREADS: Once = Once::new();
        XINIT_THREADS.call_once(|| unsafe {
            if let Ok(init) = libx11.get::<unsafe extern "C" fn() -> c_int>(b"XInitThreads\0") {
                let _ = (*init)();
            }
        });
        unsafe {
            macro_rules! sym {
                ($lib:expr, $name:literal, $ty:ty) => {{
                    let s = $lib
                        .get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("缺少 X11 符号 {}：{e}", $name))?;
                    *s
                }};
            }
            let api = X11 {
                open_display: sym!(libx11, "XOpenDisplay", unsafe extern "C" fn(*const c_char) -> *mut XDisplay),
                close_display: sym!(libx11, "XCloseDisplay", unsafe extern "C" fn(*mut XDisplay) -> c_int),
                default_screen: sym!(libx11, "XDefaultScreen", unsafe extern "C" fn(*mut XDisplay) -> c_int),
                display_width: sym!(libx11, "XDisplayWidth", unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int),
                display_height: sym!(libx11, "XDisplayHeight", unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int),
                root_window: sym!(libx11, "XRootWindow", unsafe extern "C" fn(*mut XDisplay, c_int) -> XWindow),
                default_visual: sym!(libx11, "XDefaultVisual", unsafe extern "C" fn(*mut XDisplay, c_int) -> *mut Visual),
                default_depth: sym!(libx11, "XDefaultDepth", unsafe extern "C" fn(*mut XDisplay, c_int) -> c_int),
                create_simple_window: sym!(
                    libx11,
                    "XCreateSimpleWindow",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, c_int, c_int, c_uint, c_uint, c_uint, c_ulong, c_ulong) -> XWindow
                ),
                destroy_window: sym!(libx11, "XDestroyWindow", unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int),
                map_window: sym!(libx11, "XMapWindow", unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int),
                raise_window: sym!(libx11, "XRaiseWindow", unsafe extern "C" fn(*mut XDisplay, XWindow) -> c_int),
                move_window: sym!(
                    libx11,
                    "XMoveWindow",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, c_int, c_int) -> c_int
                ),
                select_input: sym!(libx11, "XSelectInput", unsafe extern "C" fn(*mut XDisplay, XWindow, c_long) -> c_int),
                flush: sym!(libx11, "XFlush", unsafe extern "C" fn(*mut XDisplay) -> c_int),
                pending: sym!(libx11, "XPending", unsafe extern "C" fn(*mut XDisplay) -> c_int),
                next_event: sym!(libx11, "XNextEvent", unsafe extern "C" fn(*mut XDisplay, *mut XEvent) -> c_int),
                intern_atom: sym!(libx11, "XInternAtom", unsafe extern "C" fn(*mut XDisplay, *const c_char, c_int) -> XAtom),
                set_wm_protocols: sym!(libx11, "XSetWMProtocols", unsafe extern "C" fn(*mut XDisplay, XWindow, *mut XAtom, c_int) -> c_int),
                change_property: sym!(
                    libx11,
                    "XChangeProperty",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, XAtom, XAtom, c_int, c_int, *const u8, c_int) -> c_int
                ),
                store_name: sym!(libx11, "XStoreName", unsafe extern "C" fn(*mut XDisplay, XWindow, *const c_char) -> c_int),
                get_geometry: sym!(
                    libx11,
                    "XGetGeometry",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, *mut XWindow, *mut c_int, *mut c_int, *mut c_uint, *mut c_uint, *mut c_uint, *mut c_uint) -> c_int
                ),
                translate_coords: sym!(
                    libx11,
                    "XTranslateCoordinates",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, XWindow, c_int, c_int, *mut c_int, *mut c_int, *mut XWindow) -> c_int
                ),
                create_gc: sym!(libx11, "XCreateGC", unsafe extern "C" fn(*mut XDisplay, XWindow, c_ulong, *mut c_void) -> XGc),
                free_gc: sym!(libx11, "XFreeGC", unsafe extern "C" fn(*mut XDisplay, XGc) -> c_int),
                create_image: sym!(
                    libx11,
                    "XCreateImage",
                    unsafe extern "C" fn(*mut XDisplay, *mut Visual, c_uint, c_int, c_int, *mut c_void, c_uint, c_uint, c_int, c_int) -> XImage
                ),
                destroy_image: sym!(libx11, "XDestroyImage", unsafe extern "C" fn(XImage) -> c_int),
                put_image: sym!(
                    libx11,
                    "XPutImage",
                    unsafe extern "C" fn(*mut XDisplay, XWindow, XGc, XImage, c_int, c_int, c_int, c_int, c_uint, c_uint) -> c_int
                ),
                lookup_string: sym!(
                    libx11,
                    "XLookupString",
                    unsafe extern "C" fn(*mut XKeyEvent, *mut c_char, c_int, *mut c_ulong, *mut c_void) -> c_int
                ),
                set_error_handler: libx11
                    .get::<unsafe extern "C" fn(Option<unsafe extern "C" fn(*mut XDisplay, *mut c_void) -> c_int>) -> Option<unsafe extern "C" fn(*mut XDisplay, *mut c_void) -> c_int>>(b"XSetErrorHandler\0")
                    .ok()
                    .map(|s| *s),
                malloc: sym!(libc, "malloc", unsafe extern "C" fn(usize) -> *mut c_void),
                free: sym!(libc, "free", unsafe extern "C" fn(*mut c_void)),
                _libx11: libx11,
                _libc: libc,
            };
            Ok(api)
        }
    }
}

enum Cmd {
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
    tx: mpsc::Sender<Cmd>,
    alive: Arc<AtomicBool>,
    window: Arc<Mutex<u64>>,
}

fn registry() -> &'static Mutex<HashMap<u64, Entry>> {
    static REG: OnceLock<Mutex<HashMap<u64, Entry>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 显示窗口：已存在则更新内容，否则新开窗口线程。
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
                let _ = entry.tx.send(Cmd::Update {
                    title: title.to_string(),
                    doc,
                    action,
                    raise: true,
                });
                return Ok(());
            }
            reg.remove(&id);
        }
    }
    let title = title.to_string();
    let alive = Arc::new(AtomicBool::new(false));
    let alive_thread = alive.clone();
    super::input::reset(id);
    let (tx, rx) = mpsc::channel::<Cmd>();
    let window_slot = Arc::new(Mutex::new(0u64));
    let window_slot_thread = window_slot.clone();
    let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<(), String>>();
    std::thread::Builder::new()
        .name(format!("nebula-window-{id}"))
        .spawn(move || {
            run_window(
                id,
                title,
                doc,
                width,
                height,
                action,
                rx,
                alive_thread,
                window_slot_thread,
                ready_tx,
            );
        })
        .map_err(|e| err(format!("创建窗口线程失败: {e}")))?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {
            registry().lock().unwrap().insert(
                id,
                Entry {
                    tx,
                    alive,
                    window: window_slot,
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
        .send(Cmd::Update {
            title: title.to_string(),
            doc,
            action,
            raise: false,
        })
        .map_err(|_| err("窗口已关闭，请重新调用 $窗口.显示$"))?;
    Ok(())
}

/// 移动已显示窗口到屏幕坐标（左上角原点）。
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
        .send(Cmd::Move { x, y })
        .map_err(|_| err("窗口已关闭，请重新调用 $窗口.显示$"))
}

/// 主屏尺寸（X11 默认屏幕宽, 高）。
pub(crate) fn screen_size() -> Option<(i32, i32)> {
    let api = X11::load().ok()?;
    unsafe {
        let display = (api.open_display)(std::ptr::null());
        if display.is_null() {
            return None;
        }
        let screen = (api.default_screen)(display);
        let w = (api.display_width)(display, screen);
        let h = (api.display_height)(display, screen);
        (api.close_display)(display);
        if w > 0 && h > 0 {
            Some((w, h))
        } else {
            None
        }
    }
}

/// 显示器工作区列表（X11 单屏，返回主屏工作区）。
pub(crate) fn screens() -> Vec<super::ScreenInfo> {
    screen_size()
        .map(|(w, h)| vec![super::ScreenInfo {
            x: 0,
            y: 0,
            w,
            h,
            primary: true,
        }])
        .unwrap_or_default()
}

/// 关闭窗口（幂等）。
pub(crate) fn close(id: u64) -> Result<()> {
    let mut reg = registry().lock().unwrap();
    if let Some(entry) = reg.remove(&id) {
        let _ = entry.tx.send(Cmd::Close);
    }
    Ok(())
}

/// 查询窗口是否仍处于打开状态。
pub(crate) fn is_open(id: u64) -> bool {
    let reg = registry().lock().unwrap();
    reg.get(&id)
        .is_some_and(|entry| entry.alive.load(Ordering::SeqCst))
}

#[allow(clippy::too_many_arguments)]
fn run_window(
    id: u64,
    title: String,
    doc: UiDoc,
    width: i32,
    height: i32,
    mut action: UiActionHandler,
    rx: mpsc::Receiver<Cmd>,
    alive: Arc<AtomicBool>,
    window_slot: Arc<Mutex<u64>>,
    ready: mpsc::Sender<std::result::Result<(), String>>,
) {
    let placement = doc.placement;
    let position = doc.position;
    let frameless = doc.frameless;
    let topmost = doc.topmost;
    let draggable = doc.draggable;
    let mut doc = doc;
    // Linux 默认视觉不带逐像素 alpha：透明请求退化为不透明背景，避免整窗变黑。
    doc.transparent = false;
    let api = match X11::load() {
        Ok(api) => api,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    unsafe {
        if let Some(set_handler) = api.set_error_handler {
            set_handler(Some(ignore_x_error));
        }
    }
    let display = unsafe { (api.open_display)(std::ptr::null()) };
    if display.is_null() {
        let _ = ready.send(Err(
            "无法连接 X11 显示（请确认 DISPLAY 与桌面环境可用）".to_string(),
        ));
        return;
    }
    let screen = unsafe { (api.default_screen)(display) };
    let root = unsafe { (api.root_window)(display, screen) };
    let w = width.max(if frameless { 1 } else { 320 });
    let h = height.max(if frameless { 1 } else { 240 });
    let mut place_x = 80;
    let mut place_y = 60;
    if let Some((px, py)) = position {
        place_x = px;
        place_y = py;
    } else if let Some((px, py)) = placement_rect(&api, display, root, placement, w, h) {
        place_x = px;
        place_y = py;
    }
    let window = unsafe {
        (api.create_simple_window)(
            display,
            root,
            place_x,
            place_y,
            w as c_uint,
            h as c_uint,
            0,
            0,
            0,
        )
    };
    if window == 0 {
        unsafe {
            (api.close_display)(display);
        }
        let _ = ready.send(Err("创建 X11 窗口失败".to_string()));
        return;
    }
    *window_slot.lock().unwrap() = window as u64;
    unsafe {
        (api.select_input)(
            display,
            window,
            EXPOSURE_MASK
                | STRUCTURE_NOTIFY_MASK
                | FOCUS_CHANGE_MASK
                | BUTTON_PRESS_MASK
                | BUTTON_RELEASE_MASK
                | POINTER_MOTION_MASK
                | KEY_PRESS_MASK
                | KEY_RELEASE_MASK,
        );
        let wm_delete = (api.intern_atom)(display, b"WM_DELETE_WINDOW\0".as_ptr() as *const c_char, 0);
        let mut protocols = [wm_delete];
        (api.set_wm_protocols)(display, window, protocols.as_mut_ptr(), 1);
        if frameless {
            let motif = (api.intern_atom)(display, b"_MOTIF_WM_HINTS\0".as_ptr() as *const c_char, 0);
            if motif != 0 {
                let hints: [u32; 5] = [2, 0, 0, 0, 0];
                (api.change_property)(
                    display,
                    window,
                    motif,
                    motif,
                    32,
                    0,
                    hints.as_ptr() as *const u8,
                    5,
                );
            }
        }
        if topmost {
            let state = (api.intern_atom)(display, b"_NET_WM_STATE\0".as_ptr() as *const c_char, 0);
            let above = (api.intern_atom)(display, b"_NET_WM_STATE_ABOVE\0".as_ptr() as *const c_char, 0);
            if state != 0 && above != 0 {
                let data: [XAtom; 1] = [above];
                (api.change_property)(
                    display,
                    window,
                    state,
                    4,
                    32,
                    0,
                    data.as_ptr() as *const u8,
                    1,
                );
            }
        }
        let gc = (api.create_gc)(display, window, 0, std::ptr::null_mut());
        let mut ui = SoftUi::new(doc, w, h);
        apply_title(&api, display, window, &title);
        apply_icon(&api, display, window, &ui);
        (api.map_window)(display, window);
        (api.flush)(display);
        alive.store(true, Ordering::SeqCst);
        if ready.send(Ok(())).is_err() {
            // 调用方已超时放弃：销毁窗口并退出，避免留下无人管理的窗口线程。
            alive.store(false, Ordering::SeqCst);
            (api.free_gc)(display, gc);
            (api.destroy_window)(display, window);
            (api.flush)(display);
            (api.close_display)(display);
            return;
        }

        let mut image: XImage = std::ptr::null_mut();
        let mut image_data: *mut u8 = std::ptr::null_mut();
        let mut image_size = (0i32, 0i32);
        let mut present = true;
        let mut running = true;
        let mut win_pos = (place_x, place_y);
        // 拖动状态：(按下时指针根坐标, 窗口起点, 是否已越过阈值)。
        let mut drag: Option<((i32, i32), (i32, i32), bool)> = None;

        while running {
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    Cmd::Update {
                        title,
                        doc,
                        action: next_action,
                        raise,
                    } => {
                        action = next_action;
                        ui.set_doc(doc);
                        apply_title(&api, display, window, &title);
                        apply_icon(&api, display, window, &ui);
                        if raise {
                            (api.raise_window)(display, window);
                            (api.flush)(display);
                        }
                        present = true;
                    }
                    Cmd::Move { x, y } => {
                        win_pos = (x, y);
                        (api.move_window)(display, window, x, y);
                        (api.flush)(display);
                    }
                    Cmd::Close => running = false,
                }
            }
            while unsafe { (api.pending)(display) } > 0 {
                let mut ev = XEvent { pad: [0; 24] };
                unsafe {
                    (api.next_event)(display, &mut ev);
                }
                let typ = unsafe { ev.pad[0] as c_int };
                match typ {
                    EXPOSE => present = true,
                    CONFIGURE_NOTIFY => {
                        let cfg = unsafe { &*(&ev as *const XEvent as *const XConfigureEvent) };
                        let (nw, nh) = (cfg.width.max(1), cfg.height.max(1));
                        if nw != ui.width() || nh != ui.height() {
                            ui.resize(nw, nh);
                            present = true;
                        }
                    }
                    CLIENT_MESSAGE => {
                        let msg = unsafe { &*(&ev as *const XEvent as *const XClientMessageEvent) };
                        if msg.data[0] as u64 == wm_delete {
                            running = false;
                        }
                    }
                    KEY_PRESS => {
                        let key_ev = &mut ev as *mut XEvent as *mut XKeyEvent;
                        let mut buf = [0 as c_char; 32];
                        let mut keysym: c_ulong = 0;
                        let len = unsafe {
                            (api.lookup_string)(
                                key_ev,
                                buf.as_mut_ptr(),
                                buf.len() as c_int,
                                &mut keysym,
                                std::ptr::null_mut(),
                            )
                        };
                        if let Some(label) = key_label(keysym) {
                            super::input::set_key(id, &label, true);
                        }
                        handle_key(&mut ui, keysym, &buf, len);
                    }
                    KEY_RELEASE => {
                        let key_ev = &mut ev as *mut XEvent as *mut XKeyEvent;
                        let mut buf = [0 as c_char; 32];
                        let mut keysym: c_ulong = 0;
                        let _ = unsafe {
                            (api.lookup_string)(
                                key_ev,
                                buf.as_mut_ptr(),
                                buf.len() as c_int,
                                &mut keysym,
                                std::ptr::null_mut(),
                            )
                        };
                        if let Some(label) = key_label(keysym) {
                            super::input::set_key(id, &label, false);
                        }
                    }
                    FOCUS_OUT => {
                        super::input::clear_keys(id);
                    }
                    BUTTON_PRESS => {
                        let b = unsafe { &*(&ev as *const XEvent as *const XButtonEvent) };
                        super::input::set_pointer(id, b.x, b.y);
                        match b.button {
                            1 => {
                                super::input::set_pointer_down(id, true);
                                ui.emit_window_event("按下", b.x, b.y, Some(&action));
                                if draggable {
                                    drag = Some(((b.x_root, b.y_root), win_pos, false));
                                }
                                ui.mouse_down(b.x, b.y, Some(&action));
                            }
                            3 => {
                                ui.emit_window_event("右键", b.x, b.y, Some(&action));
                            }
                            4 => {
                                ui.scroll_by(-60);
                            }
                            5 => {
                                ui.scroll_by(60);
                            }
                            _ => {}
                        }
                    }
                    BUTTON_RELEASE => {
                        let b = unsafe { &*(&ev as *const XEvent as *const XButtonEvent) };
                        super::input::set_pointer(id, b.x, b.y);
                        if b.button == 1 {
                            super::input::set_pointer_down(id, false);
                            if let Some((_, _start, moved)) = drag.take() {
                                if moved {
                                    ui.emit_window_event(
                                        "拖动结束",
                                        win_pos.0,
                                        win_pos.1,
                                        Some(&action),
                                    );
                                } else {
                                    ui.emit_window_event("松开", b.x, b.y, Some(&action));
                                    ui.emit_window_event("点击", b.x, b.y, Some(&action));
                                }
                            } else {
                                ui.emit_window_event("松开", b.x, b.y, Some(&action));
                                ui.emit_window_event("点击", b.x, b.y, Some(&action));
                            }
                            ui.mouse_up(b.x, b.y, Some(&action));
                            present = true;
                        }
                    }
                    MOTION_NOTIFY => {
                        let m = unsafe { &*(&ev as *const XEvent as *const XMotionEvent) };
                        super::input::set_pointer(id, m.x, m.y);
                        if let Some((origin, start, moved)) = drag {
                            let dx = m.x_root - origin.0;
                            let dy = m.y_root - origin.1;
                            let mut now_moved = moved;
                            if !now_moved && dx * dx + dy * dy > 9 {
                                now_moved = true;
                                ui.emit_window_event("拖动开始", m.x, m.y, Some(&action));
                            }
                            if now_moved {
                                win_pos = (start.0 + dx, start.1 + dy);
                                (api.move_window)(display, window, win_pos.0, win_pos.1);
                                (api.flush)(display);
                            }
                            drag = Some((origin, start, now_moved));
                        } else if ui.mouse_move(m.x, m.y) {
                            present = true;
                        }
                    }
                    _ => {}
                }
            }
            if ui.poll_async() {
                present = true;
                apply_icon(&api, display, window, &ui);
            }
            if present || ui.dirty() {
                let (fw, fh) = ui.pixel_size();
                if image.is_null() || image_size != (fw, fh) {
                    if !image.is_null() {
                        unsafe {
                            (api.destroy_image)(image);
                        }
                    }
                    let bytes = fw as usize * fh as usize * 4;
                    let data = unsafe { (api.malloc)(bytes) };
                    if data.is_null() {
                        image = std::ptr::null_mut();
                        image_data = std::ptr::null_mut();
                        image_size = (0, 0);
                    } else {
                        let visual = unsafe { (api.default_visual)(display, screen) };
                        let depth = unsafe { (api.default_depth)(display, screen) };
                        let img = unsafe {
                            (api.create_image)(
                                display,
                                visual,
                                depth as c_uint,
                                2,
                                0,
                                data,
                                fw as c_uint,
                                fh as c_uint,
                                32,
                                fw * 4,
                            )
                        };
                        if img.is_null() {
                            unsafe {
                                (api.free)(data);
                            }
                            image = std::ptr::null_mut();
                            image_data = std::ptr::null_mut();
                            image_size = (0, 0);
                        } else {
                            image = img;
                            image_data = data as *mut u8;
                            image_size = (fw, fh);
                        }
                    }
                }
                if !image.is_null() {
                    let (fw, fh) = ui.pixel_size();
                    let frame = ui.frame();
                    let len = (fw as usize * fh as usize * 4).min(frame.len());
                    unsafe {
                        std::ptr::copy_nonoverlapping(frame.as_ptr(), image_data, len);
                        (api.put_image)(
                            display,
                            window,
                            gc,
                            image,
                            0,
                            0,
                            0,
                            0,
                            fw as c_uint,
                            fh as c_uint,
                        );
                        (api.flush)(display);
                    }
                    present = false;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }

        alive.store(false, Ordering::SeqCst);
        super::input::remove(id);
        if !image.is_null() {
            (api.destroy_image)(image);
        }
        (api.free_gc)(display, gc);
        (api.destroy_window)(display, window);
        (api.flush)(display);
        (api.close_display)(display);
    }
}

/// 相对锚点窗口贴靠：通过 XGetGeometry + XTranslateCoordinates 实时读取锚点几何。
fn placement_rect(
    api: &X11,
    display: *mut XDisplay,
    root: XWindow,
    placement: Option<WindowPlacement>,
    w: i32,
    h: i32,
) -> Option<(i32, i32)> {
    let p = placement?;
    let anchor = {
        let reg = registry().lock().unwrap();
        let entry = reg.get(&p.anchor)?;
        if !entry.alive.load(Ordering::SeqCst) {
            return None;
        }
        let w = *entry.window.lock().unwrap();
        w
    };
    if anchor == 0 {
        return None;
    }
    unsafe {
        let mut r = 0;
        let mut x = 0;
        let mut y = 0;
        let mut aw: c_uint = 0;
        let mut ah: c_uint = 0;
        let mut bw: c_uint = 0;
        let mut depth: c_uint = 0;
        if (api.get_geometry)(
            display,
            anchor,
            &mut r,
            &mut x,
            &mut y,
            &mut aw,
            &mut ah,
            &mut bw,
            &mut depth,
        ) == 0
        {
            return None;
        }
        let mut ax = 0;
        let mut ay = 0;
        let mut child: XWindow = 0;
        if (api.translate_coords)(display, anchor, root, 0, 0, &mut ax, &mut ay, &mut child) == 0 {
            return None;
        }
        let (aw, ah) = (aw as i32, ah as i32);
        Some(match p.direction {
            WindowDirection::Up => (ax + (aw - w) / 2, ay - h),
            WindowDirection::Down => (ax + (aw - w) / 2, ay + ah),
            WindowDirection::Left => (ax - w, ay + (ah - h) / 2),
            WindowDirection::Right => (ax + aw, ay + (ah - h) / 2),
        })
    }
}

fn apply_icon(api: &X11, display: *mut XDisplay, window: XWindow, ui: &SoftUi) {
    let Some(icon) = ui.doc_icon() else {
        return;
    };
    if icon.width == 0 || icon.height == 0 {
        return;
    }
    let w = icon.width;
    let h = icon.height;
    let mut data: Vec<u64> = Vec::with_capacity(2 + (w * h) as usize);
    data.push(w as u64);
    data.push(h as u64);
    for px in icon.bgra.chunks_exact(4) {
        let b = px[0] as u32;
        let g = px[1] as u32;
        let r = px[2] as u32;
        let a = px[3] as u32;
        data.push(((a << 24) | (r << 16) | (g << 8) | b) as u64);
    }
    unsafe {
        let prop = (api.intern_atom)(display, b"_NET_WM_ICON\0".as_ptr() as *const c_char, 0);
        let cardinal = (api.intern_atom)(display, b"CARDINAL\0".as_ptr() as *const c_char, 0);
        (api.change_property)(
            display,
            window,
            prop,
            cardinal,
            32,
            0,
            data.as_ptr() as *const u8,
            data.len() as c_int,
        );
        (api.flush)(display);
    }
}

fn apply_title(api: &X11, display: *mut XDisplay, window: XWindow, title: &str) {
    unsafe {
        let prop = (api.intern_atom)(display, b"_NET_WM_NAME\0".as_ptr() as *const c_char, 0);
        let utf8 = (api.intern_atom)(display, b"UTF8_STRING\0".as_ptr() as *const c_char, 0);
        let bytes = title.as_bytes();
        (api.change_property)(
            display,
            window,
            prop,
            utf8,
            8,
            0,
            bytes.as_ptr(),
            bytes.len() as c_int,
        );
        let c = CString::new(title.replace('\0', "")).unwrap_or_default();
        (api.store_name)(display, window, c.as_ptr());
    }
}

/// X11 keysym → 规范按键名（字母 / 数字 / 方向键 / 常用功能键）。
fn key_label(keysym: c_ulong) -> Option<String> {
    let name = match keysym {
        XK_LEFT => "left".to_string(),
        XK_RIGHT => "right".to_string(),
        XK_UP => "up".to_string(),
        XK_DOWN => "down".to_string(),
        XK_SPACE => "space".to_string(),
        XK_RETURN | XK_KP_ENTER => "enter".to_string(),
        XK_ESCAPE => "escape".to_string(),
        XK_TAB => "tab".to_string(),
        XK_BACKSPACE => "backspace".to_string(),
        XK_DELETE => "delete".to_string(),
        XK_SHIFT_L | XK_SHIFT_R => "shift".to_string(),
        XK_CONTROL_L | XK_CONTROL_R => "ctrl".to_string(),
        XK_ALT_L | XK_ALT_R => "alt".to_string(),
        0x30..=0x39 => char::from_u32(keysym as u32)?.to_string(),
        0x41..=0x5a | 0x61..=0x7a => {
            let ch = char::from_u32(keysym as u32)?.to_ascii_lowercase();
            ch.to_string()
        }
        _ => return None,
    };
    Some(name)
}

fn handle_key(ui: &mut SoftUi, keysym: c_ulong, buf: &[c_char], len: c_int) {
    let key = match keysym {
        XK_BACKSPACE => Some(Key::Backspace),
        XK_DELETE => Some(Key::Delete),
        XK_RETURN | XK_KP_ENTER => Some(Key::Enter),
        XK_TAB => Some(Key::Tab),
        XK_ESCAPE => Some(Key::Escape),
        XK_LEFT => Some(Key::Left),
        XK_RIGHT => Some(Key::Right),
        XK_HOME => Some(Key::Home),
        XK_END => Some(Key::End),
        XK_UP => Some(Key::Up),
        XK_DOWN => Some(Key::Down),
        _ => None,
    };
    if let Some(key) = key {
        ui.key(key);
        return;
    }
    if keysym == XK_PAGE_UP {
        ui.scroll_by(-(ui.height() - 60).max(40));
        return;
    }
    if keysym == XK_PAGE_DOWN {
        ui.scroll_by((ui.height() - 60).max(40));
        return;
    }
    if len > 0 {
        let n = len.max(0) as usize;
        let bytes: Vec<u8> = buf[..n].iter().map(|c| *c as u8).collect();
        // XLookupString 返回 Latin-1 单字节，非 ASCII 字节按 ISO-8859-1 还原。
        if bytes.iter().all(|b| *b < 0x80) {
            if let Ok(s) = String::from_utf8(bytes) {
                ui.input_text(&s);
            }
        } else {
            let s: String = bytes.iter().map(|b| *b as char).collect();
            ui.input_text(&s);
        }
    }
}
