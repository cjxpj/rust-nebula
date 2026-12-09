//! 通用压缩 / 解压：zip 与 tar.gz。
//!
//! zip 走引擎 `crate::archive`（已有路径穿越 / 符号链接 / 体积限制防护）；
//! tar.gz 用 flate2 + 最小 ustar 实现，解包同样做路径穿越与体积限制校验。
//! 本模块只在非 wasm 目标注册（与 net/http 等文件 IO 内置一致）。

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::funcs::{err, reg};
use crate::inputs::DicInputs;
use crate::value::Value;

type E = crate::error::EngineError;

/// 沙箱下所有涉及磁盘的入口都要过守卫（与 zip.rs 一致），否则压缩内置会成为沙箱外的读写通道。
fn guard(raw: &str) -> Result<(), E> {
    crate::sandbox::guard_path_arg(raw)
}

/// 从参数里取源路径列表：单个 JSON 数组优先，否则取所有剩余参数。
fn source_paths(d: &DicInputs, start: usize) -> Result<Vec<String>, E> {
    let first = d.inputs.string(start);
    if let Some(Value::List(items)) = crate::util::is_json_result(&first) {
        let list: Vec<String> = items.iter().map(crate::util::any_to_string).collect();
        if !list.is_empty() {
            return Ok(list);
        }
    }
    let rest: Vec<String> = d.inputs.string_after_list(start);
    if rest.is_empty() {
        return Err(err("压缩打包 缺少源路径"));
    }
    Ok(rest)
}

/// 收集一个路径下的全部文件：(归档内名称, 绝对路径)。
fn collect(path: &str) -> Result<Vec<(String, PathBuf)>, E> {
    let p = Path::new(path);
    let mut out = Vec::new();
    if p.is_file() {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        out.push((name, p.to_path_buf()));
    } else if p.is_dir() {
        let base = p;
        visit_dir(base, base, &mut out)?;
    } else {
        return Err(err(format!("源路径不存在：{}", path)));
    }
    Ok(out)
}

fn visit_dir(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), E> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| err(format!("读取目录 {} 失败：{}", dir.display(), e)))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        if path.is_dir() {
            visit_dir(base, &path, out)?;
        } else if path.is_file() {
            let rel = path.strip_prefix(base).unwrap_or(&path);
            let name = rel.to_string_lossy().replace('\\', "/");
            out.push((name, path));
        }
    }
    Ok(())
}

/// 写 zip 归档到文件（逐个写入，避免整包驻留内存）。
fn write_zip(out_path: &str, entries: &[(String, PathBuf)]) -> Result<usize, E> {
    let file = std::fs::File::create(out_path)
        .map_err(|e| err(format!("创建 {} 失败：{}", out_path, e)))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, path) in entries {
        let data =
            std::fs::read(path).map_err(|e| err(format!("读取 {} 失败：{}", path.display(), e)))?;
        zw.start_file(name.as_str(), opts)
            .map_err(|e| err(e.to_string()))?;
        zw.write_all(&data).map_err(|e| err(e.to_string()))?;
    }
    zw.finish().map_err(|e| err(e.to_string()))?;
    Ok(entries.len())
}

// ---- 最小 ustar 实现 ----

const TAR_BLOCK: usize = 512;
/// ustar 的 size 字段是 11 位八进制，超出会静默截断高位并写出损坏归档。
const MAX_TAR_ENTRY: u64 = 0o77777777777;

fn octal_field(value: u64, width: usize) -> [u8; 12] {
    let mut f = [b'0'; 12];
    // ustar 字段：width-1 位八进制数字右对齐，最后一字节为 NUL。
    let digits = width - 1;
    let s = format!("{:0digits$o}", value, digits = digits);
    let bytes = s.as_bytes();
    let start = digits.saturating_sub(bytes.len());
    f[start..digits].copy_from_slice(&bytes[bytes.len().saturating_sub(digits)..]);
    f[digits] = 0;
    f
}

