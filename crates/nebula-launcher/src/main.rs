use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nebula_launcher::{bundle, host};

/// 启动文件夹名（库形式启动入口）。
const START_DIR_NAME: &str = "start";
/// 启动文件夹缺失时写入启动器同目录的默认模板（源文件在 `crates/nebula-launcher/assets/start/`）。
const DEFAULT_START_MAIN: &str = include_str!("../assets/start/main.n");
/// 终端模板（与 `main.n` 同属一个启动词库，提供常驻 Shell 的启动 / 输入 / 断开）。
const DEFAULT_START_TERMINAL: &str = include_str!("../assets/start/终端.n");
/// 终端词库模板（与 `main.n` 同属一个启动词库，常驻 Shell 的每行输出作为触发词执行它）。
const DEFAULT_START_TERMINAL_DIC: &str = include_str!("../assets/start/终端词库.n");
/// 路由模板（与 `main.n` 同属一个启动词库，提供兜底 [函数]路由处理）。
const DEFAULT_START_ROUTER: &str = include_str!("../assets/start/路由.n");

fn main() {
    // 隐藏入口：面板调试桥会 spawn 当前可执行文件并带此参数，
    // 让 DAP 适配器跑在独立进程里（debug::enable 是进程级全局开关）。
    if std::env::args().nth(1).as_deref() == Some("--dap-stdio") {
        let code = match nebula::dap::run_stdio() {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("DAP 适配器失败：{e}");
                1
            }
        };
        std::process::exit(code);
    }

    // 面板「在线终端」靠 stdout 管道把进程输出（词库裸文本、`$打印`、扩展库 printf）收进
    // 环形缓冲。必须在任何输出之前建立，否则漏掉的启动横幅就再也进不了缓冲；
    // `--dap-stdio` 模式用 stdout 跑 DAP 协议，上面已提前退出，不会走到这里。
    nebula::console::start_stdout_capture();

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
    listen: Option<String>,
    start: Option<PathBuf>,
    debug: bool,
    dic_cache: bool,
}

/// 启动入口：库形式的启动文件夹。

fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli {
        runtime: None,
        data: None,
        listen: None,
        start: None,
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
            "--listen" => {
                cli.listen = Some(args.get(i + 1).ok_or("--listen 缺少地址参数")?.clone());
                i += 2;
            }
            "--start" => {
                cli.start = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--start 缺少目录参数")?,
                )));
                i += 2;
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
    println!("np <子命令>                  内置库管理器（等同 np CLI，np --help 查看用法）");
    println!(
        "无参数                       释放内嵌 pkg / start 后装配引擎、执行 start/ 启动词库，再生成 / 校验默认文件"
    );
    println!("--runtime <目录>             直接使用指定运行时目录（开发模式）");
    println!(
        "--data <目录>                指定数据根目录（默认启动器同目录）"
    );
    println!(
        "--listen <地址>              $创建服务器 未传地址时的默认监听（默认 127.0.0.1:8080）"
    );
    println!(
        "--start <文件夹>              指定启动文件夹（默认 <启动器目录>/start/，缺失时自动生成）"
    );
    println!("--dic-cache                  开启词库编译缓存（内存分层 + 磁盘）");
    println!("--debug                      开启引擎调试日志");
}

