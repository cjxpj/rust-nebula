use std::path::{Path, PathBuf};
use std::time::Duration;

use nebula_launcher::{bundle, host};

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("启动失败：{e}");
            1
        }
    };
    std::process::exit(code);
}

struct Cli {
    runtime: Option<PathBuf>,
    data: Option<PathBuf>,
    cache: Option<PathBuf>,
    listen: Option<String>,
    start: Option<PathBuf>,
    list: bool,
    debug: bool,
    dic_cache: bool,
}

fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli {
        runtime: None,
        data: None,
        cache: None,
        listen: None,
        start: None,
        list: false,
        debug: false,
        dic_cache: false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--runtime" => {
                cli.runtime = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--runtime 缺少目录参数")?,
                ));
                i += 2;
            }
            "--data" => {
                cli.data = Some(PathBuf::from(args.get(i + 1).ok_or("--data 缺少目录参数")?));
                i += 2;
            }
            "--cache" => {
                cli.cache = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--cache 缺少目录参数")?,
                ));
                i += 2;
            }
            "--listen" => {
                cli.listen = Some(args.get(i + 1).ok_or("--listen 缺少地址参数")?.clone());
                i += 2;
            }
            "--start" => {
                cli.start = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--start 缺少文件参数")?,
                ));
                i += 2;
            }
            "--list" => {
                cli.list = true;
                i += 1;
            }
            "--debug" => {
                cli.debug = true;
                i += 1;
            }
            "--dic-cache" => {
                cli.dic_cache = true;
                i += 1;
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}（--help 查看用法）")),
        }
    }
    Ok(cli)
}

fn print_help() {
    println!("Nebula 启动器");
    println!(
        "无参数                       自解压运行时、装配引擎、执行 start.n，再加载默认文件与启动库"
    );
    println!("--runtime <目录>             直接使用指定运行时目录（开发模式，不打单文件包）");
    println!(
        "--data <目录>                指定数据根目录（默认 %LOCALAPPDATA%\\Nebula；实际运行目录为 <目录>/NebulaData）"
    );
    println!("--cache <目录>               指定缓存根目录（运行时解压位置，默认 %LOCALAPPDATA%\\Nebula）");
    println!(
        "--listen <地址>              $创建服务器 未传地址时的默认监听（默认 127.0.0.1:8080）"
    );
    println!("--start <文件>               指定启动词库（默认 <运行时目录>/start.n）");
    println!("--dic-cache                  开启词库编译磁盘缓存");
    println!("--list                       列出运行时包内文件");
    println!("--debug                      开启引擎调试日志");
}

