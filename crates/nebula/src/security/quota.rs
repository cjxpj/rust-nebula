//! 执行配额：指令数、墙钟、输出与累计内存上限。

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 用户函数/函数值/类方法的默认最大调用层级。
pub const DEFAULT_MAX_CALL_DEPTH: usize = 64;
pub const MIN_MAX_CALL_DEPTH: usize = 8;
pub const MAX_CONFIGURED_CALL_DEPTH: usize = 4096;

/// 默认最大调用层级：全局变量 `DEFAULT_MAX_CALL_DEPTH` 优先。
pub fn default_max_call_depth() -> usize {
    crate::host::settings::usize_of("DEFAULT_MAX_CALL_DEPTH", DEFAULT_MAX_CALL_DEPTH)
}

/// 调用层级下限：全局变量 `MIN_MAX_CALL_DEPTH` 优先。
pub fn min_max_call_depth() -> usize {
    crate::host::settings::usize_of("MIN_MAX_CALL_DEPTH", MIN_MAX_CALL_DEPTH)
}

/// 调用层级可配置上限：全局变量 `MAX_CONFIGURED_CALL_DEPTH` 优先。
pub fn max_configured_call_depth() -> usize {
    crate::host::settings::usize_of("MAX_CONFIGURED_CALL_DEPTH", MAX_CONFIGURED_CALL_DEPTH)
        .max(min_max_call_depth())
}

/// 把调用层级收进当前配置的上下限内。
pub fn clamp_max_call_depth(depth: usize) -> usize {
    depth.clamp(min_max_call_depth(), max_configured_call_depth())
}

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
    started: f64,
    max_output: usize,
    max_memory_bytes: usize,
    max_depth: usize,
    output_used: AtomicUsize,
    ticks: AtomicU64,
    /// 累计暂停纳秒数：调试暂停不消耗调用的墙钟预算。
    paused_nanos: AtomicU64,
    exceeded: AtomicU8,
}

/// 0 表示全局不限；租户值此时成为明确上限，否则取两者较小值。
fn tighten_u64(global: u64, tenant: u64) -> u64 {
    if global == 0 {
        tenant
    } else {
        global.min(tenant)
    }
}

fn tighten_usize(global: usize, tenant: usize) -> usize {
    if global == 0 {
        tenant
    } else {
        global.min(tenant)
    }
}

impl Quota {
    /// max_fuel / max_wall_ms / max_output 传 0 表示该项不限制。
    pub fn new(max_fuel: u64, max_wall_ms: u64, max_output: usize) -> Quota {
        Quota {
            max_fuel,
            fuel_left: AtomicU64::new(max_fuel),
            max_wall: (max_wall_ms > 0).then(|| Duration::from_millis(max_wall_ms)),
            started: crate::base::util::monotonic_secs(),
            max_output,
            max_memory_bytes: 0,
            max_depth: default_max_call_depth(),
            output_used: AtomicUsize::new(0),
            ticks: AtomicU64::new(0),
            paused_nanos: AtomicU64::new(0),
            exceeded: AtomicU8::new(0),
        }
    }

    /// 按 settings.rs 的进程级配置创建默认配额。
    pub fn from_settings() -> Quota {
        let mut q = Quota::new(
            crate::host::settings::max_fuel(),
            crate::host::settings::max_wall_ms(),
            crate::host::settings::max_output_bytes(),
        );
        q.max_memory_bytes = crate::host::settings::max_memory_bytes();
        q.max_depth = match crate::host::settings::max_call_depth() {
            0 => default_max_call_depth(),
            n => clamp_max_call_depth(n),
        };
        q.apply_tenant_limits();
        q
    }

