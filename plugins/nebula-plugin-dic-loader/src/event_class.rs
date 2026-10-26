use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::runtime_bus;
use nebula_engine::{EngineError, Value};

/// 监听器输出 → 事件结果：输出为空视为成功；非 JSON 文本放进 raw。
fn listener_value(out: &str) -> Option<serde_json::Value> {
    let out = out.trim();
    if out.is_empty() {
        return Some(serde_json::json!({ "status": "ok" }));
    }
    match serde_json::from_str::<serde_json::Value>(out) {
        Ok(v) => Some(v),
        Err(_) => Some(serde_json::json!({ "status": "ok", "raw": out })),
    }
}

/// 执行一次事件监听：加载目标词库并运行函数 / 触发词，输出 JSON 即事件结果。
fn run_listener(
    path: &str,
    trigger: &str,
    event: &str,
    data: &serde_json::Value,
) -> Option<serde_json::Value> {
    let dic = nebula_engine::runner::NebulaDic::from_file(path).ok()?;
    let raw = data.to_string();
    dic.val.root().set("事件名", Value::Str(event.to_string()));
    dic.val.root().set("事件数据", Value::Str(raw.clone()));
    dic.val.root().set("接口类型", Value::Str(event.to_string()));
    dic.val.root().set("接口数据", Value::Str(raw));
    let has_func = dic
        .data
        .dic_funcs
        .values()
        .flatten()
        .any(|e| e.trigger == trigger && !e.auto_import);
    let out = if has_func {
        nebula_engine::runner::call_func(&dic, trigger, &[])
    } else {
        nebula_engine::dic_run(&dic, trigger)
    };
    listener_value(&out)
}

/// 注册注入类 事件（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "监听".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let event = d.inputs.string(1);
            if let Value::Ptr(p) = d.inputs.get_cloned(2) {
                let name = event.clone();
                let listener: runtime_bus::EventListener = Arc::new(move |data| {
                    listener_value(&nebula_engine::runner::ptr_run_event(&p, &name, data))
                });
                runtime_bus::on(&event, listener);
                return Ok(Value::Str(String::new()));
            }
            let path = d.inputs.string(2);
            let trigger = {
                let t = d.inputs.string(3);
                if t.trim().is_empty() {
                    "事件".to_string()
                } else {
                    t
                }
            };
            let listener_event = event.clone();
            let listener: runtime_bus::EventListener = Arc::new(move |data| {
                run_listener(&path, &trigger, &listener_event, data)
            });
            runtime_bus::on(&event, listener);
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    methods.insert(
        "发送".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let event = d.inputs.string(1);
            let raw = d.inputs.string(2);
            let data = if raw.trim().is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_str::<serde_json::Value>(&raw)
                    .unwrap_or(serde_json::Value::String(raw))
            };
            let outs = runtime_bus::emit(&event, &data);
            runtime_bus::broadcast(&event, &data);
            Ok(Value::Str(
                outs.first()
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ))
        }) as NasFunc,
    );

    methods.insert(
        "取消".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            runtime_bus::off(&d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("事件", methods);
}
