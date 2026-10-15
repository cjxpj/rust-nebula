//! NapCat 词库类（`assets/lib/机器人.n`，类 `NapCat`）单元测试。
//!
//! NapCat 侧零原语：动作调用走引擎内置 `$访问POST$`（基址/密钥经 `$读配置$`），
//! 这里桩掉 `$读配置$` 与 `$访问POST$`，断言 URL、请求头、报文与返回值。

use std::sync::Mutex;

use nebula_engine::imports::register_plugin_lib;
use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

use nebula_plugin_bot_qq::assets::ASSETS;

const API: &str = "http://127.0.0.1:3000";
const SECRET: &str = "SEC";

/// `$访问POST$` 记录的 `(url, body, header)`。
static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

fn stub_config(secret: &'static str) {
    nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
        let v = match d.string(2).as_str() {
            "NapCat.发送消息接口" => API,
            "NapCat.密钥" => secret,
            _ => "",
        };
        Ok(Value::Str(v.to_string()))
    });
}

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    assert!(
        register_plugin_lib("bot-qq", &ASSETS) >= 1,
        "机器人词库类未登记（缺少 assets/lib/机器人.n？）"
    );
    stub_config(SECRET);
    nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
        POSTS.lock().unwrap().push((
            d.inputs.string(1),
            d.inputs.string(2),
            d.inputs.string(3),
        ));
        Ok(Value::Str(
            r#"{"status":"ok","retcode":0,"data":{"message_id":7}}"#.to_string(),
        ))
    });
    POSTS.lock().unwrap().clear();
    guard
}

fn run(body: &str) -> String {
    let src = format!("\nMain\nN:$new NapCat$\n{}\n", body);
    dic_run(&NebulaDic::from_text("t.n", &src), "Main")
}

fn one_post() -> (String, String, String) {
    let mut p = POSTS.lock().unwrap();
    assert_eq!(p.len(), 1, "应恰好一次动作请求：{p:?}");
    p.remove(0)
}

/// 群单发：URL 为 `基址/动作`，报文含 `action` 与 `params`，头带 Bearer。
#[test]
fn group_msg_uses_builtin_post() {
    let _g = setup();
    let _ = run("$N.群单发 123 你好$");
    let (url, body, header) = one_post();
    assert_eq!(url, "http://127.0.0.1:3000/send_group_msg");
    let h: serde_json::Value = serde_json::from_str(&header).expect("请求头应为合法 JSON");
    assert_eq!(h["Authorization"], format!("Bearer {}", SECRET));
    let v: serde_json::Value = serde_json::from_str(&body).expect("请求体应为合法 JSON");
    assert_eq!(v["action"], "send_group_msg");
    assert_eq!(v["params"]["group_id"], 123);
    assert!(
        body.contains("你好"),
        "消息段应含文本：{body}"
    );
}

/// 撤回：动作与报文透传。
#[test]
fn delete_msg_sends_message_id() {
    let _g = setup();
    run("$N.撤回 42$");
    let (_url, body, _h) = one_post();
    let v: serde_json::Value = serde_json::from_str(&body).expect("请求体应为合法 JSON");
    assert_eq!(v["action"], "delete_msg");
    assert_eq!(v["params"]["message_id"], 42);
}

/// 空值参数按 0（等价旧 `d.int`）。
#[test]
fn blank_int_arg_falls_back_to_zero() {
    let _g = setup();
    run("$N.禁言 甲 乙 丙$");
    let (_url, body, _h) = one_post();
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["action"], "set_group_ban");
    assert_eq!(v["params"]["group_id"], 0);
    assert_eq!(v["params"]["user_id"], 0);
    assert_eq!(v["params"]["duration"], 0);
}

/// 无密钥时不发送 Authorization 头。
#[test]
fn empty_secret_omits_authorization() {
    let _g = setup();
    stub_config("");
    run("$N.群列表$");
    let (_url, _body, header) = one_post();
    assert!(
        !header.contains("Authorization"),
        "无密钥不应带 Authorization: {header}"
    );
    assert_eq!(_url, "http://127.0.0.1:3000/get_group_list");
}

/// 合并转发：`构造聊天记录` → `发送聊天记录` 读取同一批节点。
#[test]
fn forward_nodes_round_trip() {
    let _g = setup();
    run("甲:$N.构造聊天记录 张三 内容一$\n乙:$N.构造聊天记录 李四 内容二$\n$N.发送聊天记录 123 100 %甲% %乙%$");
    let (_url, body, _h) = one_post();
    let v: serde_json::Value = serde_json::from_str(&body).expect("请求体应为合法 JSON");
    assert_eq!(v["action"], "send_forward_msg");
    assert_eq!(v["params"]["group_id"], 123);
    let msgs = v["params"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("messages 应为数组：{body}"));
    assert_eq!(msgs.len(), 2, "应含两个节点：{body}");
    assert_eq!(msgs[0]["type"], "node");
    assert_eq!(msgs[0]["name"], "张三");
    assert_eq!(msgs[0]["content"], "内容一");
    assert_eq!(msgs[0]["time"], 100);
    assert_eq!(msgs[1]["name"], "李四");
}

/// 对象数据（成员）：`设置接口` 覆盖后，动作打到新基址并用新密钥。
#[test]
fn set_endpoint_overrides_member() {
    let _g = setup();
    run("$N.设置接口 http://other:9000 NEWSEC$\n$N.群列表$");
    let (url, _body, header) = one_post();
    assert_eq!(url, "http://other:9000/get_group_list", "应使用覆盖后的接口基址");
    let h: serde_json::Value = serde_json::from_str(&header).expect("请求头应为合法 JSON");
    assert_eq!(h["Authorization"], "Bearer NEWSEC", "应使用覆盖后的密钥");
}

/// 库内全部只用引擎内置函数：不得引用任何 `NapCat*` 插件原语。
#[test]
fn lib_uses_no_napcat_primitive() {
    let text = ASSETS
        .get_file("lib/机器人.n")
        .and_then(|f| f.contents_utf8())
        .expect("缺少内嵌 assets/lib/机器人.n");
    for p in [
        "$NapCat动作",
        "$NapCat节点存",
        "$NapCat节点取",
        "$NapCat节点清空",
    ] {
        assert!(!text.contains(p), "不应再引用已删原语 `{}`", p);
    }
    assert!(text.contains("$访问POST "), "应使用内置 `$访问POST$`");
    assert!(text.contains("$读配置 "), "应使用内置 `$读配置$`");
}
