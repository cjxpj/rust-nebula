//! 云湖词库类（`assets/lib/云湖.n`，类 `云湖`）单元测试。
//!
//! 库里**不使用插件自建原语**：全部走引擎内置函数（`$访问POST$` / `$读配置$` / JSON 系列）。
//! 这里桩掉这两个内置函数，断言：密钥来自配置、URL 形态与请求报文正确、接口响应原样返回。

use std::sync::Mutex;

use nebula_engine::imports::register_plugin_lib;
use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

use nebula_plugin_bot_yunhu::assets::ASSETS;

/// 桩：配置里的密钥。
const SECRET: &str = "SECRET123";
/// 桩：`$访问POST$` 的固定响应体。
const STUB_RESP: &str = r#"{"code":0,"msg":"ok"}"#;
/// 期望的接口地址。
const API: &str = "https://chat-go.jwzhd.com/open-apis/v1/bot/send";

/// 桩记录的 `(url, 请求体)`。
static POSTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// 桩记录的 `$读配置$` 调用 `(文件, 节点)`。
static CONFIG_READS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// 测试串行锁：桩函数与记录都是进程级的，避免并行用例互相干扰。
static SERIAL: Mutex<()> = Mutex::new(());

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    assert!(
        register_plugin_lib("bot-yunhu", &ASSETS) >= 1,
        "云湖词库类未登记（缺少 assets/lib/云湖.n？）"
    );
    // 桩 `$读配置`：密钥取自配置文件
    nebula_engine::funcs::register("读配置", 3, false, |d: &mut DicInputs| {
        CONFIG_READS
            .lock()
            .unwrap()
            .push((d.string(1), d.string(2)));
        Ok(Value::Str(SECRET.to_string()))
    });
    // 桩 `$访问POST`：记录请求，返回固定响应
    nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
        POSTS.lock()
            .unwrap()
            .push((d.inputs.string(1), d.inputs.string(2)));
        Ok(Value::Str(STUB_RESP.to_string()))
    });
    POSTS.lock().unwrap().clear();
    CONFIG_READS.lock().unwrap().clear();
    guard
}

/// 执行一句词库（先建 `云湖` 实例），返回输出。
fn run(body: &str) -> String {
    let src = format!("\nMain\n云:$new 云湖$\n{}\n", body);
    dic_run(&NebulaDic::from_text("t.n", &src), "Main")
}

/// 断言「恰好一次带密钥的 `/bot/send` 调用」及其报文。
fn assert_send(recv_type: &str, recv_id: &str, text: &str) {
    let reads = std::mem::take(&mut *CONFIG_READS.lock().unwrap());
    assert_eq!(reads.len(), 1, "应读取一次配置：{reads:?}");
    assert_eq!(reads[0].1, "云湖.密钥", "应读取云湖密钥节点");

    let posts = std::mem::take(&mut *POSTS.lock().unwrap());
    assert_eq!(posts.len(), 1, "应恰好发起一次请求：{posts:?}");
    let (url, body) = &posts[0];
    assert_eq!(url, &format!("{}?token={}", API, SECRET), "URL 应带密钥");
    let v: serde_json::Value = serde_json::from_str(body).expect("请求体应为合法 JSON");
    assert_eq!(v["recvType"], recv_type);
    assert_eq!(v["recvId"], recv_id);
    assert_eq!(v["contentType"], "text");
    assert_eq!(v["content"]["text"], text);
}

#[test]
fn group_send_builds_expected_request() {
    let _g = setup();
    let out = run("$云.群单发 g200 你好$");
    assert_eq!(out, STUB_RESP, "应原样返回接口响应");
    assert_send("group", "g200", "你好");
}

#[test]
fn private_send_builds_expected_request() {
    let _g = setup();
    let out = run("$云.私聊 u100 hi$");
    assert_eq!(out, STUB_RESP, "应原样返回接口响应");
    assert_send("user", "u100", "hi");
}

/// 对象数据（成员）：`设置密钥` 覆盖后，请求 URL 用新密钥。
#[test]
fn set_secret_overrides_member() {
    let _g = setup();
    let out = run("$云.设置密钥 NEW$\n$云.群单发 g1 你好$");
    assert_eq!(out, STUB_RESP, "应原样返回接口响应");
    let reads = std::mem::take(&mut *CONFIG_READS.lock().unwrap());
    assert_eq!(reads.len(), 1, "构造时读一次配置：{reads:?}");
    let posts = std::mem::take(&mut *POSTS.lock().unwrap());
    assert_eq!(
        posts[0].0,
        format!("{}?token=NEW", API),
        "应使用覆盖后的密钥"
    );
}

#[test]
fn generic_send_passes_recv_type() {
    let _g = setup();
    let out = run("$云.发送 group g1 内容$");
    assert_eq!(out, STUB_RESP, "应原样返回接口响应");
    assert_send("group", "g1", "内容");
}

/// 库必须是**类实现**（`[函数:云湖=N]`），不得出现扁平全局函数定义 —— 避免与其它机器人插件同名冲突。
#[test]
fn lib_defines_class_methods_only() {
    let text = ASSETS
        .get_file("lib/云湖.n")
        .and_then(|f| f.contents_utf8())
        .expect("缺少内嵌 assets/lib/云湖.n");
    assert!(text.contains("[函数:云湖="), "应以类方法定义");
    for line in text.lines() {
        let t = line.trim();
        assert!(!t.starts_with("[函数="), "不应存在扁平全局函数定义：{}", t);
        assert!(
            !t.starts_with("[私有函数="),
            "不应存在扁平全局私有函数定义：{}",
            t
        );
    }
}

/// 库内只用引擎内置函数：不得引用插件自建原语。
#[test]
fn lib_uses_builtins_only() {
    let text = ASSETS
        .get_file("lib/云湖.n")
        .and_then(|f| f.contents_utf8())
        .expect("缺少内嵌 assets/lib/云湖.n");
    assert!(text.contains("$访问POST "), "应使用内置 `$访问POST$`");
    assert!(text.contains("$读配置 "), "应使用内置 `$读配置$`");
    assert!(
        !text.contains("$云湖请求 "),
        "不应再引用插件自建原语 `$云湖请求$`"
    );
}

/// 默认词库模板应使用类写法（`$new 云湖$` + `$云.方法 参数$`）。
#[test]
fn template_uses_class_form() {
    let text = ASSETS
        .get_file("dic/YunHuBot.n")
        .and_then(|f| f.contents_utf8())
        .expect("缺少内嵌 dic/YunHuBot.n");
    assert!(text.contains("$new 云湖$"), "模板应先建实例");
    assert!(text.contains("$云.群单发"), "模板应使用类方法调用");
}
