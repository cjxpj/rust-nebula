//! 可复现打包：固定条目顺序、时间戳与权限，让同一内容得到相同归档字节。

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::pkg::manifest::read_manifest;
use crate::pkg::signature::{collect_package_files, package_hash, MAX_PACKAGE_FILES, SIGNATURE_FILE};

/// 单个归档允许的最大解压前内容字节数。
pub const MAX_PACK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const FIXED_YEAR: u16 = 1980;
const COPY_BUFFER: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct PackOptions {
    pub out: PathBuf,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct PackResult {
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    pub files: usize,
    pub bytes: u64,
    pub archive: String,
    pub content: String,
    pub toolchain: String,
}

impl PackResult {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "format": "nebula-pack-v1",
            "path": self.path.to_string_lossy(),
            "name": self.name,
            "version": self.version,
            "files": self.files,
            "bytes": self.bytes,
            "archive": self.archive,
            "content": self.content,
            "toolchain": self.toolchain,
        })
    }
}

/// 按固定顺序、固定时间与权限打包目录；返回归档与内容哈希。
pub fn pack_dir(src: &Path, opts: &PackOptions) -> Result<PackResult, String> {
    if !src.is_dir() {
        return Err(format!("包目录不存在：{}", src.display()));
    }
    let src =
        fs::canonicalize(src).map_err(|e| format!("读取包目录失败（{}）：{e}", src.display()))?;
    if read_manifest(&src).is_none() {
        return Err(format!("缺少清单 nebula.ini：{}", src.display()));
    }
    if opts.out.as_os_str().is_empty() {
        return Err("缺少输出文件（--out）".to_string());
    }

    let parent = match opts.out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&parent)
        .map_err(|e| format!("创建输出目录失败（{}）：{e}", parent.display()))?;
    let parent = fs::canonicalize(&parent)
        .map_err(|e| format!("读取输出目录失败（{}）：{e}", parent.display()))?;
    if parent == src || parent.starts_with(&src) {
        return Err(format!("输出文件不能位于源目录内：{}", opts.out.display()));
    }
    let file_name = opts
        .out
        .file_name()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("非法的输出路径：{}", opts.out.display()))?;
    let out = parent.join(file_name);
    if out.is_dir() {
        return Err(format!("输出路径是目录：{}", out.display()));
    }
    if out.exists() && !opts.force {
        return Err(format!(
            "输出文件已存在：{}（使用 --force 覆盖）",
            out.display()
        ));
    }

    let mut files: Vec<String> = Vec::new();
    let mut count = 0usize;
    collect_package_files(&src, &src, &mut files, &mut count)?;
    let sig_path = src.join(SIGNATURE_FILE);
    match fs::symlink_metadata(&sig_path) {
        Ok(md) if md.file_type().is_symlink() => {
            return Err(format!("包内含符号链接：{}", sig_path.display()));
        }
        Ok(md) if md.is_file() => files.push(SIGNATURE_FILE.to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "读取签名文件属性失败（{}）：{e}",
                sig_path.display()
            ))
        }
    }
    files.sort();
    files.dedup();
    if files.len() > MAX_PACKAGE_FILES {
        return Err(format!("包文件过多（超过 {}）", MAX_PACKAGE_FILES));
    }
    for rel in &files {
        validate_archive_name(rel)?;
    }

    let mut total = 0u64;
    for rel in &files {
        let md =
            fs::metadata(src.join(rel)).map_err(|e| format!("读取包文件属性失败（{rel}）：{e}"))?;
        total = total.saturating_add(md.len());
        if total > MAX_PACK_BYTES {
            return Err(format!("包内容过大（超过 {} 字节）", MAX_PACK_BYTES));
        }
    }

    let content = package_hash(&src)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = out.with_file_name(format!(".nebula-pack-{}-{}", std::process::id(), nanos));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("创建临时归档失败（{}）：{e}", tmp.display()))?;

    let write_result = write_archive(&src, &files, file);
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let archive = match hash_file(&tmp) {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if out.exists() && !opts.force {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "输出文件已存在：{}（使用 --force 覆盖）",
            out.display()
        ));
    }
    let backup = out.with_file_name(format!(".nebula-old-{}-{}", std::process::id(), nanos));
    let backed_up = if out.exists() {
        fs::rename(&out, &backup)
            .map_err(|e| format!("备份旧归档失败（{}）：{e}", out.display()))?;
        true
    } else {
        false
    };
    if let Err(e) = fs::rename(&tmp, &out) {
        let _ = fs::remove_file(&tmp);
        if backed_up {
            let _ = fs::rename(&backup, &out);
        }
        return Err(format!("写入输出文件失败（{}）：{e}", out.display()));
    }
    if backed_up {
        let _ = fs::remove_file(&backup);
    }

    let manifest = read_manifest(&src).unwrap_or_default();
    Ok(PackResult {
        path: out,
        name: manifest.name,
        version: manifest.version,
        files: files.len(),
        bytes: total,
        archive,
        content,
        toolchain: format!("nebula-pkg {}", env!("CARGO_PKG_VERSION")),
    })
}

