use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use nebula::{dic_list_tests, dic_run_test, dic_run_timeout, Engine, EngineConfig, NebulaDic};
use nebula_launcher::defaults;

fn main() {
    nebula::init();

    let cwd = std::env::current_dir().unwrap_or_default();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| cwd.clone());
    // 开发目录（cwd/pkg）优先；打包后使用可执行文件同级的 pkg/。
    let program_dir = if cwd.join("pkg").is_dir() {
        cwd.clone()
    } else {
        exe_dir.clone()
    };
    let dev_runtime = cwd.join("dev").join("host-runtime");
    nebula::layout::set_program_dir(&program_dir.to_string_lossy());
    // 给带 `模块` 的库补 lock，模块路径引入才能离线解析。
    let _ = nebula_pkg::ensure_lock(&nebula::layout::pkg_root());

    let args = apply_engine_flags(&std::env::args().skip(1).collect::<Vec<_>>());
    if !args.is_empty() {
        let code = run_cli(&args);
        std::process::exit(code);
    }

    let config = EngineConfig {
        data_dir: String::new(),
        log_dir: String::new(),
        debug: false,
    };
    let mut engine = Engine::new(config);

    println!("Nebula 引擎 v{}", nebula::VERSION);
    if let Err(e) = engine.run() {
        eprintln!("启动失败：{}", e);
        std::process::exit(1);
    }
    // 与便携启动器一致：面板 WS 接口随宿主一起就绪。
    nebula_launcher::panel_api::install();

    let start_path = find_start(&program_dir, &cwd, &dev_runtime);
    if let Some(path) = start_path {
        // 仓库开发形态：用 dev/host-runtime 作为启动工作目录，数据落在其 NebulaData/；
        // 程序目录仍是仓库根，保证 pkg/ 库能被 $引入。
        if path.parent() == Some(dev_runtime.as_path()) {
            let _ = std::env::set_current_dir(&dev_runtime);
        }
        if let Err(e) = engine.run_start(&path) {
            eprintln!("启动词库执行失败：{}", e);
            std::process::exit(1);
        }
        // start.n 已执行完毕、工作目录已确定；按最终工作目录补齐 private / public 等默认文件。
        match defaults::load_defaults() {
            Ok(report) => println!(
                "默认文件：{}（复制 {} 个，保留 {} 个）",
                report.working_dir,
                report.copied.len(),
                report.kept
            ),
            Err(e) => eprintln!("默认文件加载失败：{e}"),
        }
        // 默认文件就绪后再载入启动库。
        match nebula_launcher::libraries::boot_auto_libraries(&engine) {
            Ok(report) if report.libs.is_empty() => {
                println!("启动库：无（nebula.ini 未标记 启动 = true）")
            }
            Ok(report) => println!(
                "启动库：{}（服务器 {}）",
                report.libs.join("、"),
                report.server
            ),
            Err(e) => eprintln!("启动库载入失败：{e}"),
        }
    } else {
        println!("未找到 start.n（程序目录 / 当前目录）");
    }

    loop {
        if !nebula::httpd::all().iter().any(|s| s.is_running()) {
            println!("服务未在运行，已退出");
            let _ = engine.shutdown(std::time::Duration::from_millis(
                nebula::settings::SHUTDOWN_DRAIN_MS as u64,
            ));
            return;
        }
        thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn find_start(program_dir: &Path, cwd: &Path, dev_runtime: &Path) -> Option<PathBuf> {
    for p in [
        dev_runtime.join("start.n"),
        program_dir.join("start.n"),
        cwd.join("start.n"),
    ] {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 提取引擎级开关（--listen <地址> / --dic-cache），返回其余命令行参数。
fn apply_engine_flags(args: &[String]) -> Vec<String> {
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--listen" => match args.get(i + 1) {
                Some(addr) => {
                    nebula::httpd::set_default_listen(addr);
                    i += 2;
                }
                None => {
                    eprintln!("--listen 缺少监听地址");
                    i += 1;
                }
            },
            "--dic-cache" => {
                nebula::runner::set_dic_cache(Some(true));
                i += 1;
            }
            "--strict" | "-strict" => {
                nebula::strict::set_enabled(true);
                rest.push(args[i].clone());
                i += 1;
            }
            other => {
                rest.push(other.to_string());
                i += 1;
            }
        }
    }
    rest
}

