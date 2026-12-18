//! 控制台日志环形缓冲 + stdout 实时捕获。
//!
//! 进程 stdout 被重定向到一条匿名管道（见 [`start_stdout_capture`]），后台线程边把内容转发到
//! 原来的终端/日志文件，边写进这里的环形缓冲。这样词库的裸文本、`$打印`、`$日志`，以及扩展
//! 库自己 `printf` 的内容，全都能被管理面板的「在线终端」看到，不需要在各个打印函数里挂钩。
//!
//! 只保留最近 [`CAPACITY`] 条，进程重启即清空。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// 环形缓冲保留的最大条数。
pub const CAPACITY: usize = 4000;

fn buf() -> &'static Mutex<VecDeque<String>> {
    static BUF: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    BUF.get_or_init(|| Mutex::new(VecDeque::with_capacity(CAPACITY)))
}

/// 管道里尚未凑成完整一行的尾巴。
fn pending() -> &'static Mutex<String> {
    static PENDING: OnceLock<Mutex<String>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(String::new()))
}

fn push_body(body: &str) {
    let body = body.trim_end_matches(['\r', '\n']);
    if body.trim().is_empty() {
        return;
    }
    let Ok(mut b) = buf().lock() else { return };
    if b.len() >= CAPACITY {
        b.pop_front();
    }
    b.push_back(body.to_string());
}

/// 追加一段完整文本（一次调用 = 一条记录，内部换行保留）。
pub fn push(text: &str) {
    push_body(text);
}

/// 追加从 stdout 管道读到的原始字节。
///
/// 管道是字节流，一次 `read` 可能截断在半行上，未闭合的部分留在 pending 里等下次补齐；
/// **一次读取到的多行合成一条记录** —— 启动横幅那种连续输出通常一口气读全，于是面板里
/// 就是一个整块、只有一个复制按钮。
pub fn push_bytes(chunk: &[u8]) {
    let text = String::from_utf8_lossy(chunk);
    let Ok(mut p) = pending().lock() else { return };
    p.push_str(&text);
    let Some(idx) = p.rfind('\n') else {
        return;
    };
    let ready: String = p.drain(..=idx).collect();
    drop(p);
    push_body(&ready);
}

/// 把管道尾巴（无换行结尾的残余）推入缓冲。转发线程读到 EOF 后调用，
/// 避免末尾不带换行的输出（裸文本、`print!`）在面板里丢失。
#[cfg(any(windows, unix))]
fn flush_pending() {
    let Ok(mut p) = pending().lock() else { return };
    if p.is_empty() {
        return;
    }
    let tail: String = p.drain(..).collect();
    drop(p);
    push_body(&tail);
}

/// 当前缓冲的全部条目（从旧到新）。
pub fn snapshot() -> Vec<String> {
    buf().lock().map(|b| b.iter().cloned().collect()).unwrap_or_default()
}

/// 缓冲条数。
pub fn len() -> usize {
    buf().lock().map(|b| b.len()).unwrap_or(0)
}

