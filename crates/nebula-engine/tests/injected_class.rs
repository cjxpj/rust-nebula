//! 插件注入原生类：插件登记「类名 -> 方法表」后，任何词库无需 `$引入` 即可
//! `$机:$new <类名>$` 后 `$机.方法 参数$` 调用；词库 / 库自定义的同名类优先。
//!
//! 单独一个测试文件（进程级隔离）：注入类注册是进程全局状态，用例串行以免互相清理。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nebula_engine::imports;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{dic_run, EngineError, NebulaDic, Value};

/// 测试串行锁：注入类注册表是进程全局状态，两个用例都注册 / 清理，须串行。
static TEST_SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 一个返回固定前缀 + 首参的原生方法。
fn echo_method(prefix: &'static str) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| -> Result<Value, EngineError> {
        Ok(Value::Str(format!("{}{}", prefix, d.inputs.string(1))))
    }) as NasFunc
}

/// 注入原生类后，`$new <类名>$` + `$obj.方法$` 可调用到原生方法（无需任何 `$引入`）。
#[test]
fn injected_class_method_callable_without_import() {
    let _g = serial();
    nebula_engine::init();

    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert("打招呼".to_string(), echo_method("你好,"));
    imports::register_injected_class("注入测试类", methods);

    let d = NebulaDic::from_text("t.n", "\n[f]main\n机:$new 注入测试类$\n$机.打招呼 世界$\n");
    assert_eq!(dic_run(&d, "main"), "你好,世界");

    imports::clear_injected_classes();
}

/// 同名时词库自身定义的类**优先**于注入类（注入类只做兜底）。
#[test]
fn dic_own_class_wins_over_injected() {
    let _g = serial();
    nebula_engine::init();

    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert("打招呼".to_string(), echo_method("注入:"));
    imports::register_injected_class("注入冲突类", methods);

    let d = NebulaDic::from_text(
        "t.n",
        "\n[函数:注入冲突类]打招呼(参数1)\n本地=%参数1%\n\n[f]main\n机:$new 注入冲突类$\n$机.打招呼 世界$\n",
    );
    assert_eq!(dic_run(&d, "main"), "本地=世界");

    imports::clear_injected_classes();
}

/// 注入类不阻塞编译缓存序列化：产物可序列化，反序列化时按注册表重建其方法。
#[test]
fn injected_class_survives_build_value_roundtrip() {
    let _g = serial();
    nebula_engine::init();

    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert("打招呼".to_string(), echo_method("持久,"));
    imports::register_injected_class("注入缓存类", methods);

    let d = NebulaDic::from_text("t.n", "\n[f]main\n机:$new 注入缓存类$\n$机.打招呼 世界$\n");
    let bytes = imports::marshal_build_value(&d.data).expect("注入类应豁免、产物可序列化");
    let back = imports::unmarshal_build_value(&bytes).expect("反序列化失败");
    let cls = back.class.get("注入缓存类").expect("注入类应被重建");
    assert!(cls.fn_map.contains_key("打招呼"), "重建后应保留注入方法");

    imports::clear_injected_classes();
}
