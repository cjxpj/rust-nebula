//! 执行器隔离的父进程侧：启动 worker、发送一行 JSON、限时收集一行 JSON 响应。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::host::settings;
use crate::extension::worker::{WorkerRequest, WorkerResponse, MAX_REQUEST_BYTES, POOL_FLAG, WORKER_FLAG};

/// 单次模式轮询子进程退出状态的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// 所有错误文本的统一前缀。
const PREFIX: &str = "执行器隔离：";
/// 池模式在 worker 自报超时之外多等的宽限：先让 worker 回一条「执行超时」响应，
/// 父进程再决定是否 kill 重建，避免两边同时到点时误杀正常收尾的进程。
const TIMEOUT_GRACE: Duration = Duration::from_millis(500);
/// 空闲回收线程的检查间隔；实际回收延迟最多约一个 tick。
const REAP_TICK: Duration = Duration::from_millis(500);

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
    settings::executor_worker().filter(|s| !s.trim().is_empty())
}

/// 构造 worker 进程命令：管道与最小环境在这里统一设置，隐藏参数由调用方补充。
fn worker_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // 不接 stderr：worker 的协议错误都走 JSON 响应，管道没人读会阻塞子进程。
        .stderr(Stdio::null())
        // 子进程不继承父进程的变量：只注入运行环境给出的最小集合。
        .env_clear();
    for (key, value) in crate::base::config::process_env_items() {
        cmd.env(key, value);
    }
    cmd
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

    let mut cmd = worker_command(path);
    cmd.arg(WORKER_FLAG);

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

    // 0 表示不限制：与 settings::MAX_WALL_MS 一致，只等进程自己退出。
    let timeout_ms = request.timeout_ms;
    let deadline =
        (timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(timeout_ms));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(e) => break Err(format!("{PREFIX}等待 worker 失败：{e}")),
        }
        if let Some(deadline) = deadline {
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

// ---------------------------------------------------------------------------
// 常驻 worker 池
// ---------------------------------------------------------------------------

/// 池的一次配置快照；创建池时从 settings 或 configure_pool 的覆盖值取。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoolConfig {
    /// 常驻进程上限。
    size: usize,
    /// 空闲多久后回收。
    idle: Duration,
    /// 池满时最多等待空闲多久。
    acquire: Duration,
}

fn settings_config() -> PoolConfig {
    PoolConfig {
        size: settings::executor_pool_size(),
        // 0 会把「空闲立即回收」变成每个请求都重启进程，至少给 1ms。
        idle: Duration::from_millis(settings::executor_pool_idle_ms().max(1)),
        acquire: Duration::from_millis(settings::executor_pool_acquire_ms().max(1)),
    }
}

fn config_slot() -> &'static Mutex<Option<PoolConfig>> {
    static SLOT: OnceLock<Mutex<Option<PoolConfig>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 覆盖后续创建池的容量与超时（测试/嵌入宿主用）；对已存在的池要等 shutdown_pool 后再生效。
pub fn configure_pool(size: usize, idle_ms: u64, acquire_ms: u64) {
    *config_slot().lock().unwrap() = Some(PoolConfig {
        size,
        idle: Duration::from_millis(idle_ms.max(1)),
        acquire: Duration::from_millis(acquire_ms.max(1)),
    });
}

/// 清除 configure_pool 的覆盖，回到 settings 的默认值（重建池后生效）。
pub fn reset_pool_config() {
    *config_slot().lock().unwrap() = None;
}

fn effective_config() -> PoolConfig {
    match *config_slot().lock().unwrap() {
        Some(c) => c,
        None => settings_config(),
    }
}

/// 执行器是否走常驻池：容量为 0 表示关闭，退回单次模式。
pub fn pool_enabled() -> bool {
    effective_config().size > 0
}

/// 当前池的快照；还没创建过池时返回 None。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolStats {
    /// 池容量。
    pub size: usize,
    /// 空闲成员数。
    pub idle: usize,
    /// 已借出（含正在启动）的成员数。
    pub busy: usize,
    /// 累计成功创建的进程数。
    pub spawned: u64,
    /// 累计从空闲队列复用的次数。
    pub reused: u64,
    /// 池是否已关闭。
    pub closed: bool,
}

/// 读取当前池快照；还没创建过池（或已被 shutdown 清掉）时返回 None。
pub fn pool_stats() -> Option<PoolStats> {
    let pool = {
        let slot = pool_slot().lock().unwrap();
        slot.clone()?
    };
    let inner = pool.inner.lock().unwrap();
    Some(PoolStats {
        size: pool.config.size,
        idle: inner.idle.len(),
        busy: inner.busy,
        spawned: inner.spawned,
        reused: inner.reused,
        closed: inner.closed,
    })
}

