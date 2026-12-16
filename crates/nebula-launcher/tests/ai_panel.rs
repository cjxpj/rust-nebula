//! AI 工作台面板事件端到端测试：真实 WS + 事件总线转发。
//!
//! 覆盖配置以外的会话 / 智能体 / 技能 / 记忆 / 布局 / 文件变更 / 图片上传接口。

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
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

struct Client {
    sock: TcpStream,
    buf: Vec<u8>,
    next_id: u64,
}

impl Client {
    fn connect(port: u16, path: &str) -> Client {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, port
        );
        sock.write_all(req.as_bytes()).unwrap();
        sock.flush().unwrap();
        let mut c = Client {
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

    fn call(&mut self, ty: &str, data: Json) -> Json {
        self.next_id += 1;
        let id = format!("r{}", self.next_id);
        let req = json!({ "id": id, "type": ty, "data": data });
        self.sock
            .write_all(&client_frame(0x1, req.to_string().as_bytes()))
            .unwrap();
        self.sock.flush().unwrap();
        let (opcode, payload) = self.read_frame();
        assert_eq!(opcode, 0x1, "期望文本帧");
        let resp: Json = serde_json::from_slice(&payload).unwrap_or_else(|e| {
            panic!(
                "响应不是 JSON：{e}；原文={}",
                String::from_utf8_lossy(&payload)
            )
        });
        assert_eq!(resp.get("id"), Some(&json!(id)), "响应 id 不对：{resp}");
        let data = resp.get("data").cloned().unwrap_or(Json::Null);
        assert_ne!(data["status"], json!("error"), "接口 {ty} 报错：{data}");
        data
    }

    /// 与 `call` 相同，但跳过服务端推送帧（无顶层 id），直到拿到本次响应。
    fn call_skip_pushes(&mut self, ty: &str, data: Json) -> Json {
        self.next_id += 1;
        let id = format!("r{}", self.next_id);
        let req = json!({ "id": id, "type": ty, "data": data });
        self.sock
            .write_all(&client_frame(0x1, req.to_string().as_bytes()))
            .unwrap();
        self.sock.flush().unwrap();
        loop {
            let (_, payload) = self.read_frame();
            let resp: Json = serde_json::from_slice(&payload).expect("帧不是 JSON");
            if resp.get("id") == Some(&json!(id)) {
                let data = resp.get("data").cloned().unwrap_or(Json::Null);
                assert_ne!(data["status"], json!("error"), "接口 {ty} 报错：{data}");
                return data;
            }
        }
    }
}

/// 递归复制目录：把云库按「已安装到 pkg/」的布局铺进临时程序目录。
fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    fs::create_dir_all(dst).unwrap();
    for ent in fs::read_dir(src).unwrap() {
        let ent = ent.unwrap();
        let to = dst.join(ent.file_name());
        if ent.file_type().unwrap().is_dir() {
            copy_dir(&ent.path(), &to);
        } else {
            fs::copy(ent.path(), &to).unwrap();
        }
    }
}

fn prepare() -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("nebula-ai-panel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("private")).unwrap();
    nebula::layout::set_app_dir_force(&root.to_string_lossy());
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    (root, assets)
}

