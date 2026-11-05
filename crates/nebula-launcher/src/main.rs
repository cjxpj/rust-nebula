use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nebula_launcher::{bundle, host};

/// 启动文件夹名（库形式启动入口；单文件 `start.n` 仍作回退保留）。
const START_DIR_NAME: &str = "启动";
/// 启动文件夹缺失时写入启动器同目录的默认模板（与 `dev/host-runtime/启动/*.n` 同源）。
const DEFAULT_START_MAIN: &str = include_str!("../../../dev/host-runtime/启动/main.n");
/// 启动横幅模板（与 `main.n` 同属一个启动词库，跨文件直接调用，演示 Go 包式合并）。
const DEFAULT_START_BANNER: &str = include_str!("../../../dev/host-runtime/启动/横幅.n");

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

/// 启动入口：库形式的启动文件夹，或回退的单文件启动词库。
enum Startup {
    Dir(PathBuf),
    File(PathBuf),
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
                cli.runtime = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--runtime 缺少目录参数")?,
                )));
                i += 2;
            }
            "--data" => {
                cli.data = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--data 缺少目录参数")?,
                )));
                i += 2;
            }
            "--cache" => {
                cli.cache = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--cache 缺少目录参数")?,
                )));
                i += 2;
            }
            "--listen" => {
                cli.listen = Some(args.get(i + 1).ok_or("--listen 缺少地址参数")?.clone());
                i += 2;
            }
            "--start" => {
                cli.start = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--start 缺少文件参数")?,
                )));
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
        "无参数                       自解压运行时、装配引擎、执行 start.n，再生成 / 校验默认文件"
    );
    println!("--runtime <目录>             直接使用指定运行时目录（开发模式，不打单文件包）");
    println!(
        "--data <目录>                指定数据根目录（默认缓存根；实际运行目录为 <目录>/NebulaData）"
    );
    println!("--cache <目录>               指定缓存根目录（运行时解压位置，默认可执行文件同目录 Nebula）");
    println!(
        "--listen <地址>              $创建服务器 未传地址时的默认监听（默认 127.0.0.1:8080）"
    );
    println!(
        "--start <文件|文件夹>         指定启动入口（默认 <启动器目录>/启动/，其次 start.n，缺失时自动生成）"
    );
    println!("--dic-cache                  开启词库编译缓存（内存分层 + 磁盘）");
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

    // 启动词库由启动器显式加载：--start 优先（相对启动器初始工作目录），否则与启动器同目录。
    let explicit_start = match cli.start.clone() {
        Some(p) => Some(absolutize(&p)?),
        None => None,
    };
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    // 显式 --runtime 时启动词库跟着该运行时目录走（开发 / 打包验证），否则放在启动器同目录。
    let use_cli_runtime = cli.runtime.is_some();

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
                    "当前启动器未追加运行时包；开发模式请用 --runtime <目录> 或执行 .vscode/pack-launcher.ps1"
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
    // 这里只确定启动数据根目录；start.n 用系统变量把应用数据目录指到其下的 NebulaData。
    std::env::set_current_dir(&data_dir).map_err(|e| format!("切换工作目录失败：{e}"))?;

    // 启动入口由启动器显式加载：--start 可指向文件或文件夹（优先文件夹形式）。
    // 默认先找 <启动器目录>/启动/，再回退单文件 <启动器目录>/start.n，都缺则生成启动文件夹模板。
    let base = if use_cli_runtime {
        runtime_dir.clone()
    } else {
        exe_dir.clone()
    };
    let startup = resolve_startup(&base, explicit_start)?;

    // 启动器已静态链接宿主：不再加载外部 DLL，直接进入引擎。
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

    // 宿主只装配引擎；启动入口由启动器单独加载（文件夹优先，单文件回退）。
    match &startup {
        Startup::File(p) => host::run_start(&p.to_string_lossy())?,
        Startup::Dir(d) => host::run_start_dir(&d.to_string_lossy())?,
    };

    // 启动词库执行完毕、数据目录系统变量已生效：首次初始化生成全部默认文件，
    // 已初始化则只校验，缺文件直接报错退出。
    nebula_launcher::defaults::load_defaults()
        .map_err(|e| format!("默认文件校验失败：{e}"))?;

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

