//! 通道：在同一进程内传递文本的消息队列。
//!
//! 句柄是纯文本 `通道#<id>`（不新增 Value 变体），按文本从登记表查回，
//! 与 [crate::task] 的 `任务#<id>` 同构。登记表存 `Weak<Channel>`，
//! 但文本句柄没有地方持有强引用，所以另用 `KEEPERS` 保活：
//! 通道一创建就活到进程退出，`lookup` 因此不会拿到已经消失的通道。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::cancel;

/// 单个通道允许的最大容量。
pub const MAX_CAPACITY: usize = 1_000_000;

/// 同一进程里同时存活的通道上限（保活表不会自己收缩）。
pub const MAX_LIVE_CHANNELS: usize = 4096;

/// 等待期间检查取消的间隔。
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// 登记表超过这个数量时清理已经消失的通道。
const REGISTRY_LIMIT: usize = 128;

/// 通道编号，从 1 开始。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 编号 → 通道，只存弱引用。
static CHANNELS: OnceLock<Mutex<std::collections::HashMap<u64, Weak<Channel>>>> = OnceLock::new();

/// 文本句柄没有所有者，这里替通道保活。
static KEEPERS: OnceLock<Mutex<Vec<Arc<Channel>>>> = OnceLock::new();

fn channels() -> &'static Mutex<std::collections::HashMap<u64, Weak<Channel>>> {
    CHANNELS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn keepers() -> &'static Mutex<Vec<Arc<Channel>>> {
    KEEPERS.get_or_init(|| Mutex::new(Vec::new()))
}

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
    id: u64,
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
    /// 新建一条通道并登记它；容量 0 表示无界。
    fn new(capacity: usize) -> Arc<Channel> {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let channel = Arc::new(Channel {
            id,
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                capacity,
                closed: false,
            }),
            ready: Condvar::new(),
        });
        register(&channel);
        channel
    }

    /// 通道编号。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 对外的文本句柄。
    pub fn display(&self) -> String {
        format!("通道#{}", self.id)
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

impl Drop for Channel {
    fn drop(&mut self) {
        lock(channels()).remove(&self.id);
    }
}

impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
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

/// 新建一条通道；存活数量到达上限时报错。
pub fn create(capacity: usize) -> Result<Arc<Channel>, String> {
    if lock(keepers()).len() >= MAX_LIVE_CHANNELS {
        return Err(format!("通道数量已达上限（{}）", MAX_LIVE_CHANNELS));
    }
    Ok(Channel::new(capacity))
}

/// 把通道记进登记表，并放进保活表。
fn register(channel: &Arc<Channel>) {
    let mut map = lock(channels());
    if map.len() >= REGISTRY_LIMIT {
        map.retain(|_, weak| weak.strong_count() > 0);
    }
    map.insert(channel.id, Arc::downgrade(channel));
    drop(map);
    lock(keepers()).push(Arc::clone(channel));
}

/// 按文本句柄找通道。
pub fn lookup(text: &str) -> Option<Arc<Channel>> {
    let id = parse_id(text)?;
    let mut map = lock(channels());
    if let Some(weak) = map.get(&id) {
        if let Some(channel) = weak.upgrade() {
            return Some(channel);
        }
    }
    map.remove(&id);
    None
}

/// 从 `通道#3` 里取出 3。
fn parse_id(text: &str) -> Option<u64> {
    text.trim()
        .strip_prefix("通道#")?
        .trim()
        .parse::<u64>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn new_channel_starts_empty() {
        let channel = create(4).unwrap();
        assert_eq!(channel.len(), 0);
        assert!(channel.is_empty());
        assert!(!channel.is_closed());
        assert!(channel.display().starts_with("通道#"));
    }

    #[test]
    fn messages_come_out_in_order() {
        let channel = create(4).unwrap();
        channel.try_send("甲".to_string()).expect("发送失败");
        channel.try_send("乙".to_string()).expect("发送失败");
        assert_eq!(channel.len(), 2);
        assert_eq!(channel.try_recv().unwrap().as_deref(), Some("甲"));
        assert_eq!(channel.try_recv().unwrap().as_deref(), Some("乙"));
        assert_eq!(channel.try_recv().unwrap(), None);
    }

    #[test]
    fn zero_capacity_is_unbounded() {
        let channel = create(0).unwrap();
        for i in 0..100 {
            assert_eq!(channel.try_send(i.to_string()).unwrap(), true);
        }
        assert_eq!(channel.len(), 100);
    }

    #[test]
    fn full_channel_rejects_try_send() {
        let channel = create(1).unwrap();
        assert_eq!(channel.try_send("甲".to_string()).unwrap(), true);
        assert_eq!(channel.try_send("乙".to_string()).unwrap(), false);
        assert_eq!(channel.len(), 1);
    }

    #[test]
    fn send_wakes_up_when_reader_takes_message() {
        let channel = create(1).unwrap();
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
        let channel = create(1).unwrap();
        let receiver = Arc::clone(&channel);
        let worker = std::thread::spawn(move || receiver.recv(None));
        std::thread::sleep(Duration::from_millis(40));
        channel.try_send("甲".to_string()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap().as_deref(), Some("甲"));
    }

    #[test]
    fn recv_reports_timeout() {
        let channel = create(1).unwrap();
        let error = channel
            .recv(Some(Duration::from_millis(20)))
            .expect_err("应当超时");
        assert_eq!(error, "超时：通道接收超过 20 ms");
    }

    #[test]
    fn send_reports_timeout() {
        let channel = create(1).unwrap();
        channel.try_send("甲".to_string()).unwrap();
        let error = channel
            .send("乙".to_string(), Some(Duration::from_millis(20)))
            .expect_err("应当超时");
        assert_eq!(error, "超时：通道发送超过 20 ms");
    }

    #[test]
    fn close_wakes_empty_receiver() {
        let channel = create(4).unwrap();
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
        let channel = create(4).unwrap();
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
        let channel = create(1).unwrap();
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

    #[test]
    fn lookup_finds_channel_by_handle() {
        let channel = create(1).unwrap();
        let found = lookup(&channel.display()).expect("找不到通道");
        assert_eq!(found.id(), channel.id());
        assert!(lookup("通道#999999").is_none());
        assert!(lookup("任务#1").is_none());
        assert!(lookup("空").is_none());
    }
}
