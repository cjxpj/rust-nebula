//! MySQL 连接池（内部实现）：按"主机 + 端口 + 账号 + 密码指纹 + TLS 模式"复用连接。

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::host::settings;

/// 池配置；字段只在内部与单元测试里直接构造，默认值取自 settings.rs。
#[derive(Debug, Clone, Copy)]
pub(crate) struct PoolConfig {
    /// 连接上限；至少 1。
    size: usize,
    /// 空闲连接保留时长（毫秒）；0 表示不按时间回收。
    idle_ms: u64,
    /// 获取连接的最长等待时间（毫秒）。
    acquire_ms: u64,
}

impl PoolConfig {
    /// 按 settings.rs 的 DB_POOL_* 三项构造；`DB_POOL_SIZE == 0` 表示不限制。
    pub(crate) fn from_settings() -> PoolConfig {
        PoolConfig {
            size: if settings::db_pool_size() == 0 {
                usize::MAX
            } else {
                settings::db_pool_size()
            },
            idle_ms: settings::db_pool_idle_ms(),
            acquire_ms: settings::db_pool_acquire_ms(),
        }
    }
}

struct State<C> {
    /// 空闲连接（后进先出，热连接优先复用）。
    idle: Vec<(C, Instant)>,
    /// 已创建且未关闭的连接总数（空闲 + 借出）。
    live: usize,
}

/// 有界连接池；`C` 是连接类型（MySQL 用 `mysql::Conn`，测试用假类型）。
pub(crate) struct BoundedPool<C> {
    label: String,
    config: PoolConfig,
    /// true 表示实时读取 `DB_POOL_*` 全局变量；false 表示使用构造时给定的固定配置（测试用）。
    live: bool,
    state: Mutex<State<C>>,
    cv: Condvar,
}

impl<C> BoundedPool<C> {
    pub(crate) fn new(label: impl Into<String>, config: PoolConfig) -> BoundedPool<C> {
        BoundedPool {
            label: label.into(),
            config,
            live: false,
            state: Mutex::new(State {
                idle: Vec::new(),
                live: 0,
            }),
            cv: Condvar::new(),
        }
    }

    /// 配置项实时跟随 `DB_POOL_*` 全局变量。
    pub(crate) fn from_settings(label: impl Into<String>) -> BoundedPool<C> {
        BoundedPool {
            label: label.into(),
            config: PoolConfig::from_settings(),
            live: true,
            state: Mutex::new(State {
                idle: Vec::new(),
                live: 0,
            }),
            cv: Condvar::new(),
        }
    }

