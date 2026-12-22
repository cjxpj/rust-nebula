//! 磁盘 IO 采样：汇总整盘或「指定路径所在磁盘」的读写速率（KB/s）与繁忙百分比（0~100）。
//!
//! 速率按相邻两次采样之间的增量计算，因此首次调用只建立基线并返回空值。
//! 基线按「目标磁盘」分别保存，避免全盘 / 单盘切换时串用上一次的计数值。

use std::path::Path;

/// 相邻两次采样之间汇总出的磁盘 IO 指标。
#[derive(Clone, Copy, Default)]
pub(crate) struct DiskIo {
    pub read_kbps: f64,
    pub write_kbps: f64,
    pub percent: f64,
}

/// 全盘汇总采样的基线键（与任何具体磁盘标识区分开）。
const GLOBAL_KEY: &str = "*total*";

/// 取一次当前系统「全盘汇总」的磁盘 IO；没有上一次基线或平台不支持时返回 None。
/// 仅测试使用：生产路径统一走 sample_for（只统计星云所在盘）。
#[cfg(test)]
pub(crate) fn sample() -> Option<DiskIo> {
    imp::sample(None)
}

/// 取一次指定路径所在磁盘的 IO；解析不出目标磁盘时回退全盘汇总。
pub(crate) fn sample_for(path: &Path) -> Option<DiskIo> {
    let target = imp::disk_of(path);
    imp::sample(target.as_deref())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use super::{DiskIo, GLOBAL_KEY};
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    #[derive(Clone, Copy, Default)]
    struct Raw {
        read_bytes: u64,
        write_bytes: u64,
        busy_ms: f64,
    }

    /// 每个目标磁盘各自一份基线：key 为设备 major:minor，全盘用 GLOBAL_KEY。
    static PREV: OnceLock<Mutex<HashMap<String, (Instant, Raw)>>> = OnceLock::new();

    /// 找出覆盖 path 的最长挂载点，返回其设备的 major:minor（对应 /proc/diskstats 的字段）。
    /// 解析失败返回 None，调用方回退全盘汇总。
    pub(super) fn disk_of(path: &Path) -> Option<String> {
        let text = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut best: Option<(usize, String)> = None; // (挂载点长度, major:minor)
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 5 {
                continue;
            }
            if !canonical.starts_with(Path::new(f[4])) {
                continue;
            }
            let len = f[4].len();
            if best.as_ref().map_or(true, |(l, _)| len > *l) {
                best = Some((len, f[2].to_string()));
            }
        }
        best.map(|(_, dev)| dev)
    }

    fn accumulate(raw: &mut Raw, f: &[&str]) {
        let sectors_read: u64 = f[5].parse().unwrap_or(0);
        let sectors_written: u64 = f[9].parse().unwrap_or(0);
        let io_ticks: u64 = f[12].parse().unwrap_or(0);
        raw.read_bytes = raw.read_bytes.saturating_add(sectors_read.saturating_mul(512));
        raw.write_bytes = raw.write_bytes.saturating_add(sectors_written.saturating_mul(512));
        raw.busy_ms += io_ticks as f64;
    }

    /// target=Some(major:minor) 时只取该设备；None 时汇总整盘（排除分区、loop、ram）。
    /// 指定设备在 diskstats 中不存在时（如 overlay 挂载）回退全盘。
    fn read_raw(target: Option<&str>) -> Raw {
        let Ok(text) = std::fs::read_to_string("/proc/diskstats") else {
            return Raw::default();
        };
        let lines: Vec<Vec<&str>> = text
            .lines()
            .map(|line| line.split_whitespace().collect())
            .filter(|f: &Vec<&str>| f.len() >= 14)
            .collect();

        if let Some(key) = target {
            let mut raw = Raw::default();
            let mut found = false;
            for f in &lines {
                if format!("{}:{}", f[0], f[1]) != key {
                    continue;
                }
                found = true;
                accumulate(&mut raw, f);
            }
            if found {
                return raw;
            }
        }

        let mut raw = Raw::default();
        for f in &lines {
            let name = f[2];
            if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") {
                continue;
            }
            if !Path::new("/sys/block").join(name).exists() {
                continue;
            }
            accumulate(&mut raw, f);
        }
        raw
    }

    pub(super) fn sample(target: Option<&str>) -> Option<DiskIo> {
        let key = target.unwrap_or(GLOBAL_KEY).to_string();
        let cur = read_raw(target);
        let now = Instant::now();
        let mutex = PREV.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let Some((prev_at, prev)) = guard.get(&key).copied() else {
            guard.insert(key, (now, cur));
            return None;
        };
        guard.insert(key, (now, cur));

        let dt = now.duration_since(prev_at).as_secs_f64();
        if dt <= 0.0 {
            return Some(DiskIo::default());
        }
        let read_kbps = cur.read_bytes.saturating_sub(prev.read_bytes) as f64 / 1024.0 / dt;
        let write_kbps = cur.write_bytes.saturating_sub(prev.write_bytes) as f64 / 1024.0 / dt;
        let busy_ms = (cur.busy_ms - prev.busy_ms).max(0.0);
        let percent = (busy_ms / (dt * 1000.0) * 100.0).clamp(0.0, 100.0);
        Some(DiskIo {
            read_kbps,
            write_kbps,
            percent,
        })
    }
}

