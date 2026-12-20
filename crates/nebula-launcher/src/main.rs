// Copyright (c) 2026 cjxpj <2960965389@qq.com>
// Licensed under the MIT License: use, modify and distribute freely,
// provided that the copyright and permission notice are retained.
// Full text: the LICENSE file at the repository root.
// SPDX-License-Identifier: MIT
use std::ffi::CStr;
use std::fs;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nebula_launcher::{bundle, host};

#[cfg(windows)]
mod console_shim;

/// 可选的内存统计分配器：默认只多一次原子读，开启 MEM_TRACK_ALLOCS 后才记账。
/// 与 `nebula-cli` 原先的入口保持一致，避免两处入口的内存特征出现差异。
#[global_allocator]
static GLOBAL: nebula::memtrack::TrackingAllocator = nebula::memtrack::TrackingAllocator;

/// 启动文件夹名（库形式启动入口）。
const START_DIR_NAME: &str = "start";
/// 内嵌原生库的条目前缀（`native/nebula.dll` 等）。
const NATIVE_DIR_NAME: &str = "native";
/// 原生库在启动器同目录的约定文件名；没有内嵌库时，只有该文件存在才写入 `NEBULA_PATH`。
#[cfg(windows)]
const NATIVE_LIB_NAME: &str = "nebula.dll";
#[cfg(target_os = "linux")]
const NATIVE_LIB_NAME: &str = "libnebula.so";
#[cfg(target_os = "macos")]
const NATIVE_LIB_NAME: &str = "libnebula.dylib";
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

    // 控制台壳子进程：只负责显示主进程输出、转发输入，不执行引擎。
    #[cfg(windows)]
    if console_shim::is_child() {
        console_shim::run_child();
    }

    // 字节码编译产物：优先于工具链子命令，直接作为应用启动。
    match nebula_launcher::compile::read_compiled_self() {
        Ok(Some(payload)) => {
            let code = match run_compiled(payload) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("启动失败：{e}");
                    1
                }
            };
            #[cfg(windows)]
            console_shim::cleanup();
            exit_flushing(code);
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("启动失败：{e}");
            std::process::exit(1);
        }
    }

    // 语言工具链子命令（lsp / lint / fmt / doc / test / dap / repl / ext-sign …）：
    // 与 `nebula-cli` 共用同一份实现（`nebula_launcher::cli`）。发布物只带本可执行文件，
    // 插件靠 `NEBULA_PATH` 找到 nebula.dll 后按同目录定位到这里，不必再单独分发 nebula-cli。
    // 必须排在 `start_stdout_capture` 之前：lsp / dap 用 stdout 跑协议帧，
    // 被环形缓冲截走会直接破坏协议流。
    if let Some(code) = run_cli_subcommand() {
        std::process::exit(code);
    }

    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("启动失败：{e}");
            1
        }
    };
    #[cfg(windows)]
    console_shim::cleanup();
    exit_flushing(code);
}

/// 退出前先排空 stdout 捕获管道，再走正常 `exit`。
///
/// 捕获是异步转发（见 [`nebula::console::start_stdout_capture`]），短命进程里
/// `--help` / `list` 这类一次性输出会在转发线程醒来之前就丢掉；启动失败摘要同理。
fn exit_flushing(code: i32) -> ! {
    nebula::console::flush_stdout_capture();
    std::process::exit(code)
}

/// 是否走控制台壳：只对正常启动生效，帮助 / 未知参数 / 库管理子命令保持原控制台输出。
#[cfg(windows)]
fn should_attach_console_shim() -> bool {
    if std::env::var_os("NEBULA_NO_CONSOLE_SHIM").is_some() {
        return false;
    }
    // debug 构建（F5 / AI 调试测试）一律不套控制台壳，保持原终端输出、不另开可见窗口；
    // 需要调试壳子逻辑时可显式设置 NEBULA_FORCE_CONSOLE_SHIM=1。
    if cfg!(debug_assertions)
        && std::env::var_os("NEBULA_FORCE_CONSOLE_SHIM").is_none()
    {
        return false;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first() {
        if first == "np" || nebula_launcher::pkg::cli::is_command(first) {
            return false;
        }
    }
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--runpath" => {
                if i + 1 >= args.len() {
                    return false;
                }
                i += 2;
            }
            "--debug" | "--dic-cache" => i += 1,
            s if s.starts_with('-') => return false,
            _ => i += 1,
        }
    }
    true
}

