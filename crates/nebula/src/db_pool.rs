//! SQLite 连接池（内部实现）：按数据库文件的规范化路径复用连接。
//!
//! 设计要点：
//! - 打开数据库 / 打开sqlite 每次打开句柄时从池里取一条连接（acquire），
//!   关闭句柄时归还（PooledConn 的 Drop）。同一个库最多 DB_POOL_SIZE 条活动连接；
//!   连接都在用时，新的打开请求最多等待 DB_POOL_ACQUIRE_MS，超时报错，不会无限阻塞。
//! - 空闲连接超过 DB_POOL_IDLE_MS 后，在下次获取或归还时关闭回收。
//! - 归还前做健康检查（SELECT 1），失败直接丢弃；归还前若仍有未提交事务，先回滚并记录错误日志，
//!   绝不复用脏连接。
//! - 连接一旦借出就固定属于该句柄：事务期间所有语句都在这条连接上执行，不会从池里另取，
//!   因此事务的原子性不依赖池的调度。
//! - :内存: 数据库是连接私有的，无法复用，由调用方直接持有单连接，不进入连接池。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::settings::{DB_POOL_ACQUIRE_MS, DB_POOL_IDLE_MS, DB_POOL_SIZE};

/// 连接池键：数据库文件的规范化路径。
///
/// 先尝试 canonicalize 文件本身；文件还不存在时规范化父目录再拼文件名。
/// Windows 下统一小写并用 / 分隔，避免大小写/分隔符差异把同一个库拆成两个池。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolKey(String);

impl PoolKey {
    /// 由数据库文件路径生成池键。
    pub fn of(path: &Path) -> PoolKey {
        PoolKey(normalize_path(path))
    }

    /// 规范化后的路径文本（诊断与日志用）。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn normalize_path(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    if let Ok(real) = std::fs::canonicalize(&abs) {
        return key_text(&real);
    }
    if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
        if let Ok(real_parent) = std::fs::canonicalize(parent) {
            return key_text(&real_parent.join(name));
        }
    }
    key_text(&abs)
}

fn key_text(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    // Windows canonicalize 会带上 \\?\ 前缀，去掉后诊断信息更易读，且两种规范化结果保持一致。
    let text = text.strip_prefix("//?/").unwrap_or(&text).to_string();
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

/// 打开（或创建）一个文件型 SQLite 连接，并应用引擎统一的 pragma。
pub(crate) fn open_connection(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let conn = Connection::open(path)?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    apply_pragmas(&conn, true);
    Ok(conn)
}

/// SQLite 连接默认加固：WAL 降低读写互斥，外键约束默认生效。
/// 这些 pragma 在部分文件系统/只读库上可能失败，失败不阻止打开连接。
///
/// 若所在目录的文件删除不可靠（删除返回成功但文件仍在，见 [`deletion_is_reliable`]），
/// 则改用 TRUNCATE 日志模式：事务结束只截断日志文件、不删除，避免残留的热日志
/// 在后续读取时把已提交的事务回滚掉。WAL 同样依赖可靠的删除，这种目录下也不用。
pub(crate) fn apply_pragmas(conn: &Connection, file_backed: bool) {
    let _ = conn.pragma_update(None, "foreign_keys", "ON");
    if file_backed {
        let dir = conn.path().and_then(|p| {
            Path::new(p)
                .parent()
                .map(|d| d.to_path_buf())
        });
        let mode = match dir {
            Some(dir) if !deletion_is_reliable(&dir) => "TRUNCATE",
            _ => "WAL",
        };
        let _ = conn.pragma_update(None, "journal_mode", mode);
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
    }
}

/// 目录内「创建 → 删除 → 确认不存在」是否正常。
///
/// 某些受限文件系统 / 沙箱环境下 `DeleteFile` 返回成功但目录项仍在，
/// SQLite 会把残留的 rollback journal 当成热日志。探测结果按目录缓存。
pub(crate) fn deletion_is_reliable(dir: &Path) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let key = dir.to_path_buf();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
    {
        return *v;
    }
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = dir.join(format!(
        ".nebula_unlink_probe_{}_{}",
        std::process::id(),
        n
    ));
    let ok = std::fs::write(&probe, b"probe").is_ok()
        && std::fs::remove_file(&probe).is_ok()
        && !probe.exists();
    let _ = std::fs::remove_file(&probe);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, ok);
    ok
}

