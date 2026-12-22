//! macOS 自绘原生窗口：通过 ObjC 运行时动态调用 AppKit + CoreGraphics。
//!
//! AppKit 要求在主线程创建窗口与派发事件，因此本后端不新开窗口线程：
//! - `show` / `update` / `close` 只把命令放进队列；
//! - 宿主主线程周期性调用 [`pump_main_thread`]（启动器主循环已接入），
//!   由它创建 NSWindow、把 `SoftUi` 的 BGRA 帧包成 CGImage 设为图层内容，并把鼠标 / 键盘事件
//!   转发回 `SoftUi`。

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

use libloading::Library;

use crate::base::error::Result;
use crate::builtins::err;
use crate::builtins::ui::model::{
    UiActionHandler, UiDoc, WindowDirection, WindowPlacement,
};

use super::engine::{Key, SoftUi};

type Id = *mut c_void;
type Sel = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

#[repr(C)]
struct ObjcSuper {
    receiver: Id,
    superclass: Id,
}

struct ObjC {
    _objc: Library,
    _appkit: Library,
    _cg: Library,
    msg_send: usize,
    msg_send_super: usize,
    msg_send_stret: Option<usize>,
    get_class: unsafe extern "C" fn(*const c_char) -> Id,
    sel_register: unsafe extern "C" fn(*const c_char) -> Sel,
    allocate_class: unsafe extern "C" fn(Id, *const c_char, usize) -> Id,
    register_class: unsafe extern "C" fn(Id),
    add_method: unsafe extern "C" fn(Id, Sel, *const c_void, *const c_char) -> i8,
    nsapp_cls: Id,
    nswindow_cls: Id,
    nsview_cls: Id,
    nsdate_cls: Id,
    nsstring_cls: Id,
    nsthread_cls: Id,
    view_cls: AtomicPtr<c_void>,
    run_loop_mode: Id,
    cg_colorspace_create: unsafe extern "C" fn() -> *mut c_void,
    cg_colorspace_release: unsafe extern "C" fn(*mut c_void),
    cg_provider_create: unsafe extern "C" fn(
        *mut c_void,
        *const c_void,
        usize,
        Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>,
    ) -> *mut c_void,
    cg_provider_release: unsafe extern "C" fn(*mut c_void),
    cg_image_create: unsafe extern "C" fn(
        usize,
        usize,
        usize,
        usize,
        usize,
        *mut c_void,
        u32,
        *mut c_void,
        *const f64,
        bool,
        u32,
    ) -> *mut c_void,
    cg_image_release: unsafe extern "C" fn(*mut c_void),
}

static API: OnceLock<std::result::Result<ObjC, String>> = OnceLock::new();
static APP_READY: AtomicBool = AtomicBool::new(false);
static VIEW_CLASS_READY: AtomicBool = AtomicBool::new(false);

unsafe impl Send for ObjC {}
unsafe impl Sync for ObjC {}

impl ObjC {
    fn load() -> std::result::Result<ObjC, String> {
        unsafe {
            let objc = Library::new("/usr/lib/libobjc.A.dylib")
                .map_err(|e| format!("无法加载 libobjc：{e}"))?;
            let appkit = Library::new("/System/Library/Frameworks/AppKit.framework/AppKit")
                .map_err(|e| format!("无法加载 AppKit：{e}"))?;
            let cg = Library::new("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
                .map_err(|e| format!("无法加载 CoreGraphics：{e}"))?;

            macro_rules! sym {
                ($lib:expr, $name:literal, $ty:ty) => {{
                    let s = $lib
                        .get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("缺少 macOS 符号 {}：{e}", $name))?;
                    *s
                }};
            }
            macro_rules! addr {
                ($lib:expr, $name:literal) => {{
                    let s = $lib
                        .get::<unsafe extern "C" fn()>(concat!($name, "\0").as_bytes())
                        .map_err(|e| format!("缺少 macOS 符号 {}：{e}", $name))?;
                    *s as usize
                }};
            }
            let get_class =
                sym!(objc, "objc_getClass", unsafe extern "C" fn(*const c_char) -> Id);
            let sel_register = sym!(
                objc,
                "sel_registerName",
                unsafe extern "C" fn(*const c_char) -> Sel
            );
            let allocate_class = sym!(
                objc,
                "objc_allocateClassPair",
                unsafe extern "C" fn(Id, *const c_char, usize) -> Id
            );
            let register_class = sym!(
                objc,
                "objc_registerClassPair",
                unsafe extern "C" fn(Id)
            );
            let add_method = sym!(
                objc,
                "class_addMethod",
                unsafe extern "C" fn(Id, Sel, *const c_void, *const c_char) -> i8
            );
            let class = |name: &str| -> std::result::Result<Id, String> {
                let c = CString::new(name).map_err(|e| e.to_string())?;
                let id = get_class(c.as_ptr());
                if id.is_null() {
                    Err(format!("找不到 ObjC 类 {name}"))
                } else {
                    Ok(id)
                }
            };
            let mode_sym = appkit
                .get::<*mut c_void>(b"NSDefaultRunLoopMode\0")
                .map_err(|e| format!("缺少 NSDefaultRunLoopMode：{e}"))?;
            let mode_addr = *mode_sym as *mut *mut c_void;
            let run_loop_mode = if mode_addr.is_null() {
                std::ptr::null_mut()
            } else {
                *mode_addr
            };
            Ok(ObjC {
                msg_send: addr!(objc, "objc_msgSend"),
                msg_send_super: addr!(objc, "objc_msgSendSuper"),
                msg_send_stret: objc
                    .get::<unsafe extern "C" fn()>(b"objc_msgSend_stret\0")
                    .ok()
                    .map(|s| *s as usize),
                get_class,
                sel_register,
                allocate_class,
                register_class,
                add_method,
                nsapp_cls: class("NSApplication")?,
                nswindow_cls: class("NSWindow")?,
                nsview_cls: class("NSView")?,
                nsdate_cls: class("NSDate")?,
                nsstring_cls: class("NSString")?,
                nsthread_cls: class("NSThread")?,
                view_cls: AtomicPtr::new(std::ptr::null_mut()),
                run_loop_mode,
                cg_colorspace_create: sym!(
                    cg,
                    "CGColorSpaceCreateDeviceRGB",
                    unsafe extern "C" fn() -> *mut c_void
                ),
                cg_colorspace_release: sym!(
                    cg,
                    "CGColorSpaceRelease",
                    unsafe extern "C" fn(*mut c_void)
                ),
                cg_provider_create: sym!(
                    cg,
                    "CGDataProviderCreateWithData",
                    unsafe extern "C" fn(*mut c_void, *const c_void, usize, Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>) -> *mut c_void
                ),
                cg_provider_release: sym!(
                    cg,
                    "CGDataProviderRelease",
                    unsafe extern "C" fn(*mut c_void)
                ),
                cg_image_create: sym!(
                    cg,
                    "CGImageCreate",
                    unsafe extern "C" fn(usize, usize, usize, usize, usize, *mut c_void, u32, *mut c_void, *const f64, bool, u32) -> *mut c_void
                ),
                cg_image_release: sym!(
                    cg,
                    "CGImageRelease",
                    unsafe extern "C" fn(*mut c_void)
                ),
                _objc: objc,
                _appkit: appkit,
                _cg: cg,
            })
        }
    }