#[cfg(windows)]
mod imp {
    use super::{DiskIo, GLOBAL_KEY};
    use std::collections::HashMap;
    use std::path::{Component, Path, Prefix};
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
        PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE,
        PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    };

    struct Query {
        query: PDH_HQUERY,
        read: PDH_HCOUNTER,
        write: PDH_HCOUNTER,
        busy: PDH_HCOUNTER,
    }

    // PDH 句柄只在持锁期间使用，跨线程传递安全。
    unsafe impl Send for Query {}

    enum State {
        Uninit,
        Failed,
        Ready(Query),
    }

    /// 每个目标磁盘各自一份 PDH 查询：key 为盘符（如 "E:"），全盘用 GLOBAL_KEY。
    static STATE: OnceLock<Mutex<HashMap<String, State>>> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 从路径里取盘符（如 "E:"）；UNC / 相对路径返回 None。
    pub(super) fn disk_of(path: &Path) -> Option<String> {
        for c in path.components() {
            if let Component::Prefix(pre) = c {
                match pre.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        return Some(format!("{}:", letter as char));
                    }
                    _ => {}
                }
            }
        }
        None
    }

    type CounterPaths = (Vec<u16>, Vec<u16>, Vec<u16>);

    fn counter_paths(target: Option<&str>) -> CounterPaths {
        let base = match target {
            Some(drive) => format!(r"\LogicalDisk({drive})"),
            None => r"\PhysicalDisk(_Total)".to_string(),
        };
        (
            wide(&format!(r"{base}\Disk Read Bytes/sec")),
            wide(&format!(r"{base}\Disk Write Bytes/sec")),
            wide(&format!(r"{base}\% Disk Time")),
        )
    }

    impl Query {
        /// 打开 PDH 查询并登记读写速率与繁忙度计数器。
        /// 单盘计数器不可用（如 LogicalDisk 被禁用）时回退全盘计数器。
        fn open(target: Option<&str>) -> Option<Self> {
            fn open_paths(paths: &CounterPaths) -> Option<Query> {
                unsafe {
                    let mut query: PDH_HQUERY = std::ptr::null_mut();
                    if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                        return None;
                    }
                    let mut read: PDH_HCOUNTER = std::ptr::null_mut();
                    let mut write: PDH_HCOUNTER = std::ptr::null_mut();
                    let mut busy: PDH_HCOUNTER = std::ptr::null_mut();
                    let ok = PdhAddEnglishCounterW(query, paths.0.as_ptr(), 0, &mut read) == 0
                        && PdhAddEnglishCounterW(query, paths.1.as_ptr(), 0, &mut write) == 0
                        && PdhAddEnglishCounterW(query, paths.2.as_ptr(), 0, &mut busy) == 0;
                    if !ok {
                        PdhCloseQuery(query);
                        return None;
                    }
                    Some(Query {
                        query,
                        read,
                        write,
                        busy,
                    })
                }
            }

            let primary = counter_paths(target);
            if let Some(q) = open_paths(&primary) {
                return Some(q);
            }
            if target.is_some() {
                return open_paths(&counter_paths(None));
            }
            None
        }

        /// 采集一次当前查询的全部计数器数据。
        fn collect(&mut self) -> bool {
            unsafe { PdhCollectQueryData(self.query) == 0 }
        }

        /// 读取单个计数器的格式化双精度值，状态无效时返回 None。
        fn value(counter: PDH_HCOUNTER) -> Option<f64> {
            unsafe {
                let mut val = PDH_FMT_COUNTERVALUE::default();
                if PdhGetFormattedCounterValue(
                    counter,
                    PDH_FMT_DOUBLE,
                    std::ptr::null_mut(),
                    &mut val,
                ) != 0
                {
                    return None;
                }
                if val.CStatus != PDH_CSTATUS_VALID_DATA && val.CStatus != PDH_CSTATUS_NEW_DATA {
                    return None;
                }
                Some(val.Anonymous.doubleValue)
            }
        }
    }

    impl Drop for Query {
        fn drop(&mut self) {
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    pub(super) fn sample(target: Option<&str>) -> Option<DiskIo> {
        let key = target.unwrap_or(GLOBAL_KEY).to_string();
        let mutex = STATE.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(key).or_insert(State::Uninit);
        if matches!(state, State::Failed) {
            return None;
        }
        if matches!(state, State::Uninit) {
            *state = match Query::open(target) {
                Some(mut q) => {
                    q.collect();
                    State::Ready(q)
                }
                None => State::Failed,
            };
            return None;
        }
        let State::Ready(q) = &mut *state else {
            return None;
        };
        if !q.collect() {
            return None;
        }
        let read_kbps = Query::value(q.read).unwrap_or(0.0).max(0.0) / 1024.0;
        let write_kbps = Query::value(q.write).unwrap_or(0.0).max(0.0) / 1024.0;
        let percent = Query::value(q.busy).unwrap_or(0.0).clamp(0.0, 100.0);
        Some(DiskIo {
            read_kbps,
            write_kbps,
            percent,
        })
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
mod imp {
    use super::DiskIo;
    use std::path::Path;

    pub(super) fn disk_of(_path: &Path) -> Option<String> {
        None
    }

    pub(super) fn sample(_target: Option<&str>) -> Option<DiskIo> {
        None
    }
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "android")))]
mod tests {
    use super::*;

