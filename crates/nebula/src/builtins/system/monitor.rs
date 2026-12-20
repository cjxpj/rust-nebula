//! 运行监听内置函数：`$开启运行监听$` / `$关闭运行监听$` / `$运行监听状态$` /
//! `$运行监听数据$` / `$清空运行监听$`。

use super::reg;
use crate::runtime::core::value::Value;

pub fn register() {
    reg("开启运行监听", 0, false, |_d| {
        crate::toolkit::monitor::set_enabled(true);
        Ok(Value::Str(crate::toolkit::monitor::status_json()))
    });

    reg("关闭运行监听", 0, false, |_d| {
        crate::toolkit::monitor::set_enabled(false);
        Ok(Value::Str(crate::toolkit::monitor::status_json()))
    });

    reg("运行监听状态", 0, false, |_d| {
        Ok(Value::Str(crate::toolkit::monitor::status_json()))
    });

    reg("运行监听数据", 0, false, |_d| {
        Ok(Value::Str(crate::toolkit::monitor::snapshot_json()))
    });

    reg("清空运行监听", 0, false, |_d| {
        crate::toolkit::monitor::clear_history();
        Ok(Value::Str("{\"ok\":true}".to_string()))
    });
}
