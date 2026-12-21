//! 通道：在同一进程内传递文本的消息队列。

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::base::cancel;

/// 单个通道允许的最大容量。
pub const MAX_CAPACITY: usize = 1_000_000;

/// 等待期间检查取消的间隔。
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// 取锁，毒化后继续用里面的数据。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 通道内部状态。
struct Inner {
    queue: VecDeque<String>,
    /// 0 表示无界。
    capacity: usize,
    closed: bool,
}

impl Inner {
    fn full(&self) -> bool {
        self.capacity != 0 && self.queue.len() >= self.capacity
    }
}

/// 一条先进先出的文本通道。
pub struct Channel {
    inner: Mutex<Inner>,
    ready: Condvar,
}

/// 条件变量被唤醒的原因。
enum Woke {
    /// 状态可能有变化，回去再查一遍。
    Ready,
    /// 等到了截止时间。
    TimedOut,
}

impl Channel {
    /// 新建一条通道；容量 0 表示无界。
    fn new(capacity: usize) -> Arc<Channel> {
        Arc::new(Channel {
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                capacity,
                closed: false,
            }),
            ready: Condvar::new(),
        })
    }

    /// 队列里当前有多少条消息。
    pub fn len(&self) -> usize {
        lock(&self.inner).queue.len()
    }

    /// 队列是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 通道是否已经关闭。
    pub fn is_closed(&self) -> bool {
        lock(&self.inner).closed
    }

    /// 关闭通道，唤醒所有等待者；队列里剩下的消息仍然可以取走。
    pub fn close(&self) {
        lock(&self.inner).closed = true;
        self.ready.notify_all();
    }

    /// 试着放一条消息进去，只有放得进才返回 `true`。
    pub fn try_send(&self, message: String) -> Result<bool, String> {
        let mut inner = lock(&self.inner);
        if inner.closed {
            return Err("通道已关闭".to_string());
        }
        if inner.full() {
            return Ok(false);
        }
        inner.queue.push_back(message);
        drop(inner);
        self.ready.notify_all();
        Ok(true)
    }

    /// 试着取一条消息；关闭且为空返回 `None`。
    pub fn try_recv(&self) -> Result<Option<String>, String> {
        let mut inner = lock(&self.inner);
        if let Some(message) = inner.queue.pop_front() {
            drop(inner);
            self.ready.notify_all();
            return Ok(Some(message));
        }
        Ok(None)
    }

    /// 阻塞地放一条消息，`None` 表示一直等。
    pub fn send(&self, message: String, timeout: Option<Duration>) -> Result<(), String> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut inner = lock(&self.inner);
        loop {
            if inner.closed {
                return Err("通道已关闭".to_string());
            }
            if !inner.full() {
                inner.queue.push_back(message);
                drop(inner);
                self.ready.notify_all();
                return Ok(());
            }
            if past(deadline) {
                return Err(send_timeout(timeout));
            }
            let (guard, woke) = self.wait(inner, deadline)?;
            inner = guard;
            if let Woke::TimedOut = woke {
                return Err(send_timeout(timeout));
            }
        }
    }

    /// 阻塞地取一条消息，`None` 表示一直等；关闭且为空返回 `None`。
    pub fn recv(&self, timeout: Option<Duration>) -> Result<Option<String>, String> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut inner = lock(&self.inner);
        loop {
            if let Some(message) = inner.queue.pop_front() {
                drop(inner);
                self.ready.notify_all();
                return Ok(Some(message));
            }
            if inner.closed {
                return Ok(None);
            }
            if past(deadline) {
                return Err(recv_timeout(timeout));
            }
            let (guard, woke) = self.wait(inner, deadline)?;
            inner = guard;
            if let Woke::TimedOut = woke {
                return Err(recv_timeout(timeout));
            }
        }
    }

    /// 等一次唤醒，最长 `CANCEL_POLL`，顺便响应取消；把锁交回来。
    fn wait<'a>(
        &self,
        inner: MutexGuard<'a, Inner>,
        deadline: Option<Instant>,
    ) -> Result<(MutexGuard<'a, Inner>, Woke), String> {
        if cancel::is_cancelled() {
            return Err("执行已取消".to_string());
        }
        let now = Instant::now();
        let mut slice = CANCEL_POLL;
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(now);
            if left < slice {
                slice = left;
            }
        }
        let (guard, _) = self
            .ready
            .wait_timeout(inner, slice)
            .unwrap_or_else(|e| e.into_inner());
        if cancel::is_cancelled() {
            return Err("执行已取消".to_string());
        }
        if past(deadline) {
            return Ok((guard, Woke::TimedOut));
        }
        Ok((guard, Woke::Ready))
    }
}

/// 截止时间是否已经到了。
fn past(deadline: Option<Instant>) -> bool {
    matches!(deadline, Some(deadline) if Instant::now() >= deadline)
}