/// 取一段：`start` 为 0 基下标，超出范围自动裁剪；`limit` 为 0 表示到末尾。
pub fn slice(start: usize, limit: usize) -> Vec<String> {
    let b = match buf().lock() {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let total = b.len();
    let from = start.min(total);
    let to = if limit == 0 { total } else { (from + limit).min(total) };
    b.iter().skip(from).take(to - from).cloned().collect()
}

/// 取最后 `n` 条。
pub fn tail(n: usize) -> Vec<String> {
    let b = match buf().lock() {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let start = b.len().saturating_sub(n);
    b.iter().skip(start).cloned().collect()
}

/// 清空缓冲。
pub fn clear() {
    if let Ok(mut b) = buf().lock() {
        b.clear();
    }
}

/// 捕获前的原 stdout 句柄与管道写端（0 表示尚未建立或已经排空）。
#[cfg(windows)]
static CAPTURE_ORIG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(windows)]
static CAPTURE_WRITE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 转发线程见到管道 EOF 后发出的完成信号。
#[cfg(any(windows, unix))]
static CAPTURE_DONE: OnceLock<Mutex<std::sync::mpsc::Receiver<()>>> = OnceLock::new();

/// 把 stdout 重定向到匿名管道，后台线程读取后「写回原终端 + 写进缓冲」。
///
/// 必须在进程开始产生输出之前调用；重复调用会叠加多条管道，所以这里只允许一次。
#[cfg(windows)]
pub fn start_stdout_capture() {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: u32) -> *mut c_void;
        fn SetStdHandle(n: u32, h: *mut c_void) -> i32;
        fn CreatePipe(
            read: *mut *mut c_void,
            write: *mut *mut c_void,
            attr: *mut c_void,
            size: u32,
        ) -> i32;
        fn ReadFile(
            h: *mut c_void,
            buf: *mut u8,
            len: u32,
            read: *mut u32,
            ov: *mut c_void,
        ) -> i32;
        fn WriteFile(
            h: *mut c_void,
            buf: *const u8,
            len: u32,
            written: *mut u32,
            ov: *mut c_void,
        ) -> i32;
        fn SetHandleInformation(h: *mut c_void, mask: u32, flags: u32) -> i32;
        fn SetConsoleOutputCP(cp: u32) -> i32;
        fn SetConsoleCP(cp: u32) -> i32;
    }

    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5u32;
    const HANDLE_FLAG_INHERIT: u32 = 1;
    const CP_UTF8: u32 = 65001;

    unsafe {
        // 控制台默认代码页是系统 ANSI（简体中文为 936/GBK），而引擎与词库一律按 UTF-8
        // 读写：横幅的制表符与中文会被终端按 GBK 解码成乱码（─ → 鈹€），输入的中文
        // 也会以 GBK 字节进来。进程入口统一切到 UTF-8，输出与输入才一致。
        SetConsoleOutputCP(CP_UTF8);
        SetConsoleCP(CP_UTF8);

        let orig = GetStdHandle(STD_OUTPUT_HANDLE);
        if orig.is_null() {
            return;
        }
        let mut read_h: *mut c_void = ptr::null_mut();
        let mut write_h: *mut c_void = ptr::null_mut();
        if CreatePipe(&mut read_h, &mut write_h, ptr::null_mut(), 64 * 1024) == 0 {
            return;
        }
        // 读端不交给子进程，写端才会被继承（子进程的输出同样进缓冲）
        SetHandleInformation(read_h, HANDLE_FLAG_INHERIT, 0);
        if SetStdHandle(STD_OUTPUT_HANDLE, write_h) == 0 {
            return;
        }

        // 原始句柄裸指针不能跨线程，转成整数带进闭包再转回来。
        let read_addr = read_h as usize;
        let orig_addr = orig as usize;
        // 记下写端与完成信号，供退出前 flush_stdout_capture 排空。
        CAPTURE_ORIG.store(orig_addr, Ordering::SeqCst);
        CAPTURE_WRITE.store(write_h as usize, Ordering::SeqCst);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let _ = CAPTURE_DONE.set(Mutex::new(done_rx));

        // Rust 的 StdoutRaw 每次 write 都重新 GetStdHandle，所以 SetStdHandle 立刻生效。
        let _ = std::thread::Builder::new()
            .name("stdout-capture".into())
            .spawn(move || {
                let read_h = read_addr as *mut c_void;
                let orig = orig_addr as *mut c_void;
                let mut chunk = [0u8; 16384];
                loop {
                    let mut read: u32 = 0;
                    let ok = ReadFile(
                        read_h,
                        chunk.as_mut_ptr(),
                        chunk.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    );
                    if ok == 0 || read == 0 {
                        break;
                    }
                    let data = &chunk[..read as usize];
                    push_bytes(data);
                    let mut written: u32 = 0;
                    WriteFile(orig, data.as_ptr(), read, &mut written, ptr::null_mut());
                }
                // 管道读到 EOF：把末尾不带换行的残余也收进缓冲，再发完成信号。
                flush_pending();
                let _ = done_tx.send(());
            });
    }
}

/// 退出前把 stdout 管道里剩下的内容推完；重复调用无副作用。
///
/// 转发是异步的：`println!` 只把字节写进管道，真正落到终端要等后台线程醒来。
/// 短命进程（`--help`、`list`、启动失败摘要）往往在它醒来之前就 `exit` 了，
/// 输出于是整个丢掉，终端上表现为「命令跑了，什么都没打印」。
/// 所以退出前先恢复原句柄、关掉本进程的写端，再等转发线程读到 EOF 并写完。
#[cfg(windows)]
pub fn flush_stdout_capture() {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetStdHandle(n: u32, h: *mut c_void) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5u32;

    let write = CAPTURE_WRITE.swap(0, Ordering::SeqCst);
    let orig = CAPTURE_ORIG.load(Ordering::SeqCst);
    if write == 0 || orig == 0 {
        return;
    }
    unsafe {
        // 先把 stdout 还回原句柄：之后即使还有输出也直写终端，不会落进正在关闭的管道。
        SetStdHandle(STD_OUTPUT_HANDLE, orig as *mut c_void);
        // 关掉本进程的写端，转发线程读到 EOF 就退出。
        CloseHandle(write as *mut c_void);
    }
    if let Some(done) = CAPTURE_DONE.get() {
        if let Ok(rx) = done.lock() {
            // 子进程（终端 / 面板）可能仍握着继承来的写端，EOF 会迟迟不来：
            // 宁可丢掉尾巴，也不能把退出卡死。
            let _ = rx.recv_timeout(Duration::from_millis(300));
        }
    }
}