fn run() -> Result<i32, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

    // `nebula.exe np ...`：内置库管理器，与独立 np 命令等价。
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("np") {
        extract_embedded(&exe_dir)?;
        argv.remove(0);
        return Ok(nebula_launcher::pkg::cli::run(argv));
    }

    let cli = parse_args()?;
    // 单文件分发：首次运行把内嵌的 pkg/ 与 start/ 释放到启动器同目录；
    // `--runtime` 开发模式直接读给定目录，不释放。
    if cli.runtime.is_none() {
        extract_embedded(&exe_dir)?;
    }

    // 启动词库由启动器显式加载：--start 优先（相对启动器初始工作目录），否则与启动器同目录。
    let explicit_start = match cli.start.clone() {
        Some(p) => Some(absolutize(&p)?),
        None => None,
    };

    // 程序目录：--runtime 优先（开发 / 打包验证），否则就是启动器同目录。
    // `pkg/` 与 `start/` 由上面的内嵌释放平铺在这里。
    let program_dir = match cli.runtime.clone() {
        Some(dir) => {
            if !dir.is_dir() {
                return Err(format!("运行时目录不存在：{}", dir.display()));
            }
            absolutize(&dir)?
        }
        None => exe_dir,
    };

    // 数据根：--data → settings::DATA_ROOT → 启动器同目录，数据直接平铺，不再套 Nebula 子目录。
    let data_dir = cli
        .data
        .clone()
        .or_else(|| nebula_launcher::settings::DATA_ROOT.map(PathBuf::from))
        .unwrap_or_else(|| program_dir.clone());
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("创建工作目录失败：{e}"))?;
    if !writable(&data_dir) {
        return Err(format!(
            "数据目录不可写：{}（可用 --data <目录> 指定）",
            data_dir.display()
        ));
    }
    let data_dir = absolutize(&data_dir)?;
    // 这里只确定启动数据根目录；应用数据目录默认就是该工作目录，无需再设系统变量。
    std::env::set_current_dir(&data_dir).map_err(|e| format!("切换工作目录失败：{e}"))?;

    // 启动入口由启动器显式加载：--start 或 <启动器目录>/start/，缺失时生成启动文件夹模板。
    let startup = resolve_startup(&program_dir, explicit_start)?;

    // 启动器已静态链接宿主：不再加载外部 DLL，直接进入引擎。
    let mut cfg = serde_json::json!({
        "logDir": "",
        "debug": cli.debug,
        "programDir": program_dir.to_string_lossy(),
    });
    if let Some(addr) = cli.listen.as_deref() {
        cfg["listen"] = serde_json::Value::String(addr.to_string());
    }
    if cli.dic_cache {
        cfg["dicCache"] = serde_json::Value::Bool(true);
    }
    host::create(&cfg.to_string())?;
    host::run()?;

    // 宿主只装配引擎；启动入口由启动器单独加载。
    host::run_start_dir(&startup.to_string_lossy())?;

    // 启动词库执行完毕、数据目录就是工作目录：首次初始化生成全部默认文件，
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

/// 释放内嵌的 `pkg/` 与 `start/` 到启动器同目录。
///
/// `start/` 按 `nebula.ini` 的 `版本` 比对：内嵌版本比本地新就整目录覆盖，
/// 否则只在目录缺失时释放 —— 换新版 exe 后启动库能跟着更新，而不是"目录存在就永远跳过"。
/// `pkg/` 保持"缺了才释放"，各库的版本更新交给包管理器。
fn extract_embedded(dir: &Path) -> Result<(), String> {
    let Some((_raw, entries)) = bundle::read_self()? else {
        return Ok(());
    };

    let start_dir = dir.join(START_DIR_NAME);
    let local_ver = std::fs::read_to_string(start_dir.join("nebula.ini"))
        .ok()
        .and_then(|text| bundle::manifest_version(&text));
    let embedded_ver = bundle::embedded_version(&entries, START_DIR_NAME);
    let need_start = match (&embedded_ver, &local_ver) {
        (Some(new), Some(old)) => bundle::version_newer(new, old),
        (Some(_), None) => true,
        _ => !start_dir.is_dir(),
    };
    if need_start {
        bundle::ensure_extracted_subset(&entries, dir, START_DIR_NAME)?;
        if let Some(v) = &embedded_ver {
            println!("[启动器] 启动库已更新到 {v}");
        }
    }

    if !dir.join("pkg").is_dir() {
        bundle::ensure_extracted_subset(&entries, dir, "pkg")?;
    } else {
        sync_pkg(&entries, dir)?;
    }
    Ok(())
}

/// 按 `pkg/<库>/nebula.ini` 的 `版本` 逐个库同步（跟 `lib/` 一样的「内嵌资源释放」模型，
/// 区别是要比对版本）：内嵌版本比本地新就整库覆盖，版本相同或更旧则保留本地，
/// 这样用户对旧版库的改动不会在每次启动被抹掉，发新版 exe 时又能自动升级。
fn sync_pkg(entries: &[bundle::Entry], dir: &Path) -> Result<(), String> {
    let pkg_root = dir.join("pkg");
    // 收集内嵌清单里的库与版本
    let mut libs: Vec<(String, String)> = Vec::new();
    for e in entries {
        let name = e.name.replace('\\', "/");
        let Some(rest) = name.strip_prefix("pkg/") else {
            continue;
        };
        let Some((lib, tail)) = rest.split_once('/') else {
            continue;
        };
        if tail != "nebula.ini" {
            continue;
        }
        if let Some(v) = bundle::manifest_version(&String::from_utf8_lossy(&e.data)) {
            libs.push((lib.to_string(), v));
        }
    }

    for (lib, new_ver) in libs {
        let old_ver = std::fs::read_to_string(pkg_root.join(&lib).join("nebula.ini"))
            .ok()
            .and_then(|text| bundle::manifest_version(&text));
        let need = match &old_ver {
            Some(old) => bundle::version_newer(&new_ver, old),
            None => true,
        };
        if !need {
            continue;
        }
        let prefix = format!("pkg/{}", lib);
        bundle::ensure_extracted_subset(entries, dir, &prefix)?;
        println!("[启动器] 库 {} 更新到 {}", lib, new_ver);
    }
    Ok(())
}