    /// 应用当前租户在 tenant.ini 中的配额覆盖；只收紧，不放宽全局上限。
    fn apply_tenant_limits(&mut self) {
        let Some(id) = crate::security::tenant::current() else {
            return;
        };
        let Some(limits) = crate::security::tenant::quota_limits(&id) else {
            return;
        };
        if let Some(fuel) = limits.fuel {
            self.max_fuel = tighten_u64(self.max_fuel, fuel);
            self.fuel_left = AtomicU64::new(self.max_fuel);
        }
        if let Some(ms) = limits.wall_ms {
            let tenant_wall = Duration::from_millis(ms);
            self.max_wall = Some(match self.max_wall {
                Some(global) => global.min(tenant_wall),
                None => tenant_wall,
            });
        }
        if let Some(bytes) = limits.output_bytes {
            self.max_output = tighten_usize(self.max_output, bytes);
        }
        if let Some(bytes) = limits.memory_bytes {
            self.max_memory_bytes = tighten_usize(self.max_memory_bytes, bytes);
        }
    }

    /// 设置最大调用层级；0 表示不限制，其它值限制在 8..=4096。
    pub fn with_max_depth(mut self, depth: usize) -> Quota {
        self.max_depth = if depth == 0 {
            0
        } else {
            clamp_max_call_depth(depth)
        };
        self
    }

    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// 设置单次执行的累计分配上限；0 表示不限制（默认关闭）。
    ///
    /// 宿主或测试可覆盖 settings.rs 的配置；统计口径见 [add_alloc]。
    pub fn with_max_memory(mut self, bytes: usize) -> Quota {
        self.max_memory_bytes = bytes;
        self
    }

    /// 当前累计内存上限；0 表示不限制。
    pub fn max_memory(&self) -> usize {
        self.max_memory_bytes
    }

    pub fn unlimited() -> Quota {
        Quota::new(0, 0, 0)
    }

    pub fn exceeded(&self) -> Option<QuotaKind> {
        QuotaKind::from_code(self.exceeded.load(Ordering::Relaxed))
    }

