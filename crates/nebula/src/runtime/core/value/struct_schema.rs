//! `[JSON]` 结构体实例的运行时字段描述与读写校验。

use std::sync::Arc;

use indexmap::IndexMap;

use crate::lang::types::{check_value, Type};
use crate::runtime::core::value::collection::SharedMap;
use crate::runtime::core::value::convert::{any_to_string, is_json_result};
use crate::runtime::core::value::Value;

/// 运行时结构体字段描述：字段顺序与类型，与 `[JSON]` 声明一致。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructSchema {
    /// `[JSON]名称` 的结构体名；内联匿名结构为空串。
    pub name: String,
    pub fields: Vec<(String, Type)>,
}

impl StructSchema {
    pub fn new(name: impl Into<String>, fields: Vec<(String, Type)>) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            fields,
        })
    }

    /// 错误信息里的结构体称呼。
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            "结构".to_string()
        } else {
            format!("结构体「{}」", self.name)
        }
    }

    pub fn field_type(&self, key: &str) -> Option<&Type> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, ty)| ty)
    }
}

/// 类型表达式里的结构字段（跳过 Optional / Union 外壳；空 Record 表示任意对象）。
pub fn record_fields(ty: &Type) -> Option<&[(String, Type)]> {
    match ty {
        Type::Record(fields) if !fields.is_empty() => Some(fields),
        Type::Optional(inner) => record_fields(inner),
        Type::Union(ts) => ts.iter().find_map(|t| match t {
            Type::Record(fields) if !fields.is_empty() => Some(fields.as_slice()),
            _ => None,
        }),
        _ => None,
    }
}

/// 字段类型是否只接受文本（Text / Optional<Text> / 全为文本的联合）。
pub fn expects_text_only(ty: &Type) -> bool {
    match ty {
        Type::Text => true,
        Type::Optional(inner) => expects_text_only(inner),
        Type::Union(ts) => !ts.is_empty() && ts.iter().all(expects_text_only),
        _ => false,
    }
}

/// 写入文本字段时把数字 / 布尔转成文本，保持 `键:值` 原有文本写法。
///
/// 严格档（`//@严格类型` / 清单策略）下关闭该强转，文本字段只接受文本。
pub fn coerce_text_leaf(leaf: Value, ty: &Type) -> Value {
    if !expects_text_only(ty) || crate::lang::strict::types_strict() {
        return leaf;
    }
    match leaf {
        Value::Number(_) | Value::Bool(_) => Value::Str(any_to_string(&leaf)),
        other => other,
    }
}

/// 类型里是否包含需要挂 schema 的结构 / 结构数组。
fn needs_bind(ty: &Type) -> bool {
    match ty {
        Type::Record(fields) => !fields.is_empty(),
        Type::List(inner) => needs_bind(inner),
        Type::Optional(inner) => needs_bind(inner),
        Type::Union(ts) => ts.iter().any(needs_bind),
        Type::Map(_, value_ty) => needs_bind(value_ty),
        _ => false,
    }
}

/// 按类型校验值并递归挂上结构体 schema；校验失败返回可读错误。
pub fn bind_typed_value(value: Value, ty: &Type) -> Result<Value, String> {
    match ty {
        Type::Any => Ok(value),
        Type::Optional(inner) => {
            if value.is_null() {
                Ok(value)
            } else {
                bind_typed_value(value, inner)
            }
        }
        Type::Union(ts) => {
            for branch in ts {
                if check_value(&value, branch).is_ok() {
                    return bind_typed_value(value, branch);
                }
            }
            check_value(&value, ty)?;
            Ok(value)
        }
        Type::Record(fields) if !fields.is_empty() => bind_record(value, fields, None),
        Type::Record(_) => {
            check_value(&value, ty)?;
            Ok(value)
        }
        Type::List(inner) => {
            let mut v = value;
            if let Value::Str(s) = &v {
                if !crate::lang::strict::types_strict() {
                    if let Some(parsed) = is_json_result(s) {
                        v = parsed;
                    }
                }
            }
            check_value(&v, ty)?;
            match &v {
                Value::List(list) => {
                    let mut items = Vec::with_capacity(list.len());
                    for (i, item) in list.iter().enumerate() {
                        items.push(
                            bind_typed_value(item, inner).map_err(|e| format!("[{}] {}", i, e))?,
                        );
                    }
                    Ok(Value::list(items))
                }
                _ => Ok(v),
            }
        }
        Type::Map(_, value_ty) if needs_bind(value_ty) => {
            let mut v = value;
            if let Value::Str(s) = &v {
                if !crate::lang::strict::types_strict() {
                    if let Some(parsed) = is_json_result(s) {
                        v = parsed;
                    }
                }
            }
            check_value(&v, ty)?;
            match &v {
                Value::Map(m) => {
                    let mut nm = IndexMap::with_capacity(m.len());
                    for (key, item) in m.iter() {
                        let bound = bind_typed_value(item, value_ty)
                            .map_err(|e| format!("键「{}」{}", key, e))?;
                        nm.insert(key, bound);
                    }
                    Ok(Value::map(nm))
                }
                _ => Ok(v),
            }
        }
        _ => {
            check_value(&value, ty)?;
            Ok(value)
        }
    }
}

