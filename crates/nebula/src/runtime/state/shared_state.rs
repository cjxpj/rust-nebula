//! 共享状态原语：互斥锁、原子整数、共享字典、可变列表、令牌桶限流器。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::base::cancel;
use crate::runtime::core::value::Value;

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

// ---------------------------------------------------------------- 字典

/// 一个可在并发单元 / 任务之间共享的字符串键映射。
///
/// 与 `$db_写$` 的区别：只在进程内存、不做序列化，读写都是 O(1)；
/// 与 `$临时写$` 的区别：键值对整体加锁，支持按表隔离和原子计数。
pub struct DictHandle {
    id: u64,
    entries: Mutex<IndexMap<String, Value>>,
}

impl DictHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("字典#{}", self.id)
    }

    /// 读一个键；不存在返回 `None`。
    pub fn get(&self, key: &str) -> Option<Value> {
        lock(&self.entries).get(key).cloned()
    }

    /// 写入一个键，返回旧值（不存在时 `None`）。
    pub fn set(&self, key: String, value: Value) -> Option<Value> {
        lock(&self.entries).insert(key, value)
    }

    /// 删除一个键，返回是否删掉。
    pub fn remove(&self, key: &str) -> bool {
        lock(&self.entries).shift_remove(key).is_some()
    }

    /// 键是否存在。
    pub fn contains(&self, key: &str) -> bool {
        lock(&self.entries).contains_key(key)
    }

    /// 全部键，按插入顺序。
    pub fn keys(&self) -> Vec<String> {
        lock(&self.entries).keys().cloned().collect()
    }

    /// 键值对快照，按插入顺序。
    pub fn snapshot(&self) -> IndexMap<String, Value> {
        lock(&self.entries).clone()
    }

    /// 键数量。
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 清空。
    pub fn clear(&self) {
        lock(&self.entries).clear();
    }

    /// 原子加：键不存在按 0 起算，返回加完后的值；非整数或溢出报错。
    pub fn add(&self, key: &str, delta: i64) -> Result<i64, String> {
        let mut entries = lock(&self.entries);
        let current = match entries.get(key) {
            None => 0,
            Some(Value::Int(n)) => *n,
            Some(Value::Float(f)) => *f as i64,
            Some(Value::Str(text)) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| format!("字典键 {key} 不是整数"))?,
            Some(_) => return Err(format!("字典键 {key} 不是整数")),
        };
        let next = current
            .checked_add(delta)
            .ok_or_else(|| "字典原子加溢出".to_string())?;
        entries.insert(key.to_string(), Value::Int(next));
        Ok(next)
    }
}

static DICT_SEQ: AtomicU64 = AtomicU64::new(1);
static DICTS: OnceLock<Registry<DictHandle>> = OnceLock::new();

fn dicts() -> &'static Registry<DictHandle> {
    DICTS.get_or_init(|| Registry::new("字典"))
}

/// 新建一个空字典。
pub fn create_dict() -> Result<Arc<DictHandle>, String> {
    let id = DICT_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(DictHandle {
        id,
        entries: Mutex::new(IndexMap::new()),
    });
    dicts().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找字典。
pub fn lookup_dict(text: &str) -> Option<Arc<DictHandle>> {
    dicts().lookup(parse_id(text, "字典#")?)
}

// ---------------------------------------------------------------- 列表

/// 单个列表创建时允许预分配的最大容量。
pub const MAX_LIST_CAPACITY: usize = 1_000_000;

/// 一个可在并发单元 / 任务之间共享的顺序容器。
///
/// 创建时按容量预分配，追加是 O(1) 摊还；元素按 `Value` 原样保存，
/// `列表完成` 时才整体序列化成 JSON，避免 `+:` 每次追加都重新解析 / 序列化。
pub struct ListHandle {
    id: u64,
    items: Mutex<Vec<Value>>,
}

impl ListHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("列表#{}", self.id)
    }

    /// 追加一批元素，返回追加后的长度。
    pub fn extend(&self, values: Vec<Value>) -> usize {
        let mut items = lock(&self.items);
        items.extend(values);
        items.len()
    }

    /// 读一个元素，支持负索引（-1 为最后一个）；越界报错。
    pub fn get(&self, index: i64) -> Result<Value, String> {
        let items = lock(&self.items);
        let len = items.len() as i64;
        let idx = if index < 0 { len + index } else { index };
        if idx < 0 || idx >= len {
            return Err(format!("列表取：索引越界：{index}（长度 {len}）"));
        }
        Ok(items[idx as usize].clone())
    }

    /// 元素个数。
    pub fn len(&self) -> usize {
        lock(&self.items).len()
    }

    /// 元素快照，按追加顺序。
    pub fn snapshot(&self) -> Vec<Value> {
        lock(&self.items).clone()
    }
}