/// 默认归档名：清单名称-版本.zip；名称不可作为文件名时回退目录名。
pub fn suggested_file_name(src: &Path) -> Result<String, String> {
    let manifest =
        read_manifest(src).ok_or_else(|| format!("缺少清单 nebula.ini：{}", src.display()))?;
    let fallback = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "package".to_string());
    let mut name = sanitize_component(if manifest.name.trim().is_empty() {
        &fallback
    } else {
        &manifest.name
    });
    if name.is_empty() {
        name = sanitize_component(&fallback);
    }
    if name.is_empty() {
        name = "package".to_string();
    }
    let version = sanitize_component(&manifest.version);
    if version.is_empty() {
        Ok(format!("{name}.zip"))
    } else {
        Ok(format!("{name}-{version}.zip"))
    }
}

fn sanitize_component(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars() {
        if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    let out = out.trim_matches('.').trim_matches('_').to_string();
    if out == "." || out == ".." {
        String::new()
    } else {
        out
    }
}

fn validate_archive_name(rel: &str) -> Result<(), String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel.chars().any(|c| c.is_control())
        || rel == "."
        || rel == ".."
    {
        return Err(format!(
            "归档条目路径不兼容：{rel}（不允许反斜杠、冒号、控制字符或绝对路径）"
        ));
    }
    Ok(())
}

