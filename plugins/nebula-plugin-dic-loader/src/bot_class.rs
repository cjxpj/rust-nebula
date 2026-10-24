//! 插件注入的原生类 `机器人`（机器人面板运行期注册）。
//!
//! 由库加载器在启动时经 [`nebula_engine::imports::register_injected_class`] 登记到
//! 「插件注入原生类」注册表，**任何词库无需 `$引入`** 即可：
//! ```text
//! 机:$new 机器人$
//! 忽:$机.注册 napcat NapCat false %库目录%/main.n$
//! 忽:$机.状态 qq QQ2 true$
//! 忽:$机.移除 qq QQ2$
//! ```
//!
//! 方法语义（与原引擎全局内置函数一致，词库无感迁移）：
//!   - `注册 <平台> <账号> <启用> [管理词库]`：登记一个机器人；面板「保存配置 / 启停 /
//!     沙箱」回调会以触发词 `重载` / `停止` / `沙箱` 执行「管理词库」（注入 `%配置%` / `%数据%`）；
//!   - `状态 <平台> <账号> <在线> [昵称] [头像] [错误]`：更新在线 / 昵称 / 头像 / 最近错误；
//!   - `移除 <平台> <账号>`：从运行期表移除。
//!
//! 通用后台执行原语另成一类：见 [`crate::async_class`]（注入类 `异步执行`）。
//!
//! 管理词库为**可选**：留空时面板仍能看到该机器人，但启停 / 沙箱为空操作。
//!
//! **入参约定**：类方法的原生 `fn_map` 收到的是 `[方法名, 参数1, 参数2, …]`
//! （见 `interp::run_class_method`），故 `d.inputs.string(1)` 即第一个方法参数 ——
//! 与原全局内置函数的入参下标完全相同。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use nebula_engine::{EngineError, Value};

/// 以触发词 `trigger` 执行「管理词库」`path`，注入全局变量 `vars`，返回输出文本。
fn run_admin(path: &str, trigger: &str, vars: &[(&str, String)]) -> Result<String, String> {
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

/// 注册注入类 `机器人`（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 注册 <平台> <账号> <启用> [管理词库]
    methods.insert(
        "注册".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let platform = d.inputs.string(1);
            let account = d.inputs.string(2);
            let running = d.inputs.bool(3);
            let admin = d.inputs.string(4);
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
        }) as NasFunc,
    );

    // 状态 <平台> <账号> <在线> [昵称] [头像] [错误]
    methods.insert(
        "状态".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            runtime_bus::set_bot_status(
                &d.inputs.string(1),
                &d.inputs.string(2),
                d.inputs.bool(3),
                &d.inputs.string(4),
                &d.inputs.string(5),
                &d.inputs.string(6),
            );
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 移除 <平台> <账号>
    methods.insert(
        "移除".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let _ = runtime_bus::remove_bot(&d.inputs.string(1), &d.inputs.string(2));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("机器人", methods);
}