static LIST_SEQ: AtomicU64 = AtomicU64::new(1);
static LISTS: OnceLock<Registry<ListHandle>> = OnceLock::new();

fn lists() -> &'static Registry<ListHandle> {
    LISTS.get_or_init(|| Registry::new("列表"))
}

/// 新建一个空列表，按容量预分配。
pub fn create_list(capacity: usize) -> Result<Arc<ListHandle>, String> {
    if capacity > MAX_LIST_CAPACITY {
        return Err(format!("容量需要 0 到 {MAX_LIST_CAPACITY} 之间的整数"));
    }
    let bytes = capacity
        .checked_mul(std::mem::size_of::<Value>())
        .ok_or_else(|| "单次分配超限：列表容量过大".to_string())?;
    crate::security::limits::check(bytes, "列表容量")?;
    let id = LIST_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(ListHandle {
        id,
        items: Mutex::new(Vec::with_capacity(capacity)),
    });
    lists().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找列表。
pub fn lookup_list(text: &str) -> Option<Arc<ListHandle>> {
    lists().lookup(parse_id(text, "列表#")?)
}

// ---------------------------------------------------------------- 限流器

/// 令牌桶内部状态。
struct Bucket {
    tokens: f64,
    last: Instant,
}

/// 一个可在并发单元 / 任务之间共享的令牌桶限流器。
pub struct LimiterHandle {
    id: u64,
    rate: f64,
    capacity: f64,
    state: Mutex<Bucket>,
}

impl LimiterHandle {
    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("限流器#{}", self.id)
    }

    /// 补充令牌后取走 `n` 个；取不到返回 `false`。
    pub fn take(&self, n: f64) -> bool {
        let mut bucket = lock(&self.state);
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.last = now;
        let refilled = elapsed * self.rate;
        if refilled > 0.0 {
            bucket.tokens = (bucket.tokens + refilled).min(self.capacity);
        }
        if bucket.tokens + f64::EPSILON < n {
            return false;
        }
        bucket.tokens -= n;
        true
    }

    /// 当前剩余令牌、容量、速率。
    pub fn snapshot(&self) -> (f64, f64, f64) {
        let bucket = lock(&self.state);
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        let tokens = (bucket.tokens + elapsed * self.rate).min(self.capacity);
        (tokens, self.capacity, self.rate)
    }
}

static LIMITER_SEQ: AtomicU64 = AtomicU64::new(1);
static LIMITERS: OnceLock<Registry<LimiterHandle>> = OnceLock::new();

fn limiters() -> &'static Registry<LimiterHandle> {
    LIMITERS.get_or_init(|| Registry::new("限流器"))
}

/// 新建一个令牌桶：`rate` 为每秒补充的令牌数，`capacity` 为桶容量。
pub fn create_limiter(rate: f64, capacity: f64) -> Result<Arc<LimiterHandle>, String> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err("限流器速率必须是大于 0 的有限数".to_string());
    }
    if !capacity.is_finite() || capacity < 1.0 {
        return Err("限流器容量必须大于等于 1".to_string());
    }
    let id = LIMITER_SEQ.fetch_add(1, Ordering::SeqCst);
    let handle = Arc::new(LimiterHandle {
        id,
        rate,
        capacity,
        state: Mutex::new(Bucket {
            tokens: capacity,
            last: Instant::now(),
        }),
    });
    limiters().register(id, &handle)?;
    Ok(handle)
}

