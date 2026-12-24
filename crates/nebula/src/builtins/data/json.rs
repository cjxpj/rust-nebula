use std::collections::HashSet;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use serde_json::Value as J;

use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

fn to_json_str(v: &J) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn parse(raw: &str) -> Option<J> {
    // 解析树可能远大于输入；入口先拦超长文本，保持“无效 JSON 返回 None”的旧契约。
    crate::security::limits::check(raw.len(), "JSON 解析").ok()?;
    serde_json::from_str::<J>(raw).ok()
}

/// 参数是否为空（未提供 / 空字符串）；真实结构一律视为非空。
fn is_empty_arg(d: &DicInputs, i: usize) -> bool {
    match d.inputs.get(i) {
        None => true,
        Some(Value::Str(s)) => s.is_empty(),
        _ => false,
    }
}

/// 参数值 → 真实 JSON 结构：原样 JSON 框存下的 Map / List / 标量直接返回，字符串按 JSON 文本解析，其余类型取文本视图再解析。
fn json_input(d: &DicInputs, i: usize) -> Option<Value> {
    match d.inputs.get(i)? {
        v @ (Value::Map(_)
        | Value::List(_)
        | Value::Tuple(_)
        | Value::Null
        | Value::Bool(_)
        | Value::Number(_)) => Some(match v {
            // 参数组按数组读取：元组在 JSON 里当作数组处理。
            Value::Tuple(items) => Value::list((**items).clone()),
            other => other.clone(),
        }),
        v => parse(&crate::runtime::core::value::convert::any_to_string(v)).map(|j| crate::runtime::core::value::convert::json_to_value(&j)),
    }
}

/// 参数值 → serde_json::Value（规则同 [json_input]，不保留类实例等非 JSON 值）。
fn json_input_j(d: &DicInputs, i: usize) -> Option<J> {
    match d.inputs.get(i)? {
        Value::Str(s) => parse(s),
        v @ (Value::Map(_)
        | Value::List(_)
        | Value::Tuple(_)
        | Value::Null
        | Value::Bool(_)
        | Value::Number(_)) => Some(crate::runtime::core::value::convert::value_to_json(v)),
        v => parse(&crate::runtime::core::value::convert::any_to_string(v)),
    }
}

fn str_value(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

/// 判断索引字符串并做非负越界检查。
fn index_in(key: &str, len: usize) -> bool {
    match key.parse::<i64>() {
        Ok(i) => i >= 0 && (i as usize) < len,
        Err(_) => false,
    }
}

const PATH_SEP: &str = ".";

/// 多级键路径：按 . 拆分。
fn split_path(_d: &DicInputs, path: &str) -> Vec<String> {
    path.split(PATH_SEP).map(String::from).collect()
}

/// 解析含重名 key 的 JSON：重名的值合并为数组。
fn parse_dup(raw: &str) -> Option<J> {
    crate::security::limits::check(raw.len(), "JSON 解析").ok()?;
    let mut de = serde_json::Deserializer::from_str(raw);
    DupValue::deserialize(&mut de).ok().map(|d| d.0)
}

struct DupValue(J);

impl<'de> Deserialize<'de> for DupValue {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        d.deserialize_any(DupVisitor).map(DupValue)
    }
}

struct DupVisitor;

