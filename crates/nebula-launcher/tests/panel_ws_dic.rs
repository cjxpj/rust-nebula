//! 词库版面板 WS（`pkg/管理面板/WS/main.n`）端到端测试：
//! 真实 HTTP 服务器 + WebSocket 握手，覆盖协议外壳、鉴权、基础接口与配置存取。
//!
//! 面板数据接口全部走 `/nebula` WebSocket，HTTP 只保留页面与静态资源。

use std::ffi::{CStr, CString};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value as Json};

/// 用例会改写进程级布局，串行执行避免互相覆盖。
static SERIAL: Mutex<()> = Mutex::new(());

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    const MASK: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
    let mut f = Vec::new();
    f.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        f.push(0x80 | len as u8);
    } else if len < 65536 {
        f.push(0x80 | 126);
        f.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend_from_slice(&(len as u64).to_be_bytes());
    }
    f.extend_from_slice(&MASK);
    for (i, b) in payload.iter().enumerate() {
        f.push(b ^ MASK[i % 4]);
    }
    f
}

struct TestClient {
    sock: TcpStream,
    buf: Vec<u8>,
    next_id: u64,
}

impl TestClient {
    fn connect(port: u16, path: &str) -> TestClient {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, port
        );
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut c = TestClient {
            sock,
            buf: Vec::new(),
            next_id: 0,
        };
        let head = c.read_header();
        assert!(head.contains("101"), "握手未返回 101：{}", head);
        c
    }

    fn fill(&mut self) -> bool {
        let mut tmp = [0u8; 4096];
        match self.sock.read(&mut tmp) {
            Ok(0) => false,
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                true
            }
            Err(_) => false,
        }
    }

    fn read_header(&mut self) -> String {
        loop {
            if let Some(i) = find_sub(&self.buf, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..i]).to_string();
                self.buf.drain(..i + 4);
                return head;
            }
            assert!(self.fill(), "握手响应未读完连接就断了");
        }
    }

    fn parse_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 2 {
            return None;
        }
        let opcode = self.buf[0] & 0x0f;
        let masked = self.buf[1] & 0x80 != 0;
        let mut len = (self.buf[1] & 0x7f) as usize;
        let mut hdr = 2;
        if len == 126 {
            if self.buf.len() < 4 {
                return None;
            }
            len = u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize;
            hdr = 4;
        } else if len == 127 {
            if self.buf.len() < 10 {
                return None;
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.buf[2..10]);
            len = u64::from_be_bytes(b) as usize;
            hdr = 10;
        }
        let mask_len = if masked { 4 } else { 0 };
        let total = hdr + mask_len + len;
        if self.buf.len() < total {
            return None;
        }
        let mut payload = self.buf[hdr + mask_len..total].to_vec();
        if masked {
            let mask = self.buf[hdr..hdr + 4].to_vec();
            for i in 0..len {
                payload[i] ^= mask[i % 4];
            }
        }
        self.buf.drain(..total);
        Some((opcode, payload))
    }

    fn read_frame(&mut self) -> (u8, Vec<u8>) {
        loop {
            if let Some(f) = self.parse_frame() {
                return f;
            }
            assert!(self.fill(), "等待帧时连接断开");
        }
    }

    /// 只发请求不读响应，返回请求 id（用于验证并发响应顺序）。
    fn send(&mut self, ty: &str, data: Json) -> String {
        self.next_id += 1;
        let id = format!("r{}", self.next_id);
        let req = json!({ "id": id, "type": ty, "data": data });
        self.sock
            .write_all(&client_frame(0x1, req.to_string().as_bytes()))
            .unwrap();
        self.sock.flush().unwrap();
        id
    }

    /// 读一条响应，返回 (id, data)。
    fn read_json(&mut self) -> (String, Json) {
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 0x1, "期望文本帧");
        let resp: Json = serde_json::from_slice(&payload).unwrap_or_else(|e| {
            panic!(
                "响应不是 JSON：{e}；原文={}",
                String::from_utf8_lossy(&payload)
            )
        });
        let id = resp
            .get("id")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        (id, resp.get("data").cloned().unwrap_or(Json::Null))
    }

    /// 发一条请求并返回 (id, data)；id 保持字符串形态以贴合前端用法。
    fn request(&mut self, ty: &str, data: Json) -> (String, Json) {
        let id = self.send(ty, data);
        let (got, body) = self.read_json();
        assert_eq!(got, id, "响应 id 必须原样回传（字符串形态），实际 {}", got);
        (id, body)
    }

    fn call(&mut self, ty: &str, data: Json) -> Json {
        let (_, data) = self.request(ty, data);
        assert_ne!(data["status"], json!("error"), "接口 {} 返回错误：{}", ty, data);
        data
    }
}

