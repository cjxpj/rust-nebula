use super::{err, reg};
use crate::value::Value;

pub fn register() {
    reg("环境变量", 2, false, |d| {
        let name = d.inputs.string(1);
        if name.trim().is_empty() {
            return Ok(Value::Str(d.inputs.string(2)));
        }
        Ok(Value::Str(crate::config::env_var(
            &name,
            &d.inputs.string(2),
        )))
    });

    reg("主机", 1, false, |d| {
        let item = d.inputs.string(1);
        let res = match item.as_str() {
            "程序CPU" => "0".to_string(),
            "程序内存" => "0".to_string(),
            "CPU" => "0.00".to_string(),
            "CPU百分比" => "0".to_string(),
            "CPU信息" => "[]".to_string(),
            "内存" => "{}".to_string(),
            "内存百分比" => "0".to_string(),
            "磁盘" => "[]".to_string(),
            "网络" => "[]".to_string(),
            _ => return Err(err("未知参数")),
        };
        Ok(Value::Str(res))
    });
}
