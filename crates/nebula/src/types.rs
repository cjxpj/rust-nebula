//! 渐进类型：类型语法解析、运行期检查与函数参数校验。
//!
//! 设计目标见 NEBULA-CAPABILITY-DESIGN-2026-10-27.md 的 L10：不强迫小脚本写类型，
//! 但允许在函数参数上标注类型，并在调用边界做一次运行期检查。

use crate::inputs::{parse_param_spec, split_once_top_level, split_top_level};
use crate::value::{ErrorValue, Val, Value};

/// 支持的类型表达式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Any,
    Text,
    Int,
    Float,
    Bool,
    Bytes,
    Time,
    Null,
    List(Box<Type>),
    Map(Box<Type>, Box<Type>),
    /// 结构类型：字段名 → 字段类型。
    Record(Vec<(String, Type)>),
    /// 任意 JSON：文本必须能解析成 JSON 值（对象 / 数组 / 数字 / 布尔 / 字符串 / null）。
    Json,
    /// 枚举值：带 `枚举` 与 `变体` 两个非空文本字段的映射（`$枚举$` 的产物）。
    Enum,
    /// 多值返回：逗号分隔的多个类型，返回值须是 JSON 数组并逐项校验。
    Tuple(Vec<Type>),
    Optional(Box<Type>),
    Union(Vec<Type>),
}

impl Type {
    /// 用户可读的类型名，用于错误信息。
    pub fn display(&self) -> String {
        match self {
            Type::Any => "任意".to_string(),
            Type::Text => "文本".to_string(),
            Type::Int => "整数".to_string(),
            Type::Float => "浮点".to_string(),
            Type::Bool => "布尔".to_string(),
            Type::Bytes => "字节".to_string(),
            Type::Time => "时间".to_string(),
            Type::Null => "空".to_string(),
            Type::List(t) => format!("[{}]", t.display()),
            Type::Map(k, v) => format!("{{{}: {}}}", k.display(), v.display()),
            Type::Record(fields) => {
                let body = fields
                    .iter()
                    .map(|(n, t)| format!("{}: {}", n, t.display()))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{{}}}", body)
            }
            Type::Optional(t) => format!("{}?", t.display()),
            Type::Union(ts) => ts.iter().map(Type::display).collect::<Vec<_>>().join("|"),
            Type::Tuple(ts) => ts.iter().map(Type::display).collect::<Vec<_>>().join(", "),
            Type::Json => "JSON".to_string(),
            Type::Enum => "枚举".to_string(),
        }
    }

    /// 缺少实参时是否允许（可选类型，或联合里含 空）。
    pub fn allows_missing(&self) -> bool {
        match self {
            Type::Optional(_) | Type::Null => true,
            Type::Union(ts) => ts.iter().any(Type::allows_missing),
            _ => false,
        }
    }
}

fn base_type(name: &str) -> Option<Type> {
    Some(match name {
        "任意" | "any" | "Any" => Type::Any,
        "文本" | "字符串" | "text" | "string" | "Text" | "String" => Type::Text,
        "整数" | "int" | "integer" | "Int" => Type::Int,
        "浮点" | "小数" | "float" | "number" | "Float" => Type::Float,
        "布尔" | "bool" | "boolean" | "Bool" => Type::Bool,
        "字节" | "byte" | "bytes" | "Bytes" => Type::Bytes,
        "时间" | "time" | "Time" => Type::Time,
        "空" | "null" | "nil" | "Null" => Type::Null,
        "列表" | "数组" | "list" | "array" | "List" => Type::List(Box::new(Type::Any)),
        "映射" | "对象" | "map" | "object" | "Map" => {
            Type::Map(Box::new(Type::Text), Box::new(Type::Any))
        }
        "JSON" | "json" | "Json" | "任意JSON" | "任意json" => Type::Json,
        "枚举" | "enum" | "Enum" => Type::Enum,
        _ => return None,
    })
}

fn is_type_name(name: &str) -> bool {
    base_type(name.trim()).is_some()
}

fn parse_record(inner: &str) -> Result<Type, String> {
    let parts = split_top_level(inner, ',');
    let non_empty: Vec<&str> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    // 只有一个键且键是类型名时按映射处理，否则按结构处理。
    if non_empty.len() == 1 {
        if let Some((k, v)) = split_once_top_level(non_empty[0], ':') {
            if is_type_name(k) {
                return Ok(Type::Map(
                    Box::new(parse_type(k)?),
                    Box::new(parse_type(v)?),
                ));
            }
        }
    }
    let mut fields = Vec::new();
    for part in non_empty {
        let part = part.trim();
        let (name, ty) =
            split_once_top_level(part, ':').ok_or_else(|| format!("字段定义缺少冒号：{}", part))?;
        let name = name.trim();
        if name.is_empty() {
            return Err("字段名不能为空".to_string());
        }
        fields.push((name.to_string(), parse_type(ty)?));
    }
    Ok(Type::Record(fields))
}