/// 按具名结构体 schema 校验并绑定（`$创建JSON` 使用）。
pub fn bind_struct_named(value: Value, schema: Arc<StructSchema>) -> Result<Value, String> {
    let ty = Type::Record(schema.fields.clone());
    let v = match &value {
        Value::Str(s) => match is_json_result(s).filter(|_| !crate::lang::strict::types_strict()) {
            Some(parsed) => parsed,
            None => {
                check_value(&value, &ty)?;
                return Ok(value);
            }
        },
        _ => value,
    };
    check_value(&v, &ty)?;
    let Value::Map(m) = &v else {
        return Ok(v);
    };
    let mut nm = IndexMap::with_capacity(m.len());
    for (key, child) in m.iter() {
        let bound = match schema.field_type(&key) {
            Some(field_ty) => bind_typed_value(child, field_ty)
                .map_err(|e| format!("字段「{}」{}", key, e))?,
            None => child,
        };
        nm.insert(key, bound);
    }
    Ok(Value::Map(SharedMap::from_map_with_schema(nm, schema)))
}

fn bind_record(
    value: Value,
    fields: &[(String, Type)],
    name: Option<&str>,
) -> Result<Value, String> {
    let v = match &value {
        Value::Str(s) => match is_json_result(s).filter(|_| !crate::lang::strict::types_strict()) {
            Some(parsed) => parsed,
            None => {
                check_value(&value, &Type::Record(fields.to_vec()))?;
                return Ok(value);
            }
        },
        _ => value,
    };
    check_value(&v, &Type::Record(fields.to_vec()))?;
    let Value::Map(m) = &v else {
        return Ok(v);
    };
    let schema = match m.schema() {
        Some(existing) if existing.fields == fields => existing.clone(),
        _ => StructSchema::new(name.unwrap_or_default(), fields.to_vec()),
    };
    let mut nm = IndexMap::with_capacity(m.len());
    for (key, child) in m.iter() {
        let bound = match fields.iter().find(|(n, _)| *n == key) {
            Some((_, field_ty)) => bind_typed_value(child, field_ty)
                .map_err(|e| format!("字段「{}」{}", key, e))?,
            None => child,
        };
        nm.insert(key, bound);
    }
    Ok(Value::Map(SharedMap::from_map_with_schema(nm, schema)))
}

/// 给结构体模板 / 副本挂上 schema：只补类型、不校验缺字段（模板允许缺必填字段）。
pub fn attach_loose(value: Value, schema: Arc<StructSchema>) -> Value {
    let Value::Map(m) = &value else {
        return value;
    };
    if let Some(existing) = m.schema() {
        if existing.fields == schema.fields {
            return value;
        }
    }
    let mut nm = IndexMap::with_capacity(m.len());
    for (key, child) in m.iter() {
        let bound = match schema.field_type(&key) {
            Some(field_ty) => attach_loose_typed(child, field_ty),
            None => child,
        };
        nm.insert(key, bound);
    }
    Value::Map(SharedMap::from_map_with_schema(nm, schema))
}

fn attach_loose_typed(value: Value, ty: &Type) -> Value {
    match ty {
        Type::Record(fields) if !fields.is_empty() => {
            attach_loose(value, StructSchema::new("", fields.clone()))
        }
        Type::Optional(inner) => {
            if value.is_null() {
                value
            } else {
                attach_loose_typed(value, inner)
            }
        }
        Type::Union(ts) => ts
            .iter()
            .find(|branch| check_value(&value, branch).is_ok())
            .map(|branch| attach_loose_typed(value.clone(), branch))
            .unwrap_or(value),
        Type::List(inner) => match &value {
            Value::List(list) => {
                Value::list(list.iter().map(|item| attach_loose_typed(item, inner)).collect())
            }
            _ => value,
        },
        Type::Map(_, value_ty) if needs_bind(value_ty) => match &value {
            Value::Map(m) => {
                let mut nm = IndexMap::with_capacity(m.len());
                for (key, child) in m.iter() {
                    nm.insert(key, attach_loose_typed(child, value_ty));
                }
                Value::map(nm)
            }
            _ => value,
        },
        _ => value,
    }
}

