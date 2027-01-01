use std::sync::Arc;

use crate::runtime::core::inputs::DicInputs;
use crate::runtime::state::runtime_bus::{self, ReloadFn, SandboxFn, StopFn};
use crate::runtime::core::value::Value;

/// 以触发词 trigger 执行「管理词库」path，注入全局变量 vars，返回输出文本。
fn run_admin(path: &str, trigger: &str, vars: &[(&str, String)]) -> Result<String, String> {
    if path.trim().is_empty() {
        return Ok(String::new());
    }
    crate::init();
    let dic = crate::runtime::dict::runner::NebulaDic::from_file(path).map_err(|e| e.to_string())?;
    for (k, v) in vars {
        dic.val.root().set(k, Value::Str(v.clone()));
    }
    Ok(crate::runtime::dict::runner::dic_run(&dic, trigger))
}

fn d_str(d: &DicInputs, i: usize) -> String {
    d.inputs.string(i)
}

/// 内置函数「注册机器人」实现。
pub(crate) fn bot_register(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let platform = d_str(d, 1);
    let account = d_str(d, 2);
    let running = d.bool(3);
    let admin = crate::builtins::expand_at_path(&d_str(d, 4));
    let reload: ReloadFn = {
        let admin = admin.clone();
        Arc::new(move |cfg: &serde_json::Value| {
            run_admin(&admin, "重载", &[("配置", cfg.to_string())]).map(|_| ())
        })
    };
    let stop: StopFn = {
        let admin = admin.clone();
        let account = account.clone();
        Arc::new(move || {
            let _ = run_admin(&admin, "停止", &[("账号", account.clone())]);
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
    runtime_bus::register_bot(
        &platform, &account, running, &admin, reload, stop, sandbox,
    );
    Ok(Value::Str(String::new()))
}

/// 内置函数「机器人状态」实现。
pub(crate) fn bot_status(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    runtime_bus::set_bot_status(
        &d_str(d, 1),
        &d_str(d, 2),
        d.bool(3),
        &d_str(d, 4),
        &d_str(d, 5),
        &d_str(d, 6),
    );
    Ok(Value::Str(String::new()))
}

/// 内置函数「取机器人状态」实现。
pub(crate) fn get_bot_status(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let json = runtime_bus::bot_status(&d_str(d, 1), &d_str(d, 2))
        .map(|s| s.to_json())
        .unwrap_or_else(|| serde_json::json!({}));
    Ok(Value::Str(json.to_string()))
}

/// 内置函数「重载机器人」实现。
pub(crate) fn bot_reload(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d_str(d, 2);
    let cfg: serde_json::Value = if raw.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}))
    };
    Ok(Value::Bool(
        runtime_bus::reload_bot(&d_str(d, 1), &cfg).is_ok(),
    ))
}

/// 内置函数「机器人移除」实现。
pub(crate) fn bot_remove(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let _ = runtime_bus::remove_bot(&d_str(d, 1), &d_str(d, 2));
    Ok(Value::Str(String::new()))
}