/// 准备数据目录（临时）并返回仓库里真实的 WS 词库路径。
///
/// 库目录按「程序目录/pkg」解析，所以这里直接用仓库里的 `pkg/管理面板/WS/main.n`，
/// 只把数据目录（data.db 键值 / 私有文件）指到临时目录，避免污染开发环境。
fn prepare_app_dir(tag: &str) -> (PathBuf, String) {
    let root = std::env::temp_dir().join(format!("nebula-dic-ws-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("private")).unwrap();
    nebula::layout::set_app_dir_force(&root.to_string_lossy());
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    // 测试二进制的「程序目录」是 target/debug/deps，库目录会找不到；显式指回资源目录。
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    let dic = assets.join("pkg").join("管理面板").join("WS").join("main.n");
    assert!(dic.is_file(), "缺少词库：{}", dic.display());
    (root, dic.to_string_lossy().to_string())
}

/// 面板初始化会调用 `db_*`；先按启动词库的方式打开全局数据库并放进全局变量。
fn connect_db(root: &std::path::Path) {
    let db = root
        .join("database")
        .join("data.db")
        .to_string_lossy()
        .replace('\\', "/");
    let src = format!(
        "\n[f]main\n连接:$打开sqlite {db}$\n$全局变量 全局数据库 %连接%$\n建:CREATE TABLE IF NOT EXISTS fs_files (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)\n吞:$连接.执行 %建%$\n"
    );
    let d = nebula::NebulaDic::from_text("connect.n", &src);
    nebula::dic_run(&d, "main");
}

/// 预热库初始化（真实宿主由启动词库的 `$引入 管理面板$` 完成；这里等价地跑一次导入）。
fn warm_up_libs() {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let panel = assets
        .join("pkg")
        .join("管理面板")
        .join("main.n");
    let d = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载 管理面板 失败");
    nebula::runner::dic_run(&d, "main");
    // 管理面板 [f]初始化 会为首次启动生成随机登录密码；本用例稍后要验证「首次保存口令」，先清掉。
    nebula::runner::call_func(&d, "db_删除文件", &["panel/password".to_string()]);
}

/// 启动只挂了面板 WS 的测试服务器。
fn start_ws_server(port: u16, path: &str, dic_path: &str) {
    let create = nebula::funcs::get_func("创建服务器").unwrap();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("创建服务器".into()),
                nebula::Value::Str(format!("127.0.0.1:{port}")),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    let srv = (create.func)(&mut inputs).expect("创建服务器失败");
    let nebula::Value::Class(cls) = &srv else {
        panic!("服务器应是对象");
    };
    let reg = cls.fn_map.get("注册WS").expect("缺少 注册WS 方法").clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("注册WS".into()),
                nebula::Value::Str(path.into()),
                nebula::Value::Str(dic_path.into()),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (reg)(&mut inputs).expect("注册WS 失败");
    let start = cls.fn_map.get("启动").unwrap().clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![nebula::Value::Str("启动".into())],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (start)(&mut inputs).expect("启动失败");
    std::thread::sleep(Duration::from_millis(200));
}

/// 访问防火墙启用时没有词库：自动生成默认词库并回填路径，已有词库不被覆盖。
#[test]
fn firewall_enable_generates_default_dic() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let (root, dic_path) = prepare_app_dir("firewall");
    connect_db(&root);
    warm_up_libs();

    // 防火墙检查执行相对路径词库时按进程 cwd 读文件；测试里临时切到数据目录。
    struct CwdGuard(PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    let old_cwd = std::env::current_dir().unwrap();
    let _cwd = CwdGuard(old_cwd);
    std::env::set_current_dir(&root).unwrap();

    let port = free_port();
    start_ws_server(port, "/nebula-fw", &dic_path);
    let mut c = TestClient::connect(port, "/nebula-fw");

    let cfg = c.call("firewall_get_config", json!({}));
    assert_eq!(cfg["enabled"], json!(false));
    assert_eq!(cfg["dic_path"], json!(""));

    // 关闭状态保存空路径不会生成任何词库。
    let off = c.call(
        "firewall_save_config",
        json!({ "enabled": false, "dic_path": "" }),
    );
    assert_eq!(off["status"], json!("ok"));
    assert_eq!(off["generated"], json!(false));
    let default_dic = root.join("private/system/firewall.n");
    assert!(!default_dic.exists(), "未启用不应生成默认词库");

    // 启用且没有词库：生成默认放行词库，并回填默认路径。
    let on = c.call(
        "firewall_save_config",
        json!({ "enabled": true, "dic_path": "" }),
    );
    assert_eq!(on["status"], json!("ok"));
    assert_eq!(on["enabled"], json!(true));
    assert_eq!(on["dic_path"], json!("private/system/firewall.n"));
    assert_eq!(on["generated"], json!(true));
    let text = fs::read_to_string(&default_dic).expect("默认防火墙词库未生成");
    assert!(
        text.contains("\n检查\n") && text.contains("放行"),
        "默认词库应是放行模板：{text}"
    );
    let parsed = nebula::NebulaDic::from_text("firewall.n", &text);
    let out = nebula::dic_run(&parsed, "检查");
    assert!(
        out.trim().is_empty() || out.trim() == "放行",
        "默认词库检查触发词输出不对：{out}"
    );

    let cfg = c.call("firewall_get_config", json!({}));
    assert_eq!(cfg["enabled"], json!(true));
    assert_eq!(cfg["dic_path"], json!("private/system/firewall.n"));
    // 默认词库放行：启用后请求仍能正常响应。
    assert_eq!(c.call("ping", json!({}))["pong"], json!(true));

    // 已有词库不覆盖。
    let custom_allow = "\n// 自定义\n检查\n放行\n";
    fs::write(&default_dic, custom_allow).unwrap();
    let again = c.call(
        "firewall_save_config",
        json!({ "enabled": true, "dic_path": "" }),
    );
    assert_eq!(again["status"], json!("ok"));
    assert_eq!(again["generated"], json!(false));
    assert_eq!(
        fs::read_to_string(&default_dic).unwrap(),
        custom_allow,
        "已有词库不应被默认模板覆盖"
    );

    // 词库拦截生效：返回非「放行」文本作为拦截原因。
    fs::write(&default_dic, "\n检查\n禁止访问\n").unwrap();
    let (_, denied) = c.request("ping", json!({}));
    assert_eq!(denied["status"], json!("error"), "应被防火墙拦截：{denied}");
    assert_eq!(denied["error"], json!("禁止访问"));
    fs::write(&default_dic, custom_allow).unwrap();

    // 启用时填了不存在的自定义路径：在该路径生成默认词库。
    let custom = c.call(
        "firewall_save_config",
        json!({ "enabled": true, "dic_path": "private/system/custom-fw.n" }),
    );
    assert_eq!(custom["status"], json!("ok"));
    assert_eq!(custom["dic_path"], json!("private/system/custom-fw.n"));
    assert_eq!(custom["generated"], json!(true));
    assert!(root.join("private/system/custom-fw.n").is_file());
    assert_eq!(
        c.call("firewall_get_config", json!({}))["dic_path"],
        json!("private/system/custom-fw.n")
    );
    assert_eq!(c.call("ping", json!({}))["pong"], json!(true));

    let off = c.call(
        "firewall_save_config",
        json!({ "enabled": false, "dic_path": "" }),
    );
    assert_eq!(off["status"], json!("ok"));
    assert_eq!(off["generated"], json!(false));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dic_ws_panel_basic_protocol() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let (root, dic_path) = prepare_app_dir("basic");
    connect_db(&root);
    warm_up_libs();

    let port = free_port();
    // 用服务器对象注册（与 `[广播函数]服务器启动` 的做法一致）。
    let create = nebula::funcs::get_func("创建服务器").unwrap();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("创建服务器".into()),
                nebula::Value::Str(format!("127.0.0.1:{port}")),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    let srv = (create.func)(&mut inputs).expect("创建服务器失败");
    let nebula::Value::Class(cls) = &srv else {
        panic!("服务器应是对象");
    };
    let reg = cls.fn_map.get("注册WS").expect("缺少 注册WS 方法").clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("注册WS".into()),
                nebula::Value::Str("/nebula-dic".into()),
                nebula::Value::Str(dic_path.clone()),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (reg)(&mut inputs).expect("注册WS 失败");
    let start = cls.fn_map.get("启动").unwrap().clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![nebula::Value::Str("启动".into())],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (start)(&mut inputs).expect("启动失败");
    std::thread::sleep(Duration::from_millis(200));

    let mut c = TestClient::connect(port, "/nebula-dic");

    // 非法 JSON：id 为 null，data 是标准错误体。
    c.sock.write_all(&client_frame(0x1, b"not-json")).unwrap();
    c.sock.flush().unwrap();
    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1);
    let resp: Json = serde_json::from_slice(&payload).unwrap();
    assert_eq!(resp["id"], Json::Null);
    assert_eq!(resp["data"]["status"], json!("error"));
    assert_eq!(resp["data"]["error"], json!("请求不是合法的 JSON"));

    // data 缺失按空对象处理：前端无参接口（list_plugins / pkg_list 等）本来就不带 data
    let (_no_data_id, no_data) = c.request("ping", Json::Null);
    assert_eq!(no_data["pong"], json!(true), "data 缺失应按空对象处理：{no_data}");

    // data 是非对象（字符串）：入口直接说清楚，不再让各接口报「参数为空」
    let (_bad_id, bad) = c.request("ping", json!("不是对象"));
    assert_eq!(bad["status"], json!("error"), "data 非对象应直接报错：{bad}");
    assert!(
        bad["error"].as_str().unwrap_or("").contains("不是 JSON 对象"),
        "data 非对象时错误信息不够明确：{bad}"
    );

    // 基础接口
    assert_eq!(c.call("ping", json!({}))["pong"], json!(true));
    let opui = c.call("get_opui", json!({}));
    assert_eq!(opui["has_password"], json!(false));
    assert_eq!(opui["path"], json!("/nebula"));
    assert_eq!(opui["open"], json!(true));
    assert_eq!(opui["doc_public"], json!(false), "公开文档应默认关闭");
    assert_eq!(opui["format_on_save"], json!(false), "保存自动格式化应默认关闭");
    assert!(opui["autostart"].is_boolean(), "开机自启动应返回布尔状态：{opui}");
    assert_eq!(opui["background"], json!(false), "后台模式应默认关闭");
    assert_eq!(opui["start_hidden"], json!(false), "启动隐藏窗口应默认关闭");
    assert!(opui["version"].as_str().unwrap_or("").len() > 0);

    // 未配置口令时本机校验通过，并记住本连接的认证状态。
    assert_eq!(
        c.call("check_opui_key", json!({ "key": "whatever" }))["valid"],
        json!(true)
    );

    // 运行中面板的 SDK 调用：客户端经 WS 让面板执行 配置 的公开函数。
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let cfg_dic = assets
        .join("pkg")
        .join("管理面板")
        .join("配置")
        .join("main.n");
    let disc_dir = root.join("private").join("面板");
    fs::create_dir_all(&disc_dir).unwrap();
    fs::write(
        disc_dir.join("sdk.json"),
        json!({
            "url": format!("ws://127.0.0.1:{port}/nebula-dic"),
            "key": "",
            "dic": cfg_dic.to_string_lossy().to_string(),
        })
        .to_string(),
    )
    .unwrap();

    // 库文档不再注入面板公共文档树（库管理按 pkg/<库>/管理面板/文档/ 现读），
    // 这里验证仍然保留的两种外部登记方式：加文档（本地文件）/ 加文档内容（内存正文）。
    let srv_doc = root.join("注入").join("服务端.md");
    fs::create_dir_all(srv_doc.parent().unwrap()).unwrap();
    fs::write(&srv_doc, "# 服务端\n正文\n").unwrap();
    let sdk_call = c.call(
        "sdk_call",
        json!({ "func": "加文档", "参数0": "外部/服务端.md", "参数1": srv_doc.to_string_lossy() }),
    );
    assert_eq!(sdk_call["output"], json!(""), "sdk_call 应返回空输出：{sdk_call}");

    // DLL 侧：NebulaCallRunning 读取发现文件后连接同一进程执行。
    let empty = CString::new("").unwrap();
    let cli_doc = root.join("注入").join("客户端.md");
    fs::write(&cli_doc, "# 客户端\n正文\n").unwrap();
    let func = CString::new("加文档").unwrap();
    let args = CString::new(format!(
        "[\"外部/客户端.md\",{}]",
        serde_json::to_string(&cli_doc.to_string_lossy()).unwrap()
    ))
    .unwrap();
    let raw = nebula::sdk::NebulaCallRunning(empty.as_ptr(), func.as_ptr(), args.as_ptr());
    let out = unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .to_string();
    nebula::ffi::NebulaFreeString(raw);
    assert!(out.contains("\"ok\":true"), "NebulaCallRunning 失败：{out}");

    let docs = c.call("doc_list", json!({}));
    let paths: Vec<&str> = docs["list"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["path"].as_str())
        .collect();
    assert!(
        paths.iter().any(|p| *p == "外部/服务端.md"),
        "sdk_call 没有登记服务端文档：{docs}"
    );
    assert!(
        paths.iter().any(|p| *p == "外部/客户端.md"),
        "NebulaCallRunning 没有登记客户端文档：{docs}"
    );

    // 内存注入：正文直接进面板内存（不落盘），文档接口立即可读。
    let mem_call = c.call(
        "sdk_call",
        json!({ "func": "加文档内容", "参数0": "外部/内存.md", "参数1": "# 外部标题\n外部正文\n" }),
    );
    assert_eq!(mem_call["output"], json!(""), "加文档内容 应返回空输出：{mem_call}");
    let mem = c.call("doc_get", json!({ "doc": "外部/内存.md" }));
    assert!(
        mem["content"].as_str().unwrap_or("").contains("外部正文"),
        "sdk_call 内存注入未生效：{mem}"
    );

    let mem_func = CString::new("加文档内容").unwrap();
    let mem_args = CString::new(r##"["客户端/内存.md","# 客户端标题\n客户端正文\n"]"##).unwrap();
    let raw = nebula::sdk::NebulaCallRunning(empty.as_ptr(), mem_func.as_ptr(), mem_args.as_ptr());
    let out = unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .to_string();
    nebula::ffi::NebulaFreeString(raw);
    assert!(out.contains("\"ok\":true"), "NebulaCallRunning 内存注入失败：{out}");
    let mem2 = c.call("doc_get", json!({ "doc": "客户端/内存.md" }));
    assert!(
        mem2["content"].as_str().unwrap_or("").contains("客户端正文"),
        "DLL 内存注入未生效：{mem2}"
    );

    // 四个文档接口都走后台线程按 id 回推；这里验证 search / watch 也能正常回包。
    let hits = c.call("doc_search", json!({ "q": "外部正文" }));
    assert!(
        hits["hits"].as_array().is_some_and(|a| !a.is_empty()),
        "doc_search 异步回包失败：{hits}"
    );
    let watched = c.call("doc_watch", json!({ "doc": "外部/内存.md", "rev": "" }));
    assert!(
        watched["rev"].as_str().is_some_and(|s| !s.is_empty()),
        "doc_watch 异步回包失败：{watched}"
    );

    // 面板密码：首次保存（未设口令时无需旧密码）→ 新连接必须用新密码校验 → 重置随机密码
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": true, "path": "/nebula", "cors": false, "doc_public": true, "password": "s3cret", "auth_password": "anything" })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["has_password"], json!(true));

    let mut c2 = TestClient::connect(port, "/nebula-dic");
    // 公开文档开启时，未登录也允许读取文档列表（/docs 公开页依赖这三个接口）。
    let docs = c2.call("doc_list", json!({}));
    assert!(
        docs["list"].is_array(),
        "公开文档开启时未登录应能读取文档列表：{docs}"
    );
    // 库文档不再并进公共文档树，但带 lib 的单库列表要能读到（库管理「查看文档」用）。
    let lib_docs = c2.call("doc_list", json!({ "lib": "管理面板" }));
    assert!(
        lib_docs["list"]
            .as_array()
            .map(|a| a.iter().any(|d| d["path"] == json!("扩展库/管理面板/函数/加文档.md")))
            .unwrap_or(false),
        "单库文档列表缺少 函数/加文档.md：{lib_docs}"
    );
    assert!(
        !docs["list"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["path"].as_str().unwrap_or("").starts_with("扩展库/")),
        "库文档不应再注入公共文档树：{docs}"
    );
    assert_eq!(
        c2.call("check_opui_key", json!({ "key": "wrong" }))["valid"],
        json!(false),
        "错误密码不应通过"
    );
    assert_eq!(
        c2.call("check_opui_key", json!({ "key": "s3cret" }))["valid"],
        json!(true),
        "正确密码应通过"
    );

    // 二次验证失败时拒绝改密
    let (_, err) = c.request(
        "save_opui",
        json!({ "password": "other", "auth_password": "bad" }),
    );
    assert_eq!(err["error"], json!("auth_password_invalid"));

    // 重置随机密码：旧密码失效，新密码可登录
    let reset = c.call("reset_opui_password", json!({ "auth_password": "s3cret" }));
    let new_pwd = reset["password"]
        .as_str()
        .unwrap_or_else(|| panic!("重置结果缺 password：{reset}"))
        .to_string();
    assert_eq!(new_pwd.len(), 12, "随机密码长度不对：{new_pwd}");

    let mut c3 = TestClient::connect(port, "/nebula-dic");
    assert_eq!(
        c3.call("check_opui_key", json!({ "key": "s3cret" }))["valid"],
        json!(false),
        "旧密码应失效"
    );
    assert_eq!(
        c3.call("check_opui_key", json!({ "key": &new_pwd }))["valid"],
        json!(true),
        "重置后的密码应可登录"
    );

    // 面板配置读写（data.db 键值 panel/opui）
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true })
        )["status"],
        json!("ok")
    );
    let opui = c.call("get_opui", json!({}));
    assert_eq!(opui["open"], json!(false));
    assert_eq!(opui["path"], json!("/x"));
    assert_eq!(opui["cors"], json!(true));
    assert_eq!(opui["doc_public"], json!(false), "未传 doc_public 时应回到默认关闭");
    assert_eq!(opui["doc_path"], json!("/docs"), "未传 doc_path 时应保持默认路径");
    assert_eq!(
        opui["format_on_save"],
        json!(false),
        "未传 format_on_save 时应保持默认关闭"
    );

    // 保存自动格式化开关：写入后读回；改密码等不传该字段的调用保留原值
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "format_on_save": true })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["format_on_save"], json!(true));
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true })
        )["status"],
        json!("ok")
    );
    assert_eq!(
        c.call("get_opui", json!({}))["format_on_save"],
        json!(true),
        "未传 format_on_save 时不应重置开关"
    );

    // 后台运行开关：写入后读回；未传字段的保存保留原值
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": true })
        )["status"],
        json!("ok")
    );
    let opui_bg = c.call("get_opui", json!({}));
    assert_eq!(opui_bg["background"], json!(true), "后台模式应写入并读回：{opui_bg}");
    assert_eq!(
        c.call("save_opui", json!({ "open": false, "path": "/x", "cors": true }))["status"],
        json!("ok")
    );
    assert_eq!(
        c.call("get_opui", json!({}))["background"],
        json!(true),
        "未传 background 时不应重置后台开关"
    );
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": false })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["background"], json!(false));

    // 启动隐藏窗口只能在后台运行开启时启用；后台关闭时强制关闭并落盘
    let win_cfg = root.join("private").join("system").join("config").join("窗口.json");
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": false, "start_hidden": true })
        )["status"],
        json!("ok")
    );
    assert_eq!(
        c.call("get_opui", json!({}))["start_hidden"],
        json!(false),
        "后台未开启时启动隐藏窗口应被强制关闭"
    );
    let win_text = fs::read_to_string(&win_cfg).expect("应写出窗口配置文件");
    assert!(win_text.contains("\"start_hidden\":false"), "后台关闭时窗口配置应关闭：{win_text}");

    // 后台开启后启动隐藏窗口可写入并读回；未传字段且后台仍开启时保留原值
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": true, "start_hidden": true })
        )["status"],
        json!("ok")
    );
    assert_eq!(
        c.call("get_opui", json!({}))["start_hidden"],
        json!(true),
        "后台开启后启动隐藏窗口应写入并读回"
    );
    let win_text = fs::read_to_string(&win_cfg).expect("应更新窗口配置文件");
    assert!(win_text.contains("\"start_hidden\":true"), "窗口配置应记录开启：{win_text}");
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": true })
        )["status"],
        json!("ok")
    );
    assert_eq!(
        c.call("get_opui", json!({}))["start_hidden"],
        json!(true),
        "后台仍开启且未传 start_hidden 时应保留原值"
    );
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "background": false })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["start_hidden"], json!(false));
    assert_eq!(c.call("get_opui", json!({}))["background"], json!(false));
    let win_text = fs::read_to_string(&win_cfg).expect("应更新窗口配置文件");
    assert!(win_text.contains("\"start_hidden\":false"), "关闭后台后窗口配置应关闭：{win_text}");

    // 关闭公开文档后，未登录的文档接口恢复鉴权
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "doc_public": false })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["doc_public"], json!(false));
    let mut c6 = TestClient::connect(port, "/nebula-dic");
    let (_, denied) = c6.request("doc_list", json!({}));
    assert_eq!(
        denied["status"],
        json!("error"),
        "关闭公开文档后未登录不应能读取文档：{denied}"
    );

    // 自定义文档路径：规整为带前导 /、去掉尾随 /；非法路径不落库
    assert_eq!(
        c.call(
            "save_opui",
            json!({ "open": false, "path": "/x", "cors": true, "doc_public": true, "doc_path": "/manual/" })
        )["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_opui", json!({}))["doc_path"], json!("/manual"));
    let (_, bad) = c.request(
        "save_opui",
        json!({ "open": false, "path": "/x", "cors": true, "doc_public": true, "doc_path": "../bad" }),
    );
    assert_eq!(bad["status"], json!("error"), "非法文档路径应被拒绝：{bad}");
    assert_eq!(c.call("get_opui", json!({}))["doc_path"], json!("/manual"));

    // 背景读写：电脑与手机各存一组明暗配置
    assert_eq!(c.call("get_bg", json!({}))["desktop"]["light"]["type"], json!(""));
    assert_eq!(c.call("get_bg", json!({}))["mobile"]["light"]["type"], json!(""));
    assert_eq!(
        c.call(
            "save_bg",
            json!({
                "desktop": {"light": {"type": "image", "data": "pc.png"}, "dark": {"type": "", "data": ""}},
                "mobile": {"light": {"type": "image", "data": "phone.png"}, "dark": {"type": "", "data": ""}}
            })
        )["status"],
        json!("ok")
    );
    let bg = c.call("get_bg", json!({}));
    assert_eq!(bg["desktop"]["light"]["type"], json!("image"));
    assert_eq!(bg["desktop"]["light"]["data"], json!("pc.png"));
    assert_eq!(bg["mobile"]["light"]["type"], json!("image"));
    assert_eq!(bg["mobile"]["light"]["data"], json!("phone.png"));

    // 本地背景图只存 /nebula/bg/<文件名> 地址；保存时清理不再引用的旧图片文件。
    let bg_dir = root.join("private").join("面板").join("背景");
    fs::create_dir_all(&bg_dir).unwrap();
    fs::write(bg_dir.join("keep.png"), "KEEP").unwrap();
    fs::write(bg_dir.join("old.png"), "OLD").unwrap();
    assert_eq!(
        c.call(
            "save_bg",
            json!({
                "desktop": {"light": {"type": "local", "data": "/nebula/bg/keep.png"}, "dark": {"type": "", "data": ""}},
                "mobile": {"light": {"type": "local", "data": "/nebula/bg/keep.png"}, "dark": {"type": "", "data": ""}}
            })
        )["status"],
        json!("ok")
    );
    assert!(bg_dir.join("keep.png").exists(), "仍被引用的背景图不应被删除");
    assert!(!bg_dir.join("old.png").exists(), "不再引用的旧背景图应被清理");

    // 词库调试配置：原样存取
    assert_eq!(c.call("get_dic_config", json!({})), json!({}));
    assert_eq!(
        c.call("save_dic_config", json!({ "trace": true }))["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_dic_config", json!({}))["trace"], json!(true));

    // 系统状态 / 更新
    let sys = c.call("get_sys_status", json!({}));
    assert!(
        sys["cpu"]["cores"].as_i64().unwrap_or(0) >= 1,
        "系统状态缺 CPU：{sys}"
    );
    assert!(
        sys["mem"]["total"].as_i64().unwrap_or(0) > 0,
        "系统状态缺内存：{sys}"
    );
    assert!(
        sys["start_ts"].as_i64().unwrap_or(0) > 0,
        "系统状态缺启动时间戳：{sys}"
    );
    assert_eq!(
        c.call("get_update_status", json!({}))["status"],
        json!("idle")
    );
    let upd = c.call("check_update", json!({}));
    assert_eq!(
        upd["current"],
        json!(nebula::VERSION),
        "更新检查应带上当前版本：{upd}"
    );
    assert_eq!(
        upd["has_update"],
        json!(false),
        "联机成功且同版本或离线失败都应标记无更新：{upd}"
    );

    // 文件管理：写入（含空格/换行）→ 读取 → 列表 → 建目录 → 改名 → 删除
    let content = "第一行 带空格\n第二行\t制表";
    assert_eq!(
        c.call(
            "file_write",
            json!({ "path": "private/demo.txt", "content": content })
        )["status"],
        Json::Null
    );
    let read = c.call("file_read", json!({ "path": "private/demo.txt" }));
    assert_eq!(read["content"], json!(content), "写读内容不一致：{read}");
    assert_eq!(read["binary"], json!(false));
    assert!(read["size"].as_i64().unwrap_or(0) > 0, "size 不是数字：{read}");

    // 二进制文件只返回 binary 标记，不把乱码文本当内容返回
    fs::write(root.join("private").join("binary.dat"), [0u8, 159, 146, 150]).unwrap();
    let bin = c.call("file_read", json!({ "path": "private/binary.dat" }));
    assert_eq!(bin["binary"], json!(true), "二进制文件未被识别：{bin}");
    assert!(bin.get("content").is_none(), "二进制文件不应返回内容：{bin}");

    // 图片读取：返回 MIME 与 base64；空文件直接报错
    fs::write(root.join("private").join("pic.png"), [0x89, b'P', b'N', b'G', 0, 0, 0, 0]).unwrap();
    let img = c.call("file_image", json!({ "path": "private/pic.png" }));
    assert_eq!(img["mime"], json!("image/png"));
    assert!(!img["data"].as_str().unwrap_or("").is_empty(), "图片 data 为空：{img}");
    fs::write(root.join("private").join("empty.png"), b"").unwrap();
    let (_, err) = c.request("file_image", json!({ "path": "private/empty.png" }));
    assert_eq!(err["status"], json!("error"));

    let list = c.call("file_list", json!({ "path": "private" }));
    let entries = list["entries"].as_array().expect("entries 应为数组");
    let demo = entries
        .iter()
        .find(|e| e["name"] == json!("demo.txt"))
        .unwrap_or_else(|| panic!("列表缺少 demo.txt：{list}"));
    assert_eq!(demo["path"], json!("private/demo.txt"));
    assert_eq!(demo["dir"], json!(false));
    assert_eq!(demo["locked"], json!(false));
    let abs = demo["abs"].as_str().expect("列表条目应带绝对路径 abs");
    let root_slash = root.to_string_lossy().replace('\\', "/");
    assert_eq!(abs, format!("{root_slash}/private/demo.txt"));

    // 词库列表只保留目录与 .n / .wn
    fs::write(root.join("private").join("a.n"), "[f]main\n").unwrap();
    fs::write(root.join("private").join("b.txt"), "x").unwrap();
    let dics = c.call("get_dic_list", json!({ "path": "private" }));
    let names: Vec<String> = dics["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(names.iter().any(|n| n == "a.n"), "词库列表缺 a.n：{names:?}");
    assert!(
        !names.iter().any(|n| n == "b.txt"),
        "词库列表不该有 b.txt：{names:?}"
    );

    // 目录不存在（如尚未配置的机器人词库）按空目录返回，不能把「找不到路径」抛给前端。
    let missing_dir = c.call("get_dic_list", json!({ "path": "private/bot/none" }));
    assert_eq!(
        missing_dir["entries"],
        json!([]),
        "不存在的目录应返回空列表：{missing_dir}"
    );

    // 建目录 + 改名 + 删除
    assert_eq!(
        c.call("file_mkdir", json!({ "path": "private/sub" }))["status"],
        Json::Null
    );
    let list = c.call("file_list", json!({ "path": "private" }));
    assert!(list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == json!("sub") && e["dir"] == json!(true)));

    assert_eq!(
        c.call(
            "file_rename",
            json!({ "path": "private/demo.txt", "newName": "renamed.txt" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/renamed.txt" }))["content"],
        json!(content)
    );

    // 新建同名文件要报错，删除后读取要报错
    let (_, err) = c.request(
        "file_create",
        json!({ "path": "private/renamed.txt", "content": "x" }),
    );
    assert_eq!(err["error"], json!("文件已存在"));
    assert_eq!(
        c.call("file_delete", json!({ "path": "private/renamed.txt" }))["status"],
        Json::Null
    );
    let (_, err) = c.request("file_read", json!({ "path": "private/renamed.txt" }));
    assert_eq!(err["error"], json!("文件读取失败：文件不存在"));

    // 搜索 / 复制 / 移动
    assert_eq!(
        c.call("file_mkdir", json!({ "path": "private/sub2" }))["status"],
        Json::Null
    );
    c.call(
        "file_write",
        json!({ "path": "private/sub2/inner.n", "content": "内容" }),
    );
    let found = c.call(
        "file_search",
        json!({ "path": "private", "keyword": "inner", "deep": true }),
    );
    assert!(
        found["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == json!("private/sub2/inner.n")),
        "递归搜索没命中：{found}"
    );

    assert_eq!(
        c.call(
            "file_copy",
            json!({ "paths": ["private/sub2/inner.n"], "target": "private/copied" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/copied/inner.n" }))["content"],
        json!("内容"),
        "复制后的文件内容不对"
    );

    assert_eq!(
        c.call(
            "file_move",
            json!({ "paths": ["private/copied/inner.n"], "target": "private/moved" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/moved/inner.n" }))["content"],
        json!("内容"),
        "移动后的文件内容不对"
    );
    let (_, err) = c.request("file_read", json!({ "path": "private/copied/inner.n" }));
    assert_eq!(err["error"], json!("文件读取失败：文件不存在"));

    // 越界路径一律拒绝
    let (_, err) = c.request("file_read", json!({ "path": "../secret.txt" }));
    assert_eq!(err["error"], json!("路径不合法"));
    let (_, err) = c.request("file_delete", json!({ "path": "/etc/passwd" }));
    assert_eq!(err["error"], json!("路径不合法"));

    // 对接配置：缺省值 → 保存 → 读回
    let y = c.call("get_yunhu", json!({}));
    assert_eq!(y["open"], json!(false));
    assert_eq!(y["dic"], json!("private/bot/yunhu/dic.n"));
    assert_eq!(y["path"], json!("yunhu-bot"));
    assert_eq!(
        c.call(
            "save_yunhu",
            json!({ "open": true, "dic": "a.n", "path": "p", "secret": "s", "debug": true })
        )["status"],
        json!("ok")
    );
    let y = c.call("get_yunhu", json!({}));
    assert_eq!(y["open"], json!(true));
    assert_eq!(y["dic"], json!("a.n"));
    assert_eq!(y["secret"], json!("s"));
    assert_eq!(y["debug"], json!(true));

    // 飞书实例：空表 → 连续新增 → 保存 → 读回 → 删除
    let fs = c.call("get_feishu_list", json!({}));
    assert_eq!(fs["instances"], json!([]), "初始不该有飞书实例：{fs}");
    let first = c.call("add_feishu", json!({}));
    assert_eq!(first["section"], json!("飞书"));
    assert_eq!(first["config"]["mode"], json!("ws"), "add_feishu 返回：{first}");
    let second = c.call("add_feishu", json!({}));
    assert_eq!(second["section"], json!("飞书2"));
    assert_eq!(
        c.call(
            "save_feishu",
            json!({
                "section": "飞书",
                "config": {
                    "open": true,
                    "mode": "http",
                    "dic": "f.n",
                    "path": "fp",
                    "appid": "id",
                    "secret": "k",
                    "api": "https://api.example",
                    "encrypt": "enc",
                    "verify_token": "vt",
                    "debug": true,
                    "remark": "飞书备注"
                }
            })
        )["status"],
        json!("ok")
    );
    let fs = c.call("get_feishu_list", json!({}));
    let list = fs["instances"].as_array().expect("instances 应为数组");
    assert_eq!(list.len(), 2, "应有 2 个实例：{fs}");
    let one = list
        .iter()
        .find(|i| i["section"] == json!("飞书"))
        .unwrap_or_else(|| panic!("缺少飞书实例：{fs}"));
    assert_eq!(one["config"]["open"], json!(true));
    assert_eq!(one["config"]["mode"], json!("http"));
    assert_eq!(one["config"]["dic"], json!("f.n"));
    assert_eq!(one["config"]["path"], json!("fp"));
    assert_eq!(one["config"]["appid"], json!("id"));
    assert_eq!(one["config"]["api"], json!("https://api.example"));
    assert_eq!(one["config"]["encrypt"], json!("enc"));
    assert_eq!(one["config"]["verify_token"], json!("vt"));
    assert_eq!(one["config"]["remark"], json!("飞书备注"));
    assert_eq!(one["config"]["connected"], json!(false));
    assert_eq!(
        c.call("del_feishu", json!({ "section": "飞书2" }))["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_feishu_list", json!({}))["instances"].as_array().unwrap().len(), 1);
    let (_, err) = c.request("del_feishu", json!({ "section": "" }));
    assert_eq!(err["error"], json!("section is empty"));

    let sc = c.call("get_secluded", json!({}));
    assert_eq!(sc["dic"], json!("private/bot/secluded"));
    assert_eq!(
        c.call(
            "save_secluded",
            json!({ "open": false, "dic": "s.n", "address": "http://x", "token": "t", "debug": false })
        )["status"],
        json!("ok")
    );
    let sc = c.call("get_secluded", json!({}));
    assert_eq!(sc["address"], json!("http://x"));
    assert_eq!(sc["token"], json!("t"));

    // 上传：小文件直传 + 大文件分块续传
    assert_eq!(
        c.call(
            "file_upload",
            json!({ "path": "private/up.txt", "data": "SEVMTE8=" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/up.txt" }))["content"],
        json!("HELLO")
    );

    assert_eq!(
        c.call(
            "file_upload_chunk",
            json!({ "path": "private/big.txt", "index": 0, "total": 2, "data": "QUI=" })
        )["status"],
        Json::Null
    );
    let st = c.call("file_upload_status", json!({ "path": "private/big.txt" }));
    assert_eq!(st["chunks"], json!([0]), "分块进度应为 [0]：{st}");
    assert_eq!(
        c.call(
            "file_upload_chunk",
            json!({ "path": "private/big.txt", "index": 1, "total": 2, "data": "Q0Q=" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_upload_merge", json!({ "path": "private/big.txt", "total": 2 }))["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/big.txt" }))["content"],
        json!("ABCD"),
        "分块合并结果不对"
    );

    // 词库编辑：读 → 存（默认不格式化）→ 显式格式化 → 实时检查 → 命令清单
    let raw = "如果:1==1\n          你好\n";
    assert_eq!(
        c.call("dic_save_content", json!({ "path": "private/edit.n", "content": raw, "format": false }))["status"],
        json!("ok")
    );
    let got = c.call("dic_get_content", json!({ "path": "private/edit.n" }));
    assert_eq!(got["content"], json!(raw));
    assert_eq!(got["warnings"], json!([]));

    // 正文里的 `\[` / `\]`（正则等）经 WS 保存不能被转义处理吃掉反斜杠
    let regex_src = "\n[f]main\n图:\\[img\\]\n";
    assert_eq!(
        c.call(
            "dic_save_content",
            json!({ "path": "private/edit.n", "content": regex_src, "format": false })
        )["status"],
        json!("ok")
    );
    let got = c.call("dic_get_content", json!({ "path": "private/edit.n" }));
    assert_eq!(got["content"], json!(regex_src));

    // 不传 format：按原文写盘，不再默认格式化
    let saved = c.call(
        "dic_save_content",
        json!({ "path": "private/edit.n", "content": raw }),
    );
    assert_eq!(saved["status"], json!("ok"));
    assert_eq!(saved["content"], json!(raw), "默认保存不应自动格式化：{saved}");

    // 显式 format=true：缩进被重排，响应里带回新内容
    let saved = c.call(
        "dic_save_content",
        json!({ "path": "private/edit.n", "content": raw, "format": true }),
    );
    assert_eq!(saved["status"], json!("ok"));
    assert!(
        saved["content"].as_str().unwrap_or("").contains("    你好"),
        "显式格式化没生效：{saved}"
    );

    // 实时预编译检查：只返回当前文件的诊断，路径与计数可直接给编辑器用
    let chk = c.call("dic_check", json!({ "path": "private/edit.n", "content": raw }));
    assert_eq!(chk["path"], json!("private/edit.n"));
    assert!(chk["warnings"].is_array(), "检查结果应带 warnings 数组：{chk}");
    assert!(chk["errors"].is_number(), "检查结果应带 errors 计数：{chk}");

    let fmt = c.call("dic_format", json!({ "path": "private/edit.n", "content": raw }));
    assert_eq!(fmt["changed"], json!(true));
    assert!(fmt["content"].as_str().unwrap_or("").contains("    你好"));

    let cmds = c.call("get_dic_funcs", json!({}));
    let list = cmds["cmds"].as_array().expect("cmds 应为数组");
    assert!(
        list.iter().any(|f| f["name"] == json!("JSON解析")),
        "命令清单缺 JSON解析"
    );
    assert!(list.iter().all(|f| f["rule"].is_string()));

    let missing = c.call("dic_get_content", json!({ "path": "private/nope.n" }));
    assert_eq!(missing["status"], json!("not_found"));

    // 文件锁：设锁 → 拒绝读写 → 密码错误 → 解锁 → 撤销
    c.call(
        "file_write",
        json!({ "path": "private/locked.txt", "content": "机密" }),
    );
    assert_eq!(
        c.call(
            "file_lock_set",
            json!({ "path": "private/locked.txt", "password": "pw" })
        )["status"],
        Json::Null
    );
    let lock_file = root.join("private/system/filelock.json");
    let store = fs::read_to_string(&lock_file).expect("锁表没落盘");
    assert!(store.contains("files"), "锁表格式不对：{store}");
    assert!(
        store.contains("$argon2id$"),
        "锁口令应以 Argon2id 哈希落盘：{store}"
    );
    let (_, err) = c.request("file_read", json!({ "path": "private/locked.txt" }));
    assert_eq!(err["error"], json!("file_locked"), "锁住的文件应拒绝读取");
    let (_, err) = c.request(
        "file_write",
        json!({ "path": "private/locked.txt", "content": "篡改" }),
    );
    assert_eq!(err["error"], json!("file_locked"), "锁住的文件应拒绝写入");
    let (_, err) = c.request(
        "file_unlock",
        json!({ "path": "private/locked.txt", "password": "bad" }),
    );
    assert_eq!(err["error"], json!("lock_password_invalid"));
    assert_eq!(
        c.call(
            "file_unlock",
            json!({ "path": "private/locked.txt", "password": "pw" })
        )["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/locked.txt" }))["content"],
        json!("机密"),
        "解锁后应能读取"
    );
    assert_eq!(
        c.call("file_lock_remove", json!({ "path": "private/locked.txt" }))["status"],
        Json::Null
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/locked.txt" }))["content"],
        json!("机密")
    );

    // QQ 实例：空表 → 连续新增 → 保存 → 读回 → 删除
    let qq = c.call("get_qq_list", json!({}));
    assert_eq!(qq["instances"], json!([]), "初始不该有 QQ 实例：{qq}");
    let first = c.call("add_qq", json!({}));
    assert_eq!(first["section"], json!("QQ"));
    assert_eq!(first["config"]["ws"], json!(true), "add_qq 返回：{first}");
    let second = c.call("add_qq", json!({}));
    assert_eq!(second["section"], json!("QQ2"));
    assert_eq!(
        c.call(
            "save_qq",
            json!({
                "section": "QQ",
                "config": {
                    "open": true,
                    "dic": "a.n",
                    "path": "qq-bot",
                    "appid": "id",
                    "secret": "s",
                    "at_compat": false,
                    "filter_slash": false,
                    "debug": true,
                    "ws": false,
                    "ws_intents": 513,
                    "remark": "备注",
                    "robot": "rob"
                }
            })
        )["status"],
        json!("ok")
    );
    let qq = c.call("get_qq_list", json!({}));
    let list = qq["instances"].as_array().expect("instances 应为数组");
    assert_eq!(list.len(), 2, "应有 2 个实例：{qq}");
    let one = list
        .iter()
        .find(|i| i["section"] == json!("QQ"))
        .unwrap_or_else(|| panic!("缺少 QQ 实例：{qq}"));
    assert_eq!(one["config"]["open"], json!(true));
    assert_eq!(one["config"]["dic"], json!("a.n"));
    assert_eq!(one["config"]["at_compat"], json!(false));
    assert_eq!(one["config"]["ws"], json!(false));
    assert_eq!(one["config"]["ws_intents"], json!(513));
    assert_eq!(one["config"]["remark"], json!("备注"));
    assert_eq!(one["config"]["connected"], json!(false));
    assert_eq!(
        c.call("del_qq", json!({ "section": "QQ2" }))["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_qq_list", json!({}))["instances"].as_array().unwrap().len(), 1);
    let (_, err) = c.request("del_qq", json!({ "section": "" }));
    assert_eq!(err["error"], json!("section is empty"));

    // 词库简介
    fs::write(
        root.join("private/info.n"),
        "[函数]词库信息\n名称:演示库\n作者:我\n简介:一句话介绍\n",
    )
    .unwrap();
    let infos = c.call(
        "dic_info_list",
        json!({ "paths": ["private/info.n", "private/missing.n"] }),
    );
    assert_eq!(infos["infos"]["private/info.n"]["name"], json!("演示库"));
    assert_eq!(infos["infos"]["private/info.n"]["author"], json!("我"));
    assert_eq!(
        infos["infos"]["private/info.n"]["intro"],
        json!("一句话介绍")
    );
    assert!(infos["infos"].get("private/missing.n").is_none());

    // 调试运行：文件模式命中触发词；编译错误时回 compileError
    fs::write(root.join("private/dbg.n"), "你好\n这是输出\n").unwrap();
    let run = c.call(
        "dic_debug_run",
        json!({ "path": "private/dbg.n", "trigger": "你好" }),
    );
    assert_eq!(run["output"], json!("这是输出"), "调试输出不对：{run}");
    assert_eq!(run["hit"], json!(true));
    assert_eq!(run["timedOut"], json!(false));

    // 运行词库不能占住连接：慢词库运行期间，同一连接上的 ping / file_list 必须照常响应，
    // 否则资源管理器展开文件夹会一直排队到运行结束（读循环被运行请求卡住）。
    fs::write(
        root.join("private/slow.n"),
        "[函数]main\n$延迟 1500$\n慢运行结束\n",
    )
    .unwrap();
    let run_id = c.send(
        "dic_debug_run",
        json!({ "path": "private/slow.n", "trigger": "main", "timeout": 15 }),
    );
    let ping_id = c.send("ping", json!({}));
    let (first_id, first) = c.read_json();
    assert_eq!(
        first_id, ping_id,
        "慢运行占住了连接读循环：第一个响应应是 ping，实际 {first}"
    );
    assert_eq!(first["pong"], json!(true));
    let list_id = c.send("file_list", json!({ "path": "private" }));
    let (list_back, list) = c.read_json();
    assert_eq!(
        list_back, list_id,
        "运行期间列目录被排队：展开文件夹会卡住，实际 {list}"
    );
    assert!(
        list["entries"]
            .as_array()
            .map(|a| !a.is_empty())
            .unwrap_or(false),
        "运行期间列目录结果为空：{list}"
    );
    let (after_id, after) = c.read_json();
    assert_eq!(after_id, run_id, "运行结果应按同一 id 回推：{after}");
    assert!(
        after["output"].as_str().unwrap_or("").contains("慢运行结束"),
        "运行输出不对：{after}"
    );

    let broken = c.call(
        "dic_debug_run",
        // `$...$` 未闭合是 error 级诊断（NEB0004）；`如果:%x%==` 现在只是未声明变量的 warning。
        json!({ "content": "$没闭合\n", "trigger": "" }),
    );
    assert!(
        broken.get("compileError").is_some(),
        "语法错误应回 compileError：{broken}"
    );

    // 断点调试桥：无会话时 poll 走完整 WS→词库→内置函数链路，返回 inactive
    let mut hex = String::new();
    for byte in br#"{"action":"poll"}"# {
        hex.push_str(&format!("{byte:02x}"));
    }
    let bridge = c.call("dic_debug_session", json!({ "h": hex }));
    assert_eq!(bridge["ok"], json!(true), "调试桥未接通：{bridge}");
    assert_eq!(bridge["active"], json!(false), "无会话时应为 inactive：{bridge}");
    assert_eq!(bridge["finished"], json!(true), "无会话时应标记结束：{bridge}");

    // 未知接口：文案与原生一致
    let (_, data) = c.request("nope_nothing", json!({}));
    assert_eq!(data["status"], json!("error"));
    assert_eq!(data["error"], json!("未知的接口类型：nope_nothing"));

    // 密码错误冷却：同一来源连续 3 次错误后，冷却期内即使密码正确也拒绝
    let mut c4 = TestClient::connect(port, "/nebula-dic");
    for _ in 0..3 {
        assert_eq!(
            c4.call("check_opui_key", json!({ "key": "wrong" }))["valid"],
            json!(false),
            "错误密码不应通过"
        );
    }
    let (_, locked) = c4.request("check_opui_key", json!({ "key": &new_pwd }));
    assert!(
        locked["error"]
            .as_str()
            .unwrap_or("")
            .contains("秒后重试"),
        "冷却中应返回剩余秒数：{locked}"
    );
    // 冷却按来源共享：换一条连接仍被拒绝
    let mut c5 = TestClient::connect(port, "/nebula-dic");
    let (_, locked_new) = c5.request("check_opui_key", json!({ "key": &new_pwd }));
    assert!(
        locked_new["error"]
            .as_str()
            .unwrap_or("")
            .contains("秒后重试"),
        "新连接也应处于冷却：{locked_new}"
    );
    // 清掉冷却状态，避免影响同进程的其他用例
    let del = nebula::funcs::get_func("临时写").unwrap();
    for key in [
        "面板登录/127.0.0.1/锁定",
        "面板登录/127.0.0.1/次数",
        "面板登录/127.0.0.1/起点",
    ] {
        let mut inputs = nebula::inputs::DicInputs::new(
            std::sync::Arc::new(nebula::model::BuildValue::new()),
            nebula::value::DicVal::new(),
            nebula::inputs::Args {
                list: vec![
                    nebula::Value::Str("临时写".into()),
                    nebula::Value::Str(key.into()),
                    nebula::Value::Str(String::new()),
                    nebula::Value::Str("0".into()),
                ],
            },
            std::sync::Arc::new(nebula::model::SingleValue::new()),
        );
        (del.func)(&mut inputs).expect("清冷却状态失败");
    }

    // 断开
    c.sock.write_all(&client_frame(0x8, b"")).unwrap();
    let _ = c.sock.flush();
}

/// 资源管理器实时刷新链路：面板 `[广播函数]服务器启动` 启动目录监视，
/// 新建文件后通过 `$WS广播$` 把 `file_changed` 推给 `/nebula` 连接。
#[test]
fn panel_file_watch_pushes_file_changed() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let (root, dic_path) = prepare_app_dir("watch");
    connect_db(&root);
    warm_up_libs();

    let port = free_port();
    let create = nebula::funcs::get_func("创建服务器").unwrap();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("创建服务器".into()),
                nebula::Value::Str(format!("127.0.0.1:{port}")),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    let srv = (create.func)(&mut inputs).expect("创建服务器失败");
    let nebula::Value::Class(cls) = &srv else {
        panic!("服务器应是对象");
    };
    let start = cls.fn_map.get("启动").unwrap().clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![nebula::Value::Str("启动".into())],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (start)(&mut inputs).expect("启动失败");
    std::thread::sleep(Duration::from_millis(100));

    // 等价 start.n 里的 `广播 $服务器启动 %服务器%$`：执行面板广播函数。
    let ws_dic = nebula::NebulaDic::from_file(&dic_path).expect("加载 WS 词库失败");
    let has_broadcast = ws_dic
        .data
        .dic_funcs
        .get("广播函数")
        .map(|list| list.iter().any(|e| e.trigger == "服务器启动"))
        .unwrap_or(false);
    assert!(has_broadcast, "WS 词库里没有 [广播函数]服务器启动");
    let has_watch_cb = ws_dic
        .data
        .dic_funcs
        .get("函数")
        .map(|list| list.iter().any(|e| e.trigger == "文件变化"))
        .unwrap_or(false);
    assert!(has_watch_cb, "WS 词库里没有 [函数]文件变化");
    let seed = nebula::value::Val::arc();
    let out = nebula::runner::call_broadcast_func_value(&ws_dic, "服务器启动", &srv, seed);
    assert!(
        !out.contains("监视目录"),
        "服务器启动里监视目录出错：{out}"
    );
    std::thread::sleep(Duration::from_millis(300));

    let mut c = TestClient::connect(port, "/nebula");
    fs::write(root.join("实时.txt"), "x").unwrap();

    let (op, payload) = c.read_frame();
    assert_eq!(op, 0x1, "期望文本帧");
    let frame: Json = serde_json::from_slice(&payload).unwrap();
    assert_eq!(frame["type"], json!("file_changed"), "收到帧：{frame}");
    let paths = frame["data"]["paths"].as_array().cloned().unwrap_or_default();
    assert!(
        paths.iter().any(|p| p.as_str().unwrap_or("").contains("实时.txt")),
        "事件里没有新文件：{frame}"
    );

    let _ = fs::remove_dir_all(&root);
}