    fn sel(&self, name: &str) -> Sel {
        let c = CString::new(name).unwrap_or_default();
        unsafe { (self.sel_register)(c.as_ptr()) }
    }

    fn class(&self, name: &str) -> Id {
        let c = CString::new(name).unwrap_or_default();
        unsafe { (self.get_class)(c.as_ptr()) }
    }

    unsafe fn msg0(&self, obj: Id, sel: &str) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg0_void(&self, obj: Id, sel: &str) {
        let f: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel));
    }

    unsafe fn msg0_i8(&self, obj: Id, sel: &str) -> i8 {
        let f: unsafe extern "C" fn(Id, Sel) -> i8 = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg0_u64(&self, obj: Id, sel: &str) -> u64 {
        let f: unsafe extern "C" fn(Id, Sel) -> u64 = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg0_u16(&self, obj: Id, sel: &str) -> u16 {
        let f: unsafe extern "C" fn(Id, Sel) -> u16 = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg0_f64(&self, obj: Id, sel: &str) -> f64 {
        let f: unsafe extern "C" fn(Id, Sel) -> f64 = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg0_pt(&self, obj: Id, sel: &str) -> NSPoint {
        let f: unsafe extern "C" fn(Id, Sel) -> NSPoint = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    /// 读取返回 NSRect 的方法（如 `frame`）；x86_64 macOS 走 `objc_msgSend_stret`。
    unsafe fn msg0_rect(&self, obj: Id, sel: &str) -> NSRect {
        let _ = self.msg_send_stret;
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        if let Some(stret) = self.msg_send_stret {
            let f: unsafe extern "C" fn(*mut NSRect, Id, Sel) = std::mem::transmute(stret);
            let mut out = NSRect {
                origin: NSPoint { x: 0.0, y: 0.0 },
                size: NSSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            f(&mut out, obj, self.sel(sel));
            return out;
        }
        let f: unsafe extern "C" fn(Id, Sel) -> NSRect = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel))
    }

    unsafe fn msg1_obj(&self, obj: Id, sel: &str, arg: Id) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel), arg)
    }

    unsafe fn msg1_obj_void(&self, obj: Id, sel: &str, arg: Id) {
        let f: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel), arg);
    }

    unsafe fn msg1_i8_void(&self, obj: Id, sel: &str, arg: i8) {
        let f: unsafe extern "C" fn(Id, Sel, i8) = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel), arg);
    }

    unsafe fn msg1_u64_void(&self, obj: Id, sel: &str, arg: u64) {
        let f: unsafe extern "C" fn(Id, Sel, u64) = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel), arg);
    }

    unsafe fn msg1_f64(&self, obj: Id, sel: &str, arg: f64) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, f64) -> Id = std::mem::transmute(self.msg_send);
        f(obj, self.sel(sel), arg)
    }

    unsafe fn nsstring(&self, text: &str) -> Id {
        let c = CString::new(text.replace('\0', "")).unwrap_or_default();
        let sel = self.sel("stringWithUTF8String:");
        let f: unsafe extern "C" fn(Id, Sel, *const c_char) -> Id =
            std::mem::transmute(self.msg_send);
        f(self.nsstring_cls, sel, c.as_ptr())
    }

    unsafe fn is_main_thread(&self) -> bool {
        let f: unsafe extern "C" fn(Id, Sel) -> i8 = std::mem::transmute(self.msg_send);
        f(self.nsthread_cls, self.sel("isMainThread")) != 0
    }

    /// 初始化 NSApplication 与自定义 NSView 子类（只在主线程调用一次）。
    fn ensure_app(&self) -> bool {
        unsafe {
            if !APP_READY.load(Ordering::SeqCst) {
                if !self.is_main_thread() {
                    return false;
                }
                let app = self.msg0(self.nsapp_cls, "sharedApplication");
                self.msg1_u64_void(app, "setActivationPolicy:", 0);
                self.msg0_void(app, "finishLaunching");
                APP_READY.store(true, Ordering::SeqCst);
            }
            if !VIEW_CLASS_READY.load(Ordering::SeqCst) {
                if !self.register_view_class() {
                    return false;
                }
                VIEW_CLASS_READY.store(true, Ordering::SeqCst);
            }
        }
        true
    }

    fn register_view_class(&self) -> bool {
        unsafe {
            let name = CString::new("NebulaSoftView").unwrap_or_default();
            let cls = (self.allocate_class)(self.nsview_cls, name.as_ptr(), 0);
            if cls.is_null() {
                return false;
            }
            let add = |sel: &str, f: usize, types: &str| {
                let s = self.sel(sel);
                let t = CString::new(types).unwrap_or_default();
                (self.add_method)(cls, s, f as *const c_void, t.as_ptr());
            };
            add("isFlipped", cb_is_flipped as *const () as usize, "c@:");
            add("acceptsFirstResponder", cb_accepts as *const () as usize, "c@:");
            add("mouseDown:", cb_mouse_down as *const () as usize, "v@:@");
            add("mouseUp:", cb_mouse_up as *const () as usize, "v@:@");
            add("mouseDragged:", cb_mouse_dragged as *const () as usize, "v@:@");
            add("mouseMoved:", cb_mouse_moved as *const () as usize, "v@:@");
            add("rightMouseDown:", cb_right_mouse_down as *const () as usize, "v@:@");
            add("scrollWheel:", cb_scroll_wheel as *const () as usize, "v@:@");
            add("keyDown:", cb_key_down as *const () as usize, "v@:@");
            add("keyUp:", cb_key_up as *const () as usize, "v@:@");
            add("flagsChanged:", cb_flags_changed as *const () as usize, "v@:@");
            add("setFrameSize:", cb_set_frame_size as *const () as usize, "v@:{CGSize=dd}");
            add("windowWillClose:", cb_window_will_close as *const () as usize, "v@:@");
            add("windowShouldClose:", cb_window_should_close as *const () as usize, "c@:@");
            (self.register_class)(cls);
            self.view_cls.store(cls, Ordering::SeqCst);
            !cls.is_null()
        }
    }

    fn app(&self) -> Id {
        unsafe { self.msg0(self.nsapp_cls, "sharedApplication") }
    }
}