    /// 当前生效配置：生产池每次读取全局变量，测试注入池保持固定值。
    fn effective_config(&self) -> PoolConfig {
        if self.live {
            PoolConfig::from_settings()
        } else {
            self.config
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<C>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 池标识（错误信息与日志用，不含密码明文）。
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    /// 当前空闲连接数。
    #[allow(dead_code)] // 诊断与池测试用；生产路径只关心容量与超时。
    pub(crate) fn idle_count(&self) -> usize {
        self.lock().idle.len()
    }

    /// 当前活动连接数（空闲 + 借出）。
    #[allow(dead_code)] // 诊断与池测试用；生产路径只关心容量与超时。
    pub(crate) fn live_count(&self) -> usize {
        self.lock().live
    }

    /// 取一条连接：优先复用空闲连接，其次新建（不超过 `size`），否则等待。
    ///
    /// `open` 在锁外调用（建连可能很慢）；`health` 也只对空闲连接在锁外执行。
    /// 等待上限 `acquire_ms`；超时或建连失败返回可读错误。
    pub(crate) fn acquire(
        self: &Arc<Self>,
        open: &dyn Fn() -> Result<C, String>,
        health: &dyn Fn(&mut C) -> bool,
    ) -> Result<Lease<C>, String> {
        let config = self.effective_config();
        let deadline = Instant::now() + Duration::from_millis(config.acquire_ms);
        loop {
            self.recycle_idle();
            let config = self.effective_config();
            let idle = self.lock().idle.pop();
            if let Some((mut conn, _)) = idle {
                if health(&mut conn) {
                    return Ok(Lease {
                        pool: Arc::clone(self),
                        conn: Some(conn),
                    });
                }
                // 失效连接直接丢弃（锁外关闭），腾出名额后继续抢。
                let mut state = self.lock();
                state.live = state.live.saturating_sub(1);
                drop(state);
                drop(conn);
                self.cv.notify_all();
                continue;
            }
            let mut state = self.lock();
            if state.live < config.size {
                // 先占位再建连，避免并发下超过上限（建连可能较慢，不在持锁时做）。
                state.live += 1;
                drop(state);
                match open() {
                    Ok(conn) => {
                        return Ok(Lease {
                            pool: Arc::clone(self),
                            conn: Some(conn),
                        });
                    }
                    Err(e) => {
                        let mut state = self.lock();
                        state.live = state.live.saturating_sub(1);
                        drop(state);
                        self.cv.notify_all();
                        return Err(e);
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timeout_message(&self.label, state.live, &config));
            }
            let _ = self
                .cv
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// 关闭空闲超过 `idle_ms` 的连接；连接在锁外关闭。
    fn recycle_idle(&self) {
        let idle_ms = self.effective_config().idle_ms;
        if idle_ms == 0 {
            return;
        }
        let idle_limit = Duration::from_millis(idle_ms);
        let mut expired: Vec<C> = Vec::new();
        {
            let mut state = self.lock();
            if state.idle.is_empty() {
                return;
            }
            let now = Instant::now();
            let mut keep = Vec::with_capacity(state.idle.len());
            for (conn, since) in state.idle.drain(..) {
                if now.saturating_duration_since(since) >= idle_limit {
                    expired.push(conn);
                } else {
                    keep.push((conn, since));
                }
            }
            state.idle = keep;
            state.live = state.live.saturating_sub(expired.len());
        }
        if !expired.is_empty() {
            drop(expired);
            self.cv.notify_all();
        }
    }

    /// 归还连接：空闲已满时关闭丢弃，否则压入空闲栈。
    fn release(&self, conn: C) {
        let size = self.effective_config().size;
        let mut state = self.lock();
        if state.idle.len() >= size {
            state.live = state.live.saturating_sub(1);
            drop(state);
            drop(conn);
            self.cv.notify_all();
            return;
        }
        state.idle.push((conn, Instant::now()));
        drop(state);
        self.cv.notify_all();
    }

    /// 关闭全部空闲连接，返回关闭数量；借出的连接不受影响（归还后按需回收）。
    pub(crate) fn close_idle(&self) -> usize {
        let mut state = self.lock();
        let idle = std::mem::take(&mut state.idle);
        let count = idle.len();
        state.live = state.live.saturating_sub(count);
        drop(state);
        drop(idle);
        count
    }
}

/// 归还连接前的超时提示（与 SQLite 池保持同一格式）。
fn timeout_message(label: &str, live: usize, config: &PoolConfig) -> String {
    format!(
        "连接池等待超时：{} 已有 {} 条连接在使用中（上限 {} 条，最多等待 {}ms）",
        label, live, config.size, config.acquire_ms
    )
}

/// 从池里借出的连接；Drop 时归还，不会丢失名额。
pub(crate) struct Lease<C> {
    pool: Arc<BoundedPool<C>>,
    conn: Option<C>,
}

impl<C> Lease<C> {
    /// 取出连接（之后 Drop 不再归还）。
    #[allow(dead_code)]
    pub(crate) fn take(mut self) -> Option<C> {
        self.conn.take()
    }

    /// 所属池的标识（错误信息与日志用，不含密码明文）。
    pub(crate) fn label(&self) -> &str {
        self.pool.label()
    }
}

impl<C> Deref for Lease<C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.conn.as_ref().expect("连接已归还")
    }
}

impl<C> DerefMut for Lease<C> {
    fn deref_mut(&mut self) -> &mut C {
        self.conn.as_mut().expect("连接已归还")
    }
}

impl<C> std::fmt::Debug for Lease<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease")
            .field("label", &self.pool.label())
            .field("borrowed", &self.conn.is_some())
            .finish()
    }
}

impl<C> Drop for Lease<C> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.release(conn);
        }
    }
}

/// MySQL 池：连接类型固定为 `mysql::Conn`。
type MysqlPool = BoundedPool<mysql::Conn>;

