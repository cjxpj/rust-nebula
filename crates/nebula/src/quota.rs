//! 执行配额：指令数、墙钟与输出上限。
//!
//! 配额按线程生效：一次顶层执行创建 Quota，嵌套词库/函数/执行器共用同一份预算；
//! 不同 HTTP 连接、不同宿主线程各自独立。需要显式共享时用 [enter_shared]。
//!
//! 设计取舍：
//! - 指令配额在 VM 每条指令扣减，成本是一次原子读；默认 1000 万条，够常规业务。
//! - 墙钟每 1024 条指令检查一次，避免每次读 Instant。
//! - 输出配额在 Interp::append 累加，只统计追加文本，不统计中间变量。
//! - 超限后置 stop，由调用方把执行当作失败；错误信息统一由 [take_exceeded] 取走。

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_MAX_FUEL: u64 = 10_000_000;
pub const DEFAULT_MAX_WALL_MS: u64 = 30_000;
pub const DEFAULT_MAX_OUTPUT: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaKind {
    Fuel,
    Wall,
    Output,
}

impl QuotaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            QuotaKind::Fuel => "指令配额",
            QuotaKind::Wall => "执行时长",
            QuotaKind::Output => "输出大小",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            QuotaKind::Fuel => "执行配额耗尽：指令数超过上限",
            QuotaKind::Wall => "执行配额耗尽：执行时长超过上限",
            QuotaKind::Output => "执行配额耗尽：输出超过上限",
        }
    }

    fn code(self) -> u8 {
        match self {
            QuotaKind::Fuel => 1,
            QuotaKind::Wall => 2,
            QuotaKind::Output => 3,
        }
    }

    fn from_code(code: u8) -> Option<QuotaKind> {
        match code {
            1 => Some(QuotaKind::Fuel),
            2 => Some(QuotaKind::Wall),
            3 => Some(QuotaKind::Output),
            _ => None,
        }
    }
}

pub struct Quota {
    max_fuel: u64,
    fuel_left: AtomicU64,
    max_wall: Option<Duration>,
    started: Instant,
    max_output: usize,
    output_used: AtomicUsize,
    ticks: AtomicU64,
    exceeded: AtomicU8,
}

impl Quota {
    /// max_fuel / max_wall_ms / max_output 传 0 表示该项不限制。
    pub fn new(max_fuel: u64, max_wall_ms: u64, max_output: usize) -> Quota {
        Quota {
            max_fuel,
            fuel_left: AtomicU64::new(max_fuel),
            max_wall: (max_wall_ms > 0).then(|| Duration::from_millis(max_wall_ms)),
            started: Instant::now(),
            max_output,
            output_used: AtomicUsize::new(0),
            ticks: AtomicU64::new(0),
            exceeded: AtomicU8::new(0),
        }
    }

    pub fn from_env() -> Quota {
        Quota::new(
            env_u64("NEBULA_MAX_FUEL", DEFAULT_MAX_FUEL),
            env_u64("NEBULA_MAX_WALL_MS", DEFAULT_MAX_WALL_MS),
            env_u64("NEBULA_MAX_OUTPUT", DEFAULT_MAX_OUTPUT as u64) as usize,
        )
    }

    pub fn unlimited() -> Quota {
        Quota::new(0, 0, 0)
    }

    pub fn exceeded(&self) -> Option<QuotaKind> {
        QuotaKind::from_code(self.exceeded.load(Ordering::Relaxed))
    }