impl<'de> Visitor<'de> for DupVisitor {
    type Value = J;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(J::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(J::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(J::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
        Ok(serde_json::Number::from_f64(v)
            .map(J::Number)
            .unwrap_or(J::Null))
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(J::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(J::String(v))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(J::Null)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(J::Null)
    }

    fn visit_some<D>(self, d: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        d.deserialize_any(DupVisitor)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut arr = Vec::new();
        while let Some(elem) = seq.next_element::<DupValue>()? {
            arr.push(elem.0);
        }
        Ok(J::Array(arr))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut obj = serde_json::Map::new();
        let mut dup: HashSet<String> = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            // arbitrary_precision 下小数族数字以特殊单键 map 形式传入，还原为原始数字。
            if key == "$serde_json::private::Number" {
                let raw: String = map.next_value()?;
                return serde_json::from_str::<J>(&raw).map_err(serde::de::Error::custom);
            }
            let val = map.next_value::<DupValue>()?.0;
            if let Some(existing) = obj.get_mut(&key) {
                if dup.contains(&key) {
                    if let J::Array(a) = existing {
                        a.push(val);
                    }
                } else {
                    let old = existing.take();
                    *existing = J::Array(vec![old, val]);
                    dup.insert(key);
                }
            } else {
                obj.insert(key, val);
            }
        }
        Ok(J::Object(obj))
    }
}

/// JSON解析 / json解析：参数 1 是 JSON，参数 2.. 每个参数是一层键（字面键，不按 . 拆分）。
fn query_json(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    let len = d.inputs.len();
    if len < 2 {
        return Err(err("参数错误"));
    }
    let keys: Vec<String> = (2..=len).map(|i| d.inputs.string(i)).collect();
    let mut input = d.inputs.get_cloned(1);
    if let Value::Tuple(items) = input {
        input = Value::list((*items).clone());
    }
    if matches!(input, Value::Map(_) | Value::List(_)) {
        let mut cur = input;
        for key in &keys {
            cur = match cur {
                Value::Map(m) => match m.get(key.as_str()) {
                    Some(v) => v,
                    None => return Ok(str_value(String::new())),
                },
                Value::List(l) => match key.parse::<usize>().ok().and_then(|i| l.get(i)) {
                    Some(v) => v,
                    None => return Ok(str_value(String::new())),
                },
                Value::Str(s) => return Ok(Value::Str(s)),
                other => return Ok(other),
            };
        }
        return Ok(cur);
    }
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let mut obj = match parse(&raw) {
        Some(v) => crate::runtime::core::value::convert::json_to_value(&v),
        None => return Err(err("不是json格式")),
    };
    for key in &keys {
        let cur = std::mem::replace(&mut obj, Value::Null);
        obj = match cur {
            Value::Str(s) => {
                return Ok(str_value(s));
            }
            Value::Map(m) => match m.get(key.as_str()) {
                Some(v) => v,
                None => return Ok(str_value(String::new())),
            },
            Value::List(a) => match key.parse::<usize>().ok().and_then(|i| a.get(i)) {
                Some(v) => v,
                None => return Ok(str_value(String::new())),
            },
            other => other,
        };
    }
    match obj {
        Value::Str(s) => Ok(str_value(s)),
        Value::Number(n) => Ok(Value::number(n)),
        other @ (Value::Map(_) | Value::List(_)) => Ok(other),
        other => Ok(str_value(to_json_str(&crate::runtime::core::value::convert::value_to_json(&other)))),
    }
}

/// JSON判断
fn is_json_fn(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    let ok = json_input_j(d, 1).is_some();
    Ok(Value::Bool(ok))
}

/// JSON设置 / JSON设置文本：参数 2.. 每个参数是一层键（不再按 . 拆分），最后一个参数是值。
fn json_set_impl(d: &mut DicInputs, as_string: bool) -> crate::base::error::Result<Value> {
    let input = d.inputs.get_cloned(1);
    if matches!(input, Value::Tuple(_)) {
        return Err(err("参数组（元组）不可修改"));
    }
    let obj = match &input {
        Value::Map(_) | Value::List(_) => input,
        Value::Str(s) if s.is_empty() => return Err(err("不是json格式")),
        Value::Str(s) => match parse(s) {
            Some(v) => crate::runtime::core::value::convert::json_to_value(&v),
            None => return Err(err("不是json格式")),
        },
        other => other.clone(),
    };
    let len = d.inputs.len();
    if len < 3 {
        return Err(err("参数错误"));
    }
    let keys: Vec<String> = (2..len).map(|i| d.inputs.string(i)).collect();
    let value = d.inputs.get_cloned(len);
    let updated = crate::runtime::exec::interp::json_set_value_any(obj, &keys, &value, as_string);
    Ok(updated)
}

/// JSON追加 / JSON追加文本
fn json_add_impl(d: &mut DicInputs, as_string: bool) -> crate::base::error::Result<Value> {
    let input = d.inputs.get_cloned(1);
    if matches!(input, Value::Tuple(_)) {
        return Err(err("参数组（元组）不可修改"));
    }
    let obj = match &input {
        Value::Map(_) | Value::List(_) => input,
        Value::Str(s) if s.is_empty() => return Err(err("不是json格式")),
        Value::Str(s) => match parse(s) {
            Some(v) => crate::runtime::core::value::convert::json_to_value(&v),
            None => return Err(err("不是json格式")),
        },
        other => other.clone(),
    };
    let add_value = |d: &DicInputs, i: usize| -> Value {
        let v = if i <= d.inputs.len() {
            d.inputs.get_cloned(i)
        } else {
            Value::Str(String::new())
        };
        if as_string {
            return Value::Str(crate::runtime::core::value::convert::any_to_string(&v));
        }
        match v {
            Value::Str(s) => parse(&s)
                .map(|j| crate::runtime::core::value::convert::json_to_value(&j))
                .unwrap_or(Value::Str(s)),
            other => other,
        }
    };

    if let Value::Map(root) = &obj {
        let keys: Vec<String> = split_path(d, &d.inputs.string(2));
        let last_val = if d.inputs.len() > 2 {
            add_value(d, 3)
        } else if as_string {
            Value::Str(String::new())
        } else {
            Value::Null
        };
        let last_idx = keys.len().saturating_sub(1);
        let mut cur = root.clone();
        for (i, key) in keys.iter().enumerate() {
            if i == last_idx {
                cur.insert(key.clone(), last_val.clone());
                break;
            }
            let next = cur.get(key).unwrap_or(Value::Null);
            match next {
                Value::Map(m) => cur = m,
                Value::Null => {
                    let (next_val, next_map) = match Value::map_empty() {
                        Value::Map(m) => (Value::Map(m.clone()), m),
                        _ => unreachable!(),
                    };
                    cur.insert(key.clone(), next_val);
                    cur = next_map;
                }
                _ => return Err(err("路径中存在非对象类型")),
            }
        }
        return Ok(obj);
    }

    if let Value::List(root) = &obj {
        root.push(add_value(d, 2));
        return Ok(obj);
    }

    Err(err("JSON追加仅支持对象或数组"))
}

/// JSON删
fn json_delete(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    let input = d.inputs.get_cloned(1);
    if matches!(input, Value::Tuple(_)) {
        return Err(err("参数组（元组）不可修改"));
    }
    let obj = match &input {
        Value::Map(_) | Value::List(_) => input,
        Value::Str(s) if s.is_empty() => return Err(err("不是json格式")),
        Value::Str(s) => match parse(s) {
            Some(v) => crate::runtime::core::value::convert::json_to_value(&v),
            None => return Err(err("不是json格式")),
        },
        other => other.clone(),
    };

    if let Value::Map(root) = &obj {
        let keys: Vec<String> = split_path(d, &d.inputs.string(2));
        root.remove_path(&keys).map_err(err)?;
        return Ok(obj);
    }

    if let Value::List(root) = &obj {
        let key = d.inputs.string(2);
        if let Ok(idx) = key.parse::<usize>() {
            if root.remove(idx).is_some() {
                return Ok(obj);
            }
        }
        return Err(err("数组索引无效"));
    }

    Err(err("JSON删仅支持对象或数组"))
}

/// JSON存在
fn json_is_key(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    let Some(obj) = json_input(d, 1) else {
        return Ok(Value::Bool(false));
    };
    let path = d.inputs.string(2);
    let keys: Vec<String> = split_path(d, &path);
    let mut cur = obj;
    for (i, key) in keys.iter().enumerate() {
        let last = i == keys.len() - 1;
        match cur {
            Value::Map(m) => match m.get(key.as_str()) {
                Some(next) => {
                    if last {
                        return Ok(Value::Bool(true));
                    }
                    cur = next;
                }
                None => return Ok(Value::Bool(false)),
            },
            Value::List(a) => {
                let Ok(idx) = key.parse::<usize>() else {
                    return Ok(Value::Bool(false));
                };
                let Some(next) = a.get(idx) else {
                    return Ok(Value::Bool(false));
                };
                if last {
                    return Ok(Value::Bool(true));
                }
                cur = next;
            }
            _ => return Ok(Value::Bool(false)),
        }
    }
    Ok(Value::Bool(false))
}

/// JSON长度
fn json_len(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if is_empty_arg(d, 1) {
        return Err(err("不是json格式"));
    }
    let Some(obj) = json_input(d, 1) else {
        return Err(err("不是json格式"));
    };
    let n = match &obj {
        Value::Map(m) => m.len(),
        Value::List(a) => a.len(),
        _ => 0,
    };
    Ok(Value::number(n as f64))
}

/// JSON全部键
fn json_keys(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if is_empty_arg(d, 1) {
        return Ok(str_value("[]"));
    }
    let Some(obj) = json_input(d, 1) else {
        return Err(err("不是json格式"));
    };
    match obj {
        Value::Map(m) => {
            let mut keys: Vec<String> = m.keys();
            keys.sort();
            let arr: Vec<J> = keys.into_iter().map(J::String).collect();
            Ok(str_value(to_json_str(&J::Array(arr))))
        }
        Value::List(a) => {
            let arr: Vec<J> = (0..a.len()).map(|i| J::Number(i.into())).collect();
            Ok(str_value(to_json_str(&J::Array(arr))))
        }
        _ => Ok(str_value("[]")),
    }
}

/// JSON美化
fn json_pretty_print(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() != 1 && d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    if is_empty_arg(d, 1) {
        return Err(err("不是json格式"));
    }
    let Some(obj) = json_input(d, 1) else {
        return Err(err("不是json格式"));
    };
    let obj = crate::runtime::core::value::convert::value_to_json(&obj);
    let indent = if d.inputs.len() >= 2 {
        d.inputs.string(2)
    } else {
        "  ".to_string()
    };
    let mut buf: Vec<u8> = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    if obj.serialize(&mut ser).is_err() {
        return Err(err("美化失败"));
    }
    Ok(str_value(String::from_utf8_lossy(&buf).into_owned()))
}

/// JSON重名解析
fn json_query_by_name(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let obj: J = match d.inputs.get(1) {
        Some(v @ Value::Map(_)) | Some(v @ Value::List(_)) | Some(v @ Value::Tuple(_)) => {
            crate::runtime::core::value::convert::value_to_json(v)
        }
        _ => match parse_dup(&d.inputs.string(1)) {
            Some(v) => v,
            None => return Err(err("不是json格式")),
        },
    };
    let keys: Vec<String> = split_path(d, &d.inputs.string(2));

    let mut result = obj.clone();

    if let J::Array(data) = &obj {
        if let Ok(idx) = keys[0].parse::<i64>() {
            if idx < 0 || idx as usize >= data.len() {
                return Err(err("索引超出范围"));
            }
            let mut cur = data[idx as usize].clone();
            for k in &keys[1..] {
                let taken = std::mem::replace(&mut cur, J::Null);
                cur = match taken {
                    J::Object(m) => m.get(k).cloned().unwrap_or(J::Null),
                    J::Array(sub) => {
                        if index_in(k, sub.len()) {
                            sub[k.parse::<usize>().unwrap()].clone()
                        } else {
                            return Ok(str_value(String::new()));
                        }
                    }
                    _ => return Ok(str_value(String::new())),
                };
            }
            result = cur;
        } else {
            if keys.len() < 2 {
                return Err(err(format!("数组查询至少需要 键{}值", PATH_SEP)));
            }
            let seek_key = &keys[0];
            let seek_val = &keys[1];
            for elem in data {
                if let J::Object(m) = elem {
                    if let Some(v) = m.get(seek_key) {
                        if crate::runtime::core::value::convert::any_is_string(&crate::runtime::core::value::convert::json_to_value(v)) == *seek_val {
                            let mut cur = elem.clone();
                            for k in &keys[2..] {
                                let taken = std::mem::replace(&mut cur, J::Null);
                                cur = match taken {
                                    J::Object(mm) => mm.get(k).cloned().unwrap_or(J::Null),
                                    J::Array(sub) => {
                                        if index_in(k, sub.len()) {
                                            sub[k.parse::<usize>().unwrap()].clone()
                                        } else {
                                            return Ok(str_value(String::new()));
                                        }
                                    }
                                    _ => return Ok(str_value(String::new())),
                                };
                            }
                            result = cur;
                            break;
                        }
                    }
                }
            }
        }
    } else {
        let mut cur = obj.clone();
        for key in &keys {
            let taken = std::mem::replace(&mut cur, J::Null);
            cur = match taken {
                J::Object(m) => match m.get(key) {
                    Some(v) => v.clone(),
                    None => return Ok(str_value(String::new())),
                },
                J::Array(a) => {
                    if index_in(key, a.len()) {
                        a[key.parse::<usize>().unwrap()].clone()
                    } else {
                        return Ok(str_value(String::new()));
                    }
                }
                other => other,
            };
        }
        result = cur;
    }

    match result {
        J::String(s) => Ok(str_value(s)),
        J::Bool(b) => Ok(str_value(if b { "true" } else { "false" })),
        J::Object(_) | J::Array(_) => Ok(str_value(to_json_str(&result))),
        _ => Ok(str_value(String::new())),
    }
}

#[derive(Clone, Copy)]
enum FindMode {
    Exact,
    Fuzzy,
    Regex,
}

/// JSON查找文本 / JSON模糊查找文本 / JSON正则查找文本
fn json_find(d: &mut DicInputs, mode: FindMode) -> crate::base::error::Result<Value> {
    let Some(obj) = json_input(d, 1) else {
        return Ok(Value::number(-1.0));
    };
    let target = d.inputs.string(2);
    let re = match mode {
        // 与内置正则函数共用有界编译缓存；超长/非法模式保持旧的「无匹配 -1」语义。
        FindMode::Regex => match crate::base::regex_util::compile(&target) {
            Ok(r) => Some(r),
            Err(_) => return Ok(Value::number(-1.0)),
        },
        _ => None,
    };
    let matches = |val: &Value| -> crate::base::error::Result<bool> {
        let s = crate::runtime::core::value::convert::any_to_string(val);
        match mode {
            FindMode::Exact => Ok(s == target),
            FindMode::Fuzzy => Ok(s.contains(&target)),
            FindMode::Regex => {
                // 单个值也要有输入上限，避免对超大对象值做无界扫描。
                crate::base::regex_util::check_text(&s).map_err(err)?;
                Ok(re.as_ref().map(|r| r.is_match(&s)).unwrap_or(false))
            }
        }
    };
    match &obj {
        Value::Map(m) => {
            for (k, v) in m.iter() {
                if matches(&v)? {
                    return Ok(str_value(k));
                }
            }
        }
        Value::List(a) => {
            for (i, v) in a.iter().enumerate() {
                if matches(&v)? {
                    return Ok(Value::number(i as f64));
                }
            }
        }
        _ => {}
    }
    Ok(Value::number(-1.0))
}

/// JSON拆分
fn json_split(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    if is_empty_arg(d, 1) {
        return Err(err("不是json格式"));
    }
    let n = d
        .inputs
        .int_checked(2, 1, i64::MAX)
        .map_err(|_| err("拆分数量必须为正整数"))?;
    let n = n as usize;
    let Some(obj) = json_input(d, 1) else {
        return Err(err("不是json格式"));
    };

    let mut result: Vec<Value> = Vec::new();
    match &obj {
        Value::List(a) => {
            let items = a.snapshot();
            let mut i = 0;
            while i < items.len() {
                let end = (i + n).min(items.len());
                result.push(Value::list(items[i..end].to_vec()));
                i += n;
            }
        }
        Value::Map(m) => {
            let mut keys: Vec<String> = m.keys();
            keys.sort();
            let mut i = 0;
            while i < keys.len() {
                let end = (i + n).min(keys.len());
                let mut chunk = indexmap::IndexMap::new();
                for k in &keys[i..end] {
                    chunk.insert(k.clone(), m.get(k).unwrap());
                }
                result.push(Value::map(chunk));
                i += n;
            }
        }
        _ => return Err(err("JSON拆分仅支持对象或数组")),
    }
    Ok(str_value(to_json_str(&crate::runtime::core::value::convert::value_to_json(
        &Value::list(result),
    ))))
}

/// $校验JSON 值 schema$：按 JSON Schema 校验值。
///
/// 值：Map/List/标量原样使用；字符串先按 JSON 文本解析，解析失败则当作普通字符串。
/// schema：字符串必须是合法 JSON；Map/List/布尔等直接转换。
/// 返回 Map{有效: 布尔, 错误: 列表<Map{路径,规则,预期,实际}>, 截断: 布尔}。
fn json_validate(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let value = match d.inputs.get(1) {
        None => return Err(err("JSON校验缺少要校验的值")),
        Some(Value::Str(s)) => parse(s).unwrap_or_else(|| J::String(s.clone())),
        Some(v) => crate::runtime::core::value::convert::value_to_json(v),
    };
    let schema = match d.inputs.get(2) {
        None => return Err(err("JSON校验缺少 schema")),
        Some(Value::Str(raw)) => match parse(raw) {
            Some(parsed) => parsed,
            None => {
                return Err(err(format!("schema 不是合法 JSON：{}", short_text(raw))));
            }
        },
        Some(v) => crate::runtime::core::value::convert::value_to_json(v),
    };
    let compiled =
        crate::data::jsonschema::compile(&schema).map_err(|e| err(format!("JSON Schema 无效：{}", e)))?;
    let report = crate::data::jsonschema::validate(&value, &compiled, 0);
    let mut issues: Vec<Value> = Vec::new();
    for issue in &report.issues {
        let mut item = indexmap::IndexMap::new();
        item.insert("路径".to_string(), str_value(issue.pointer.clone()));
        item.insert("规则".to_string(), str_value(issue.rule.clone()));
        item.insert("预期".to_string(), str_value(issue.expected.clone()));
        item.insert("实际".to_string(), str_value(issue.actual.clone()));
        issues.push(Value::map(item));
    }
    let mut out = indexmap::IndexMap::new();
    out.insert("有效".to_string(), Value::Bool(report.valid));
    out.insert("错误".to_string(), Value::list(issues));
    out.insert("截断".to_string(), Value::Bool(report.truncated));
    Ok(Value::map(out))
}

/// 文本预览：最多 60 字符。
fn short_text(raw: &str) -> String {
    let mut out: String = raw.chars().take(60).collect();
    if raw.chars().count() > 60 {
        out.push('…');
    }
    out
}

/// $JSON模式 类型$：由类型表达式生成紧凑 JSON Schema 文本。
/// 把参数规范成结构值（Map / List）或按 JSON 文本解析；不可解析时报错。
fn json_obj_of(input: Value) -> crate::base::error::Result<Value> {
    match input {
        Value::Map(_) | Value::List(_) => Ok(input),
        Value::Tuple(items) => Ok(Value::list((*items).clone())),
        Value::Str(s) if s.is_empty() => Err(err("不是json格式")),
        Value::Str(s) => match parse(&s) {
            Some(v) => Ok(crate::runtime::core::value::convert::json_to_value(&v)),
            None => Err(err("不是json格式")),
        },
        other => Ok(other),
    }
}

/// JSON键删：按字面键删顶层字段；键不存在也算成功。
fn json_key_delete(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    let obj = json_obj_of(d.inputs.get_cloned(1))?;
    let key = d.inputs.string(2);
    if key.is_empty() {
        return Err(err("JSON键删：键不能为空"));
    }
    if let Value::Map(m) = &obj {
        m.remove(&key);
    }
    Ok(obj)
}

/// 元素与目标值是否相等：容器按 JSON 深度比较，空值单独判等，标量按文本或数值比较。
fn same_value(a: &Value, b: &Value) -> bool {
    use crate::runtime::core::value::convert::{
        any_to_string, is_json_result, json_value_eq, value_to_json,
    };
    let structured = |v: &Value| matches!(v, Value::List(_) | Value::Tuple(_) | Value::Map(_));
    if structured(a) || structured(b) {
        let normalize = |v: &Value| match v {
            Value::Str(s) => is_json_result(s)
                .map(|parsed| value_to_json(&parsed))
                .unwrap_or_else(|| value_to_json(v)),
            _ => value_to_json(v),
        };
        return json_value_eq(&normalize(a), &normalize(b));
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        _ => {
            let at = any_to_string(a);
            let bt = any_to_string(b);
            if at == bt {
                return true;
            }
            match (
                crate::runtime::core::value::number::parse(&at),
                crate::runtime::core::value::number::parse(&bt),
            ) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            }
        }
    }
}

/// JSON删值：删除数组中所有等于任一指定值的元素，共享列表就地修改。
fn json_delete_value(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() < 2 {
        return Err(err("缺少要删除的值"));
    }
    let input = d.inputs.get_cloned(1);
    if matches!(input, Value::Tuple(_)) {
        return Err(err("参数组（元组）不可修改"));
    }
    let targets: Vec<Value> = (2..=d.inputs.len())
        .map(|i| d.inputs.get_cloned(i))
        .collect();
    let obj = json_obj_of(input)?;
    match &obj {
        Value::List(list) => {
            let kept: Vec<Value> = list
                .snapshot()
                .into_iter()
                .filter(|item| !targets.iter().any(|t| same_value(item, t)))
                .collect();
            list.clear();
            list.extend(kept);
            Ok(obj)
        }
        _ => Err(err("JSON删值仅支持数组")),
    }
}

fn json_schema_of_type(d: &mut DicInputs) -> crate::base::error::Result<Value> {
    if d.inputs.len() != 1 {
        return Err(err("参数错误"));
    }
    let raw = d.inputs.string(1);
    if raw.trim().is_empty() {
        return Err(err("类型不能为空"));
    }
    let ty = crate::lang::types::parse_type(&raw).map_err(err)?;
    let schema = crate::data::jsonschema::from_type(&ty)
        .map_err(|e| err(format!("无法生成 JSON Schema：{}", e)))?;
    Ok(str_value(to_json_str(&schema)))
}

pub fn register() {
    reg("JSON解析", 2, true, query_json);
    reg("json解析", 2, true, query_json);
    reg("JSON判断", 1, false, is_json_fn);
    reg("JSON设置", 3, true, |d| json_set_impl(d, false));
    reg("JSON设置文本", 3, true, |d| json_set_impl(d, true));
    reg("JSON键删", 2, false, json_key_delete);
    reg("JSON追加", 3, false, |d| json_add_impl(d, false));
    reg("JSON追加文本", 3, false, |d| json_add_impl(d, true));
    reg("JSON删", 2, false, json_delete);
    reg("JSON删值", 2, true, json_delete_value);
    reg("JSON存在", 2, false, json_is_key);
    reg("JSON长度", 1, false, json_len);
    reg("JSON全部键", 1, false, json_keys);
    reg("JSON美化", 2, false, json_pretty_print);
    reg("JSON重名解析", 2, false, json_query_by_name);
    reg("JSON查找文本", 2, false, |d| {
        json_find(d, FindMode::Exact)
    });
    reg("JSON模糊查找文本", 2, false, |d| {
        json_find(d, FindMode::Fuzzy)
    });
    reg("JSON正则查找文本", 2, false, |d| {
        json_find(d, FindMode::Regex)
    });
    reg("JSON拆分", 2, false, json_split);
    reg("校验JSON", 2, false, json_validate);
    reg("json校验", 2, false, json_validate);
    reg("JSON模式", 1, false, json_schema_of_type);
    reg("json模式", 1, false, json_schema_of_type);
}
