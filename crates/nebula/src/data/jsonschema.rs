//! JSON Schema 校验（S11）：$校验JSON$ 与 $JSON模式$ 的引擎实现。

use std::sync::Arc;

use serde_json::Value as J;

use crate::base::regex_util;
use crate::host::settings;
use crate::lang::types::Type;

/// 0 表示不限制，其余值原样返回。
const fn or_unlimited(n: usize) -> usize {
    if n == 0 {
        usize::MAX
    } else {
        n
    }
}

/// schema 序列化后的字节数上限（0 表示不限制）。
fn max_bytes() -> usize {
    or_unlimited(settings::json_schema_max_bytes())
}
/// schema 与实例的嵌套深度上限（0 表示不限制）。
fn max_depth() -> usize {
    or_unlimited(settings::json_schema_max_depth())
}
/// 单次遍历允许经过的 JSON 节点数上限（0 表示不限制）。
fn max_nodes() -> usize {
    or_unlimited(settings::json_schema_max_nodes())
}
/// 单次校验最多收集的错误条数（0 表示不限制）。
fn issues_limit() -> usize {
    or_unlimited(settings::json_schema_max_issues())
}
/// actual 的字符数上限。
const ACTUAL_CHARS: usize = 80;
/// pattern 报错时保留的模式字符数。
const PATTERN_CHARS: usize = 60;

/// 键名里出现这些片段时，actual 只显示「已隐藏」，避免泄漏敏感值。
const SENSITIVE_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "access_key",
    "authorization",
    "cookie",
    "session",
    "credential",
    "private_key",
    "密码",
    "口令",
    "密钥",
    "令牌",
    "凭据",
    "授权",
];

/// 一条校验问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// 出错位置的 JSON Pointer；根为 ""。
    pub pointer: String,
    /// 触发的规则名（中文）。
    pub rule: String,
    /// 期望值或约束描述。
    pub expected: String,
    /// 实际值的安全预览：截断，敏感键值隐藏。
    pub actual: String,
}

/// 校验报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// 是否通过（即 issues 为空）。
    pub valid: bool,
    /// 问题列表，最多 settings::JSON_SCHEMA_MAX_ISSUES 条（0 表示不限制）。
    pub issues: Vec<Issue>,
    /// 是否因上限提前停止（错误未列全）。
    pub truncated: bool,
}

/// 编译后的 schema，只能由 compile 构造。
#[derive(Debug, Clone)]
pub struct Compiled {
    root: Node,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Integer,
    Number,
    String,
    Boolean,
    Object,
    Array,
    Null,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Integer => "数值",
            Kind::Number => "数值",
            Kind::String => "字符串",
            Kind::Boolean => "布尔",
            Kind::Object => "对象",
            Kind::Array => "数组",
            Kind::Null => "null",
        }
    }

    fn parse(raw: &str) -> Option<Kind> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "integer" | "整数" => Some(Kind::Integer),
            "number" | "数值" => Some(Kind::Number),
            "string" | "text" | "字符串" | "文本" => Some(Kind::String),
            "boolean" | "bool" | "布尔" => Some(Kind::Boolean),
            "object" | "map" | "对象" | "映射" => Some(Kind::Object),
            "array" | "list" | "数组" | "列表" => Some(Kind::Array),
            "null" | "nil" => Some(Kind::Null),
            _ => None,
        }
    }

    fn matches(self, value: &J) -> bool {
        match self {
            Kind::Integer => match value {
                J::Number(n) => {
                    n.is_i64()
                        || n.is_u64()
                        || n.as_f64()
                            .map(|f| f.is_finite() && f.fract() == 0.0)
                            .unwrap_or(false)
                }
                _ => false,
            },
            Kind::Number => value.is_number(),
            Kind::String => value.is_string(),
            Kind::Boolean => value.is_boolean(),
            Kind::Object => value.is_object(),
            Kind::Array => value.is_array(),
            Kind::Null => value.is_null(),
        }
    }
}

#[derive(Debug, Clone)]
struct Pattern {
    source: String,
    regex: Arc<regex::Regex>,
}

#[derive(Debug, Clone)]
enum Additional {
    Allow,
    Deny,
    Schema(Box<Node>),
}

#[derive(Debug, Clone)]
struct Node {
    types: Vec<Kind>,
    nullable: bool,
    deny_all: bool,
    const_value: Option<J>,
    enum_values: Option<Vec<J>>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    pattern: Option<Pattern>,
    min_items: Option<usize>,
    max_items: Option<usize>,
    items: Option<Box<Node>>,
    required: Vec<String>,
    properties: Vec<(String, Node)>,
    additional: Additional,
    all_of: Vec<Node>,
    any_of: Vec<Node>,
    one_of: Vec<Node>,
}

impl Default for Node {
    fn default() -> Node {
        Node {
            types: Vec::new(),
            nullable: false,
            deny_all: false,
            const_value: None,
            enum_values: None,
            minimum: None,
            maximum: None,
            min_length: None,
            max_length: None,
            pattern: None,
            min_items: None,
            max_items: None,
            items: None,
            required: Vec::new(),
            properties: Vec::new(),
            additional: Additional::Allow,
            all_of: Vec::new(),
            any_of: Vec::new(),
            one_of: Vec::new(),
        }
    }
}

/// 编译 schema；未知关键字、类型错误、超限都会返回可读错误。
pub fn compile(schema: &J) -> Result<Compiled, String> {
    check_limits(schema)?;
    let root = build_schema(schema, "")?;
    Ok(Compiled { root })
}

