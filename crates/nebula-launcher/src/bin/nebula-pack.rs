use std::io::Write;
use std::path::{Path, PathBuf};

/// 尾部包标识，必须与 `nebula_launcher::bundle::MAGIC` 一致。
const MAGIC: &[u8; 16] = b"NEBULABUNDLE-V1\0";

fn main() {
    if let Err(e) = run() {
        eprintln!("打包失败：{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return Ok(());
    }
    let mut launcher: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut pkg: Option<PathBuf> = None;
    let mut start: Option<PathBuf> = None;
    let mut compress = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--launcher" => {
                launcher = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            "--out" => {
                out = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            "--pkg" => {
                pkg = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            "--start" => {
                start = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            "--store" => {
                compress = false;
                i += 1;
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    let launcher = launcher.ok_or("缺少 --launcher")?;
    let out = out.ok_or("缺少 --out")?;
    if pkg.is_none() && start.is_none() {
        return Err("至少需要 --pkg 或 --start".to_string());
    }

    let launcher_bytes = std::fs::read(&launcher).map_err(|e| format!("读取启动器失败：{e}"))?;
    if launcher_bytes.len() >= MAGIC.len()
        && &launcher_bytes[launcher_bytes.len() - MAGIC.len()..] == MAGIC
    {
        return Err("该启动器已内嵌过运行库，请使用未打包的原始启动器".to_string());
    }

    // 条目名带顶层目录（pkg/、start/），释放时按原样平铺到启动器同目录。
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Some(dir) = pkg.as_deref() {
        collect_root(dir, "pkg", &mut files)?;
    }
    if let Some(dir) = start.as_deref() {
        collect_root(dir, "start", &mut files)?;
    }
    if files.is_empty() {
        return Err("内嵌内容为空".to_string());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut body: Vec<u8> = Vec::new();
    body.extend((files.len() as u32).to_le_bytes());
    let mut raw_total = 0usize;
    let mut comp_total = 0usize;

    for (rel, path) in &files {
        if rel.len() > u16::MAX as usize {
            return Err(format!("条目名过长：{rel}"));
        }
        let raw = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        let (method, payload) = if compress && !raw.is_empty() {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
            enc.write_all(&raw).map_err(|e| e.to_string())?;
            let data = enc.finish().map_err(|e| e.to_string())?;
            if data.len() < raw.len() {
                (1u8, data)
            } else {
                (0u8, raw.clone())
            }
        } else {
            (0u8, raw.clone())
        };
        raw_total += raw.len();
        comp_total += payload.len();

        body.extend((rel.len() as u16).to_le_bytes());
        body.extend(rel.as_bytes());
        body.extend((raw.len() as u64).to_le_bytes());
        body.extend((payload.len() as u64).to_le_bytes());
        body.push(method);
        body.extend(&payload);
    }

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    let mut f = std::fs::File::create(&out).map_err(|e| format!("创建输出失败：{e}"))?;
    f.write_all(&launcher_bytes).map_err(|e| e.to_string())?;
    f.write_all(&body).map_err(|e| e.to_string())?;
    f.write_all(&(body.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(MAGIC).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;

    println!(
        "已生成 {}：{} 个文件，原始 {} KB → 打包 {} KB",
        out.display(),
        files.len(),
        raw_total / 1024,
        (launcher_bytes.len() + body.len()) / 1024
    );
    println!("压缩后条目合计 {} KB", comp_total / 1024);
    Ok(())
}

/// 递归收集目录下的文件，条目名统一带 `top/` 前缀（跳过点文件）。
fn collect_root(root: &Path, top: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    if !root.is_dir() {
        return Err(format!("目录不存在：{}", root.display()));
    }
    walk(root, root, top, out)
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

fn next(args: &[String], i: usize) -> Result<String, String> {
    args.get(i + 1)
        .cloned()
        .ok_or_else(|| format!("{} 缺少参数", args[i]))
}

fn print_help() {
    println!("nebula-pack --launcher <exe> --out <exe> [--pkg <目录>] [--start <目录>] [--store]");
    println!("  --pkg    把目录内嵌为 pkg/（首次运行释放到启动器同目录）");
    println!("  --start  把目录内嵌为 start/（首次运行释放到启动器同目录）");
    println!("  --store  不做压缩（调试用）");
}
