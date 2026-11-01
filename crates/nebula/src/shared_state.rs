//! 共享状态原语：互斥锁、原子整数、共享表。
//!
//! 句柄是纯文本 `锁#N` / `原子#N` / `共享表#N`，与 `通道#N` / `任务#N` 同构：
//! 变量、JSON、跨函数传参、并发单元之间都能直接带走。文本句柄没有所有者，
//! 所以每类都另用保活表持有强引用，创建后活到进程退出。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::cancel;

/// 每类句柄在进程内累计创建上限（保活不回收）。
pub const MAX_LIVE_HANDLES: usize = 4096;

/// 阻塞等待期间检查取消的间隔。
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// 登记表超过这个数量时清理已经消失的条目。
const REGISTRY_LIMIT: usize = 128;

/// 取锁，毒化后继续用里面的数据。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 截止时间是否已经到了。
fn past(deadline: Option<Instant>) -> bool {
    matches!(deadline, Some(deadline) if Instant::now() >= deadline)
}

/// 通用句柄登记表：编号 → 弱引用，外加保活表。
struct Registry<T: 'static> {
    kind: &'static str,
    map: Mutex<HashMap<u64, Weak<T>>>,
    keepers: Mutex<Vec<Arc<T>>>,
}

impl<T> Registry<T> {
    fn new(kind: &'static str) -> Registry<T> {
        Registry {
            kind,
            map: Mutex::new(HashMap::new()),
            keepers: Mutex::new(Vec::new()),
        }
    }

    /// 登记新句柄并保活；到达上限时报错。
    fn register(&self, id: u64, handle: &Arc<T>) -> Result<(), String> {
        if lock(&self.keepers).len() >= MAX_LIVE_HANDLES {
            return Err(format!("{}数量已达上限（{}）", self.kind, MAX_LIVE_HANDLES));
        }
        let mut map = lock(&self.map);
        if map.len() >= REGISTRY_LIMIT {
            map.retain(|_, weak| weak.strong_count() > 0);
        }
        map.insert(id, Arc::downgrade(handle));
        drop(map);
        lock(&self.keepers).push(Arc::clone(handle));
        Ok(())
    }

    /// 按编号查回句柄。
    fn lookup(&self, id: u64) -> Option<Arc<T>> {
        let mut map = lock(&self.map);
        if let Some(weak) = map.get(&id) {
            if let Some(handle) = weak.upgrade() {
                return Some(handle);
            }
        }
        map.remove(&id);
        None
    }
}

/// 从 `前缀#3` 里取出 3。
fn parse_id(text: &str, prefix: &str) -> Option<u64> {
    text.trim().strip_prefix(prefix)?.trim().parse::<u64>().ok()
}

// ---------------------------------------------------------------- 锁

/// 互斥锁内部状态。
struct LockInner {
    locked: bool,
    /// 正在等待的调用方数量（仅用于诊断）。
    waiting: usize,
}

/// 一把可在并发单元 / 任务之间共享的互斥锁。
pub struct LockHandle {
    id: u64,
    inner: Mutex<LockInner>,
    ready: Condvar,
}

impl LockHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("锁#{}", self.id)
    }

    /// 是否已被持有。
    pub fn is_locked(&self) -> bool {
        lock(&self.inner).locked
    }

    /// 正在等待的调用方数量。
    pub fn waiters(&self) -> usize {
        lock(&self.inner).waiting
    }

    /// 尝试加锁，不等待。
    pub fn try_acquire(&self) -> bool {
        let mut inner = lock(&self.inner);
        if inner.locked {
            return false;
        }
        inner.locked = true;
        true
    }

    /// 加锁：`None` 一直等，`Some(0)` 只尝试一次，其余按毫秒等待。
    ///
    /// 等到返回 `true`；超时返回 `false`（不报错）；等待中被取消返回错误。
    pub fn acquire(&self, timeout: Option<Duration>) -> Result<bool, String> {
        if matches!(timeout, Some(limit) if limit.is_zero()) {
            return Ok(self.try_acquire());
        }
        let deadline = timeout.map(|limit| Instant::now() + limit);
        let mut inner = lock(&self.inner);
        if !inner.locked {
            inner.locked = true;
            return Ok(true);
        }
        inner.waiting += 1;
        let outcome = loop {
            if cancel::is_cancelled() {
                break Err("执行已取消".to_string());
            }
            if past(deadline) {
                break Ok(false);
            }
            let mut slice = CANCEL_POLL;
            if let Some(deadline) = deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                if left < slice {
                    slice = left;
                }
            }
            let (guard, _) = self
                .ready
                .wait_timeout(inner, slice)
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
            if !inner.locked {
                inner.locked = true;
                break Ok(true);
            }
        };
        inner.waiting -= 1;
        outcome
    }

    /// 解锁并唤醒一个等待者；未持有时报错。
    pub fn release(&self) -> Result<(), String> {
        let mut inner = lock(&self.inner);
        if !inner.locked {
            return Err("锁未被持有".to_string());
        }
        inner.locked = false;
        drop(inner);
        self.ready.notify_one();
        Ok(())
    }
}

