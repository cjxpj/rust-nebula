use std::io::Write;
use std::path::{Path, PathBuf};

/// 尾部包标识，必须与 `nebula_launcher::bundle::MAGIC` 一致。
const MAGIC: &[u8; 16] = b"NEBULABUNDLE-V2\0";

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
    let mut dll: Option<PathBuf> = None;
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
            "--dll" => {
                dll = Some(PathBuf::from(next(&args, i)?));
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
    if pkg.is_none() && start.is_none() && dll.is_none() {
        return Err("至少需要 --pkg、--start 或 --dll".to_string());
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
    if let Some(path) = dll.as_deref() {
        if !path.is_file() {
            return Err(format!("原生库不存在：{}", path.display()));
        }
        files.push((format!("native/{}", dll_entry_name(path)?), path.to_path_buf()));
    }
    if files.is_empty() {
        return Err("内嵌内容为空".to_string());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // 包体先在内存里拼成完整的「条目表」，再整体压缩：跨文件冗余（重复分块、
    // 预压缩资源）也能被一起吃进去，比逐条目压缩省出可观体积。
    let mut body: Vec<u8> = Vec::new();
    body.extend((files.len() as u32).to_le_bytes());
    let mut raw_total = 0usize;

    for (rel, path) in &files {
        if rel.len() > u16::MAX as usize {
            return Err(format!("条目名过长：{rel}"));
        }
        let raw = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        raw_total += raw.len();
        body.extend((rel.len() as u16).to_le_bytes());
        body.extend(rel.as_bytes());
        body.extend((raw.len() as u64).to_le_bytes());
        body.extend(&raw);
    }

    // 方式 1 = zstd（19 级）；--store 时写方式 0 的原样包体。
    let (method, payload) = if compress {
        (
            1u8,
            zstd::stream::encode_all(&body[..], 19).map_err(|e| e.to_string())?,
        )
    } else {
        (0u8, body)
    };

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    let mut f = std::fs::File::create(&out).map_err(|e| format!("创建输出失败：{e}"))?;
    f.write_all(&launcher_bytes).map_err(|e| e.to_string())?;
    f.write_all(&payload).map_err(|e| e.to_string())?;
    f.write_all(&(payload.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    f.write_all(&[method]).map_err(|e| e.to_string())?;
    f.write_all(MAGIC).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;

    println!(
        "已生成 {}：{} 个文件，原始 {} KB → 打包 {} KB",
        out.display(),
        files.len(),
        raw_total / 1024,
        (launcher_bytes.len() + payload.len()) / 1024
    );
    println!("包体压缩后 {} KB", payload.len() / 1024);
    Ok(())
}

/// 原生库在启动器同目录里的文件名：`nebula_jni.dll` 统一改名为 `nebula.dll`，
/// `libnebula_jni.so` 改成 `libnebula.so`；已是 `nebula*` 的原样保留。
fn dll_entry_name(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("原生库文件名无效：{}", path.display()))?;
    Ok(name.replace("nebula_jni", "nebula"))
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
    println!("nebula-pack --launcher <exe> --out <exe> [--pkg <目录>] [--start <目录>] [--dll <文件>] [--store]");
    println!("  --pkg    把目录内嵌为 pkg/（首次运行释放到启动器同目录）");
    println!("  --start  把目录内嵌为 start/（首次运行释放到启动器同目录）");
    println!("  --dll    把原生库内嵌为 native/<名字>（启动器按 NebulaVersion 比对后释放）");
    println!("  --store  不做压缩（调试用）");
}
