//! 渐进类型：类型语法解析、运行期检查与函数参数校验。

use std::collections::HashMap;

use crate::runtime::core::inputs::{parse_param_spec, split_once_top_level, split_top_level};
use crate::runtime::core::value::{ErrorValue, Val, Value};

/// 支持的类型表达式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Any,
    Text,
    Number,
    /// 细化类型 `整数`：满足整数谓词的数值；`整数 → 数值` 是唯一隐式提升，反向需显式断言。
    Integer,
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
    /// 库作用域函数列表（类型写 `JSON{函数}`）：具名函数表，只能通过 `//@注入` 写入。
    FuncList,
    /// 多值返回：逗号分隔的多个类型，返回值须是 JSON 数组并逐项校验。
    Tuple(Vec<Type>),
    /// 结果值：`结果`（成功值任意）或 `结果<T>`（成功值须符合 T；失败侧固定为错误）。
    Result(Box<Type>),
    /// 结构化错误对象（`try=错:` 的绑定类型 / `ErrorValue`）。
    Error,
    Optional(Box<Type>),
    Union(Vec<Type>),
    /// 泛型类型变量（函数头 `<T>` 声明）；未绑定前按任意类型处理。
    Var(String),
}

/// 库作用域函数列表的类型写法。
pub const FUNC_LIST_TYPE: &str = "JSON{函数}";

impl Type {
    /// 用户可读的类型名，用于错误信息。
    pub fn display(&self) -> String {
        match self {
            Type::Any => "任意".to_string(),
            Type::Text => "文本".to_string(),
            Type::Number => "数值".to_string(),
            Type::Integer => "整数".to_string(),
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
                format!("@{{{}}}", body)
            }
            Type::Optional(t) => format!("{}?", t.display()),
            Type::Union(ts) => ts.iter().map(Type::display).collect::<Vec<_>>().join("|"),
            Type::Tuple(ts) => ts.iter().map(Type::display).collect::<Vec<_>>().join(", "),
            Type::Json => "JSON".to_string(),
            Type::Enum => "枚举".to_string(),
            Type::FuncList => FUNC_LIST_TYPE.to_string(),
            Type::Result(inner) => {
                if matches!(inner.as_ref(), Type::Any) {
                    "结果".to_string()
                } else {
                    format!("结果<{}>", inner.display())
                }
            }
            Type::Error => "错误".to_string(),
            Type::Var(name) => name.clone(),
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
        "数值" | "数字" | "number" | "Number" => Type::Number,
        "整数" | "integer" => Type::Integer,
        "布尔" | "开关" | "bool" | "boolean" | "Bool" => Type::Bool,
        "字节" | "byte" | "bytes" | "Bytes" => Type::Bytes,
        "时间" | "time" | "Time" => Type::Time,
        "空" | "null" | "Null" => Type::Null,
        "JSON" | "json" | "Json" | "任意JSON" | "任意json" => Type::Json,
        "枚举" | "enum" | "Enum" => Type::Enum,
        "结果" | "result" | "Result" => Type::Result(Box::new(Type::Any)),
        "错误" | "error" | "Error" => Type::Error,
        _ => return None,
    })
}

fn is_type_name(name: &str) -> bool {
    base_type(name.trim()).is_some()
}

fn parse_record(inner: &str, vars: &[String]) -> Result<Type, String> {
    let parts = split_top_level(inner, ',');
    let non_empty: Vec<&str> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    // 只有一个键且键是类型名时按映射处理，否则按结构处理。
    if non_empty.len() == 1 {
        if let Some((k, v)) = split_once_top_level(non_empty[0], ':') {
            if is_type_name(k) {
                return Ok(Type::Map(
                    Box::new(parse_type_in(k, vars)?),
                    Box::new(parse_type_in(v, vars)?),
                ));
            }
        }
    }
    parse_record_fields(inner, vars)
}

/// 按结构字段解析 `{名:类型, ...}`（`@{...}` 匿名结构固定走这里，不做映射判定）。
fn parse_record_fields(inner: &str, vars: &[String]) -> Result<Type, String> {
    let parts = split_top_level(inner, ',');
    let non_empty: Vec<&str> = parts.into_iter().filter(|p| !p.trim().is_empty()).collect();
    let mut fields = Vec::new();
    for part in non_empty {
        let part = part.trim();
        // `名?`：可缺省、任意类型（`名:任意?` 的简写）。
        if let Some(name) = part.strip_suffix('?') {
            if split_once_top_level(part, ':').is_none() {
                let name = name.trim();
                if name.is_empty() {
                    return Err("字段名不能为空".to_string());
                }
                fields.push((name.to_string(), Type::Optional(Box::new(Type::Any))));
                continue;
            }
        }
        let (name, ty) =
            split_once_top_level(part, ':').ok_or_else(|| format!("字段定义缺少冒号：{}", part))?;
        let name = name.trim();
        if name.is_empty() {
            return Err("字段名不能为空".to_string());
        }
        fields.push((name.to_string(), parse_type_in(ty, vars)?));
    }
    Ok(Type::Record(fields))
}

/// 解析类型表达式；未知类型/空类型返回可读错误。
pub fn parse_type(raw: &str) -> Result<Type, String> {
    parse_type_in(raw, &[])
}

