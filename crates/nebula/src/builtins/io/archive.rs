//! 压缩包只读能力：zip 解压与 zip / tar.gz 条目列表。
//!
//! zip 解压直接在本模块完成（路径穿越 / 符号链接 / 体积限制防护）；
//! `压缩包列表` 只读取归档目录，不解压正文。
//! 本模块只在非 wasm 目标注册（与 net/http 等文件 IO 内置一致）。

use std::io::Read;
use std::path::Path;

use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

type E = crate::base::error::EngineError;

/// 沙箱下所有涉及磁盘的入口都要过守卫（与 zip.rs 一致），否则压缩内置会成为沙箱外的读写通道。
fn guard(raw: &str) -> Result<(), E> {
    crate::security::sandbox::guard_path_arg(raw)
}

/// 解压 zip 到目录，返回解出条目数（供模糊测试复用）。
///
/// 拒绝路径穿越与符号链接条目，并限制条目数 / 单条与总体积。
#[cfg_attr(not(feature = "fuzz-support"), allow(dead_code))]
pub(crate) fn unzip(zip_path: &str, dir: &str) -> Result<usize, E> {
    const MAX_ENTRIES: usize = 100_000;
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

    let f =
        std::fs::File::open(zip_path).map_err(|e| err(format!("打开 {} 失败：{}", zip_path, e)))?;
    let mut zf = zip::ZipArchive::new(f).map_err(|e| err(e.to_string()))?;
    if zf.len() > MAX_ENTRIES {
        return Err(err(format!("压缩包条目过多（{}）", zf.len())));
    }
    std::fs::create_dir_all(dir).map_err(|e| err(e.to_string()))?;
    let mut n = 0usize;
    let mut total: u64 = 0;
    for i in 0..zf.len() {
        let mut entry = zf.by_index(i).map_err(|e| err(e.to_string()))?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(err(format!(
                "压缩包包含非法路径：{}",
                String::from_utf8_lossy(entry.name_raw())
            )));
        };
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(err(format!(
                "压缩包包含符号链接条目：{}",
                String::from_utf8_lossy(entry.name_raw())
            )));
        }
        let target = Path::new(dir).join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| err(e.to_string()))?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| err(e.to_string()))?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| err(e.to_string()))?;
        let copied = std::io::copy(&mut (&mut entry).take(MAX_ENTRY_BYTES + 1), &mut out)
            .map_err(|e| err(e.to_string()))?;
        drop(out);
        if copied > MAX_ENTRY_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(err(format!(
                "条目解压后体积超出限制：{}",
                String::from_utf8_lossy(entry.name_raw())
            )));
        }
        total = total.saturating_add(copied);
        if total > MAX_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(err("压缩包解压后体积超出限制"));
        }
        n += 1;
    }
    Ok(n)
}

// ---- tar.gz 目录读取 ----

const TAR_BLOCK: usize = 512;

fn parse_octal(field: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(field).ok()?;
    let s = s.trim_matches(|c| c == '\0' || c == ' ');
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

/// `压缩包列表 压缩包路径`：返回条目名 JSON 数组。
fn list(d: &mut DicInputs) -> Result<Value, E> {
    let archive_path = d.inputs.string(1);
    guard(&archive_path)?;
    let lower = archive_path.to_ascii_lowercase();
    let mut names: Vec<String> = Vec::new();
    if lower.ends_with(".zip") {
        let file = std::fs::File::open(&archive_path)
            .map_err(|e| err(format!("打开 {} 失败：{}", archive_path, e)))?;
        let mut zf = zip::ZipArchive::new(file).map_err(|e| err(e.to_string()))?;
        for i in 0..zf.len() {
            let entry = zf.by_index(i).map_err(|e| err(e.to_string()))?;
            names.push(entry.name().map_err(|e| err(e.to_string()))?.to_string());
        }
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = std::fs::File::open(&archive_path)
            .map_err(|e| err(format!("打开 {} 失败：{}", archive_path, e)))?;
        let dec = flate2::read::GzDecoder::new(file);
        let mut r = std::io::BufReader::new(dec);
        loop {
            let mut h = [0u8; TAR_BLOCK];
            match r.read_exact(&mut h) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(err(e.to_string())),
            }
            if h.iter().all(|&b| b == 0) {
                break;
            }
            let nb: Vec<u8> = h[..100].iter().take_while(|&&b| b != 0).copied().collect();
            let name = String::from_utf8_lossy(&nb).into_owned();
            // size 解析失败不能按 0 跳过：后面的数据块会整体错位，列表随之出错。
            let size = parse_octal(&h[124..136])
                .ok_or_else(|| err(format!("tar 条目大小非法：{}", name)))?;
            names.push(name);
            let pad = (TAR_BLOCK - (size as usize % TAR_BLOCK)) % TAR_BLOCK;
            let mut sink = [0u8; TAR_BLOCK];
            std::io::copy(&mut (&mut r).take(size), &mut std::io::sink())
                .map_err(|e| err(e.to_string()))?;
            if pad > 0 {
                r.read_exact(&mut sink[..pad])
                    .map_err(|e| err(e.to_string()))?;
            }
        }
    } else {
        return Err(err("无法识别压缩格式"));
    }
    Ok(Value::List(std::sync::Arc::new(
        names.into_iter().map(Value::Str).collect(),
    )))
}

pub fn register() {
    reg("压缩包列表", 1, false, list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "nebula_builtin_archive_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.subsec_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut zw, data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn unzip_round_trip_and_rejects_traversal() {
        let dir = temp_dir("unzip");
        let zip_path = dir.join("ok.zip");
        std::fs::write(&zip_path, zip_bytes(&[("a/b.txt", b"hi")])).unwrap();
        let out = dir.join("out");
        assert_eq!(
            unzip(zip_path.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            1
        );
        assert_eq!(std::fs::read(out.join("a/b.txt")).unwrap(), b"hi");

        let evil = dir.join("evil.zip");
        std::fs::write(&evil, zip_bytes(&[("../evil.txt", b"x")])).unwrap();
        assert!(unzip(evil.to_str().unwrap(), out.to_str().unwrap()).is_err());
        assert!(!dir.join("evil.txt").exists(), "不得写到上级目录");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