/// 给结构体根值挂具名 schema（`let x=@用户:…` / `@[]用户` 类型标注用）。
pub fn label_struct_value(value: Value, name: &str, fields: &[(String, Type)]) -> Value {
    if fields.is_empty() {
        return value;
    }
    match &value {
        Value::Map(m) => {
            let mut nm = IndexMap::with_capacity(m.len());
            for (key, child) in m.iter() {
                nm.insert(key, child);
            }
            Value::Map(SharedMap::from_map_with_schema(
                nm,
                StructSchema::new(name, fields.to_vec()),
            ))
        }
        Value::List(list) => Value::list(
            list.iter()
                .map(|item| label_struct_value(item, name, fields))
                .collect(),
        ),
        _ => value,
    }
}

/// 路径写入检查：在结构体 / 嵌套结构上校验键存在并按字段类型校验、绑定叶子值。
/// 普通 JSON 容器保持旧行为（原样返回叶子值）。
pub fn check_set_path(data: &Value, keys: &[String], leaf: Value) -> Result<Value, String> {
    walk_typed_path(data, keys, leaf, LeafMode::Set)
}

/// 路径追加检查：字段必须存在，且数组字段按元素类型校验叶子值。
pub fn check_append_path(data: &Value, keys: &[String], leaf: Value) -> Result<Value, String> {
    walk_typed_path(data, keys, leaf, LeafMode::Append)
}