/// 首参数是本工具链子命令就就地执行并返回退出码；否则返回 `None` 交回启动流程。
///
/// 让发布态的 `nebula.exe` 同时充当 `nebula-cli`：`nebula.exe lsp` / `lint` / `fmt` …
/// 插件与 CI 只需定位这一个可执行文件。启动器自身的 `--runpath` 等参数都以 `--` 开头，
/// 与这里的位置参数白名单不重叠，不会误吞。
fn run_cli_subcommand() -> Option<i32> {
    /// `cli::run` 认识的全部子命令；增删子命令时两处必须同步。
    const VERBS: &[&str] = &[
        "fmt", "format", "fix", "lint", "doc", "test", "lsp", "dap", "ext-sign", "ext-verify",
        "types", "ts-type", "repl", "run", "compile", "build",
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first()?;
    if !VERBS.contains(&first.as_str()) {
        return None;
    }
    Some(match nebula_launcher::cli::run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("nebula: {e}");
            2
        }
    })
}

struct Cli {
    runpath: Option<PathBuf>,
    startup: Option<PathBuf>,
    debug: bool,
    dic_cache: bool,
}

/// 解析启动器参数；第一个位置参数是启动词库文件或文件夹。
fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli {
        runpath: None,
        startup: None,
        debug: false,
        dic_cache: false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--runpath" => {
                cli.runpath = Some(PathBuf::from(nebula::util::expand_env_path(
                    args.get(i + 1).ok_or("--runpath 缺少目录参数")?,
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
                // 帮助文本同样走捕获管道，必须排空后才退出，否则终端上看不到。
                exit_flushing(0);
            }
            s if s.starts_with('-') => {
                return Err(format!("未知参数：{s}（--help 查看用法）"))
            }
            s => {
                if cli.startup.is_some() {
                    return Err(format!("多余的参数：{s}（只接受一个启动词库）"));
                }
                cli.startup = Some(PathBuf::from(nebula::util::expand_env_path(s)));
                i += 1;
            }
        }
    }
    Ok(cli)
}

fn print_help() {
    println!("Nebula 启动器");
    println!(
        "<子命令>                     内置库管理器，如 install <来源> / list / remove / pack（install --help 查看全部）"
    );
    println!(
        "无参数                       释放内嵌 pkg / start 后装配引擎、执行 start/ 启动词库，再生成 / 校验默认文件"
    );
    println!(
        "[启动词库]                   启动词库文件或文件夹（默认 <运行目录>/start/，缺失时自动生成）"
    );
    println!(
        "--runpath <目录>             指定运行目录（数据根，默认当前工作目录）"
    );
    println!("--dic-cache                  开启磁盘编译缓存（内存缓存用全局变量 DIC_CACHE_MEM 开启）");
    println!("--debug                      开启引擎调试日志");
}

/// 清理在线更新留下的旧程序文件（`<exe>.old`）：旧进程刚退出时文件可能仍被占用，后台重试几次。
fn cleanup_old_exe() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut old = exe.into_os_string();
    old.push(".old");
    let old = PathBuf::from(old);
    if !old.is_file() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    });
}

