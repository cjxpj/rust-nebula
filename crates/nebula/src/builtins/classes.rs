//! 词库库使用的原生注入类：机器人 / 异步 / 事件 / 词库函数。

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::EngineError;
use crate::imports::register_injected_class;
use crate::inputs::DicInputs;
use crate::model::NasFunc;
use crate::runner::{call_func, dic_run, NebulaDic};
use crate::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use crate::value::Value;

/// 以触发词 trigger 执行词库文件 path，注入全局变量 vars，返回输出文本。
fn run_dic(path: &str, trigger: &str, vars: &[(&str, String)]) -> Result<String, String> {
    if path.trim().is_empty() {
        return Ok(String::new());
    }
    let dic = NebulaDic::from_file(path).map_err(|e| e.to_string())?;
    for (k, v) in vars {
        dic.val.root().set(k, Value::Str(v.clone()));
    }
    Ok(dic_run(&dic, trigger))
}

fn method(
    f: impl Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync + 'static,
) -> NasFunc {
    Arc::new(f)
}

/// 监听器输出 → 事件结果：空输出视为成功；非 JSON 文本放进 raw。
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
    let dic = NebulaDic::from_file(path).ok()?;
    let raw = data.to_string();
    dic.val.root().set("事件名", Value::Str(event.to_string()));
    dic.val.root().set("事件数据", Value::Str(raw.clone()));
    dic.val
        .root()
        .set("接口类型", Value::Str(event.to_string()));
    dic.val.root().set("接口数据", Value::Str(raw));
    let has_func = dic
        .data
        .dic_funcs
        .values()
        .flatten()
        .any(|e| e.trigger == trigger && !e.auto_import);
    let out = if has_func {
        call_func(&dic, trigger, &[])
    } else {
        dic_run(&dic, trigger)
    };
    listener_value(&out)
}

fn register_bot() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "注册".to_string(),
        method(|d| {
            let platform = d.inputs.string(1);
            let account = d.inputs.string(2);
            let running = d.inputs.bool(3);
            let admin = d.inputs.string(4);
            let reload: ReloadFn = {
                let admin = admin.clone();
                Arc::new(move |cfg: &serde_json::Value| {
                    run_dic(&admin, "重载", &[("配置", cfg.to_string())]).map(|_| ())
                })
            };
            let stop: StopFn = {
                let admin = admin.clone();
                Arc::new(move || {
                    let _ = run_dic(&admin, "停止", &[]);
                })
            };
            let sandbox: Option<SandboxFn> = if admin.trim().is_empty() {
                None
            } else {
                Some(Arc::new(move |data: &serde_json::Value| {
                    let out = run_dic(&admin, "沙箱", &[("数据", data.to_string())])?;
                    serde_json::from_str::<serde_json::Value>(out.trim())
                        .map_err(|e| format!("沙箱输出不是合法 JSON：{}", e))
                }))
            };
            runtime_bus::register_bot(&platform, &account, running, reload, stop, sandbox);
            Ok(Value::Str(String::new()))
        }),
    );

    methods.insert(
        "状态".to_string(),
        method(|d| {
            runtime_bus::set_bot_status(
                &d.inputs.string(1),
                &d.inputs.string(2),
                d.inputs.bool(3),
                &d.inputs.string(4),
                &d.inputs.string(5),
                &d.inputs.string(6),
            );
            Ok(Value::Str(String::new()))
        }),
    );

    methods.insert(
        "移除".to_string(),
        method(|d| {
            let _ = runtime_bus::remove_bot(&d.inputs.string(1), &d.inputs.string(2));
            Ok(Value::Str(String::new()))
        }),
    );

    register_injected_class("机器人", methods);
}

fn register_async() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert(
        "执行".to_string(),
        method(|d| {
            crate::builtins::bot::spawn_dic_file(
                d.inputs.string(1),
                d.inputs.string(2),
                d.inputs.get_cloned(3),
            )
        }),
    );
    methods.insert("等待".to_string(), method(wait_async_tasks));
    register_injected_class("异步", methods);
}

/// 把参数解析成任务句柄：单个句柄、JSON 数组，或逗号 / 空白分隔的句柄文本。
fn task_handles(value: &Value) -> Result<Vec<(String, Arc<crate::task::TaskHandle>)>, EngineError> {
    let texts: Vec<String> = match value {
        Value::List(items) => items
            .iter()
            .map(|v| match v {
                Value::Str(s) => s.clone(),
                Value::Task(h) => h.display(),
                other => crate::util::any_to_string(other),
            })
            .collect(),
        other => split_task_text(&crate::util::any_to_string(other)),
    };
    texts
        .into_iter()
        .map(|text| {
            let task = crate::task::lookup(&text).ok_or_else(|| {
                let shown = if text.is_empty() {
                    "空".to_string()
                } else {
                    text.clone()
                };
                EngineError::new(format!("需要任务句柄（形如 任务#1），实际为：{}", shown))
            })?;
            Ok((task.display(), task))
        })
        .collect()
}