/// 路径删除检查：结构体字段不能删除，未知字段直接报错。
pub fn check_delete_path(data: &Value, keys: &[String]) -> Result<(), String> {
    let mut cur = data.clone();
    let mut expected: Option<Type> = None;
    let mut i = 0usize;
    while i < keys.len() {
        let key = &keys[i];
        let last = i + 1 == keys.len();
        match cur.clone() {
            Value::Str(s) => {
                if let Some(parsed) = is_json_result(&s) {
                    cur = parsed;
                    continue;
                }
                return Ok(());
            }
            Value::Map(m) => {
                if let Some(schema) = effective_schema(&m, expected.as_ref()) {
                    let Some(field_ty) = schema.field_type(key) else {
                        return Err(format!("{}没有字段「{}」", schema.label(), key));
                    };
                    let field_ty = field_ty.clone();
                    if last {
                        return Err(format!("{}的字段「{}」不能删除", schema.label(), key));
                    }
                    let Some(child) = m.get(key) else {
                        return Ok(());
                    };
                    if child.is_null() {
                        return Ok(());
                    }
                    cur = child;
                    expected = Some(field_ty);
                } else {
                    if last {
                        return Ok(());
                    }
                    let Some(child) = m.get(key) else {
                        return Ok(());
                    };
                    cur = child;
                    expected = None;
                }
            }
            Value::List(list) => {
                let Ok(idx) = key.parse::<usize>() else {
                    return Ok(());
                };
                if last {
                    return Ok(());
                }
                let Some(child) = list.get(idx) else {
                    return Ok(());
                };
                cur = child;
                expected = list_element_type(expected.as_ref());
            }
            _ => return Ok(()),
        }
        i += 1;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum LeafMode {
    Set,
    Append,
}

fn walk_typed_path(
    data: &Value,
    keys: &[String],
    leaf: Value,
    mode: LeafMode,
) -> Result<Value, String> {
    let mut cur = data.clone();
    let mut expected: Option<Type> = None;
    let mut i = 0usize;
    while i < keys.len() {
        let key = &keys[i];
        let last = i + 1 == keys.len();
        match cur.clone() {
            Value::Str(s) => {
                if let Some(parsed) = is_json_result(&s) {
                    cur = parsed;
                    continue;
                }
                return Ok(leaf);
            }
            Value::Map(m) => {
                if let Some(schema) = effective_schema(&m, expected.as_ref()) {
                    let Some(field_ty) = schema.field_type(key) else {
                        return Err(format!("{}没有字段「{}」", schema.label(), key));
                    };
                    let field_ty = field_ty.clone();
                    if last {
                        return match mode {
                            LeafMode::Set => bind_at(leaf, &field_ty, &format!("字段「{}」", key)),
                            LeafMode::Append => append_at(leaf, &field_ty, key),
                        };
                    }
                    let next_key = &keys[i + 1];
                    let Some(child) = m.get(key) else {
                        return Err(format!(
                            "{}的字段「{}」不存在，无法写入子字段「{}」",
                            schema.label(),
                            key,
                            next_key
                        ));
                    };
                    if child.is_null() {
                        return Err(format!(
                            "{}的字段「{}」为空，无法写入子字段「{}」",
                            schema.label(),
                            key,
                            next_key
                        ));
                    }
                    cur = child;
                    expected = Some(field_ty);
                } else {
                    if last {
                        return Ok(leaf);
                    }
                    match m.get(key) {
                        Some(child) => {
                            cur = child;
                            expected = None;
                        }
                        None => return Ok(leaf),
                    }
                }
            }
            Value::List(list) => {
                let idx = key
                    .parse::<usize>()
                    .map_err(|_| format!("数组索引无效：{}", key))?;
                let elem_ty = list_element_type(expected.as_ref());
                if last {
                    return match elem_ty {
                        Some(elem_ty) => match mode {
                            LeafMode::Set => bind_at(leaf, &elem_ty, &format!("[{}] ", idx)),
                            LeafMode::Append => match append_target(&elem_ty) {
                                AppendTarget::List(inner) => {
                                    bind_at(leaf, &inner, &format!("[{}] ", idx))
                                }
                                AppendTarget::Any => Ok(leaf),
                                AppendTarget::Text => Ok(Value::Str(any_to_string(&leaf))),
                                AppendTarget::Denied => {
                                    Err(format!("数组元素 [{}] 不是数组，不能追加", idx))
                                }
                            },
                        },
                        None => Ok(leaf),
                    };
                }
                let Some(child) = list.get(idx) else {
                    return Err(format!("数组下标越界：{}", idx));
                };
                cur = child;
                expected = elem_ty;
            }
            _ => return Ok(leaf),
        }
        i += 1;
    }
    Ok(leaf)
}

/// 当前映射的有效 schema：优先值本身携带的，其次按期望类型里的结构字段构造。
fn effective_schema(m: &SharedMap, expected: Option<&Type>) -> Option<Arc<StructSchema>> {
    if let Some(schema) = m.schema() {
        return Some(schema.clone());
    }
    expected
        .and_then(record_fields)
        .map(|fields| StructSchema::new("", fields.to_vec()))
}

fn list_element_type(expected: Option<&Type>) -> Option<Type> {
    match expected? {
        Type::List(inner) => Some((**inner).clone()),
        Type::Optional(inner) => list_element_type(Some(inner)),
        Type::Union(ts) => ts.iter().find_map(|branch| match branch {
            Type::List(sub) => Some((**sub).clone()),
            _ => None,
        }),
        _ => None,
    }
}

fn bind_at(leaf: Value, ty: &Type, ctx: &str) -> Result<Value, String> {
    let leaf = coerce_text_leaf(leaf, ty);
    bind_typed_value(leaf, ty).map_err(|e| format!("{ctx}{e}"))
}

enum AppendTarget {
    /// 数组字段：追加元素的类型。
    List(Type),
    /// 任意 / JSON 字段：不校验。
    Any,
    /// 文本字段：按文本拼接（兼容 `变量.字段+:值` 旧写法）。
    Text,
    /// 标量 / 对象字段：不能追加。
    Denied,
}

fn append_target(ty: &Type) -> AppendTarget {
    match ty {
        Type::List(inner) => AppendTarget::List((**inner).clone()),
        Type::Optional(inner) => append_target(inner),
        Type::Any | Type::Json => AppendTarget::Any,
        Type::Text => AppendTarget::Text,
        Type::Union(ts) => {
            if let Some(inner) = ts.iter().find_map(|branch| match branch {
                Type::List(sub) => Some((**sub).clone()),
                _ => None,
            }) {
                AppendTarget::List(inner)
            } else if ts
                .iter()
                .any(|branch| matches!(branch, Type::Any | Type::Json))
            {
                AppendTarget::Any
            } else if ts.iter().any(|branch| matches!(branch, Type::Text)) {
                AppendTarget::Text
            } else {
                AppendTarget::Denied
            }
        }
        _ => AppendTarget::Denied,
    }
}

fn append_at(leaf: Value, ty: &Type, key: &str) -> Result<Value, String> {
    match append_target(ty) {
        AppendTarget::List(inner) => {
            bind_at(leaf, &inner, &format!("字段「{}」", key))
        }
        AppendTarget::Any => Ok(leaf),
        AppendTarget::Text => Ok(Value::Str(any_to_string(&leaf))),
        AppendTarget::Denied => Err(format!("字段「{}」不是数组，不能追加", key)),
    }
}
