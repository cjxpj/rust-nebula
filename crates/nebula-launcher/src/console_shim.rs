//! Windows 控制台壳：把可见的控制台窗口放到独立子进程里，主进程与窗口生命周期解耦。
//!
//! 子进程（控制台壳）只负责显示主进程输出并转发键盘输入；关闭窗口只会结束壳子进程：
//! 后台模式开启时主进程驻留任务栏托盘，右键菜单「退出」再触发完整停机；后台模式关闭时
//! 主进程发现壳子退出后立即按原行为停机退出。

use std::ffi::c_void;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleProcessList, ReadConsoleW, SetConsoleCP, SetConsoleOutputCP,
    SetConsoleTitleW, SetStdHandle, WriteConsoleW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    ExtractIconW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW,
    PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON, HMENU, IDI_APPLICATION,
    MF_STRING, MSG, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

const SHIM_ARG: &str = "--nebula-console-shim";
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
const CP_UTF8: u32 = 65001;
const WM_TRAY: u32 = WM_APP + 11;
const TRAY_ID: u32 = 1;
const MENU_QUIT: usize = 1001;

/// 主进程轮询控制台壳状态的结果。
pub enum ShimEvent {
    None,
    /// 控制台窗口已关闭（子进程退出），只返回一次。
    ChildClosed,
    /// 托盘右键菜单点了「退出」。
    Quit,
}

struct ShimState {
    child: Option<Child>,
    _stdin: Option<ChildStdin>,
    _stdout: Option<ChildStdout>,
    child_closed: bool,
}

fn state() -> &'static Mutex<Option<ShimState>> {
    static STATE: OnceLock<Mutex<Option<ShimState>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static TRAY_SHOWN: AtomicBool = AtomicBool::new(false);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

/// 当前进程是否是主进程派生出来的控制台壳子进程。
pub fn is_child() -> bool {
    std::env::args().nth(1).as_deref() == Some(SHIM_ARG)
}

/// 启动可见控制台壳并把当前进程的标准输入输出接到壳上；失败返回 false，保持普通控制台行为。
pub fn attach() -> bool {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => return false,
    };
    let mut cmd = Command::new(exe);
    cmd.arg(SHIM_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_CONSOLE);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => return false,
    };
    let Some(child_stdin) = child.stdin.take() else {
        let _ = child.kill();
        return false;
    };
    let Some(child_stdout) = child.stdout.take() else {
        let _ = child.kill();
        return false;
    };
    unsafe {
        let out_h = child_stdin.as_raw_handle() as *mut c_void;
        let in_h = child_stdout.as_raw_handle() as *mut c_void;
        SetStdHandle(STD_OUTPUT_HANDLE, out_h);
        SetStdHandle(STD_ERROR_HANDLE, out_h);
        SetStdHandle(STD_INPUT_HANDLE, in_h);
        // 主进程与可见控制台解耦：之后关闭窗口只会结束壳子进程。
        FreeConsole();
    }
    *state().lock().unwrap() = Some(ShimState {
        child: Some(child),
        _stdin: Some(child_stdin),
        _stdout: Some(child_stdout),
        child_closed: false,
    });
    true
}

/// 当前进程是否独占自己的控制台窗口（双击启动 / 独立控制台）。
///
/// 在 VS Code 集成终端、调试器或 cmd 中启动时控制台属于终端宿主（进程数 > 1 或无控制台），
/// 此时不套控制台壳，输出继续留在原终端；只有独占控制台才换成壳子进程以支持关窗驻留托盘。
pub fn owns_exclusive_console() -> bool {
    let mut pid = 0u32;
    unsafe { GetConsoleProcessList(&mut pid, 1) == 1 }
}

/// 当前进程是否被调试器（如 CodeLLDB）附加：调试期不套控制台壳，避免另开窗口。
pub fn is_debugger_attached() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn IsDebuggerPresent() -> i32;
    }
    unsafe { IsDebuggerPresent() != 0 }
}

/// 读取启动隐藏窗口开关（由管理面板保存配置时写入 `private/system/config/窗口.json`）。
pub fn start_hidden_enabled(runpath: &Path) -> bool {
    let path = runpath
        .join("private")
        .join("system")
        .join("config")
        .join("窗口.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("start_hidden").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// 启动隐藏窗口模式：脱离控制台（关闭窗口）、标准流接到 NUL，并立即显示托盘图标。
pub fn enter_hidden_mode() {
    unsafe {
        let nul = wide("NUL");
        let handle = CreateFileW(
            nul.as_ptr(),
            windows_sys::Win32::Foundation::GENERIC_READ
                | windows_sys::Win32::Foundation::GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if !handle.is_null() && handle as isize != -1 {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
            SetStdHandle(STD_ERROR_HANDLE, handle);
            SetStdHandle(STD_INPUT_HANDLE, handle);
        }
        FreeConsole();
    }
    show_tray();
}

/// 主循环每拍轮询：壳子退出、托盘退出请求。
pub fn poll() -> ShimEvent {
    if QUIT_REQUESTED.swap(false, Ordering::SeqCst) {
        return ShimEvent::Quit;
    }
    let mut guard = state().lock().unwrap();
    let Some(s) = guard.as_mut() else {
        return ShimEvent::None;
    };
    if !s.child_closed {
        let exited = match s.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => true,
        };
        if exited {
            s.child_closed = true;
            return ShimEvent::ChildClosed;
        }
    }
    ShimEvent::None
}

/// 主循环退出前清理托盘图标。
pub fn cleanup() {
    let hwnd = TRAY_HWND.swap(0, Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd as HWND;
            nid.uID = TRAY_ID;
            Shell_NotifyIconW(NIM_DELETE, &nid);
            PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
        }
    }
}

/// 在系统托盘显示图标（右键菜单「退出」），只创建一次。
pub fn show_tray() {
    if TRAY_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("nebula-tray".to_string())
        .spawn(run_tray_thread);
}

fn wide(text: &str) -> Vec<u16> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    units
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(std::ptr::null()) }
}

