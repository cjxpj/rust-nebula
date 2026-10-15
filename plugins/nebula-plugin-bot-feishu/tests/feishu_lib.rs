//! 飞书词库类（`assets/lib/飞书.n`，类 `飞书`）单元测试。
//!
//! 文本接口在词库里全部走**引擎内置函数**（`$访问$` / `$访问POST$` / `$读配置$`）。
//! 这里桩掉这三个内置函数，断言令牌获取与缓存、URL、请求头、报文与返回值。

use std::sync::Mutex;

use nebula_engine::imports::register_plugin_lib;
use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

use nebula_plugin_bot_feishu::assets::ASSETS;

const APPID: &str = "cli_APP";
const SECRET: &str = "SEC";
const TOKEN: &str = "t-TOKEN";
/// 业务成功响应。
const OK: &str = r#"{"code":0,"msg":"ok","data":{"message_id":"om_1"}}"#;

/// `$访问POST$` 记录的 `(url, body, header)`。
static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
/// `$访问$`（GET）记录的 `(url, header)`。
static GETS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// `$访问上传$` 记录的 `(url, 字段名, 文件名, 数据, 头, 附加字段)`。
static UPLOADS: Mutex<Vec<(String, String, String, String, String, String)>> = Mutex::new(Vec::new());
/// `$访问字节$` 记录的 `(url, header)`。
static BYTES_GETS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// 非令牌调用（业务请求）的应答队列，按序弹出；空时用 `OK`。
static RESP_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

fn setup(responses: &[&str]) -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    assert!(
        register_plugin_lib("bot-feishu", &ASSETS) >= 1,
        "飞书词库类未登记（缺少 assets/lib/飞书.n？）"
    );
    nebula_engine::funcs::register("读配置", 3, false, |d: &mut DicInputs| {
        let node = d.string(2);
        let v = match node.as_str() {
            "飞书.APPID" => APPID,
            "飞书.密钥" => SECRET,
            _ => "",
        };
        Ok(Value::Str(v.to_string()))
    });
    nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
        let url = d.inputs.string(1);
        let body = d.inputs.string(2);
        let header = d.inputs.string(3);
        POSTS.lock().unwrap().push((url.clone(), body, header));
        if url.contains("tenant_access_token") {
            return Ok(Value::Str(
                format!(r#"{{"code":0,"tenant_access_token":"{}","expire":7200}}"#, TOKEN),
            ));
        }
        let mut q = RESP_QUEUE.lock().unwrap();
        let r = if q.is_empty() {
            OK.to_string()
        } else {
            q.remove(0)
        };
        Ok(Value::Str(r))
    });
    nebula_engine::funcs::register("访问", 2, false, |d: &mut DicInputs| {
        GETS.lock()
            .unwrap()
            .push((d.inputs.string(1), d.inputs.string(2)));
        Ok(Value::Str(OK.to_string()))
    });
    // 上传图片：返回 image_key
    nebula_engine::funcs::register("访问上传", 6, false, |d: &mut DicInputs| {
        UPLOADS.lock().unwrap().push((
            d.inputs.string(1),
            d.inputs.string(2),
            d.inputs.string(3),
            d.inputs.string(4),
            d.inputs.string(5),
            d.inputs.string(6),
        ));
        Ok(Value::Str(
            r#"{"code":0,"msg":"ok","data":{"image_key":"img_1"}}"#.to_string(),
        ))
    });
    // 下载图片：返回原始字节
    nebula_engine::funcs::register("访问字节", 2, false, |d: &mut DicInputs| {
        BYTES_GETS
            .lock()
            .unwrap()
            .push((d.inputs.string(1), d.inputs.string(2)));
        Ok(Value::Bytes(std::sync::Arc::new(vec![1, 2, 3])))
    });
    POSTS.lock().unwrap().clear();
    GETS.lock().unwrap().clear();
    UPLOADS.lock().unwrap().clear();
    BYTES_GETS.lock().unwrap().clear();
    *RESP_QUEUE.lock().unwrap() = responses.iter().map(|s| s.to_string()).collect();
    guard
}