/// 解析类型表达式，并允许 `vars` 里的泛型类型变量。
pub fn parse_type_in(raw: &str, vars: &[String]) -> Result<Type, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("类型为空".to_string());
    }
    // 顶层逗号表示多值返回：`=> 文本, 数值`（`{...}` / `[...]` 内的逗号不算）。
    let groups = split_top_level(s, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(parse_type_in(group, vars)?);
        }
        return Ok(Type::Tuple(ts));
    }
    if let Some(inner) = s.strip_suffix('?') {
        if inner.trim().is_empty() {
            return Err("类型为空".to_string());
        }
        return Ok(Type::Optional(Box::new(parse_type_in(inner, vars)?)));
    }
    let parts = split_top_level(s, '|');
    if parts.len() > 1 {
        let mut ts = Vec::new();
        for p in parts {
            ts.push(parse_type_in(p, vars)?);
        }
        return Ok(Type::Union(ts));
    }
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        return parse_type_in(&s[1..s.len() - 1], vars);
    }
    if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
        let inner = s[1..s.len() - 1].trim();
        return Ok(Type::List(Box::new(if inner.is_empty() {
            Type::Any
        } else {
            parse_type_in(inner, vars)?
        })));
    }
    // `@[文本]`：显式数组类型（`@[]` 保持任意对象数组），与 `[文本]` 同义。
    if s.starts_with("@[") && s.ends_with(']') && s.len() >= 3 {
        let inner = s[2..s.len() - 1].trim();
        return Ok(Type::List(Box::new(if inner.is_empty() {
            Type::Record(Vec::new())
        } else {
            parse_type_in(inner, vars)?
        })));
    }
    // `@{名:文本, 年龄:数值}`：匿名结构类型（与运行期 `@{}` 结构块一致），不做映射判定。
    if s.starts_with("@{") && s.ends_with('}') && s.len() >= 3 {
        return parse_record_fields(&s[2..s.len() - 1], vars);
    }
    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        return parse_record(&s[1..s.len() - 1], vars);
    }
    // `JSON{...}` / `JSON[...]`：显式声明 JSON 对象 / 数组类型，与 `{...}` / `[...]` 同义；
    // `JSON{文本}` 是 `JSON{文本:文本}` 的简写（键固定为文本，括号内只写值类型）；
    // `JSON{函数}` 是库作用域函数列表类型。
    for prefix in ["JSON", "json", "Json"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if rest.starts_with('{') && rest.ends_with('}') && rest.len() >= 2 {
                let inner = rest[1..rest.len() - 1].trim();
                if inner == "函数" {
                    return Ok(Type::FuncList);
                }
                if !inner.is_empty() && split_once_top_level(inner, ':').is_none() {
                    let val = parse_type_in(inner, vars)?;
                    return Ok(Type::Map(Box::new(Type::Text), Box::new(val)));
                }
                return parse_type_in(rest, vars);
            }
            if rest.starts_with('[') && rest.ends_with(']') && rest.len() >= 2 {
                return parse_type_in(rest, vars);
            }
        }
    }
    for prefix in ["结果<", "Result<", "result<"] {
        if let Some(inner) = s.strip_prefix(prefix).and_then(|r| r.strip_suffix('>')) {
            if inner.trim().is_empty() {
                return Err("类型为空".to_string());
            }
            return Ok(Type::Result(Box::new(parse_type_in(inner, vars)?)));
        }
    }
    if let Some(t) = base_type(s) {
        return Ok(t);
    }
    if vars.iter().any(|v| v == s) {
        return Ok(Type::Var(s.to_string()));
    }
    Err(format!("未知类型：{}", s))
}

/// 读类型表达式里的标识符（字母 / 数字 / 下划线，汉字算字母）：返回（名称, 字节长度）。
fn read_type_ident(s: &str) -> (&str, usize) {
    let mut end = 0usize;
    for c in s.chars() {
        if c.is_alphanumeric() || c == '_' {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    (&s[..end], end)
}

/// 把类型表达式里的结构体引用展开成可解析的结构类型文本。
///
/// 支持 `@名称`、`@[]名称`、`@名称[]`（数组），`@{}`（空对象）、`@[]`（对象数组）。
/// `resolve` 返回结构体类型；校验模式可返回空结构占位。
fn expand_struct_refs(raw: &str, resolve: &dyn Fn(&str) -> Option<Type>) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let c = raw[i..].chars().next().unwrap();
        if c != '@' {
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        let rest = &raw[i + 1..];
        if let Some(after) = rest.strip_prefix("[]") {
            let (name, used) = read_type_ident(after);
            if name.is_empty() {
                out.push_str("[{}]");
                i += 3;
                continue;
            }
            let ty = resolve(name).ok_or_else(|| format!("未知的结构体「{}」", name))?;
            out.push('[');
            out.push_str(&ty.display());
            out.push(']');
            i += 1 + 2 + used;
            continue;
        }
        // `@[类型]`：方括号内是结构体名或类型表达式（如 `@[用户]` / `@[文本]`）。
        if rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let inner = &rest[1..end];
                let expanded = match resolve(inner.trim()) {
                    Some(ty) => ty.display(),
                    None => expand_struct_refs(inner, resolve)?,
                };
                out.push('[');
                out.push_str(&expanded);
                out.push(']');
                i += 1 + end + 1;
                continue;
            }
        }
        if rest.starts_with("{}") {
            out.push_str("{}");
            i += 3;
            continue;
        }
        let (name, used) = read_type_ident(rest);
        if name.is_empty() {
            // 不是结构体引用（例如文本里的 `@`）：原样保留，交给类型解析报错。
            out.push('@');
            i += 1;
            continue;
        }
        let ty = resolve(name).ok_or_else(|| format!("未知的结构体「{}」", name))?;
        let mut next = i + 1 + used;
        if raw[next..].starts_with("[]") {
            out.push('[');
            out.push_str(&ty.display());
            out.push(']');
            next += 2;
        } else {
            out.push_str(&ty.display());
        }
        i = next;
    }
    Ok(out)
}

/// 类型文本是否是库作用域函数列表（`JSON{函数}`）。
pub fn is_func_list_type(raw: &str) -> bool {
    matches!(parse_type(raw), Ok(Type::FuncList))
}