/// 生成 MySQL 池键：主机、端口、账号、密码指纹与 TLS 模式都参与。
///
/// 键里只有密码的哈希指纹（进程内稳定、不可逆），不含明文，可以安全地出现在
/// 超时错误与日志里；不同密码不会被误复用同一条已认证连接。
pub(crate) fn mysql_key(
    host: &str,
    port: u16,
    user: &str,
    pass: &str,
    tls_mode: &str,
    root_cert: Option<&str>,
) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pass.hash(&mut hasher);
    format!(
        "mysql://{}@{}:{}?tls={}&pw={:016x}&ca={}",
        user,
        host,
        port,
        tls_mode,
        hasher.finish(),
        root_cert.unwrap_or("")
    )
}

/// MySQL 连接健康检查：ping 通过即可复用。
pub(crate) fn mysql_health(conn: &mut mysql::Conn) -> bool {
    conn.ping().is_ok()
}

fn registry() -> &'static Mutex<HashMap<String, Arc<MysqlPool>>> {
    static POOLS: OnceLock<Mutex<HashMap<String, Arc<MysqlPool>>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn registry_lock() -> MutexGuard<'static, HashMap<String, Arc<MysqlPool>>> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

/// 从池里借一条 MySQL 连接（没有池就按 settings 创建）。
pub(crate) fn acquire_mysql(
    key: &str,
    open: &dyn Fn() -> Result<mysql::Conn, String>,
) -> Result<Lease<mysql::Conn>, String> {
    let pool = {
        let mut pools = registry_lock();
        Arc::clone(
            pools
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(MysqlPool::from_settings(key))),
        )
    };
    pool.acquire(open, &|conn| mysql_health(conn))
}

/// 关闭某个键对应的全部空闲连接（该键已没有打开句柄时调用）。
pub(crate) fn close_idle_for(key: &str) -> usize {
    let pool = registry_lock().get(key).cloned();
    match pool {
        Some(pool) => pool.close_idle(),
        None => 0,
    }
}

