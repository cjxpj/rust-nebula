use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{EngineError, Value};

/// 读词库文件并列出其全局函数（函数 / 公开函数）：[{"name":…,"rule":…}]。
fn list_funcs(path: &str) -> String {
    if path.trim().is_empty() {
        return "[]".to_string();
    }
    let Ok(dic) = nebula_engine::runner::NebulaDic::from_file(path) else {
        return "[]".to_string();
    };
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for cat in ["函数", "公开函数"] {
        let Some(list) = dic.data.dic_funcs.get(cat) else {
            continue;
        };
        for it in list {
            if nebula_engine::model::is_reserved_trigger(&it.trigger) {
                continue;
            }
            let name = match it.trigger.rfind("->") {
                Some(i) => it.trigger[..i].to_string(),
                None => it.trigger.clone(),
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({ "name": name, "rule": it.param_rule }));
        }
    }
    serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string())
}

/// 注册注入类 词库函数（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            Ok(Value::Str(list_funcs(&d.inputs.string(1))))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("词库函数", methods);
}