/// 关闭并回收全部空闲 worker（引擎停机时调用）；在飞请求返回时丢弃自己的成员。
/// 之后再次执行会按当前配置新建一代池，便于宿主在关闭后重新启用。
pub fn shutdown_pool() {
    let pool = { pool_slot().lock().unwrap().take() };
    if let Some(pool) = pool {
        pool.close();
    }
}

fn pool_slot() -> &'static Mutex<Option<Arc<Pool>>> {
    static SLOT: OnceLock<Mutex<Option<Arc<Pool>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 全局变量 `EXECUTOR_POOL_*` 修改后立即回收配置已过期的池，下一次执行按新配置重建。
pub fn refresh_pool_config() {
    let config = effective_config();
    let old = {
        let mut slot = pool_slot().lock().unwrap();
        match slot.as_ref() {
            Some(pool)
                if !pool.inner.lock().unwrap().closed && pool.config == config =>
            {
                return;
            }
            Some(_) => slot.take(),
            None => return,
        }
    };
    if let Some(old) = old {
        old.close();
    }
}

/// 取当前池；池不存在、已关闭或配置已变化时按当前配置新建一代。
fn pool_for(program: &str) -> Result<Arc<Pool>, String> {
    let config = effective_config();
    let mut slot = pool_slot().lock().unwrap();
    if let Some(pool) = slot.as_ref() {
        if !pool.inner.lock().unwrap().closed && pool.config == config {
            return Ok(pool.clone());
        }
    }
    // 配置变化（容量 / 空闲回收 / 等待超时）或池已关闭：回收旧一代的空闲成员。
    if let Some(old) = slot.take() {
        old.close();
    }
    if config.size == 0 {
        return Err(format!(
            "{PREFIX}执行器池未启用（settings::EXECUTOR_POOL_SIZE 为 0）"
        ));
    }
    let pool = Arc::new(Pool::new(config, program.to_string()));
    let weak = Arc::downgrade(&pool);
    std::thread::spawn(move || reaper_loop(weak));
    *slot = Some(pool.clone());
    Ok(pool)
}

/// 在常驻池里执行一次请求，返回输出文本；失败返回中文错误文本。
///
/// 池满时最多等待 EXECUTOR_POOL_ACQUIRE_MS，超时返回「执行器繁忙」；超时、崩溃、
/// 协议失配的成员会被丢弃，下一次请求按需重建。
pub fn run_pooled(request: &WorkerRequest, program: &str) -> Result<String, String> {
    if program.trim().is_empty() {
        return Err(format!("{PREFIX}找不到 worker 程序：路径为空"));
    }
    if !Path::new(program).is_file() {
        return Err(format!("{PREFIX}找不到 worker 程序：{program}"));
    }
    let pool = pool_for(program)?;
    // 0 表示不限制：与 settings::MAX_WALL_MS 一致，不设等待上限。
    let timeout_ms = request.timeout_ms;
    let (id, mut member) = pool.checkout(Instant::now() + pool.config.acquire)?;
    let mut request = request.clone();
    request.id = id;
    let wait = (timeout_ms > 0).then(|| Duration::from_millis(timeout_ms) + TIMEOUT_GRACE);
    let (outcome, reusable) = match member.call(&request, wait) {
        Ok(response) if response.ok && response.id == id => (Ok(response.output), true),
        Ok(response) if response.id != id => (
            // 响应编号对不上：宁可丢弃也不能把别人的输出返回给调用方。
            Err(format!(
                "{PREFIX}协议错误：响应编号 {} 与请求 {id} 不一致",
                response.id
            )),
            false,
        ),
        Ok(response) if response.error.contains("执行超时") => (
            // worker 自报超时：词库可能还没真正退出，丢弃进程而不是复用。
            Err(format!("{PREFIX}执行超时（{timeout_ms} ms）")),
            false,
        ),
        Ok(response) if response.error.trim().is_empty() => {
            (Err(format!("{PREFIX}worker 报错：未知错误")), true)
        }
        Ok(response) => (
            Err(format!("{PREFIX}worker 报错：{}", response.error.trim())),
            true,
        ),
        Err(MemberError::Timeout) => {
            // 父进程等到宽限结束仍无响应：worker 卡死，kill 后重建。
            (Err(format!("{PREFIX}执行超时（{timeout_ms} ms）")), false)
        }
        Err(MemberError::Broken(e)) => (Err(e), false),
    };
    pool.release(member, reusable);
    outcome
}