/// 解析类型表达式；未知类型/空类型返回可读错误。
pub fn parse_type(raw: &str) -> Result<Type, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("类型为空".to_string());
    }
    // 顶层逗号表示多值返回：`=> 文本, 整数`（`{...}` / `[...]` 内的逗号不算）。
    let groups = split_top_level(s, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(parse_type(group)?);
        }
        return Ok(Type::Tuple(ts));
    }
    if let Some(inner) = s.strip_suffix('?') {
        if inner.trim().is_empty() {
            return Err("类型为空".to_string());
        }
        return Ok(Type::Optional(Box::new(parse_type(inner)?)));
    }
    let parts = split_top_level(s, '|');
    if parts.len() > 1 {
        let mut ts = Vec::new();
        for p in parts {
            ts.push(parse_type(p)?);
        }
        return Ok(Type::Union(ts));
    }
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        return parse_type(&s[1..s.len() - 1]);
    }
    if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
        let inner = s[1..s.len() - 1].trim();
        return Ok(Type::List(Box::new(if inner.is_empty() {
            Type::Any
        } else {
            parse_type(inner)?
        })));
    }
    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        return parse_record(&s[1..s.len() - 1]);
    }
    base_type(s).ok_or_else(|| format!("未知类型：{}", s))
}

/// 运行时值的类型名。
pub fn value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "空",
        Value::Bool(_) => "布尔",
        Value::Int(_) => "整数",
        Value::Float(_) => "浮点",
        Value::Str(_) => "文本",
        Value::Bytes(_) => "字节",
        Value::List(_) => "列表",
        Value::Map(_) => "映射",
        Value::Class(_) => "类",
        Value::Func(_) => "函数",
        Value::Ptr(_) => "指针",
        Value::Time(_) => "时间",
        Value::Error(_) => "错误",
        Value::Task(_) => "任务",
    }
}

fn nullish(v: &Value) -> bool {
    matches!(v, Value::Null) || matches!(v, Value::Str(s) if s.is_empty())
}

fn json_list(s: &str) -> Option<Vec<Value>> {
    let j: serde_json::Value = serde_json::from_str(s.trim()).ok()?;
    match j {
        serde_json::Value::Array(a) => Some(a.iter().map(crate::util::json_to_value).collect()),
        _ => None,
    }
}

fn json_map(s: &str) -> Option<indexmap::IndexMap<String, Value>> {
    let j: serde_json::Value = serde_json::from_str(s.trim()).ok()?;
    match crate::util::json_to_value(&j) {
        Value::Map(m) => Some((*m).clone()),
        _ => None,
    }
}

fn mismatch(expected: &Type, actual: &Value) -> String {
    format!(
        "期望 {}，实际 {}",
        expected.display(),
        value_type_name(actual)
    )
}

