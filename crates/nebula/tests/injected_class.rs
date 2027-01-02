use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nebula::runtime::dict::imports;
use nebula::runtime::core::inputs::DicInputs;
use nebula::runtime::core::model::NasFunc;
use nebula::{dic_run, EngineError, NebulaDic, Value};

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

fn scoped_class(name: &str, method: &str, prefix: &'static str) -> HashMap<String, HashMap<String, NasFunc>> {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert(method.to_string(), echo_method(prefix));
    let mut classes: HashMap<String, HashMap<String, NasFunc>> = HashMap::new();
    classes.insert(name.to_string(), methods);
    classes
}

/// 会话作用域注入类：`变量:new $类名$` + `$obj.方法$` 可调用到原生方法（无需任何 `$引入`）。
#[test]
fn injected_class_method_callable_without_import() {
    let _g = serial();
    nebula::init();

    let classes = Arc::new(scoped_class("注入测试类", "打招呼", "你好,"));
    let out = imports::with_scoped_classes(classes, || {
        let d = NebulaDic::from_text("t.n", "\n[f]main\n机:new $注入测试类$\n$机.打招呼 世界$\n");
        dic_run(&d, "main")
    });
    assert_eq!(out, "你好,世界");
}

/// 同名时词库自身定义的类优先于注入类（注入类只做兜底）。
#[test]
fn dic_own_class_wins_over_injected() {
    let _g = serial();
    nebula::init();

    let classes = Arc::new(scoped_class("注入冲突类", "打招呼", "注入:"));
    let out = imports::with_scoped_classes(classes, || {
        let d = NebulaDic::from_text(
            "t.n",
            "\n[函数:注入冲突类]打招呼 参数1\n本地=%参数1%\n\n[f]main\n机:new $注入冲突类$\n$机.打招呼 世界$\n",
        );
        dic_run(&d, "main")
    });
    assert_eq!(out, "本地=世界");
}

/// 注入类不阻塞编译缓存序列化：产物可序列化，反序列化时按作用域类表重建其方法。
#[test]
fn injected_class_survives_build_value_roundtrip() {
    let _g = serial();
    nebula::init();

    let classes = Arc::new(scoped_class("注入缓存类", "打招呼", "持久,"));
    let has_method = imports::with_scoped_classes(classes, || {
        let d = NebulaDic::from_text("t.n", "\n[f]main\n机:new $注入缓存类$\n$机.打招呼 世界$\n");
        let bytes = imports::marshal_build_value(&d.data).expect("注入类应豁免、产物可序列化");
        let back = imports::unmarshal_build_value(&bytes).expect("反序列化失败");
        back.class
            .get("注入缓存类")
            .is_some_and(|cls| cls.fn_map.contains_key("打招呼"))
    });
    assert!(has_method, "重建后应保留注入方法");
}