macro_rules! api {
    () => {
        match API.get() {
            Some(Ok(api)) => api,
            _ => return,
        }
    };
}

/// 主线程泵：处理窗口命令、刷新脏窗口并派发 AppKit 事件。
pub(crate) fn pump_main_thread() {
    let api = match API.get_or_init(ObjC::load) {
        Ok(api) => api,
        Err(_) => return,
    };
    unsafe {
        if !api.is_main_thread() {
            return;
        }
    }
    {
        retired().lock().unwrap().tick += 1;
    }
    sweep_retired(api);
    let cmds: Vec<Cmd> = {
        let mut q = QUEUE.get_or_init(|| Mutex::new(VecDeque::new())).lock().unwrap();
        q.drain(..).collect()
    };
    let has_windows = !windows().lock().unwrap().is_empty();
    if cmds.is_empty() && !has_windows {
        return;
    }
    if !api.ensure_app() {
        return;
    }
    // 主线程每轮事件都包一层自动释放池，避免 NSDate / NSString / NSEvent 泄漏。
    let pool = unsafe {
        let pool_cls = api.class("NSAutoreleasePool");
        if pool_cls.is_null() {
            std::ptr::null_mut()
        } else {
            api.msg0(api.msg0(pool_cls, "alloc"), "init")
        }
    };
    for cmd in cmds {
        apply_command(api, cmd);
    }
    present_windows(api);
    pump_events(api);
    cleanup_closed(api);
    if !pool.is_null() {
        unsafe {
            api.msg0_void(pool, "drain");
        }
    }
}

enum Cmd {
    Create {
        id: u64,
        title: String,
        doc: UiDoc,
        width: i32,
        height: i32,
        action: UiActionHandler,
        position: Option<(i32, i32)>,
        placement: Option<WindowPlacement>,
        alive: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
        reply: mpsc::Sender<std::result::Result<(), String>>,
    },
    Update {
        id: u64,
        title: String,
        doc: UiDoc,
        action: UiActionHandler,
        raise: bool,
    },
    Move {
        id: u64,
        x: i32,
        y: i32,
    },
    Close {
        id: u64,
    },
}

struct MacWindow {
    window: usize,
    view: usize,
    ui: SoftUi,
    action: UiActionHandler,
    alive: Arc<AtomicBool>,
    closed: bool,
    buf: Vec<u8>,
    /// 上一帧缓冲：等 CoreAnimation 提交完旧图层内容后再释放，避免悬空指针。
    prev_buf: Vec<u8>,
}

static QUEUE: OnceLock<Mutex<VecDeque<Cmd>>> = OnceLock::new();
static WINDOWS: OnceLock<Mutex<HashMap<u64, MacWindow>>> = OnceLock::new();
static VIEW_IDS: OnceLock<Mutex<HashMap<usize, u64>>> = OnceLock::new();
static REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> = OnceLock::new();

/// 延迟回收队列：关闭的 NSWindow 与像素缓冲保留若干个主线程泵周期再释放，
/// 避免 CoreAnimation 图层提交尚未完成时引用到已释放的像素数据。
struct Retired {
    tick: u64,
    windows: Vec<(u64, usize)>,
    bufs: Vec<(u64, Vec<u8>)>,
}

fn retired() -> &'static Mutex<Retired> {
    static RETIRED: OnceLock<Mutex<Retired>> = OnceLock::new();
    RETIRED.get_or_init(|| {
        Mutex::new(Retired {
            tick: 0,
            windows: Vec::new(),
            bufs: Vec::new(),
        })
    })
}

fn retire_buf(buf: Vec<u8>) {
    if buf.is_empty() {
        return;
    }
    let mut r = retired().lock().unwrap();
    let tick = r.tick;
    r.bufs.push((tick, buf));
}

fn retire_window(window: usize, bufs: Vec<Vec<u8>>) {
    let mut r = retired().lock().unwrap();
    let tick = r.tick;
    if window != 0 {
        r.windows.push((tick, window));
    }
    for buf in bufs {
        if !buf.is_empty() {
            r.bufs.push((tick, buf));
        }
    }
}

/// 释放超过保留期（5 个泵周期）的旧 NSWindow 与像素缓冲。
fn sweep_retired(api: &ObjC) {
    let (windows, bufs) = {
        let mut r = retired().lock().unwrap();
        let tick = r.tick;
        let all_windows = std::mem::take(&mut r.windows);
        let (old_windows, keep_windows): (Vec<_>, Vec<_>) = all_windows
            .into_iter()
            .partition(|(t, _)| tick.saturating_sub(*t) >= 5);
        r.windows = keep_windows;
        let all_bufs = std::mem::take(&mut r.bufs);
        let (old_bufs, keep_bufs): (Vec<_>, Vec<_>) = all_bufs
            .into_iter()
            .partition(|(t, _)| tick.saturating_sub(*t) >= 5);
        r.bufs = keep_bufs;
        (
            old_windows.into_iter().map(|(_, w)| w).collect::<Vec<_>>(),
            old_bufs.into_iter().map(|(_, b)| b).collect::<Vec<_>>(),
        )
    };
    for w in windows {
        unsafe {
            api.msg0_void(w as Id, "release");
        }
    }
    drop(bufs);
}