fn write_tar_header(w: &mut impl Write, name: &str, size: u64) -> std::io::Result<()> {
    let mut h = [0u8; TAR_BLOCK];
    let nb = name.as_bytes();
    if nb.len() > 100 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("tar 条目名过长（>100）：{}", name),
        ));
    }
    if size > MAX_TAR_ENTRY {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("tar 条目超过 8G 上限：{}", name),
        ));
    }
    h[..nb.len()].copy_from_slice(nb);
    h[100..108].copy_from_slice(&octal_field(0o644, 8)[..8]);
    h[108..116].copy_from_slice(&octal_field(0, 8)[..8]);
    h[116..124].copy_from_slice(&octal_field(0, 8)[..8]);
    h[124..136].copy_from_slice(&octal_field(size, 12));
    h[136..148].copy_from_slice(&octal_field(0, 12));
    h[148..156].fill(b' '); // checksum 计算时按空格
    h[156] = b'0'; // 普通文件
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u64 = h.iter().map(|&b| b as u64).sum();
    let cs = format!("{:06o}\0 ", sum);
    h[148..156].copy_from_slice(cs.as_bytes());
    w.write_all(&h)
}

fn write_targz(out_path: &str, entries: &[(String, PathBuf)]) -> Result<usize, E> {
    let file = std::fs::File::create(out_path)
        .map_err(|e| err(format!("创建 {} 失败：{}", out_path, e)))?;
    let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut w = std::io::BufWriter::new(enc);
    let mut n = 0usize;
    for (name, path) in entries {
        let data =
            std::fs::read(path).map_err(|e| err(format!("读取 {} 失败：{}", path.display(), e)))?;
        write_tar_header(&mut w, name, data.len() as u64)
            .map_err(|e| err(format!("写 tar 头失败：{}", e)))?;
        w.write_all(&data).map_err(|e| err(e.to_string()))?;
        let pad = (TAR_BLOCK - data.len() % TAR_BLOCK) % TAR_BLOCK;
        if pad > 0 {
            w.write_all(&[0u8; TAR_BLOCK][..pad])
                .map_err(|e| err(e.to_string()))?;
        }
        n += 1;
    }
    w.write_all(&[0u8; TAR_BLOCK * 2])
        .map_err(|e| err(e.to_string()))?;
    w.flush().map_err(|e| err(e.to_string()))?;
    let enc = w.into_inner().map_err(|e| err(e.to_string()))?;
    enc.finish().map_err(|e| err(e.to_string()))?;
    Ok(n)
}

fn parse_octal(field: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(field).ok()?;
    let s = s.trim_matches(|c| c == '\0' || c == ' ');
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

/// 校验 tar 条目名，拒绝绝对路径、`..` 与盘符。
fn safe_tar_name(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.starts_with('/') || name.contains(':') {
        return None;
    }
    let rel = Path::new(name);
    for c in rel.components() {
        match c {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    Some(rel.to_path_buf())
}

fn read_targz(archive_path: &str, target: &str) -> Result<usize, E> {
    const MAX_ENTRIES: usize = 100_000;
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

    let file = std::fs::File::open(archive_path)
        .map_err(|e| err(format!("打开 {} 失败：{}", archive_path, e)))?;
    let dec = flate2::read::GzDecoder::new(file);
    let mut r = std::io::BufReader::new(dec);
    let root = Path::new(target);
    std::fs::create_dir_all(root).map_err(|e| err(e.to_string()))?;

    let mut n = 0usize;
    let mut total: u64 = 0;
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
        if n >= MAX_ENTRIES {
            return Err(err("压缩包条目过多"));
        }
        let name_bytes: Vec<u8> = h[..100].iter().take_while(|&&b| b != 0).copied().collect();
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        let rel =
            safe_tar_name(&name).ok_or_else(|| err(format!("压缩包包含非法路径：{}", name)))?;
        let size =
            parse_octal(&h[124..136]).ok_or_else(|| err(format!("tar 条目大小非法：{}", name)))?;
        if size > MAX_ENTRY_BYTES {
            return Err(err(format!("条目解压后体积超出限制：{}", name)));
        }
        // 先判总量再落盘：否则要等磁盘写满一个条目才报错。
        if total.saturating_add(size) > MAX_BYTES {
            return Err(err("压缩包解压后体积超出限制"));
        }
        let dest = root.join(rel);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p).map_err(|e| err(e.to_string()))?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| err(e.to_string()))?;
        let copied =
            std::io::copy(&mut (&mut r).take(size), &mut out).map_err(|e| err(e.to_string()))?;
        if copied != size {
            return Err(err(format!("tar 条目数据不完整：{}", name)));
        }
        let pad = (TAR_BLOCK - (size as usize % TAR_BLOCK)) % TAR_BLOCK;
        if pad > 0 {
            let mut sink = [0u8; TAR_BLOCK];
            r.read_exact(&mut sink[..pad])
                .map_err(|e| err(e.to_string()))?;
        }
        total = total.saturating_add(copied);
        n += 1;
    }
    Ok(n)
}

