//! 主机/环境信息类内置函数。
//!
//! 依赖 `gopsutil`（cpu/mem/disk/process）与 `net.Interfaces`；Rust 侧无对应依赖，
//! 标准库亦无法获取进程 CPU/内存占用与磁盘/网卡枚举，故按相同结构返回零值/空集合。

use super::{err, reg};
use crate::value::Value;

pub fn register() {
    // 环境变量 <名称> [默认值]：读进程环境变量（未设置时取默认值）。
    reg("环境变量", 2, false, |d| {
        let name = d.inputs.string(1);
        if name.trim().is_empty() {
            return Ok(Value::Str(d.inputs.string(2)));
        }
        Ok(Value::Str(
            std::env::var(name).unwrap_or_else(|_| d.inputs.string(2)),
        ))
    });

    // 主机 <项目>：CPU/内存/磁盘/网络信息。取不到的项返回零值或空集合。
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