fn run() -> Result<i32, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    cleanup_old_exe();

    // `nebula.exe install ...`：内置库管理器，子命令可直接写；`np` 前缀保留为兼容写法。
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    let np_prefix = argv.first().map(String::as_str) == Some("np");
    let direct = argv
        .first()
        .is_some_and(|a| nebula_launcher::pkg::cli::is_command(a));
    if np_prefix || direct {
        // 库管理器的运行目录同样取当前工作目录，内嵌 pkg / start 释放到这里。
        let runpath = std::env::current_dir().unwrap_or_else(|_| exe_dir.clone());
        let native = extract_embedded(&runpath, &exe_dir)?;
        let dll = native.unwrap_or_else(|| exe_dir.join(NATIVE_LIB_NAME));
        register_launcher_path(&dll);
        if np_prefix {
            argv.remove(0);
        }
        return Ok(nebula_launcher::pkg::cli::run(argv));
    }

    let cli = parse_args()?;

    // 启动词库由启动器显式加载：第一个位置参数优先（相对启动器初始工作目录）。
    let explicit_start = match cli.startup.clone() {
        Some(p) => Some(absolutize(&p)?),
        None => None,
    };

    // 运行目录：--runpath → settings::DATA_ROOT → 当前工作目录；pkg/、start/ 与数据都平铺在这里。
    let cwd = std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?;
    let runpath = cli
        .runpath
        .clone()
        .or_else(|| nebula_launcher::settings::DATA_ROOT.map(PathBuf::from))
        .unwrap_or(cwd);
    std::fs::create_dir_all(&runpath).map_err(|e| format!("创建运行目录失败：{e}"))?;
    if !writable(&runpath) {
        return Err(format!(
            "运行目录不可写：{}（可用 --runpath <目录> 指定）",
            runpath.display()
        ));
    }
    let runpath = absolutize(&runpath)?;
    std::env::set_current_dir(&runpath).map_err(|e| format!("切换工作目录失败：{e}"))?;

    // 正常启动的窗口模式：启动隐藏开关 > 控制台壳子进程 > 普通控制台。
    enter_console_mode(&runpath);
    // 面板「在线终端」靠 stdout 管道把进程输出（词库裸文本、`$打印`、扩展库 printf）收进
    // 环形缓冲。必须在任何输出之前建立，否则漏掉的启动横幅就再也进不了缓冲。
    nebula::console::start_stdout_capture();

    // 统一从内嵌资源释放 / 同步 pkg/ 与 start/ 到运行目录；原生库仍在启动器同目录。
    let native = extract_embedded(&runpath, &exe_dir)?;
    // NEBULA_PATH 写原生库完整路径；没有内嵌库时用启动器同目录的约定路径（文件存在才写）。
    let dll = native.unwrap_or_else(|| exe_dir.join(NATIVE_LIB_NAME));
    register_launcher_path(&dll);

    // 程序目录就是运行目录；引擎的 pkg 根与默认启动文件夹都以它为基准。
    let program_dir = runpath;

    // 启动入口由启动器显式加载：位置参数（文件或文件夹）或 <运行目录>/start/，缺失时报错。
    let startup = resolve_startup(&program_dir, explicit_start)?;

    // 启动器已静态链接宿主：不再加载外部 DLL，直接进入引擎。
    let mut cfg = serde_json::json!({
        "logDir": "",
        "debug": cli.debug,
        "programDir": program_dir.to_string_lossy(),
    });
    if cli.dic_cache {
        cfg["dicCache"] = serde_json::Value::Bool(true);
    }
    host::create(&cfg.to_string())?;
    host::run()?;

    // 依赖准备、启动词库执行与默认文件校验放到后台线程：启动词库可能联网下载或初始化较慢，
    // 不阻塞启动器主线程，主线程只负责等待结果并监控服务状态。
    let (start_tx, start_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let startup_path = startup.clone();
    let program_dir_bg = program_dir.clone();
    std::thread::Builder::new()
        .name("nebula-startup".to_string())
        .spawn(move || {
            let result = (|| -> Result<(), String> {
                // 启动成功前检索库索引列表，把启动词库及其依赖引用到的缺失库提前下载到 pkg/。
                // 必需库下载失败会直接返回错误，启动不继续。
                nebula_launcher::pkg::prepare_startup(
                    &startup_path,
                    &program_dir_bg.join("pkg"),
                    &program_dir_bg,
                )?;

                // 宿主只装配引擎；启动入口由启动器单独加载：文件走 run_start，文件夹走 run_start_dir。
                if startup_path.is_file() {
                    host::run_start(&startup_path.to_string_lossy())?;
                } else {
                    host::run_start_dir(&startup_path.to_string_lossy())?;
                }

                // 启动词库执行完毕、数据目录就是工作目录：首次初始化生成全部默认文件，
                // 已初始化则只校验，缺文件直接报错退出。
                nebula_launcher::defaults::load_defaults()
                    .map_err(|e| format!("默认文件校验失败：{e}"))?;
                Ok(())
            })();
            let _ = start_tx.send(result);
        })
        .map_err(|e| format!("启动线程创建失败：{e}"))?;

    wait_until_exit(Some(start_rx))?;
    Ok(0)
}