fn windows() -> &'static Mutex<HashMap<u64, MacWindow>> {
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn view_ids() -> &'static Mutex<HashMap<usize, u64>> {
    VIEW_IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn registry() -> &'static Mutex<HashMap<u64, Arc<AtomicBool>>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn enqueue(cmd: Cmd) {
    QUEUE
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .unwrap()
        .push_back(cmd);
}

/// 显示窗口：已存在则更新内容，否则排队等待主线程创建。
pub(crate) fn show(
    id: u64,
    title: &str,
    doc: UiDoc,
    width: i32,
    height: i32,
    action: UiActionHandler,
) -> Result<()> {
    let mut reg = registry().lock().unwrap();
    if reg.len() >= 64 {
        reg.retain(|_, a| a.load(Ordering::SeqCst));
    }
    if let Some(alive) = reg.get(&id) {
        if alive.load(Ordering::SeqCst) {
            enqueue(Cmd::Update {
                id,
                title: title.to_string(),
                doc,
                action,
                raise: true,
            });
            return Ok(());
        }
        reg.remove(&id);
    }
    let alive = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    super::input::reset(id);
    reg.insert(id, alive.clone());
    drop(reg);
    let (reply_tx, reply_rx) = mpsc::channel();
    let placement = doc.placement;
    let position = doc.position;
    let min_w = if doc.frameless { 1 } else { 320 };
    let min_h = if doc.frameless { 1 } else { 240 };
    enqueue(Cmd::Create {
        id,
        title: title.to_string(),
        doc,
        width: width.max(min_w),
        height: height.max(min_h),
        action,
        position,
        placement,
        alive: alive.clone(),
        cancelled: cancelled.clone(),
        reply: reply_tx,
    });
    match reply_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            cancelled.store(true, Ordering::SeqCst);
            registry().lock().unwrap().remove(&id);
            Err(err(e))
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            cancelled.store(true, Ordering::SeqCst);
            registry().lock().unwrap().remove(&id);
            Err(err(
                "macOS 原生窗口需要宿主主线程周期性调用 nebula::ui_pump()（启动器主循环已自动接入）",
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            registry().lock().unwrap().remove(&id);
            Err(err("创建原生窗口失败"))
        }
    }
}

/// 更新已显示窗口；窗口不存在或已关闭时报错。
pub(crate) fn update(id: u64, title: &str, doc: UiDoc, action: UiActionHandler) -> Result<()> {
    let reg = registry().lock().unwrap();
    let Some(alive) = reg.get(&id) else {
        return Err(err("窗口未显示，请先调用 $窗口.显示$"));
    };
    if !alive.load(Ordering::SeqCst) {
        return Err(err("窗口已关闭，请重新调用 $窗口.显示$"));
    }
    drop(reg);
    enqueue(Cmd::Update {
        id,
        title: title.to_string(),
        doc,
        action,
        raise: false,
    });
    Ok(())
}

/// 移动已显示窗口到屏幕坐标（屏幕逻辑像素，左上角原点）。
pub(crate) fn move_window(id: u64, x: i32, y: i32) -> Result<()> {
    let reg = registry().lock().unwrap();
    let Some(alive) = reg.get(&id) else {
        return Err(err("窗口未显示，请先调用 $窗口.显示$"));
    };
    if !alive.load(Ordering::SeqCst) {
        return Err(err("窗口已关闭，请重新调用 $窗口.显示$"));
    }
    drop(reg);
    enqueue(Cmd::Move { id, x, y });
    Ok(())
}

/// 主屏可用尺寸（逻辑点；必须在主线程调用，否则返回 None）。
pub(crate) fn screen_size() -> Option<(i32, i32)> {
    let api = API.get()?.as_ref().ok()?;
    unsafe {
        if !api.is_main_thread() {
            return None;
        }
        let screen = api.msg0(api.class("NSScreen"), "mainScreen");
        if screen.is_null() {
            return None;
        }
        let frame = api.msg0_rect(screen, "visibleFrame");
        if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return None;
        }
        Some((frame.size.width as i32, frame.size.height as i32))
    }
}

/// 显示器工作区列表（macOS 暂返回主屏可见区域）。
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
    if let Some(alive) = registry().lock().unwrap().remove(&id) {
        alive.store(false, Ordering::SeqCst);
    }
    super::input::remove(id);
    enqueue(Cmd::Close { id });
    Ok(())
}

/// 查询窗口是否仍处于打开状态。
pub(crate) fn is_open(id: u64) -> bool {
    registry()
        .lock()
        .unwrap()
        .get(&id)
        .is_some_and(|alive| alive.load(Ordering::SeqCst))
}