static LOCK_SEQ: AtomicU64 = AtomicU64::new(1);
static LOCKS: OnceLock<Registry<LockHandle>> = OnceLock::new();

fn locks() -> &'static Registry<LockHandle> {
    LOCKS.get_or_init(|| Registry::new("锁"))
}

/// 新建一把锁。
pub fn create_lock() -> Result<Arc<LockHandle>, String> {
    let id = LOCK_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(LockHandle {
        id,
        inner: Mutex::new(LockInner {
            locked: false,
            waiting: 0,
        }),
        ready: Condvar::new(),
    });
    locks().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找锁。
pub fn lookup_lock(text: &str) -> Option<Arc<LockHandle>> {
    locks().lookup(parse_id(text, "锁#")?)
}

// ---------------------------------------------------------------- 原子

/// 一个可在并发单元 / 任务之间共享的 64 位原子整数。
pub struct AtomicHandle {
    id: u64,
    value: AtomicI64,
}

impl AtomicHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("原子#{}", self.id)
    }

    /// 读取当前值。
    pub fn load(&self) -> i64 {
        self.value.load(Ordering::SeqCst)
    }

    /// 写入新值。
    pub fn store(&self, value: i64) {
        self.value.store(value, Ordering::SeqCst);
    }

    /// 原子加，返回加完后的值；溢出报错。
    pub fn add(&self, delta: i64) -> Result<i64, String> {
        let mut current = self.value.load(Ordering::SeqCst);
        loop {
            let next = current
                .checked_add(delta)
                .ok_or_else(|| "原子加法溢出".to_string())?;
            match self.value.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(next),
                Err(actual) => current = actual,
            }
        }
    }

    /// 换成新值，返回旧值。
    pub fn swap(&self, value: i64) -> i64 {
        self.value.swap(value, Ordering::SeqCst)
    }

    /// 当前值等于期望值时换成新值，返回是否交换成功。
    pub fn compare_exchange(&self, expected: i64, new: i64) -> bool {
        self.value
            .compare_exchange(expected, new, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(1);
static ATOMICS: OnceLock<Registry<AtomicHandle>> = OnceLock::new();

fn atomics() -> &'static Registry<AtomicHandle> {
    ATOMICS.get_or_init(|| Registry::new("原子"))
}

/// 新建一个原子整数。
pub fn create_atomic(initial: i64) -> Result<Arc<AtomicHandle>, String> {
    let id = ATOMIC_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(AtomicHandle {
        id,
        value: AtomicI64::new(initial),
    });
    atomics().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找原子。
pub fn lookup_atomic(text: &str) -> Option<Arc<AtomicHandle>> {
    atomics().lookup(parse_id(text, "原子#")?)
}

// ---------------------------------------------------------------- 共享表

/// 一张可在并发单元 / 任务之间共享的文本表（保持插入顺序）。
pub struct TableHandle {
    id: u64,
    inner: Mutex<IndexMap<String, String>>,
}

impl TableHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("共享表#{}", self.id)
    }

    /// 写入一个键值。
    pub fn set(&self, key: String, value: String) {
        lock(&self.inner).insert(key, value);
    }

    /// 读取一个键；不存在返回 `None`。
    pub fn get(&self, key: &str) -> Option<String> {
        lock(&self.inner).get(key).cloned()
    }

    /// 删除一个键，返回是否删掉了。
    pub fn remove(&self, key: &str) -> bool {
        lock(&self.inner).shift_remove(key).is_some()
    }

    /// 当前的全部键（插入顺序）。
    pub fn keys(&self) -> Vec<String> {
        lock(&self.inner).keys().cloned().collect()
    }

    /// 读取-加-写一次完成；键不存在按 0，返回加完后的值。
    pub fn add(&self, key: &str, delta: i64) -> Result<i64, String> {
        let mut inner = lock(&self.inner);
        let current = match inner.get(key) {
            Some(text) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| format!("现有值不是整数：{}", text))?,
            None => 0,
        };
        let next = current
            .checked_add(delta)
            .ok_or_else(|| "原子加法溢出".to_string())?;
        inner.insert(key.to_string(), next.to_string());
        Ok(next)
    }
}

static TABLE_SEQ: AtomicU64 = AtomicU64::new(1);
static TABLES: OnceLock<Registry<TableHandle>> = OnceLock::new();

fn tables() -> &'static Registry<TableHandle> {
    TABLES.get_or_init(|| Registry::new("共享表"))
}

