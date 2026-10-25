//! Nebula 宿主程序。
//!
//! 只依赖引擎库 `nebula-engine`：启动时构造**插件列表**，交给 `Engine` 按列表顺序遍历启动。
//! 控制面板（opui）、HTTP 服务等能力均以插件形式引入。

use std::sync::Arc;
use std::thread;

use nebula_engine::{dic_run_timeout, Engine, EngineConfig, NebulaDic};

mod engine_server;
mod plugins;

fn main() {
    // 直接使用词库执行 API（CLI）前先注册内置函数。
    nebula_engine::init();

    let args: Vec<String> = std::env::args().skip(1).collect();

    // 命令行工具模式：-v / -help / -run / -check / -engine
    if !args.is_empty() {
        if let Some(code) = run_engine_mode(&args) {
            std::process::exit(code);
        }
        let code = run_cli(&args);
        std::process::exit(code);
    }

    // 服务模式：构造插件列表并遍历启动。
    let cwd = std::env::current_dir().unwrap_or_default();
    let data_dir = cwd.join("NebulaData").to_string_lossy().to_string();
    // 数据目录写成**绝对路径**：启动词库中的 `$设置工作目录$` 会切换进程工作目录，
    // 之后 `app_dir()`（=当前目录）会变化，但数据目录必须保持稳定。
    // 静态资源由各插件在编译期内嵌、启动时释放，引擎不再持有独立的资源目录。
    std::env::set_var("NEBULA_DATA", &data_dir);
    let config = EngineConfig {
        data_dir,
        log_dir: String::new(),
        debug: false,
    };
    let mut engine = Engine::new(config);
    for plugin in plugins::plugin_list() {
        engine.add_plugin(plugin);
    }

    println!("Nebula 引擎 v{}", nebula_engine::VERSION);
    println!("已注册插件 {} 个：", engine.plugin_count());
    for meta in engine.plugin_metas() {
        println!("  - {} v{}  {}", meta.name, meta.version, meta.description);
    }

    if let Err(e) = engine.run() {
        eprintln!("启动失败：{}", e);
        std::process::exit(1);
    }
    // 常驻等待：请求由各插件（如 http）在后台线程处理。
    // 没有服务器在运行时直接停止退出，不再依赖 Ctrl+C 手动关闭。
    loop {
        if !nebula_engine::httpd::all().iter().any(|s| s.is_running()) {
            println!("服务未在运行，已退出");
            let _ = engine.stop();
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// 引擎常驻会话模式：`-engine <127.0.0.1:端口>`。
/// 非该模式返回 None；是则返回进程退出码。
fn run_engine_mode(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some("-engine") {
        return None;
    }
    let mut addr = args.get(1).cloned().unwrap_or_default();
    if addr.trim().is_empty() {
        eprintln!("用法: nebula.exe -engine <127.0.0.1:端口>");
        return Some(2);
    }
    addr = addr.trim().to_string();
    if !addr.contains(':') {
        addr = format!("127.0.0.1:{addr}");
    }

    // 宿主退出后标准输入关闭，本进程随之退出，避免留下孤儿进程。
    thread::spawn(|| {
        use std::io::Read;
        let mut buf = [0u8; 1024];
        loop {
            match std::io::stdin().read(&mut buf) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(_) => {}
            }
        }
    });

    match engine_server::serve(&addr) {
        Ok(()) => Some(0),
        Err(e) => {
            eprintln!("引擎会话退出：{e}");
            Some(1)
        }
    }
}

/// 命令行工具：返回进程退出码。
fn run_cli(args: &[String]) -> i32 {
    match args[0].as_str() {
        "-v" => {
            println!("{}", nebula_engine::VERSION);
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
            match nebula_engine::runner::check_dic(&args[1], &text) {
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
            // 按扩展名分派：网页词库 .wn 走 HTML 结构排版，其余走词库缩进排版。
            let formatted = if args[1].to_lowercase().ends_with(".wn") {
                nebula_engine::format::format_web_dic(&text)
            } else {
                nebula_engine::format::format_dic(&text)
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
            let ir = nebula_engine::ir::nebula_to_ir(&text);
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
            let ir: nebula_engine::ir::Ir = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("解析 JSON 失败：{}", e);
                    return 1;
                }
            };
            let code = nebula_engine::ir::ir_to_nebula(&ir);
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
    println!("-check <文件>               预编译检测词库");
    println!("-format <文件> [-w]         格式化词库（.n 缩进排版 / .wn 网页结构排版；默认打印，-w 写回原文件）");
    println!("-dic2json <文件> [-o <输出>] 词库转 JSON 中间表示（默认打印，-o 写入文件）");
    println!("-json2dic <文件> [-o <输出>] JSON 中间表示转词库源码（默认打印，-o 写入文件）");
    println!("-engine <地址>              以常驻会话方式提供引擎（本机 TCP + 换行 JSON，如 127.0.0.1:39001）");
    println!("无参数                      以服务模式启动（遍历插件列表）");
}

/// 有 `-o/--output <路径>` 时写入文件，否则打印到标准输出。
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

#[cfg(test)]
mod service_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    const PORT: &str = "18099";

    /// 极简 HTTP GET（避免引入额外依赖）；二进制响应按 UTF-8 宽松解码。
    fn http_get(path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", 18099u16)).expect("连接失败");
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            path
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).unwrap();
        String::from_utf8_lossy(&buf).to_string()
    }

    /// 端到端：控制面板前端静态资源托管 + WebSocket `{id,type,data}` 协议。
    #[test]
    fn opui_frontend_and_ws_protocol() {
        // 隔离到临时应用/数据目录：静态资源由插件内嵌并在启动时释放到此目录。
        let dir = std::env::temp_dir().join(format!("nebula_host_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("NebulaData");
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("NEBULA_APP_DIR", &dir);
        std::env::set_var("NEBULA_DATA", &data);
        // 自备启动词库：面板服务器端口完全由词库决定（不再有默认端口兜底）。
        // 直接复用 opui 插件的内嵌模板（单一事实源，避免抄一份漂移），
        // 只把 `$创建服务器$` 的端口换成测试端口，避开开发实例的 8080。
        let template = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../plugins/nebula-plugin-opui/assets/dic/system/start.n"
        ))
        .expect("读取内嵌启动词库模板失败");
        let start_n = template.replace(":8080", &format!(":{}", PORT));
        std::fs::write(dir.join("start.n"), start_n).unwrap();

        let config = EngineConfig {
            data_dir: data.to_string_lossy().to_string(),
            log_dir: String::new(),
            debug: false,
        };
        let mut engine = Engine::new(config);
        for p in crate::plugins::plugin_list() {
            engine.add_plugin(p);
        }
        engine.run().expect("引擎启动失败");
        std::thread::sleep(std::time::Duration::from_millis(500));

        // 1) 控制面板页面：应为前端 index.html
        let page = http_get("/nebula");
        assert!(
            page.contains("200 OK"),
            "首页状态异常：{}",
            &page[..page.len().min(120)]
        );
        assert!(page.contains("星云管理面板"), "未返回真实前端页面");

        // 2) 前端静态资源（favicon 为稳定文件名）
        let ico = http_get("/nebula/favicon.ico");
        assert!(ico.contains("200 OK"), "favicon 未命中");

        // 3) public 目录静态回退
        let home = http_get("/");
        assert!(home.contains("200 OK"), "public/index.wn 未命中");

        // 4) WebSocket 协议：check_opui_key（真鉴权）/ sys_status
        // 鉴权：仅「登录密码」或「快捷登录码」放行，错误 key 必须被拒绝。
        let token = nebula_engine::httpd::quick_token();
        assert!(!token.is_empty(), "未生成管理面板快捷登录码");
        let (mut sock, _resp) =
            tungstenite::connect(format!("ws://127.0.0.1:{}/nebula", PORT)).expect("WS 连接失败");
        sock.send(tungstenite::Message::text(format!(
            r#"{{"id":"1","type":"check_opui_key","data":{{"key":"{}"}}}}"#,
            token
        )))
        .unwrap();
        let m = sock.read().unwrap();
        let t = m.to_text().unwrap();
        assert!(
            t.contains("\"valid\":true"),
            "check_opui_key 响应异常：{}",
            t
        );

        // 错误 key 必须返回 valid:false —— 仅在已设置登录密码时严格断言
        // （未设置密码时放行；启动引导通常会生成初始密码）。
        // 面板密码的 bcrypt 哈希存全局数据库 `opui_auth` 表（键 `password`）。
        let pwd_set = nebula_engine::globaldb::query_row(
            "SELECT data FROM \"opui_auth\" WHERE key = 'password'",
            &[],
        )
        .map(|row| row.is_some())
        .unwrap_or(false);
        if pwd_set {
            sock.send(tungstenite::Message::text(
                r#"{"id":"1b","type":"check_opui_key","data":{"key":"wrong-key"}}"#,
            ))
            .unwrap();
            let m = sock.read().unwrap();
            let t = m.to_text().unwrap();
            assert!(t.contains("\"valid\":false"), "错误 key 未被拒绝：{}", t);
        } else {
            eprintln!("[test] 未设置管理面板登录密码：错误 key 放行，跳过严格断言");
        }

        sock.send(tungstenite::Message::text(
            r#"{"id":"2","type":"sys_status"}"#,
        ))
        .unwrap();
        let m = sock.read().unwrap();
        let t = m.to_text().unwrap();
        assert!(t.contains("version"), "sys_status 响应异常：{}", t);

        engine.stop().unwrap();
    }
}