fn apply_command(api: &ObjC, cmd: Cmd) {
    match cmd {
        Cmd::Create {
            id,
            title,
            doc,
            width,
            height,
            action,
            position,
            placement,
            alive,
            cancelled,
            reply,
        } => {
            if cancelled.load(Ordering::SeqCst) {
                let _ = reply.send(Err("窗口创建已取消".to_string()));
                return;
            }
            match create_window(api, &title, doc, width, height, position, placement) {
                Ok((window, view, ui)) => {
                    alive.store(true, Ordering::SeqCst);
                    let view_key = view as usize;
                    view_ids().lock().unwrap().insert(view_key, id);
                    windows().lock().unwrap().insert(
                        id,
                        MacWindow {
                            window: window as usize,
                            view: view_key,
                            ui,
                            action,
                            alive,
                            closed: false,
                            buf: Vec::new(),
                            prev_buf: Vec::new(),
                        },
                    );
                    let _ = reply.send(Ok(()));
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            }
        }
        Cmd::Update {
            id,
            title,
            doc,
            action,
            raise,
        } => {
            let mut map = windows().lock().unwrap();
            let Some(win) = map.get_mut(&id) else {
                return;
            };
            win.action = action;
            win.ui.set_doc(doc);
            win.closed = false;
            let window = win.window as Id;
            unsafe {
                let ns_title = api.nsstring(&title);
                api.msg1_obj_void(window, "setTitle:", ns_title);
                if raise {
                    api.msg1_obj_void(window, "makeKeyAndOrderFront:", std::ptr::null_mut());
                    let app = api.app();
                    api.msg1_i8_void(app, "activateIgnoringOtherApps:", 1);
                }
            }
            set_app_icon(api, &win.ui);
        }
        Cmd::Move { id, x, y } => {
            let window = {
                let map = windows().lock().unwrap();
                map.get(&id)
                    .filter(|w| !w.closed && w.alive.load(Ordering::SeqCst))
                    .map(|w| w.window as Id)
            };
            if let Some(window) = window {
                unsafe {
                    move_window_to(api, window, x, y);
                }
            }
        }
        Cmd::Close { id } => {
            super::input::remove(id);
            let removed = windows().lock().unwrap().remove(&id);
            if let Some(mut win) = removed {
                view_ids().lock().unwrap().remove(&(win.view as usize));
                win.alive.store(false, Ordering::SeqCst);
                let window = win.window as Id;
                unsafe {
                    api.msg0_void(window, "close");
                    api.msg1_obj_void(window, "orderOut:", std::ptr::null_mut());
                }
                // 窗口释放与像素缓冲延后回收，等图层事务提交完成再处理。
                retire_window(
                    win.window,
                    vec![
                        std::mem::take(&mut win.buf),
                        std::mem::take(&mut win.prev_buf),
                    ],
                );
            }
        }
    }
}

fn create_window(
    api: &ObjC,
    title: &str,
    doc: UiDoc,
    width: i32,
    height: i32,
    position: Option<(i32, i32)>,
    placement: Option<WindowPlacement>,
) -> std::result::Result<(Id, Id, SoftUi), String> {
    unsafe {
        let view_cls = api.view_cls.load(Ordering::SeqCst);
        if view_cls.is_null() {
            return Err("NSView 子类未注册".to_string());
        }
        let window_cls = api.nswindow_cls;
        let alloc = api.msg0(window_cls, "alloc");
        if alloc.is_null() {
            return Err("NSWindow 分配失败".to_string());
        }
        let frame = NSRect {
            origin: NSPoint { x: 0.0, y: 0.0 },
            size: NSSize {
                width: width as f64,
                height: height as f64,
            },
        };
        let frameless = doc.frameless;
        let topmost = doc.topmost;
        let transparent = doc.transparent;
        let draggable = doc.draggable;
        let style: u64 = if frameless { 0 } else { 1 | 2 | 4 | 8 };
        let init_sel = api.sel("initWithContentRect:styleMask:backing:defer:");
        let init: unsafe extern "C" fn(Id, Sel, NSRect, u64, u64, i8) -> Id =
            std::mem::transmute(api.msg_send);
        let window = init(alloc, init_sel, frame, style, 2, 0);
        if window.is_null() {
            return Err("创建 NSWindow 失败".to_string());
        }
        let view_alloc = api.msg0(view_cls, "alloc");
        let view_init_sel = api.sel("initWithFrame:");
        let view_init: unsafe extern "C" fn(Id, Sel, NSRect) -> Id =
            std::mem::transmute(api.msg_send);
        let view = view_init(view_alloc, view_init_sel, frame);
        if view.is_null() {
            api.msg0_void(window, "release");
            return Err("创建 NSView 失败".to_string());
        }
        api.msg1_i8_void(window, "setReleasedWhenClosed:", 0);
        let ns_title = api.nsstring(title);
        api.msg1_obj_void(window, "setTitle:", ns_title);
        api.msg1_obj_void(window, "setContentView:", view);
        api.msg1_obj_void(window, "setDelegate:", view);
        if transparent {
            api.msg1_i8_void(window, "setOpaque:", 0);
            let clear = api.msg0(api.class("NSColor"), "clearColor");
            if !clear.is_null() {
                api.msg1_obj_void(window, "setBackgroundColor:", clear);
            }
        }
        if topmost {
            api.msg1_u64_void(window, "setLevel:", 3);
        }
        if frameless || draggable {
            api.msg1_i8_void(window, "setMovableByWindowBackground:", 1);
        }
        api.msg1_i8_void(view, "setWantsLayer:", 1);
        api.msg1_i8_void(window, "setAcceptsMouseMovedEvents:", 1);
        api.msg1_obj_void(window, "makeFirstResponder:", view);
        api.msg0_void(window, "center");
        let mut positioned = false;
        if let Some((px, py)) = position {
            move_window_to(api, window, px, py);
            positioned = true;
        }
        if !positioned {
            if let Some(p) = placement {
                if let Some(anchor) = anchor_window_ptr(p.anchor) {
                let af = api.msg0_rect(anchor, "frame");
                let mut own = api.msg0_rect(window, "frame");
                if af.size.width > 0.0 && af.size.height > 0.0 && own.size.width > 0.0 {
                    let (x, y) = match p.direction {
                        WindowDirection::Up => (
                            af.origin.x + (af.size.width - own.size.width) / 2.0,
                            af.origin.y + af.size.height,
                        ),
                        WindowDirection::Down => (
                            af.origin.x + (af.size.width - own.size.width) / 2.0,
                            af.origin.y - own.size.height,
                        ),
                        WindowDirection::Left => (
                            af.origin.x - own.size.width,
                            af.origin.y + (af.size.height - own.size.height) / 2.0,
                        ),
                        WindowDirection::Right => (
                            af.origin.x + af.size.width,
                            af.origin.y + (af.size.height - own.size.height) / 2.0,
                        ),
                    };
                    own.origin = NSPoint { x, y };
                    let set_sel = api.sel("setFrame:display:");
                    let set_frame: unsafe extern "C" fn(Id, Sel, NSRect, i8) =
                        std::mem::transmute(api.msg_send);
                    set_frame(window, set_sel, own, 1);
                }
                }
            }
        }
        api.msg1_obj_void(window, "makeKeyAndOrderFront:", std::ptr::null_mut());
        let app = api.app();
        api.msg1_i8_void(app, "activateIgnoringOtherApps:", 1);

        let mut ui = SoftUi::new(doc, width, height);
        let backing = api.msg0_f64(window, "backingScaleFactor");
        if backing > 0.5 {
            ui.set_scale(backing as f32);
        }
        set_app_icon(api, &ui);
        Ok((window, view, ui))
    }
}

/// 把窗口移动到屏幕左上角坐标（逻辑像素，转换为 AppKit 左下角原点）。
unsafe fn move_window_to(api: &ObjC, window: Id, x: i32, y: i32) {
    let own = api.msg0_rect(window, "frame");
    if own.size.width <= 0.0 || own.size.height <= 0.0 {
        return;
    }
    let screen = api.msg0(api.class("NSScreen"), "mainScreen");
    let screen_h = if screen.is_null() {
        0.0
    } else {
        api.msg0_rect(screen, "frame").size.height
    };
    let target = NSRect {
        origin: NSPoint {
            x: x as f64,
            y: screen_h - y as f64 - own.size.height,
        },
        size: own.size,
    };
    let set_sel = api.sel("setFrame:display:");
    let set_frame: unsafe extern "C" fn(Id, Sel, NSRect, i8) = std::mem::transmute(api.msg_send);
    set_frame(window, set_sel, target, 1);
}

/// 查找锚点窗口的 NSWindow 指针（未关闭且在屏幕上的窗口）。
fn anchor_window_ptr(id: u64) -> Option<Id> {
    let map = windows().lock().unwrap();
    let win = map.get(&id)?;
    if win.closed || !win.alive.load(Ordering::SeqCst) {
        return None;
    }
    Some(win.window as Id)
}

fn present_windows(api: &ObjC) {
    let mut map = windows().lock().unwrap();
    for win in map.values_mut() {
        if win.closed {
            continue;
        }
        if win.ui.poll_async() {
            set_app_icon(api, &win.ui);
        }
        if !win.ui.dirty() && !win.buf.is_empty() {
            continue;
        }
        present_window(api, win);
    }
}

fn present_window(api: &ObjC, win: &mut MacWindow) {
    unsafe {
        let (w, h) = win.ui.pixel_size();
        if w <= 0 || h <= 0 {
            return;
        }
        let transparent = win.ui.window_options().2;
        let frame = win.ui.frame();
        if frame.len() != (w as usize * h as usize * 4) {
            return;
        }
        let mut new_buf = vec![0u8; frame.len()];
        for (i, chunk) in frame.chunks_exact(4).enumerate() {
            if transparent {
                let a = chunk[3] as u32;
                new_buf[i * 4] = ((chunk[0] as u32 * a + 127) / 255) as u8;
                new_buf[i * 4 + 1] = ((chunk[1] as u32 * a + 127) / 255) as u8;
                new_buf[i * 4 + 2] = ((chunk[2] as u32 * a + 127) / 255) as u8;
                new_buf[i * 4 + 3] = chunk[3];
            } else {
                new_buf[i * 4] = chunk[0];
                new_buf[i * 4 + 1] = chunk[1];
                new_buf[i * 4 + 2] = chunk[2];
                new_buf[i * 4 + 3] = 255;
            }
        }
        let view = win.view as Id;
        let layer = api.msg0(view, "layer");
        if layer.is_null() {
            let old_prev = std::mem::replace(&mut win.prev_buf, std::mem::take(&mut win.buf));
            retire_buf(old_prev);
            win.buf = new_buf;
            win.ui.mark_dirty();
            return;
        }
        let provider = (api.cg_provider_create)(
            std::ptr::null_mut(),
            new_buf.as_ptr() as *const c_void,
            new_buf.len(),
            None,
        );
        if provider.is_null() {
            return;
        }
        let colorspace = (api.cg_colorspace_create)();
        // 不透明窗口跳过 alpha；透明窗口用预乘 alpha（kCGImageAlphaPremultipliedFirst | 字节序）。
        let bitmap_info: u32 = if transparent { 2 | (2 << 12) } else { 5 | (2 << 12) };
        let image = (api.cg_image_create)(
            w as usize,
            h as usize,
            8,
            32,
            w as usize * 4,
            colorspace,
            bitmap_info,
            provider,
            std::ptr::null(),
            true,
            0,
        );
        if !colorspace.is_null() {
            (api.cg_colorspace_release)(colorspace);
        }
        (api.cg_provider_release)(provider);
        if image.is_null() {
            return;
        }
        api.msg1_obj_void(layer, "setContents:", image as Id);
        (api.cg_image_release)(image);
        // 上一帧缓冲移动到 prev_buf；更早的缓冲进入延迟回收队列，等事务提交后再释放。
        let old_prev = std::mem::replace(&mut win.prev_buf, std::mem::take(&mut win.buf));
        retire_buf(old_prev);
        win.buf = new_buf;
    }
}

fn pump_events(api: &ObjC) {
    unsafe {
        let app = api.app();
        let mut mode = api.run_loop_mode;
        if mode.is_null() {
            let rl_cls = api.class("NSRunLoop");
            if rl_cls.is_null() {
                return;
            }
            let rl = api.msg0(rl_cls, "currentRunLoop");
            mode = api.msg0(rl, "currentMode");
            if mode.is_null() {
                return;
            }
        }
        let date = api.msg1_f64(api.nsdate_cls, "dateWithTimeIntervalSinceNow:", 0.004);
        let next_sel = api.sel("nextEventMatchingMask:untilDate:inMode:dequeue:");
        let next: unsafe extern "C" fn(Id, Sel, u64, Id, Id, i8) -> Id =
            std::mem::transmute(api.msg_send);
        for _ in 0..128 {
            let ev = next(app, next_sel, u64::MAX, date, mode, 1);
            if ev.is_null() {
                break;
            }
            api.msg1_obj_void(app, "sendEvent:", ev);
        }
        api.msg0_void(app, "updateWindows");
    }
}

fn cleanup_closed(api: &ObjC) {
    let mut removed = Vec::new();
    {
        let mut map = windows().lock().unwrap();
        let ids: Vec<u64> = map
            .iter()
            .filter(|(_, win)| win.closed)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(win) = map.remove(&id) {
                removed.push((id, win));
            }
        }
    }
    for (id, mut win) in removed {
        super::input::remove(id);
        view_ids().lock().unwrap().remove(&(win.view as usize));
        win.alive.store(false, Ordering::SeqCst);
        unsafe {
            let window = win.window as Id;
            api.msg1_obj_void(window, "orderOut:", std::ptr::null_mut());
        }
        // 窗口释放与像素缓冲延后回收，等图层事务提交完成再处理。
        retire_window(
            win.window,
            vec![
                std::mem::take(&mut win.buf),
                std::mem::take(&mut win.prev_buf),
            ],
        );
    }
}