/// 新建一张共享表。
pub fn create_table() -> Result<Arc<TableHandle>, String> {
    let id = TABLE_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(TableHandle {
        id,
        inner: Mutex::new(IndexMap::new()),
    });
    tables().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找共享表。
pub fn lookup_table(text: &str) -> Option<Arc<TableHandle>> {
    tables().lookup(parse_id(text, "共享表#")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn lock_blocks_second_holder_until_release() {
        let handle = create_lock().unwrap();
        assert!(!handle.is_locked());
        assert!(handle.try_acquire());
        assert!(handle.is_locked());
        assert!(!handle.try_acquire());

        let waiter = Arc::clone(&handle);
        let worker = std::thread::spawn(move || waiter.acquire(None));
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(handle.waiters(), 1);
        handle.release().unwrap();
        assert!(worker.join().unwrap().unwrap());
        assert!(handle.is_locked());
        assert_eq!(handle.waiters(), 0);
    }

    #[test]
    fn lock_zero_timeout_only_tries_once() {
        let handle = create_lock().unwrap();
        assert!(handle.acquire(Some(Duration::ZERO)).unwrap());
        assert!(!handle.acquire(Some(Duration::ZERO)).unwrap());
        let started = Instant::now();
        assert!(!handle.acquire(Some(Duration::from_millis(30))).unwrap());
        assert!(started.elapsed() >= Duration::from_millis(25));
        handle.release().unwrap();
        assert!(!handle.is_locked());
    }

    #[test]
    fn lock_release_without_holder_errors() {
        let handle = create_lock().unwrap();
        assert_eq!(handle.release().unwrap_err(), "锁未被持有");
    }

    #[test]
    fn lock_wait_stops_when_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let handle = create_lock().unwrap();
        assert!(handle.try_acquire());
        let waiter = Arc::clone(&handle);
        let worker_flag = Arc::clone(&flag);
        let worker = std::thread::spawn(move || {
            let _scope = cancel::enter(worker_flag);
            waiter.acquire(None)
        });
        std::thread::sleep(Duration::from_millis(60));
        flag.store(true, Ordering::SeqCst);
        assert_eq!(worker.join().unwrap().unwrap_err(), "执行已取消");
        handle.release().unwrap();
    }

    #[test]
    fn atomic_operations_are_consistent() {
        let handle = create_atomic(5).unwrap();
        assert_eq!(handle.load(), 5);
        assert_eq!(handle.add(3).unwrap(), 8);
        assert_eq!(handle.swap(10), 8);
        assert_eq!(handle.load(), 10);
        assert!(handle.compare_exchange(10, 12));
        assert!(!handle.compare_exchange(10, 99));
        assert_eq!(handle.load(), 12);
        handle.store(1);
        assert_eq!(handle.load(), 1);
    }

    #[test]
    fn atomic_add_reports_overflow() {
        let handle = create_atomic(i64::MAX).unwrap();
        assert_eq!(handle.add(1).unwrap_err(), "原子加法溢出");
        assert_eq!(handle.load(), i64::MAX);
    }

    #[test]
    fn atomic_add_is_shared_between_threads() {
        let handle = create_atomic(0).unwrap();
        let mut workers = Vec::new();
        for _ in 0..4 {
            let handle = Arc::clone(&handle);
            workers.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    handle.add(1).unwrap();
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(handle.load(), 1000);
    }

    #[test]
    fn table_set_get_remove_and_keys() {
        let handle = create_table().unwrap();
        handle.set("甲".to_string(), "1".to_string());
        handle.set("乙".to_string(), "2".to_string());
        assert_eq!(handle.get("甲").as_deref(), Some("1"));
        assert_eq!(handle.keys(), vec!["甲".to_string(), "乙".to_string()]);
        assert!(handle.remove("甲"));
        assert!(!handle.remove("甲"));
        assert_eq!(handle.get("甲"), None);
    }

    #[test]
    fn table_add_is_atomic_and_reports_bad_value() {
        let handle = create_table().unwrap();
        assert_eq!(handle.add("计数", 2).unwrap(), 2);
        assert_eq!(handle.add("计数", 3).unwrap(), 5);
        assert_eq!(handle.get("计数").as_deref(), Some("5"));
        handle.set("文本".to_string(), "甲".to_string());
        assert_eq!(handle.add("文本", 1).unwrap_err(), "现有值不是整数：甲");
    }

    #[test]
    fn lookups_require_matching_handle_prefix() {
        let lock = create_lock().unwrap();
        let atomic = create_atomic(0).unwrap();
        let table = create_table().unwrap();
        assert!(lookup_lock(&lock.display()).is_some());
        assert!(lookup_atomic(&atomic.display()).is_some());
        assert!(lookup_table(&table.display()).is_some());
        assert!(lookup_lock(&atomic.display()).is_none());
        assert!(lookup_atomic(&table.display()).is_none());
        assert!(lookup_table(&lock.display()).is_none());
        assert!(lookup_lock("锁#999999").is_none());
        assert!(lookup_lock("空").is_none());
    }
}
