//! 安全的外部进程封装：直接 argv 启动、受控环境、超时与输出上限、进程树终止。
//!
//! 不经过 shell；调用方必须自行拆分参数。Windows 使用 Job Object，
//! Unix 使用独立进程组，超时或输出超限时整棵树一起终止。

use std::io::{self, ErrorKind, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const MAX_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_OUTPUT_LIMIT: usize = 1024 * 1024;
pub const MAX_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

const MAX_ARGS: usize = 4096;
const MAX_ARG_TOTAL: usize = 1024 * 1024;
const MAX_PROGRAM_BYTES: usize = 4096;
const MAX_ENV_ENTRIES: usize = 256;
const MAX_ENV_TOTAL: usize = 64 * 1024;

/// 一次进程调用的完整参数。
#[derive(Clone, Debug)]
pub struct ProcessSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    /// true 时不继承父进程环境，只注入 PATH（Windows 另加 SystemRoot/WINDIR）与 env。
    pub clear_env: bool,
    /// None 表示不设超时。
    pub timeout: Option<Duration>,
    pub output_limit: usize,
}

impl ProcessSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            clear_env: true,
            timeout: Some(Duration::from_millis(DEFAULT_TIMEOUT_MS)),
            output_limit: DEFAULT_OUTPUT_LIMIT,
        }
    }
}

/// 进程执行结果。超时/输出超限不是 Err，结果里用标志位表示。
#[derive(Clone, Debug, Default)]
pub struct ProcessOutput {
    /// 被超时或输出超限终止时为 None。
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub output_limited: bool,
    pub elapsed_ms: u64,
}

/// 运行一个进程并等待结束。启动失败才返回 Err。
pub fn run(spec: &ProcessSpec) -> io::Result<ProcessOutput> {
    validate(spec)?;

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }

    if spec.clear_env {
        cmd.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 独立进程组：超时后可以向 -pgid 发信号，连同子孙一起终止。
        cmd.process_group(0);
    }

    let started = Instant::now();
    let mut child = cmd.spawn()?;

    let tree = match TreeGuard::attach(&mut child) {
        Ok(t) => t,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };

    let stdout = take_pipe(child.stdout.take(), &mut child)?;
    let stderr = take_pipe(child.stderr.take(), &mut child)?;

    let over = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let out_flag = over.clone();
    let out_done = done_tx.clone();
    let limit = spec.output_limit;
    let out_thread = thread::spawn(move || {
        let data = read_capped(stdout, limit, out_flag);
        let _ = out_done.send(());
        data
    });
    let err_flag = over.clone();
    let err_done = done_tx;
    let err_thread = thread::spawn(move || {
        let data = read_capped(stderr, limit, err_flag);
        let _ = err_done.send(());
        data
    });

    let mut timed_out = false;
    let mut killed = false;

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(e) => {
                tree.terminate(&mut child);
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(e);
            }
        }

        if crate::cancel::is_cancelled() {
            tree.terminate(&mut child);
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(io::Error::new(ErrorKind::Interrupted, "执行已取消"));
        }

        if let Some(limit) = spec.timeout {
            if started.elapsed() >= limit {
                timed_out = true;
                killed = true;
                tree.terminate(&mut child);
                break child.wait().ok();
            }
        }

        if over.load(Ordering::Relaxed) {
            killed = true;
            tree.terminate(&mut child);
            break child.wait().ok();
        }

        thread::sleep(Duration::from_millis(10));
    };

    // 父进程退出后，后台子孙可能仍持有管道写端；不能无限等 join。
    // 给读线程 200ms 收尾，超时就终止整棵进程树再 join。
    let drain_deadline = Instant::now() + Duration::from_millis(200);
    for _ in 0..2 {
        let remaining = drain_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || done_rx.recv_timeout(remaining).is_err() {
            tree.terminate(&mut child);
            break;
        }
    }

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    let output_limited = over.load(Ordering::Relaxed);

    Ok(ProcessOutput {
        code: if killed {
            None
        } else {
            status.and_then(|s| s.code())
        },
        stdout,
        stderr,
        timed_out,
        output_limited,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn take_pipe<T>(pipe: Option<T>, child: &mut Child) -> io::Result<T> {
    match pipe {
        Some(p) => Ok(p),
        None => {
            let _ = child.kill();
            let _ = child.wait();
            Err(io::Error::new(ErrorKind::Other, "进程管道不可用"))
        }
    }
}

fn read_capped<R: Read>(mut r: R, limit: usize, over: Arc<AtomicBool>) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let room = limit.saturating_sub(data.len());
                let take = room.min(n);
                if take > 0 {
                    data.extend_from_slice(&buf[..take]);
                }
                if take < n {
                    over.store(true, Ordering::Relaxed);
                }
            }
            Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    data
}

