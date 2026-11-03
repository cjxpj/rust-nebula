//! 面板 WS API 端到端测试：走真实 HTTP 服务器 + WebSocket 握手，覆盖
//! 积木编程页需要的文件列表、积木互转、保存、配置、视图与调试运行。

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::{json, Value as Json};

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
}

impl TestClient {
    fn connect(port: u16, path: &str) -> TestClient {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, port
        );
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut c = TestClient {
            sock,
            buf: Vec::new(),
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
            if let Some(p) = find_sub(&self.buf, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..p + 4]).to_string();
                self.buf.drain(..p + 4);
                return head;
            }
            assert!(self.fill(), "握手过程中连接断开");
        }
    }

    fn parse_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 2 {
            return None;
        }
        let masked = self.buf[1] & 0x80 != 0;
        let code = self.buf[1] & 0x7f;
        let (hdr, len) = if code < 126 {
            (2usize, code as usize)
        } else if code == 126 {
            if self.buf.len() < 4 {
                return None;
            }
            (4, u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize)
        } else {
            if self.buf.len() < 10 {
                return None;
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&self.buf[2..10]);
            (10, u64::from_be_bytes(b) as usize)
        };
        let mask_len = if masked { 4 } else { 0 };
        let total = hdr + mask_len + len;
        if self.buf.len() < total {
            return None;
        }
        let opcode = self.buf[0] & 0x0f;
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

    fn request(&mut self, ty: &str, data: Json) -> Json {
        let req = json!({ "id": 1, "type": ty, "data": data });
        self.sock
            .write_all(&client_frame(0x1, req.to_string().as_bytes()))
            .unwrap();
        self.sock.flush().unwrap();
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 0x1, "期望文本帧");
        serde_json::from_slice(&payload).expect("响应不是 JSON")
    }

    fn call(&mut self, ty: &str, data: Json) -> Json {
        let resp = self.request(ty, data);
        assert_eq!(resp["id"], json!(1));
        let data = resp["data"].clone();
        assert_ne!(data["status"], json!("error"), "接口返回错误：{}", data);
        data
    }
}