/// 用已编译的 schema 校验实例。
///
/// max_issues 为 0 时使用 settings::JSON_SCHEMA_MAX_ISSUES（0 表示不限制）。
pub fn validate(value: &J, compiled: &Compiled, max_issues: usize) -> Report {
    let limit = issues_limit();
    let cap = match max_issues {
        0 => limit,
        n => n.min(limit).max(1),
    };
    let mut ctx = Ctx::new(cap);
    let mut walk = Walk::new();
    validate_node(&compiled.root, value, "", 1, false, &mut ctx, &mut walk);
    Report {
        valid: ctx.issues.is_empty(),
        issues: ctx.issues,
        truncated: ctx.truncated,
    }
}

/// 从类型表达式生成 JSON Schema（$JSON模式 的实现）。
pub fn from_type(ty: &Type) -> Result<J, String> {
    match ty {
        Type::Any => Ok(J::Object(serde_json::Map::new())),
        Type::Text | Type::Bytes | Type::Time => Ok(typed("string")),
        Type::Number => Ok(typed("number")),
        // 细化类型 `整数` 对应 JSON Schema 的 integer。
        Type::Integer => Ok(typed("integer")),
        Type::Bool => Ok(typed("boolean")),
        Type::Null => Ok(typed("null")),
        Type::List(inner) => {
            let mut map = base("array");
            map.insert("items".to_string(), from_type(inner)?);
            Ok(J::Object(map))
        }
        Type::Map(key, value) => match key.as_ref() {
            Type::Text | Type::Any => {
                let mut map = base("object");
                map.insert("additionalProperties".to_string(), from_type(value)?);
                Ok(J::Object(map))
            }
            other => Err(format!("映射键类型必须是文本，实际为 {}", other.display())),
        },
        Type::Record(fields) => {
            let mut properties = serde_json::Map::new();
            let mut required: Vec<J> = Vec::new();
            for (name, field) in fields {
                let (schema, optional) = match field {
                    Type::Optional(inner) => {
                        let mut schema = from_type(inner)?;
                        mark_nullable(&mut schema);
                        (schema, true)
                    }
                    other => (from_type(other)?, false),
                };
                properties.insert(name.clone(), schema);
                if !optional {
                    required.push(J::String(name.clone()));
                }
            }
            let mut map = base("object");
            map.insert("properties".to_string(), J::Object(properties));
            if !required.is_empty() {
                map.insert("required".to_string(), J::Array(required));
            }
            map.insert("additionalProperties".to_string(), J::Bool(false));
            Ok(J::Object(map))
        }
        Type::Json => Ok(J::Object(serde_json::Map::new())),
        // 指针不是 JSON 值，无法生成 JSON Schema。
        Type::Ptr(_) => Err("指针类型不能生成 JSON Schema".to_string()),
        Type::FuncList => Ok(J::Object(serde_json::Map::new())),
        Type::Error => Ok(serde_json::json!({
            "type": "object",
            "properties": {
                "类型": { "type": "string" },
                "信息": { "type": "string" },
                "位置": { "type": "string" },
                "详情": { "type": "object" },
                "原因": { "type": "object" }
            },
            "required": ["类型", "信息"]
        })),
        Type::Result(inner) => {
            let mut ok_schema = match inner.as_ref() {
                Type::Any => J::Object(serde_json::Map::new()),
                other => from_type(other)?,
            };
            mark_nullable(&mut ok_schema);
            let error_schema = serde_json::json!({ "type": "object" });
            let mut map = serde_json::json!({
                "type": "object",
                "properties": {
                    "成功": { "type": "boolean" },
                    "值": ok_schema,
                    "错误": error_schema
                },
                "required": ["成功"]
            });
            if let J::Object(o) = &mut map {
                o.insert("additionalProperties".to_string(), J::Bool(false));
            }
            Ok(map)
        }
        Type::Enum => Ok(serde_json::json!({
            "type": "object",
            "properties": {
                "枚举": { "type": "string" },
                "变体": { "type": "string" }
            },
            "required": ["枚举", "变体"]
        })),
        Type::Tuple(items) => {
            let mut list = Vec::new();
            for item in items {
                list.push(from_type(item)?);
            }
            let mut map = base("array");
            map.insert("prefixItems".to_string(), J::Array(list));
            Ok(J::Object(map))
        }
        Type::Optional(inner) => {
            let mut schema = from_type(inner)?;
            mark_nullable(&mut schema);
            Ok(schema)
        }
        Type::Union(options) => {
            if options.is_empty() {
                return Ok(J::Object(serde_json::Map::new()));
            }
            let mut list = Vec::new();
            for option in options {
                list.push(from_type(option)?);
            }
            let mut map = serde_json::Map::new();
            map.insert("anyOf".to_string(), J::Array(list));
            Ok(J::Object(map))
        }
        // 未绑定的泛型变量按任意值处理。
        Type::Var(_) => Ok(J::Object(serde_json::Map::new())),
    }
}

fn base(kind: &str) -> serde_json::Map<String, J> {
    let mut map = serde_json::Map::new();
    map.insert("type".to_string(), J::String(kind.to_string()));
    map
}

fn typed(kind: &str) -> J {
    J::Object(base(kind))
}

fn mark_nullable(schema: &mut J) {
    if let J::Object(map) = schema {
        map.insert("nullable".to_string(), J::Bool(true));
    }
}