    fn mark(&self, kind: QuotaKind) {
        let _ =
            self.exceeded
                .compare_exchange(0, kind.code(), Ordering::Relaxed, Ordering::Relaxed);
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
        if t.is_multiple_of(1024) {
            if let Some(limit) = self.max_wall {
                if self.wall_used() > limit {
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

    /// 已消耗的墙钟时间：总耗时减去调试暂停耗时，未调试时与总耗时相同。
    pub fn wall_used(&self) -> Duration {
        let elapsed = (crate::base::util::monotonic_secs() - self.started).max(0.0);
        Duration::from_secs_f64(elapsed).saturating_sub(Duration::from_nanos(
            self.paused_nanos.load(Ordering::Relaxed),
        ))
    }

    /// 从墙钟预算里扣除一段暂停时间。
    ///
    /// 只由调试暂停点在恢复运行前调用；没有调试器时不会调用，因此正常执行
    /// 的墙钟语义保持不变。
    pub fn exclude_paused(&self, paused: Duration) {
        self.paused_nanos
            .fetch_add(paused.as_nanos() as u64, Ordering::Relaxed);
    }

    /// 剩余墙钟预算；未设置墙钟上限时返回 None。
    pub fn remaining_wall(&self) -> Option<Duration> {
        self.max_wall
            .map(|limit| limit.saturating_sub(self.wall_used()))
    }

    /// 墙钟是否已超限；超限时记下原因，供 take_exceeded 生成统一错误。
    pub fn wall_exceeded(&self) -> bool {
        if let Some(limit) = self.max_wall {
            if self.wall_used() >= limit {
                self.mark(QuotaKind::Wall);
                return true;
            }
        }
        false
    }
}

fn normalized_depth(limit: usize) -> usize {
    if limit == 0 {
        usize::MAX
    } else {
        limit
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Quota>>> = const { RefCell::new(None) };
    /// 当前线程进一步收紧的调用层级；usize::MAX 表示不额外限制。
    static DEPTH_LIMIT: Cell<usize> = const { Cell::new(usize::MAX) };
    /// 本次执行已累计分配的字节数；只有开启累计配额时才会写入。
    static MEMORY_USED: Cell<usize> = const { Cell::new(0) };
    /// 当前生效的累计内存上限；0 表示不限制。
    static MEMORY_LIMIT: Cell<usize> = const { Cell::new(0) };
    /// 启用 memtrack 时进入内存窗口的存活字节基线；未启用时始终为 0。
    static MEMORY_BASE: Cell<usize> = const { Cell::new(0) };
}

/// 本线程实际生效的调用层级：配额上限与执行器/宿主临时上限取较小值。
pub fn effective_max_call_depth() -> usize {
    let quota_limit = match current() {
        Some(q) => normalized_depth(q.max_depth),
        None => default_max_call_depth(),
    };
    quota_limit.min(DEPTH_LIMIT.with(|c| c.get()))
}

/// 临时收紧本线程调用层级（只能收紧，不能放宽）；0 表示沿用当前上限。
pub fn enter_depth_limit(limit: usize) -> DepthLimitGuard {
    let want = normalized_depth(limit);
    let prev = DEPTH_LIMIT.with(|c| {
        let prev = c.get();
        c.set(prev.min(want));
        prev
    });
    DepthLimitGuard { prev }
}

pub struct DepthLimitGuard {
    prev: usize,
}

impl Drop for DepthLimitGuard {
    fn drop(&mut self) {
        DEPTH_LIMIT.with(|c| c.set(self.prev));
    }
}

pub struct QuotaGuard {
    prev: Option<Arc<Quota>>,
    installed: bool,
    /// 进入前的累计用量；Some 表示退出时要恢复。
    prev_memory_used: Option<usize>,
    /// 进入前的累计上限；Some 表示退出时要恢复。
    prev_memory_limit: Option<usize>,
    /// 进入前的存活字节基线；Some 表示退出时要恢复。
    prev_memory_base: Option<usize>,
}

impl Drop for QuotaGuard {
    fn drop(&mut self) {
        if self.installed {
            let prev = self.prev.take();
            CURRENT.with(|c| *c.borrow_mut() = prev);
        }
        if let Some(prev) = self.prev_memory_limit.take() {
            MEMORY_LIMIT.with(|c| c.set(prev));
        }
        if let Some(prev) = self.prev_memory_used.take() {
            MEMORY_USED.with(|c| c.set(prev));
        }
        if let Some(prev) = self.prev_memory_base.take() {
            MEMORY_BASE.with(|c| c.set(prev));
        }
    }
}

/// 切换本线程的累计内存窗口，返回进入前的（用量、上限、存活基线）以便恢复。
///
/// 启用 memtrack 时把当前存活字节记为基线，之后按"净增长"计费。
fn enter_memory_window(limit: usize) -> (usize, usize, usize) {
    let base_now = crate::base::memtrack::live_bytes();
    let used = MEMORY_USED.with(|c| c.replace(0));
    let limit = MEMORY_LIMIT.with(|c| c.replace(limit));
    let base = MEMORY_BASE.with(|c| c.replace(base_now));
    (used, limit, base)
}

/// 安装一个配额，离开作用域时恢复前一个。嵌套调用应优先用 [enter_default]。
///
/// 进入时把本次执行的累计分配清零，退出时恢复进入前的用量与上限。
pub fn enter(quota: Arc<Quota>) -> QuotaGuard {
    let max_memory = quota.max_memory_bytes;
    let prev = CURRENT.with(|c| c.borrow_mut().replace(quota));
    let (prev_memory_used, prev_memory_limit, prev_memory_base) = enter_memory_window(max_memory);
    QuotaGuard {
        prev,
        installed: true,
        prev_memory_used: Some(prev_memory_used),
        prev_memory_limit: Some(prev_memory_limit),
        prev_memory_base: Some(prev_memory_base),
    }
}

/// 顶层执行创建默认配额；已有配额时复用，保证嵌套执行共享同一预算。
///
/// 每次进入执行都会把累计分配清零（退出时恢复外层计数），因此「执行期间累计」
/// 以单个执行上下文为窗口；嵌套执行各自统计自己的分配。
pub fn enter_default() -> QuotaGuard {
    match current() {
        Some(q) => {
            let (prev_memory_used, prev_memory_limit, prev_memory_base) =
                enter_memory_window(q.max_memory_bytes);
            QuotaGuard {
                prev: None,
                installed: false,
                prev_memory_used: Some(prev_memory_used),
                prev_memory_limit: Some(prev_memory_limit),
                prev_memory_base: Some(prev_memory_base),
            }
        }
        None => enter(Arc::new(Quota::from_settings())),
    }
}

pub fn current() -> Option<Arc<Quota>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 当前线程本次执行已用字节；未开启累计配额时始终为 0。
///
/// 启用 memtrack 时返回内存窗口内的净增长（释放会归还），否则返回只增不减的
/// 累计分配量。
pub fn memory_used() -> usize {
    if !crate::base::memtrack::enabled() {
        return MEMORY_USED.with(|c| c.get());
    }
    if MEMORY_LIMIT.with(|c| c.get()) == 0 {
        return 0;
    }
    let base = MEMORY_BASE.with(|c| c.get());
    crate::base::memtrack::live_bytes().saturating_sub(base)
}

/// 当前线程生效的累计内存上限；0 表示不限制。
pub fn memory_limit() -> usize {
    MEMORY_LIMIT.with(|c| c.get())
}

fn memory_exceeded(used: usize, bytes: usize, limit: usize) -> String {
    format!(
        "累计内存超限：已用 {used} 字节，本次 {bytes} 字节，上限 {limit} 字节（settings.rs 的 MAX_MEMORY_BYTES）"
    )
}

/// 记一次分配；超过累计上限时返回可直接展示的中文错误。
///
/// 未开启累计配额（上限为 0）时只做一次线程局部读，不写入任何计数。
/// 未启用 memtrack 时累计只增不减：只统计执行期间的分配，不追踪释放，也不等于
/// 进程 RSS。启用 memtrack 后按窗口内净增长判定，释放会让额度回来，此时 `bytes`
/// 只用于错误说明（单次分配仍由 MAX_ALLOCATION_BYTES 把关），不再重复计入。
pub fn add_alloc(bytes: usize) -> std::result::Result<(), String> {
    let limit = MEMORY_LIMIT.with(|c| c.get());
    if limit == 0 {
        return Ok(());
    }
    if crate::base::memtrack::enabled() {
        let used = memory_used();
        if used > limit {
            return Err(memory_exceeded(used, bytes, limit));
        }
        MEMORY_USED.with(|c| c.set(used));
        return Ok(());
    }
    let used = MEMORY_USED.with(|c| c.get());
    let next = used.saturating_add(bytes);
    if next > limit {
        return Err(memory_exceeded(used, bytes, limit));
    }
    MEMORY_USED.with(|c| c.set(next));
    Ok(())
}

/// 取当前配额；没有安装时返回 None（嵌入式直接调用 dic_run_instrs 的兼容路径）。
pub fn tick(n: u64) -> bool {
    match current() {
        Some(q) => q.tick(n),
        None => true,
    }
}

/// 本线程剩余墙钟预算；没有配额或未设置墙钟时返回 None。
pub fn remaining_wall() -> Option<Duration> {
    current().and_then(|q| q.remaining_wall())
}

/// 高精度睡眠：Windows 用高分辨率可等待定时器（避免默认 15.6ms 定时器粒度把 15ms 睡成 30ms），
/// 其他平台直接线程睡眠；高分辨率定时器不可用时回落普通 sleep。
fn precise_sleep(dur: Duration) {
    if dur.is_zero() {
        return;
    }
    #[cfg(windows)]
    {
        use std::cell::RefCell;

        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
        };

        struct HiTimer(HANDLE);
        impl Drop for HiTimer {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0) };
            }
        }
        thread_local! {
            static TIMER: RefCell<Option<HiTimer>> = const { RefCell::new(None) };
        }

        let nanos = dur.as_nanos().min(i64::MAX as u128) as i64;
        // 负的相对到期时间，单位 100ns；不足 1 单位按 1 处理。
        let due = -(nanos / 100).max(1);
        let ok = TIMER.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                let h = unsafe {
                    CreateWaitableTimerExW(
                        std::ptr::null(),
                        std::ptr::null(),
                        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                        TIMER_ALL_ACCESS,
                    )
                };
                if h.is_null() {
                    return false;
                }
                *slot = Some(HiTimer(h));
            }
            let h = slot.as_ref().expect("timer handle").0;
            let set = unsafe { SetWaitableTimer(h, &due, 0, None, std::ptr::null(), 0) };
            if set == 0 {
                return false;
            }
            let waited = unsafe { WaitForSingleObject(h, INFINITE) };
            waited == WAIT_OBJECT_0
        });
        if ok {
            return;
        }
    }
    std::thread::sleep(dur);
}

