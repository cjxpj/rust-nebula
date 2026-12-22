//! 共享状态原语：互斥锁、原子整数、共享字典、可变列表、令牌桶限流器。

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::base::cancel;

/// 阻塞等待期间检查取消的间隔。
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// 取锁，毒化后继续用里面的数据。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 截止时间是否已经到了。
fn past(deadline: Option<Instant>) -> bool {
    matches!(deadline, Some(deadline) if Instant::now() >= deadline)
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
    inner: Mutex<LockInner>,
    ready: Condvar,
}

impl LockHandle {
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

/// 新建一把锁。
pub fn create_lock() -> Arc<LockHandle> {
    Arc::new(LockHandle {
        inner: Mutex::new(LockInner {
            locked: false,
            waiting: 0,
        }),
        ready: Condvar::new(),
    })
}

// ---------------------------------------------------------------- 原子

/// 一个可在并发单元 / 任务之间共享的 64 位原子整数。
pub struct AtomicHandle {
    value: AtomicI64,
}

impl AtomicHandle {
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

/// 新建一个原子整数。
pub fn create_atomic(initial: i64) -> Arc<AtomicHandle> {
    Arc::new(AtomicHandle {
        value: AtomicI64::new(initial),
    })
}

// ---------------------------------------------------------------- 限流器

/// 令牌桶内部状态。
struct Bucket {
    tokens: f64,
    last: Instant,
}

/// 一个可在并发单元 / 任务之间共享的令牌桶限流器。
pub struct LimiterHandle {
    rate: f64,
    capacity: f64,
    state: Mutex<Bucket>,
}

impl LimiterHandle {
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

/// 新建一个令牌桶：`rate` 为每秒补充的令牌数，`capacity` 为桶容量。
pub fn create_limiter(rate: f64, capacity: f64) -> Result<Arc<LimiterHandle>, String> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err("限流器速率必须是大于 0 的有限数".to_string());
    }
    if !capacity.is_finite() || capacity < 1.0 {
        return Err("限流器容量必须大于等于 1".to_string());
    }
    Ok(Arc::new(LimiterHandle {
        rate,
        capacity,
        state: Mutex::new(Bucket {
            tokens: capacity,
            last: Instant::now(),
        }),
    }))
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn lock_blocks_second_holder_until_release() {
        let handle = create_lock();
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
        let handle = create_lock();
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
        let handle = create_lock();
        assert_eq!(handle.release().unwrap_err(), "锁未被持有");
    }

    #[test]
    fn lock_wait_stops_when_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let handle = create_lock();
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
        let handle = create_atomic(5);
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
        let handle = create_atomic(i64::MAX);
        assert_eq!(handle.add(1).unwrap_err(), "原子加法溢出");
        assert_eq!(handle.load(), i64::MAX);
    }

    #[test]
    fn atomic_add_is_shared_between_threads() {
        let handle = create_atomic(0);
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
    }
}