/// 按文本句柄找限流器。
pub fn lookup_limiter(text: &str) -> Option<Arc<LimiterHandle>> {
    limiters().lookup(parse_id(text, "限流器#")?)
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
    fn lookups_require_matching_handle_prefix() {
        let lock = create_lock().unwrap();
        let atomic = create_atomic(0).unwrap();
        assert!(lookup_lock(&lock.display()).is_some());
        assert!(lookup_atomic(&atomic.display()).is_some());
        assert!(lookup_lock(&atomic.display()).is_none());
        assert!(lookup_atomic(&lock.display()).is_none());
        assert!(lookup_lock("锁#999999").is_none());
        assert!(lookup_lock("空").is_none());
    }

    #[test]
    fn dict_roundtrip_and_order() {
        let dict = create_dict().unwrap();
        assert!(dict.is_empty());
        assert!(dict.set("甲".to_string(), Value::Int(1)).is_none());
        assert!(dict
            .set("乙".to_string(), Value::Str("二".into()))
            .is_none());
        assert_eq!(dict.len(), 2);
        assert!(matches!(dict.get("甲"), Some(Value::Int(1))));
        assert!(dict.contains("乙"));
        assert_eq!(dict.keys(), vec!["甲".to_string(), "乙".to_string()]);
        assert_eq!(
            dict.snapshot().keys().cloned().collect::<Vec<_>>(),
            vec!["甲".to_string(), "乙".to_string()]
        );
        assert!(dict.remove("甲"));
        assert!(!dict.remove("甲"));
        assert_eq!(dict.len(), 1);
        dict.clear();
        assert!(dict.is_empty());
    }

    #[test]
    fn dict_add_is_shared_between_threads() {
        let dict = create_dict().unwrap();
        let mut workers = Vec::new();
        for _ in 0..4 {
            let dict = Arc::clone(&dict);
            workers.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    dict.add("计数", 1).unwrap();
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(matches!(dict.get("计数"), Some(Value::Int(1000))));    }

    #[test]
    fn dict_add_rejects_non_integer_and_overflow() {
        let dict = create_dict().unwrap();
        dict.set("文本".to_string(), Value::Str("abc".into()));
        assert_eq!(
            dict.add("文本", 1).unwrap_err(),
            "字典键 文本 不是整数"
        );
        dict.set("满".to_string(), Value::Int(i64::MAX));
        assert_eq!(dict.add("满", 1).unwrap_err(), "字典原子加溢出");
        assert!(matches!(dict.get("满"), Some(Value::Int(n)) if n == i64::MAX));
    }

    #[test]
    fn limiter_bursts_then_refills() {
        let limiter = create_limiter(100.0, 2.0).unwrap();
        assert!(limiter.take(1.0));
        assert!(limiter.take(1.0));
        assert!(!limiter.take(1.0));
        std::thread::sleep(Duration::from_millis(40));
        assert!(limiter.take(1.0));
        let (left, capacity, rate) = limiter.snapshot();
        assert!(left <= 1.1, "{left}");
        assert_eq!(capacity, 2.0);
        assert_eq!(rate, 100.0);
    }

    #[test]
    fn limiter_validates_arguments() {
        assert!(create_limiter(0.0, 1.0).is_err());
        assert!(create_limiter(-1.0, 1.0).is_err());
        assert!(create_limiter(f64::NAN, 1.0).is_err());
        assert!(create_limiter(1.0, 0.5).is_err());
        let limiter = create_limiter(1.0, 1.0).unwrap();
        assert!(lookup_limiter(&limiter.display()).is_some());
        assert!(lookup_dict(&limiter.display()).is_none());
    }

    #[test]
    fn list_roundtrip_and_negative_index() {
        let list = create_list(4).unwrap();
        assert_eq!(list.len(), 0);
        assert_eq!(list.extend(vec![Value::Int(1), Value::Str("二".into())]), 2);
        assert!(matches!(list.get(0), Ok(Value::Int(1))));
        assert!(matches!(list.get(-1), Ok(Value::Str(text)) if text == "二"));
        assert_eq!(list.get(2).unwrap_err(), "列表取：索引越界：2（长度 2）");
        assert_eq!(list.get(-3).unwrap_err(), "列表取：索引越界：-3（长度 2）");
        assert_eq!(list.snapshot().len(), 2);
    }

    #[test]
    fn list_capacity_is_bounded() {
        assert!(create_list(MAX_LIST_CAPACITY + 1).is_err());
        let list = create_list(0).unwrap();
        assert!(lookup_list(&list.display()).is_some());
        assert!(lookup_dict(&list.display()).is_none());
    }

    #[test]
    fn list_appends_are_shared_between_threads() {
        let list = create_list(0).unwrap();
        let mut workers = Vec::new();
        for _ in 0..4 {
            let list = Arc::clone(&list);
            workers.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    list.extend(vec![Value::Int(1)]);
                }
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(list.len(), 1000);
    }
}