/// 统计 schema 的字节数、深度与节点数；超限直接报错。
fn check_limits(schema: &J) -> Result<(), String> {
    let depth_limit = max_depth();
    let nodes_limit = max_nodes();
    let bytes_limit = max_bytes();
    let mut nodes: usize = 0;
    let mut bytes: usize = 0;
    let mut stack: Vec<(&J, usize)> = vec![(schema, 1)];
    while let Some((value, depth)) = stack.pop() {
        if depth > depth_limit {
            return Err(format!("schema 嵌套过深：超过上限 {depth_limit} 层"));
        }
        nodes += 1;
        if nodes > nodes_limit {
            return Err(format!("schema 节点过多：超过上限 {nodes_limit} 个节点"));
        }
        match value {
            J::Null => bytes = bytes.saturating_add(4),
            J::Bool(true) => bytes = bytes.saturating_add(4),
            J::Bool(false) => bytes = bytes.saturating_add(5),
            J::Number(n) => bytes = bytes.saturating_add(n.to_string().len()),
            J::String(s) => bytes = bytes.saturating_add(s.len()).saturating_add(2),
            J::Array(items) => {
                bytes = bytes.saturating_add(2 + items.len().saturating_sub(1));
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            J::Object(map) => {
                bytes = bytes.saturating_add(2 + map.len().saturating_sub(1));
                for (key, item) in map {
                    bytes = bytes.saturating_add(key.len()).saturating_add(3);
                    stack.push((item, depth + 1));
                }
            }
        }
        if bytes > bytes_limit {
            return Err(format!("schema 过大：超过上限 {bytes_limit} 字节"));
        }
    }
    Ok(())
}

fn build_schema(schema: &J, path: &str) -> Result<Node, String> {
    match schema {
        J::Bool(true) => Ok(Node::default()),
        J::Bool(false) => Ok(Node {
            deny_all: true,
            ..Node::default()
        }),
        J::Object(map) => {
            let mut node = Node::default();
            for (key, value) in map {
                match key.as_str() {
                    "type" => node.types = parse_type_list(value, path)?,
                    "nullable" => {
                        node.nullable = value
                            .as_bool()
                            .ok_or_else(|| format!("nullable 必须是布尔值（在 {}）", at(path)))?;
                    }
                    "required" => node.required = parse_required(value, path)?,
                    "properties" => {
                        let obj = value
                            .as_object()
                            .ok_or_else(|| format!("properties 必须是对象（在 {}）", at(path)))?;
                        for (name, sub) in obj {
                            let sub_path = format!("{}/properties/{}", path, escape_token(name));
                            let built = build_schema(sub, &sub_path)?;
                            node.properties.push((name.clone(), built));
                        }
                    }
                    "additionalProperties" => node.additional = parse_additional(value, path)?,
                    "items" => {
                        if value.is_array() {
                            return Err(format!("items 只支持单个 schema（在 {}）", at(path)));
                        }
                        let sub_path = format!("{}/items", path);
                        node.items = Some(Box::new(build_schema(value, &sub_path)?));
                    }
                    "minItems" => node.min_items = Some(parse_count(value, "minItems", path)?),
                    "maxItems" => node.max_items = Some(parse_count(value, "maxItems", path)?),
                    "minLength" => node.min_length = Some(parse_count(value, "minLength", path)?),
                    "maxLength" => node.max_length = Some(parse_count(value, "maxLength", path)?),
                    "pattern" => {
                        let source = value
                            .as_str()
                            .ok_or_else(|| format!("pattern 必须是字符串（在 {}）", at(path)))?;
                        let regex = regex_util::compile(source)
                            .map_err(|e| format!("pattern 无效（在 {}）：{}", at(path), e))?;
                        node.pattern = Some(Pattern {
                            source: source.to_string(),
                            regex,
                        });
                    }
                    "enum" => {
                        let list = value
                            .as_array()
                            .ok_or_else(|| format!("enum 必须是数组（在 {}）", at(path)))?;
                        node.enum_values = Some(list.clone());
                    }
                    "const" => node.const_value = Some(value.clone()),
                    "minimum" => node.minimum = Some(parse_number(value, "minimum", path)?),
                    "maximum" => node.maximum = Some(parse_number(value, "maximum", path)?),
                    "oneOf" => node.one_of = parse_schema_list(value, "oneOf", path)?,
                    "anyOf" => node.any_of = parse_schema_list(value, "anyOf", path)?,
                    "allOf" => node.all_of = parse_schema_list(value, "allOf", path)?,
                    _ => {
                        return Err(format!(
                            "未知关键字「{}」（在 {}）",
                            key,
                            at(&child_pointer(path, key))
                        ))
                    }
                }
            }
            Ok(node)
        }
        _ => Err(format!("schema 必须是对象或布尔值（在 {}）", at(path))),
    }
}

fn parse_type_list(value: &J, path: &str) -> Result<Vec<Kind>, String> {
    let items: Vec<&J> = match value {
        J::String(_) => vec![value],
        J::Array(items) => items.iter().collect(),
        _ => return Err(format!("type 必须是字符串或字符串数组（在 {}）", at(path))),
    };
    let mut kinds: Vec<Kind> = Vec::new();
    for item in items {
        let raw = item
            .as_str()
            .ok_or_else(|| format!("type 必须是字符串或字符串数组（在 {}）", at(path)))?;
        let kind =
            Kind::parse(raw).ok_or_else(|| format!("未知类型「{}」（在 {}）", raw, at(path)))?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    Ok(kinds)
}

fn parse_required(value: &J, path: &str) -> Result<Vec<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("required 必须是字符串数组（在 {}）", at(path)))?;
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .ok_or_else(|| format!("required 必须是字符串数组（在 {}）", at(path)))?;
        if !out.iter().any(|seen| seen == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

fn parse_additional(value: &J, path: &str) -> Result<Additional, String> {
    match value {
        J::Bool(true) => Ok(Additional::Allow),
        J::Bool(false) => Ok(Additional::Deny),
        _ => {
            let sub_path = format!("{}/additionalProperties", path);
            Ok(Additional::Schema(Box::new(build_schema(
                value, &sub_path,
            )?)))
        }
    }
}

fn parse_schema_list(value: &J, name: &str, path: &str) -> Result<Vec<Node>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("{} 必须是 schema 数组（在 {}）", name, at(path)))?;
    if items.is_empty() {
        return Err(format!("{} 至少需要 1 个 schema（在 {}）", name, at(path)));
    }
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let sub_path = format!("{}/{}/{}", path, name, index);
        out.push(build_schema(item, &sub_path)?);
    }
    Ok(out)
}