// ---------------------------------------------------------------------------
// NSView 子类回调（都在主线程被 AppKit 调用）
// ---------------------------------------------------------------------------

unsafe extern "C" fn cb_is_flipped(_this: Id, _cmd: Sel) -> i8 {
    1
}

unsafe extern "C" fn cb_accepts(_this: Id, _cmd: Sel) -> i8 {
    1
}

unsafe extern "C" fn cb_window_should_close(_this: Id, _cmd: Sel, _sender: Id) -> i8 {
    1
}

unsafe extern "C" fn cb_window_will_close(this: Id, _cmd: Sel, _sender: Id) {
    let id = { view_ids().lock().unwrap().get(&(this as usize)).copied() };
    if let Some(id) = id {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.closed = true;
        }
    }
}

static ICON_BUF: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// 把 `设置图标` 解码后的图片设置为 macOS 应用图标。
fn set_app_icon(api: &ObjC, ui: &SoftUi) {
    let Some(data) = ui.doc_icon() else {
        return;
    };
    let (w, h) = (data.width as usize, data.height as usize);
    if w == 0 || h == 0 || data.bgra.len() < w * h * 4 {
        return;
    }
    // CGImage 用预乘 BGRA（kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little）。
    let mut buf = vec![0u8; w * h * 4];
    for i in 0..w * h {
        let b = data.bgra[i * 4] as u32;
        let g = data.bgra[i * 4 + 1] as u32;
        let r = data.bgra[i * 4 + 2] as u32;
        let a = data.bgra[i * 4 + 3] as u32;
        buf[i * 4] = ((b * a) / 255) as u8;
        buf[i * 4 + 1] = ((g * a) / 255) as u8;
        buf[i * 4 + 2] = ((r * a) / 255) as u8;
        buf[i * 4 + 3] = a as u8;
    }
    let ptr = buf.as_ptr() as usize;
    unsafe {
        let provider = (api.cg_provider_create)(
            std::ptr::null_mut(),
            ptr as *const c_void,
            buf.len(),
            None,
        );
        if provider.is_null() {
            return;
        }
        let colorspace = (api.cg_colorspace_create)();
        let bitmap_info: u32 = 2 | (2 << 12);
        let image = (api.cg_image_create)(
            w,
            h,
            8,
            32,
            w * 4,
            colorspace,
            bitmap_info,
            provider,
            std::ptr::null(),
            true,
            0,
        );
        if !colorspace.is_null() {
            (api.cg_colorspace_release)(colorspace);
        }
        (api.cg_provider_release)(provider);
        if image.is_null() {
            return;
        }
        let nsimage = api.msg0(api.class("NSImage"), "alloc");
        let init_sel = api.sel("initWithCGImage:size:");
        let init: unsafe extern "C" fn(Id, Sel, Id, NSSize) -> Id =
            std::mem::transmute(api.msg_send);
        let nsimage = init(
            nsimage,
            init_sel,
            image,
            NSSize {
                width: w as f64,
                height: h as f64,
            },
        );
        (api.cg_image_release)(image);
        if nsimage.is_null() {
            return;
        }
        let app = api.app();
        api.msg1_obj_void(app, "setApplicationIconImage:", nsimage);
        api.msg0_void(nsimage, "release");
        // 保持当前图标像素缓冲存活（NSImage / CGImage 仍引用），旧缓冲延迟回收。
        let old = ICON_BUF.lock().unwrap().replace(buf);
        if let Some(old) = old {
            retire_buf(old);
        }
    }
}