/// 类型表达式是否可能合法：允许 `@结构体` 引用，但不知道结构体定义时按空结构占位。
///
/// 用于词法阶段判断 `名=类型:值` 是否是带类型标注的赋值；结构体是否存在留到运行期解析。
pub fn is_type_expr(raw: &str) -> bool {
    if parse_type(raw).is_ok() {
        return true;
    }
    if !raw.contains('@') {
        return false;
    }
    expand_struct_refs(raw, &|_| Some(Type::Record(Vec::new())))
        .map(|s| parse_type(&s).is_ok())
        .unwrap_or(false)
}

/// 解析带结构体引用的类型表达式：`@名称` / `@[]名称` / `@名称[]` 用 `structs` 里的结构体类型替换。
pub fn parse_type_with_structs(
    raw: &str,
    structs: &HashMap<String, Type>,
) -> Result<Type, String> {
    if let Ok(t) = parse_type(raw) {
        return Ok(t);
    }
    let expanded = expand_struct_refs(raw, &|name| structs.get(name).cloned())?;
    parse_type(&expanded)
}

/// 变量名是否可作为类型变量（标识符，且不是内置类型名）。
pub fn valid_type_var(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && !is_type_name(n)
        && n.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !n.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// 运行时值对应的类型（用于泛型绑定）。
pub fn value_type(v: &Value) -> Type {
    match v {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Bool,
        Value::Number(_) => Type::Number,
        Value::Str(_) => Type::Text,
        Value::Bytes(_) => Type::Bytes,
        Value::List(_) | Value::Tuple(_) => Type::List(Box::new(Type::Any)),
        Value::Map(_) => Type::Map(Box::new(Type::Text), Box::new(Type::Any)),
        Value::Time(_) => Type::Time,
        _ => Type::Any,
    }
}

/// 用实际值推断泛型类型变量的绑定（只绑定第一次出现的类型）。
pub fn bind_value(value: &Value, ty: &Type, bindings: &mut HashMap<String, Type>) {
    match ty {
        Type::Var(name) => {
            if !bindings.contains_key(name) {
                bindings.insert(name.clone(), value_type(value));
            }
        }
        Type::Optional(inner) => bind_value(value, inner, bindings),
        Type::List(inner) => {
            if let Some(list) = list_value(value) {
                for item in list.iter() {
                    bind_value(item, inner, bindings);
                }
            }
        }
        Type::Map(_, value_ty) => {
            if let Some(map) = map_value(value) {
                for item in map.values() {
                    bind_value(item, value_ty, bindings);
                }
            }
        }
        Type::Record(fields) => {
            if let Some(map) = map_value(value) {
                for (name, field_ty) in fields {
                    if let Some(item) = map.get(name) {
                        bind_value(item, field_ty, bindings);
                    }
                }
            }
        }
        Type::Tuple(ts) => {
            if let Some(list) = list_value(value) {
                for (i, item_ty) in ts.iter().enumerate() {
                    if let Some(item) = list.get(i) {
                        bind_value(item, item_ty, bindings);
                    }
                }
            }
        }
        Type::Result(inner) => {
            if let Value::Result(r) = value {
                if r.ok {
                    bind_value(&r.value, inner, bindings);
                }
            }
        }
        _ => {}
    }
}

/// 把已绑定的泛型变量替换成具体类型；未绑定变量保持原样（校验时视为任意）。
pub fn substitute(ty: &Type, bindings: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Var(name) => bindings.get(name).cloned().unwrap_or_else(|| ty.clone()),
        Type::List(t) => Type::List(Box::new(substitute(t, bindings))),
        Type::Map(k, v) => Type::Map(
            Box::new(substitute(k, bindings)),
            Box::new(substitute(v, bindings)),
        ),
        Type::Record(fields) => Type::Record(
            fields
                .iter()
                .map(|(n, t)| (n.clone(), substitute(t, bindings)))
                .collect(),
        ),
        Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| substitute(t, bindings)).collect()),
        Type::Result(t) => Type::Result(Box::new(substitute(t, bindings))),
        Type::Optional(t) => Type::Optional(Box::new(substitute(t, bindings))),
        Type::Union(ts) => Type::Union(ts.iter().map(|t| substitute(t, bindings)).collect()),
        _ => ty.clone(),
    }
}

fn list_value(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::List(l) => Some(l.snapshot()),
        Value::Tuple(l) => Some((**l).clone()),
        Value::Str(s) => json_list(s),
        _ => None,
    }
}

fn map_value(value: &Value) -> Option<indexmap::IndexMap<String, Value>> {
    match value {
        Value::Map(m) => Some(m.snapshot()),
        Value::Str(s) => json_map(s),
        _ => None,
    }
}

/// 运行时值的类型名。
pub fn value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "空",
        Value::Bool(_) => "布尔",
        Value::Number(_) => "数值",
        Value::Str(_) => "文本",
        Value::Bytes(_) => "字节",
        Value::List(_) => "列表",
        Value::Tuple(_) => "参数组",
        Value::Map(m) if crate::runtime::core::value::is_func_list(v) => {
            let _ = m;
            FUNC_LIST_TYPE
        }
        Value::Map(_) => "映射",
        Value::Class(_) => "类",
        Value::Func(_) => "函数",
        Value::Ptr(_) => "指针",
        Value::Time(_) => "时间",
        Value::Error(_) => "错误",
        Value::Result(_) => "结果",
        Value::Task(_) => "任务",
    }
}

fn json_list(s: &str) -> Option<Vec<Value>> {
    let j: serde_json::Value = serde_json::from_str(s.trim()).ok()?;
    match j {
        serde_json::Value::Array(a) => Some(a.iter().map(crate::runtime::core::value::convert::json_to_value).collect()),
        _ => None,
    }
}

