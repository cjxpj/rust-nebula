use std::path::PathBuf;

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
    let stats = nebula_launcher::compile::interpreter::pack_bundle_file(
        &launcher,
        &out,
        pkg.as_deref(),
        start.as_deref(),
        dll.as_deref(),
        compress,
    )?;
    println!(
        "已生成 {}：{} 个文件，原始 {} KB → 打包 {} KB",
        out.display(),
        stats.files,
        stats.raw_bytes / 1024,
        stats.output_bytes / 1024
    );
    println!("包体压缩后 {} KB", stats.payload_bytes / 1024);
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
