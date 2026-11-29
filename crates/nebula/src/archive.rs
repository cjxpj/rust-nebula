use std::io::{Read, Write};
use std::path::Path;

/// 把内存中的文件集合打包为 zip 字节（供内嵌资源打包下载，如控制面板导出内置文档）。
pub fn zip_files(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(name.as_str(), opts)
                .map_err(|e| e.to_string())?;
            zw.write_all(data).map_err(|e| e.to_string())?;
        }
        zw.finish().map_err(|e| e.to_string())?;
    }
    Ok(buf.into_inner())
}

/// 解压 zip 到目录，返回解出条目数（供「库管理」安装 GitHub 压缩包）。
pub fn unzip(zip_path: &str, dir: &str) -> Result<usize, String> {
    const MAX_ENTRIES: usize = 100_000;
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

    let f = std::fs::File::open(zip_path).map_err(|e| format!("打开 {} 失败：{}", zip_path, e))?;
    let mut zf = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    if zf.len() > MAX_ENTRIES {
        return Err(format!("压缩包条目过多（{}）", zf.len()));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut n = 0usize;
    let mut total: u64 = 0;
    for i in 0..zf.len() {
        let mut entry = zf.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!(
                "压缩包包含非法路径：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
        };
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(format!(
                "压缩包包含符号链接条目：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
        }
        let target = Path::new(dir).join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut (&mut entry).take(MAX_ENTRY_BYTES + 1), &mut out)
            .map_err(|e| e.to_string())?;
        drop(out);
        if copied > MAX_ENTRY_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(format!(
                "条目解压后体积超出限制：{}",
                String::from_utf8_lossy(entry.name_raw())
            ));
        }
        total = total.saturating_add(copied);
        if total > MAX_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err("压缩包解压后体积超出限制".to_string());
        }
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "nebula_archive_{}_{}_{}",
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

    /// 普通压缩包可正常解出。
    #[test]
    fn unzip_round_trip() {
        let dir = temp_dir("ok");
        let zip_path = dir.join("ok.zip");
        let bytes = zip_files(&[("a/b.txt".to_string(), b"hi".to_vec())]).unwrap();
        std::fs::write(&zip_path, &bytes).unwrap();
        let out = dir.join("out");
        assert_eq!(
            unzip(zip_path.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            1
        );
        assert_eq!(std::fs::read(out.join("a/b.txt")).unwrap(), b"hi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 越权条目（`..` 必须拒绝；绝对路径由 zip 库改写为相对路径）不得写到目标目录之外。
    #[test]
    fn unzip_rejects_path_traversal() {
        let dir = temp_dir("trav");
        let zip_path = dir.join("evil.zip");
        let out = dir.join("out");

        let bytes = zip_files(&[("../evil.txt".to_string(), b"x".to_vec())]).unwrap();
        std::fs::write(&zip_path, &bytes).unwrap();
        assert!(
            unzip(zip_path.to_str().unwrap(), out.to_str().unwrap()).is_err(),
            "含 .. 的条目应被拒绝"
        );
        assert!(!dir.join("evil.txt").exists(), "不得写到上级目录");

        // zip 9 会把绝对路径条目改写为相对路径：允许解出，但必须落在目标目录内。
        let bytes = zip_files(&[("/evil_abs.txt".to_string(), b"x".to_vec())]).unwrap();
        std::fs::write(&zip_path, &bytes).unwrap();
        let _ = unzip(zip_path.to_str().unwrap(), out.to_str().unwrap());
        assert!(!dir.join("evil_abs.txt").exists(), "不得写到上级目录");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