#[test]
fn panel_api_covers_block_editor_flows() {
    nebula::init();
    let root = std::env::temp_dir().join(format!("nebula-panel-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("private")).unwrap();
    nebula::layout::set_app_dir_force(&root.to_string_lossy());

    let demo = root.join("private").join("demo.n");
    fs::write(&demo, "[f]main\n如果:1==1\n    你好\n如果尾\n").unwrap();

    nebula_launcher::panel_api::install_at("/nebula-test");
    let port = free_port();
    let server = nebula::httpd::create(
        &format!("127.0.0.1:{port}"),
        nebula::httpd::routes(),
    );
    let _ = server.start();
    let mut c = TestClient::connect(port, "/nebula-test");

    // 基础接口
    assert_eq!(c.call("ping", json!({}))["pong"], json!(true));
    assert_eq!(
        c.call("check_opui_key", json!({ "key": "x" }))["valid"],
        json!(true)
    );
    assert_eq!(
        c.call("get_opui", json!({}))["has_password"],
        json!(false)
    );

    // 文件列表：private 目录可见
    let list = c.call("file_list", json!({ "path": "" }));
    let entries = list["entries"].as_array().unwrap();
    assert!(
        entries.iter().any(|e| e["name"] == json!("private") && e["dir"] == json!(true)),
        "文件列表缺少 private：{}",
        list
    );

    // 词库选择列表：只保留目录与 .n / .wn 文件
    let dics = c.call("get_dic_list", json!({ "path": "private" }));
    assert!(
        dics["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == json!("demo.n")),
        "词库列表缺少 demo.n：{}",
        dics
    );

    // 源码 → 积木 → 源码
    let blocks = c.call(
        "gen_blocks_from_code",
        json!({ "content": "如果:1==1\n    你好\n" }),
    );
    let blocks_text = blocks["blocks"].to_string();
    assert!(blocks_text.contains("nbc_if"), "积木 JSON 缺少 nbc_if：{blocks_text}");

    let code = c.call("gen_dic_from_blocks", blocks["blocks"].clone());
    let code = code["code"].as_str().unwrap();
    assert!(code.contains("如果:1==1"), "源码缺少判断块：{code}");
    assert!(code.contains("你好"), "源码缺少正文：{code}");

    // 保存会自动格式化，并回填 content
    let saved = c.call(
        "dic_save_content",
        json!({ "path": "private/saved.n", "content": "如果:1==1\n  你好\n" }),
    );
    let formatted = saved["content"].as_str().expect("格式化后应回填 content");
    assert!(formatted.contains("    你好"), "未格式化为缩进块：{formatted}");
    assert_eq!(
        fs::read_to_string(root.join("private").join("saved.n")).unwrap(),
        formatted
    );

    let got = c.call("dic_get_content", json!({ "path": "private/saved.n" }));
    assert_eq!(got["content"], json!(formatted));

    // 配置与积木视图
    let cfg = c.call("get_block_config", json!({}));
    assert_eq!(cfg["defaultDic"], json!("private/debug.n"));
    assert_eq!(cfg["tabs"], json!([]));
    c.call(
        "save_block_config",
        json!({ "dic": "private/demo.n", "tabs": ["private/demo.n"] }),
    );
    let cfg = c.call("get_block_config", json!({}));
    assert_eq!(cfg["dic"], json!("private/demo.n"));
    assert_eq!(cfg["tabs"], json!(["private/demo.n"]));

    let view = json!({ "blocks": [{ "type": "nbc_if" }] });
    c.call(
        "save_block_view",
        json!({ "path": "private/demo.n", "view": view }),
    );
    assert_eq!(
        c.call("get_block_view", json!({ "path": "private/demo.n" }))["view"],
        view
    );
    let views = c.call("list_block_view", json!({}));
    assert!(views["views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["path"] == json!("private/demo.n")));

    // 内置函数清单
    let cmds = c.call("get_dic_funcs", json!({}));
    assert!(
        !cmds["cmds"].as_array().unwrap().is_empty(),
        "函数清单为空"
    );

    // 调试运行
    let run = c.call(
        "dic_debug_run",
        json!({ "path": "private/demo.n", "trigger": "main", "timeout": 5 }),
    );
    assert_eq!(run["hit"], json!(true), "run = {run}");
    assert_eq!(run["timedOut"], json!(false));
    assert!(
        run["output"].as_str().unwrap().contains("你好"),
        "调试输出不含正文：{}",
        run["output"]
    );
    assert!(run["segments"].is_array());

    // 越界路径必须拒绝
    let bad = c.request(
        "dic_save_content",
        json!({ "path": "../escape.n", "content": "x" }),
    );
    assert_eq!(bad["data"]["status"], json!("error"));

    // 错误的积木 JSON 也必须返回可读错误
    let bad = c.request("gen_dic_from_blocks", json!("不是积木"));
    assert_eq!(bad["data"]["status"], json!("error"));

    // 面板配置 / 背景 / 词库调试配置
    assert_eq!(c.call("get_opui", json!({}))["path"], json!("/nebula"));
    let bg = c.call(
        "save_bg",
        json!({ "light": { "type": "", "data": "" }, "dark": { "type": "", "data": "" } }),
    );
    assert_eq!(bg["status"], json!("ok"));
    c.call(
        "save_dic_config",
        json!({ "trigger": "main", "timeout": 15, "historyMax": 50, "g": [] }),
    );
    assert_eq!(
        c.call("get_dic_config", json!({}))["trigger"],
        json!("main")
    );

    // 系统状态：至少能读到 CPU 核心数与内存总量
    let st = c.call("get_sys_status", json!({}));
    assert!(st["cpu"]["cores"].as_u64().unwrap_or(0) > 0, "cpu = {st}");
    assert!(st["mem"]["total"].as_u64().unwrap_or(0) > 0, "mem = {st}");

    // 对接配置读写
    fs::create_dir_all(root.join("private/system")).unwrap();
    fs::write(
        root.join("private/system/config.yaml"),
        "云湖:\n  启用: false\n  词库: private/bot/yunhu/dic.n\n  访问路径: yunhu-bot\n  密钥: old\n飞书:\n  启用: false\n  APPID: cli_old\nSecluded:\n  启用: false\n  对接地址: ws://127.0.0.1:1\n",
    )
    .unwrap();
    assert_eq!(c.call("get_yunhu", json!({}))["secret"], json!("old"));
    c.call(
        "save_yunhu",
        json!({ "open": true, "dic": "private/bot/yunhu/dic.n", "path": "yh", "secret": "new", "debug": true }),
    );
    let y = c.call("get_yunhu", json!({}));
    assert_eq!(y["open"], json!(true));
    assert_eq!(y["path"], json!("yh"));
    assert_eq!(y["secret"], json!("new"));
    assert_eq!(y["debug"], json!(true));

    // QQ 实例：新增 → 保存 → 列表 → 删除
    let added = c.call("add_qq", json!({}));
    let section = added["section"].as_str().unwrap().to_string();
    c.call(
        "save_qq",
        json!({
            "section": section,
            "config": {
                "open": false, "dic": "private/qq.n", "path": "qq", "appid": "app",
                "secret": "sec", "remark": "测试", "ws": true, "ws_intents": 3,
                "at_compat": false, "filter_slash": false, "debug": true, "robot": "r"
            }
        }),
    );
    let qq = c.call("get_qq_list", json!({}));
    let inst = qq["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["section"] == json!(section))
        .expect("QQ 实例应存在");
    assert_eq!(inst["config"]["appid"], json!("app"));
    assert_eq!(inst["config"]["remark"], json!("测试"));
    assert_eq!(inst["config"]["ws_intents"], json!(3));
    c.call("del_qq", json!({ "section": section }));
    assert!(c
        .call("get_qq_list", json!({}))["instances"]
        .as_array()
        .unwrap()
        .is_empty());

    // 文件管理：读写 / 复制 / 移动 / 上传 / 锁
    c.call(
        "file_create",
        json!({ "path": "private/a.txt", "content": "a" }),
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/a.txt" }))["content"],
        json!("a")
    );
    c.call(
        "file_write",
        json!({ "path": "private/a.txt", "content": "b" }),
    );
    c.call("file_mkdir", json!({ "path": "private/dir1" }));
    c.call(
        "file_copy",
        json!({ "paths": ["private/a.txt"], "target": "private/dir1" }),
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/dir1/a.txt" }))["content"],
        json!("b")
    );
    c.call(
        "file_move",
        json!({ "paths": ["private/dir1/a.txt"], "target": "private/dir2" }),
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/dir2/a.txt" }))["content"],
        json!("b")
    );
    let b64 = nebula::util::base64_encode(b"upload");
    c.call(
        "file_upload",
        json!({ "path": "private/up.bin", "data": b64 }),
    );
    assert_eq!(fs::read(root.join("private/up.bin")).unwrap(), b"upload");
    assert!(!c
        .call("file_search", json!({ "path": "private", "keyword": "a.txt", "deep": true, "regex": false }))
        ["entries"]
        .as_array()
        .unwrap()
        .is_empty());

    c.call(
        "file_lock_set",
        json!({ "path": "private/a.txt", "password": "pw" }),
    );
    let locked = c.request("file_read", json!({ "path": "private/a.txt" }));
    assert_eq!(locked["data"]["error"], json!("file_locked"));
    let bad = c.request(
        "file_unlock",
        json!({ "path": "private/a.txt", "password": "wrong" }),
    );
    assert_eq!(bad["data"]["error"], json!("lock_password_invalid"));
    c.call(
        "file_unlock",
        json!({ "path": "private/a.txt", "password": "pw" }),
    );
    assert_eq!(
        c.call("file_read", json!({ "path": "private/a.txt" }))["content"],
        json!("b")
    );
    c.call("file_lock_remove", json!({ "path": "private/a.txt" }));

    server.close();
}
