//! JSON 类内置函数。

use std::collections::HashSet;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use serde_json::Value as J;

use crate::builtins::{err, reg};
use crate::inputs::DicInputs;
use crate::value::Value;

// ===================== 通用工具 =====================

fn to_json_str(v: &J) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn parse(raw: &str) -> Option<J> {
    serde_json::from_str::<J>(raw).ok()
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

// ===================== 重名 JSON 解析 =====================

/// 解析含重名 key 的 JSON：重名的值合并为数组。
fn parse_dup(raw: &str) -> Option<J> {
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

// ===================== 各函数实现 =====================

/// JSON解析 / json解析
fn query_json(d: &mut DicInputs) -> crate::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let mut obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
    for key in d.inputs.string(2).split("->") {
        let cur = std::mem::replace(&mut obj, J::Null);
        obj = match cur {
            J::String(s) => {
                // 字符串直接退出
                return Ok(str_value(s));
            }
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
    match obj {
        J::String(s) => Ok(str_value(s)),
        other => Ok(str_value(to_json_str(&other))),
    }
}

/// JSON判断
fn is_json_fn(d: &mut DicInputs) -> crate::error::Result<Value> {
    let ok = parse(&d.inputs.string(1)).is_some();
    Ok(str_value(if ok { "true" } else { "false" }))
}

/// JSON存 / JSON存字
fn json_set_impl(d: &mut DicInputs, as_string: bool) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
    let mut keys = d.inputs.string_after_list(2);
    if keys.len() > 1 {
        keys.truncate(keys.len() - 1);
    }
    let value_idx = std::cmp::max(d.inputs.len(), 3);
    let value = d.inputs.string(value_idx);
    let updated =
        crate::interp::json_set_value(crate::util::json_to_value(&obj), &keys, &value, as_string);
    Ok(str_value(to_json_str(&crate::util::value_to_json(
        &updated,
    ))))
}

/// JSON追加 / JSON追加字
fn json_add_impl(d: &mut DicInputs, as_string: bool) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let mut obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };

    if obj.is_object() {
        let keys: Vec<String> = d.inputs.string(2).split('.').map(String::from).collect();
        let last_val = if d.inputs.len() > 2 {
            if as_string {
                J::String(d.inputs.string(3))
            } else {
                let s3 = d.inputs.string(3);
                parse(&s3).unwrap_or(J::String(s3))
            }
        } else if as_string {
            J::String(String::new())
        } else {
            J::Null
        };
        let last_idx = keys.len().saturating_sub(1);
        {
            let mut cur: &mut J = &mut obj;
            for (i, key) in keys.iter().enumerate() {
                if i == last_idx {
                    if let J::Object(m) = cur {
                        m.insert(key.clone(), last_val.clone());
                    }
                    break;
                }
                let m = match cur {
                    J::Object(m) => m,
                    _ => return Err(err("路径中存在非对象类型")),
                };
                if !m.contains_key(key) {
                    m.insert(key.clone(), J::Object(serde_json::Map::new()));
                }
                let next = m.get_mut(key).unwrap();
                if !next.is_object() {
                    return Err(err("路径中存在非对象类型"));
                }
                cur = next;
            }
        }
        return Ok(str_value(to_json_str(&obj)));
    }

    if obj.is_array() {
        let s2 = d.inputs.string(2);
        let val = if as_string {
            J::String(s2)
        } else {
            parse(&s2).unwrap_or(J::String(s2))
        };
        if let J::Array(a) = &mut obj {
            a.push(val);
        }
        return Ok(str_value(to_json_str(&obj)));
    }

    Err(err("JSON追加仅支持对象或数组"))
}

/// JSON删
fn json_delete(d: &mut DicInputs) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let mut obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };

    if obj.is_object() {
        let keys: Vec<String> = d.inputs.string(2).split('.').map(String::from).collect();
        let last_idx = keys.len().saturating_sub(1);
        {
            let mut cur: &mut J = &mut obj;
            for (i, key) in keys.iter().enumerate() {
                if i == last_idx {
                    if let J::Object(m) = cur {
                        m.shift_remove(key);
                    }
                    break;
                }
                let m = match cur {
                    J::Object(m) => m,
                    _ => return Err(err("路径中存在非对象类型")),
                };
                match m.get_mut(key) {
                    Some(next) => {
                        if !next.is_object() {
                            return Err(err("路径中存在非对象类型"));
                        }
                        cur = next;
                    }
                    None => return Err(err("路径不存在")),
                }
            }
        }
        return Ok(str_value(to_json_str(&obj)));
    }

    if obj.is_array() {
        let key = d.inputs.string(2);
        if let J::Array(a) = &mut obj {
            if index_in(&key, a.len()) {
                a.remove(key.parse::<usize>().unwrap());
                return Ok(str_value(to_json_str(&obj)));
            }
        }
        return Err(err("数组索引无效"));
    }

    Err(err("JSON删仅支持对象或数组"))
}

/// JSON存在
fn json_is_key(d: &mut DicInputs) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Ok(str_value("false"));
    }
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Ok(str_value("false")),
    };
    let path = d.inputs.string(2);
    let keys: Vec<&str> = path.split('.').collect();
    let mut cur = &obj;
    for (i, key) in keys.iter().enumerate() {
        let last = i == keys.len() - 1;
        match cur {
            J::Object(m) => match m.get(*key) {
                Some(next) => {
                    if last {
                        return Ok(str_value("true"));
                    }
                    cur = next;
                }
                None => return Ok(str_value("false")),
            },
            J::Array(a) => {
                if !index_in(key, a.len()) {
                    return Ok(str_value("false"));
                }
                if last {
                    return Ok(str_value("true"));
                }
                cur = &a[key.parse::<usize>().unwrap()];
            }
            _ => return Ok(str_value("false")),
        }
    }
    Ok(str_value("false"))
}