unsafe extern "C" fn cb_set_frame_size(this: Id, _cmd: Sel, size: NSSize) {
    let api = api!();
    let sup = ObjcSuper {
        receiver: this,
        superclass: api.nsview_cls,
    };
    let f: unsafe extern "C" fn(*mut ObjcSuper, Sel, NSSize) =
        std::mem::transmute(api.msg_send_super);
    f(&sup as *const ObjcSuper as *mut ObjcSuper, api.sel("setFrameSize:"), size);
    let id = { view_ids().lock().unwrap().get(&(this as usize)).copied() };
    if let Some(id) = id {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            let w = size.width.round().max(1.0) as i32;
            let h = size.height.round().max(1.0) as i32;
            win.ui.resize(w, h);
        }
    }
}

unsafe fn dispatch_mouse(view: Id, event: Id, down: bool) -> (u64, i32, i32) {
    let api = match API.get() {
        Some(Ok(api)) => api,
        _ => return (0, 0, 0),
    };
    let pt = api.msg0_pt(event, "locationInWindow");
    let id = view_ids().lock().unwrap().get(&(view as usize)).copied();
    let Some(id) = id else {
        return (0, 0, 0);
    };
    let height = windows()
        .lock()
        .unwrap()
        .get(&id)
        .map(|w| w.ui.height())
        .unwrap_or(0);
    let x = pt.x.round() as i32;
    let y = height - pt.y.round() as i32;
    super::input::set_pointer(id, x, y);
    super::input::set_pointer_down(id, down);
    let mut map = windows().lock().unwrap();
    if let Some(win) = map.get_mut(&id) {
        if down {
            win.ui.mouse_down(x, y, Some(&win.action));
        } else {
            win.ui.mouse_up(x, y, Some(&win.action));
        }
    }
    (id, x, y)
}

unsafe extern "C" fn cb_right_mouse_down(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let pt = api.msg0_pt(event, "locationInWindow");
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    if let Some(id) = id {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            let x = pt.x.round() as i32;
            let y = win.ui.height() - pt.y.round() as i32;
            win.ui.emit_window_event("右键", x, y, Some(&win.action));
        }
    }
}