fn json_map(s: &str) -> Option<indexmap::IndexMap<String, Value>> {
    let j: serde_json::Value = serde_json::from_str(s.trim()).ok()?;
    match crate::runtime::core::value::convert::json_to_value(&j) {
        Value::Map(m) => Some(m.snapshot()),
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

/// 运行期值的稳定类别名（类型方法表键、错误信息使用）。
///
/// 与 `type_of_value` 的区别：映射不展开字段、类 / 任务 / 函数等不收敛成 `Any`，
/// 同一个变体永远得到同一个类别名，可直接作为查表键。
pub fn value_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "空",
        Value::Bool(_) => "布尔",
        Value::Number(_) => "数值",
        Value::Str(_) => "文本",
        Value::Bytes(_) => "字节",
        Value::List(_) => "列表",
        Value::Tuple(_) => "参数组",
        Value::Map(_) if crate::runtime::core::value::is_func_list(v) => FUNC_LIST_TYPE,
        Value::Map(_) => "对象",
        Value::Class(_) => "面对象",
        Value::Func(_) => "函数",
        Value::Ptr(_) => "指针",
        Value::Time(_) => "时间",
        Value::Error(_) => "错误",
        Value::Result(_) => "结果",
        Value::Task(_) => "任务",
    }
}

/// 从运行期值推断其类型（`创建JSON` 按结构体常量校验原数据时使用）。
///
/// 标量取精确类型，映射取递归结构类型（字段缺失 / 类型不符都能报出），
/// 列表元素取 `Any`（与 `[JSON]` 结构体默认值推断的宽松数组语义一致）。
pub fn type_of_value(v: &Value) -> Type {
    match v {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Bool,
        Value::Number(_) => Type::Number,
        Value::Str(_) => Type::Text,
        Value::Bytes(_) => Type::Bytes,
        Value::Time(_) => Type::Time,
        Value::Map(_) if crate::runtime::core::value::is_func_list(v) => Type::FuncList,
        Value::List(_) => Type::List(Box::new(Type::Any)),
        Value::Map(m) => {
            let fields: Vec<(String, Type)> = m
                .iter()
                .map(|(k, v)| (k, type_of_value(&v)))
                .collect();
            Type::Record(fields)
        }
        Value::Error(_) => Type::Error,
        Value::Result(_) => Type::Result(Box::new(Type::Any)),
        _ => Type::Any,
    }
}

/// 检查一个值是否符合类型；错误信息带嵌套路径。
///
/// 默认按宽松档（兼容既有行为）；[crate::lang::strict::types_strict] 为真时按严格档
/// 收紧隐式转换：`数值` / `布尔` / `空` / 容器不再接受文本，唯一保留的文本转换是 `JSON`。
pub fn check_value(v: &Value, ty: &Type) -> Result<(), String> {
    check_value_mode(v, ty, crate::lang::strict::types_strict())
}

/// 按指定转换策略检查值（`strict` 为真时启用严格档）。
pub fn check_value_with(v: &Value, ty: &Type, strict: bool) -> Result<(), String> {
    check_value_mode(v, ty, strict)
}

/// 空值判断：宽松档接受 null 与空文本，严格档只认 null。
fn null_ok(v: &Value, strict: bool) -> bool {
    match v {
        Value::Null => true,
        Value::Str(s) if s.is_empty() => !strict,
        _ => false,
    }
}

/// 数值是否满足整数谓词。
fn integer_number(n: &bigdecimal::BigDecimal) -> bool {
    crate::runtime::core::value::number::is_integer(n)
}

/// 整数细化类型的宽松档文本接受：可解析的整数文本。
fn integer_text(s: &str) -> bool {
    crate::runtime::core::value::number::parse(s)
        .is_some_and(|n| integer_number(&n))
}

