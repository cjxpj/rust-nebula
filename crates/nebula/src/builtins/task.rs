//! 任务句柄内置函数：等待、状态、输出、错误、取消。
//!
//! 句柄在脚本里以 `任务#<id>` 的文本出现（`%t%` 渲染、JSON 序列化都是它），
//! 内置函数按这段文本从全局登记表查回句柄；变量释放后查不到，按「无此任务」报错。

use std::sync::Arc;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::task::TaskHandle;
use crate::value::Value;

use super::err;

/// 取出第一个参数对应的任务句柄，非任务文本给出清晰错误。
fn handle(d: &DicInputs, index: usize) -> Result<Arc<TaskHandle>> {
    let text = d.inputs.string(index);
    crate::task::lookup(&text).ok_or_else(|| {
        let shown = if text.is_empty() {
            "空".to_string()
        } else {
            text
        };
        err(format!("需要任务句柄（形如 任务#1），实际为：{}", shown))
    })
}

/// 等待任务 %t% [超时毫秒]：成功返回输出文本，失败/取消/超时返回可 try 的错误文本。
fn wait_task(d: &mut DicInputs) -> Result<Value> {
    let task = handle(d, 1)?;
    let timeout_ms = if d.inputs.len() >= 2 {
        let text = d.inputs.string(2);
        let ms = text
            .trim()
            .parse::<i64>()
            .map_err(|_| err(format!("超时毫秒需要非负整数，实际为：{}", text)))?;
        if ms < 0 {
            return Err(err("超时毫秒不能为负数"));
        }
        if ms == 0 {
            None
        } else {
            Some(ms as u64)
        }
    } else {
        None
    };
    match task.wait(timeout_ms) {
        Ok(output) => Ok(Value::Str(output)),
        Err(message) => Err(err(message)),
    }
}

/// 任务状态 %t%：运行 / 成功 / 失败 / 取消。
fn task_status(d: &mut DicInputs) -> Result<Value> {
    let task = handle(d, 1)?;
    Ok(Value::Str(task.status_name().to_string()))
}

/// 任务输出 %t%：已完成任务的输出，未完成空串。
fn task_output(d: &mut DicInputs) -> Result<Value> {
    let task = handle(d, 1)?;
    Ok(Value::Str(task.output()))
}

/// 任务错误 %t%：失败原因，未失败空串。
fn task_error(d: &mut DicInputs) -> Result<Value> {
    let task = handle(d, 1)?;
    Ok(Value::Str(task.error()))
}

/// 取消任务 %t%：置取消标记并返回 "true"；已结束的任务不受影响。
fn cancel_task(d: &mut DicInputs) -> Result<Value> {
    let task = handle(d, 1)?;
    task.request_cancel();
    Ok(Value::Str("true".to_string()))
}

/// 注册任务句柄相关的内置函数。
pub fn register() {
    super::reg("等待任务", 2, false, wait_task);
    super::reg("任务状态", 1, false, task_status);
    super::reg("任务输出", 1, false, task_output);
    super::reg("任务错误", 1, false, task_error);
    super::reg("取消任务", 1, false, cancel_task);
}
