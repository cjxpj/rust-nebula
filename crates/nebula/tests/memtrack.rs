//! 可选内存跟踪的集成测试：默认关闭时按累计分配计费，开启后释放能归还额度。

#[global_allocator]
static GLOBAL: nebula::base::memtrack::TrackingAllocator = nebula::base::memtrack::TrackingAllocator;

use std::sync::Arc;

use nebula::security::limits;
use nebula::base::memtrack;
use nebula::security::quota;

/// 2 MiB 内存预算；其它配额给足，避免 fuel/时间干扰。
fn budget(bytes: usize) -> Arc<quota::Quota> {
    Arc::new(quota::Quota::new(u64::MAX, 600_000, 64 * 1024 * 1024).with_max_memory(bytes))
}

struct RestoreEnabled;

impl Drop for RestoreEnabled {
    fn drop(&mut self) {
        memtrack::set_enabled(false);
    }
}

#[test]
fn memory_budget_counts_allocations_and_returns_released_bytes() {
    let _restore = RestoreEnabled;

    // 1) 默认关闭：累计只增不减，释放不会归还额度（历史语义保持不变）。
    memtrack::set_enabled(false);
    assert!(!memtrack::enabled());
    {
        let _guard = quota::enter(budget(2 * 1024 * 1024));
        assert_eq!(quota::memory_used(), 0);
        limits::check(1024 * 1024, "缓冲区").expect("首块在预算内");
        let mut block = vec![0u8; 1024 * 1024 + 16];
        block[0] = 1;
        drop(block);
        let err = limits::check(1024 * 1024 + 16, "缓冲区").unwrap_err();
        assert!(err.contains("累计内存超限"), "{err}");
        assert_eq!(quota::memory_used(), 1024 * 1024, "未启用跟踪时只统计分配");
    }

    // 2) 打开跟踪后，同一窗口内按存活字节计算，释放能把额度还回来。
    memtrack::set_enabled(true);
    {
        let _guard = quota::enter(budget(2 * 1024 * 1024));
        let mut block = vec![0u8; 3 * 1024 * 1024];
        block[0] = 7;
        let used = quota::memory_used();
        assert!(used >= 3 * 1024 * 1024, "存活字节应被计入，实际 {used}");
        let err = limits::check(16, "缓冲区").unwrap_err();
        assert!(err.contains("累计内存超限"), "{err}");
        assert!(
            memtrack::peak_bytes() >= 3 * 1024 * 1024,
            "峰值应记录到 3 MiB 以上"
        );
        drop(block);
        limits::check(16, "缓冲区").expect("释放后额度应归还，不应误报");
        assert!(
            quota::memory_used() < 2 * 1024 * 1024,
            "释放后已用量应回落"
        );
    }

    // 3) 关闭后回到累计语义（开关可逆）。
    memtrack::set_enabled(false);
    assert!(!memtrack::enabled());
}
