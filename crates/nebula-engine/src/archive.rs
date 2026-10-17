//! 通用压缩归档工具（zip 打包 / 解包）。
//!
//! 与「词库编译器」无关的通用能力：供控制面板导出内嵌文档、安装离线扩展包等使用。
//! 词库编译（打包为单文件运行器）已移至插件 `nebula-plugin-dic-build`。

use std::io::Write;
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
pub fn unzip(zip_path: &str, dir: &str) -> Result<usize, String> {
    let f = std::fs::File::open(zip_path).map_err(|e| format!("打开 {} 失败：{}", zip_path, e))?;
    let mut zf = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut n = 0usize;
    for i in 0..zf.len() {
        let mut entry = zf.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name.contains("..") {
            continue;
        }
        let target = Path::new(dir).join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}
