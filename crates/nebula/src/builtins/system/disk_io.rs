//! 磁盘 IO 采样：汇总整盘读写速率（KB/s）与繁忙百分比（0~100）。
//!
//! 速率按相邻两次采样之间的增量计算，因此首次调用只建立基线并返回空值。

/// 相邻两次采样之间汇总出的磁盘 IO 指标。
#[derive(Clone, Copy, Default)]
pub(crate) struct DiskIo {
    pub read_kbps: f64,
    pub write_kbps: f64,
    pub percent: f64,
}

/// 取一次当前系统磁盘 IO 指标；没有上一次基线或平台不支持时返回 None。
pub(crate) fn sample() -> Option<DiskIo> {
    imp::sample()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use super::DiskIo;
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    #[derive(Clone, Copy, Default)]
    struct Raw {
        read_bytes: u64,
        write_bytes: u64,
        busy_ms: f64,
    }

    static PREV: OnceLock<Mutex<Option<(Instant, Raw)>>> = OnceLock::new();

    /// 从 /proc/diskstats 汇总整盘（排除分区、loop、ram）的累计读写与繁忙时间。
    fn read_raw() -> Raw {
        let Ok(text) = std::fs::read_to_string("/proc/diskstats") else {
            return Raw::default();
        };
        let mut raw = Raw::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 14 {
                continue;
            }
            let name = f[2];
            if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") {
                continue;
            }
            if !std::path::Path::new("/sys/block").join(name).exists() {
                continue;
            }
            let sectors_read: u64 = f[5].parse().unwrap_or(0);
            let sectors_written: u64 = f[9].parse().unwrap_or(0);
            let io_ticks: u64 = f[12].parse().unwrap_or(0);
            raw.read_bytes += sectors_read.saturating_mul(512);
            raw.write_bytes += sectors_written.saturating_mul(512);
            raw.busy_ms += io_ticks as f64;
        }
        raw
    }

    pub(super) fn sample() -> Option<DiskIo> {
        let cur = read_raw();
        let now = Instant::now();
        let mutex = PREV.get_or_init(|| Mutex::new(None));
        let mut guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
        let Some((prev_at, prev)) = *guard else {
            *guard = Some((now, cur));
            return None;
        };
        *guard = Some((now, cur));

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
    use super::DiskIo;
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

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl Query {
        /// 打开 PDH 查询并登记物理磁盘读写速率与繁忙度计数器。
        fn open() -> Option<Self> {
            unsafe {
                let mut query: PDH_HQUERY = std::ptr::null_mut();
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let mut read: PDH_HCOUNTER = std::ptr::null_mut();
                let mut write: PDH_HCOUNTER = std::ptr::null_mut();
                let mut busy: PDH_HCOUNTER = std::ptr::null_mut();
                let read_path = wide(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec");
                let write_path = wide(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec");
                let busy_path = wide(r"\PhysicalDisk(_Total)\% Disk Time");
                let ok = PdhAddEnglishCounterW(query, read_path.as_ptr(), 0, &mut read) == 0
                    && PdhAddEnglishCounterW(query, write_path.as_ptr(), 0, &mut write) == 0
                    && PdhAddEnglishCounterW(query, busy_path.as_ptr(), 0, &mut busy) == 0;
                if !ok {
                    PdhCloseQuery(query);
                    return None;
                }
                Some(Self {
                    query,
                    read,
                    write,
                    busy,
                })
            }
        }

        /// 采集一次当前查询的全部计数器数据。
        fn collect(&self) -> bool {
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

    pub(super) fn sample() -> Option<DiskIo> {
        let mutex = STATE.get_or_init(|| Mutex::new(State::Uninit));
        let mut state = mutex.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, State::Uninit) {
            *state = match Query::open() {
                Some(q) => {
                    q.collect();
                    State::Ready(q)
                }
                None => State::Failed,
            };
            return None;
        }
        let State::Ready(q) = &*state else {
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

    pub(super) fn sample() -> Option<DiskIo> {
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
}