unsafe fn ensure_tray_class() -> bool {
    static CLASS: OnceLock<bool> = OnceLock::new();
    *CLASS.get_or_init(|| unsafe {
        let name = wide("NebulaTrayWindow");
        let mut wc = WNDCLASSEXW::default();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(tray_proc);
        wc.hInstance = instance();
        wc.lpszClassName = name.as_ptr();
        let atom = RegisterClassExW(&wc);
        atom != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS
    })
}

fn run_tray_thread() {
    unsafe {
        if !ensure_tray_class() {
            return;
        }
        let class = wide("NebulaTrayWindow");
        let title = wide("Nebula");
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance(),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let exe_w = wide(&exe.to_string_lossy());
        let mut icon: HICON = ExtractIconW(instance(), exe_w.as_ptr(), 0);
        // ExtractIconW 在文件没有图标时返回 (HICON)1，需要回退到系统默认图标。
        let owned_icon = !icon.is_null() && icon as isize != 1;
        if !owned_icon {
            icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        let tip = wide("Nebula");
        let n = (tip.len() - 1).min(nid.szTip.len() - 1);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
            DestroyWindow(hwnd);
            return;
        }
        TRAY_HWND.store(hwnd as isize, Ordering::SeqCst);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if owned_icon {
            DestroyIcon(icon);
        }
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let hmenu: HMENU = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }
    let label = wide("退出");
    AppendMenuW(hmenu, MF_STRING, MENU_QUIT, label.as_ptr());
    let mut pt = POINT::default();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    DestroyMenu(hmenu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    if cmd as usize == MENU_QUIT {
        QUIT_REQUESTED.store(true, Ordering::SeqCst);
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY => {
            let event = (lparam as u32) & 0xFFFF;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            TRAY_HWND.store(0, Ordering::SeqCst);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn write_units(conout: usize, units: &[u16]) {
    let mut off = 0;
    while off < units.len() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteConsoleW(
                conout as *mut c_void,
                units[off..].as_ptr(),
                (units.len() - off) as u32,
                &mut written,
                std::ptr::null(),
            )
        };
        if ok == 0 || written == 0 {
            break;
        }
        off += written as usize;
    }
}

fn write_console(conout: usize, text: &str) {
    let mut units: Vec<u16> = Vec::new();
    for ch in text.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        units.extend_from_slice(encoded);
        if units.len() >= 8192 {
            write_units(conout, &units);
            units.clear();
        }
    }
    if !units.is_empty() {
        write_units(conout, &units);
    }
}

/// 子进程主入口：转发主进程输出到控制台并把控制台输入写回主进程。
pub fn run_child() {
    let title = wide("Nebula");
    let conin = wide("CONIN$");
    let conout_name = wide("CONOUT$");
    unsafe {
        let conin_h = CreateFileW(
            conin.as_ptr(),
            windows_sys::Win32::Foundation::GENERIC_READ
                | windows_sys::Win32::Foundation::GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        let conout_h = CreateFileW(
            conout_name.as_ptr(),
            windows_sys::Win32::Foundation::GENERIC_READ
                | windows_sys::Win32::Foundation::GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        SetConsoleTitleW(title.as_ptr());
        SetConsoleOutputCP(CP_UTF8);
        SetConsoleCP(CP_UTF8);
        let conout_addr = if conout_h.is_null() || conout_h as isize == -1 {
            0
        } else {
            conout_h as usize
        };
        let _ = std::thread::Builder::new()
            .name("nebula-console-out".to_string())
            .spawn(move || output_loop(conout_addr));

        if conin_h.is_null() || conin_h as isize == -1 {
            std::thread::park();
        }
        let mut buf = vec![0u16; 4096];
        loop {
            let mut read = 0u32;
            let ok = ReadConsoleW(
                conin_h,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut read,
                std::ptr::null(),
            );
            if ok == 0 || read == 0 {
                break;
            }
            let line = String::from_utf16_lossy(&buf[..read as usize]);
            if line.is_empty() {
                continue;
            }
            let mut out = std::io::stdout().lock();
            if out.write_all(line.as_bytes()).is_err() || out.flush().is_err() {
                break;
            }
        }
        std::process::exit(0);
    }
}

fn output_loop(conout: usize) {
    let conout_valid = conout != 0 && conout as isize != -1;
    let mut stdin = std::io::stdin().lock();
    let mut chunk = [0u8; 16384];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match stdin.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&chunk[..n]);
        loop {
            match std::str::from_utf8(&pending) {
                Ok(text) => {
                    if conout_valid && !text.is_empty() {
                        write_console(conout, text);
                    }
                    pending.clear();
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid > 0 {
                        if conout_valid {
                            let text = unsafe { std::str::from_utf8_unchecked(&pending[..valid]) };
                            write_console(conout, text);
                        }
                        pending.drain(..valid);
                    }
                    match e.error_len() {
                        Some(len) => {
                            if conout_valid {
                                let lossy = String::from_utf8_lossy(&pending[..len]).into_owned();
                                write_console(conout, &lossy);
                            }
                            pending.drain(..len);
                        }
                        None => break,
                    }
                }
            }
        }
    }
    if conout_valid && !pending.is_empty() {
        let lossy = String::from_utf8_lossy(&pending).into_owned();
        write_console(conout, &lossy);
    }
    // 主进程已退出或输出管道断开：控制台窗口随子进程一起结束。
    std::process::exit(0);
}
