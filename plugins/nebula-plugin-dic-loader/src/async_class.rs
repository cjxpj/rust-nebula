//! 插件注入的原生类 `异步`（通用后台执行原语）。
//!
//! 由库加载器在启动时经 [`nebula_engine::imports::register_injected_class`] 登记到
//! 「插件注入原生类」注册表，**任何词库无需 `$引入`** 即可：
//! ```text
//! 执:$new 异步$
//! 忽:$执.执行 <词库文件> <触发词> [全局变量JSON]$
//! ```
//!
//! 语义：在**后台线程**执行一个词库文件的指定触发词（不阻塞当前调用），可注入一组全局变量
//! （JSON 对象，值按字符串写入）；供库做异步回复 / 延迟回调（原引擎内置 `异步执行` 迁入此处）。
//!
//! **入参约定**：类方法的原生 `fn_map` 收到的是 `[方法名, 参数1, 参数2, …]`
//! （见 `interp::run_class_method`），故 `d.inputs.string(1)` 即第一个方法参数 ——
//! 与原全局内置函数的入参下标完全相同。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{EngineError, Value};

/// 以触发词 `trigger` 执行词库文件 `path`，注入全局变量 `vars`，返回输出文本。
fn run_dic(path: &str, trigger: &str, vars: &[(&str, String)]) -> Result<String, String> {
    if path.trim().is_empty() {
        return Ok(String::new());
    }
    nebula_engine::init();
    let dic = nebula_engine::runner::NebulaDic::from_file(path).map_err(|e| e.to_string())?;
    for (k, v) in vars {
        dic.val.root().set(k, Value::Str(v.clone()));
    }
    Ok(nebula_engine::runner::dic_run(&dic, trigger))
}

/// 后台线程执行一个词库文件（不阻塞当前调用），可带一组全局变量（JSON 对象）。
fn spawn_dic(path: String, trigger: String, vars: String) {
    std::thread::spawn(move || {
        let mut pairs: Vec<(String, String)> = Vec::new();
        if let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(&vars) {
            for (k, v) in m {
                pairs.push((
                    k,
                    match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    },
                ));
            }
        }
        let refs: Vec<(&str, String)> =
            pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let _ = run_dic(&path, &trigger, &refs);
    });
}

/// 注册注入类 `异步`（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 执行 <词库文件> <触发词> [全局变量JSON]：后台线程执行（不阻塞当前调用）。
    methods.insert(
        "执行".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            spawn_dic(d.inputs.string(1), d.inputs.string(2), d.inputs.string(3));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("异步", methods);
}