/// 关闭全部空闲连接（停机钩子调用），返回关闭数量。
pub(crate) fn close_all_idle() -> usize {
    let pools: Vec<Arc<MysqlPool>> = {
        let mut all = registry_lock();
        all.drain().map(|(_, pool)| pool).collect()
    };
    pools.iter().map(|pool| pool.close_idle()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn config(size: usize, idle_ms: u64, acquire_ms: u64) -> PoolConfig {
        PoolConfig {
            size,
            idle_ms,
            acquire_ms,
        }
    }

    fn healthy(_: &mut u32) -> bool {
        true
    }

    #[test]
    fn config_defaults_follow_settings() {
        let cfg = PoolConfig::from_settings();
        assert_eq!(cfg.size, usize::MAX, "DB_POOL_SIZE = 0 表示不限制");
        assert_eq!(cfg.idle_ms, settings::db_pool_idle_ms());
        assert_eq!(cfg.acquire_ms, settings::db_pool_acquire_ms());
        assert_eq!(cfg.idle_ms, 60_000);
        assert_eq!(cfg.acquire_ms, 5_000);
    }

    #[test]
    fn unlimited_pool_never_waits_for_a_slot() {
        let pool = Arc::new(BoundedPool::new("t", config(usize::MAX, 60_000, 1)));
        let open = || Ok(1u32);
        let first = pool.acquire(&open, &healthy).expect("第一条连接");
        let second = pool.acquire(&open, &healthy).expect("池大小不限时不应等待");
        assert_eq!(pool.live_count(), 2);
        drop(first);
        drop(second);
    }

    #[test]
    fn released_connections_are_reused() {
        let opens = AtomicUsize::new(0);
        let pool = Arc::new(BoundedPool::new("t", config(1, 60_000, 200)));
        let open = || {
            opens.fetch_add(1, Ordering::SeqCst);
            Ok(7u32)
        };
        {
            let lease = pool.acquire(&open, &healthy).expect("首次建连");
            assert_eq!(*lease, 7);
            assert_eq!(pool.live_count(), 1);
        }
        assert_eq!(pool.idle_count(), 1, "归还后应回到空闲栈");
        let lease = pool.acquire(&open, &healthy).expect("复用空闲连接");
        assert_eq!(*lease, 7);
        assert_eq!(opens.load(Ordering::SeqCst), 1, "不应重新建连");
    }

    #[test]
    fn busy_pool_times_out_with_a_readable_error() {
        let pool = Arc::new(BoundedPool::new("t", config(1, 60_000, 60)));
        let open = || Ok(1u32);
        let first = pool.acquire(&open, &healthy).expect("首条连接");
        let err = pool.acquire(&open, &healthy).err().expect("应等待超时");
        assert!(err.contains("连接池等待超时"), "{err}");
        assert!(err.contains("上限 1 条"), "{err}");
        assert!(err.contains("最多等待 60ms"), "{err}");
        drop(first);
        let again = pool.acquire(&open, &healthy).expect("归还后应能再取");
        assert_eq!(*again, 1);
    }

    #[test]
    fn open_failure_releases_the_slot() {
        let pool = Arc::new(BoundedPool::new("t", config(1, 60_000, 60)));
        let open = || Ok(1u32);
        let fail: &dyn Fn() -> Result<u32, String> = &|| Err("MySQL连接失败：拒绝连接".to_string());
        let err = pool.acquire(fail, &healthy).expect_err("建连失败应透传");
        assert!(err.contains("MySQL连接失败"), "{err}");
        assert_eq!(pool.live_count(), 0, "失败后必须归还名额");
        pool.acquire(&open, &healthy).expect("名额应可再用");
    }

    #[test]
    fn unhealthy_idle_connections_are_rebuilt() {
        let opens = AtomicUsize::new(0);
        let healthy_now = AtomicBool::new(true);
        let pool = Arc::new(BoundedPool::new("t", config(1, 60_000, 200)));
        let open = || {
            opens.fetch_add(1, Ordering::SeqCst);
            Ok(9u32)
        };
        let health = |_: &mut u32| healthy_now.load(Ordering::SeqCst);
        drop(pool.acquire(&open, &health).expect("首条连接"));
        healthy_now.store(false, Ordering::SeqCst);
        let lease = pool.acquire(&open, &health).expect("失效后应重建");
        assert_eq!(*lease, 9);
        assert_eq!(opens.load(Ordering::SeqCst), 2, "失效连接应被丢弃并重建");
        assert_eq!(pool.live_count(), 1);
    }

    #[test]
    fn idle_connections_expire() {
        let opens = AtomicUsize::new(0);
        let pool = Arc::new(BoundedPool::new("t", config(1, 1, 200)));
        let open = || {
            opens.fetch_add(1, Ordering::SeqCst);
            Ok(3u32)
        };
        drop(pool.acquire(&open, &healthy).expect("首条连接"));
        std::thread::sleep(Duration::from_millis(10));
        let lease = pool.acquire(&open, &healthy).expect("过期后重连");
        assert_eq!(*lease, 3);
        assert_eq!(opens.load(Ordering::SeqCst), 2, "过期空闲连接应被关闭");
    }

    #[test]
    fn close_idle_drops_all_idle_connections() {
        let pool = Arc::new(BoundedPool::new("t", config(2, 60_000, 200)));
        let open = || Ok(5u32);
        drop(pool.acquire(&open, &healthy).expect("连接"));
        assert_eq!(pool.close_idle(), 1);
        assert_eq!(pool.idle_count(), 0);
        assert_eq!(pool.live_count(), 0);
        assert_eq!(pool.close_idle(), 0);
    }

    #[test]
    fn mysql_key_isolates_targets_without_leaking_the_password() {
        let base = mysql_key("db.local", 3306, "app", "秘密口令", "preferred", None);
        assert_eq!(
            base,
            mysql_key("db.local", 3306, "app", "秘密口令", "preferred", None)
        );
        assert_ne!(
            base,
            mysql_key("db.local", 3307, "app", "秘密口令", "preferred", None)
        );
        assert_ne!(
            base,
            mysql_key("db.local", 3306, "root", "秘密口令", "preferred", None)
        );
        assert_ne!(
            base,
            mysql_key("db.local", 3306, "app", "另一口令", "preferred", None)
        );
        assert_ne!(
            base,
            mysql_key("db.local", 3306, "app", "秘密口令", "required", None)
        );
        assert_ne!(
            base,
            mysql_key(
                "db.local",
                3306,
                "app",
                "秘密口令",
                "required",
                Some("ca.pem")
            )
        );
        assert!(!base.contains("秘密口令"), "连接串里不能出现密码明文");
        assert!(base.starts_with("mysql://app@db.local:3306?tls=preferred&pw="));
    }
}
