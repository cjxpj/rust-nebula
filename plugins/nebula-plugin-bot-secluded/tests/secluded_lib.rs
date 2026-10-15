//! Secluded 词库类（`assets/lib/Secluded.n`，类 `Secluded`）单元测试。
//!
//! Secluded 原生侧不注册业务函数：运行期数据（账号 / 图片 / 目录 / 启动群列表 / 纳秒 /
//! 请求 / 单向 / 日志 / 发文本）统一经引擎「插件变量通道」读取（`$插件变量 secluded.xxx …$`）。
//! 这里桩掉内置函数 `插件变量`，记录 `(键, 参数…)`，断言底层原语经通道被正确调用。

use std::sync::Mutex;

use nebula_engine::imports::register_plugin_lib;
use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

use nebula_plugin_bot_secluded::assets::ASSETS;

/// 「插件变量」提供者返回的账号。
const ACCOUNT: &str = "A1";

/// 每次 setup 清空的调用记录：`(键, 参数…)`。
static CALLS: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

/// 桩掉「插件变量通道」：记录 `(键, 参数…)` 并返回词库所需的最小运行期数据。
fn stub_values() {
    nebula_engine::funcs::register("插件变量", 0, true, |d: &mut DicInputs| {
        let key = d.inputs.string(1);
        let args: Vec<String> = (2..=d.inputs.len()).map(|i| d.inputs.string(i)).collect();
        let v = match key.as_str() {
            "secluded.账号" => ACCOUNT,
            "secluded.启动群列表" => "[]",
            "secluded.图片" => "[]",
            "secluded.请求" => "{}",
            _ => "",
        };
        CALLS.lock().unwrap().push((key, args));
        Ok(Value::Str(v.to_string()))
    });
}

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    assert!(
        register_plugin_lib("bot-secluded", &ASSETS) >= 1,
        "机器人词库类未登记（缺少 assets/lib/Secluded.n？）"
    );
    stub_values();
    CALLS.lock().unwrap().clear();
    guard
}

/// 造一个 `Main` 词库并执行：`群` 变量置为占位串 `<群>`，类实例 `se` 可用。
fn run(body: &str) -> String {
    let q = format!("\nMain\nse:$new Secluded$\n{}\n", body);
    dic_run(&NebulaDic::from_text("t.n", &q), "Main")
}

/// 取出某键的全部调用参数列表。
fn calls_of(key: &str) -> Vec<Vec<String>> {
    CALLS
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, a)| a.clone())
        .collect()
}

/// 群单发：账号经「插件变量通道」读取，发文本原语按 `group` 调用，参数为 `[group, 群, 文, 账号]`。
#[test]
fn group_send_calls_fa_wen_ben_with_group() {
    let _g = setup();
    let out = run("群:<群>\n$se.群单发 %群% 你好$");
    let _ = out;

    let calls = calls_of("secluded.发文本");
    assert_eq!(calls.len(), 1, "应恰好一次发文本调用，实际: {calls:?}");
    assert_eq!(
        calls[0],
        vec![
            "group".to_string(),
            "<群>".to_string(),
            "你好".to_string(),
            ACCOUNT.to_string(),
        ],
        "群单发参数不符，实际: {:?}",
        calls[0]
    );
    assert_eq!(
        calls_of("secluded.账号").len(),
        1,
        "群单发应经通道读取账号，实际记录: {:?}",
        CALLS.lock().unwrap()
    );
}

/// 对象数据（成员）：`设置账号` 固定发送账号后，不再读当前消息账号。
#[test]
fn set_account_pins_sender() {
    let _g = setup();
    run("$se.设置账号 FIXED$\n$se.群单发 123 你好$");
    let calls = calls_of("secluded.发文本");
    assert_eq!(calls.len(), 1, "应恰好一次发文本调用，实际: {calls:?}");
    assert_eq!(calls[0][3], "FIXED", "应使用固定的账号，实际: {:?}", calls[0]);
    assert!(
        calls_of("secluded.账号").is_empty(),
        "固定账号后不应再读通道账号，实际记录: {:?}",
        CALLS.lock().unwrap()
    );
}

/// 私聊：同上，发文本原语按 `friend` 调用。
#[test]
fn private_send_calls_fa_wen_ben_with_friend() {
    let _g = setup();
    run("群:<群>\n$se.私聊 %群% 你好$");

    let calls = calls_of("secluded.发文本");
    assert_eq!(calls.len(), 1, "应恰好一次发文本调用，实际: {calls:?}");
    assert_eq!(
        calls[0],
        vec![
            "friend".to_string(),
            "<群>".to_string(),
            "你好".to_string(),
            ACCOUNT.to_string(),
        ],
        "私聊参数不符，实际: {:?}",
        calls[0]
    );
}

/// 词库资产只经「插件变量通道」取数：不再出现旧原语 `$Secluded`，且确实使用 `插件变量 secluded.`。
#[test]
fn lib_uses_only_plugin_value_channel() {
    let _g = setup();
    let src = std::str::from_utf8(
        ASSETS
            .get_file("lib/Secluded.n")
            .expect("缺少 assets/lib/Secluded.n")
            .contents(),
    )
    .expect("Secluded.n 应为 UTF-8");
    assert!(!src.contains("$Secluded"), "词库仍含旧原语 `$Secluded`");
    assert!(src.contains("插件变量 secluded."), "词库未使用插件变量通道");
}
