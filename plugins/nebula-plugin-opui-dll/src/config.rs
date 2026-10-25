//! 外置 opui 的只读配置访问（`private/system/config.yaml`）。

use std::path::Path;

use serde_yaml::Value;

use nebula_plugin_abi as abi;

/// 读取指定节的字符串键。
pub fn get_str(section: &str, key: &str) -> Option<String> {
    let sec = section_value(section)?;
    sec.as_mapping()
        .and_then(|m| m.get(Value::String(key.to_string())))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// 读取指定节的布尔键（兼容 `true/1/yes/on` 字符串）。
pub fn get_bool(section: &str, key: &str) -> Option<bool> {
    let sec = section_value(section)?;
    match sec
        .as_mapping()
        .and_then(|m| m.get(Value::String(key.to_string())))
    {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) => Some(matches!(
            s.trim().to_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        )),
        _ => None,
    }
}

fn section_value(section: &str) -> Option<Value> {
    let path = Path::new(&abi::app_dir()).join("private/system/config.yaml");
    let text = std::fs::read_to_string(path).ok()?;
    let doc: Value = serde_yaml::from_str(&text).ok()?;
    doc.as_mapping()
        .and_then(|m| m.get(Value::String(section.to_string())))
        .cloned()
}
