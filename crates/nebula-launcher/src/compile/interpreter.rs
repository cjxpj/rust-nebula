//! 解释器模式：复用启动器尾部包，内嵌 `pkg/`、`start/` 与原生库。

use std::io::Write;
use std::path::{Path, PathBuf};

/// 解释器模式打包统计。
#[derive(Debug, Clone, Default)]
pub struct BundleStats {
    /// 内嵌条目数。
    pub files: usize,
    /// 压缩前原始字节数。
    pub raw_bytes: usize,
    /// 压缩后包体字节数。
    pub payload_bytes: usize,
    /// 输出可执行文件总字节数。
    pub output_bytes: usize,
}

/// 递归收集目录下的文件，条目名带 `top/` 前缀（跳过点文件）。
pub(crate) fn collect_root(root: &Path, top: &str) -> Result<Vec<(String, PathBuf)>, String> {
    if !root.is_dir() {
        return Err(format!("目录不存在：{}", root.display()));
    }
    let mut out = Vec::new();
    walk(root, root, top, &mut out)?;
    Ok(out)
}

fn walk(
    root: &Path,
    dir: &Path,
    top: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("读取目录失败：{e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(root, &path, top, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "路径不在根目录内")?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((format!("{top}/{rel}"), path));
        }
    }
    Ok(())
}

/// 原生库在启动器同目录里的文件名：`nebula_jni.dll` 统一改名为 `nebula.dll`，
/// `libnebula_jni.so` 改成 `libnebula.so`；已是 `nebula*` 的原样保留。
pub(crate) fn dll_entry_name(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("原生库文件名无效：{}", path.display()))?;
    Ok(name.replace("nebula_jni", "nebula"))
}

/// 把条目表编码成完整包体（条目表 + 整包 zstd 压缩）；返回包体与统计。
pub(crate) fn encode_bundle(
    mut files: Vec<(String, Vec<u8>)>,
    compress: bool,
) -> Result<(Vec<u8>, usize), String> {
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut body: Vec<u8> = Vec::new();
    body.extend((files.len() as u32).to_le_bytes());
    let mut raw_total = 0usize;
    for (rel, raw) in &files {
        if rel.len() > u16::MAX as usize {
            return Err(format!("条目名过长：{rel}"));
        }
        raw_total += raw.len();
        body.extend((rel.len() as u16).to_le_bytes());
        body.extend(rel.as_bytes());
        body.extend((raw.len() as u64).to_le_bytes());
        body.extend(raw);
    }
    let packed = if compress {
        zstd::stream::encode_all(&body[..], 19).map_err(|e| e.to_string())?
    } else {
        body
    };
    Ok((packed, raw_total))
}

/// 旧版 `nebula-pack` 入口：把目录 / 原生库打包追加到未打包启动器尾部。
pub fn pack_bundle_file(
    launcher: &Path,
    out: &Path,
    pkg: Option<&Path>,
    start: Option<&Path>,
    dll: Option<&Path>,
    compress: bool,
) -> Result<BundleStats, String> {
    if pkg.is_none() && start.is_none() && dll.is_none() {
        return Err("至少需要 --pkg、--start 或 --dll".to_string());
    }
    let launcher_bytes = std::fs::read(launcher).map_err(|e| format!("读取启动器失败：{e}"))?;
    if crate::compile::bytecode::tail_payload_len(&launcher_bytes, &crate::bundle::MAGIC).is_some() {
        return Err("该启动器已内嵌过运行库，请使用未打包的原始启动器".to_string());
    }
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    if let Some(dir) = pkg {
        paths.extend(collect_root(dir, "pkg")?);
    }
    if let Some(dir) = start {
        paths.extend(collect_root(dir, "start")?);
    }
    if let Some(path) = dll {
        if !path.is_file() {
            return Err(format!("原生库不存在：{}", path.display()));
        }
        paths.push((format!("native/{}", dll_entry_name(path)?), path.to_path_buf()));
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(paths.len());
    let mut raw_bytes = 0usize;
    for (rel, path) in &paths {
        let raw = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        raw_bytes += raw.len();
        files.push((rel.clone(), raw));
    }
    if files.is_empty() {
        return Err("内嵌内容为空".to_string());
    }
    let count = files.len();
    let (packed, _) = encode_bundle(files, compress)?;
    let payload_bytes = packed.len();
    let method = if compress { 1u8 } else { 0u8 };
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
        }
    }
    let mut f = std::fs::File::create(out).map_err(|e| format!("创建输出失败：{e}"))?;
    f.write_all(&launcher_bytes).map_err(|e| e.to_string())?;
    f.write_all(&packed).map_err(|e| e.to_string())?;
    f.write_all(&(packed.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(&[method]).map_err(|e| e.to_string())?;
    f.write_all(crate::bundle::MAGIC).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;
    Ok(BundleStats {
        files: count,
        raw_bytes,
        payload_bytes,
        output_bytes: launcher_bytes.len() + payload_bytes,
    })
}