#[test]
fn ai_panel_events() {
    nebula::init();
    let (root, assets) = prepare();

    // 预热：加载 AI协作 主模块并注册面板事件（真实宿主由 `[广播函数]服务器启动` 完成）。
    // AI协作、openai 已拆分到各自独立仓库：本地检出后通过 NEBULA_CLOUD_LIBS_DIR 指过来。
    // 事件监听按 `%库目录%/main.n` 登记，所以先按「装到 pkg/」的样子铺进临时程序目录再加载。
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let ai_src = cloud_dir.join("AI协作");
    let openai_src = cloud_dir.join("openai");
    if !ai_src.is_dir() || !openai_src.is_dir() {
        eprintln!(
            "跳过：未找到云库源码 {} / {}（设置 NEBULA_CLOUD_LIBS_DIR 后可运行）",
            ai_src.display(),
            openai_src.display()
        );
        return;
    }
    let program = root.join("program");
    copy_dir(&ai_src, &program.join("pkg").join("AI协作"));
    copy_dir(&openai_src, &program.join("pkg").join("openai"));
    // 面板 WS 的库内 `$引入` 按程序目录 pkg/ 解析：同时把内置的管理面板铺进去，
    // 与真实安装布局一致。
    copy_dir(
        &assets.join("pkg").join("管理面板"),
        &program.join("pkg").join("管理面板"),
    );
    nebula::layout::set_program_dir(&program.to_string_lossy());
    let ai_main = program.join("pkg").join("AI协作").join("main.n");
    let dic = nebula::NebulaDic::from_file(&ai_main.to_string_lossy()).expect("加载 AI协作 失败");
    nebula::runner::dic_run(&dic, "main");
    let reg = nebula::runner::call_func(&dic, "注册事件", &[]);
    assert!(reg.is_empty(), "注册事件应无输出：{reg}");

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
    let ws = program
        .join("pkg")
        .join("管理面板")
        .join("WS")
        .join("main.n")
        .to_string_lossy()
        .to_string();
    let reg_ws = cls.fn_map.get("注册WS").unwrap().clone();
    let mut inputs = nebula::inputs::DicInputs::new(
        std::sync::Arc::new(nebula::model::BuildValue::new()),
        nebula::value::DicVal::new(),
        nebula::inputs::Args {
            list: vec![
                nebula::Value::Str("注册WS".into()),
                nebula::Value::Str("/nebula-ai".into()),
                nebula::Value::Str(ws),
            ],
        },
        std::sync::Arc::new(nebula::model::SingleValue::new()),
    );
    (reg_ws)(&mut inputs).expect("注册WS 失败");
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

    let mut c = Client::connect(port, "/nebula-ai");

    // 配置：脱敏读取（父库函数对子包可见）
    let cfg = c.call("get_ai_config", json!({}));
    assert!(cfg.get("models").is_some(), "AI 配置缺 models：{cfg}");

    // 配置：保存后回读
    let saved = c.call(
        "save_ai_config",
        json!({
            "open": true,
            "current_id": "m1",
            "timeout": 120,
            "models": [{
                "id": "m1",
                "name": "演示",
                "base_url": "https://api.example.com/v1/",
                "api_key": "sk-demo",
                "model": "demo-model"
            }]
        }),
    );
    assert_eq!(saved["status"], json!("ok"), "保存 AI 配置失败：{saved}");
    let cfg = c.call("get_ai_config", json!({}));
    assert_eq!(cfg["models"][0]["id"], json!("m1"), "保存后回读失败：{cfg}");
    assert_eq!(cfg["models"][0]["base_url"], json!("https://api.example.com/v1"));

    // 会话：空列表 → 新建 → 读取 → 补丁保存
    let list = c.call("list_ai_sessions", json!({}));
    assert_eq!(list["list"], json!([]), "初始会话列表应为空：{list}");
    let created = c.call("create_ai_session", json!({ "title": "测试会话" }));
    let sid = created["session"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("新建会话缺 id：{created}"))
        .to_string();
    assert_eq!(created["session"]["messages"], json!([]));
    let got = c.call("get_ai_session", json!({ "id": sid }));
    assert_eq!(got["session"]["id"], json!(sid));
    assert!(got["usage"]["context_length"].as_i64().unwrap_or(0) > 0, "usage 缺 context_length：{got}");
    assert_eq!(
        c.call("save_ai_session", json!({ "id": sid, "model": "demo" }))["status"],
        json!("ok")
    );
    let got = c.call("get_ai_session", json!({ "id": sid }));
    assert_eq!(got["session"]["model"], json!("demo"));

    // 智能体：内置词库助手 + 默认编号
    let agents = c.call("list_ai_agents", json!({}));
    let alist = agents["list"].as_array().expect("agents.list 应为数组");
    assert!(
        alist.iter().any(|a| a["id"] == json!("builtin-dic") && a["builtin"] == json!(true)),
        "缺少内置智能体：{agents}"
    );
    assert_eq!(agents["default_id"], json!("builtin-dic"));
    assert_eq!(
        c.call(
            "set_session_agent",
            json!({ "id": "builtin-dic", "session_id": sid, "dic_path": "private/a.n" })
        )["status"],
        json!("ok")
    );

    // 技能：内置技能来自面板文档
    let skills = c.call("list_ai_skills", json!({}));
    let slist = skills["list"].as_array().expect("skills.list 应为数组");
    assert!(
        slist.iter().any(|s| s["id"] == json!("词库工具能力")),
        "缺少内置技能：{skills}"
    );

    // 记忆 / 布局
    assert_eq!(c.call("get_ai_memory", json!({}))["content"], json!(""));
    assert_eq!(
        c.call("save_ai_memory", json!({ "content": "记住我" }))["status"],
        json!("ok")
    );
    assert_eq!(c.call("get_ai_memory", json!({}))["content"], json!("记住我"));
    assert_eq!(
        c.call("get_ai_task_layout", json!({}))["layout"]["version"],
        json!(1)
    );
    assert_eq!(
        c.call(
            "save_ai_task_layout",
            json!({ "layout": { "version": 1, "drawers": [], "order": { "": [sid] } } })
        )["status"],
        json!("ok")
    );

    // 文件变更：空列表 / 驳回 / 确认
    let changes = c.call("list_ai_file_changes", json!({ "session_id": sid }));
    assert_eq!(changes["status"], json!("ok"));
    assert_eq!(changes["list"], json!([]));
    assert_eq!(
        c.call("revert_ai_file_changes", json!({ "session_id": sid }))["reverted_count"],
        json!(0)
    );
    assert_eq!(
        c.call("confirm_ai_file_changes", json!({ "session_id": sid }))["confirmed_count"],
        json!(0)
    );

    // 图片上传：1x1 PNG
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let up = c.call("ai_upload_image", json!({ "session_id": sid, "data": png }));
    let path = up["path"].as_str().unwrap_or_else(|| panic!("上传结果缺 path：{up}"));
    assert!(path.starts_with("private/AI/images/") && path.ends_with(".png"), "路径不对：{path}");
    assert!(root.join(path).is_file(), "图片没有落盘：{path}");

    // 导出 / 导入
    let exp = c.call("export_ai_sessions", json!({}));
    let data = exp["data"].as_str().expect("导出缺 data").to_string();
    assert!(data.contains(&sid), "导出内容没有会话：{data}");
    let imp = c.call("import_ai_sessions", json!({ "data": data }));
    assert_eq!(imp["status"], json!("ok"));

    // 聊天：没有模型时同步生成，响应返回最终会话（错误文本已写回）。
    let chat = c.call_skip_pushes(
        "ai_chat",
        json!({ "session_id": sid, "message": "你好", "stream_id": "test-stream" }),
    );
    assert_eq!(chat["status"], json!("ok"), "聊天未返回：{chat}");
    let msgs = chat["session"]["messages"].as_array().expect("聊天响应缺消息");
    assert!(msgs.len() >= 2, "聊天响应缺用户消息与回复：{chat}");
    let last = msgs.last().unwrap();
    assert_eq!(last["role"], json!("assistant"));
    assert!(
        last["content"].as_str().unwrap_or("").len() > 0,
        "聊天回复为空：{chat}"
    );
    assert_ne!(last["draft"], json!(true), "聊天回复仍是草稿：{chat}");

    // 清空 / 截断 / 删除
    assert_eq!(c.call("clear_ai_session", json!({ "id": sid }))["status"], json!("ok"));
    assert_eq!(
        c.call("truncate_ai_messages", json!({ "id": sid, "keep": 0 }))["status"],
        json!("ok")
    );
    assert_eq!(c.call("delete_ai_session", json!({ "id": sid }))["status"], json!("ok"));

    // 未知接口仍是旧文案
    let mut req = json!({ "id": "x", "type": "nope_ai", "data": {} });
    req["id"] = json!("x");
    c.sock
        .write_all(&client_frame(0x1, req.to_string().as_bytes()))
        .unwrap();
    c.sock.flush().unwrap();
    let (_, payload) = c.read_frame();
    let resp: Json = serde_json::from_slice(&payload).unwrap();
    assert_eq!(resp["data"]["error"], json!("未知的接口类型：nope_ai"));
}
