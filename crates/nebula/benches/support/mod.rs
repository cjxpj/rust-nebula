//! 四个性能基准共用的极简计时驱动（T10）。
//!
//! 离线依赖缓存中没有 criterion，因此不引入第三方基准框架：
//! 预热一次后按单次耗时自动选择迭代次数（每个样本约 80ms），
//! 取多个样本的中位数与最小值。`--test` 只跑正确性冒烟，不输出计时。

use std::hint::black_box;
use std::time::{Duration, Instant};

const TARGET_SAMPLE: Duration = Duration::from_millis(80);
const SAMPLES: usize = 5;
const MAX_ITERS: u64 = 1_000_000;

/// 是否以 `--test` 运行（只做冒烟校验，不做计时）。
pub fn test_mode() -> bool {
    std::env::args().skip(1).any(|arg| arg == "--test")
}

/// 打印基准标题与当前构建信息。
pub fn banner(module: &str, cases: usize) {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "== {module}: {cases} cases | {} {} | {profile} ==",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("{:<40} {:>12} {:>12}  sample", "case", "median", "min");
}

/// 计时一个用例：预热一次，按单次耗时自动选迭代次数，取 5 个样本。
///
/// 输出为该用例单次调用的中位数/最小值；样本列展示每次样本内的迭代次数
/// 与样本数，便于判断测量窗口是否足够长。
pub fn measure<T>(name: &str, mut f: impl FnMut() -> T) {
    let start = Instant::now();
    black_box(f());
    let warm_ns = start.elapsed().as_nanos().max(1) as u64;

    let iters = (TARGET_SAMPLE.as_nanos() as u64 / warm_ns).clamp(1, MAX_ITERS);
    let samples = if iters == 1 && warm_ns > 500_000_000 {
        3
    } else {
        SAMPLES
    };

    let mut per_iter = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        for _ in 0..iters {
            black_box(f());
        }
        per_iter.push(start.elapsed().as_nanos() as f64 / iters as f64);
    }
    per_iter.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = per_iter[samples / 2];
    let min = per_iter[0];
    println!(
        "{:<40} {:>12} {:>12}  {}x{}",
        name,
        format_ns(median),
        format_ns(min),
        iters,
        samples
    );
}

/// 打印整轮总耗时（给手动跑的人一个量级参考）。
pub fn total(started: Instant) {
    println!("total: {:.2}s", started.elapsed().as_secs_f64());
}

fn format_ns(ns: f64) -> String {
    if ns >= 1e9 {
        format!("{:.2}s", ns / 1e9)
    } else if ns >= 1e6 {
        format!("{:.2}ms", ns / 1e6)
    } else if ns >= 1e3 {
        format!("{:.2}us", ns / 1e3)
    } else {
        format!("{:.0}ns", ns)
    }
}