fn validate(spec: &ProcessSpec) -> io::Result<()> {
    let invalid = |msg: &str| Err(io::Error::new(ErrorKind::InvalidInput, msg.to_string()));

    if spec.program.trim().is_empty() {
        return invalid("程序不能为空");
    }
    if spec.program.len() > MAX_PROGRAM_BYTES {
        return invalid("程序路径过长");
    }
    if spec.output_limit == 0 || spec.output_limit > MAX_OUTPUT_LIMIT {
        return invalid("输出上限超出范围");
    }
    if let Some(t) = spec.timeout {
        if t > Duration::from_millis(MAX_TIMEOUT_MS) {
            return invalid("超时超出范围");
        }
    }
    if spec.args.len() > MAX_ARGS {
        return invalid("参数过多");
    }
    let mut arg_total = 0usize;
    for a in &spec.args {
        arg_total = arg_total.saturating_add(a.len());
        if arg_total > MAX_ARG_TOTAL {
            return invalid("参数总长度过大");
        }
    }
    if spec.env.len() > MAX_ENV_ENTRIES {
        return invalid("环境变量过多");
    }
    let mut env_total = 0usize;
    for (k, v) in &spec.env {
        if k.is_empty() || k.contains('=') {
            return invalid("环境变量名无效");
        }
        env_total = env_total.saturating_add(k.len()).saturating_add(v.len());
        if env_total > MAX_ENV_TOTAL {
            return invalid("环境变量总长度过大");
        }
    }
    if let Some(cwd) = &spec.cwd {
        if cwd.as_os_str().is_empty() {
            return invalid("工作目录不能为空");
        }
    }
    if spec.program.contains('\0')
        || spec.args.iter().any(|a| a.contains('\0'))
        || spec
            .env
            .iter()
            .any(|(k, v)| k.contains('\0') || v.contains('\0'))
        || spec
            .cwd
            .as_ref()
            .map(|p| p.to_string_lossy().contains('\0'))
            .unwrap_or(false)
    {
        return invalid("参数包含 NUL 字符");
    }
    Ok(())
}

#[cfg(windows)]
mod tree {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct TreeGuard {
        job: Option<JobHandle>,
    }

    impl TreeGuard {
        pub fn attach(child: &mut Child) -> io::Result<Self> {
            let job = JobHandle::new()?;
            if let Err(e) = job.assign(child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
            Ok(Self { job: Some(job) })
        }

        pub fn terminate(&self, child: &mut Child) {
            if let Some(job) = &self.job {
                job.terminate();
            }
            // Job Object 终止失败时至少杀掉直接子进程。
            let _ = child.kill();
        }
    }

    struct JobHandle(HANDLE);

    impl JobHandle {
        fn new() -> io::Result<Self> {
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
            Ok(Self(handle))
        }

        fn assign(&self, child: &Child) -> io::Result<()> {
            let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(unix)]
mod tree {
    use super::*;

    pub struct TreeGuard;

    impl TreeGuard {
        pub fn attach(_child: &mut Child) -> io::Result<Self> {
            Ok(Self)
        }

        pub fn terminate(&self, child: &mut Child) {
            let pid = child.id() as i32;
            // 负 pid 表示整个进程组；spawn 前已 process_group(0)。
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
            let _ = child.kill();
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod tree {
    use super::*;

    pub struct TreeGuard;

    impl TreeGuard {
        pub fn attach(_child: &mut Child) -> io::Result<Self> {
            Ok(Self)
        }

        pub fn terminate(&self, child: &mut Child) {
            let _ = child.kill();
        }
    }
}

use tree::TreeGuard;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn shell(command: &str) -> (String, Vec<String>) {
        #[cfg(windows)]
        {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), command.to_string()],
            )
        }
        #[cfg(not(windows))]
        {
            (
                "sh".to_string(),
                vec!["-c".to_string(), command.to_string()],
            )
        }
    }