fn run(body: &str) -> String {
    let src = format!("\nMain\n飞:$new 飞书$\n{}\n", body);
    dic_run(&NebulaDic::from_text("t.n", &src), "Main")
}

fn take_posts() -> Vec<(String, String, String)> {
    std::mem::take(&mut *POSTS.lock().unwrap())
}

/// 断言令牌请求：URL 与 app_id/app_secret 报文。
fn assert_token_call(calls: &[(String, String, String)]) {
    let (url, body, _) = calls
        .iter()
        .find(|(u, _, _)| u.contains("tenant_access_token"))
        .expect("应请求 tenant_access_token");
    assert_eq!(
        url,
        "https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal"
    );
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["app_id"], APPID);
    assert_eq!(v["app_secret"], SECRET);
}

/// 断言业务请求：URL、Bearer 头与报文。
fn assert_biz_call(call: &(String, String, String), url: &str, expect: &[(&str, &str)]) {
    assert_eq!(call.0, url);
    let h: serde_json::Value = serde_json::from_str(&call.2).expect("请求头应为合法 JSON");
    assert_eq!(h["Authorization"], format!("Bearer {}", TOKEN));
    let v: serde_json::Value = serde_json::from_str(&call.1).expect("请求体应为合法 JSON");
    for (k, val) in expect {
        assert_eq!(v[*k], *val, "字段 {} 不符", k);
    }
}