fn reaper_loop(weak: Weak<Pool>) {
    loop {
        std::thread::sleep(REAP_TICK);
        let Some(pool) = weak.upgrade() else {
            return;
        };
        if pool.inner.lock().unwrap().closed {
            return;
        }
        pool.reap();
    }
}

/// 一个有界常驻进程池；成员被借出时独占，归还后回到空闲队列。
struct Pool {
    config: PoolConfig,
    /// 固定使用创建时的程序路径：路径漂移只会影响新建成员，不会串到在飞请求。
    program: String,
    inner: Mutex<PoolInner>,
    wake: Condvar,
}

struct PoolInner {
    /// 空闲成员，按归还时间从早到晚。
    idle: VecDeque<IdleWorker>,
    /// 已借出（含正在启动）的成员数；idle + busy 不超过 config.size。
    busy: usize,
    closed: bool,
    next_id: u64,
    spawned: u64,
    reused: u64,
}

struct IdleWorker {
    member: Member,
    since: Instant,
}

impl Pool {
    fn new(config: PoolConfig, program: String) -> Pool {
        Pool {
            config,
            program,
            inner: Mutex::new(PoolInner {
                idle: VecDeque::new(),
                busy: 0,
                closed: false,
                next_id: 0,
                spawned: 0,
                reused: 0,
            }),
            wake: Condvar::new(),
        }
    }

    /// 取一个成员：优先复用空闲成员，未达上限时新建，池满时等到 deadline。
    fn checkout(self: &Arc<Self>, deadline: Instant) -> Result<(u64, Member), String> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if inner.closed {
                return Err(format!("{PREFIX}执行器池已关闭"));
            }
            while let Some(entry) = inner.idle.pop_front() {
                let expired = entry.since.elapsed() >= self.config.idle;
                let mut member = entry.member;
                // 空闲超时或进程已在空闲期退出：关闭后继续找下一个（kill 只是终止进程，开销很小）。
                if expired || !member.reusable() {
                    member.kill();
                    continue;
                }
                let id = Self::alloc_id(&mut inner);
                inner.busy += 1;
                inner.reused += 1;
                return Ok((id, member));
            }
            if inner.busy < self.config.size {
                let id = Self::alloc_id(&mut inner);
                // 先占住名额再启动进程：并发请求不会一起越过容量上限。
                inner.busy += 1;
                drop(inner);
                return match Member::spawn(&self.program) {
                    Ok(member) => {
                        self.inner.lock().unwrap().spawned += 1;
                        Ok((id, member))
                    }
                    Err(e) => {
                        let mut inner = self.inner.lock().unwrap();
                        inner.busy -= 1;
                        self.wake.notify_one();
                        Err(e)
                    }
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "{PREFIX}执行器繁忙（等待空闲 worker 超时 {} ms）",
                    self.config.acquire.as_millis()
                ));
            }
            let (guard, _) = self
                .wake
                .wait_timeout(inner, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }

    fn alloc_id(inner: &mut PoolInner) -> u64 {
        // 从 1 开始：0 是「没有 id」，worker 的协议错误响应也不带 id。
        inner.next_id = inner.next_id.wrapping_add(1).max(1);
        inner.next_id
    }

    /// 归还成员：可复用的回空闲队列，其余（失败、超时、池已关闭）直接 kill。
    fn release(self: &Arc<Self>, member: Member, reusable: bool) {
        let mut member = member;
        let mut inner = self.inner.lock().unwrap();
        inner.busy = inner.busy.saturating_sub(1);
        if reusable && !inner.closed && member.reusable() {
            inner.idle.push_back(IdleWorker {
                member,
                since: Instant::now(),
            });
        } else {
            member.kill();
        }
        drop(inner);
        self.wake.notify_one();
    }

    /// 回收空闲超时的成员；空闲队列按归还时间递增，只需看队首。
    fn reap(&self) {
        let mut expired = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            while let Some(front) = inner.idle.front() {
                if front.since.elapsed() < self.config.idle {
                    break;
                }
                if let Some(entry) = inner.idle.pop_front() {
                    expired.push(entry.member);
                }
            }
        }
        for mut member in expired {
            member.kill();
        }
    }

    /// 关闭池：回收全部空闲成员，在飞请求归还时按 closed 丢弃。
    fn close(&self) {
        let idle = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            inner.idle.drain(..).collect::<Vec<_>>()
        };
        for mut entry in idle {
            entry.member.kill();
        }
        self.wake.notify_all();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let idle = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            inner.idle.drain(..).collect::<Vec<_>>()
        };
        for mut entry in idle {
            entry.member.kill();
        }
    }
}

