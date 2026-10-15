//! QQ 官方词库类（`assets/lib/机器人.n`，类 `QQ官方`）单元测试。
//!
//! QQ 官方侧零原语：运行期数据经引擎「插件变量通道」读取（`$插件变量 <键> [参数…]$`），
//! HTTP 走引擎内置 `$访问$` / `$访问POST$`。这里桩掉内置函数 `插件变量` 与
//! `访问` / `访问POST`，断言令牌下发、URL、请求头与报文。

use std::sync::Mutex;

use nebula_engine::imports::register_plugin_lib;
use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

use nebula_plugin_bot_qq::assets::ASSETS;

const APPID: &str = "APP";
const TOKEN: &str = "TOK";
/// 业务成功响应。
const OK: &str = r#"{"code":0}"#;

/// `$访问POST$` 记录的 `(url, body, header)`。
static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
/// `$访问$`（GET）记录的 `(url, header)`。
static GETS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

/// 桩掉「插件变量通道」：返回词库所需的最小运行期数据。
fn stub_values() {
    nebula_engine::funcs::register("插件变量", 0, true, |d: &mut DicInputs| {
        let v = match d.inputs.string(1).as_str() {
            "qq.令牌" => TOKEN,
            "qq.序列" => "1",
            "qq.已启用" => "true",
            "qq.账号列表" => "[]",
            "qq.时间" => "T",
            "qq.沙箱" => "false",
            "qq.沙箱图" => "false",
            "qq.上下文" => "{}",
            "qq.事件ID" => "ev1",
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
    stub_values();
    nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
        POSTS.lock().unwrap().push((
            d.inputs.string(1),
            d.inputs.string(2),
            d.inputs.string(3),
        ));
        Ok(Value::Str(OK.to_string()))
    });
    nebula_engine::funcs::register("访问", 2, false, |d: &mut DicInputs| {
        GETS.lock()
            .unwrap()
            .push((d.inputs.string(1), d.inputs.string(2)));
        Ok(Value::Str(OK.to_string()))
    });
    POSTS.lock().unwrap().clear();
    GETS.lock().unwrap().clear();
    guard
}

fn run(body: &str) -> String {
    let q = format!("\nMain\nQ:$new QQ官方$\n{}\n", body);
    dic_run(&NebulaDic::from_text("t.n", &q), "Main")
}

fn take_posts() -> Vec<(String, String, String)> {
    std::mem::take(&mut *POSTS.lock().unwrap())
}

/// 群单发：令牌经「插件变量通道」下发，POST 到群消息接口，请求头 `Authorization: QQBot <令牌>`。
#[test]
fn group_send_uses_token_and_qqbot_header() {
    let _g = setup();
    let out = run(&format!("$Q.群单发 {} G 你好$", APPID));
    assert_eq!(out, "发送成功", "群单发应返回解析后的状态，实际: {out}");

    let posts = take_posts();
    assert_eq!(posts.len(), 1, "应恰好一次 POST：{posts:?}");
    let (url, _body, header) = &posts[0];
    assert_eq!(
        url,
        "https://api.sgroup.qq.com/v2/groups/G/messages",
        "群消息接口 URL 不符，实际: {url}"
    );
    let h: serde_json::Value = serde_json::from_str(header).expect("请求头应为合法 JSON");
    assert_eq!(
        h["Authorization"], "QQBot TOK",
        "Authorization 头应为 `QQBot <令牌>`，实际: {header}"
    );
}

/// 对象数据（成员）：`设置基址` 覆盖后，请求打到新基址。
#[test]
fn set_base_overrides_member() {
    let _g = setup();
    run("$Q.设置基址 https://sandbox.example$\n$Q.踢 G M$");
    let posts = take_posts();
    assert_eq!(posts.len(), 1, "应恰好一次 POST：{posts:?}");
    assert_eq!(
        posts[0].0, "https://sandbox.example/v2/groups/G/batch_remove_members",
        "应使用覆盖后的接口基址"
    );
}

/// 踢：POST 到群批量移除成员接口，报文含成员与是否拉黑。
#[test]
fn kick_posts_batch_remove_members() {
    let _g = setup();
    run("$Q.踢 G M$");

    let posts = take_posts();
    assert_eq!(posts.len(), 1, "应恰好一次 POST：{posts:?}");
    let (url, body, header) = &posts[0];
    assert_eq!(
        url,
        "https://api.sgroup.qq.com/v2/groups/G/batch_remove_members",
        "踢人接口 URL 不符，实际: {url}"
    );
    let h: serde_json::Value = serde_json::from_str(header).expect("请求头应为合法 JSON");
    assert_eq!(
        h["Authorization"], "QQBot TOK",
        "Authorization 头不符，实际: {header}"
    );
    let v: serde_json::Value = serde_json::from_str(body).expect("请求体应为合法 JSON");
    assert_eq!(
        v["member_openids"][0], "M",
        "踢人报文应含成员 OpenID，实际: {body}"
    );
    assert_eq!(
        v["add_to_member_blacklist"], false,
        "踢人报文不应拉黑，实际: {body}"
    );
}
