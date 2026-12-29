use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 16] = b"NEBULABUNDLE-V2\0";
/// 尾部：包体长度 u64 + 压缩方式 u8 + 魔数。
const FOOTER_LEN: usize = 8 + 1 + MAGIC.len();

pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
    pub raw_len: usize,
}

/// 读取启动器自身尾部的内嵌包；没有追加包时返回 None。
#[allow(clippy::type_complexity)]
pub fn read_self() -> Result<Option<(Vec<u8>, Vec<Entry>)>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let data = std::fs::read(&exe).map_err(|e| format!("读取自身失败：{e}"))?;
    parse(&data)
}

/// 开发构建（cargo build，未追加包）的内嵌资源：编译期把 `assets/` 打进二进制，
/// 让正常启动路径与打包后的 exe 行为一致。发布构建由 `nebula-pack` 追加包体，不启用。
#[cfg(debug_assertions)]
pub fn dev_entries() -> Vec<Entry> {
    fn walk(dir: &include_dir::Dir<'_>, out: &mut Vec<Entry>) {
        for file in dir.files() {
            let data = file.contents().to_vec();
            out.push(Entry {
                name: file.path().to_string_lossy().replace('\\', "/"),
                raw_len: data.len(),
                data,
            });
        }
        for child in dir.dirs() {
            walk(child, out);
        }
    }

    static DEV_ASSETS: include_dir::Dir<'static> =
        include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");
    let mut out = Vec::new();
    walk(&DEV_ASSETS, &mut out);
    out
}

/// 从给定字节中解析尾部包（测试 / 工具复用）。
#[allow(clippy::type_complexity)]
pub fn parse(data: &[u8]) -> Result<Option<(Vec<u8>, Vec<Entry>)>, String> {
    if data.len() < FOOTER_LEN + 1 {
        return Ok(None);
    }
    let (body, footer) = data.split_at(data.len() - FOOTER_LEN);
    if &footer[9..] != MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(footer[..8].try_into().map_err(|_| "包长度字段损坏")?) as usize;
    let method = footer[8];
    if len == 0 || len > body.len() {
        return Err("包长度非法".to_string());
    }
    let payload = &body[body.len() - len..];
    let bundle = match method {
        0 => payload.to_vec(),
        1 => zstd::stream::decode_all(payload).map_err(|e| format!("解压包体失败：{e}"))?,
        other => return Err(format!("未知的包压缩方式 {other}")),
    };
    let entries = decode(&bundle)?;
    Ok(Some((bundle, entries)))
}

/// 解析包体。
fn decode(bundle: &[u8]) -> Result<Vec<Entry>, String> {
    let mut cur = 0usize;
    let count = read_u32(bundle, &mut cur)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let name_len = read_u16(bundle, &mut cur)? as usize;
        let name = std::str::from_utf8(read_slice(bundle, &mut cur, name_len)?)
            .map_err(|_| "条目名不是 UTF-8")?
            .to_string();
        let raw_len = read_u64(bundle, &mut cur)? as usize;
        let data = read_slice(bundle, &mut cur, raw_len)?.to_vec();
        out.push(Entry {
            name,
            data,
            raw_len,
        });
    }
    Ok(out)
}

fn read_slice<'a>(data: &'a [u8], cur: &mut usize, len: usize) -> Result<&'a [u8], String> {
    let end = cur.checked_add(len).ok_or("包偏移溢出")?;
    if end > data.len() {
        return Err("包体被截断".to_string());
    }
    let s = &data[*cur..end];
    *cur = end;
    Ok(s)
}

fn read_u16(data: &[u8], cur: &mut usize) -> Result<u16, String> {
    let s = read_slice(data, cur, 2)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], cur: &mut usize) -> Result<u32, String> {
    let s = read_slice(data, cur, 4)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64(data: &[u8], cur: &mut usize) -> Result<u64, String> {
    let s = read_slice(data, cur, 8)?;
    let mut b = [0u8; 8];
    b.copy_from_slice(s);
    Ok(u64::from_le_bytes(b))
}

/// 把条目释放到目录（是否重复释放由调用方按目录是否存在决定）。
pub fn ensure_extracted(entries: &[Entry], root: &Path) -> Result<(), String> {
    std::fs::create_dir_all(root)
        .map_err(|e| format!("创建释放目录失败（{}）：{e}", root.display()))?;
    for entry in entries {
        let rel = safe_rel(&entry.name)?;
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &entry.data)
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    }
    Ok(())
}