/// 解析启动入口：显式 --start 指向文件或文件夹；默认先找 `<base>/启动/`（库形式），
/// 再回退单文件 `<base>/start.n`，两者皆缺时生成启动文件夹模板。
fn resolve_startup(base: &Path, explicit: Option<PathBuf>) -> Result<Startup, String> {
    if let Some(p) = explicit {
        if p.is_dir() {
            return Ok(Startup::Dir(p));
        }
        if p.is_file() {
            return Ok(Startup::File(p));
        }
        return Err(format!("启动入口不存在：{}", p.display()));
    }
    let dir = base.join(START_DIR_NAME);
    if dir.is_dir() {
        return Ok(Startup::Dir(dir));
    }
    let file = base.join("start.n");
    if file.is_file() {
        return Ok(Startup::File(file));
    }
    ensure_start_dir(base)?;
    Ok(Startup::Dir(base.join(START_DIR_NAME)))
}

/// 启动文件夹独立放在启动器同目录：不存在时写内置模板（main.n + 横幅.n），已存在不覆盖。
fn ensure_start_dir(dir: &Path) -> Result<PathBuf, String> {
    let root = dir.join(START_DIR_NAME);
    if root.is_dir() {
        return Ok(root);
    }
    fs::create_dir_all(&root)
        .map_err(|e| format!("创建启动文件夹失败：{}：{e}", root.display()))?;
    fs::write(root.join("main.n"), DEFAULT_START_MAIN)
        .map_err(|e| format!("生成启动词库失败：{}：{e}", root.join("main.n").display()))?;
    fs::write(root.join("横幅.n"), DEFAULT_START_BANNER)
        .map_err(|e| format!("生成启动词库失败：{}：{e}", root.join("横幅.n").display()))?;
    println!("已生成启动文件夹：{}", root.display());
    Ok(root)
}

/// 选择一个可写缓存根目录：--cache → settings::CACHE_ROOT → exe 同目录 Nebula → 当前目录 Nebula。
fn writable_root(explicit: Option<&Path>) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Some(p) = nebula_launcher::settings::CACHE_ROOT {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("Nebula"));
        }
    }
    candidates.push(PathBuf::from("Nebula"));
    for root in candidates {
        if writable(&root) {
            return root;
        }
    }
    PathBuf::from("Nebula")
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 启动文件夹缺失时生成默认模板（main.n + 横幅.n），已存在不覆盖。
    #[test]
    fn ensures_start_dir_without_overwrite() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_launcher_start_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let root = ensure_start_dir(&dir).expect("create 启动/");
        assert_eq!(
            fs::read_to_string(root.join("main.n")).unwrap(),
            DEFAULT_START_MAIN
        );
        assert_eq!(
            fs::read_to_string(root.join("横幅.n")).unwrap(),
            DEFAULT_START_BANNER
        );
        // 已存在不覆盖。
        fs::write(root.join("main.n"), "自定义").unwrap();
        let again = ensure_start_dir(&dir).expect("keep 启动/");
        assert_eq!(fs::read_to_string(again.join("main.n")).unwrap(), "自定义");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 解析顺序：显式文件夹 → 显式文件 → 默认 启动/ → 默认 start.n → 生成 启动/。
    #[test]
    fn resolve_startup_prefers_dir_then_file() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_launcher_resolve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        // 只有 start.n 时回退单文件。
        fs::write(dir.join("start.n"), "单文件").unwrap();
        assert!(matches!(
            resolve_startup(&dir, None).unwrap(),
            Startup::File(_)
        ));
        // 出现 启动/ 目录后优先文件夹。
        fs::create_dir_all(dir.join("启动")).unwrap();
        fs::write(dir.join("启动/main.n"), "入口").unwrap();
        assert!(matches!(
            resolve_startup(&dir, None).unwrap(),
            Startup::Dir(_)
        ));
        // 显式 --start 指向文件时按文件处理。
        let f = dir.join("start.n");
        assert!(matches!(
            resolve_startup(&dir, Some(f.clone())).unwrap(),
            Startup::File(_)
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
