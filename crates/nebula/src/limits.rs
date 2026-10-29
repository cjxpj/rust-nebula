//! 单次分配上限：保护文件整读、JSON 解析、文本重复与数组创建等入口。
//!
//! 这一层限制单次分配，并把通过的字节数计入 [crate::quota::add_alloc] 的
//! 累计内存配额（默认关闭，见 settings.rs 的 MAX_MEMORY_BYTES）。
//! 默认单次上限来自 crate::settings::MAX_ALLOCATION_BYTES（64 KiB..=1 GiB）。
//! 对不可信输入，入口应在真正分配前先检查长度；读文件还会核对元数据，
//! 避免先分配再拒绝。累计配额只统计分配、不追踪释放，也不等于进程 RSS。

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub const DEFAULT_MAX_ALLOCATION_BYTES: usize = 64 * 1024 * 1024;
pub const MIN_MAX_ALLOCATION_BYTES: usize = 64 * 1024;
pub const MAX_CONFIGURED_ALLOCATION_BYTES: usize = 1024 * 1024 * 1024;

thread_local! {
    static OVERRIDE: Cell<Option<usize>> = const { Cell::new(None) };
}

/// 当前进程的单次分配上限；线程局部覆盖优先，配置值为 0 时回退默认值。
pub fn max_allocation_bytes() -> usize {
    if let Some(n) = OVERRIDE.with(|c| c.get()) {
        return n;
    }
    let n = crate::settings::MAX_ALLOCATION_BYTES;
    if n == 0 {
        DEFAULT_MAX_ALLOCATION_BYTES
    } else {
        n.clamp(MIN_MAX_ALLOCATION_BYTES, MAX_CONFIGURED_ALLOCATION_BYTES)
    }
}

/// 在当前线程临时收紧单次分配上限，退出时恢复；供宿主测试与受限执行使用。
pub fn with_max_allocation_bytes<T>(bytes: usize, f: impl FnOnce() -> T) -> T {
    let limit = bytes.clamp(MIN_MAX_ALLOCATION_BYTES, MAX_CONFIGURED_ALLOCATION_BYTES);
    let prev = OVERRIDE.with(|c| c.replace(Some(limit)));
    let out = f();
    OVERRIDE.with(|c| c.set(prev));
    out
}

/// 解析纯字节数，或带 K/KB/KiB、M/MB/MiB、G/GB/GiB 后缀的大小。
pub fn parse_size(raw: &str) -> Option<usize> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let split = lower
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(lower.len());
    let (digits, suffix) = lower.split_at(split);
    if digits.is_empty() {
        return None;
    }
    let value = digits.parse::<u64>().ok()?;
    let factor: u64 = match suffix.trim() {
        "" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        _ => return None,
    };
    let bytes = value.checked_mul(factor)?;
    usize::try_from(bytes).ok()
}

fn check_against(bytes: usize, limit: usize, what: &str) -> Result<(), String> {
    if bytes > limit {
        return Err(format!(
            "单次分配超限：{what}需要 {bytes} 字节，上限 {limit} 字节（settings.rs 的 MAX_ALLOCATION_BYTES）"
        ));
    }
    Ok(())
}

/// 分配前检查；错误文本可直接返回给词库作者。
///
/// 先校验单次分配上限，再计入本次执行的累计内存配额；未开启累计配额时
/// 只多一次线程局部读。数组元素与文本重复都经由这里统计。
pub fn check(bytes: usize, what: &str) -> Result<(), String> {
    check_against(bytes, max_allocation_bytes(), what)?;
    crate::quota::add_alloc(bytes)
}

/// 数组元素按 f64 计算，避免在检查前先分配。
pub fn check_array_elements(count: usize) -> Result<(), String> {
    let bytes = count
        .checked_mul(std::mem::size_of::<f64>())
        .ok_or_else(|| "单次分配超限：数组元素过多".to_string())?;
    check(bytes, "数组")
}

/// 读取整文件；先看元数据，再用 take 限制实际读入量。
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    read_file_with_limit(path, max_allocation_bytes())
}

fn read_file_with_limit(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    if let Ok(meta) = file.metadata() {
        if meta.is_file() {
            let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
            if size > limit {
                return Err(too_large("读取文件", size, limit));
            }
        }
    }
    let mut buf = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err(too_large("读取文件", buf.len(), limit));
    }
    crate::quota::add_alloc(buf.len())
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidData, msg))?;
    Ok(buf)
}

fn too_large(what: &str, bytes: usize, limit: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "单次分配超限：{what}需要 {bytes} 字节，上限 {limit} 字节（settings.rs 的 MAX_ALLOCATION_BYTES）"
        ),
    )
}

/// 文本重复；先算总长度再分配。
pub fn repeat_str(text: &str, times: usize) -> Result<String, String> {
    let bytes = text
        .len()
        .checked_mul(times)
        .ok_or_else(|| "单次分配超限：文本重复结果过大".to_string())?;
    check(bytes, "文本重复")?;
    Ok(text.repeat(times))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_parser_accepts_units_and_rejects_junk() {
        assert_eq!(parse_size("65536"), Some(65536));
        assert_eq!(parse_size(" 64KB "), Some(64 * 1024));
        assert_eq!(parse_size("2MiB"), Some(2 * 1024 * 1024));
        assert_eq!(parse_size("1g"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_size("12XB"), None);
        assert_eq!(parse_size("KB"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn check_reports_limit_and_what() {
        assert!(check_against(1024, 2048, "读取文件").is_ok());
        let e = check_against(4096, 2048, "读取文件").unwrap_err();
        assert!(e.contains("单次分配超限"));
        assert!(e.contains("读取文件"));
        assert!(e.contains("4096"));
        assert!(e.contains("2048"));
    }

    #[test]
    fn array_elements_are_bounded_by_bytes() {
        assert!(check_array_elements(1024).is_ok());
        let e = check_array_elements(usize::MAX).unwrap_err();
        assert!(e.contains("数组元素过多") || e.contains("单次分配超限"));
    }

    #[test]
    fn read_file_respects_the_limit_without_reading_it_all() {
        let dir = std::env::temp_dir().join(format!(
            "nebula-alloc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.bin");
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
        let e = read_file_with_limit(&path, 1024).unwrap_err();
        assert!(e.to_string().contains("单次分配超限"));
        let ok = read_file_with_limit(&path, 8192).unwrap();
        assert_eq!(ok.len(), 4096);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeat_checks_before_allocating() {
        assert_eq!(repeat_str("ab", 3).unwrap(), "ababab");
        let e = repeat_str("abcd", usize::MAX).unwrap_err();
        assert!(e.contains("单次分配超限"));
    }
}