#[test]
fn group_send_uses_token_and_bearer_header() {
    let _g = setup(&[]);
    let out = run("$飞.群单发 oc_1 你好$");
    assert_eq!(out, OK, "应返回接口响应");

    let posts = take_posts();
    assert_token_call(&posts);
    assert_eq!(posts.len(), 2, "应为「取令牌 + 发消息」两次请求：{posts:?}");
    let biz = posts.iter().find(|(u, _, _)| !u.contains("tenant_access_token")).unwrap();
    let url = "https://open.feishu.cn/open-apis/im/v1/messages?receive_id_type=chat_id";
    assert_biz_call(biz, url, &[("receive_id", "oc_1"), ("msg_type", "text")]);
    let v: serde_json::Value = serde_json::from_str(&biz.1).unwrap();
    let content: serde_json::Value = serde_json::from_str(v["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["text"], "你好");
}

/// 每次调用都重新获取令牌（无跨调用缓存，避免令牌过期）。
#[test]
fn token_is_fetched_per_call() {
    let _g = setup(&[]);
    run("$飞.群单发 oc_1 一$\n$飞.群单发 oc_2 二$");
    let posts = take_posts();
    let tokens = posts
        .iter()
        .filter(|(u, _, _)| u.contains("tenant_access_token"))
        .count();
    assert_eq!(tokens, 2, "两次发送应各取一次令牌：{posts:?}");
    assert_eq!(posts.len(), 4, "应为 2 次取令牌 + 2 次发送");
}

/// `取字段`：发送图片返回 `data.message_id`。
#[test]
fn send_image_returns_message_id() {
    let _g = setup(&[]);
    let out = run("$飞.发送图片 oc_1 img_k$");
    assert_eq!(out, "om_1", "应返回 data.message_id");
    let posts = take_posts();
    let biz = posts
        .iter()
        .find(|(u, _, _)| !u.contains("tenant_access_token"))
        .expect("应有业务请求");
    assert_biz_call(biz, "https://open.feishu.cn/open-apis/im/v1/messages?receive_id_type=chat_id", &[("receive_id", "oc_1"), ("msg_type", "image")]);
}

#[test]
fn get_chat_info_uses_builtin_get() {
    let _g = setup(&[]);
    let out = run("$飞.获取群信息 oc_1$");
    assert_eq!(out, OK);
    assert_token_call(&take_posts());
    let gets = std::mem::take(&mut *GETS.lock().unwrap());
    assert_eq!(gets.len(), 1, "应发起一次 GET：{gets:?}");
    assert_eq!(gets[0].0, "https://open.feishu.cn/open-apis/im/v1/chats/oc_1");
    let h: serde_json::Value = serde_json::from_str(&gets[0].1).unwrap();
    assert_eq!(h["Authorization"], format!("Bearer {}", TOKEN));
}

/// 上传图片：走 `$访问上传$`（字段 `image` + `image_type=message`），返回 `data.image_key`。
#[test]
fn upload_image_uses_builtin_upload() {
    let _g = setup(&[]);
    let out = run("$飞.上传图片 aGVsbG8=$");
    assert_eq!(out, "img_1", "应返回 data.image_key");
    let ups = std::mem::take(&mut *UPLOADS.lock().unwrap());
    assert_eq!(ups.len(), 1, "应恰好一次上传：{ups:?}");
    let (url, field, name, data, header, extra) = &ups[0];
    assert_eq!(url, "https://open.feishu.cn/open-apis/im/v1/images");
    assert_eq!(field, "image");
    assert_eq!(name, "image");
    assert_eq!(data, "aGVsbG8=");
    let h: serde_json::Value = serde_json::from_str(header).expect("上传头应为合法 JSON");
    assert_eq!(h["Authorization"], format!("Bearer {}", TOKEN));
    let e: serde_json::Value = serde_json::from_str(extra).expect("附加字段应为合法 JSON");
    assert_eq!(e["image_type"], "message");
}

/// 下载图片：走 `$访问字节$`（二进制安全），URL 与鉴权头正确。
#[test]
fn image_uses_builtin_bytes() {
    let _g = setup(&[]);
    run("$飞.图片 om_1 img_k$");
    let gs = std::mem::take(&mut *BYTES_GETS.lock().unwrap());
    assert_eq!(gs.len(), 1, "应恰好一次 GET：{gs:?}");
    assert_eq!(
        gs[0].0,
        "https://open.feishu.cn/open-apis/im/v1/messages/om_1/resources/img_k?type=image"
    );
    let h: serde_json::Value = serde_json::from_str(&gs[0].1).expect("请求头应为合法 JSON");
    assert_eq!(h["Authorization"], format!("Bearer {}", TOKEN));
}

/// 对象数据（成员）：构造时从配置载入，`设置配置` 可覆盖，之后的请求用覆盖后的账号。
#[test]
fn members_loaded_from_config_and_overridable() {
    let _g = setup(&[]);
    let out = run("A=[%飞.APPID%]\nB=[%飞.密钥%]");
    assert!(out.contains(&format!("A=[{}]", APPID)), "成员应从配置载入: {out}");
    assert!(out.contains(&format!("B=[{}]", SECRET)), "成员应从配置载入: {out}");

    run("$飞.设置配置 NEW_APP NEW_SECRET$\n$飞.群单发 oc_1 你好$");
    let posts = take_posts();
    let (_, body, _) = posts
        .iter()
        .find(|(u, _, _)| u.contains("tenant_access_token"))
        .expect("应取令牌");
    let v: serde_json::Value = serde_json::from_str(body).expect("令牌报文应为合法 JSON");
    assert_eq!(v["app_id"], "NEW_APP", "令牌应使用覆盖后的 APPID: {body}");
    assert_eq!(v["app_secret"], "NEW_SECRET", "令牌应使用覆盖后的密钥: {body}");
}

/// 库内全部只用引擎内置函数：不得引用任何插件自建原语（本插件已零原语）。
#[test]
fn lib_uses_builtins_only() {
    let text = ASSETS
        .get_file("lib/飞书.n")
        .and_then(|f| f.contents_utf8())
        .expect("缺少内嵌 assets/lib/飞书.n");
    for b in [
        "$访问POST ",
        "$访问 ",
        "$访问上传 ",
        "$访问字节 ",
        "$读配置 ",
        "$创建访问 ",
    ] {
        assert!(text.contains(b), "应使用内置 `{}`", b.trim_end());
    }
    for p in ["$飞书请求 ", "$飞书上传图片 ", "$飞书资源 "] {
        assert!(!text.contains(p), "不应再引用已删原语 `{}`", p.trim_end());
    }
    for line in text.lines() {
        let t = line.trim();
        assert!(!t.starts_with("[函数="), "不应存在扁平全局函数定义：{}", t);
    }
}