    fn run_shell(command: &str) -> ProcessOutput {
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.timeout = Some(Duration::from_secs(10));
        run(&spec).expect("进程应当启动")
    }

    #[test]
    fn captures_output_and_exit_code() {
        let out = run_shell("echo hello");
        assert!(out.stdout.starts_with(b"hello"), "stdout={:?}", out.stdout);
        assert_eq!(out.code, Some(0));
        assert!(!out.timed_out);
        assert!(!out.output_limited);

        let out = run_shell("exit 7");
        assert_eq!(out.code, Some(7));
    }

    #[test]
    fn passes_explicit_environment() {
        #[cfg(windows)]
        let command = "echo %NEBULA_S12_TEST%";
        #[cfg(not(windows))]
        let command = "printf '%s' \"$NEBULA_S12_TEST\"";
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.env = vec![("NEBULA_S12_TEST".to_string(), "ok".to_string())];
        spec.timeout = Some(Duration::from_secs(10));
        let out = run(&spec).expect("进程应当启动");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
        assert_eq!(out.code, Some(0));
    }

    #[test]
    fn cancellation_terminates_the_process() {
        #[cfg(windows)]
        let command = "ping -n 10 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let command = "sleep 5";
        let token = Arc::new(AtomicBool::new(false));
        let _g = crate::cancel::enter(token.clone());
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            token.store(true, Ordering::Relaxed);
        });
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.timeout = Some(Duration::from_secs(20));
        let started = Instant::now();
        let err = run(&spec).expect_err("取消后应返回错误");
        assert_eq!(err.kind(), ErrorKind::Interrupted, "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
        canceller.join().unwrap();
    }

    #[test]
    fn timeout_kills_and_reports_flag() {
        #[cfg(windows)]
        let command = "ping -n 10 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let command = "sleep 2";
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.timeout = Some(Duration::from_millis(150));
        let out = run(&spec).expect("进程应当启动");
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert!(out.elapsed_ms < 3000, "elapsed={}ms", out.elapsed_ms);
    }

    #[test]
    fn output_over_limit_is_truncated_and_flagged() {
        #[cfg(windows)]
        let command = "for /L %i in (1,1,2000) do @echo 0123456789012345678901234567890123456789";
        #[cfg(not(windows))]
        let command =
            "i=0; while [ $i -lt 2000 ]; do echo 0123456789012345678901234567890123456789; i=$((i+1)); done";
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.timeout = Some(Duration::from_secs(10));
        spec.output_limit = 1024;
        let out = run(&spec).expect("进程应当启动");
        assert!(out.output_limited);
        assert_eq!(out.stdout.len(), 1024);
    }

    #[test]
    fn does_not_hang_when_descendant_holds_pipe() {
        #[cfg(windows)]
        let command = "start /B ping -n 5 127.0.0.1";
        #[cfg(not(windows))]
        let command = "sleep 5 &";
        let (program, args) = shell(command);
        let mut spec = ProcessSpec::new(program);
        spec.args = args;
        spec.timeout = Some(Duration::from_secs(10));
        let started = Instant::now();
        let out = run(&spec).expect("进程应当启动");
        assert!(!out.timed_out, "不应等满超时");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "等待后台子孙释放管道过久：{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn read_capped_truncates_and_sets_flag() {
        let over = Arc::new(AtomicBool::new(false));
        let data = vec![b'x'; 4096];
        let kept = read_capped(Cursor::new(data), 100, over.clone());
        assert_eq!(kept.len(), 100);
        assert!(over.load(Ordering::Relaxed));
    }

    #[test]
    fn validation_rejects_bad_specs() {
        let err = run(&ProcessSpec::new("")).unwrap_err();
        assert!(err.to_string().contains("程序不能为空"), "{err}");

        let mut spec = ProcessSpec::new("whatever");
        spec.output_limit = 0;
        let err = run(&spec).unwrap_err();
        assert!(err.to_string().contains("输出上限超出范围"), "{err}");

        let mut spec = ProcessSpec::new("whatever");
        spec.args = vec!["a\0b".to_string()];
        let err = run(&spec).unwrap_err();
        assert!(err.to_string().contains("NUL"), "{err}");
    }
}
