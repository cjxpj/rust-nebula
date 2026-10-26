use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{EngineError, Value};

/// 以触发词 trigger 执行词库文件 path，注入全局变量 vars，返回输出文本。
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

/// 注册注入类 异步（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "执行".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            spawn_dic(d.inputs.string(1), d.inputs.string(2), d.inputs.string(3));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("异步", methods);
}