/// 按需进入 Windows 窗口 / 控制台壳模式（其他平台为空操作）。
fn enter_console_mode(runpath: &Path) {
    #[cfg(windows)]
    if std::env::var_os("NEBULA_NO_CONSOLE_SHIM").is_none() {
        if console_shim::start_hidden_enabled(runpath) {
            console_shim::enter_hidden_mode();
        } else if should_attach_console_shim()
            && !console_shim::is_debugger_attached()
            && console_shim::owns_exclusive_console()
        {
            console_shim::attach();
        }
    }
    #[cfg(not(windows))]
    let _ = runpath;
}

/// 启动字节码编译应用：不释放 pkg/start 源码，直接执行内嵌预编译产物。
fn run_compiled(payload: nebula_launcher::compile::CompiledPayload) -> Result<i32, String> {
    cleanup_old_exe();
    let cwd = std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?;
    let mut runpath: Option<PathBuf> = None;
    let mut debug = false;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--runpath" => {
                let value = args.get(i + 1).ok_or("--runpath 缺少目录参数")?;
                runpath = Some(PathBuf::from(nebula::util::expand_env_path(value)));
                i += 2;
            }
            "--debug" => {
                debug = true;
                i += 1;
            }
            "-h" | "--help" => {
                println!("Nebula 字节码编译应用（入口 {}）", payload.entry);
                println!("--runpath <目录>  指定运行目录（数据根，默认当前工作目录）");
                println!("--debug           开启引擎调试日志");
                return Ok(0);
            }
            // 其余参数原样留给词库通过 `$程序参数$` 读取。
            _ => i += 1,
        }
    }
    let runpath = runpath
        .or_else(|| nebula_launcher::settings::DATA_ROOT.map(PathBuf::from))
        .unwrap_or(cwd);
    std::fs::create_dir_all(&runpath).map_err(|e| format!("创建运行目录失败：{e}"))?;
    if !writable(&runpath) {
        return Err(format!(
            "运行目录不可写：{}（可用 --runpath <目录> 指定）",
            runpath.display()
        ));
    }
    let runpath = absolutize(&runpath)?;
    std::env::set_current_dir(&runpath).map_err(|e| format!("切换工作目录失败：{e}"))?;
    enter_console_mode(&runpath);
    nebula::console::start_stdout_capture();
    nebula_launcher::compile::boot_compiled(&payload, &runpath, debug)?;
    wait_until_exit(None)?;
    Ok(0)
}