/// 检查一个值是否符合类型；错误信息带嵌套路径。
pub fn check_value(v: &Value, ty: &Type) -> Result<(), String> {
    match ty {
        Type::Any => Ok(()),
        Type::Text => match v {
            Value::Str(_) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Int => match v {
            Value::Int(_) => Ok(()),
            Value::Str(s) if s.trim().parse::<i64>().is_ok() => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Float => match v {
            Value::Float(_) | Value::Int(_) => Ok(()),
            Value::Str(s) if s.trim().parse::<f64>().is_ok() => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Bool => match v {
            Value::Bool(_) => Ok(()),
            Value::Int(0 | 1) => Ok(()),
            Value::Str(s) if matches!(s.trim(), "true" | "false" | "1" | "0") => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Bytes => match v {
            Value::Bytes(_) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Time => match v {
            Value::Time(_) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Null => {
            if nullish(v) {
                Ok(())
            } else {
                Err(mismatch(ty, v))
            }
        }
        Type::List(inner) => {
            let list: Option<Vec<Value>> = match v {
                Value::List(l) => Some((**l).clone()),
                Value::Str(s) => json_list(s),
                _ => None,
            };
            let Some(list) = list else {
                return Err(mismatch(ty, v));
            };
            for (i, item) in list.iter().enumerate() {
                check_value(item, inner).map_err(|e| format!("[{}] {}", i, e))?;
            }
            Ok(())
        }
        Type::Map(k, val) => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some((**m).clone()),
                Value::Str(s) => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            for (key, item) in map.iter() {
                check_value(&Value::Str(key.clone()), k)
                    .map_err(|e| format!("键「{}」{}", key, e))?;
                check_value(item, val).map_err(|e| format!("键「{}」{}", key, e))?;
            }
            Ok(())
        }
        Type::Record(fields) => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some((**m).clone()),
                Value::Str(s) => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            for (name, field_ty) in fields {
                match map.get(name) {
                    Some(item) => {
                        check_value(item, field_ty).map_err(|e| format!("字段「{}」{}", name, e))?
                    }
                    None => {
                        return Err(format!("字段「{}」缺少，期望 {}", name, field_ty.display()))
                    }
                }
            }
            Ok(())
        }
        Type::Optional(inner) => {
            if nullish(v) {
                Ok(())
            } else {
                check_value(v, inner)
            }
        }
        Type::Json => match v {
            Value::Str(s) => {
                if serde_json::from_str::<serde_json::Value>(s.trim()).is_ok() {
                    Ok(())
                } else {
                    Err(mismatch(ty, v))
                }
            }
            Value::Map(_)
            | Value::List(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Null => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Enum => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some((**m).clone()),
                Value::Str(s) => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            let named = |key: &str| {
                matches!(map.get(key), Some(Value::Str(s)) if !s.trim().is_empty())
            };
            if named("枚举") && named("变体") {
                Ok(())
            } else {
                Err(mismatch(ty, v))
            }
        }
        Type::Tuple(ts) => {
            let list: Option<Vec<Value>> = match v {
                Value::List(l) => Some((**l).clone()),
                Value::Str(s) => json_list(s),
                _ => None,
            };
            let Some(list) = list else {
                return Err(mismatch(ty, v));
            };
            for (i, item_ty) in ts.iter().enumerate() {
                match list.get(i) {
                    Some(item) => {
                        check_value(item, item_ty).map_err(|e| format!("[{}] {}", i, e))?
                    }
                    None if item_ty.allows_missing() => {}
                    None => {
                        return Err(format!("[{}] 缺少，期望 {}", i, item_ty.display()))
                    }
                }
            }
            Ok(())
        }
        Type::Union(ts) => {
            if nullish(v) && ts.iter().any(Type::allows_missing) {
                return Ok(());
            }
            for t in ts {
                if check_value(v, t).is_ok() {
                    return Ok(());
                }
            }
            Err(mismatch(ty, v))
        }
    }
}

/// 按字符截断展示文本（用于错误信息里的实际返回值）。
fn truncate_for_error(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// 校验函数返回文本是否符合返回类型标注。
///
/// 返回文本一律按 `Value::Str` 交给 [check_value]：合法的数字文本可以匹配
/// `整数`，JSON 文本可以匹配列表/结构；空文本匹配 `文本` 通过，匹配 `整数` 失败。
/// 错误信息带函数名、期望/实际类型和截断后的实际值。
pub fn check_return_text(func_name: &str, res: &str, ty: &Type) -> Result<(), String> {
    let value = Value::Str(res.to_string());
    check_value(&value, ty).map_err(|e| {
        format!(
            "函数「{}」返回值不符：{}；实际值「{}」",
            func_name,
            e,
            truncate_for_error(res, 40)
        )
    })
}

/// 把类型错误编码成结构化错误（kind=类型），交给 handle_func_error 解码。
pub fn encode_error(msg: &str) -> String {
    ErrorValue::new("类型", msg).encode()
}

fn check_rule_values(rule: &str, args: &[Value], defaults: bool) -> Option<String> {
    let spec = parse_param_spec(rule);
    for (i, p) in spec.names.iter().enumerate() {
        let Some(raw_ty) = p.ty.as_deref() else {
            continue;
        };
        let ty = match parse_type(raw_ty) {
            Ok(t) => t,
            Err(e) => return Some(format!("参数「{}」类型标注无效：{}", p.name, e)),
        };
        let actual = match args.get(i) {
            Some(v) => v.clone(),
            None => {
                if defaults {
                    if let Some(d) = &p.default {
                        Value::Str(d.clone())
                    } else if ty.allows_missing() {
                        continue;
                    } else {
                        return Some(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
                    }
                } else if ty.allows_missing() {
                    continue;
                } else {
                    return Some(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
                }
            }
        };
        if let Err(e) = check_value(&actual, &ty) {
            return Some(format!("参数「{}」{}", p.name, e));
        }
    }
    None
}

/// 检查函数帧里的命名参数（普通函数、类方法）。
pub fn check_rule_frame(rule: &str, funcv: &Val, argc: usize) -> Option<String> {
    let spec = parse_param_spec(rule);
    for (i, p) in spec.names.iter().enumerate() {
        let Some(raw_ty) = p.ty.as_deref() else {
            continue;
        };
        let ty = match parse_type(raw_ty) {
            Ok(t) => t,
            Err(e) => return Some(format!("参数「{}」类型标注无效：{}", p.name, e)),
        };
        if i >= argc {
            if let Some(d) = &p.default {
                if let Err(e) = check_value(&Value::Str(d.clone()), &ty) {
                    return Some(format!("参数「{}」默认值{}", p.name, e));
                }
            } else if !ty.allows_missing() {
                return Some(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
            }
            continue;
        }
        let value = funcv
            .get_raw(&p.name)
            .or_else(|| funcv.get_raw(&format!("参数{}", i + 1)))
            .unwrap_or(Value::Null);
        if let Err(e) = check_value(&value, &ty) {
            return Some(format!("参数「{}」{}", p.name, e));
        }
    }
    None
}

/// 检查函数值/类构造的实参切片（不含函数名）。
pub fn check_rule_args(rule: &str, args: &[Value]) -> Option<String> {
    check_rule_values(rule, args, true)
}

/// 检查纯实参列表（不处理默认值）。
pub fn check_rule_positional(rule: &str, args: &[Value]) -> Option<String> {
    check_rule_values(rule, args, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_base_optional_union_and_containers() {
        assert_eq!(parse_type("文本").unwrap(), Type::Text);
        assert_eq!(
            parse_type("文本?").unwrap(),
            Type::Optional(Box::new(Type::Text))
        );
        assert_eq!(
            parse_type("整数|空").unwrap(),
            Type::Union(vec![Type::Int, Type::Null])
        );
        assert_eq!(
            parse_type("[文本]").unwrap(),
            Type::List(Box::new(Type::Text))
        );
        assert_eq!(
            parse_type("{文本: 整数}").unwrap(),
            Type::Map(Box::new(Type::Text), Box::new(Type::Int))
        );
        assert!(matches!(
            parse_type("{名:文本, 年龄:整数}").unwrap(),
            Type::Record(_)
        ));
        assert!(parse_type("未知").is_err());
    }

    #[test]
    fn checks_scalars_lists_maps_and_records() {
        assert!(check_value(&Value::Str("abc".into()), &Type::Text).is_ok());
        assert!(check_value(&Value::Str("12".into()), &Type::Int).is_ok());
        assert!(check_value(&Value::Float(1.5), &Type::Int).is_err());
        assert!(check_value(&Value::Str("".into()), &Type::Optional(Box::new(Type::Int))).is_ok());
        assert!(check_value(
            &Value::List(std::sync::Arc::new(vec![Value::Str("a".into())])),
            &Type::List(Box::new(Type::Text))
        )
        .is_ok());
        let rec = parse_type("{名:文本, 年龄:整数}").unwrap();
        let map = indexmap::IndexMap::from([
            ("名".to_string(), Value::Str("甲".into())),
            ("年龄".to_string(), Value::Int(18)),
        ]);
        assert!(check_value(&Value::Map(std::sync::Arc::new(map)), &rec).is_ok());
    }

    #[test]
    fn parses_and_checks_multi_return_tuple() {
        let ty = parse_type("文本, 整数").unwrap();
        assert_eq!(ty, Type::Tuple(vec![Type::Text, Type::Int]));
        assert_eq!(ty.display(), "文本, 整数");
        assert!(check_value(&Value::Str("[\"甲\",2]".into()), &ty).is_ok());
        let err = check_value(&Value::Str("[\"甲\",\"坏\"]".into()), &ty).unwrap_err();
        assert!(err.contains("[1]"), "{}", err);
        assert!(check_value(&Value::Str("[\"甲\"]".into()), &ty).is_err());
        let opt = parse_type("文本, 整数?").unwrap();
        assert!(check_value(&Value::Str("[\"甲\"]".into()), &opt).is_ok());
        // 结构体字段里的逗号不是多值分隔符。
        assert!(matches!(
            parse_type("{名:文本, 年龄:整数}").unwrap(),
            Type::Record(_)
        ));
    }

    #[test]
    fn reports_nested_field_path() {
        let rec = parse_type("{名:文本, 年龄:整数}").unwrap();
        let map = indexmap::IndexMap::from([
            ("名".to_string(), Value::Str("甲".into())),
            ("年龄".to_string(), Value::Str("x".into())),
        ]);
        let err = check_value(&Value::Map(std::sync::Arc::new(map)), &rec).unwrap_err();
        assert!(err.contains("字段「年龄」"), "{}", err);
    }
}