/// 捕获前的原 stdout 文件描述符（-1 表示尚未建立或已经排空）。
#[cfg(unix)]
static CAPTURE_ORIG_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// 给 fd 设 CLOEXEC，避免被 exec 出来的子进程继承（备份 fd 与管道读端用）。
#[cfg(unix)]
fn set_cloexec(fd: std::os::raw::c_int) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

/// 把 stdout 重定向到匿名管道，后台线程读取后「写回原终端 + 写进缓冲」。
///
/// Unix 没有 SetStdHandle：先 `dup` 一份原 fd 1 留作回写目标，再用 `dup2` 把 fd 1
/// 换成管道写端。备份 fd 与管道读端设 CLOEXEC；fd 1 本身不设，子进程的输出同样进缓冲。
#[cfg(unix)]
pub fn start_stdout_capture() {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    unsafe {
        let orig = libc::dup(libc::STDOUT_FILENO);
        if orig < 0 {
            return;
        }
        set_cloexec(orig);

        let mut fds = [0i32; 2];
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            libc::close(orig);
            return;
        }
        let read_fd = fds[0];
        let write_fd = fds[1];
        set_cloexec(read_fd);

        // fd 1 指向管道写端；写端临时 fd 随即关闭，引用由 fd 1 持有。
        if libc::dup2(write_fd, libc::STDOUT_FILENO) < 0 {
            libc::close(read_fd);
            libc::close(write_fd);
            libc::close(orig);
            return;
        }
        libc::close(write_fd);

        // 记下原 stdout，供退出前 flush_stdout_capture 还原与排空。
        CAPTURE_ORIG_FD.store(orig, Ordering::SeqCst);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let _ = CAPTURE_DONE.set(Mutex::new(done_rx));

        let _ = std::thread::Builder::new()
            .name("stdout-capture".into())
            .spawn(move || {
                let mut chunk = [0u8; 16384];
                loop {
                    let n = libc::read(read_fd, chunk.as_mut_ptr().cast(), chunk.len());
                    if n <= 0 {
                        if n < 0
                            && std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        }
                        break;
                    }
                    let data = &chunk[..n as usize];
                    push_bytes(data);
                    // 写回原 stdout：处理短写与 EINTR；原 stdout 已关闭等错误只停止回写，
                    // 缓冲照常记录，不影响进程继续运行。
                    let mut off = 0;
                    while off < data.len() {
                        let w =
                            libc::write(orig, data[off..].as_ptr().cast(), data.len() - off);
                        if w > 0 {
                            off += w as usize;
                        } else if w < 0
                            && std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        } else {
                            break;
                        }
                    }
                }
                // 读到 EOF 后本线程独占的读端已无用，关闭后再发完成信号。
                libc::close(read_fd);
                // 管道读到 EOF：把末尾不带换行的残余也收进缓冲，再发完成信号。
                flush_pending();
                let _ = done_tx.send(());
            });
    }
}

/// 退出前把 stdout 管道里剩下的内容推完；重复调用无副作用。
///
/// 先把 Rust 侧缓冲（不带换行的 `print!`）刷进管道，再把 fd 1 还原成原 stdout —— 这一步
/// 同时关掉本进程的管道写端，转发线程读到 EOF 退出。子进程可能还握着继承的写端，EOF 会
/// 迟到，同样只等 300ms，不能把退出卡死。
#[cfg(unix)]
pub fn flush_stdout_capture() {
    use std::io::Write as _;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let orig = CAPTURE_ORIG_FD.swap(-1, Ordering::SeqCst);
    if orig < 0 {
        return;
    }
    let _ = std::io::stdout().flush();
    unsafe {
        libc::dup2(orig, libc::STDOUT_FILENO);
    }
    let mut drained = false;
    if let Some(done) = CAPTURE_DONE.get() {
        if let Ok(rx) = done.lock() {
            drained = rx.recv_timeout(Duration::from_millis(300)).is_ok();
        }
    }
    // 转发线程退出前仍会用 orig 回写剩余字节，等它确认排空（已读到 EOF）才关闭备份 fd，
    // 避免提前关闭后回写落到被复用的 fd 上；等不到说明子进程还握着写端，留给进程退出回收。
    if drained {
        unsafe {
            libc::close(orig);
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub fn flush_stdout_capture() {}

#[cfg(not(any(windows, unix)))]
pub fn start_stdout_capture() {}