/// 等待启动完成并按服务状态 / 托盘事件退出；结束后统一停机。
fn wait_until_exit(
    startup_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
) -> Result<(), String> {
    let mut startup_done = startup_rx.is_none();
    let mut idle = 0;
    #[cfg(target_os = "macos")]
    let mut last_tick = std::time::Instant::now();
    loop {
        // macOS 原生窗口依赖主线程泵 AppKit 事件；这里把 1 秒节拍拆成 10ms 轮询。
        #[cfg(target_os = "macos")]
        while last_tick.elapsed() < Duration::from_secs(1) {
            nebula::ui_pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(target_os = "macos")]
        {
            last_tick = std::time::Instant::now();
        }
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(Duration::from_secs(1));
        #[cfg(windows)]
        match console_shim::poll() {
            console_shim::ShimEvent::ChildClosed => {
                if nebula::builtins::background::enabled() {
                    console_shim::show_tray();
                } else {
                    break;
                }
            }
            console_shim::ShimEvent::Quit => break,
            console_shim::ShimEvent::None => {}
        }
        if !startup_done {
            let rx = startup_rx.as_ref().expect("startup_rx 在启动完成前必定存在");
            match rx.try_recv() {
                Ok(Ok(())) => startup_done = true,
                Ok(Err(e)) => {
                    let _ = host::shutdown();
                    return Err(e);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = host::shutdown();
                    return Err("启动线程异常退出".to_string());
                }
            }
        }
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

    let _ = host::shutdown();
    Ok(())
}

/// 释放内嵌的 `pkg/` 与 `start/` 到运行目录，原生库仍释放到启动器同目录。
///
/// 返回释放后的原生库完整路径（没有内嵌原生库时为 None）。
/// `start/` 按 `nebula.ini` 的 `版本` 比对：内嵌版本比本地新就整目录覆盖，
/// 否则只在目录缺失时释放 —— 换新版 exe 后启动库能跟着更新，而不是"目录存在就永远跳过"。
/// `pkg/` 缺失时整目录释放，已存在则按库逐个比对版本（见 `sync_pkg`）；
/// 库升级是「彻底覆盖」——本地多出来的文件会被清掉，不做新旧共存。
fn extract_embedded(dir: &Path, native_dir: &Path) -> Result<Option<PathBuf>, String> {
    let entries = match bundle::read_self()? {
        Some((_raw, entries)) => entries,
        None => {
            // 开发构建没有追加包：用编译期嵌入的 assets/。
            #[cfg(debug_assertions)]
            {
                bundle::dev_entries()
            }
            #[cfg(not(debug_assertions))]
            {
                return Ok(None);
            }
        }
    };

    let start_dir = dir.join(START_DIR_NAME);
    let local_ver = std::fs::read_to_string(start_dir.join("nebula.ini"))
        .ok()
        .and_then(|text| bundle::manifest_version(&text));
    let embedded_ver = bundle::embedded_version(&entries, START_DIR_NAME);
    let (need_start, upgraded) = match (&embedded_ver, &local_ver) {
        (Some(new), Some(old)) => {
            let newer = bundle::version_newer(new, old);
            (newer, newer)
        }
        (Some(_), None) => (true, false),
        _ => (!start_dir.is_dir(), false),
    };
    if need_start {
        bundle::ensure_extracted_subset(&entries, dir, START_DIR_NAME)?;
        // 首次释放没有旧版本可比，只算安装，不打印更新提示。
        if upgraded {
            if let Some(v) = &embedded_ver {
                println!("[启动器] 启动库已更新到 {v}");
            }
        }
    }

    if !dir.join("pkg").is_dir() {
        bundle::ensure_extracted_subset(&entries, dir, "pkg")?;
    } else {
        sync_pkg(&entries, dir)?;
    }
    for name in nebula_launcher::pkg::sync::cleanup_duplicate_libs(&dir.join("pkg")) {
        println!("[启动器] 清理重复旧库：{name}");
    }
    // 应用自带的 lib/ 随包释放（缺失时一次性释放，已有本地文件不覆盖）。
    if !dir.join("lib").is_dir() {
        bundle::ensure_extracted_subset(&entries, dir, "lib")?;
    }

    extract_native(&entries, native_dir)
}

/// 释放内嵌原生库（`native/nebula.dll`）到启动器同目录，返回主库完整路径。
///
/// 是否覆盖由 dll 自己导出的 `NebulaVersion` 决定：本地版本比当前引擎旧（或不是
/// 有效 dll）才写新的；本地更新则保留，避免用旧包降级。这样换发新版 exe 时，
/// 同目录的 `nebula.dll` 会跟着更新，MC 端按版本号即可判断要不要刷新缓存。
fn extract_native(entries: &[bundle::Entry], dir: &Path) -> Result<Option<PathBuf>, String> {
    let mut primary: Option<PathBuf> = None;
    for entry in entries {
        let name = entry.name.replace('\\', "/");
        let Some(file) = name.strip_prefix(&format!("{NATIVE_DIR_NAME}/")) else {
            continue;
        };
        // 只释放顶层库文件；子目录留给将来的伴生资源，不在这里处理。
        if file.is_empty() || file.contains('/') {
            continue;
        }
        let target = dir.join(file);
        let local = dll_version(&target);
        let need = match &local {
            Some(v) => bundle::version_newer(nebula::VERSION, v),
            None => true,
        };
        if !need {
            if target.is_file() && primary.is_none() {
                primary = Some(target);
            }
            continue;
        }
        // 目标可能正被运行中的 MC 进程加载（Windows 会锁文件）：更新失败只提示，
        // 不阻断启动器本身——它不依赖这个库，MC 下次重启会再用新包覆盖。
        if let Err(e) = fs::write(&target, &entry.data) {
            println!(
                "[启动器] 原生库更新失败（{}）：{e}；如有服务正在使用它，请重启后再试",
                target.display()
            );
            if target.is_file() && primary.is_none() {
                primary = Some(target);
            }
            continue;
        }
        // 只有本地已有旧版本、检测到版本不一致时才提示更新。
        if local.is_some() {
            if let Some(v) = dll_version(&target) {
                println!("[启动器] 原生库 {} 已更新到 {v}", file);
            }
        }
        if primary.is_none() {
            primary = Some(target);
        }
    }
    Ok(primary)
}

/// 原生库文件存在时把完整路径写入当前用户环境变量 `NEBULA_PATH`；失败只提示，不影响启动。
fn register_launcher_path(dll: &Path) {
    if !dll.is_file() {
        return;
    }
    match register_user_path(dll) {
        Ok(true) => println!("[启动器] 已把 {} 写入用户环境变量 NEBULA_PATH", dll.display()),
        Ok(false) => {}
        Err(e) => println!("[启动器] 写入 NEBULA_PATH 失败：{e}"),
    }
}

/// 把原生库完整路径写入当前用户环境变量 `NEBULA_PATH`；值未变返回 false。
///
/// 用户环境变量在 `HKCU\Environment`，不需要管理员权限。
#[cfg(windows)]
fn register_user_path(dll: &Path) -> Result<bool, String> {
    use windows_registry::CURRENT_USER;

    let key = CURRENT_USER
        .create("Environment")
        .map_err(|e| format!("打开用户环境变量失败：{e}"))?;
    let dll_text = dll.to_string_lossy();
    if key.get_string("NEBULA_PATH").ok().as_deref() == Some(dll_text.as_ref()) {
        return Ok(false);
    }
    key.set_string("NEBULA_PATH", &dll_text)
        .map_err(|e| format!("写入 NEBULA_PATH 失败：{e}"))?;
    Ok(true)
}

/// 非 Windows：不持久化环境变量。
#[cfg(not(windows))]
fn register_user_path(_dll: &Path) -> Result<bool, String> {
    Ok(false)
}

/// 读取 dll 导出的 `NebulaVersion`，解析 `{"ok":true,"data":"x.y.z"}` 里的版本号。
///
/// 文件不存在 / 不是有效库 / 缺符号时返回 None（调用方据此决定覆盖）。
fn dll_version(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    unsafe {
        let lib = libloading::Library::new(path).ok()?;
        let version: libloading::Symbol<unsafe extern "C" fn() -> *mut c_char> =
            lib.get(b"NebulaVersion").ok()?;
        let free: libloading::Symbol<unsafe extern "C" fn(*mut c_char)> =
            lib.get(b"NebulaFreeString").ok()?;
        let ptr = version();
        if ptr.is_null() {
            return None;
        }
        let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        free(ptr);
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        value.get("data")?.as_str().map(str::to_string)
    }
}

/// 按 `pkg/<库>/nebula.ini` 的 `版本` 逐个库同步（跟 `lib/` 一样的「内嵌资源释放」模型，
/// 区别是要比对版本）：内嵌版本比本地新就整库覆盖，版本相同或更旧则保留本地，
/// 这样用户对旧版库的改动不会在每次启动被抹掉，发新版 exe 时又能自动升级。
/// 覆盖前先按内嵌清单清掉本地多出来的文件（`bundle::prune_subset`），
/// 只对「本次要升级的库」动手，`pkg/` 下用户自建的库不参与。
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
        // 先清旧再释放：只覆盖同名文件会让改过名/删掉的文档与子包留在用户机器上。
        match bundle::prune_subset(entries, dir, &prefix) {
            Ok(report) => {
                if report.removed > 0 {
                    println!("[启动器] 库 {} 清理旧文件 {} 个", lib, report.removed);
                }
                if !report.failed.is_empty() {
                    println!(
                        "[启动器] 库 {} 有 {} 个旧文件未能删除（可能被占用）：{}",
                        lib,
                        report.failed.len(),
                        report.failed.join("；")
                    );
                }
            }
            Err(e) => println!("[启动器] 库 {} 清理旧文件失败：{e}", lib),
        }
        bundle::ensure_extracted_subset(entries, dir, &prefix)?;
        println!("[启动器] 库 {} 更新到 {}", lib, new_ver);
    }
    Ok(())
}

