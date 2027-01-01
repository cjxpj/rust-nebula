//! 词库库使用的原生注入类：机器人 / 事件 / 词库函数。

use std::collections::HashMap;
use std::sync::Arc;

use crate::base::error::EngineError;
use crate::runtime::dict::imports::register_injected_class;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::NasFunc;
use crate::runtime::dict::runner::{call_func, dic_run, NebulaDic};
use crate::runtime::state::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use crate::runtime::core::value::Value;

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
    // WS 会话里触发的事件监听直接用当前会话的连接对象 `ws`（线程会话作用域注入的），
    // 与发起请求的会话词库共享同一个实例：`$ws.发送 …$` / `$ws.设置变量 …$` 都落到本连接。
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
            let admin_path = crate::builtins::expand_at_path(&d.inputs.string(4));
            let admin = admin_path.clone();
            let reload: ReloadFn = {
                let admin = admin.clone();
                Arc::new(move |cfg: &serde_json::Value| {
                    run_dic(&admin, "重载", &[("配置", cfg.to_string())]).map(|_| ())
                })
            };
            // 停止回调带上账号：删一个实例只断开它自己的连接，不连坐同库其它账号。
            let stop: StopFn = {
                let admin = admin.clone();
                let account = account.clone();
                Arc::new(move || {
                    let _ = run_dic(&admin, "停止", &[("账号", account.clone())]);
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
            runtime_bus::register_bot(
                &platform,
                &account,
                running,
                &admin_path,
                reload,
                stop,
                sandbox,
            );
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

fn register_event() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "监听".to_string(),
        method(|d| {
            let event = d.inputs.string(1);
            // 记下注册监听的库归属：回收库时按 owner 摘掉监听（闭包捕获了 detached 词库与作用域链）。
            let owner = crate::builtins::current_lib_owner(d);
            if let Value::Func(func) = d.inputs.get_cloned(2) {
                let name = event.clone();
                let dic = Arc::new(d.dic.detached());
                let (locals, anchor) = d.v.scope.snapshot_locals_and_anchor();
                let listener: runtime_bus::EventListener = Arc::new(move |data| {
                    let _depth = match crate::runtime::exec::interp::enter_call_depth() {
                        Ok(guard) => guard,
                        Err(limit) => {
                            return Some(serde_json::json!({
                                "status": "error",
                                "error": format!("事件监听调用层级超限：{limit}")
                            }))
                        }
                    };
                    let scope = crate::runtime::core::value::Val::arc();
                    scope.reset(locals.clone());
                    scope.set_parent(Some(anchor.clone()));
                    let raw = data.to_string();
                    scope.set("事件名", Value::Str(name.clone()));
                    scope.set("事件数据", Value::Str(raw.clone()));
                    scope.set("接口类型", Value::Str(name.clone()));
                    scope.set("接口数据", Value::Str(raw));
                    let scope = crate::runtime::core::value::DicVal { scope };
                    match crate::runtime::exec::interp::call_func_value(&dic, &scope, &func, Vec::new()) {
                        Ok(v) => listener_value(&crate::runtime::core::value::convert::any_to_string(&v)),
                        Err(e) => Some(serde_json::json!({ "status": "error", "error": e })),
                    }
                });
                runtime_bus::on_owned(&event, owner.as_deref(), listener);
                return Ok(Value::Str(String::new()));
            }
            if let Value::Ptr(p) = d.inputs.get_cloned(2) {
                let name = event.clone();
                let listener: runtime_bus::EventListener = Arc::new(move |data| {
                    listener_value(&crate::runtime::dict::runner::ptr_run_event(&p, &name, data))
                });
                runtime_bus::on_owned(&event, owner.as_deref(), listener);
                return Ok(Value::Str(String::new()));
            }
            let path = crate::builtins::expand_at_path(&d.inputs.string(2));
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
            runtime_bus::on_owned(&event, owner.as_deref(), listener);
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
            if crate::runtime::core::model::is_reserved_trigger(&it.trigger) {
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

/// 输出类：面向对象的原样输出通道。
///
/// `$输出.打印 …$` / `$实例.打印 …$` 直接写标准输出，**不加** `$打印$` 自动带的
/// `[库名]` 前缀，用于打印 JSON 报文、机器可读文本这类不该被前缀污染的内容。
/// 类名不能叫 `日志`：那是内置函数名，`$日志.打印 …$` 会被先当成函数调用而解析失败。
fn register_output_class() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "打印".to_string(),
        method(|d| {
            let parts: Vec<String> = d.inputs.list[1..]
                .iter()
                .map(crate::runtime::core::value::convert::any_to_string)
                .collect();
            println!("{}", parts.join(" "));
            Ok(Value::Str(String::new()))
        }),
    );

    register_injected_class("输出", methods);
}

/// 注册全部词库注入类（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    register_bot();
    register_event();
    register_func_class();
    register_output_class();
}