/// `压缩打包 输出路径 源路径列表[,格式]`：格式 `zip`（默认）或 `tar.gz`。
/// 不给格式时按输出文件扩展名判定，与 `压缩解包` 的自动识别保持一致。
fn pack(d: &mut DicInputs) -> Result<Value, E> {
    let out = d.inputs.string(1);
    let sources = source_paths(d, 2)?;
    let format = d.inputs.string(3).to_ascii_lowercase();
    guard(&out)?;
    for src in &sources {
        guard(src)?;
    }
    let mut entries = Vec::new();
    for src in &sources {
        entries.extend(collect(src)?);
    }
    let format = if format.is_empty() {
        let lower = out.to_ascii_lowercase();
        if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            "tar.gz"
        } else {
            "zip"
        }
    } else {
        format.as_str()
    };
    let count = match format {
        "zip" => write_zip(&out, &entries)?,
        "tar.gz" | "tgz" | "gzip" => write_targz(&out, &entries)?,
        other => {
            return Err(err(format!(
                "不支持的压缩格式：{}（支持 zip / tar.gz）",
                other
            )))
        }
    };
    Ok(Value::Int(count as i64))
}

/// `压缩解包 压缩包路径 目标目录`：按扩展名自动识别格式。
fn unpack(d: &mut DicInputs) -> Result<Value, E> {
    let archive_path = d.inputs.string(1);
    let target = d.inputs.string(2);
    guard(&archive_path)?;
    guard(&target)?;
    let lower = archive_path.to_ascii_lowercase();
    let count = if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        read_targz(&archive_path, &target)?
    } else if lower.ends_with(".zip") {
        crate::archive::unzip(&archive_path, &target).map_err(|e| err(e))?
    } else {
        return Err(err(
            "无法识别压缩格式：文件名需以 .zip / .tar.gz / .tgz 结尾",
        ));
    };
    Ok(Value::Int(count as i64))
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
    reg("压缩打包", 3, true, pack);
    reg("压缩解包", 2, false, unpack);
    reg("压缩包列表", 1, false, list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Args;
    use crate::model::{BuildValue, SingleValue};
    use crate::value::DicVal;
    use std::sync::Arc;

    fn inputs(args: &[&str]) -> DicInputs {
        let mut list = vec!["压缩打包".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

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

    #[test]
    fn zip_round_trip() {
        let dir = temp_dir("zip");
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"hello").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"world").unwrap();
        let zip_path = dir.join("out.zip");
        let entries = collect(src.to_str().unwrap()).unwrap();
        assert_eq!(write_zip(zip_path.to_str().unwrap(), &entries).unwrap(), 2);
        let out = dir.join("out");
        assert_eq!(
            crate::archive::unzip(zip_path.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            2
        );
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(out.join("sub/b.txt")).unwrap(), b"world");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn targz_round_trip() {
        let dir = temp_dir("tgz");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), b"tar content").unwrap();
        let archive = dir.join("out.tar.gz");
        let entries = collect(src.to_str().unwrap()).unwrap();
        assert_eq!(write_targz(archive.to_str().unwrap(), &entries).unwrap(), 1);
        let out = dir.join("out");
        assert_eq!(
            read_targz(archive.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            1
        );
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"tar content");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_rejects_traversal() {
        assert!(safe_tar_name("../evil.txt").is_none());
        assert!(safe_tar_name("/abs.txt").is_none());
        assert!(safe_tar_name("C:\\evil.txt").is_none());
        assert!(safe_tar_name("a/b.txt").is_some());
    }

    #[test]
    fn pack_picks_format_from_output_extension() {
        // 不传第 3 参时按扩展名判定，和压缩解包的自动识别对称。
        let dir = temp_dir("extfmt");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), b"hello").unwrap();
        let out = dir.join("auto.tar.gz");
        let mut d = inputs(&[out.to_str().unwrap(), src.to_str().unwrap()]);
        assert_eq!(crate::util::any_to_string(&pack(&mut d).unwrap()), "1");

        // gzip 魔数：确认真的走了 tar.gz 而不是 zip。
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[..2], &[0x1f, 0x8b]);

        let dest = dir.join("out");
        assert_eq!(
            read_targz(out.to_str().unwrap(), dest.to_str().unwrap()).unwrap(),
            1
        );
        assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
