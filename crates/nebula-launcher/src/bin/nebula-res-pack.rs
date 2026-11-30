//! 把词库资源目录打成单个 zstd 归档（Android 内置资源包）。
//!
//! 格式（与 crates/nebula/src/sdk/android.rs 的解压端对应）：
//!   u16 名字长度 + UTF-8 名字（`/` 分隔，带 pkg/ / start/ 前缀）
//!   u32 数据长度 + 数据
//!   ... 全部条目打包后整体 zstd 压缩（级别 19）
//!
//! 用法：nebula-res-pack --in <资源根目录> --out <输出 .bin>
//!   --in 目录下应有 pkg/ 与 start/ 两个子目录。

use std::io::Write;
use std::path::PathBuf;

fn main() {
    if let Err(e) = run() {
        eprintln!("资源打包失败：{e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("nebula-res-pack --in <资源根目录> --out <输出 .bin>");
        return Ok(());
    }
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut overrides: Vec<(String, PathBuf)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--in" => {
                input = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            "--out" => {
                output = Some(PathBuf::from(next(&args, i)?));
                i += 2;
            }
            // --override <源文件>:<包内相对路径>，可重复；用于 Android 精简 start/main.n。
            "--override" => {
                let spec = next(&args, i)?;
                let (src, rel) = spec.split_once(':').ok_or("--override 需 源文件:包内路径")?;
                overrides.push((rel.replace('\\', "/"), PathBuf::from(src)));
                i += 2;
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    let input = input.ok_or("缺少 --in")?;
    let output = output.ok_or("缺少 --out")?;

    // 先收集所有条目（相对路径 → 字节），override 最后覆盖同名条目。
    let mut entries: std::collections::BTreeMap<String, Vec<u8>> = std::collections::BTreeMap::new();
    for tree in ["pkg", "start"] {
        let root = input.join(tree);
        if !root.is_dir() {
            return Err(format!("资源目录不存在：{}", root.display()));
        }
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            let mut dir_entries: Vec<_> = std::fs::read_dir(&dir)
                .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?
                .filter_map(Result::ok)
                .collect();
            dir_entries.sort_by_key(|e| e.file_name());
            for entry in dir_entries {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue
                }
                if path.is_dir() {
                    dirs.push(path);
                    continue
                }
                if !path.is_file() {
                    continue
                }
                let rel = path
                    .strip_prefix(&input)
                    .map_err(|_| "路径不在资源根目录内")?
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel.len() > u16::MAX as usize {
                    return Err(format!("资源路径过长：{rel}"));
                }
                let data = std::fs::read(&path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
                if data.len() > u32::MAX as usize {
                    return Err(format!("资源文件过大：{rel}"));
                }
                entries.insert(rel, data);
            }
        }
    }
    // override 覆盖同名条目（如 Android 精简 start/main.n）。
    for (rel, src) in &overrides {
        if rel.len() > u16::MAX as usize {
            return Err(format!("资源路径过长：{rel}"));
        }
        let data = std::fs::read(src).map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
        if data.len() > u32::MAX as usize {
            return Err(format!("资源文件过大：{rel}"));
        }
        entries.insert(rel.clone(), data);
    }
    if entries.is_empty() {
        return Err("资源目录为空".to_string());
    }

    let mut body: Vec<u8> = Vec::new();
    let mut raw = 0usize;
    for (rel, data) in &entries {
        body.extend((rel.len() as u16).to_le_bytes());
        body.extend(rel.as_bytes());
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(data);
        raw += data.len();
    }
    let files = entries.len();
    let packed = zstd::stream::encode_all(&body[..], 19).map_err(|e| e.to_string())?;
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::File::create(&output).map_err(|e| e.to_string())?;
    f.write_all(&packed).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;
    println!(
        "已生成 {}：{files} 个文件，{:.2} MB → {:.2} MB（{:.1}%）",
        output.display(),
        raw as f64 / 1024.0 / 1024.0,
        packed.len() as f64 / 1024.0 / 1024.0,
        packed.len() as f64 / raw as f64 * 100.0
    );
    Ok(())
}

fn next(args: &[String], i: usize) -> Result<String, String> {
    args.get(i + 1).cloned().ok_or_else(|| format!("{} 缺少参数", args[i]))
}
