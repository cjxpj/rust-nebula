//! 结构化并发登记簿：并发块结束时自动等待块内启动的任务。
//!
//! 线程局部栈记录当前执行线程所在的并发块；`并发:` 块在池工作线程里进入
//! 自己的 [Nursery]，任务句柄创建时通过 [register] 登记到最近的登记簿。
//! 块结束（正常或取消）时取出登记簿里的全部句柄，逐个等待或取消。
//!
//! 嵌套并发块各自登记，内层结束时只等待内层任务；任务体内部再启动的任务
//! 由该任务自行等待（任务体运行在独立线程，不继承父线程的登记簿栈）。
//!
//! 整行异步 #: 没有任务句柄，用 [Nursery::register_job] 登记一个只负责完成通知
//! 和取消标记的轻量作业；块结束时同样等待，但不把其失败并入汇总。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::task::TaskHandle;

/// 无句柄异步作业的完成通知与取消标记。
pub struct Job {
    cancel: Arc<AtomicBool>,
    done: Mutex<bool>,
    cv: Condvar,
}

impl Job {
    fn new(cancel: Arc<AtomicBool>) -> Job {
        Job {
            cancel,
            done: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    /// 请求作业协作取消；作业体通过取消令牌轮询。
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 阻塞等待至完成或超时；返回是否已完成。
    pub fn wait(&self, timeout_ms: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            done = self
                .cv
                .wait_timeout(done, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    fn finish(&self) {
        let mut done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        drop(done);
        self.cv.notify_all();
    }
}

/// 作业完成守卫：无论正常返回还是 panic 都唤醒等待者。
pub struct JobGuard {
    job: Option<Arc<Job>>,
}

impl JobGuard {
    pub fn new(job: Arc<Job>) -> JobGuard {
        JobGuard { job: Some(job) }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.finish();
        }
    }
}

thread_local! {
    static STACK: std::cell::RefCell<Vec<Arc<Nursery>>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

/// 一个并发块内启动的任务集合。
#[derive(Default)]
pub struct Nursery {
    tasks: Mutex<Vec<Arc<TaskHandle>>>,
    jobs: Mutex<Vec<Arc<Job>>>,
    cancelled: AtomicBool,
}

impl Nursery {
    pub fn new() -> Arc<Nursery> {
        Arc::new(Nursery::default())
    }

    /// 登记一个任务句柄；块结束前句柄由登记簿保活。
    pub fn register(&self, handle: &Arc<TaskHandle>) {
        // 先入册再读取消标记：若 cancel 已置标记，则本次登记补发取消；
        // 若 cancel 在入册后置标记，它会在加锁遍历时看到本任务。
        let cancelled = {
            let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            tasks.push(Arc::clone(handle));
            self.cancelled.load(Ordering::Relaxed)
        };
        if cancelled {
            handle.request_cancel();
        }
    }

    /// 登记一个无句柄异步作业，返回其完成/取消入口。
    pub fn register_job(&self, cancel: Arc<AtomicBool>) -> Arc<Job> {
        let job = Arc::new(Job::new(cancel));
        let cancelled = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.push(Arc::clone(&job));
            self.cancelled.load(Ordering::Relaxed)
        };
        if cancelled {
            job.request_cancel();
        }
        job
    }

    /// 取出全部句柄（清空登记簿）。
    pub fn take(&self) -> Vec<Arc<TaskHandle>> {
        std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// 取出全部无句柄作业（清空相应登记）。
    pub fn take_jobs(&self) -> Vec<Arc<Job>> {
        std::mem::take(&mut *self.jobs.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// 当前登记的任务与作业总数。
    pub fn len(&self) -> usize {
        self.tasks.lock().unwrap().len() + self.jobs.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 标记取消并请求取消全部已登记任务与作业。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        let handles: Vec<_> = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for handle in handles {
            handle.request_cancel();
        }
        let jobs: Vec<_> = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for job in jobs {
            job.request_cancel();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// 进入登记簿；离开作用域时自动弹栈。
pub struct NurseryGuard {
    _private: (),
}

impl Drop for NurseryGuard {
    fn drop(&mut self) {
        STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

/// 把登记簿压入当前线程栈。
pub fn enter(nursery: Arc<Nursery>) -> NurseryGuard {
    STACK.with(|stack| stack.borrow_mut().push(nursery));
    NurseryGuard { _private: () }
}

/// 当前线程最近进入的登记簿。
pub fn current() -> Option<Arc<Nursery>> {
    STACK.with(|stack| stack.borrow().last().cloned())
}

/// 把任务句柄登记到当前线程的登记簿；没有并发块时是空操作。
pub fn register(handle: &Arc<TaskHandle>) {
    if let Some(nursery) = current() {
        nursery.register(handle);
    }
}

/// 取消当前并发块内的全部任务；没有并发块时是空操作。
pub fn cancel_current() {
    if let Some(nursery) = current() {
        nursery.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_nurseries_are_scoped() {
        assert!(current().is_none());
        let outer = Nursery::new();
        let inner = Nursery::new();
        {
            let _outer = enter(outer.clone());
            assert!(Arc::ptr_eq(&current().unwrap(), &outer));
            {
                let _inner = enter(inner.clone());
                assert!(Arc::ptr_eq(&current().unwrap(), &inner));
            }
            assert!(Arc::ptr_eq(&current().unwrap(), &outer));
        }
        assert!(current().is_none());
    }

    #[test]
    fn cancel_marks_nursery() {
        let nursery = Nursery::new();
        assert!(!nursery.cancelled());
        nursery.cancel();
        assert!(nursery.cancelled());
    }

    #[test]
    fn job_wait_finishes_and_cancel_sets_token() {
        let nursery = Nursery::new();
        let token = Arc::new(AtomicBool::new(false));
        let job = nursery.register_job(token.clone());
        assert!(!job.wait(0));
        {
            let _done = JobGuard::new(job.clone());
        }
        assert!(job.wait(0));
        nursery.cancel();
        assert!(token.load(Ordering::SeqCst));
    }
}