fn write_archive(src: &Path, files: &[String], file: File) -> Result<(), String> {
    let dt = zip::DateTime::from_date_and_time(FIXED_YEAR, 1, 1, 0, 0, 0)
        .map_err(|_| "无法构造固定归档时间".to_string())?;
    let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default()
        .system(zip::System::Unix)
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(dt)
        .unix_permissions(0o644);
    let mut zw = zip::ZipWriter::new(BufWriter::new(file));
    for rel in files {
        zw.start_file(rel.as_str(), opts)
            .map_err(|e| format!("写入归档条目失败（{rel}）：{e}"))?;
        let path = src.join(rel);
        let mut f =
            File::open(&path).map_err(|e| format!("读取包文件失败（{}）：{e}", path.display()))?;
        let expected = f
            .metadata()
            .map_err(|e| format!("读取包文件属性失败（{}）：{e}", path.display()))?
            .len();
        let mut buf = [0u8; COPY_BUFFER];
        let mut copied = 0u64;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| format!("读取包文件失败（{}）：{e}", path.display()))?;
            if n == 0 {
                break;
            }
            zw.write_all(&buf[..n])
                .map_err(|e| format!("写入归档条目失败（{rel}）：{e}"))?;
            copied = copied.saturating_add(n as u64);
            if copied > expected {
                return Err(format!("读取包文件时内容变长：{}", path.display()));
            }
        }
        if copied != expected {
            return Err(format!("读取包文件时内容变短：{}", path.display()));
        }
    }
    let mut bw = zw.finish().map_err(|e| format!("完成归档失败：{e}"))?;
    bw.flush().map_err(|e| format!("刷新归档失败：{e}"))?;
    let f = bw.into_inner().map_err(|e| format!("刷新归档失败：{e}"))?;
    f.sync_all().map_err(|e| format!("同步归档失败：{e}"))?;
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("读取归档失败（{}）：{e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; COPY_BUFFER];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读取归档失败（{}）：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("sha256:{}", hex(&h.finalize())))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkg::signature::PackageKey;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_pack_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_pkg(base: &Path) -> PathBuf {
        let dir = base.join("pkg");
        fs::create_dir_all(dir.join("资源")).unwrap();
        fs::write(
            dir.join("nebula.ini"),
            "名称 = 演示包\n作者 = alice\n版本 = 1.0.0\n入口 = main.n\n",
        )
        .unwrap();
        fs::write(dir.join("main.n"), "[公开函数]问候\n你好\n").unwrap();
        fs::write(dir.join("资源/b.txt"), "beta").unwrap();
        fs::write(dir.join("资源/a.txt"), "alpha").unwrap();
        dir
    }

    #[test]
    fn pack_is_reproducible_and_normalizes_metadata() {
        let base = temp_dir("repro");
        let dir = make_pkg(&base);
        let a = base.join("a.zip");
        let b = base.join("b.zip");
        let ra = pack_dir(
            &dir,
            &PackOptions {
                out: a.clone(),
                force: false,
            },
        )
        .unwrap();
        let rb = pack_dir(
            &dir,
            &PackOptions {
                out: b.clone(),
                force: false,
            },
        )
        .unwrap();
        assert_eq!(ra.archive, rb.archive);
        assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
        assert_eq!(ra.files, 4);
        assert_eq!(ra.content, rb.content);
        assert!(ra.content.starts_with("sha256:"));
        assert_eq!(ra.name, "演示包");
        assert_eq!(ra.version, "1.0.0");

        let f = File::open(&a).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| {
                String::from_utf8_lossy(z.by_index(i).unwrap().name_raw()).into_owned()
            })
            .collect();
        assert_eq!(
            names,
            vec!["main.n", "nebula.ini", "资源/a.txt", "资源/b.txt"]
        );
        for i in 0..z.len() {
            let e = z.by_index(i).unwrap();
            assert_eq!(
                e.last_modified(),
                Some(zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0).unwrap())
            );
            assert_eq!(e.unix_mode().unwrap() & 0o777, 0o644);
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pack_includes_signature_and_rejects_output_inside_source() {
        let base = temp_dir("sig");
        let dir = make_pkg(&base);
        let key = PackageKey::generate("alice").unwrap();
        key.sign_package(&dir).unwrap();
        let inside = dir.join("pkg.zip");
        let err = pack_dir(
            &dir,
            &PackOptions {
                out: inside,
                force: false,
            },
        )
        .err()
        .expect("输出不能位于源目录");
        assert!(err.contains("不能位于源目录"), "{err}");

        let out = base.join("signed.zip");
        let r = pack_dir(&dir, &PackOptions { out, force: false }).unwrap();
        assert_eq!(r.files, 5);
        let f = File::open(&r.path).unwrap();
        let mut z = zip::ZipArchive::new(f).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| {
                String::from_utf8_lossy(z.by_index(i).unwrap().name_raw()).into_owned()
            })
            .collect();
        assert!(names.iter().any(|n| n == SIGNATURE_FILE), "{names:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_archive_names_reject_windows_ambiguity() {
        assert!(validate_archive_name("资源/a.txt").is_ok());
        assert!(validate_archive_name("a\\b").is_err());
        assert!(validate_archive_name("a:b").is_err());
        assert!(validate_archive_name("a\nb").is_err());
        assert!(validate_archive_name("/a").is_err());
        assert!(validate_archive_name("..").is_err());
    }

    #[test]
    fn pack_requires_force_to_replace_output() {
        let base = temp_dir("force");
        let dir = make_pkg(&base);
        let out = base.join("out.zip");
        fs::write(&out, b"old").unwrap();
        let err = pack_dir(
            &dir,
            &PackOptions {
                out: out.clone(),
                force: false,
            },
        )
        .err()
        .expect("已存在必须拒绝");
        assert!(err.contains("已存在"), "{err}");
        assert_eq!(fs::read(&out).unwrap(), b"old");
        let r = pack_dir(
            &dir,
            &PackOptions {
                out: out.clone(),
                force: true,
            },
        )
        .unwrap();
        assert!(r.bytes > 0);
        assert_ne!(fs::read(&out).unwrap(), b"old");
        if crate::pkg::test_support::deletes_are_virtualized() {
            println!("[测试跳过] 删除被虚拟化，无法验证临时文件清理");
            let _ = fs::remove_dir_all(&base);
            return;
        }
        let leftovers: Vec<String> = fs::read_dir(&base)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".nebula-old-") || n.contains(".nebula-pack-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = fs::remove_dir_all(&base);
    }
}