    fn mark(&self, kind: QuotaKind) {
        let _ = self.exceeded.compare_exchange(
            0,
            kind.code(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    /// 扣减 n 条指令。返回 false 表示预算已耗尽，调用方应停止执行。
    pub fn tick(&self, n: u64) -> bool {
        if self.exceeded.load(Ordering::Relaxed) != 0 {
            return false;
        }
        if self.max_fuel > 0 {
            let mut cur = self.fuel_left.load(Ordering::Relaxed);
            loop {
                if cur < n {
                    self.mark(QuotaKind::Fuel);
                    return false;
                }
                match self.fuel_left.compare_exchange_weak(
                    cur,
                    cur - n,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => cur = actual,
                }
            }
        }
        let t = self.ticks.fetch_add(1, Ordering::Relaxed);
        if t % 1024 == 0 {
            if let Some(limit) = self.max_wall {
                if self.started.elapsed() > limit {
                    self.mark(QuotaKind::Wall);
                    return false;
                }
            }
        }
        true
    }

    /// 累加输出字节；返回 false 表示超出上限，调用方应停止追加。
    pub fn add_output(&self, bytes: usize) -> bool {
        if self.exceeded.load(Ordering::Relaxed) != 0 {
            return false;
        }
        if self.max_output == 0 {
            return true;
        }
        let prev = self.output_used.fetch_add(bytes, Ordering::Relaxed);
        if prev.saturating_add(bytes) > self.max_output {
            self.mark(QuotaKind::Output);
            return false;
        }
        true
    }

    pub fn output_used(&self) -> usize {
        self.output_used.load(Ordering::Relaxed)
    }

    pub fn fuel_left(&self) -> u64 {
        self.fuel_left.load(Ordering::Relaxed)
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Quota>>> = const { RefCell::new(None) };
}

pub struct QuotaGuard {
    prev: Option<Arc<Quota>>,
    installed: bool,
}

impl Drop for QuotaGuard {
    fn drop(&mut self) {
        if self.installed {
            let prev = self.prev.take();
            CURRENT.with(|c| *c.borrow_mut() = prev);
        }
    }
}

/// 安装一个配额，离开作用域时恢复前一个。嵌套调用应优先用 [enter_default]。
pub fn enter(quota: Arc<Quota>) -> QuotaGuard {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(quota));
    QuotaGuard {
        prev,
        installed: true,
    }
}

/// 顶层执行创建默认配额；已有配额时复用，保证嵌套执行共享同一预算。
pub fn enter_default() -> QuotaGuard {
    if current().is_some() {
        return QuotaGuard {
            prev: None,
            installed: false,
        };
    }
    enter(Arc::new(Quota::from_env()))
}

pub fn current() -> Option<Arc<Quota>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 取当前配额；没有安装时返回 None（嵌入式直接调用 dic_run_instrs 的兼容路径）。
pub fn tick(n: u64) -> bool {
    match current() {
        Some(q) => q.tick(n),
        None => true,
    }
}

pub fn add_output(bytes: usize) -> bool {
    match current() {
        Some(q) => q.add_output(bytes),
        None => true,
    }
}

/// 取走并清除本线程的超限原因；用于在输出末尾补一条可读错误。
pub fn take_exceeded() -> Option<QuotaKind> {
    let q = current()?;
    let kind = q.exceeded()?;
    q.exceeded.store(0, Ordering::Relaxed);
    Some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuel_is_exhausted() {
        let q = Quota::new(3, 0, 0);
        assert!(q.tick(1));
        assert!(q.tick(1));
        assert!(q.tick(1));
        assert!(!q.tick(1));
        assert_eq!(q.exceeded(), Some(QuotaKind::Fuel));
    }

    #[test]
    fn output_is_exhausted() {
        let q = Quota::new(0, 0, 5);
        assert!(q.add_output(3));
        assert!(q.add_output(2));
        assert!(!q.add_output(1));
        assert_eq!(q.exceeded(), Some(QuotaKind::Output));
    }

    #[test]
    fn wall_is_exhausted() {
        let q = Quota::new(0, 1, 0);
        std::thread::sleep(Duration::from_millis(5));
        assert!(!q.tick(1));
        assert_eq!(q.exceeded(), Some(QuotaKind::Wall));
    }

    #[test]
    fn unlimited_never_exceeds() {
        let q = Quota::unlimited();
        for _ in 0..10_000 {
            assert!(q.tick(1));
            assert!(q.add_output(1024));
        }
        assert_eq!(q.exceeded(), None);
    }

    #[test]
    fn nested_enter_reuses_current() {
        let outer = Arc::new(Quota::new(10, 0, 0));
        let _g = enter(outer.clone());
        let _inner = enter_default();
        assert!(Arc::ptr_eq(&current().unwrap(), &outer));
        assert!(tick(10));
        assert!(!tick(1));
    }
}