/// 命令行工具：返回进程退出码。
fn run_cli(args: &[String]) -> i32 {
    match args[0].as_str() {
        "-v" => {
            println!("{}", nebula::VERSION);
            0
        }
        "-help" | "--help" => {
            print_help();
            0
        }
        "-run" => {
            if args.len() < 2 {
                eprintln!("-run 缺少文件参数");
                return 2;
            }
            let trigger = args.get(2).cloned().unwrap_or_else(|| "main".to_string());
            let timeout = match args.get(3) {
                Some(s) => match s.parse::<u64>() {
                    Ok(n) => n,
                    Err(_) => {
                        eprintln!("超时秒数非法");
                        return 2;
                    }
                },
                None => 0,
            };
            let dic = match NebulaDic::from_file(&args[1]) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("读取词库失败：{}", e);
                    return 1;
                }
            };
            let errors: Vec<_> = dic
                .data
                .warnings
                .iter()
                .filter(|w| w.level == "error")
                .collect();
            if !errors.is_empty() {
                for w in errors {
                    eprintln!("[error] 第{}行：{}", w.line, w.text);
                }
                return 1;
            }
            let outcome = dic_run_timeout(&Arc::new(dic), &trigger, timeout * 1000);
            print!("{}", outcome.output);
            if outcome.timed_out {
                eprintln!("执行超时");
                return 1;
            }
            if outcome.fell_back {
                eprintln!("触发词未命中：{}", trigger);
                return 1;
            }
            0
        }
        "-test" => {
            if args.len() < 2 {
                eprintln!("-test 缺少文件参数");
                return 2;
            }
            let dic = match NebulaDic::from_file_with_tests(&args[1]) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("读取词库失败：{}", e);
                    return 1;
                }
            };
            let all = dic_list_tests(&dic);
            if all.is_empty() {
                eprintln!("没有 [测试] 词条：{}", args[1]);
                return 1;
            }
            let selected: Vec<String> = match args.get(2) {
                Some(name) => vec![name.clone()],
                None => all,
            };
            let mut failed = 0usize;
            for name in selected {
                match dic_run_test(&dic, &name) {
                    Some(result) if result.passed => {
                        println!("ok   {} ({}ms)", result.name, result.duration_ms);
                    }
                    Some(result) => {
                        failed += 1;
                        let why = if result.error.is_empty() {
                            "执行被终止（检查 %报错% 或 返回）"
                        } else {
                            result.error.as_str()
                        };
                        println!("FAIL {}：{}", result.name, why);
                        if !result.output.is_empty() {
                            println!("{}", result.output);
                        }
                    }
                    None => {
                        failed += 1;
                        println!("FAIL {}：未找到 [测试] 词条", name);
                    }
                }
            }
            if failed > 0 {
                println!("{} 个测试失败", failed);
                1
            } else {
                0
            }
        }
        "-check" => {
            if args.len() < 2 {
                eprintln!("-check 缺少文件参数");
                return 2;
            }
            let text = match std::fs::read_to_string(&args[1]) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("读取词库失败：{}", e);
                    return 1;
                }
            };
            let strict = nebula::strict::enabled()
                || args
                    .iter()
                    .skip(2)
                    .any(|a| a == "--strict" || a == "-strict");
            let checked = if strict {
                nebula::runner::check_dic_strict(&args[1], &text)
            } else {
                nebula::runner::check_dic(&args[1], &text)
            };
            match checked {
                Ok(warnings) => {
                    let errors = warnings.iter().filter(|w| w.level == "error").count();
                    let warns = warnings.iter().filter(|w| w.level == "warning").count();
                    for w in &warnings {
                        println!("[{}] 第{}行：{}", w.level, w.line, w.text);
                    }
                    if warnings.is_empty() {
                        println!("检测通过：无警告，无报错");
                    } else {
                        println!("检测结果：{} 个错误，{} 个警告", errors, warns);
                    }
                    if errors > 0 {
                        return 1;
                    }
                    0
                }
                Err(e) => {
                    eprintln!("检测失败：{}", e);
                    1
                }
            }
        }
        "-format" => {
            if args.len() < 2 {
                eprintln!("-format 缺少文件参数");
                return 2;
            }
            let write_back = args.iter().any(|a| a == "-w" || a == "--write");
            let text = match std::fs::read_to_string(&args[1]) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("读取词库失败：{}", e);
                    return 1;
                }
            };
            let formatted = if args[1].to_lowercase().ends_with(".wn") {
                nebula::format::format_web_dic(&text)
            } else {
                nebula::format::format_dic(&text)
            };
            let changed = formatted != text;
            if !changed {
                println!("当前词库已是最佳缩进");
                return 0;
            }
            if write_back {
                if let Err(e) = std::fs::write(&args[1], &formatted) {
                    eprintln!("写入失败：{}", e);
                    return 1;
                }
                println!("已格式化并写回：{}", args[1]);
            } else {
                print!("{}", formatted);
            }
            0
        }
        "-dic2json" => {
            if args.len() < 2 {
                eprintln!("-dic2json 缺少文件参数");
                return 2;
            }
            let text = match std::fs::read_to_string(&args[1]) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("读取词库失败：{}", e);
                    return 1;
                }
            };
            let ir = nebula::ir::nebula_to_ir(&text);
            let json = serde_json::to_string(&ir).unwrap_or_default();
            output_or_print(&args, &json);
            0
        }
        "-json2dic" => {
            if args.len() < 2 {
                eprintln!("-json2dic 缺少文件参数");
                return 2;
            }
            let text = match std::fs::read_to_string(&args[1]) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("读取 JSON 失败：{}", e);
                    return 1;
                }
            };
            let ir: nebula::ir::Ir = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("解析 JSON 失败：{}", e);
                    return 1;
                }
            };
            let code = nebula::ir::ir_to_nebula(&ir);
            output_or_print(&args, &code);
            0
        }
        other => {
            eprintln!("未知命令：{}", other);
            2
        }
    }
}

