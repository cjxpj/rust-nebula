use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};

use crate::builtins::reg;
use crate::inputs::DicInputs;
use crate::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use crate::task::{TaskHandle, TaskOutcome};
use crate::value::Value;

const ASYNC_QUEUE_CAP: usize = 512;
const ASYNC_WORKERS: usize = 4;

/// 以触发词 trigger 执行「管理词库」path，注入全局变量 vars，返回输出文本。
fn run_admin(path: &str, trigger: &str, vars: &[(&str, String)]) -> Result<String, String> {
    if path.trim().is_empty() {
        return Ok(String::new());
    }
    crate::init();
    let dic = crate::runner::NebulaDic::from_file(path).map_err(|e| e.to_string())?;
    for (k, v) in vars {
        dic.val.root().set(k, Value::Str(v.clone()));
    }
    Ok(crate::runner::dic_run(&dic, trigger))
}

fn d_str(d: &DicInputs, i: usize) -> String {
    d.inputs.string(i)
}

struct AsyncJob {
    path: String,
    trigger: String,
    vars: Value,
    /// 需要回报结果的任务句柄（`异步.执行` 创建）；fire-and-forget 路径为 None。
    handle: Option<Arc<TaskHandle>>,
}

/// 有界异步执行池：固定工作线程 + 有界队列，避免每条消息起一个原生线程。
fn async_pool() -> &'static SyncSender<AsyncJob> {
    static TX: OnceLock<SyncSender<AsyncJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = sync_channel::<AsyncJob>(ASYNC_QUEUE_CAP);
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..ASYNC_WORKERS {
            let rx = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("nebula-async-{i}"))
                .spawn(move || loop {
                    let job = {
                        let guard = rx.lock().unwrap_or_else(|e| e.into_inner());
                        guard.recv()
                    };
                    match job {
                        Ok(job) => run_async_job(job),
                        Err(_) => break,
                    }
                });
        }
        tx
    })
}

/// 后台执行一个词库文件（不阻塞当前调用），可带一组全局变量（JSON 对象或原样 JSON 框）。
fn spawn_dic(
    path: String,
    trigger: String,
    vars: Value,
    handle: Option<Arc<TaskHandle>>,
) -> Result<(), String> {
    let job = AsyncJob {
        path,
        trigger,
        vars,
        handle,
    };
    match async_pool().try_send(job) {
        Ok(()) => Ok(()),
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            Err("异步执行队列已满，请稍后重试".to_string())
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
            Err("异步执行线程池不可用".to_string())
        }
    }
}

fn run_async_job(job: AsyncJob) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let parsed = match &job.vars {
        Value::Str(s) => serde_json::from_str::<serde_json::Value>(s).ok(),
        v @ (Value::Map(_) | Value::List(_)) => Some(crate::util::value_to_json(v)),
        v => serde_json::from_str(&crate::util::any_to_string(v)).ok(),
    };
    if let Some(serde_json::Value::Object(m)) = parsed {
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
    let refs: Vec<(&str, String)> = pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let result = run_admin(&job.path, &job.trigger, &refs);
    if let Some(handle) = job.handle {
        if handle.cancel.load(Ordering::SeqCst) {
            handle.complete(TaskOutcome::cancelled());
        } else {
            match result {
                Ok(output) => handle.complete(TaskOutcome::success(output)),
                Err(error) => handle.complete(TaskOutcome::failed(error)),
            }
        }
    }
}

/// 注入类 `异步.执行` 的入口：把词库文件交给有界后台线程池执行，返回可等待的任务句柄。
pub(crate) fn spawn_dic_file(
    path: String,
    trigger: String,
    vars: Value,
) -> Result<Value, crate::error::EngineError> {
    let handle = TaskHandle::new(Arc::new(AtomicBool::new(false)));
    if let Err(e) = spawn_dic(path, trigger, vars, Some(handle.clone())) {
        handle.complete(TaskOutcome::failed(e.clone()));
        return Err(crate::error::EngineError::new(e));
    }
    Ok(Value::Task(handle))
}

pub fn register() {
    reg("注册机器人", 4, false, |d| {
        let platform = d_str(d, 1);
        let account = d_str(d, 2);
        let running = d.bool(3);
        let admin = d_str(d, 4);
        let reload: ReloadFn = {
            let admin = admin.clone();
            Arc::new(move |cfg: &serde_json::Value| {
                run_admin(&admin, "重载", &[("配置", cfg.to_string())]).map(|_| ())
            })
        };
        let stop: StopFn = {
            let admin = admin.clone();
            Arc::new(move || {
                let _ = run_admin(&admin, "停止", &[]);
            })
        };
        let sandbox: Option<SandboxFn> = if admin.trim().is_empty() {
            None
        } else {
            let admin = admin.clone();
            Some(Arc::new(move |data: &serde_json::Value| {
                let out = run_admin(&admin, "沙箱", &[("数据", data.to_string())])?;
                serde_json::from_str::<serde_json::Value>(out.trim())
                    .map_err(|e| format!("沙箱输出不是合法 JSON：{}", e))
            }))
        };
        runtime_bus::register_bot(&platform, &account, running, reload, stop, sandbox);
        Ok(Value::Str(String::new()))
    });

    reg("机器人状态", 6, false, |d| {
        runtime_bus::set_bot_status(
            &d_str(d, 1),
            &d_str(d, 2),
            d.bool(3),
            &d_str(d, 4),
            &d_str(d, 5),
            &d_str(d, 6),
        );
        Ok(Value::Str(String::new()))
    });

    // 取机器人状态：{platform,account,running,online,nickname,avatar,last_error}；
    // 该实例从未注册过时返回空对象（面板据此显示「未连接」）。
    reg("取机器人状态", 2, false, |d| {
        let json = runtime_bus::bot_status(&d_str(d, 1), &d_str(d, 2))
            .map(|s| s.to_json())
            .unwrap_or_else(|| serde_json::json!({}));
        Ok(Value::Str(json.to_string()))
    });

    // 重载机器人：把新配置推给正在运行的实例。
    // 没有运行中的实例时静默成功（与面板保存配置的行为一致，不阻断保存）。
    reg("重载机器人", 2, false, |d| {
        let raw = d_str(d, 2);
        let cfg: serde_json::Value = if raw.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
        };
        let _ = runtime_bus::reload_bot(&d_str(d, 1), &cfg);
        Ok(Value::Str(String::new()))
    });

    reg("机器人移除", 2, false, |d| {
        let _ = runtime_bus::remove_bot(&d_str(d, 1), &d_str(d, 2));
        Ok(Value::Str(String::new()))
    });

    reg("异步执行", 3, false, |d| {
        if let Err(e) = spawn_dic(
            d_str(d, 1),
            d_str(d, 2),
            d.inputs.get_cloned(3),
            None,
        ) {
            return Err(crate::error::EngineError::new(e));
        }
        Ok(Value::Str(String::new()))
    });
}
