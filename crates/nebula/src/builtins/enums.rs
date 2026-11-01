//! 枚举（ADT）内置函数：按 `[枚举:名]` 声明构造带载荷的枚举值。
//!
//! 枚举值是一个普通映射文本：`{枚举, 变体, 值, ...载荷字段}`。
//! `%值.变体%` 可取变体名，`%值.值%` 取载荷列表（JSON 数组），
//! 声明过的载荷字段名直接挂在映射上（`%值.数据%`）。

use indexmap::IndexMap;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

use super::err;

/// 枚举 枚举名 变体 [载荷...]：构造枚举值，按声明校验变体与载荷个数。
fn construct(d: &mut DicInputs) -> Result<Value> {
    let enum_name = d.inputs.string(1).trim().to_string();
    let variant_name = d.inputs.string(2).trim().to_string();
    if enum_name.is_empty() || variant_name.is_empty() {
        return Err(err("枚举需要枚举名与变体名（如 $枚举 颜色 红$）"));
    }
    let Some(decl) = d.dic.enums.get(&enum_name) else {
        return Err(err(format!(
            "未知枚举：{}（请先用 [枚举:{}] 声明）",
            enum_name, enum_name
        )));
    };
    let Some(variant) = decl.variant(&variant_name) else {
        let names: Vec<&str> = decl.variants.iter().map(|v| v.name.as_str()).collect();
        return Err(err(format!(
            "枚举「{}」没有变体「{}」；可用变体：{}",
            enum_name,
            variant_name,
            names.join(" / ")
        )));
    };
    let payload_count = d.inputs.len().saturating_sub(2);
    if payload_count != variant.fields.len() {
        return Err(err(format!(
            "变体「{}.{}」需要 {} 个载荷，实际 {}",
            enum_name,
            variant_name,
            variant.fields.len(),
            payload_count
        )));
    }
    let payloads: Vec<Value> = (0..payload_count)
        .map(|i| d.inputs.get_cloned(3 + i))
        .collect();
    let mut map = IndexMap::new();
    map.insert("枚举".to_string(), Value::Str(enum_name));
    map.insert("变体".to_string(), Value::Str(variant_name));
    map.insert("值".to_string(), Value::list(payloads.clone()));
    for (field, value) in variant.fields.iter().zip(payloads) {
        map.insert(field.clone(), value);
    }
    Ok(Value::map(map))
}

/// 注册枚举相关的内置函数。
pub fn register() {
    super::reg("枚举", 3, true, construct);
}