fn parse_count(value: &J, name: &str, path: &str) -> Result<usize, String> {
    let n = value
        .as_u64()
        .ok_or_else(|| format!("{} 必须是非负整数（在 {}）", name, at(path)))?;
    usize::try_from(n).map_err(|_| format!("{} 超出范围（在 {}）", name, at(path)))
}

fn parse_number(value: &J, name: &str, path: &str) -> Result<f64, String> {
    value
        .as_f64()
        .ok_or_else(|| format!("{} 必须是数字（在 {}）", name, at(path)))
}

fn at(path: &str) -> String {
    if path.is_empty() {
        "根".to_string()
    } else {
        path.to_string()
    }
}

fn escape_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn child_pointer(parent: &str, token: &str) -> String {
    format!("{}/{}", parent, escape_token(token))
}

fn sensitive_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    SENSITIVE_KEYS.iter().any(|needle| lower.contains(needle))
}

fn hidden() -> String {
    "已隐藏（敏感字段）".to_string()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn preview(value: &J) -> String {
    let text = match value {
        J::Null => "null".to_string(),
        J::Bool(b) => format!("布尔 {}", if *b { "true" } else { "false" }),
        J::Number(n) => format!("数字 {}", n),
        J::String(s) => format!("字符串 \"{}\"", truncate_chars(s, 40)),
        J::Array(items) => format!("数组（{} 项）", items.len()),
        J::Object(map) => format!("对象（{} 个键）", map.len()),
    };
    truncate_chars(&text, ACTUAL_CHARS)
}

fn preview_many(values: &[J]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (index, value) in values.iter().enumerate() {
        if index >= 3 {
            parts.push("…".to_string());
            break;
        }
        parts.push(preview(value));
    }
    truncate_chars(&parts.join(" | "), ACTUAL_CHARS)
}

fn actual_of(value: &J, sensitive: bool) -> String {
    if sensitive {
        hidden()
    } else {
        preview(value)
    }
}

struct Ctx {
    issues: Vec<Issue>,
    truncated: bool,
    cap: usize,
}

impl Ctx {
    fn new(cap: usize) -> Ctx {
        Ctx {
            issues: Vec::new(),
            truncated: false,
            cap: cap.max(1),
        }
    }

    fn push(&mut self, pointer: &str, rule: &str, expected: String, actual: String) {
        if self.truncated {
            return;
        }
        if self.issues.len() >= self.cap {
            self.truncated = true;
            return;
        }
        self.issues.push(Issue {
            pointer: pointer.to_string(),
            rule: rule.to_string(),
            expected,
            actual,
        });
    }
}

struct Walk {
    budget: usize,
    exhausted: bool,
}

impl Walk {
    fn new() -> Walk {
        Walk {
            budget: max_nodes(),
            exhausted: false,
        }
    }
}

fn node_budget_issue(ctx: &mut Ctx, pointer: &str) {
    ctx.push(
        pointer,
        "节点上限",
        format!("一次校验不超过 {} 个节点", max_nodes()),
        "已到达节点上限".to_string(),
    );
    ctx.truncated = true;
}

fn validate_node(
    node: &Node,
    value: &J,
    pointer: &str,
    depth: usize,
    sensitive: bool,
    ctx: &mut Ctx,
    walk: &mut Walk,
) {
    if ctx.truncated {
        return;
    }
    if walk.budget == 0 {
        walk.exhausted = true;
        node_budget_issue(ctx, pointer);
        return;
    }
    walk.budget -= 1;
    let depth_limit = max_depth();
    if depth > depth_limit {
        ctx.push(
            pointer,
            "深度上限",
            format!("嵌套不超过 {depth_limit} 层"),
            "实例嵌套过深".to_string(),
        );
        ctx.truncated = true;
        return;
    }
    if node.deny_all {
        ctx.push(
            pointer,
            "禁止",
            "不允许任何值".to_string(),
            actual_of(value, sensitive),
        );
        return;
    }
    if value.is_null() && node.nullable {
        return;
    }
    if !node.types.is_empty() && !node.types.iter().any(|kind| kind.matches(value)) {
        let expected = node
            .types
            .iter()
            .map(|kind| kind.label())
            .collect::<Vec<_>>()
            .join(" | ");
        ctx.push(pointer, "类型", expected, actual_of(value, sensitive));
        return;
    }
    if let Some(expected) = &node.const_value {
        if value != expected {
            ctx.push(
                pointer,
                "常量",
                preview(expected),
                actual_of(value, sensitive),
            );
        }
    }
    if let Some(options) = &node.enum_values {
        if !options.iter().any(|option| option == value) {
            ctx.push(
                pointer,
                "枚举",
                preview_many(options),
                actual_of(value, sensitive),
            );
        }
    }
    if value.is_number() {
        if let Some(n) = value.as_f64() {
            if let Some(minimum) = node.minimum {
                if n < minimum {
                    ctx.push(
                        pointer,
                        "最小值",
                        format!("≥ {}", minimum),
                        actual_of(value, sensitive),
                    );
                }
            }
            if let Some(maximum) = node.maximum {
                if n > maximum {
                    ctx.push(
                        pointer,
                        "最大值",
                        format!("≤ {}", maximum),
                        actual_of(value, sensitive),
                    );
                }
            }
        }
    }
    if let Some(text) = value.as_str() {
        let len = text.chars().count();
        if let Some(min) = node.min_length {
            if len < min {
                ctx.push(
                    pointer,
                    "最小长度",
                    format!("长度 ≥ {}", min),
                    if sensitive {
                        hidden()
                    } else {
                        format!("长度 {}", len)
                    },
                );
            }
        }
        if let Some(max) = node.max_length {
            if len > max {
                ctx.push(
                    pointer,
                    "最大长度",
                    format!("长度 ≤ {}", max),
                    if sensitive {
                        hidden()
                    } else {
                        format!("长度 {}", len)
                    },
                );
            }
        }
        if let Some(pattern) = &node.pattern {
            let expected = format!("匹配 /{}/", truncate_chars(&pattern.source, PATTERN_CHARS));
            if regex_util::check_text(text).is_err() {
                ctx.push(pointer, "模式", expected, "文本过长，无法匹配".to_string());
            } else if !pattern.regex.is_match(text) {
                ctx.push(pointer, "模式", expected, actual_of(value, sensitive));
            }
        }
    }
    if let Some(map) = value.as_object() {
        for name in &node.required {
            if !map.contains_key(name) {
                let child = child_pointer(pointer, name);
                ctx.push(
                    &child,
                    "必填",
                    "必填字段".to_string(),
                    "缺少该字段".to_string(),
                );
            }
        }
        for (name, sub) in &node.properties {
            if let Some(child_value) = map.get(name) {
                let child = child_pointer(pointer, name);
                let child_sensitive = sensitive || sensitive_key(name);
                validate_node(
                    sub,
                    child_value,
                    &child,
                    depth + 1,
                    child_sensitive,
                    ctx,
                    walk,
                );
                if ctx.truncated {
                    return;
                }
            }
        }
        match &node.additional {
            Additional::Allow => {}
            Additional::Deny => {
                for name in map.keys() {
                    if node.properties.iter().any(|(known, _)| known == name) {
                        continue;
                    }
                    let child = child_pointer(pointer, name);
                    let actual = if sensitive || sensitive_key(name) {
                        hidden()
                    } else {
                        truncate_chars(name, 40)
                    };
                    ctx.push(&child, "附加属性", "不允许未声明的字段".to_string(), actual);
                }
            }
            Additional::Schema(sub) => {
                for (name, child_value) in map {
                    if node.properties.iter().any(|(known, _)| known == name) {
                        continue;
                    }
                    let child = child_pointer(pointer, name);
                    let child_sensitive = sensitive || sensitive_key(name);
                    validate_node(
                        sub,
                        child_value,
                        &child,
                        depth + 1,
                        child_sensitive,
                        ctx,
                        walk,
                    );
                    if ctx.truncated {
                        return;
                    }
                }
            }
        }
    }
    if let Some(items) = value.as_array() {
        if let Some(min) = node.min_items {
            if items.len() < min {
                ctx.push(
                    pointer,
                    "最小项数",
                    format!("项数 ≥ {}", min),
                    format!("项数 {}", items.len()),
                );
            }
        }
        if let Some(max) = node.max_items {
            if items.len() > max {
                ctx.push(
                    pointer,
                    "最大项数",
                    format!("项数 ≤ {}", max),
                    format!("项数 {}", items.len()),
                );
            }
        }
        if let Some(sub) = &node.items {
            for (index, item) in items.iter().enumerate() {
                let child = format!("{}/{}", pointer, index);
                validate_node(sub, item, &child, depth + 1, sensitive, ctx, walk);
                if ctx.truncated {
                    return;
                }
            }
        }
    }
    for sub in &node.all_of {
        validate_node(sub, value, pointer, depth, sensitive, ctx, walk);
        if ctx.truncated {
            return;
        }
    }
    if !node.any_of.is_empty() {
        let mut matched = 0usize;
        for sub in &node.any_of {
            if branch_ok(sub, value, depth, sensitive, walk) {
                matched += 1;
                break;
            }
            if walk.exhausted {
                break;
            }
        }
        if walk.exhausted {
            node_budget_issue(ctx, pointer);
            return;
        }
        if matched == 0 {
            ctx.push(
                pointer,
                "任一",
                "至少满足 1 个分支".to_string(),
                "0 个分支满足".to_string(),
            );
        }
    }
    if !node.one_of.is_empty() {
        let mut matched = 0usize;
        for sub in &node.one_of {
            if branch_ok(sub, value, depth, sensitive, walk) {
                matched += 1;
            }
            if walk.exhausted {
                break;
            }
        }
        if walk.exhausted {
            node_budget_issue(ctx, pointer);
            return;
        }
        if matched != 1 {
            ctx.push(
                pointer,
                "其一",
                "恰好满足 1 个分支".to_string(),
                format!("{} 个分支满足", matched),
            );
        }
    }
}

fn branch_ok(node: &Node, value: &J, depth: usize, sensitive: bool, walk: &mut Walk) -> bool {
    let mut scratch = Ctx::new(1);
    validate_node(node, value, "", depth, sensitive, &mut scratch, walk);
    scratch.issues.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn compiled(text: &str) -> Compiled {
        let schema: J = serde_json::from_str(text).expect("schema 文本应合法");
        compile(&schema).expect("schema 应可编译")
    }

    fn report(schema_text: &str, value_text: &str, max_issues: usize) -> Report {
        let value: J = serde_json::from_str(value_text).expect("值文本应合法");
        validate(&value, &compiled(schema_text), max_issues)
    }

    fn rules(rep: &Report) -> Vec<String> {
        rep.issues.iter().map(|i| i.rule.clone()).collect()
    }

    #[test]
    fn type_accepts_each_kind() {
        let cases = [
            ("integer", "1"),
            ("number", "1.5"),
            ("string", "\"x\""),
            ("boolean", "true"),
            ("object", "{}"),
            ("array", "[]"),
            ("null", "null"),
        ];
        for (kind, value) in cases {
            let schema = format!("{{\"type\":\"{kind}\"}}");
            let rep = report(&schema, value, 0);
            assert!(rep.valid, "类型 {kind} 应接受 {value}：{:?}", rep.issues);
        }
    }

    #[test]
    fn type_rejects_mismatch_and_reports_expected() {
        let rep = report("{\"type\":\"integer\"}", "\"abc\"", 0);
        assert!(!rep.valid);
        assert_eq!(rep.issues.len(), 1);
        assert_eq!(rep.issues[0].rule, "类型");
        assert_eq!(rep.issues[0].expected, "数值");
        assert!(rep.issues[0].actual.contains("字符串"));
    }

    #[test]
    fn integer_accepts_whole_float_but_not_fraction() {
        assert!(report("{\"type\":\"integer\"}", "3.0", 0).valid);
        assert!(!report("{\"type\":\"integer\"}", "3.5", 0).valid);
    }

    #[test]
    fn type_chinese_aliases() {
        let cases = [
            ("整数", "2"),
            ("数值", "2.5"),
            ("文本", "\"好\""),
            ("布尔", "false"),
            ("对象", "{}"),
            ("数组", "[]"),
            ("null", "null"),
        ];
        for (kind, value) in cases {
            let schema = format!("{{\"type\":\"{kind}\"}}");
            assert!(report(&schema, value, 0).valid, "别名 {kind} 应可用");
        }
        // 旧中文别名「空 / 空值」已移除，统一写 null 或 nil。
        assert!(compile(&json!({"type": "空"})).is_err());
        assert!(compile(&json!({"type": "空值"})).is_err());
        assert!(report("{\"type\":\"nil\"}", "null", 0).valid);
        // 类型数组等价于联合。
        assert!(report("{\"type\":[\"string\",\"null\"]}", "null", 0).valid);
        assert!(report("{\"type\":[\"string\",\"null\"]}", "\"a\"", 0).valid);
        assert!(!report("{\"type\":[\"string\",\"null\"]}", "1", 0).valid);
        assert!(compile(&json!({"type": "火星"})).is_err());
    }

    #[test]
    fn required_and_nested_pointer() {
        let schema = r#"{
            "type":"object",
            "required":["用户"],
            "properties":{
                "用户":{"type":"array","items":{
                    "type":"object",
                    "required":["名"],
                    "properties":{"名":{"type":"string"}}
                }}
            }
        }"#;
        let rep = report(schema, r#"{"用户":[{"名":1}]}"#, 0);
        assert!(!rep.valid);
        assert_eq!(rep.issues.len(), 1);
        assert_eq!(rep.issues[0].pointer, "/用户/0/名");
        assert_eq!(rep.issues[0].rule, "类型");

        assert!(report(schema, r#"{"用户":[{"名":"甲"}]}"#, 0).valid);

        // 根对象缺少必填字段：pointer 指向缺失的键本身。
        let rep = report(schema, "{}", 0);
        assert_eq!(rep.issues[0].pointer, "/用户");
        assert_eq!(rep.issues[0].rule, "必填");
        assert_eq!(rep.issues[0].expected, "必填字段");
    }

    #[test]
    fn pointer_escapes_slash_and_tilde() {
        let schema = r#"{"type":"object","required":["a/b~c"]}"#;
        let rep = report(schema, "{}", 0);
        assert_eq!(rep.issues[0].pointer, "/a~1b~0c");
    }

    #[test]
    fn additional_properties_bool() {
        let schema = r#"{
            "type":"object",
            "properties":{"名":{"type":"string"}},
            "additionalProperties":false
        }"#;
        let rep = report(schema, r#"{"名":"甲","额外":1}"#, 0);
        assert!(!rep.valid);
        assert_eq!(rep.issues[0].pointer, "/额外");
        assert_eq!(rep.issues[0].rule, "附加属性");
        assert!(report(schema, r#"{"名":"甲"}"#, 0).valid);
        assert!(report(schema, r#"{"名":"甲","额外":1}"#, 0).issues.len() == 1);
    }

    #[test]
    fn additional_properties_schema() {
        let schema = r#"{
            "type":"object",
            "properties":{"名":{"type":"string"}},
            "additionalProperties":{"type":"integer"}
        }"#;
        assert!(report(schema, r#"{"名":"甲","年龄":3}"#, 0).valid);
        let rep = report(schema, r#"{"名":"甲","年龄":"三"}"#, 0);
        assert_eq!(rep.issues[0].pointer, "/年龄");
        assert_eq!(rep.issues[0].rule, "类型");
    }

    #[test]
    fn items_and_item_counts() {
        let schema = r#"{"type":"array","items":{"type":"integer"},"minItems":2,"maxItems":3}"#;
        assert!(report(schema, "[1,2]", 0).valid);
        let rep = report(schema, "[1]", 0);
        assert!(rules(&rep).contains(&"最小项数".to_string()));
        let rep = report(schema, "[1,2,3,4]", 0);
        assert!(rules(&rep).contains(&"最大项数".to_string()));
        let rep = report(schema, "[1,\"a\"]", 0);
        assert_eq!(rep.issues[0].pointer, "/1");
    }

    #[test]
    fn string_lengths_and_pattern() {
        let schema = r#"{"type":"string","minLength":2,"maxLength":4}"#;
        assert!(report(schema, "\"ab\"", 0).valid);
        assert_eq!(report(schema, "\"a\"", 0).issues[0].rule, "最小长度");
        assert_eq!(report(schema, "\"abcde\"", 0).issues[0].rule, "最大长度");
        // 长度按字符计，不按字节。
        assert!(report(schema, "\"中文\"", 0).valid);

        let schema = r#"{"type":"string","pattern":"^[a-z]+$"}"#;
        assert!(report(schema, "\"abc\"", 0).valid);
        let rep = report(schema, "\"abc1\"", 0);
        assert_eq!(rep.issues[0].rule, "模式");
        assert!(rep.issues[0].expected.contains("[a-z]"));

        // 非法 pattern 在编译期报错。
        let bad = compile(&json!({"type": "string", "pattern": "("}));
        assert!(bad.is_err());
        assert!(bad.unwrap_err().contains("pattern 无效"));
    }

    #[test]
    fn enum_and_const() {
        let schema = r#"{"enum":["红","绿",3]}"#;
        assert!(report(schema, "\"绿\"", 0).valid);
        let rep = report(schema, "\"蓝\"", 0);
        assert_eq!(rep.issues[0].rule, "枚举");

        let schema = r#"{"const":{"k":1}}"#;
        assert!(report(schema, r#"{"k":1}"#, 0).valid);
        let rep = report(schema, r#"{"k":2}"#, 0);
        assert_eq!(rep.issues[0].rule, "常量");
        assert!(compile(&json!({"enum": 1})).is_err());
    }

    #[test]
    fn numeric_bounds() {
        let schema = r#"{"type":"number","minimum":1,"maximum":10}"#;
        assert!(report(schema, "1", 0).valid);
        assert!(report(schema, "10", 0).valid);
        assert_eq!(report(schema, "0.5", 0).issues[0].rule, "最小值");
        assert_eq!(report(schema, "11", 0).issues[0].rule, "最大值");
        assert!(compile(&json!({"minimum": "1"})).is_err());
    }

    #[test]
    fn any_of_all_of_one_of() {
        let rep = report(
            r#"{"anyOf":[{"type":"integer"},{"type":"string"}]}"#,
            "true",
            0,
        );
        assert_eq!(rep.issues[0].rule, "任一");
        assert!(
            report(
                r#"{"anyOf":[{"type":"integer"},{"type":"string"}]}"#,
                "\"a\"",
                0
            )
            .valid
        );

        let rep = report(r#"{"allOf":[{"type":"integer"},{"minimum":5}]}"#, "3", 0);
        assert_eq!(rep.issues[0].rule, "最小值");
        assert!(report(r#"{"allOf":[{"type":"integer"},{"minimum":5}]}"#, "6", 0).valid);

        // 整数同时满足 integer 与 number，oneOf 必须恰好 1 个分支。
        let rep = report(
            r#"{"oneOf":[{"type":"integer"},{"type":"number"}]}"#,
            "3",
            0,
        );
        assert_eq!(rep.issues[0].rule, "其一");
        assert_eq!(rep.issues[0].actual, "2 个分支满足");
        assert!(
            report(
                r#"{"oneOf":[{"type":"integer"},{"type":"string"}]}"#,
                "3",
                0
            )
            .valid
        );

        assert!(compile(&json!({"anyOf": []})).is_err());
        assert!(compile(&json!({"oneOf": [{"type": "integer"}, 3]})).is_err());
    }

    #[test]
    fn nullable_allows_null_only() {
        let schema = r#"{"type":"string","nullable":true}"#;
        assert!(report(schema, "null", 0).valid);
        assert!(report(schema, "\"a\"", 0).valid);
        assert!(!report(schema, "1", 0).valid);
        assert!(compile(&json!({"nullable": "yes"})).is_err());
    }

    #[test]
    fn boolean_schema() {
        assert!(report("true", "1", 0).valid);
        let rep = report("false", "1", 0);
        assert_eq!(rep.issues[0].rule, "禁止");
        assert_eq!(rep.issues[0].pointer, "");
    }

    #[test]
    fn unknown_keyword_is_rejected_with_path() {
        let err = compile(&json!({
            "type": "object",
            "properties": {"名": {"type": "string", "奇怪": 1}}
        }))
        .unwrap_err();
        assert!(err.contains("未知关键字「奇怪」"), "{err}");
        assert!(err.contains("/properties/名"), "{err}");

        let err = compile(&json!({"$schema": "https://x"})).unwrap_err();
        assert!(err.contains("未知关键字「$schema」"), "{err}");
    }

    #[test]
    fn schema_shape_errors() {
        assert!(compile(&json!("x")).is_err());
        assert!(compile(&json!({"type": 3})).is_err());
        assert!(compile(&json!({"required": "名"})).is_err());
        assert!(compile(&json!({"properties": []})).is_err());
        assert!(compile(&json!({"items": [{"type": "integer"}]})).is_err());
        assert!(compile(&json!({"minItems": -1})).is_err());
    }

    #[test]
    fn issues_are_truncated_at_cap() {
        let schema = r#"{"type":"array","items":{"type":"integer"}}"#;
        let value = r#"["a","b","c","d","e"]"#;
        let rep = report(schema, value, 2);
        assert!(!rep.valid);
        assert_eq!(rep.issues.len(), 2);
        assert!(rep.truncated);

        let rep = report(schema, value, 0);
        assert_eq!(rep.issues.len(), 5);
        assert!(!rep.truncated);

        // 默认不限制错误条数：max_issues 超过配置上限时不再被 settings 截断。
        let many: Vec<String> = (0..150).map(|i| format!("\"{i}\"")).collect();
        let value = format!("[{}]", many.join(","));
        let rep = report(schema, &value, 10_000);
        assert_eq!(rep.issues.len(), 150);
        assert!(!rep.truncated);
    }

    #[test]
    fn deep_schema_is_allowed_by_default() {
        let mut schema = json!({"type": "integer"});
        for _ in 0..40 {
            schema = json!({"type": "array", "items": schema});
        }
        compile(&schema).expect("默认不限制嵌套深度");
    }

    #[test]
    fn oversized_schema_is_allowed_by_default() {
        let schema = json!({"const": "x".repeat(1024 * 1024 + 16)});
        compile(&schema).expect("默认不限制 schema 字节数");
    }

    #[test]
    fn sensitive_values_are_hidden() {
        let schema = r#"{
            "type":"object",
            "properties":{
                "password":{"type":"integer"},
                "密码":{"type":"integer"},
                "名":{"type":"integer"}
            }
        }"#;
        let rep = report(
            schema,
            r#"{"password":"hunter2-secret","密码":"另一个秘密","名":"可见"}"#,
            0,
        );
        assert!(!rep.valid);
        assert_eq!(rep.issues.len(), 3);
        for issue in &rep.issues {
            if issue.pointer == "/名" {
                assert!(issue.actual.contains("字符串"));
            } else {
                assert_eq!(issue.actual, "已隐藏（敏感字段）");
            }
        }
        let joined = format!("{:?}", rep.issues);
        assert!(!joined.contains("hunter2"), "{joined}");
        assert!(!joined.contains("另一个秘密"), "{joined}");
    }

    #[test]
    fn actual_is_bounded() {
        let long: String = "长".repeat(200);
        let value = J::String(long);
        let rep = validate(&value, &compiled(r#"{"type":"integer"}"#), 0);
        let actual = &rep.issues[0].actual;
        assert!(actual.chars().count() <= ACTUAL_CHARS, "{actual}");
        assert!(actual.contains('…'), "{actual}");
        assert!(!actual.contains(&"长".repeat(50)), "{actual}");
    }

    #[test]
    fn from_type_builds_expected_schemas() {
        use crate::lang::types::parse_type;

        let ty = parse_type("数值").unwrap();
        assert_eq!(from_type(&ty).unwrap(), json!({"type": "number"}));

        let ty = parse_type("@[文本]").unwrap();
        assert_eq!(
            from_type(&ty).unwrap(),
            json!({"type": "array", "items": {"type": "string"}})
        );

        let ty = parse_type("{名:文本,年龄:数值?}").unwrap();
        let schema = from_type(&ty).unwrap();
        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "名": {"type": "string"},
                    "年龄": {"type": "number", "nullable": true}
                },
                "required": ["名"],
                "additionalProperties": false
            })
        );
        // 生成的 schema 必须能通过 compile 并真的能校验。
        let compiled_schema = compile(&schema).expect("生成的 schema 应可编译");
        let ok: J = serde_json::from_str(r#"{"名":"甲","年龄":3}"#).unwrap();
        assert!(validate(&ok, &compiled_schema, 0).valid);

        let ty = parse_type("文本|数值").unwrap();
        assert_eq!(
            from_type(&ty).unwrap(),
            json!({"anyOf": [{"type": "string"}, {"type": "number"}]})
        );

        let ty = parse_type("任意").unwrap();
        assert_eq!(from_type(&ty).unwrap(), json!({}));
        // 空值类型名已从类型表达式移除，内部 Type::Null 仍可生成 null schema。
        assert_eq!(
            from_type(&crate::lang::types::Type::Null).unwrap(),
            json!({"type": "null"})
        );
    }

    #[test]
    fn every_generated_schema_compiles() {
        use crate::lang::types::parse_type;
        for raw in [
            "任意",
            "文本",
            "数值",
            "布尔",
            "字节",
            "时间",
            "@[数值]",
            "{名:文本}",
            "文本?",
        ] {
            let ty = parse_type(raw).expect(raw);
            let schema = from_type(&ty).expect(raw);
            compile(&schema).expect(raw);
        }
    }

    #[test]
    fn node_budget_allows_large_instance_by_default() {
        // 默认不限制节点数：大实例完整遍历，不会被标记截断。
        let items: Vec<J> = (0..10_000).map(|_| json!(1)).collect();
        let value = J::Array(items);
        let rep = validate(
            &value,
            &compiled(r#"{"type":"array","items":{"type":"integer"}}"#),
            0,
        );
        assert!(rep.valid);
        assert!(!rep.truncated);
    }

    #[test]
    fn no_panic_on_deep_instance() {
        // 32 层 schema 配 200 层实例：schema 走到叶子后不再递归，必须安全返回。
        let mut schema = json!({"type": "integer"});
        for _ in 0..30 {
            schema = json!({"type": "array", "items": schema});
        }
        let compiled_schema = compile(&schema).expect("32 层以内应可编译");
        let mut value = json!(1);
        for _ in 0..200 {
            value = json!([value]);
        }
        let rep = validate(&value, &compiled_schema, 0);
        // 第 31 层的实例仍是数组，而 schema 叶子要求整数：只报一条，不递归、不 panic。
        assert!(!rep.valid);
        assert_eq!(rep.issues.len(), 1);
        assert_eq!(rep.issues[0].rule, "类型");
        assert_eq!(rep.issues[0].pointer.matches('/').count(), 30);
    }
}
