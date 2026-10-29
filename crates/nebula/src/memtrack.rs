//! 可选的内存分配统计：把"只统计分配、不追踪释放"的累计事实改成可按线程
//! 观察的存活字节数，供 `MAX_MEMORY_BYTES` 预算使用（opt-in，默认关闭）。
//!
//! 只有宿主二进制在入口把 [`TrackingAllocator`] 安装为全局分配器，并且打开
//! `settings::MEM_TRACK_ALLOCS` 或调用 [`set_enabled`]，才会开始记录。库本身
//! 不安装全局分配器：那会强制每个嵌入方与 C ABI 宿主接受这里的分配器，也会
//! 与宿主自己声明的 `#[global_allocator]` 冲突。
//!
//! 计数按线程保存，分配与释放在同一线程时 [`live_bytes`] 才是该线程真正存活的
//! 字节数；跨线程释放只会减少释放线程的计数。因此这里提供的是"分配预算 + 峰值
//! 采样"语义，不宣称精确的 live bytes，也不等于进程 RSS。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::settings;

thread_local! {
    /// (当前存活字节, 峰值存活字节)，只统计本线程的分配与释放。
    static COUNTERS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// 是否记录分配；默认值来自 `settings::MEM_TRACK_ALLOCS`（默认关闭）。
static ENABLED: AtomicBool = AtomicBool::new(settings::MEM_TRACK_ALLOCS);

/// 是否记录分配。
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 运行期开关：宿主要提前打开统计时调用；关闭后不再记录，已有计数保留。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// 本线程当前存活字节（只统计经 [`TrackingAllocator`] 的分配与释放）。
pub fn live_bytes() -> usize {
    COUNTERS.try_with(|c| c.get().0).unwrap_or(0)
}

/// 本线程峰值存活字节；可用 [`reset_peak`] 把峰值归零为当前存活字节。
pub fn peak_bytes() -> usize {
    COUNTERS.try_with(|c| c.get().1).unwrap_or(0)
}

/// 把峰值归零为当前存活字节（不改变已用量）。
pub fn reset_peak() {
    COUNTERS.with(|c| {
        let (live, _) = c.get();
        c.set((live, live));
    });
}

/// 记一次分配；只在启用时写入，饱和加避免溢出。
pub fn note_alloc(bytes: usize) {
    // 用 try_with：线程退出、TLS 正在析构时的分配不能再借线程局部存储。
    let _ = COUNTERS.try_with(|c| {
        let (live, peak) = c.get();
        let next = live.saturating_add(bytes);
        c.set((next, peak.max(next)));
    });
}

/// 记一次释放；只在启用时写入，饱和减避免跨线程释放把计数减成负值。
pub fn note_dealloc(bytes: usize) {
    // 同上：线程析构期间的释放只跳过计数，不 panic。
    let _ = COUNTERS.try_with(|c| {
        let (live, peak) = c.get();
        c.set((live.saturating_sub(bytes), peak));
    });
}

/// 包一层系统分配器，只在启用时加两个线程局部计数。
///
/// 只实现 `alloc`/`dealloc`：`alloc_zeroed` 与 `realloc` 走标准库的默认实现，
/// 会通过这两个方法自然记账。关闭时只多一次原子读，没有锁、没有系统调用。
#[derive(Debug, Default, Clone, Copy)]
pub struct TrackingAllocator;

unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() && enabled() {
            note_alloc(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        if enabled() {
            note_dealloc(layout.size());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_track_peak_and_saturate() {
        COUNTERS.with(|c| c.set((0, 0)));
        note_alloc(100);
        note_alloc(50);
        assert_eq!(live_bytes(), 150);
        assert_eq!(peak_bytes(), 150);
        note_dealloc(120);
        assert_eq!(live_bytes(), 30);
        assert_eq!(peak_bytes(), 150, "峰值不随释放下降");
        note_dealloc(usize::MAX);
        assert_eq!(live_bytes(), 0, "跨线程或重复释放只会饱和到 0");
        reset_peak();
        assert_eq!(peak_bytes(), live_bytes());
        COUNTERS.with(|c| c.set((0, 0)));
    }

    #[test]
    fn switch_defaults_to_the_setting() {
        // 不改变全局状态，只确认默认值与 settings 一致（默认关闭）。
        assert!(!settings::MEM_TRACK_ALLOCS);
    }
}