/// 一个池成员：常驻 worker 进程 + 逐行读线程。同一时刻只允许一个在飞请求。
struct Member {
    child: Child,
    stdin: Option<ChildStdin>,
    /// 读线程逐行投递：Ok(响应文本) / Err(协议错误文本)。
    lines: Receiver<Result<String, String>>,
    dead: bool,
    #[cfg(windows)]
    job: Option<job::Job>,
}

/// 池调用的失败分类：worker 明确报错可复用成员，超时/协议失配必须丢弃重建。
enum MemberError {
    Timeout,
    Broken(String),
}

impl Member {
    fn spawn(program: &str) -> Result<Member, String> {
        let mut cmd = worker_command(Path::new(program));
        cmd.arg(WORKER_FLAG).arg(POOL_FLAG);
        #[cfg(windows)]
        let job = job::Job::create().ok();
        let mut child = cmd.spawn().map_err(|e| format!("{PREFIX}启动失败：{e}"))?;
        #[cfg(windows)]
        {
            if let Some(job) = &job {
                let _ = job.assign(&child);
            }
        }
        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{PREFIX}启动失败：无法写入 worker 标准输入"));
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{PREFIX}启动失败：无法读取 worker 标准输出"));
            }
        };
        let (tx, lines) = mpsc::channel();
        spawn_line_reader(stdout, tx);
        Ok(Member {
            child,
            stdin: Some(stdin),
            lines,
            dead: false,
            #[cfg(windows)]
            job,
        })
    }

    /// 发送一条请求并等一条响应；超时与协议错误由调用方决定是否丢弃成员。
    fn call(
        &mut self,
        request: &WorkerRequest,
        wait: Option<Duration>,
    ) -> Result<WorkerResponse, MemberError> {
        let mut line = serde_json::to_string(request)
            .map_err(|e| MemberError::Broken(format!("{PREFIX}协议错误：请求序列化失败：{e}")))?;
        line.push('\n');
        if line.len() > MAX_REQUEST_BYTES {
            return Err(MemberError::Broken(format!(
                "{PREFIX}协议错误：请求超过上限（{} MiB）",
                MAX_REQUEST_BYTES / (1024 * 1024)
            )));
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(MemberError::Broken(format!(
                "{PREFIX}协议错误：worker 标准输入已关闭"
            )));
        };
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| MemberError::Broken(format!("{PREFIX}协议错误：写入 worker 失败：{e}")))?;
        // wait 为 None 表示不限制：一直等到 worker 回一条响应或退出。
        let received = match wait {
            Some(wait) => match self.lines.recv_timeout(wait) {
                Ok(v) => v,
                Err(RecvTimeoutError::Timeout) => return Err(MemberError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(MemberError::Broken(format!(
                        "{PREFIX}协议错误：worker 没有返回响应（进程已退出）"
                    )))
                }
            },
            None => match self.lines.recv() {
                Ok(v) => v,
                Err(_) => {
                    return Err(MemberError::Broken(format!(
                        "{PREFIX}协议错误：worker 没有返回响应（进程已退出）"
                    )))
                }
            },
        };
        match received {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                MemberError::Broken(format!("{PREFIX}协议错误：响应不是合法 JSON：{e}"))
            }),
            Err(e) => Err(MemberError::Broken(e)),
        }
    }

    /// 归还前检查：进程还活着，且读线程没有积压（多余响应/EOF/读错误都说明状态不可信）。
    fn reusable(&mut self) -> bool {
        if self.dead {
            return false;
        }
        if !matches!(self.child.try_wait(), Ok(None)) {
            return false;
        }
        matches!(self.lines.try_recv(), Err(TryRecvError::Empty))
    }

    /// 关闭 stdin 并强杀进程；可重复调用，成员一旦 kill 就不再放回池。
    fn kill(&mut self) {
        self.dead = true;
        self.stdin = None;
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 读线程：把 worker 的每一行响应投递给调用线程，EOF/读错误转为错误文本。
fn spawn_line_reader(stdout: std::process::ChildStdout, tx: Sender<Result<String, String>>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut buf = Vec::new();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => {
                    let _ = tx.send(Err(format!("{PREFIX}协议错误：worker 已退出")));
                    return;
                }
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buf).trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    if tx.send(Ok(text)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("{PREFIX}协议错误：读取 worker 输出失败：{e}")));
                    return;
                }
            }
        }
    });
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

    // HANDLE 是进程级的独占内核句柄：Job 只被一个池成员持有，跨线程移动不会共享可变状态。
    unsafe impl Send for Job {}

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
