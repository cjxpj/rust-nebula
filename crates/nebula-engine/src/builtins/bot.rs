//! 机器人运行期注册表内置函数。
//!
//! 供**纯词库**机器人库在库入口 `[f]初始化` 里把自身登记到控制面板运行期表，
//! 取代原生机器人插件对 `runtime_bus::{register_bot, set_bot_status, remove_bot}` 的直接调用：
//!   - `注册机器人 <平台> <账号> <启用> [管理词库]`：登记一个机器人；面板「保存配置 / 启停 /
//!     沙箱」回调会以触发词 `重载` / `停止` / `沙箱` 执行「管理词库」（注入 `%配置%` / `%数据%`）；
//!   - `机器人状态 <平台> <账号> <在线> [昵称] [头像] [错误]`：更新在线 / 昵称 / 头像 / 最近错误；
//!   - `机器人移除 <平台> <账号>`：从运行期表移除。
//!
//! 管理词库为**可选**：留空时面板仍能看到该机器人，但启停 / 沙箱为空操作。

use std::sync::Arc;

use crate::builtins::reg;
use crate::inputs::DicInputs;
use crate::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use crate::value::Value;

/// 以触发词 `trigger` 执行「管理词库」`path`，注入全局变量 `vars`，返回输出文本。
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

/// 后台线程执行一个词库文件（不阻塞当前调用），可带一组全局变量（JSON 对象或原样 JSON 框）。
fn spawn_dic(path: String, trigger: String, vars: Value) {
    std::thread::spawn(move || {
        let mut pairs: Vec<(String, String)> = Vec::new();
        // 原样 JSON 框存下的对象直接使用，省去「序列化 → 解析」。
        let parsed = match &vars {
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
        let _ = run_admin(&path, &trigger, &refs);
    });
}

pub fn register() {
    // 注册机器人 <平台> <账号> <启用> [管理词库]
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

    // 机器人状态 <平台> <账号> <在线> [昵称] [头像] [错误]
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

    // 机器人移除 <平台> <账号>
    reg("机器人移除", 2, false, |d| {
        let _ = runtime_bus::remove_bot(&d_str(d, 1), &d_str(d, 2));
        Ok(Value::Str(String::new()))
    });

    // 异步执行 <词库文件> <触发词> [全局变量JSON]：后台线程执行（不阻塞），
    // 供库做异步回复 / 延迟回调（替代原生机器人插件的异步投递）。
    reg("异步执行", 3, false, |d| {
        spawn_dic(d_str(d, 1), d_str(d, 2), d.inputs.get_cloned(3));
        Ok(Value::Str(String::new()))
    });
}