/// 解析启动入口：显式路径可以是词库文件或文件夹；默认用 `<base>/start/`，缺失时报错
///（发布物应由 nebula-pack 把 `start/` 打进尾部包后释放）。
fn resolve_startup(base: &Path, explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.is_file() || p.is_dir() {
            return Ok(p);
        }
        return Err(format!("启动词库不存在：{}", p.display()));
    }
    let dir = base.join(START_DIR_NAME);
    if dir.is_dir() {
        return Ok(dir);
    }
    Err(format!(
        "启动词库不存在：{}（发布物需用 nebula-pack 打包，或手动放置 start/ 目录）",
        dir.display()
    ))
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

    /// 解析：默认用 start/（缺失时报错）；显式路径接受词库文件或文件夹。
    #[test]
    fn resolve_startup_accepts_file_or_dir() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_launcher_resolve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        // 没有 start/ 时直接报错，不再生成模板。
        let err = resolve_startup(&dir, None).unwrap_err();
        assert!(err.contains("启动词库不存在"), "{err}");
        // 手动放置 start/ 后直接使用。
        let start = dir.join("start");
        fs::create_dir_all(&start).unwrap();
        assert_eq!(resolve_startup(&dir, None).unwrap(), start);
        // 显式路径指向存在的文件夹。
        assert_eq!(resolve_startup(&dir, Some(start.clone())).unwrap(), start);
        // 显式路径指向词库文件也接受；不存在路径报错。
        let f = dir.join("start.n");
        fs::write(&f, "单文件").unwrap();
        assert_eq!(resolve_startup(&dir, Some(f.clone())).unwrap(), f);
        assert!(resolve_startup(&dir, Some(dir.join("missing"))).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    fn pkg_entry(name: &str, text: &str) -> bundle::Entry {
        bundle::Entry {
            name: name.to_string(),
            data: text.as_bytes().to_vec(),
            raw_len: text.len(),
        }
    }

    /// 库升级是一次彻底覆盖：本地多出来的旧文件被清掉、同名文件被新版覆盖；
    /// 版本未变、或内嵌清单里根本没有的库一律不动。
    #[test]
    fn sync_pkg_prunes_stale_files_on_upgrade() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_sync_pkg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(dir.join("pkg/demo/旧子包")).unwrap();
        fs::create_dir_all(dir.join("pkg/保持")).unwrap();
        fs::create_dir_all(dir.join("pkg/自建库")).unwrap();
        fs::write(dir.join("pkg/demo/nebula.ini"), "版本 = 1.0.0\n").unwrap();
        fs::write(dir.join("pkg/demo/main.n"), "旧").unwrap();
        fs::write(dir.join("pkg/demo/旧子包/main.n"), "已下线").unwrap();
        fs::write(dir.join("pkg/保持/nebula.ini"), "版本 = 1.0.0\n").unwrap();
        fs::write(dir.join("pkg/保持/我的.n"), "用户自建").unwrap();
        fs::write(dir.join("pkg/自建库/main.n"), "清单外").unwrap();

        let entries = vec![
            pkg_entry("pkg/demo/nebula.ini", "版本 = 1.0.1\n"),
            pkg_entry("pkg/demo/main.n", "新"),
            pkg_entry("pkg/保持/nebula.ini", "版本 = 1.0.0\n"),
        ];
        sync_pkg(&entries, &dir).unwrap();

        assert_eq!(
            fs::read_to_string(dir.join("pkg/demo/nebula.ini")).unwrap(),
            "版本 = 1.0.1\n"
        );
        assert_eq!(fs::read_to_string(dir.join("pkg/demo/main.n")).unwrap(), "新");
        assert!(!dir.join("pkg/demo/旧子包").exists(), "改名/下线的子包要清掉");
        assert!(
            dir.join("pkg/保持/我的.n").exists(),
            "版本相同不该动本地文件"
        );
        assert!(
            dir.join("pkg/自建库/main.n").exists(),
            "内嵌清单里没有的库不该被碰"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
