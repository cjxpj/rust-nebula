//! 单文件运行时包（追加在启动器 exe 尾部）。
//!
//! 尾部布局：`[启动器本体][包体][u64 包体长度][16 字节 MAGIC]`。
//! 包体：`[u32 条目数]` + 逐条 `[u16 名称长度][名称][u64 原始长度][u64 压缩长度][u8 方式][数据]`。
//! 方式：0 = 原样存储，1 = deflate（每个 DLL / 资源单独压缩）。

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 16] = b"NEBULABUNDLE-V1\0";
const FOOTER_LEN: usize = 8 + MAGIC.len();

/// 包内一个文件。
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
    pub raw_len: usize,
}

/// 读取启动器自身尾部的包；没有追加包时返回 `None`。
pub fn read_self() -> Result<Option<(Vec<u8>, Vec<Entry>)>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let data = std::fs::read(&exe).map_err(|e| format!("读取自身失败：{e}"))?;
    parse(&data)
}

/// 从给定字节中解析尾部包（测试 / 工具复用）。
pub fn parse(data: &[u8]) -> Result<Option<(Vec<u8>, Vec<Entry>)>, String> {
    if data.len() < FOOTER_LEN + 1 {
        return Ok(None);
    }
    let (body, footer) = data.split_at(data.len() - FOOTER_LEN);
    // 尾部布局：`[u64 包体长度][MAGIC]`。
    if &footer[8..] != MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(footer[..8].try_into().map_err(|_| "包长度字段损坏")?) as usize;
    if len == 0 || len > body.len() {
        return Err("包长度非法".to_string());
    }
    let bundle = body[body.len() - len..].to_vec();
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
        let comp_len = read_u64(bundle, &mut cur)? as usize;
        let method = read_u8(bundle, &mut cur)?;
        let payload = read_slice(bundle, &mut cur, comp_len)?;
        let data = match method {
            0 => payload.to_vec(),
            1 => {
                let mut decoder = flate2::read::DeflateDecoder::new(payload);
                let mut buf = Vec::with_capacity(raw_len);
                decoder
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("解压 {name} 失败：{e}"))?;
                buf
            }
            other => return Err(format!("条目 {name} 使用了未知压缩方式 {other}")),
        };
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

fn read_u8(data: &[u8], cur: &mut usize) -> Result<u8, String> {
    Ok(read_slice(data, cur, 1)?[0])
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

/// 包内容指纹（用于运行时缓存目录与增量解压）。
pub fn fingerprint(bundle: &[u8]) -> String {
    let digest = Sha256::digest(bundle);
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// 把条目解压到目录（已存在且指纹一致时跳过）。
pub fn ensure_extracted(entries: &[Entry], root: &Path, fp: &str) -> Result<(), String> {
    let marker = root.join(".complete");
    if marker.is_file() {
        if let Ok(s) = std::fs::read_to_string(&marker) {
            if s.trim() == fp {
                return Ok(());
            }
        }
    }
    std::fs::create_dir_all(root)
        .map_err(|e| format!("创建运行时目录失败（{}）：{e}", root.display()))?;
    for entry in entries {
        let rel = safe_rel(&entry.name)?;
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &entry.data)
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    }
    std::fs::write(&marker, fp).map_err(|e| format!("写入完成标记失败：{e}"))?;
    Ok(())
}

/// 把条目写到指定目录（`--extract-sdk`）。
pub fn extract_to(entries: &[Entry], root: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("创建目录失败：{e}"))?;
    let mut written = Vec::new();
    for entry in entries {
        let rel = safe_rel(&entry.name)?;
        let path = root.join(&rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &entry.data)
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// 拒绝绝对路径 / `..` / 盘符，保证条目只落在目标目录内。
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