/// JSON长度
fn json_len(d: &mut DicInputs) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
    let n = match &obj {
        J::Object(m) => m.len(),
        J::Array(a) => a.len(),
        _ => 0,
    };
    Ok(str_value(n.to_string()))
}

/// JSON全部键
fn json_keys(d: &mut DicInputs) -> crate::error::Result<Value> {
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Ok(str_value("[]"));
    }
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
    match obj {
        J::Object(m) => {
            let mut keys: Vec<String> = m.keys().cloned().collect();
            keys.sort();
            let arr: Vec<J> = keys.into_iter().map(J::String).collect();
            Ok(str_value(to_json_str(&J::Array(arr))))
        }
        J::Array(a) => {
            let arr: Vec<J> = (0..a.len()).map(|i| J::Number(i.into())).collect();
            Ok(str_value(to_json_str(&J::Array(arr))))
        }
        _ => Ok(str_value("[]")),
    }
}

/// JSON美化
fn json_pretty_print(d: &mut DicInputs) -> crate::error::Result<Value> {
    if d.inputs.len() != 1 && d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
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
fn json_query_by_name(d: &mut DicInputs) -> crate::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let obj: J = match parse_dup(&d.inputs.string(1)) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };
    let keys: Vec<String> = d.inputs.string(2).split("->").map(String::from).collect();

    let mut result = obj.clone();

    if let J::Array(data) = &obj {
        if let Ok(idx) = keys[0].parse::<i64>() {
            // 第一段是数字 → 按索引访问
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
            // 否则按 key=value 匹配
            if keys.len() < 2 {
                return Err(err("数组查询至少需要 键->值"));
            }
            let seek_key = &keys[0];
            let seek_val = &keys[1];
            for elem in data {
                if let J::Object(m) = elem {
                    if let Some(v) = m.get(seek_key) {
                        if crate::util::any_is_string(&crate::util::json_to_value(v)) == *seek_val {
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
        // 非数组，等同于 JSON解析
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
fn json_find(d: &mut DicInputs, mode: FindMode) -> crate::error::Result<Value> {
    let obj: J = match parse(&d.inputs.string(1)) {
        Some(v) => v,
        None => return Ok(str_value("-1")),
    };
    let target = d.inputs.string(2);
    let re = match mode {
        FindMode::Regex => match regex::Regex::new(&target) {
            Ok(r) => Some(r),
            Err(_) => return Ok(str_value("-1")),
        },
        _ => None,
    };
    let matches = |val: &J| -> bool {
        let s = crate::util::any_to_string(&crate::util::json_to_value(val));
        match mode {
            FindMode::Exact => s == target,
            FindMode::Fuzzy => s.contains(&target),
            FindMode::Regex => re.as_ref().map(|r| r.is_match(&s)).unwrap_or(false),
        }
    };
    match &obj {
        J::Object(m) => {
            for (k, v) in m {
                if matches(v) {
                    return Ok(str_value(k.clone()));
                }
            }
        }
        J::Array(a) => {
            for (i, v) in a.iter().enumerate() {
                if matches(v) {
                    return Ok(str_value(i.to_string()));
                }
            }
        }
        _ => {}
    }
    Ok(str_value("-1"))
}

/// JSON拆分
fn json_split(d: &mut DicInputs) -> crate::error::Result<Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let raw = d.inputs.string(1);
    if raw.is_empty() {
        return Err(err("不是json格式"));
    }
    let n: i64 = d.inputs.string(2).parse::<i64>().unwrap_or(0);
    if n <= 0 {
        return Err(err("拆分数量必须为正整数"));
    }
    let n = n as usize;
    let obj: J = match parse(&raw) {
        Some(v) => v,
        None => return Err(err("不是json格式")),
    };

    let mut result: Vec<J> = Vec::new();
    match &obj {
        J::Array(a) => {
            let mut i = 0;
            while i < a.len() {
                let end = (i + n).min(a.len());
                result.push(J::Array(a[i..end].to_vec()));
                i += n;
            }
        }
        J::Object(m) => {
            let mut keys: Vec<String> = m.keys().cloned().collect();
            keys.sort();
            let mut i = 0;
            while i < keys.len() {
                let end = (i + n).min(keys.len());
                let mut chunk = serde_json::Map::new();
                for k in &keys[i..end] {
                    chunk.insert(k.clone(), m.get(k).unwrap().clone());
                }
                result.push(J::Object(chunk));
                i += n;
            }
        }
        _ => return Err(err("JSON拆分仅支持对象或数组")),
    }
    Ok(str_value(to_json_str(&J::Array(result))))
}

// ===================== 注册 =====================

pub fn register() {
    reg("JSON解析", 2, false, query_json);
    reg("json解析", 2, false, query_json);
    reg("JSON判断", 1, false, is_json_fn);
    reg("JSON存", 2, true, |d| json_set_impl(d, false));
    reg("JSON存字", 2, true, |d| json_set_impl(d, true));
    reg("JSON追加", 3, false, |d| json_add_impl(d, false));
    reg("JSON追加字", 3, false, |d| json_add_impl(d, true));
    reg("JSON删", 2, false, json_delete);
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
}
