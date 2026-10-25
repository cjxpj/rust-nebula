//! 通用压缩归档工具（zip 打包 / 解包）。
//!
//! 与「词库编译器」无关的通用能力：供控制面板导出内嵌文档、安装离线扩展包等使用。
//! 词库编译（打包为单文件运行器）已移至插件 `nebula-plugin-dic-build`。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// 递归打包目录为 zip，返回写入条目数。
pub fn zip_dir(dir: &str, out_zip: &str) -> Result<usize, String> {
    let root = Path::new(dir);
    if !root.is_dir() {
        return Err(format!("目录不存在：{}", dir));
    }
    if let Some(p) = Path::new(out_zip).parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let file =
        std::fs::File::create(out_zip).map_err(|e| format!("创建 {} 失败：{}", out_zip, e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut n = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).map_err(|e| e.to_string())? {
            let p = entry.map_err(|e| e.to_string())?.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let rel: PathBuf = p
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_path_buf();
            let name = rel.to_string_lossy().replace('\\', "/");
            zw.start_file(name, opts).map_err(|e| e.to_string())?;
            let data = std::fs::read(&p).map_err(|e| e.to_string())?;
            zw.write_all(&data).map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    zw.finish().map_err(|e| e.to_string())?;
    Ok(n)
}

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

/// 解压 zip 到目录，返回解出条目数（供「扩展部署」安装离线包）。
///
/// 安全约束：
/// - 只接受可安全拼接到目标目录内的相对路径（`entry.enclosed_name()`），
///   拒绝 `../`、绝对路径、Windows 盘符 / UNC —— 否则恶意压缩包可写到目标目录之外；
/// - 限制条目数与解压总字节数，避免 zip 炸弹打满磁盘。
pub fn unzip(zip_path: &str, dir: &str) -> Result<usize, String> {
    /// 解压条目数上限。
    const MAX_ENTRIES: usize = 100_000;
    /// 单个条目解压后字节上限（512 MiB）。
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    /// 解压后总字节上限（2 GiB）。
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
        // `enclosed_name` 已排除绝对路径与 `..` 越权；无法安全落位的条目直接拒绝。
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!("压缩包包含非法路径：{}", entry.name()));
        };
        // 符号链接条目一律拒绝：解压后可能被用来跳出目标目录。
        if entry
            .unix_mode()
            .is_some_and(|m| m & 0o170000 == 0o120000)
        {
            return Err(format!("压缩包包含符号链接条目：{}", entry.name()));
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
        // 按**实际解压字节**限流：压缩包头里声明的 size 不可信（可伪造以绕过总量上限）。
        let copied = std::io::copy(
            &mut (&mut entry).take(MAX_ENTRY_BYTES + 1),
            &mut out,
        )
        .map_err(|e| e.to_string())?;
        drop(out);
        if copied > MAX_ENTRY_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(format!("条目解压后体积超出限制：{}", entry.name()));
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

    /// 越权条目（`../` / 绝对路径）必须被拒绝，且不得写到目标目录之外。
    #[test]
    fn unzip_rejects_path_traversal() {
        let dir = temp_dir("trav");
        for name in ["../evil.txt", "/evil_abs.txt"] {
            let zip_path = dir.join("evil.zip");
            let bytes = zip_files(&[(name.to_string(), b"x".to_vec())]).unwrap();
            std::fs::write(&zip_path, &bytes).unwrap();
            let out = dir.join("out");
            let r = unzip(zip_path.to_str().unwrap(), out.to_str().unwrap());
            assert!(r.is_err(), "越权条目应被拒绝：{name}");
            assert!(!dir.join("evil.txt").exists(), "不得写到上级目录：{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
