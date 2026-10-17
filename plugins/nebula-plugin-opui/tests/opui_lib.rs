//! 控制面板词库类（`assets/lib/控制面板.n`，类 `控制面板`）单元测试。
//!
//! opui 侧不再占用全局函数名：面板 / 穿透能力经引擎「插件变量」通道暴露，
//! 词库侧由本类封装。这里桩掉 `插件变量` 与 `读配置`，断言键、参数、成员与返回值。

use std::sync::Mutex;

use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

/// 被测试的类库源码（自包含，无外部引入）。
const LIB: &str = include_str!("../assets/lib/控制面板.n");

/// `插件变量` 记录的 `(键, 参数…)`。
static VALUES: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    nebula_engine::funcs::register("读配置", 3, false, |d: &mut DicInputs| {
        let v = match d.string(2).as_str() {
            "Ngrok.启用" => "true",
            "Ngrok.密钥" => "TK",
            "Ngrok.访问链接" => "d.example",
            "Ngrok.服务器" => "srv",
            _ => "",
        };
        Ok(Value::Str(v.to_string()))
    });
    nebula_engine::funcs::register("插件变量", 0, true, |d: &mut DicInputs| {
        let key = d.inputs.string(1);
        let args: Vec<String> = (2..=d.inputs.len()).map(|i| d.inputs.string(i)).collect();
        let v = match key.as_str() {
            "opui.核心服务器" => {
                if args.first().map(|s| s.is_empty()).unwrap_or(true) {
                    "http://127.0.0.1:8080/nebula"
                } else {
                    "http://127.0.0.1:8080/nebula?key=abc"
                }
            }
            "opui.设置Ngrok" => "https://pub.ngrok.io",
            _ => "",
        };
        VALUES.lock().unwrap().push((key, args));
        Ok(Value::Str(v.to_string()))
    });
    VALUES.lock().unwrap().clear();
    guard
}

fn run(body: &str) -> String {
    let src = format!("{LIB}\nMain\n{body}\n");
    dic_run(&NebulaDic::from_text("t.n", &src), "Main")
}

fn value_calls() -> Vec<(String, Vec<String>)> {
    std::mem::take(&mut *VALUES.lock().unwrap())
}

/// 构造时把 `[Ngrok]` 段读进成员（对象数据），方法转发到「插件变量」通道。
#[test]
fn ctor_loads_ngrok_members_and_methods_forward() {
    let _g = setup();
    let out =
        run("面板:$new 控制面板$\n域=[%面板.穿透域名%]\n启=[%面板.穿透启用%]\n$面板.核心服务器$");
    assert!(out.contains("域=[d.example]"), "成员应取自配置: {out}");
    assert!(out.contains("启=[true]"), "成员应取自配置: {out}");
    assert!(
        out.contains("http://127.0.0.1:8080/nebula"),
        "应返回核心服务器地址: {out}"
    );

    let calls = value_calls();
    let core = calls
        .iter()
        .find(|(k, _)| k == "opui.核心服务器")
        .expect("应调用 opui.核心服务器");
    assert!(core.1.is_empty(), "取地址不带参数: {:?}", core.1);
}

/// `设置核心服务器` 带参转发；`设置Ngrok` 转发 4 参、返回公网地址并刷新成员。
#[test]
fn set_core_and_ngrok_forward_with_args() {
    let _g = setup();
    let out = run(
        "面板:$new 控制面板$\n$面板.设置核心服务器 http://127.0.0.1:8080$\n地址:$面板.设置Ngrok true SEC d.ngrok.io wss://srv$\n域=[%面板.穿透域名%]\n%地址%",
    );
    assert!(
        out.contains("https://pub.ngrok.io"),
        "应返回公网地址: {out}"
    );
    assert!(out.contains("域=[d.ngrok.io]"), "设置后成员应刷新: {out}");

    let calls = value_calls();
    let core = calls
        .iter()
        .find(|(k, _)| k == "opui.核心服务器")
        .expect("应调用 opui.核心服务器");
    assert_eq!(core.1, vec!["http://127.0.0.1:8080".to_string()]);
    let ngrok = calls
        .iter()
        .find(|(k, _)| k == "opui.设置Ngrok")
        .expect("应调用 opui.设置Ngrok");
    assert_eq!(
        ngrok.1,
        vec![
            "true".to_string(),
            "SEC".to_string(),
            "d.ngrok.io".to_string(),
            "wss://srv".to_string()
        ]
    );
}

/// 类库不再引用被移除的全局函数（避免占用全局名冲突）。
#[test]
fn lib_no_longer_uses_removed_globals() {
    for p in ["$核心服务器 ", "$设置Ngrok ", "$核心服务器$", "$设置Ngrok$"] {
        assert!(!LIB.contains(p), "不应再引用已删全局函数 `{}`", p.trim());
    }
    assert!(LIB.contains("$插件变量 opui."), "应经插件变量通道");
}
