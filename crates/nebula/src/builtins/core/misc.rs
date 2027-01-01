#[cfg(not(target_arch = "wasm32"))]
use crate::builtins::err;
use crate::runtime::core::value::Value;

/// 模块初始化辅助（内置函数条目见 `builtins::register`）。
pub(crate) fn setup() {
    #[cfg(not(target_arch = "wasm32"))]
    crate::runtime::state::runtime_bus::start_scheduler();
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「外部词库」实现。
pub(crate) fn external_dic(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let root = d.inputs.string(1);
    let items: Vec<serde_json::Value> = crate::runtime::state::runtime_bus::extra_dics(&root)
        .into_iter()
        .map(|(v, r)| serde_json::json!({ "虚拟": v, "真实": r }))
        .collect();
    Ok(Value::Str(
        serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// 内置函数「工作目录」实现。
pub(crate) fn work_dir(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::base::paths::app_dir()))
}

/// 内置函数「程序目录」实现。
pub(crate) fn program_dir(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::base::paths::program_dir()))
}

/// 内置函数「程序文件」实现。
pub(crate) fn program_file(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::base::paths::program_file()))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「添加定时任务」实现。
pub(crate) fn add_scheduled_task(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let interval = d.inputs.string(1);
    let mut trigger = d.inputs.string_default(2, crate::runtime::core::model::MAIN_TRIGGER);
    let mut dic_path = d.inputs.string(3);
    if dic_path.is_empty() {
        if let Some(Value::Str(s)) = d.v.root().get_raw("_词库路径_") {
            dic_path = s;
        }
    }
    let once = d.inputs.bool(4);
    let run_at_start = d.inputs.bool(5);
    let mut async_exec = true;
    if d.inputs.list.len() > 6 {
        async_exec = d.inputs.bool(6);
    }
    if trigger.is_empty() {
        trigger = crate::runtime::core::model::MAIN_TRIGGER.to_string();
    }
    match crate::runtime::state::runtime_bus::add_task_scheduled(
        &dic_path,
        &trigger,
        &interval,
        once,
        run_at_start,
        async_exec,
    ) {
        Ok(id) => Ok(Value::Str(id)),
        Err(e) => Err(err(e)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「删除定时任务」实现。
pub(crate) fn delete_scheduled_task(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let id = d.inputs.string(1);
    if id.is_empty() {
        return Err(err("定时任务：编号不能为空"));
    }
    match crate::runtime::state::runtime_bus::remove_task(&id) {
        Ok(()) => Ok(Value::Str(String::new())),
        Err(e) => Err(err(e)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「定时任务列表」实现。
pub(crate) fn scheduled_task_list(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = crate::runtime::state::runtime_bus::list_tasks();
    let arr: Vec<serde_json::Value> = list
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "dic_path": t.dic,
                "trigger": t.trigger,
                "interval": t.rule,
                "once": t.once,
                "run_at_start": t.run_at_start,
                "async": t.async_exec,
            })
        })
        .collect();
    Ok(Value::Str(serde_json::Value::Array(arr).to_string()))
}
