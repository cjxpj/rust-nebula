//! 压测共用：参数解析、延迟分位数、进程内存采样与 JSON 报告输出。
//!
//! 只依赖 std + serde_json + sysinfo，避免为压测引入额外依赖（离线缓存里没有
//! criterion 之类的框架）。

#![allow(dead_code)]

use std::path::Path;
use std::str::FromStr;

/// 极简 `--key value` / `--flag` 解析。
pub struct Args {
    items: Vec<(String, Option<String>)>,
}

impl Args {
    pub fn parse() -> Args {
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut items = Vec::new();
        let mut i = 0;
        while i < argv.len() {
            if let Some(name) = argv[i].strip_prefix("--") {
                let value = argv
                    .get(i + 1)
                    .filter(|v| !v.starts_with("--"))
                    .cloned();
                i += if value.is_some() { 2 } else { 1 };
                items.push((name.to_string(), value));
            } else {
                i += 1;
            }
        }
        Args { items }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.items.iter().any(|(k, _)| k == name)
    }

    pub fn opt(&self, name: &str) -> Option<String> {
        self.items
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.clone())
    }

    pub fn num<T: FromStr>(&self, name: &str, default: T) -> T {
        self.opt(name)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }
}

/// 打印压测标题与构建/机器信息；debug 构建时明确提示数字不作性能结论。
pub fn banner(title: &str) {
    println!(
        "== {} | {} {} | {} | {} 核 ==",
        title,
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "bench"
        },
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0)
    );
    if cfg!(debug_assertions) {
        eprintln!("警告：debug 构建的耗时只适合功能验证，不代表性能（请用 cargo bench）。");
    }
}

/// 延迟统计（微秒）。
pub struct Summary {
    pub count: usize,
    pub mean_us: f64,
    pub p50_us: u32,
    pub p90_us: u32,
    pub p99_us: u32,
    pub p999_us: u32,
    pub max_us: u32,
}

pub fn percentile(sorted: &[u32], q: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() - 1) as f64) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn summarize(mut latency_us: Vec<u32>) -> Summary {
    if latency_us.is_empty() {
        return Summary {
            count: 0,
            mean_us: 0.0,
            p50_us: 0,
            p90_us: 0,
            p99_us: 0,
            p999_us: 0,
            max_us: 0,
        };
    }
    latency_us.sort_unstable();
    let sum: u64 = latency_us.iter().map(|v| *v as u64).sum();
    Summary {
        count: latency_us.len(),
        mean_us: sum as f64 / latency_us.len() as f64,
        p50_us: percentile(&latency_us, 0.50),
        p90_us: percentile(&latency_us, 0.90),
        p99_us: percentile(&latency_us, 0.99),
        p999_us: percentile(&latency_us, 0.999),
        max_us: *latency_us.last().unwrap(),
    }
}

impl Summary {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "count": self.count,
            "mean_us": self.mean_us.round(),
            "p50_us": self.p50_us,
            "p90_us": self.p90_us,
            "p99_us": self.p99_us,
            "p99_9_us": self.p999_us,
            "max_us": self.max_us,
        })
    }

    pub fn print(&self) {
        println!(
            "成功延迟 us: mean {}  p50 {}  p90 {}  p99 {}  p99.9 {}  max {}（样本 {}）",
            self.mean_us.round() as u64,
            self.p50_us,
            self.p90_us,
            self.p99_us,
            self.p999_us,
            self.max_us,
            self.count
        );
    }
}

/// 当前进程常驻内存（MB）；取不到返回 None。
pub fn rss_mb() -> Option<f64> {
    use sysinfo::{Pid, ProcessesToUpdate, System};

    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid)
        .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
}

/// 写入 JSON 报告（自动创建父目录）。
pub fn write_json(path: &str, report: &serde_json::Value) {
    let p = Path::new(path);
    if let Some(dir) = p.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
    match serde_json::to_vec_pretty(report) {
        Ok(bytes) => match std::fs::write(p, bytes) {
            Ok(()) => println!("JSON 报告：{}", p.display()),
            Err(e) => eprintln!("写 JSON 报告失败 {}：{e}", p.display()),
        },
        Err(e) => eprintln!("序列化 JSON 报告失败：{e}"),
    }
}

/// 有界延迟采样：超过 5 万条后按 2 倍步长抽取，避免压测进程自身把内存吃满，
/// 从而让 RSS 走势能反映被测服务而不是统计器。
pub struct Sampler {
    values: Vec<u32>,
    stride: u64,
    seen: u64,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            values: Vec::with_capacity(64 * 1024),
            stride: 1,
            seen: 0,
        }
    }

    pub fn push(&mut self, us: u32) {
        self.seen += 1;
        if !self.seen.is_multiple_of(self.stride) {
            return;
        }
        self.values.push(us);
        if self.values.len() >= 50_000 {
            self.values = self.values.iter().step_by(2).copied().collect();
            self.stride *= 2;
        }
    }

    pub fn into_values(self) -> Vec<u32> {
        self.values
    }
}

/// 按秒记录延迟样本；同一秒内最多保留 2000 条，长稳测试也不会无限增长。
pub fn push_bucket(buckets: &mut Vec<Vec<u32>>, sec: usize, us: u32) {
    if buckets.len() <= sec {
        buckets.resize(sec + 1, Vec::new());
    }
    let bucket = &mut buckets[sec];
    if bucket.len() < 2_000 {
        bucket.push(us);
    }
}

/// 合并多个压测线程的按秒延迟桶。
pub fn merge_buckets(all: &[Vec<Vec<u32>>], span: usize) -> Vec<Vec<u32>> {
    let mut merged: Vec<Vec<u32>> = vec![Vec::new(); span];
    for buckets in all {
        for (sec, samples) in buckets.iter().enumerate() {
            if sec >= span {
                break;
            }
            merged[sec].extend_from_slice(samples);
        }
    }
    merged
}

/// 毫秒格式化（报告里统一用 ms 展示恢复时间）。
pub fn fmt_ms(d: std::time::Duration) -> String {
    format!("{:.2}ms", d.as_secs_f64() * 1000.0)
}