/// 拒绝绝对路径 / .. / 盘符，保证条目只落在目标目录内。
fn safe_rel(name: &str) -> Result<String, String> {
    let rel = name.replace('\\', "/");
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains(':')
        || rel
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(format!("包内路径非法：{name}"));
    }
    Ok(rel)
}

/// 只释放名字以 `prefix/` 开头的条目（用于按版本更新某个子目录）。
pub fn ensure_extracted_subset(entries: &[Entry], root: &Path, prefix: &str) -> Result<(), String> {
    let want = format!("{}/", prefix.trim_end_matches('/'));
    std::fs::create_dir_all(root)
        .map_err(|e| format!("创建释放目录失败（{}）：{e}", root.display()))?;
    for entry in entries {
        if !entry.name.replace('\\', "/").starts_with(&want) {
            continue;
        }
        let rel = safe_rel(&entry.name)?;
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &entry.data)
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    }
    Ok(())
}

/// 库升级时「彻底覆盖」的结果统计。
pub struct PruneReport {
    /// 已删除的旧文件数。
    pub removed: usize,
    /// 删不掉的文件（被占用 / 权限不足），只提示，不阻断启动。
    pub failed: Vec<String>,
}

/// 删除本地 `<prefix>/` 子树里「内嵌清单已经没有」的文件，并自底向上清掉空目录。
///
/// 只动 `prefix` 子树：`pkg/` 下用户自建、内嵌清单里根本没有的库不受影响。
/// 升级必须先 prune 再释放——只写同名文件的话，改过名/删掉的文档与子包会一直留在
/// 用户机器上，`$引入 旧子包` 仍然能读到，等于版本号涨了但内容没变干净。
pub fn prune_subset(entries: &[Entry], root: &Path, prefix: &str) -> Result<PruneReport, String> {
    let mut report = PruneReport {
        removed: 0,
        failed: Vec::new(),
    };
    let subtree = root.join(safe_rel(prefix)?);
    // 用 symlink_metadata：子树本身若是链接，宁可不动，也不顺着链接删到目录外。
    match std::fs::symlink_metadata(&subtree) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(report),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(report),
        Err(e) => return Err(format!("读取 {} 失败：{e}", subtree.display())),
    }

    let want = format!("{}/", prefix.trim_end_matches('/'));
    let keep: HashSet<String> = entries
        .iter()
        .map(|e| e.name.replace('\\', "/"))
        .filter(|name| name.starts_with(&want))
        .collect();

    // 子树根不参与删目录：马上还要往里写文件，删了纯属多此一举。
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![subtree];
    while let Some(dir) = stack.pop() {
        let listing =
            std::fs::read_dir(&dir).map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?;
        for item in listing {
            let item = item.map_err(|e| format!("遍历 {} 失败：{e}", dir.display()))?;
            let path = item.path();
            // 链接（含目录链接）按「文件」处理：删掉的只是链接本身。
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
            if meta.is_dir() {
                dirs.push(path.clone());
                stack.push(path);
                continue;
            }
            if keep.contains(&rel_name(root, &path)?) {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => report.removed += 1,
                Err(e) => report.failed.push(format!("{}：{e}", path.display())),
            }
        }
    }

    // 先深后浅，删完文件的空目录一并回收；非空目录 remove_dir 会失败，忽略即可。
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(report)
}

/// 路径相对 `root` 的规范名（`/` 分隔），形状与 `Entry::name` 一致。
fn rel_name(root: &Path, path: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| format!("路径不在目标目录内：{}", path.display()))?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Ok(parts.join("/"))
}

/// 从内嵌条目的 `<prefix>/nebula.ini` 里读 `版本`。
pub fn embedded_version(entries: &[Entry], prefix: &str) -> Option<String> {
    let want = format!("{}/nebula.ini", prefix.trim_end_matches('/'));
    let entry = entries
        .iter()
        .find(|e| e.name.replace('\\', "/") == want)?;
    manifest_version(&String::from_utf8_lossy(&entry.data))
}

/// 从 ini 文本里取 `版本 = x.y.z`。
pub fn manifest_version(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "版本" {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// 语义化版本比较：`a` 比 `b` 新返回 true。按 `.` 分段比数字，缺失段按 0。
pub fn version_newer(a: &str, b: &str) -> bool {
    let pa: Vec<u32> = a.split('.').filter_map(|x| x.trim().parse().ok()).collect();
    let pb: Vec<u32> = b.split('.').filter_map(|x| x.trim().parse().ok()).collect();
    for i in 0..pa.len().max(pb.len()) {
        let x = *pa.get(i).unwrap_or(&0);
        let y = *pb.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}