fn check_value_mode(v: &Value, ty: &Type, strict: bool) -> Result<(), String> {
    match ty {
        Type::Any => Ok(()),
        Type::Text => match v {
            Value::Str(_) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Number => match v {
            Value::Number(_) => Ok(()),
            Value::Str(s) if !strict && crate::runtime::core::value::number::parse(s).is_some() => {
                Ok(())
            }
            _ => Err(mismatch(ty, v)),
        },
        Type::Integer => match v {
            Value::Number(n) if integer_number(n) => Ok(()),
            Value::Str(s) if !strict && integer_text(s) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Bool => match v {
            Value::Bool(_) => Ok(()),
            Value::Number(n)
                if !strict
                    && (crate::runtime::core::value::number::is_zero(n)
                        || crate::runtime::core::value::number::is_one(n)) =>
            {
                Ok(())
            }
            Value::Str(s)
                if !strict
                    && matches!(
                        s.trim(),
                        "true"
                            | "false"
                            | "1"
                            | "0"
                            | "开"
                            | "关"
                            | "开启"
                            | "关闭"
                            | "启用"
                            | "禁用"
                            | "是"
                            | "否"
                            | "真"
                            | "假"
                    ) =>
            {
                Ok(())
            }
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
            if null_ok(v, strict) {
                Ok(())
            } else {
                Err(mismatch(ty, v))
            }
        }
        Type::List(inner) => {
            let list: Option<Vec<Value>> = match v {
                Value::List(l) => Some(l.snapshot()),
                Value::Tuple(l) => Some((**l).clone()),
                Value::Str(s) if !strict => json_list(s),
                _ => None,
            };
            let Some(list) = list else {
                return Err(mismatch(ty, v));
            };
            for (i, item) in list.iter().enumerate() {
                check_value_mode(item, inner, strict).map_err(|e| format!("[{}] {}", i, e))?;
            }
            Ok(())
        }
        Type::Map(k, val) => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some(m.snapshot()),
                Value::Str(s) if !strict => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            for (key, item) in map.iter() {
                check_value_mode(&Value::Str(key.clone()), k, strict)
                    .map_err(|e| format!("键「{}」{}", key, e))?;
                check_value_mode(item, val, strict)
                    .map_err(|e| format!("键「{}」{}", key, e))?;
            }
            Ok(())
        }
        Type::Record(fields) => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some(m.snapshot()),
                Value::Str(s) if !strict => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            // 结构类型只接受声明的字段（空字段表表示任意对象，保持 `@{}` / `@[]` 旧语义）。
            if !fields.is_empty() {
                for key in map.keys() {
                    if !fields.iter().any(|(name, _)| name == key) {
                        return Err(format!("多余字段「{}」", key));
                    }
                }
            }
            for (name, field_ty) in fields {
                match map.get(name) {
                    Some(item) => check_value_mode(item, field_ty, strict)
                        .map_err(|e| format!("字段「{}」{}", name, e))?,
                    None => {
                        if field_ty.allows_missing() {
                            continue;
                        }
                        return Err(format!("字段「{}」缺少，期望 {}", name, field_ty.display()));
                    }
                }
            }
            Ok(())
        }
        Type::Optional(inner) => {
            if null_ok(v, strict) {
                Ok(())
            } else {
                check_value_mode(v, inner, strict)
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
            | Value::Tuple(_)
            | Value::Number(_)
            | Value::Bool(_)
            | Value::Null => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Enum => {
            let map: Option<indexmap::IndexMap<String, Value>> = match v {
                Value::Map(m) => Some(m.snapshot()),
                Value::Str(s) if !strict => json_map(s),
                _ => None,
            };
            let Some(map) = map else {
                return Err(mismatch(ty, v));
            };
            let named =
                |key: &str| matches!(map.get(key), Some(Value::Str(s)) if !s.trim().is_empty());
            if named("枚举") && named("变体") {
                Ok(())
            } else {
                Err(mismatch(ty, v))
            }
        }
        Type::FuncList => {
            if crate::runtime::core::value::is_func_list(v) {
                Ok(())
            } else {
                Err(mismatch(ty, v))
            }
        }
        Type::Result(inner) => match v {
            Value::Result(r) => {
                if !r.ok || matches!(inner.as_ref(), Type::Any) {
                    Ok(())
                } else {
                    check_value_mode(&r.value, inner, strict).map_err(|e| format!("成功值{}", e))
                }
            }
            _ => Err(mismatch(ty, v)),
        },
        Type::Error => match v {
            Value::Error(_) => Ok(()),
            _ => Err(mismatch(ty, v)),
        },
        Type::Tuple(ts) => {
            let list: Option<Vec<Value>> = match v {
                Value::List(l) => Some(l.snapshot()),
                Value::Tuple(l) => Some((**l).clone()),
                Value::Str(s) if !strict => json_list(s),
                _ => None,
            };
            let Some(list) = list else {
                return Err(mismatch(ty, v));
            };
            for (i, item_ty) in ts.iter().enumerate() {
                match list.get(i) {
                    Some(item) => check_value_mode(item, item_ty, strict)
                        .map_err(|e| format!("[{}] {}", i, e))?,
                    None if item_ty.allows_missing() => {}
                    None => return Err(format!("[{}] 缺少，期望 {}", i, item_ty.display())),
                }
            }
            Ok(())
        }
        Type::Union(ts) => {
            if null_ok(v, strict) && ts.iter().any(Type::allows_missing) {
                return Ok(());
            }
            for t in ts {
                if check_value_mode(v, t, strict).is_ok() {
                    return Ok(());
                }
            }
            Err(mismatch(ty, v))
        }
        // 未绑定的泛型变量按任意类型处理；绑定后由调用方先替换再校验。
        Type::Var(_) => Ok(()),
    }
}

/// 严格档下结构化文本字段不再自动把数字 / 布尔转成文本（`[JSON]` 写入路径使用）。
pub fn strict_text_field() -> bool {
    crate::lang::strict::types_strict()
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
/// `数值`，JSON 文本可以匹配列表/结构；空文本匹配 `文本` 通过，匹配 `数值` 失败。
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

/// 泛型类型变量的运行时绑定：变量名 → 具体类型。
pub type TypeBindings = HashMap<String, Type>;

/// 校验函数返回值；`bindings` 里已绑定的泛型变量先替换成具体类型。
pub fn check_return_text_with(
    func_name: &str,
    res: &str,
    ty: &Type,
    bindings: &TypeBindings,
) -> Result<(), String> {
    check_return_text(func_name, res, &substitute(ty, bindings))
}

fn ptr_type_error(name: &str, actual: &Value) -> String {
    let shown = crate::runtime::core::value::convert::any_to_string(actual);
    let shown: String = shown.chars().take(40).collect();
    format!("参数「{}」需要指针类型（实际值「{}」）", name, shown)
}

/// 校验指针参数并可选校验其指向值的类型标注。
fn check_ptr_target(
    p: &crate::runtime::core::inputs::ParamName,
    ptr: &std::sync::Arc<crate::runtime::core::value::PtrRef>,
    bindings: &mut TypeBindings,
    vars: &[String],
) -> Result<(), String> {
    let Some(raw_ty) = p.ty.as_deref() else {
        return Ok(());
    };
    let ty = parse_type_in(raw_ty, vars)
        .map_err(|e| format!("参数「{}」类型标注无效：{}", p.name, e))?;
    let target = ptr.read_target().unwrap_or(Value::Null);
    bind_value(&target, &ty, bindings);
    let expected = substitute(&ty, bindings);
    check_value(&target, &expected).map_err(|e| format!("参数「{}」指向的值{}", p.name, e))
}

fn check_rule_values(
    rule: &str,
    args: &[Value],
    defaults: bool,
    vars: &[String],
) -> Result<TypeBindings, String> {
    let spec = parse_param_spec(rule);
    let mut bindings = TypeBindings::new();
    for (i, p) in spec.names.iter().enumerate() {
        if p.ptr {
            let Some(actual) = args.get(i) else {
                return Err(format!("参数「{}」缺少，需要指针类型", p.name));
            };
            let Value::Ptr(ptr) = actual else {
                return Err(ptr_type_error(&p.name, actual));
            };
            if !ptr.is_var_ptr() {
                return Err(ptr_type_error(&p.name, actual));
            }
            check_ptr_target(p, ptr, &mut bindings, vars)?;
            continue;
        }
        let Some(raw_ty) = p.ty.as_deref() else {
            continue;
        };
        let ty = match parse_type_in(raw_ty, vars) {
            Ok(t) => t,
            Err(e) => return Err(format!("参数「{}」类型标注无效：{}", p.name, e)),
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
                        return Err(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
                    }
                } else if ty.allows_missing() {
                    continue;
                } else {
                    return Err(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
                }
            }
        };
        bind_value(&actual, &ty, &mut bindings);
        let expected = substitute(&ty, &bindings);
        if let Err(e) = check_value(&actual, &expected) {
            return Err(format!("参数「{}」{}", p.name, e));
        }
    }
    Ok(bindings)
}

/// 校验函数帧里已注入的 `*指针` 参数（函数值路径使用）。
pub fn check_rule_ptr_frame(rule: &str, funcv: &Val) -> Result<(), String> {
    let spec = parse_param_spec(rule);
    let mut bindings = TypeBindings::new();
    for (i, p) in spec.names.iter().enumerate() {
        if !p.ptr {
            continue;
        }
        let value = funcv
            .get_raw(&p.name)
            .or_else(|| funcv.get_raw(&format!("参数{}", i + 1)))
            .unwrap_or(Value::Null);
        let Value::Ptr(ptr) = &value else {
            return Err(ptr_type_error(&p.name, &value));
        };
        if !ptr.is_var_ptr() {
            return Err(ptr_type_error(&p.name, &value));
        }
        check_ptr_target(p, ptr, &mut bindings, &[])?;
    }
    Ok(())
}

/// 检查函数帧里的命名参数（普通函数、类方法），返回泛型绑定。
pub fn check_rule_frame_bind(
    rule: &str,
    funcv: &Val,
    argc: usize,
    vars: &[String],
) -> Result<TypeBindings, String> {
    let spec = parse_param_spec(rule);
    let mut bindings = TypeBindings::new();
    for (i, p) in spec.names.iter().enumerate() {
        if p.ptr {
            let value = funcv
                .get_raw(&p.name)
                .or_else(|| funcv.get_raw(&format!("参数{}", i + 1)))
                .unwrap_or(Value::Null);
            if i >= argc && matches!(&value, Value::Str(s) if s.is_empty()) {
                return Err(format!("参数「{}」缺少，需要指针类型", p.name));
            }
            let Value::Ptr(ptr) = &value else {
                return Err(ptr_type_error(&p.name, &value));
            };
            if !ptr.is_var_ptr() {
                return Err(ptr_type_error(&p.name, &value));
            }
            check_ptr_target(p, ptr, &mut bindings, vars)?;
            continue;
        }
        let Some(raw_ty) = p.ty.as_deref() else {
            continue;
        };
        let ty = match parse_type_in(raw_ty, vars) {
            Ok(t) => t,
            Err(e) => return Err(format!("参数「{}」类型标注无效：{}", p.name, e)),
        };
        if i >= argc {
            if let Some(d) = &p.default {
                let value = Value::Str(d.clone());
                bind_value(&value, &ty, &mut bindings);
                if let Err(e) = check_value(&value, &substitute(&ty, &bindings)) {
                    return Err(format!("参数「{}」默认值{}", p.name, e));
                }
            } else if !ty.allows_missing() {
                return Err(format!("参数「{}」缺少，期望 {}", p.name, ty.display()));
            }
            continue;
        }
        let value = funcv
            .get_raw(&p.name)
            .or_else(|| funcv.get_raw(&format!("参数{}", i + 1)))
            .unwrap_or(Value::Null);
        bind_value(&value, &ty, &mut bindings);
        if let Err(e) = check_value(&value, &substitute(&ty, &bindings)) {
            return Err(format!("参数「{}」{}", p.name, e));
        }
    }
    Ok(bindings)
}

/// 检查函数值/类构造的实参切片（不含函数名），返回泛型绑定。
pub fn check_rule_args_bind(
    rule: &str,
    args: &[Value],
    vars: &[String],
) -> Result<TypeBindings, String> {
    check_rule_values(rule, args, true, vars)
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
            parse_type("数值|空").unwrap(),
            Type::Union(vec![Type::Number, Type::Null])
        );
        assert_eq!(
            parse_type("[文本]").unwrap(),
            Type::List(Box::new(Type::Text))
        );
        assert_eq!(
            parse_type("{文本:数值}").unwrap(),
            Type::Map(Box::new(Type::Text), Box::new(Type::Number))
        );
        assert!(matches!(
            parse_type("{名:文本, 年龄:数值}").unwrap(),
            Type::Record(_)
        ));
        // `@{...}` 是匿名结构类型（固定按字段解析，不受单键映射判定影响）。
        assert_eq!(
            parse_type("@{名:文本, 年龄:数值}").unwrap(),
            parse_type("{名:文本, 年龄:数值}").unwrap()
        );
        assert!(matches!(
            parse_type("@{文本:数值}").unwrap(),
            Type::Record(_)
        ));
        // JSON{...} / JSON[...] 显式声明 JSON 对象 / 数组类型。
        assert_eq!(
            parse_type("JSON{文本:任意}").unwrap(),
            Type::Map(Box::new(Type::Text), Box::new(Type::Any))
        );
        assert_eq!(
            parse_type("JSON{文本}").unwrap(),
            Type::Map(Box::new(Type::Text), Box::new(Type::Text))
        );
        let text_map = parse_type("JSON{文本}").unwrap();
        assert!(check_value(&Value::Str(r#"{"a":"b"}"#.into()), &text_map).is_ok());
        assert!(check_value(&Value::Str(r#"{"a":1}"#.into()), &text_map).is_err());
        assert_eq!(
            parse_type("JSON[文本]").unwrap(),
            Type::List(Box::new(Type::Text))
        );
        // `@[T]` 显式数组类型；`@[]` 保持任意对象数组。
        assert_eq!(
            parse_type("@[文本]").unwrap(),
            Type::List(Box::new(Type::Text))
        );
        assert_eq!(
            parse_type("@[]").unwrap(),
            Type::List(Box::new(Type::Record(Vec::new())))
        );
        assert!(is_type_expr("@{键:@[文本]}"));
        let named = HashMap::from([(
            "用户".to_string(),
            parse_type("@{名:文本}").unwrap(),
        )]);
        assert_eq!(
            parse_type_with_structs("@[用户]", &named).unwrap(),
            Type::List(Box::new(parse_type("@{名:文本}").unwrap()))
        );
        assert_eq!(
            parse_type("JSON[]").unwrap(),
            Type::List(Box::new(Type::Any))
        );
        assert!(matches!(parse_type("JSON{}").unwrap(), Type::Record(_)));
        // 函数列表类型写 `JSON{函数}`，旧类型名不再接受。
        assert_eq!(parse_type("JSON{函数}").unwrap(), Type::FuncList);
        assert_eq!(Type::FuncList.display(), "JSON{函数}");
        assert!(is_func_list_type("JSON{函数}"));
        assert!(is_func_list_type(" JSON{ 函数 } "));
        for old in ["函数列表", "函数表", "funclist", "FuncList"] {
            assert!(parse_type(old).is_err(), "{old} 不应再被接受");
            assert!(!is_func_list_type(old), "{old} 不应再被识别为函数列表类型");
        }
        assert!(parse_type("未知").is_err());
        // 整数是唯一的数值细化类型；其余旧数值关键字（小数 / 浮点 等）仍不接受。
        assert_eq!(parse_type("整数").unwrap(), Type::Integer);
        assert_eq!(parse_type("整数").unwrap().display(), "整数");
        for old in ["浮点", "小数", "十进制", "定点", "int", "float", "decimal"] {
            assert!(parse_type(old).is_err(), "{old} 不应再被接受");
        }
        // 旧映射类型关键字已移除，键值对象用 `JSON` / `JSON{文本:任意}` / `{文本:任意}`。
        for old in ["映射", "对象", "map", "object", "Map"] {
            assert!(parse_type(old).is_err(), "{old} 不应再被接受");
        }
        // 旧列表类型关键字已移除，数组类型用 `[类型]` / `[]` / `JSON[]`。
        for old in ["列表", "数组", "list", "array", "List"] {
            assert!(parse_type(old).is_err(), "{old} 不应再被接受");
        }
    }

    /// `整数` 细化类型：只接受整数值；`整数 → 数值` 可直接通过，`数值 → 整数` 需显式断言。
    #[test]
    fn integer_refinement_checks_values() {
        assert!(check_value(&Value::number(3), &Type::Integer).is_ok());
        assert!(check_value(&Value::Str("3".into()), &Type::Integer).is_ok());
        assert!(check_value(&Value::number(3.5), &Type::Integer).is_err());
        assert!(check_value(&Value::Str("3.5".into()), &Type::Integer).is_err());
        assert!(check_value(&Value::Str("abc".into()), &Type::Integer).is_err());
        // 整数满足数值标注（唯一隐式提升）。
        assert!(check_value(&Value::number(3), &Type::Number).is_ok());
    }

    /// 严格档：数值 / 布尔 / 空 / 容器不接受文本，JSON 保留文本解析白名单。
    #[test]
    fn strict_policy_tightens_implicit_conversions() {
        let s = |t: &str| Value::Str(t.to_string());
        // 宽松档保持现状。
        assert!(check_value(&s("12"), &Type::Number).is_ok());
        assert!(check_value(&s("true"), &Type::Bool).is_ok());
        assert!(check_value(&s(""), &Type::Null).is_ok());
        assert!(check_value(&s("[1,2]"), &Type::List(Box::new(Type::Number))).is_ok());
        // 严格档收紧。
        assert!(check_value_with(&s("12"), &Type::Number, true).is_err());
        assert!(check_value_with(&Value::number(12), &Type::Number, true).is_ok());
        assert!(check_value_with(&s("true"), &Type::Bool, true).is_err());
        assert!(check_value_with(&Value::Bool(true), &Type::Bool, true).is_ok());
        // 宽松档布尔文本也接受中文开关 / 是非 / 真假写法。
        for word in ["开", "关", "开启", "关闭", "启用", "禁用", "是", "否", "真", "假"] {
            assert!(check_value(&s(word), &Type::Bool).is_ok(), "{}", word);
            assert!(check_value_with(&s(word), &Type::Bool, true).is_err(), "{}", word);
        }
        // `开关` 是 `布尔` 的同义类型名。
        assert_eq!(parse_type("开关").unwrap(), Type::Bool);
        assert!(check_value(&s("开启"), &parse_type("开关").unwrap()).is_ok());
        assert!(check_value(&s("关闭"), &parse_type("开关").unwrap()).is_ok());
        assert!(check_value(&s("abc"), &parse_type("开关").unwrap()).is_err());
        assert!(check_value_with(&s(""), &Type::Null, true).is_err());
        assert!(check_value_with(&s(""), &Type::Optional(Box::new(Type::Number)), true).is_err());
        assert!(check_value_with(&s(""), &Type::Optional(Box::new(Type::Number)), false).is_ok());
        assert!(check_value_with(&Value::Null, &Type::Null, true).is_ok());
        assert!(check_value_with(&s("[1,2]"), &Type::List(Box::new(Type::Number)), true).is_err());
        assert!(check_value_with(&Value::number(3.5), &Type::Integer, true).is_err());
        assert!(check_value_with(&Value::number(3), &Type::Integer, true).is_ok());
        assert!(check_value_with(&s("3"), &Type::Integer, true).is_err());
        // JSON 是唯一保留文本解析的白名单转换。
        assert!(check_value_with(&s("{\"a\":1}"), &Type::Json, true).is_ok());
        assert!(check_value_with(&s("abc"), &Type::Json, true).is_err());
    }

    #[test]
    fn checks_scalars_lists_maps_and_records() {
        assert!(check_value(&Value::Str("abc".into()), &Type::Text).is_ok());
        assert!(check_value(&Value::Str("12".into()), &Type::Number).is_ok());
        assert!(check_value(&Value::number(1.5), &Type::Number).is_ok());
        assert!(check_value(&Value::Str("abc".into()), &Type::Number).is_err());
        assert!(check_value(&Value::Str("".into()), &Type::Optional(Box::new(Type::Number))).is_ok());
        assert!(check_value(
            &Value::list(vec![Value::Str("a".into())]),
            &Type::List(Box::new(Type::Text))
        )
        .is_ok());
        let rec = parse_type("@{名:文本, 年龄:数值}").unwrap();
        let map = indexmap::IndexMap::from([
            ("名".to_string(), Value::Str("甲".into())),
            ("年龄".to_string(), Value::number(18.0)),
        ]);
        assert!(check_value(&Value::map(map), &rec).is_ok());
    }

    #[test]
    fn parses_and_checks_multi_return_tuple() {
        let ty = parse_type("文本, 数值").unwrap();
        assert_eq!(ty, Type::Tuple(vec![Type::Text, Type::Number]));
        assert_eq!(ty.display(), "文本, 数值");
        assert!(check_value(&Value::Str("[\"甲\",2]".into()), &ty).is_ok());
        let err = check_value(&Value::Str("[\"甲\",\"坏\"]".into()), &ty).unwrap_err();
        assert!(err.contains("[1]"), "{}", err);
        assert!(check_value(&Value::Str("[\"甲\"]".into()), &ty).is_err());
        let opt = parse_type("文本, 数值?").unwrap();
        assert!(check_value(&Value::Str("[\"甲\"]".into()), &opt).is_ok());
        // 结构体字段里的逗号不是多值分隔符。
        assert!(matches!(
            parse_type("{名:文本, 年龄:数值}").unwrap(),
            Type::Record(_)
        ));
    }

    #[test]
    fn reports_nested_field_path() {
        let rec = parse_type("{名:文本, 年龄:数值}").unwrap();
        let map = indexmap::IndexMap::from([
            ("名".to_string(), Value::Str("甲".into())),
            ("年龄".to_string(), Value::Str("x".into())),
        ]);
        let err = check_value(&Value::map(map), &rec).unwrap_err();
        assert!(err.contains("字段「年龄」"), "{}", err);
    }

    /// 泛型类型变量：只在声明过的变量集合里解析，绑定后按具体类型校验。
    #[test]
    fn parses_and_binds_generic_type_vars() {
        let vars = vec!["T".to_string(), "U".to_string()];
        assert_eq!(parse_type_in("T", &vars).unwrap(), Type::Var("T".into()));
        assert_eq!(
            parse_type_in("[T]", &vars).unwrap(),
            Type::List(Box::new(Type::Var("T".into())))
        );
        assert!(matches!(
            parse_type_in("{值: T}", &vars).unwrap(),
            Type::Record(_)
        ));
        // 未声明的大写标识符仍然报未知类型。
        assert!(parse_type_in("V", &vars).is_err());

        let mut bindings = HashMap::new();
        bind_value(&Value::number(7.0), &Type::Var("T".into()), &mut bindings);
        bind_value(
            &Value::list(vec![Value::Str("a".into()), Value::Str("b".into())]),
            &Type::List(Box::new(Type::Var("U".into()))),
            &mut bindings,
        );
        assert_eq!(
            bindings.get("T"),
            Some(&Type::Number),
            "T 应绑定到实际值的类型"
        );
        assert_eq!(
            bindings.get("U"),
            Some(&Type::Text),
            "列表元素应绑定到元素类型"
        );
        assert_eq!(
            substitute(&Type::List(Box::new(Type::Var("T".into()))), &bindings),
            Type::List(Box::new(Type::Number))
        );
        assert_eq!(
            substitute(&Type::Var("V".into()), &bindings),
            Type::Var("V".into()),
            "未绑定变量保持原样"
        );
        assert!(check_value(
            &Value::list(vec![Value::Str("a".into())]),
            &Type::List(Box::new(Type::Var("T".into())))
        )
        .is_ok());
    }

    /// 泛型参数规则：第一次出现绑定类型，后续同名参数按绑定后的类型校验；
    /// 返回值同样按绑定结果检查。
    #[test]
    fn generic_rule_checks_bind_and_substitute() {
        let vars = vec!["T".to_string()];
        let ok = check_rule_args_bind("甲=T 乙=T", &[Value::number(1.0), Value::number(2.0)], &vars)
            .expect("同类型实参应通过");
        assert_eq!(ok.get("T"), Some(&Type::Number));

        let err = check_rule_args_bind(
            "甲=T 乙=T",
            &[Value::number(1.0), Value::Str("你好".into())],
            &vars,
        )
        .expect_err("不同类型实参必须失败");
        assert!(err.contains("参数「乙」"), "{err}");

        let ty = Type::Var("T".into());
        assert!(check_return_text_with("坏", "你好", &ty, &ok).is_err());
        assert!(check_return_text_with("好", "1", &ty, &ok).is_ok());
    }
}