/// 解析启动入口：显式 `--start` 必须是文件夹；默认用 `<base>/start/`，
/// 缺失时生成启动文件夹模板。
fn resolve_startup(base: &Path, explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.is_dir() {
            return Ok(p);
        }
        return Err(format!("启动文件夹不存在：{}", p.display()));
    }
    let dir = base.join(START_DIR_NAME);
    if dir.is_dir() {
        return Ok(dir);
    }
    ensure_start_dir(base)
}

/// 启动文件夹独立放在启动器同目录：不存在时写内置模板（main.n + 终端.n + 终端词库.n + 路由.n），已存在不覆盖。
fn ensure_start_dir(dir: &Path) -> Result<PathBuf, String> {
    let root = dir.join(START_DIR_NAME);
    if root.is_dir() {
        return Ok(root);
    }
    fs::create_dir_all(&root)
        .map_err(|e| format!("创建启动文件夹失败：{}：{e}", root.display()))?;
    fs::write(root.join("main.n"), DEFAULT_START_MAIN)
        .map_err(|e| format!("生成启动词库失败：{}：{e}", root.join("main.n").display()))?;
    fs::write(root.join("终端.n"), DEFAULT_START_TERMINAL)
        .map_err(|e| format!("生成启动词库失败：{}：{e}", root.join("终端.n").display()))?;
    fs::write(root.join("终端词库.n"), DEFAULT_START_TERMINAL_DIC)
        .map_err(|e| {
            format!(
                "生成启动词库失败：{}：{e}",
                root.join("终端词库.n").display()
            )
        })?;
    fs::write(root.join("路由.n"), DEFAULT_START_ROUTER)
        .map_err(|e| format!("生成启动词库失败：{}：{e}", root.join("路由.n").display()))?;
    println!("已生成启动文件夹：{}", root.display());
    Ok(root)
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

    /// 启动文件夹缺失时生成默认模板（main.n + 终端.n + 终端词库.n + 路由.n），已存在不覆盖。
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
        let root = ensure_start_dir(&dir).expect("create start/");
        assert_eq!(
            fs::read_to_string(root.join("main.n")).unwrap(),
            DEFAULT_START_MAIN
        );
        assert_eq!(
            fs::read_to_string(root.join("终端.n")).unwrap(),
            DEFAULT_START_TERMINAL
        );
        assert_eq!(
            fs::read_to_string(root.join("终端词库.n")).unwrap(),
            DEFAULT_START_TERMINAL_DIC
        );
        assert_eq!(
            fs::read_to_string(root.join("路由.n")).unwrap(),
            DEFAULT_START_ROUTER
        );
        // 已存在不覆盖。
        fs::write(root.join("main.n"), "自定义").unwrap();
        let again = ensure_start_dir(&dir).expect("keep start/");
        assert_eq!(fs::read_to_string(again.join("main.n")).unwrap(), "自定义");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 解析：默认用 start/（缺失时生成）；显式 --start 只接受文件夹。
    #[test]
    fn resolve_startup_uses_dir_only() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_launcher_resolve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        // 没有 start/ 时自动生成，且返回文件夹。
        let got = resolve_startup(&dir, None).unwrap();
        assert_eq!(got, dir.join("start"));
        assert!(got.is_dir());
        // 已存在时直接使用。
        assert_eq!(resolve_startup(&dir, None).unwrap(), got);
        // 显式 --start 指向存在的文件夹。
        assert_eq!(resolve_startup(&dir, Some(got.clone())).unwrap(), got);
        // 显式 --start 指向文件或不存在路径时报错。
        let f = dir.join("start.n");
        fs::write(&f, "单文件").unwrap();
        assert!(resolve_startup(&dir, Some(f)).is_err());
        assert!(resolve_startup(&dir, Some(dir.join("missing"))).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