/// 调用方给的超时毫秒数（内部用）。
fn timeout_ms(timeout: Option<Duration>) -> i64 {
    match timeout {
        Some(timeout) => timeout.as_millis() as i64,
        None => 0,
    }
}

fn send_timeout(timeout: Option<Duration>) -> String {
    format!("超时：通道发送超过 {} ms", timeout_ms(timeout))
}

fn recv_timeout(timeout: Option<Duration>) -> String {
    format!("超时：通道接收超过 {} ms", timeout_ms(timeout))
}

/// 新建一条通道。
pub fn create(capacity: usize) -> Arc<Channel> {
    Channel::new(capacity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn new_channel_starts_empty() {
        let channel = create(4);
        assert_eq!(channel.len(), 0);
        assert!(channel.is_empty());
        assert!(!channel.is_closed());
    }

    #[test]
    fn messages_come_out_in_order() {
        let channel = create(4);
        channel.try_send("甲".to_string()).expect("发送失败");
        channel.try_send("乙".to_string()).expect("发送失败");
        assert_eq!(channel.len(), 2);
        assert_eq!(channel.try_recv().unwrap().as_deref(), Some("甲"));
        assert_eq!(channel.try_recv().unwrap().as_deref(), Some("乙"));
        assert_eq!(channel.try_recv().unwrap(), None);
    }

    #[test]
    fn zero_capacity_is_unbounded() {
        let channel = create(0);
        for i in 0..100 {
            assert_eq!(channel.try_send(i.to_string()).unwrap(), true);
        }
        assert_eq!(channel.len(), 100);
    }

    #[test]
    fn full_channel_rejects_try_send() {
        let channel = create(1);
        assert_eq!(channel.try_send("甲".to_string()).unwrap(), true);
        assert_eq!(channel.try_send("乙".to_string()).unwrap(), false);
        assert_eq!(channel.len(), 1);
    }

    #[test]
    fn send_wakes_up_when_reader_takes_message() {
        let channel = create(1);
        channel.try_send("甲".to_string()).unwrap();
        let sender = Arc::clone(&channel);
        let worker = std::thread::spawn(move || sender.send("乙".to_string(), None));
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(channel.recv(None).unwrap().as_deref(), Some("甲"));
        assert!(worker.join().unwrap().is_ok());
        assert_eq!(channel.recv(None).unwrap().as_deref(), Some("乙"));
    }

    #[test]
    fn recv_wakes_up_on_send() {
        let channel = create(1);
        let receiver = Arc::clone(&channel);
        let worker = std::thread::spawn(move || receiver.recv(None));
        std::thread::sleep(Duration::from_millis(40));
        channel.try_send("甲".to_string()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap().as_deref(), Some("甲"));
    }

    #[test]
    fn recv_reports_timeout() {
        let channel = create(1);
        let error = channel
            .recv(Some(Duration::from_millis(20)))
            .expect_err("应当超时");
        assert_eq!(error, "超时：通道接收超过 20 ms");
    }

    #[test]
    fn send_reports_timeout() {
        let channel = create(1);
        channel.try_send("甲".to_string()).unwrap();
        let error = channel
            .send("乙".to_string(), Some(Duration::from_millis(20)))
            .expect_err("应当超时");
        assert_eq!(error, "超时：通道发送超过 20 ms");
    }

    #[test]
    fn close_wakes_empty_receiver() {
        let channel = create(4);
        let receiver = Arc::clone(&channel);
        let worker = std::thread::spawn(move || receiver.recv(None));
        std::thread::sleep(Duration::from_millis(40));
        channel.close();
        assert!(channel.is_closed());
        assert_eq!(worker.join().unwrap().unwrap(), None);
        assert_eq!(channel.recv(None).unwrap(), None);
        assert_eq!(
            channel.try_send("乙".to_string()).unwrap_err(),
            "通道已关闭"
        );
    }

    #[test]
    fn close_keeps_queued_messages() {
        let channel = create(4);
        let receiver = Arc::clone(&channel);
        let worker = std::thread::spawn(move || receiver.recv(None));
        std::thread::sleep(Duration::from_millis(40));
        channel.try_send("甲".to_string()).unwrap();
        channel.close();
        assert_eq!(worker.join().unwrap().unwrap().as_deref(), Some("甲"));
        assert_eq!(channel.recv(None).unwrap(), None);
    }

    #[test]
    fn wait_returns_when_task_is_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let channel = create(1);
        let receiver = Arc::clone(&channel);
        let worker_flag = Arc::clone(&flag);
        let worker = std::thread::spawn(move || {
            let _scope = cancel::enter(worker_flag);
            receiver.recv(None)
        });
        std::thread::sleep(Duration::from_millis(80));
        flag.store(true, Ordering::SeqCst);
        let error = worker.join().unwrap().expect_err("应当被取消");
        assert_eq!(error, "执行已取消");
    }

}
