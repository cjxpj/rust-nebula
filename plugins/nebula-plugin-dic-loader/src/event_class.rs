//! 插件注入的原生类 `事件`（游戏引擎式事件监听）。
//!
//! 由库加载器在启动时经 [`nebula_engine::imports::register_injected_class`] 登记，
//! **任何词库无需 `$引入`** 即可：
//! ```text
//! 事:$new 事件$
//! 忽:$事.监听 机器人.配置保存 %库目录%/main.n 重载$
//! 忽:$事.监听 机器人.沙箱 %指%$        // 也可传语言级指针（`指:$指针 <词库文件> <函数>`）
//! 忽:$事.发送 机器人.配置保存 {"账号":"QQ1"}$
//! 忽:$事.取消 机器人.配置保存$
//! ```
//!
//! 方法语义（对齐游戏引擎的事件系统 `on` / `emit` / `off`）：
//!   - `监听 <事件名> <词库文件> <触发词>` 或 `监听 <事件名> <指针>`：订阅事件；事件触发时
//!     执行目标词库文件的函数（无同名函数时按触发词执行），并注入 `%事件名%` / `%事件数据%`；
//!   - `发送 <事件名> [数据]`：发布事件，同步执行监听器并返回其输出（无监听器为空串）；
//!     同时广播给在线控制面板，前端可用 `onPush` 监听；
//!   - `取消 <事件名>`：移除该事件的全部监听器。
//!
//! **入参约定**：类方法的原生 `fn_map` 收到 `[方法名, 参数1, 参数2, …]`，
//! 故 `d.inputs.string(1)` 即第一个方法参数。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::runtime_bus;
use nebula_engine::{EngineError, Value};

/// 监听器输出 → 事件结果：输出为空视为成功；非 JSON 文本放进 `raw`。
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
    // 面板 API 旧变量兼容（原 `监听:` 静态注册注入的同名变量）。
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

/// 注册注入类 `事件`（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 监听 <事件名> <指针>
    // 监听 <事件名> <词库文件> <触发词>
    methods.insert(
        "监听".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let event = d.inputs.string(1);
            // 第二种参数支持语言级指针：`$事.监听 事件 %指%$`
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

    // 发送 <事件名> [数据]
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
            // 面板监听：把事件同步广播给在线控制面板（前端 `onPush` 可收到）。
            runtime_bus::broadcast(&event, &data);
            Ok(Value::Str(
                outs.first()
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ))
        }) as NasFunc,
    );

    // 取消 <事件名>
    methods.insert(
        "取消".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            runtime_bus::off(&d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("事件", methods);
}