fn print_help() {
    println!("Nebula 引擎命令行");
    println!("-v                          显示版本");
    println!("-help                       显示帮助");
    println!("-run <文件> [触发词] [超时秒] 执行词库（触发词默认 main，超时 0 表示不限制）");
    println!("-test <文件> [测试名]       运行 [测试] 词条（不写测试名跑全部）");
    println!("-check <文件> [--strict]    预编译检测词库；--strict 把未定义变量/函数等告警视为错误");
    println!("--strict                    严格模式：运行期禁止跨库裸名写入，错误附带调用栈");
    println!("-format <文件> [-w]         格式化词库（.n 缩进排版 / .wn 网页结构排版；默认打印，-w 写回原文件）");
    println!("-dic2json <文件> [-o <输出>] 词库转 JSON 中间表示（默认打印，-o 写入文件）");
    println!("-json2dic <文件> [-o <输出>] JSON 中间表示转词库源码（默认打印，-o 写入文件）");
    println!(
        "--listen <地址>              $创建服务器 未传地址时的默认监听（默认 127.0.0.1:8080）"
    );
    println!("--dic-cache                  开启词库编译缓存（内存分层 + 磁盘）");
    println!("无参数                      开发模式：装配引擎、执行 dev/host-runtime/start.n，再加载默认文件与启动库");
}

/// 有 -o/--output <路径> 时写入文件，否则打印到标准输出。
fn output_or_print(args: &[String], content: &str) {
    let mut out_path: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-o" || args[i] == "--output" {
            out_path = args.get(i + 1).cloned();
            break;
        }
        i += 1;
    }
    match out_path {
        Some(p) => match std::fs::write(&p, content) {
            Ok(_) => println!("已写入：{}", p),
            Err(e) => eprintln!("写入失败：{}", e),
        },
        None => print!("{}", content),
    }
}
