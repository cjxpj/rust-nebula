//! 云工具词库类（`assets/lib/云工具.n`，类 `云工具`）单元测试。
//!
//! cloudtool 侧不占用全局函数名：连接状态 / 账号 / 云函数列表经引擎「插件变量」通道暴露，
//! 词库侧由本类封装。这里桩掉 `插件变量`，断言键与返回值。

use std::sync::Mutex;

use nebula_engine::inputs::DicInputs;
use nebula_engine::{dic_run, init, NebulaDic, Value};

/// 被测试的类库源码（自包含，无外部引入）。
const LIB: &str = include_str!("../assets/lib/云工具.n");

/// `插件变量` 记录的键。
static KEYS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 测试串行锁：桩函数与记录都是进程级的。
static SERIAL: Mutex<()> = Mutex::new(());

fn setup() -> std::sync::MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    init();
    nebula_engine::funcs::register("插件变量", 0, true, |d: &mut DicInputs| {
        let key = d.inputs.string(1);
        let v = match key.as_str() {
            "cloudtool.已连接" => "true",
            "cloudtool.账号" => "u1",
            "cloudtool.函数列表" => r#"["a","b"]"#,
            _ => "",
        };
        KEYS.lock().unwrap().push(key);
        Ok(Value::Str(v.to_string()))
    });
    KEYS.lock().unwrap().clear();
    guard
}

fn run(body: &str) -> String {
    let src = format!("{LIB}\nMain\n{body}\n");
    dic_run(&NebulaDic::from_text("t.n", &src), "Main")
}

/// 三个方法各自转发到对应的「插件变量」键。
#[test]
fn methods_forward_to_value_channel() {
    let _g = setup();
    let out = run("云:$new 云工具$\n$云.已连接$\n$云.账号$\n$云.函数列表$");
    assert!(out.contains("true"), "已连接应返回 true: {out}");
    assert!(out.contains("u1"), "账号应为 u1: {out}");
    assert!(
        out.contains(r#"["a","b"]"#),
        "函数列表应为 JSON 数组: {out}"
    );
    assert_eq!(
        std::mem::take(&mut *KEYS.lock().unwrap()),
        vec![
            "cloudtool.已连接".to_string(),
            "cloudtool.账号".to_string(),
            "cloudtool.函数列表".to_string()
        ]
    );
}

/// 类库只经「插件变量」通道取数，不自建全局函数。
#[test]
fn lib_uses_value_channel_only() {
    assert!(LIB.contains("$插件变量 cloudtool."), "应经插件变量通道");
    for line in LIB.lines() {
        let t = line.trim();
        assert!(!t.starts_with("[函数="), "不应存在扁平全局函数定义：{}", t);
    }
}