fn run() -> Result<i32, String> {
    let cli = parse_args()?;

    if cli.list {
        let Some((_bundle, entries)) = bundle::read_self()? else {
            return Err("当前启动器未追加运行时包，无法执行该命令".to_string());
        };
        for e in &entries {
            println!("{:>10}  {}", e.raw_len, e.name);
        }
        return Ok(0);
    }

    // 启动词库由启动器显式加载：--start 优先（相对启动器初始工作目录），否则 <运行时目录>/start.n。
    let explicit_start = match cli.start.clone() {
        Some(p) => Some(absolutize(&p)?),
        None => None,
    };

    let cache = writable_root(cli.cache.as_deref());
    let runtime_dir = match cli.runtime.clone() {
        Some(dir) => {
            if !dir.is_dir() {
                return Err(format!("运行时目录不存在：{}", dir.display()));
            }
            absolutize(&dir)?
        }
        None => {
            let Some((raw, entries)) = bundle::read_self()? else {
                return Err(
                    "当前启动器未追加运行时包；开发模式请用 --runtime <目录> 或执行 scripts/pack-launcher.ps1"
                        .to_string(),
                );
            };
            let fp = bundle::fingerprint(&raw);
            let root = cache.join("runtime").join(&fp);
            println!("运行时目录：{}", root.display());
            bundle::ensure_extracted(&entries, &root, &fp)?;
            println!("运行时：{}", root.display());
            root
        }
    };

    let data_dir = cli.data.clone().unwrap_or_else(|| cache.clone());
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("创建工作目录失败：{e}"))?;
    let data_dir = absolutize(&data_dir)?;
    // 这里只确定“数据根目录”；start.n 再切到其下的 NebulaData。
    std::env::set_current_dir(&data_dir).map_err(|e| format!("切换工作目录失败：{e}"))?;

    let start_path = match explicit_start {
        Some(p) => {
            if !p.is_file() {
                return Err(format!("启动词库不存在：{}", p.display()));
            }
            Some(p)
        }
        None => [runtime_dir.join("start.n"), data_dir.join("start.n")]
            .into_iter()
            .find(|p| p.is_file()),
    };

    // 启动器已静态链接宿主：不再加载外部 DLL，直接进入引擎。
    println!("Nebula 启动器 v{}", env!("CARGO_PKG_VERSION"));

    let mut cfg = serde_json::json!({
        "logDir": "",
        "debug": cli.debug,
        "programDir": runtime_dir.to_string_lossy(),
    });
    if let Some(addr) = cli.listen.as_deref() {
        cfg["listen"] = serde_json::Value::String(addr.to_string());
    }
    if cli.dic_cache {
        cfg["dicCache"] = serde_json::Value::Bool(true);
    }
    host::create(&cfg.to_string())?;
    host::run()?;

    // 宿主只装配引擎；启动词库由启动器单独加载。
    match start_path {
        Some(path) => {
            println!("启动词库：{}", path.display());
            host::run_start(&path.to_string_lossy())?;
        }
        None => println!("未找到 start.n（运行时目录 / 数据目录）"),
    }

    // 启动词库执行完毕、`$设置工作目录` 已生效，再按最终工作目录补齐 private / public 等默认文件。
    match nebula_launcher::defaults::load_defaults() {
        Ok(report) => println!(
            "默认文件：{}（复制 {} 个，保留 {} 个）",
            report.working_dir,
            report.copied.len(),
            report.kept
        ),
        Err(e) => eprintln!("默认文件加载失败：{e}"),
    }

    // 默认文件就绪后再载入启动库：库初始化里读 private/ 才是最终工作目录的内容。
    match host::boot_libraries() {
        Ok(report) => {
            let count = report["count"].as_u64().unwrap_or(0);
            if count == 0 {
                println!("启动库：无（nebula.ini 未标记 启动 = true）");
            } else {
                println!(
                    "启动库：{}（服务器 {}）",
                    report["libs"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join("、"))
                        .unwrap_or_default(),
                    report["server"].as_str().unwrap_or("")
                );
            }
        }
        Err(e) => eprintln!("启动库载入失败：{e}"),
    }

    let mut idle = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if host::serving() {
            idle = 0;
        } else {
            idle += 1;
            if idle >= 3 {
                println!("服务未在运行，已退出");
                break;
            }
        }
    }

    let _ = host::stop();
    Ok(0)
}

/// 选择一个可写缓存根目录：--cache → %LOCALAPPDATA%\Nebula → %TEMP%\Nebula → exe 同目录。
fn writable_root(explicit: Option<&Path>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p).join("Nebula"));
        }
    }
    for key in ["TEMP", "TMP"] {
        if let Ok(p) = std::env::var(key) {
            if !p.trim().is_empty() {
                candidates.push(PathBuf::from(p).join("Nebula"));
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("Nebula"));
        }
    }
    for root in candidates {
        if writable(&root) {
            return root;
        }
    }
    std::env::temp_dir().join("Nebula")
}

/// 目录可创建且可写（用探针文件验证）。
fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"1") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 转为绝对路径，并去掉 Windows 的 \\?\ 前缀。
fn absolutize(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("读取当前目录失败：{e}"))?
            .join(path)
    };
    let canon = std::fs::canonicalize(&abs).unwrap_or(abs);
    #[cfg(windows)]
    {
        let text = canon.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(canon)
}