unsafe extern "C" fn cb_mouse_down(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let (id, x, y) = dispatch_mouse(this, event, true);
    if id != 0 {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.ui.emit_window_event("按下", x, y, Some(&win.action));
        }
    }
    if id != 0 {
        let window = windows()
            .lock()
            .unwrap()
            .get(&id)
            .map(|w| w.window as Id)
            .unwrap_or(std::ptr::null_mut());
        if !window.is_null() {
            api.msg1_obj_void(window, "makeFirstResponder:", this);
        }
    }
}

unsafe extern "C" fn cb_mouse_up(this: Id, _cmd: Sel, event: Id) {
    let (id, x, y) = dispatch_mouse(this, event, false);
    if id != 0 {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.ui.emit_window_event("松开", x, y, Some(&win.action));
            win.ui.emit_window_event("点击", x, y, Some(&win.action));
        }
    }
}

unsafe extern "C" fn cb_mouse_dragged(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let pt = api.msg0_pt(event, "locationInWindow");
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    if let Some(id) = id {
        let height = windows()
            .lock()
            .unwrap()
            .get(&id)
            .map(|w| w.ui.height())
            .unwrap_or(0);
        let x = pt.x.round() as i32;
        let y = height - pt.y.round() as i32;
        super::input::set_pointer(id, x, y);
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.ui.mouse_move(x, y);
        }
    }
}

/// 鼠标悬停移动：同步逻辑坐标供 `鼠标位置` 轮询，并驱动窗口悬停效果。
unsafe extern "C" fn cb_mouse_moved(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let pt = api.msg0_pt(event, "locationInWindow");
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    if let Some(id) = id {
        let height = windows()
            .lock()
            .unwrap()
            .get(&id)
            .map(|w| w.ui.height())
            .unwrap_or(0);
        let x = pt.x.round() as i32;
        let y = height - pt.y.round() as i32;
        super::input::set_pointer(id, x, y);
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.ui.mouse_move(x, y);
        }
    }
}

/// 修饰键（shift / ctrl / alt）按下状态由 flagsChanged 下发，按修饰位同步到输入表。
unsafe extern "C" fn cb_flags_changed(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    let Some(id) = id else {
        return;
    };
    let key_code = api.msg0_u16(event, "keyCode");
    let flags = api.msg0_u64(event, "modifierFlags");
    let (label, bit) = match key_code {
        56 | 60 => ("shift", 1u64 << 17),
        59 | 62 => ("ctrl", 1u64 << 18),
        58 | 61 => ("alt", 1u64 << 19),
        _ => return,
    };
    super::input::set_key(id, label, flags & bit != 0);
}

unsafe extern "C" fn cb_scroll_wheel(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    let Some(id) = id else {
        return;
    };
    let delta = api.msg0_f64(event, "scrollingDeltaY");
    if let Some(win) = windows().lock().unwrap().get_mut(&id) {
        let dy = (-delta * 24.0).round() as i32;
        if dy != 0 {
            win.ui.scroll_by(dy);
        }
    }
}

/// macOS 虚拟键码 → 规范按键名（ANSI 键位）。
fn mac_key_label(code: u16) -> Option<&'static str> {
    let name = match code {
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        49 => "space",
        36 | 76 => "enter",
        53 => "escape",
        48 => "tab",
        51 => "backspace",
        117 => "delete",
        56 | 60 => "shift",
        58 | 61 => "alt",
        59 | 62 => "ctrl",
        0 => "a", 1 => "s", 2 => "d", 3 => "f", 4 => "h", 5 => "g", 6 => "z", 7 => "x",
        8 => "c", 9 => "v", 11 => "b", 12 => "q", 13 => "w", 14 => "e", 15 => "r",
        16 => "y", 17 => "t", 18 => "1", 19 => "2", 20 => "3", 21 => "4", 22 => "6",
        23 => "5", 25 => "9", 26 => "7", 28 => "8", 29 => "0", 31 => "o", 32 => "u",
        34 => "i", 35 => "p", 37 => "l", 38 => "j", 40 => "k", 45 => "n", 46 => "m",
        _ => return None,
    };
    Some(name)
}

unsafe extern "C" fn cb_key_up(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    let Some(id) = id else {
        return;
    };
    let key_code = api.msg0_u16(event, "keyCode");
    if let Some(label) = mac_key_label(key_code) {
        super::input::set_key(id, label, false);
    }
}

unsafe extern "C" fn cb_key_down(this: Id, _cmd: Sel, event: Id) {
    let api = api!();
    let id = view_ids().lock().unwrap().get(&(this as usize)).copied();
    let Some(id) = id else {
        return;
    };
    let key_code = api.msg0_u16(event, "keyCode");
    if let Some(label) = mac_key_label(key_code) {
        super::input::set_key(id, label, true);
    }
    let flags = api.msg0_u64(event, "modifierFlags");
    let command_down = flags & (1 << 20) != 0;
    let key = match key_code {
        51 => Some(Key::Backspace),
        117 => Some(Key::Delete),
        36 | 76 => Some(Key::Enter),
        48 => Some(Key::Tab),
        53 => Some(Key::Escape),
        123 => Some(Key::Left),
        124 => Some(Key::Right),
        125 => Some(Key::Down),
        126 => Some(Key::Up),
        115 => Some(Key::Home),
        119 => Some(Key::End),
        _ => None,
    };
    if let Some(key) = key {
        if let Some(win) = windows().lock().unwrap().get_mut(&id) {
            win.ui.key(key);
        }
        return;
    }
    if command_down {
        return;
    }
    let chars = api.msg0(event, "characters");
    if chars.is_null() {
        return;
    }
    let ptr = api.msg0(chars, "UTF8String") as *const c_char;
    if ptr.is_null() {
        return;
    }
    if let Ok(text) = CStr::from_ptr(ptr).to_str() {
        if !text.is_empty() {
            if let Some(win) = windows().lock().unwrap().get_mut(&id) {
                win.ui.input_text(text);
            }
        }
    }
}