/// 一个数据库文件对应的连接池。
pub struct SqlitePool {
    key: PoolKey,
    path: PathBuf,
    state: Mutex<PoolState>,
    cv: Condvar,
}

struct PoolState {
    /// 空闲连接（后进先出，热连接优先复用）。
    idle: Vec<IdleConn>,
    /// 已创建且未关闭的连接总数（空闲 + 借出）。
    live: usize,
}

struct IdleConn {
    conn: Connection,
    since: Instant,
}

impl SqlitePool {
    fn new(key: PoolKey, path: PathBuf) -> SqlitePool {
        SqlitePool {
            key,
            path,
            state: Mutex::new(PoolState {
                idle: Vec::new(),
                live: 0,
            }),
            cv: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 池键。
    pub fn key(&self) -> &PoolKey {
        &self.key
    }

    /// 当前空闲连接数。
    pub fn idle_count(&self) -> usize {
        self.lock().idle.len()
    }

    /// 当前活动连接数（空闲 + 借出）。
    pub fn live_count(&self) -> usize {
        self.lock().live
    }

    /// 取一条连接：优先复用空闲连接，其次新建（不超过 DB_POOL_SIZE），否则等待。
    ///
    /// 等待上限 DB_POOL_ACQUIRE_MS；超时或打开失败返回可读错误，调用方决定如何暴露给用户。
    pub fn acquire(self: &Arc<Self>) -> Result<PooledConn, String> {
        let wait = Duration::from_millis(DB_POOL_ACQUIRE_MS);
        let idle_limit = Duration::from_millis(DB_POOL_IDLE_MS);
        let deadline = Instant::now() + wait;
        loop {
            let mut state = self.lock();
            // 先回收过期空闲连接（连接在锁外关闭）。
            let now = Instant::now();
            let mut expired: Vec<Connection> = Vec::new();
            while let Some(top) = state.idle.last() {
                if now.saturating_duration_since(top.since) < idle_limit {
                    break;
                }
                if let Some(old) = state.idle.pop() {
                    expired.push(old.conn);
                }
            }
            if !expired.is_empty() {
                state.live = state.live.saturating_sub(expired.len());
                drop(state);
                drop(expired);
                crate::logger::log(
                    crate::logger::Level::Debug,
                    "db_pool",
                    &format!("回收空闲超时的 SQLite 连接：{}", self.key.as_str()),
                    &[],
                );
                continue;
            }
            if let Some(idle) = state.idle.pop() {
                drop(state);
                return Ok(PooledConn {
                    pool: Arc::clone(self),
                    conn: Some(idle.conn),
                });
            }
            if state.live < DB_POOL_SIZE {
                // 先占位再建连，避免并发下超过上限（建连可能较慢，不在持锁时做）。
                state.live += 1;
                drop(state);
                match open_connection(&self.path) {
                    Ok(conn) => {
                        return Ok(PooledConn {
                            pool: Arc::clone(self),
                            conn: Some(conn),
                        });
                    }
                    Err(e) => {
                        let mut state = self.lock();
                        state.live = state.live.saturating_sub(1);
                        drop(state);
                        self.cv.notify_all();
                        return Err(format!("打开数据库失败：{e}"));
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timeout_message(&self.key, state.live));
            }
            // 超时前一直等待：被唤醒后回到循环顶部重新抢空闲连接或检查上限。
            let _ = self
                .cv
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// 归还连接：健康检查失败或空闲已满时关闭丢弃，否则压入空闲栈。
    fn release(&self, conn: Connection) {
        let healthy = conn
            .query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
            .map(|v| v == 1)
            .unwrap_or(false);
        let mut state = self.lock();
        if !healthy || state.idle.len() >= DB_POOL_SIZE {
            state.live = state.live.saturating_sub(1);
            drop(state);
            drop(conn);
            self.cv.notify_all();
            return;
        }
        state.idle.push(IdleConn {
            conn,
            since: Instant::now(),
        });
        drop(state);
        self.cv.notify_all();
    }

    /// 关闭全部空闲连接，返回关闭数量；借出的连接不受影响（归还后按需回收）。
    pub fn close_idle(&self) -> usize {
        let mut state = self.lock();
        let idle = std::mem::take(&mut state.idle);
        let count = idle.len();
        state.live = state.live.saturating_sub(count);
        drop(state);
        drop(idle);
        count
    }
}

/// 归还连接前的超时提示。
fn timeout_message(key: &PoolKey, live: usize) -> String {
    format!(
        "连接池等待超时：{} 已有 {} 条连接在使用中（上限 {} 条，最多等待 {}ms）",
        key.as_str(),
        live,
        DB_POOL_SIZE,
        DB_POOL_ACQUIRE_MS
    )
}

/// 从池里借出的连接；Drop 时做脏事务回滚、健康检查并归还。
pub struct PooledConn {
    pool: Arc<SqlitePool>,
    conn: Option<Connection>,
}

impl PooledConn {
    /// 借出的连接（只在 Drop 前有效）。
    pub(crate) fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("SQLite 连接已归还")
    }

    /// 所属连接池。
    pub(crate) fn pool(&self) -> &Arc<SqlitePool> {
        &self.pool
    }
}

impl Drop for PooledConn {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        if !conn.is_autocommit() {
            // 绝不复用脏连接：先回滚，再记录错误（调用方本应显式提交/回滚）。
            let _ = conn.execute_batch("ROLLBACK");
            crate::logger::log(
                crate::logger::Level::Error,
                "db_pool",
                &format!(
                    "连接归还时仍有未提交事务，已强制回滚：{}",
                    self.pool.key().as_str()
                ),
                &[],
            );
        }
        self.pool.release(conn);
    }
}

fn registry() -> &'static Mutex<HashMap<PoolKey, Arc<SqlitePool>>> {
    static POOLS: OnceLock<Mutex<HashMap<PoolKey, Arc<SqlitePool>>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn registry_lock() -> MutexGuard<'static, HashMap<PoolKey, Arc<SqlitePool>>> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

fn pool_for_key(key: &PoolKey, path: &Path) -> Arc<SqlitePool> {
    let mut pools = registry_lock();
    Arc::clone(
        pools
            .entry(key.clone())
            .or_insert_with(|| Arc::new(SqlitePool::new(key.clone(), path.to_path_buf()))),
    )
}

/// 从路径对应的池里借一条连接（没有池就创建）。
pub(crate) fn acquire_for(path: &Path) -> Result<PooledConn, String> {
    let key = PoolKey::of(path);
    pool_for_key(&key, path).acquire()
}

/// 关闭某个库的全部空闲连接（该库已没有打开句柄时调用）。
pub(crate) fn close_idle_for(key: &PoolKey) -> usize {
    let pool = registry_lock().get(key).cloned();
    match pool {
        Some(pool) => pool.close_idle(),
        None => 0,
    }
}

/// 关闭全部空闲连接（停机钩子调用），返回关闭数量。
pub(crate) fn close_all_idle() -> usize {
    let pools: Vec<Arc<SqlitePool>> = {
        let mut all = registry_lock();
        all.drain().map(|(_, pool)| pool).collect()
    };
    pools.iter().map(|pool| pool.close_idle()).sum()
}

/// 某个数据库文件当前的空闲连接数（测试与诊断用）。
#[doc(hidden)]
pub fn idle_conns(path: &str) -> usize {
    let key = PoolKey::of(Path::new(path));
    registry_lock()
        .get(&key)
        .map(|pool| pool.idle_count())
        .unwrap_or(0)
}

/// 某个数据库文件当前的活动连接数（空闲 + 借出；测试与诊断用）。
#[doc(hidden)]
pub fn live_conns(path: &str) -> usize {
    let key = PoolKey::of(Path::new(path));
    registry_lock()
        .get(&key)
        .map(|pool| pool.live_count())
        .unwrap_or(0)
}