/// 可被取消/墙钟打断的睡眠：用于 延迟 这类长时间阻塞。
///
/// 已取消时返回「执行已取消」；墙钟耗尽时标记配额并返回统一超限文本。
/// 没有取消令牌也没有墙钟限制时直接睡满目标时长。
pub fn sleep_ms(ms: u64) -> std::result::Result<(), String> {
    let total = Duration::from_millis(ms);
    let wall_limited = current().map(|q| q.max_wall.is_some()).unwrap_or(false);
    if !crate::base::cancel::active() && !wall_limited {
        precise_sleep(total);
        return Ok(());
    }
    let mut left = total;
    loop {
        if crate::base::cancel::is_cancelled() {
            return Err("执行已取消".to_string());
        }
        if let Some(q) = current() {
            // 已因 fuel/output 超限时不要用墙钟文本覆盖真实原因。
            if let Some(kind) = q.exceeded() {
                return Err(kind.message().to_string());
            }
            if q.wall_exceeded() {
                return Err(QuotaKind::Wall.message().to_string());
            }
        }
        if left.is_zero() {
            return Ok(());
        }
        let chunk = left.min(Duration::from_millis(20));
        precise_sleep(chunk);
        left = left.saturating_sub(chunk);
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
    fn sleep_reports_the_first_exhausted_budget() {
        let q = Quota::new(1, 60_000, 0);
        assert!(!q.tick(2));
        let _guard = enter(Arc::new(q));
        assert_eq!(sleep_ms(5_000).unwrap_err(), QuotaKind::Fuel.message());
    }

    #[test]
    fn sleep_stops_when_wall_budget_is_exhausted() {
        let q = Arc::new(Quota::new(0, 50, 0));
        let _g = enter(q.clone());
        let started = std::time::Instant::now();
        let err = sleep_ms(5_000).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(1_000));
        assert!(err.contains("执行时长"), "{err}");
        assert_eq!(q.exceeded(), Some(QuotaKind::Wall));
    }

    #[test]
    fn sleep_stops_when_cancelled() {
        let token = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _g = crate::base::cancel::enter(token.clone());
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            token.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let err = sleep_ms(5_000).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(1_000));
        assert_eq!(err, "执行已取消");
        canceller.join().unwrap();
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
    fn depth_limit_can_only_tighten() {
        let q = Arc::new(Quota::new(0, 0, 0).with_max_depth(32));
        let _g = enter(q);
        assert_eq!(effective_max_call_depth(), 32);
        {
            let _d = enter_depth_limit(16);
            assert_eq!(effective_max_call_depth(), 16);
            {
                let _wider = enter_depth_limit(512);
                assert_eq!(effective_max_call_depth(), 16);
            }
            assert_eq!(effective_max_call_depth(), 16);
        }
        assert_eq!(effective_max_call_depth(), 32);
        let _free = enter_depth_limit(0);
        assert_eq!(effective_max_call_depth(), 32);
    }

    #[test]
    fn depth_builder_clamps_and_zero_means_unlimited() {
        assert_eq!(
            Quota::new(0, 0, 0).with_max_depth(1).max_depth(),
            MIN_MAX_CALL_DEPTH
        );
        assert_eq!(
            Quota::new(0, 0, 0)
                .with_max_depth(MAX_CONFIGURED_CALL_DEPTH + 1)
                .max_depth(),
            MAX_CONFIGURED_CALL_DEPTH
        );
        let q = Arc::new(Quota::new(0, 0, 0).with_max_depth(0));
        let _g = enter(q);
        assert_eq!(effective_max_call_depth(), usize::MAX);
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