    /// 连续两次采样后应返回合法的读写速率与繁忙度。
    #[test]
    fn sample_returns_rates_after_baseline() {
        let _ = sample();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let io = sample().expect("第二次采样应返回磁盘 IO 指标");
        assert!(io.read_kbps.is_finite() && io.read_kbps >= 0.0);
        assert!(io.write_kbps.is_finite() && io.write_kbps >= 0.0);
        assert!((0.0..=100.0).contains(&io.percent));
    }

    /// 按路径采样走独立的单盘基线，同样应返回合法指标。
    #[test]
    fn sample_for_path_returns_rates_after_baseline() {
        let path = std::env::current_dir().unwrap_or_default();
        let _ = sample_for(&path);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let io = sample_for(&path).expect("第二次采样应返回磁盘 IO 指标");
        assert!(io.read_kbps.is_finite() && io.read_kbps >= 0.0);
        assert!(io.write_kbps.is_finite() && io.write_kbps >= 0.0);
        assert!((0.0..=100.0).contains(&io.percent));
    }

    /// Windows 盘符解析；Linux 应能解析出 major:minor 形式。
    #[test]
    fn disk_of_resolves_target() {
        let path = std::env::current_dir().unwrap_or_default();
        let target = imp::disk_of(&path);
        if cfg!(windows) {
            let t = target.expect("Windows 下应能解析出盘符");
            assert!(t.len() == 2 && t.ends_with(':') && t.starts_with(|c: char| c.is_ascii_alphabetic()));
        } else if let Some(t) = target {
            assert!(t.contains(':'), "Linux 设备标识应形如 major:minor，实际为 {t}");
        }
    }
}