/// 拆分句柄文本：JSON 数组、逗号 / 空白分隔，空文本得到空列表。
fn split_task_text(text: &str) -> Vec<String> {
    let t = text.trim();
    if t.is_empty() {
        return Vec::new();
    }
    if t.starts_with('[') {
        if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(t) {
            return items
                .iter()
                .map(|v| match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
        }
    }
    t.split(|c: char| c == ',' || c == '，' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// 等待一批任务：按顺序等全部结束，返回 `[{任务,状态,输出,错误}]`；
/// 单个任务失败不中断整批，超时（整批共用一个预算）返回可 try 的错误。
fn wait_async_tasks(d: &mut DicInputs) -> Result<Value, EngineError> {
    let tasks = task_handles(&d.inputs.get_cloned(1))?;
    let timeout_ms = crate::builtins::task::timeout_arg(d, 2)
        .map_err(|e| EngineError::new(e.message))?;
    let deadline = timeout_ms
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    let mut out = Vec::with_capacity(tasks.len());
    for (text, task) in tasks {
        let remaining = match deadline {
            Some(dl) => {
                let now = std::time::Instant::now();
                if now >= dl {
                    return Err(timeout_error(timeout_ms));
                }
                Some((dl - now).as_millis().max(1) as u64)
            }
            None => None,
        };
        // 超时后任务仍在运行 → 整批超时；失败 / 取消只记录在结果对象里。
        if task.wait(remaining).is_err() && task.status() == crate::task::RUNNING {
            return Err(timeout_error(timeout_ms));
        }
        out.push(serde_json::json!({
            "任务": text,
            "状态": task.status_name(),
            "输出": task.output(),
            "错误": task.error(),
        }));
    }
    Ok(Value::Str(
        serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// 批量等待超时的统一错误文本（与单个 `$等待任务$` 一致）。
fn timeout_error(timeout_ms: Option<u64>) -> EngineError {
    EngineError::new(format!(
        "超时：任务等待超过 {} ms",
        timeout_ms.unwrap_or(0)
    ))
}

fn register_event() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "监听".to_string(),
        method(|d| {
            let event = d.inputs.string(1);
            if let Value::Ptr(p) = d.inputs.get_cloned(2) {
                let name = event.clone();
                let listener: runtime_bus::EventListener = Arc::new(move |data| {
                    listener_value(&crate::runner::ptr_run_event(&p, &name, data))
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
            let listener: runtime_bus::EventListener =
                Arc::new(move |data| run_listener(&path, &trigger, &listener_event, data));
            runtime_bus::on(&event, listener);
            Ok(Value::Str(String::new()))
        }),
    );

    methods.insert(
        "发送".to_string(),
        method(|d| {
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
                outs.first().map(|v| v.to_string()).unwrap_or_default(),
            ))
        }),
    );

    methods.insert(
        "取消".to_string(),
        method(|d| {
            runtime_bus::off(&d.inputs.string(1));
            Ok(Value::Str(String::new()))
        }),
    );

    register_injected_class("事件", methods);
}

/// 读词库文件并列出其全局函数（函数 / 公开函数）：[{"name":…,"rule":…}]。
fn list_funcs(path: &str) -> String {
    if path.trim().is_empty() {
        return "[]".to_string();
    }
    let Ok(dic) = NebulaDic::from_file(path) else {
        return "[]".to_string();
    };
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for cat in ["函数", "公开函数"] {
        let Some(list) = dic.data.dic_funcs.get(cat) else {
            continue;
        };
        for it in list {
            if crate::model::is_reserved_trigger(&it.trigger) {
                continue;
            }
            let name = it.trigger.clone();
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({ "name": name, "rule": it.param_rule }));
        }
    }
    serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string())
}

fn register_func_class() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();
    methods.insert(
        "列表".to_string(),
        method(|d| Ok(Value::Str(list_funcs(&d.inputs.string(1))))),
    );
    register_injected_class("词库函数", methods);
}

/// 注册全部词库注入类（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    register_bot();
    register_async();
    register_event();
    register_func_class();
}
