//! 执行器隔离的父进程侧：启动 worker、发送一行 JSON、限时收集一行 JSON 响应。
//!
//! 只走 `Command` + 管道，不经过 shell，也不把父进程的任何状态带进子进程：
//! - 环境变量清空，只保留 PATH 与 Windows 的 SystemRoot；
//! - stdin 写入请求后立即关闭，worker 读到 EOF 即开始执行；
//! - 每 10ms 轮询退出状态，超时先 kill（Windows 再终止整个 Job Object，连 worker 的
//!   子进程一起清理），保证父进程不会因为子词库死循环而挂死。
//!
//! 错误文本统一以「执行器隔离：」开头，按找不到 worker / 启动失败 / 超时 / 协议错误 /
//! worker 报错分类，便于调用方原样展示。

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::settings;
use crate::worker::{WorkerRequest, WorkerResponse, DEFAULT_TIMEOUT_MS, WORKER_FLAG};

/// 轮询子进程退出状态的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// 所有错误文本的统一前缀。
const PREFIX: &str = "执行器隔离：";

/// 测试/嵌入用：覆盖 worker 程序路径。已设置过时不覆盖并返回 false。
static WORKER_PROGRAM: OnceLock<String> = OnceLock::new();

/// 设置 worker 程序路径（测试与嵌入宿主用）。首次设置生效并返回 true。
pub fn set_worker_program(path: impl AsRef<Path>) -> bool {
    WORKER_PROGRAM
        .set(path.as_ref().to_string_lossy().to_string())
        .is_ok()
}

/// 默认 worker 程序：当前可执行文件同目录的 nebula-worker.exe / nebula-worker，
/// 其次 settings::EXECUTOR_WORKER；都没有时返回 None。
pub fn default_worker_program() -> Option<String> {
    if let Some(p) = WORKER_PROGRAM.get() {
        return Some(p.clone());
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        for name in ["nebula-worker.exe", "nebula-worker"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    settings::EXECUTOR_WORKER
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
}

/// 在 worker 进程里执行一次请求，返回 stdout 文本；失败返回中文错误文本。
///
/// `program` 为空或不是文件时报「找不到 worker 程序」；启动失败、超时、响应不是
/// 合法协议、worker 明确报错分别给出对应错误。
pub fn run_isolated(request: &WorkerRequest, program: &str) -> Result<String, String> {
    if program.trim().is_empty() {
        return Err(format!("{PREFIX}找不到 worker 程序：路径为空"));
    }
    let path = Path::new(program);
    if !path.is_file() {
        return Err(format!("{PREFIX}找不到 worker 程序：{program}"));
    }

    let mut cmd = Command::new(path);
    cmd.arg(WORKER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // 不接 stderr：worker 的协议错误都走 JSON 响应，管道没人读会阻塞子进程。
        .stderr(Stdio::null())
        // 子进程不继承父进程的变量：只保留加载系统组件所需的最小集合。
        .env_clear();
    if let Some(v) = std::env::var_os("PATH") {
        cmd.env("PATH", v);
    }
    #[cfg(windows)]
    {
        if let Some(v) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", v);
        }
    }

    #[cfg(windows)]
    let job = job::Job::create().ok();
    let mut child = cmd.spawn().map_err(|e| format!("{PREFIX}启动失败：{e}"))?;
    #[cfg(windows)]
    {
        if let Some(job) = &job {
            // 分配失败（例如宿主已在不允许嵌套的 Job 里）不致命，kill 仍能杀掉直接子进程。
            let _ = job.assign(&child);
        }
    }

    let mut stdin = match child.stdin.take() {
        Some(s) => s,
        None => return Err(format!("{PREFIX}启动失败：无法写入 worker 标准输入")),
    };
    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => return Err(format!("{PREFIX}启动失败：无法读取 worker 标准输出")),
    };
    let mut payload = serde_json::to_vec(request)
        .map_err(|e| format!("{PREFIX}协议错误：请求序列化失败：{e}"))?;
    payload.push(b'\n');
    // 写请求与读响应各占一个线程：大请求不会阻塞读，worker 的输出也不会写满管道。
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&payload);
        let _ = stdin.flush();
        drop(stdin);
    });
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });

    let timeout_ms = if request.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        request.timeout_ms
    };
    let timeout = Duration::from_millis(timeout_ms);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(e) => break Err(format!("{PREFIX}等待 worker 失败：{e}")),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            #[cfg(windows)]
            {
                if let Some(job) = &job {
                    job.terminate();
                }
            }
            let _ = child.wait();
            break Err(format!("{PREFIX}执行超时（{timeout_ms} ms）"));
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    let status = status?;
    let buf = reader.join().unwrap_or_default();
    let _ = writer.join();
    let _ = child.wait();

    let text = String::from_utf8_lossy(&buf);
    let line = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.is_empty() {
        return Err(format!(
            "{PREFIX}协议错误：worker 没有返回响应（退出码 {}）",
            status.code().unwrap_or(-1)
        ));
    }
    let response: WorkerResponse = serde_json::from_str(line)
        .map_err(|e| format!("{PREFIX}协议错误：响应不是合法 JSON：{e}"))?;
    if response.ok {
        Ok(response.output)
    } else if response.error.trim().is_empty() {
        Err(format!("{PREFIX}worker 报错：未知错误"))
    } else {
        Err(format!("{PREFIX}worker 报错：{}", response.error))
    }
}

#[cfg(windows)]
mod job {
    //! 最小 Job Object 包装：超时或父进程退出时把 worker 及其子进程一起清理。

    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Job(HANDLE);

    impl Job {
        pub fn create() -> io::Result<Job> {
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                unsafe {
                    CloseHandle(handle);
                }
                return Err(err);
            }
            Ok(Job(handle))
        }

        pub fn assign(&self, child: &Child) -> io::Result<()> {
            let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
