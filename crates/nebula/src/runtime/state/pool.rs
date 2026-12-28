//! 有界线程池：`#:` 异步语句与任务对象共用。

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send + 'static>;

thread_local! {
    /// 当前线程是否正在执行池任务；用于识别「池内再提交」并走逃生线程。
    static IN_POOL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct State {
    queue: VecDeque<Job>,
    shutdown: bool,
    live: usize,
    idle: usize,
}

/// 池的即时统计，供测试与诊断使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStats {
    /// 请求的工作线程数（线程创建失败时可能略小）。
    pub workers: usize,
    /// 队列容量。
    pub queue_capacity: usize,
    /// 当前排队任务数。
    pub queued: usize,
    /// 当前空闲工作线程数。
    pub idle: usize,
    /// 已执行完成的任务数。
    pub completed: u64,
    /// 因队列满被拒绝的提交数。
    pub rejected: u64,
    /// 因池内自提交而额外开出的逃生线程数。
    pub escaped: u64,
}

/// 可调工作线程数 + 有界队列的线程池。
pub struct Pool {
    workers: AtomicUsize,
    queue_cap: AtomicUsize,
    state: Mutex<State>,
    work: Condvar,
    idle: Condvar,
    completed: AtomicU64,
    rejected: AtomicU64,
    escaped: AtomicU64,
    joins: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Pool {
    /// 创建线程池并立刻启动工作线程；`queue_cap` 为 0 时按 1 处理。
    pub fn new(workers: usize, queue_cap: usize) -> Arc<Pool> {
        let workers = workers.max(1);
        let pool = Arc::new(Pool {
            workers: AtomicUsize::new(workers),
            queue_cap: AtomicUsize::new(queue_cap.max(1)),
            state: Mutex::new(State {
                queue: VecDeque::new(),
                shutdown: false,
                live: 0,
                idle: 0,
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
            completed: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            escaped: AtomicU64::new(0),
            joins: Mutex::new(Vec::new()),
        });
        for i in 0..workers {
            pool.spawn_worker(i);
        }
        pool
    }

    /// 启动一个工作线程并记入 `live`；失败返回 false。
    fn spawn_worker(self: &Arc<Self>, index: usize) -> bool {
        {
            let mut st = self.state.lock().unwrap();
            if st.shutdown {
                return false;
            }
            st.live += 1;
        }
        let me = Arc::clone(self);
        match std::thread::Builder::new()
            .name(format!("nebula-pool-{index}"))
            .spawn(move || worker_loop(me))
        {
            Ok(handle) => {
                self.joins.lock().unwrap().push(handle);
                true
            }
            Err(_) => {
                let mut st = self.state.lock().unwrap();
                st.live -= 1;
                false
            }
        }
    }

    /// 运行期调整工作线程数与队列容量：扩容立即补线程，缩容的空闲线程自行退出。
    pub fn set_capacity(self: &Arc<Self>, workers: usize, queue_cap: usize) {
        let workers = workers.max(1);
        let queue_cap = queue_cap.max(1);
        let old = self.workers.swap(workers, Ordering::Relaxed);
        self.queue_cap.store(queue_cap, Ordering::Relaxed);
        if workers > old {
            let live = self.state.lock().unwrap().live;
            for i in live..workers {
                if !self.spawn_worker(i) {
                    break;
                }
            }
        }
        self.work.notify_all();
    }

    /// 工作线程数（创建成功的工作线程可能少于请求值）。
    pub fn workers(&self) -> usize {
        self.workers.load(Ordering::Relaxed)
    }

    /// 队列容量。
    pub fn queue_capacity(&self) -> usize {
        self.queue_cap.load(Ordering::Relaxed)
    }

    /// 提交一个任务；池已关闭或队列已满时返回以「并发上限」开头的错误。
    ///
    /// 在池任务内部提交且此刻没有空闲工作线程时，改为开逃生线程执行，
    /// 保证池内嵌套提交不会自己等自己。
    pub fn submit<F>(&self, job: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        self.submit_boxed(Box::new(job))
    }

    /// 同 [Pool::submit]，接收已装箱的任务。
    pub fn submit_boxed(&self, job: Job) -> Result<(), String> {
        let mut job = Some(job);
        let st = self.state.lock().unwrap();
        if st.shutdown {
            return Err("并发上限：线程池已关闭".to_string());
        }
        let in_pool = IN_POOL.with(|v| v.get());
        if in_pool && st.idle == 0 {
            drop(st);
            return self.spawn_escape(job.take().unwrap());
        }
        let queue_cap = self.queue_capacity();
        if st.queue.len() >= queue_cap {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(format!(
                "并发上限：线程池队列已满（上限 {}），请稍后重试",
                queue_cap
            ));
        }
        {
            let mut st = st;
            st.queue.push_back(job.take().unwrap());
        }
        self.work.notify_one();
        Ok(())
    }

    /// 当前统计快照。
    pub fn stats(&self) -> PoolStats {
        let st = self.state.lock().unwrap();
        PoolStats {
            workers: self.workers(),
            queue_capacity: self.queue_capacity(),
            queued: st.queue.len(),
            idle: st.idle,
            completed: self.completed.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
            escaped: self.escaped.load(Ordering::Relaxed),
        }
    }

    /// 关闭池：停止收活，把已入队任务跑完，等待工作线程退出。
    ///
    /// 返回 false 表示超时（仍有工作线程没退出）；池内线程调用时只置关闭标志，
    /// 不等待自己，直接返回 true。
    pub fn shutdown(&self, timeout: Duration) -> bool {
        {
            let mut st = self.state.lock().unwrap();
            st.shutdown = true;
            self.work.notify_all();
        }
        if IN_POOL.with(|v| v.get()) {
            return true;
        }
        let deadline = Instant::now() + timeout;
        {
            let mut st = self.state.lock().unwrap();
            while st.live > 0 {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let (guard, wait) = self.idle.wait_timeout(st, deadline - now).unwrap();
                st = guard;
                if wait.timed_out() && st.live > 0 {
                    return false;
                }
            }
        }
        let mut joins = self.joins.lock().unwrap();
        for handle in joins.drain(..) {
            let _ = handle.join();
        }
        true
    }

    fn spawn_escape(&self, job: Job) -> Result<(), String> {
        let Some(slot) = crate::runtime::state::task::reserve_thread() else {
            return Err(format!(
                "并发上限：任务线程已达上限（{}）",
                crate::host::settings::max_async_threads()
            ));
        };
        let result = std::thread::Builder::new()
            .name("nebula-pool-escape".to_string())
            .spawn(move || {
                let _slot = slot;
                IN_POOL.with(|v| v.set(true));
                run_job(job);
            });
        match result {
            Ok(_) => {
                self.escaped.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => Err(format!("并发上限：线程池扩容失败：{e}")),
        }
    }
}

fn worker_loop(pool: Arc<Pool>) {
    loop {
        let job = {
            let mut st = pool.state.lock().unwrap();
            st.idle += 1;
            while st.queue.is_empty() && !st.shutdown && st.live <= pool.workers() {
                st = pool.work.wait(st).unwrap();
            }
            st.idle -= 1;
            if st.queue.is_empty() && !st.shutdown && st.live > pool.workers() {
                // 上限调低：多余的空闲工作线程退出。
                st.live -= 1;
                pool.idle.notify_all();
                return;
            }
            match st.queue.pop_front() {
                Some(job) => job,
                None => {
                    // 已关闭且没有排队任务：本工作线程退出。
                    st.live -= 1;
                    pool.idle.notify_all();
                    return;
                }
            }
        };
        run_job(job);
        pool.completed.fetch_add(1, Ordering::Relaxed);
    }
}

fn run_job(job: Job) {
    let _ = catch_unwind(AssertUnwindSafe(job));
}

static GLOBAL: OnceLock<Arc<Pool>> = OnceLock::new();

/// 默认工作线程数：`min(CPU, settings::POOL_MAX_WORKERS)`，至少 1。
pub fn default_workers() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    cpus.min(crate::host::settings::pool_max_workers()).max(1)
}

/// 进程级共享池；首次访问时创建。
pub fn global() -> &'static Arc<Pool> {
    GLOBAL.get_or_init(|| Pool::new(default_workers(), crate::host::settings::pool_queue_capacity()))
}

/// 全局变量 `POOL_MAX_WORKERS` / `POOL_QUEUE_CAPACITY` 修改后立即调整已创建的全局池。
pub fn refresh_global_from_settings() {
    if let Some(pool) = GLOBAL.get() {
        pool.set_capacity(
            default_workers(),
            crate::host::settings::pool_queue_capacity(),
        );
    }
}

/// 向全局池提交任务。
pub fn submit_global<F>(job: F) -> Result<(), String>
where
    F: FnOnce() + Send + 'static,
{
    global().submit(job)
}

/// 全局池统计。
pub fn stats() -> PoolStats {
    global().stats()
}

/// 关闭全局池（未创建时视为已关闭）。
pub fn shutdown_global(timeout: Duration) -> bool {
    match GLOBAL.get() {
        Some(pool) => pool.shutdown(timeout),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn reuses_workers_and_counts_completed() {
        let pool = Pool::new(2, 8);
        let (tx, rx) = mpsc::channel();
        for i in 0..6 {
            let tx = tx.clone();
            pool.submit(move || {
                tx.send(i).unwrap();
            })
            .unwrap();
        }
        drop(tx);
        let mut seen: Vec<i32> = rx.iter().collect();
        seen.sort();
        assert_eq!(seen, vec![0, 1, 2, 3, 4, 5]);
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.stats().completed < 6 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stats = pool.stats();
        assert_eq!(stats.workers, 2);
        assert!(stats.completed >= 6, "completed={}", stats.completed);
        assert!(pool.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn set_capacity_resizes_workers_and_queue() {
        let pool = Pool::new(2, 8);
        pool.set_capacity(3, 4);
        assert_eq!(pool.workers(), 3);
        assert_eq!(pool.queue_capacity(), 4);
        pool.set_capacity(1, 2);
        assert_eq!(pool.workers(), 1);
        assert_eq!(pool.queue_capacity(), 2);
        // 缩容后多余的工作线程在空闲时自行退出，后续任务仍可正常执行。
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.state.lock().unwrap().live > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(pool.state.lock().unwrap().live, 1);
        let (tx, rx) = mpsc::channel();
        pool.submit(move || {
            let _ = tx.send(1);
        })
        .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        assert!(pool.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn rejects_when_queue_is_full() {
        let pool = Pool::new(1, 1);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started_rx) = mpsc::channel();
        let g = gate.clone();
        pool.submit(move || {
            let _ = started_tx.send(());
            let mut open = g.0.lock().unwrap();
            while !*open {
                open = g.1.wait(open).unwrap();
            }
        })
        .unwrap();
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("工作线程应开始执行");
        // 第二个任务占满队列。
        pool.submit(|| {}).unwrap();
        let err = pool.submit(|| {}).unwrap_err();
        assert!(err.starts_with("并发上限"), "{err}");
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        assert!(pool.shutdown(Duration::from_secs(2)));
        assert!(pool.stats().rejected >= 1);
    }
}
