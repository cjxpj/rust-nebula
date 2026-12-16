//! S9 配置基础：兼容 INI/YAML 的读取、文件内默认值、secret 引用与 schema 校验。
//! 零新增依赖；YAML 只实现映射、序列、标量、注释这些配置常用子集。

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use indexmap::IndexMap;

use crate::value::Value;

pub const CONFIG_DIR: &str = "private/system/config";
pub const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_SECRET_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigKind {
    Yaml,
    Ini,
}

impl ConfigKind {
    pub fn for_path(path: &Path) -> ConfigKind {
        let lower = path.to_string_lossy().to_lowercase();
        if lower.ends_with(".yaml") || lower.ends_with(".yml") {
            ConfigKind::Yaml
        } else {
            ConfigKind::Ini
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Null,
    Str(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    Map(IndexMap<String, Node>),
    Seq(Vec<Node>),
}

impl Node {
    pub fn type_name(&self) -> &'static str {
        match self {
            Node::Null => "空",
            Node::Str(_) => "字符串",
            Node::Bool(_) => "布尔",
            Node::Int(_) => "整数",
            Node::Float(_) => "浮点",
            Node::Map(_) => "映射",
            Node::Seq(_) => "列表",
        }
    }

    pub fn as_text(&self) -> String {
        match self {
            Node::Null => String::new(),
            Node::Str(s) => s.clone(),
            Node::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            Node::Int(n) => n.to_string(),
            Node::Float(f) => crate::util::fmt_float(*f),
            Node::Map(_) | Node::Seq(_) => yaml_dump(self, 0),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Node::Null => Value::Null,
            Node::Str(s) => Value::Str(s.clone()),
            Node::Bool(b) => Value::Bool(*b),
            Node::Int(n) => Value::Int(*n),
            Node::Float(f) => Value::Float(*f),
            Node::Map(m) => Value::map(
                m.iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect::<IndexMap<_, _>>(),
            ),
            Node::Seq(v) => Value::list(v.iter().map(Node::to_value).collect()),
        }
    }

    fn is_empty_text(&self) -> bool {
        self.as_text().trim().is_empty()
    }

    fn as_map_get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(m) => m.get(key),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigDoc {
    pub path: PathBuf,
    pub kind: ConfigKind,
    pub raw: String,
    pub root: Node,
}

impl ConfigDoc {
    pub fn load(path: &Path) -> Result<ConfigDoc, String> {
        if let Ok(meta) = fs::metadata(path) {
            if meta.len() > MAX_CONFIG_BYTES {
                return Err(format!(
                    "配置文件过大：{}（上限 {} 字节）",
                    path.display(),
                    MAX_CONFIG_BYTES
                ));
            }
        }
        let raw = match fs::read(path) {
            Ok(bytes) => {
                if bytes.len() as u64 > MAX_CONFIG_BYTES {
                    return Err(format!(
                        "配置文件过大：{}（上限 {} 字节）",
                        path.display(),
                        MAX_CONFIG_BYTES
                    ));
                }
                String::from_utf8(bytes)
                    .map_err(|_| format!("配置文件不是合法 UTF-8：{}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("读取配置文件失败：{}（{}）", path.display(), e)),
        };
        let kind = ConfigKind::for_path(path);
        let root = match kind {
            ConfigKind::Yaml => parse_yaml(&raw),
            ConfigKind::Ini => root_from_ini(&parse_ini(&raw)),
        };
        Ok(ConfigDoc {
            path: path.to_path_buf(),
            kind,
            raw,
            root,
        })
    }

    /// 由配置文本构造文档（不读文件，`格式` 为 yaml / ini）。
    pub fn from_text(kind: ConfigKind, raw: &str) -> Result<ConfigDoc, String> {
        if raw.len() as u64 > MAX_CONFIG_BYTES {
            return Err(format!("配置文本过大（上限 {} 字节）", MAX_CONFIG_BYTES));
        }
        let root = match kind {
            ConfigKind::Yaml => parse_yaml(raw),
            ConfigKind::Ini => root_from_ini(&parse_ini(raw)),
        };
        Ok(ConfigDoc {
            path: PathBuf::new(),
            kind,
            raw: raw.to_string(),
            root,
        })
    }

    pub fn get_node(&self, node: &str) -> Option<&Node> {
        if node.trim().is_empty() {
            return Some(&self.root);
        }
        match self.kind {
            ConfigKind::Yaml => get_yaml_path(&self.root, &split_dot(node)),
            ConfigKind::Ini => {
                let (section, key) = split_ini_node(node);
                match &self.root {
                    Node::Map(m) => {
                        if section.is_empty() {
                            m.get(&key)
                        } else {
                            m.get(&section).and_then(|s| s.as_map_get(&key))
                        }
                    }
                    _ => None,
                }
            }
        }
    }

    /// 文件值优先，缺失或空值时返回默认值。
    pub fn effective_text(&self, node: &str, default: &str) -> String {
        match self.get_node(node) {
            Some(n) if !n.is_empty_text() => n.as_text(),
            _ => default.to_string(),
        }
    }

    pub fn effective_value(&self, node: &str, default: &str) -> Value {
        match self.get_node(node) {
            Some(Node::Null) | None => Value::Str(default.to_string()),
            Some(n) => n.to_value(),
        }
    }

    pub fn top_keys(&self) -> Vec<String> {
        match &self.root {
            Node::Map(m) => m.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }
}

/// 按格式名选择配置解析方式（yaml / yml / ini，大小写不敏感）。
pub fn kind_from_name(name: &str) -> Result<ConfigKind, String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "yaml" | "yml" => Ok(ConfigKind::Yaml),
        "ini" => Ok(ConfigKind::Ini),
        other => Err(format!("不支持的配置格式：{other}（可用 yaml / ini）")),
    }
}

fn split_dot(node: &str) -> Vec<String> {
    node.split('.')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

fn split_ini_node(node: &str) -> (String, String) {
    match node.rfind('.') {
        Some(i) => (node[..i].to_string(), node[i + 1..].to_string()),
        None => (String::new(), node.to_string()),
    }
}

fn get_yaml_path<'a>(root: &'a Node, segs: &[String]) -> Option<&'a Node> {
    let mut cur = root;
    for seg in segs {
        cur = match cur {
            Node::Map(m) => m.get(seg)?,
            _ => return None,
        };
    }
    Some(cur)
}

// ---------------------------------------------------------------------------
// YAML
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct YLine {
    indent: usize,
    content: String,
}

pub fn parse_yaml(text: &str) -> Node {
    let lines = yaml_lines(text);
    if lines.is_empty() {
        return Node::Map(IndexMap::new());
    }
    let mut i = 0;
    parse_yaml_block(&lines, &mut i, lines[0].indent)
}

fn yaml_lines(text: &str) -> Vec<YLine> {
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim_start_matches(|c| c == ' ' || c == '\t');
        let indent = raw.len() - trimmed.len();
        let content = strip_yaml_comment(trimmed).trim_end();
        if !content.is_empty() {
            out.push(YLine {
                indent,
                content: content.to_string(),
            });
        }
    }
    out
}

fn strip_yaml_comment(s: &str) -> &str {
    let b = s.as_bytes();
    let (mut i, mut quote, mut escape) = (0, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if quote == b'"' {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                quote = 0;
            }
        } else if quote == b'\'' {
            if c == b'\'' {
                if i + 1 < b.len() && b[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'#' if i == 0 || b[i - 1].is_ascii_whitespace() => return &s[..i],
                _ => {}
            }
        }
        i += 1;
    }
    s
}

fn is_seq_line(content: &str) -> bool {
    content == "-" || content.starts_with("- ")
}

fn parse_yaml_block(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    if *i >= lines.len() {
        return Node::Map(IndexMap::new());
    }
    if is_seq_line(&lines[*i].content) {
        parse_yaml_seq(lines, i, indent)
    } else {
        parse_yaml_map(lines, i, indent)
    }
}

fn parse_yaml_map(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    let mut map = IndexMap::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent < indent || (line.indent == indent && is_seq_line(&line.content)) {
            break;
        }
        if line.indent > indent {
            *i += 1;
            continue;
        }
        let Some((key, rest)) = split_yaml_key(&line.content) else {
            *i += 1;
            continue;
        };
        *i += 1;
        let value = if !rest.is_empty() {
            parse_flow_or_scalar(rest)
        } else if *i < lines.len() && lines[*i].indent > indent {
            let child_indent = lines[*i].indent;
            parse_yaml_block(lines, i, child_indent)
        } else {
            Node::Null
        };
        map.insert(key, value);
    }
    Node::Map(map)
}

fn parse_yaml_seq(lines: &[YLine], i: &mut usize, indent: usize) -> Node {
    let mut out = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent != indent || !is_seq_line(&line.content) {
            break;
        }
        let after_dash = &line.content[1..];
        let rest = after_dash.trim_start();
        let item_indent = indent + 1 + (after_dash.len() - rest.len());
        *i += 1;
        if rest.is_empty() {
            if *i < lines.len() && lines[*i].indent > indent {
                let child_indent = lines[*i].indent;
                out.push(parse_yaml_block(lines, i, child_indent));
            } else {
                out.push(Node::Null);
            }
        } else if split_yaml_key(rest).is_some() {
            // `- name: a` 是序列中的映射项，后续缩进行属于同一个映射。
            let start = *i;
            let mut end = start;
            while end < lines.len() && lines[end].indent > indent {
                end += 1;
            }
            let mut block = Vec::with_capacity(1 + end - start);
            block.push(YLine {
                indent: item_indent,
                content: rest.to_string(),
            });
            block.extend_from_slice(&lines[start..end]);
            let mut bi = 0;
            out.push(parse_yaml_block(&block, &mut bi, item_indent));
            *i = end;
        } else {
            out.push(parse_flow_or_scalar(rest));
        }
    }
    Node::Seq(out)
}

fn split_yaml_key(s: &str) -> Option<(String, &str)> {
    let b = s.as_bytes();
    let (mut i, mut quote, mut escape) = (0, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if quote == b'"' {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                quote = 0;
            }
        } else if quote == b'\'' {
            if c == b'\'' {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b':' if i + 1 == b.len() || b[i + 1].is_ascii_whitespace() => {
                    return Some((unquote_yaml(s[..i].trim()), s[i + 1..].trim()));
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn parse_flow_or_scalar(s: &str) -> Node {
    let s = s.trim();
    if s.starts_with('[') && s.ends_with(']') {
        let mut out = Vec::new();
        for part in split_flow_items(&s[1..s.len() - 1]) {
            if !part.trim().is_empty() {
                out.push(parse_flow_or_scalar(part.trim()));
            }
        }
        return Node::Seq(out);
    }
    if s.starts_with('{') && s.ends_with('}') {
        let mut map = IndexMap::new();
        for part in split_flow_items(&s[1..s.len() - 1]) {
            if let Some((k, v)) = split_yaml_key(part.trim()) {
                map.insert(k, parse_flow_or_scalar(v));
            }
        }
        return Node::Map(map);
    }
    parse_scalar(s)
}

fn split_flow_items(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut start, mut depth, mut quote, mut i) = (0, 0i32, 0u8, 0);
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if quote == b'"' && c == b'\\' {
                i += 2;
                continue;
            }
            if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'[' | b'{' => depth += 1,
                b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

fn parse_scalar(s: &str) -> Node {
    let s = s.trim();
    if s.is_empty() {
        return Node::Null;
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return Node::Str(unescape_double(&s[1..s.len() - 1]));
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Node::Str(s[1..s.len() - 1].replace("''", "'"));
    }
    if s.eq_ignore_ascii_case("null") || s == "~" {
        return Node::Null;
    }
    if s.eq_ignore_ascii_case("true") {
        return Node::Bool(true);
    }
    if s.eq_ignore_ascii_case("false") {
        return Node::Bool(false);
    }
    if let Ok(n) = s.parse::<i64>() {
        return Node::Int(n);
    }
    if (s.contains('.') || s.contains('e') || s.contains('E'))
        && !s.eq_ignore_ascii_case("nan")
        && !s.eq_ignore_ascii_case("inf")
        && !s.eq_ignore_ascii_case("-inf")
    {
        if let Ok(f) = s.parse::<f64>() {
            return Node::Float(f);
        }
    }
    Node::Str(s.to_string())
}

fn unquote_yaml(s: &str) -> String {
    match parse_scalar(s) {
        Node::Str(v) => v,
        n => n.as_text(),
    }
}

fn unescape_double(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub fn yaml_dump(node: &Node, indent: usize) -> String {
    match node {
        Node::Map(m) => {
            if m.is_empty() {
                return "{}\n".to_string();
            }
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for (k, v) in m {
                match v {
                    Node::Map(cm) if !cm.is_empty() => {
                        out.push_str(&format!("{}{}:\n", pad, k));
                        out.push_str(&yaml_dump(v, indent + 2));
                    }
                    Node::Seq(s) if !s.is_empty() => {
                        out.push_str(&format!("{}{}:\n", pad, k));
                        out.push_str(&yaml_dump(v, indent + 2));
                    }
                    Node::Map(_) => out.push_str(&format!("{}{}: {{}}\n", pad, k)),
                    Node::Seq(_) => out.push_str(&format!("{}{}: []\n", pad, k)),
                    _ => out.push_str(&format!(
                        "{}{}: {}\n",
                        pad,
                        k,
                        yaml_scalar_literal(&v.as_text())
                    )),
                }
            }
            out
        }
        Node::Seq(items) => {
            if items.is_empty() {
                return "[]\n".to_string();
            }
            let mut out = String::new();
            let pad = " ".repeat(indent);
            for item in items {
                match item {
                    Node::Map(m) if !m.is_empty() => {
                        out.push_str(&format!("{}- \n", pad));
                        out.push_str(&yaml_dump(item, indent + 2));
                    }
                    Node::Seq(s) if !s.is_empty() => {
                        out.push_str(&format!("{}- \n", pad));
                        out.push_str(&yaml_dump(item, indent + 2));
                    }
                    _ => out.push_str(&format!(
                        "{}- {}\n",
                        pad,
                        yaml_scalar_literal(&item.as_text())
                    )),
                }
            }
            out
        }
        _ => format!("{}\n", yaml_scalar_literal(&node.as_text())),
    }
}

fn yaml_scalar_literal(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.trim() != s
        || s.chars().any(|c| c.is_control())
        || s.contains(": ")
        || s.contains(" #")
        || s.starts_with(|c: char| {
            matches!(
                c,
                '#' | '['
                    | ']'
                    | '{'
                    | '}'
                    | '&'
                    | '*'
                    | '!'
                    | '|'
                    | '>'
                    | '\''
                    | '"'
                    | '%'
                    | '@'
                    | '\u{60}'
                    | '-'
                    | '?'
                    | ':'
            )
        })
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "~"
        )
        || s.parse::<f64>().is_ok();
    if !needs_quote {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// INI
// ---------------------------------------------------------------------------

pub(crate) type IniMap = IndexMap<String, IndexMap<String, Node>>;

pub(crate) fn parse_ini(text: &str) -> IniMap {
    let mut map: IniMap = IndexMap::new();
    let mut section = String::new();
    let mut last_key: Option<String> = None;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            last_key = None;
            continue;
        }
        // 缩进且不含 `=` 的行是上一个键的续行（描述可写多行）。
        if raw.starts_with([' ', '\t']) && !line.contains('=') {
            if let Some(key) = &last_key {
                if let Some(Node::Str(value)) = map
                    .get_mut(&section)
                    .and_then(|sec| sec.get_mut(key))
                {
                    if !value.is_empty() {
                        value.push('\n');
                    }
                    value.push_str(line);
                    continue;
                }
            }
        }
        if let Some((k, v)) = line.split_once('=').or_else(|| line.split_once(':')) {
            let key = k.trim().to_string();
            map.entry(section.clone())
                .or_default()
                .insert(key.clone(), Node::Str(v.trim().to_string()));
            last_key = Some(key);
        }
    }
    map
}

fn root_from_ini(map: &IniMap) -> Node {
    let mut root = IndexMap::new();
    for (name, sec) in map {
        if name.is_empty() {
            for (k, v) in sec {
                root.insert(k.clone(), v.clone());
            }
        } else {
            let child = root
                .entry(name.clone())
                .or_insert_with(|| Node::Map(IndexMap::new()));
            if let Node::Map(m) = child {
                for (k, v) in sec {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
    }
    Node::Map(root)
}

fn dump_ini(map: &IniMap) -> String {
    let mut out = String::new();
    if let Some(sec) = map.get("") {
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v.as_text()));
        }
    }
    for (name, sec) in map {
        if name.is_empty() {
            continue;
        }
        out.push_str(&format!("\n[{}]\n", name));
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v.as_text()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 路径、写入、secret、schema
// ---------------------------------------------------------------------------

/// 解析配置文件名：绝对路径原样返回，其余按数据目录解析。
pub fn resolve_path(file_name: &str) -> String {
    let base = crate::layout::app_dir_path();
    if Path::new(file_name).is_absolute() {
        return file_name.to_string();
    }
    base.join(file_name).to_string_lossy().into_owned()
}

// ---------------------------------------------------------------------------
// 运行期环境
// ---------------------------------------------------------------------------

/// 子进程与扩展查找使用的 PATH 默认值（Windows 系统目录 / Unix 标准目录）。
pub const DEFAULT_PATH: &str = if cfg!(windows) {
    r"C:\Windows\system32;C:\Windows"
} else {
    "/usr/local/bin:/usr/bin:/bin"
};
/// Windows 系统目录默认值。
pub const DEFAULT_SYSTEM_ROOT: &str = r"C:\Windows";
/// Windows 可执行文件扩展名默认值。
pub const DEFAULT_PATHEXT: &str = ".EXE;.CMD;.BAT;.COM";
/// 文件锁记录的主机名默认值。
pub const DEFAULT_HOST_NAME: &str = "unknown";

/// 读取进程环境变量：`$环境变量` 与 `%变量%` 路径展开的唯一入口。
pub fn env_var(name: &str, default: &str) -> String {
    env_var_opt(name).unwrap_or_else(|| default.to_string())
}

/// 读取进程环境变量；未设置时返回 None，供路径展开保留原文。
pub fn env_var_opt(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// 运行环境项统一存放在全局变量：脚本用 `$全局变量 PATH 值$` 定义，缺省回退平台默认值。
fn runtime_key(key: &str) -> String {
    let key = key.trim();
    if key.eq_ignore_ascii_case("path") {
        "PATH".to_string()
    } else if key.eq_ignore_ascii_case("systemroot") {
        "SystemRoot".to_string()
    } else if key.eq_ignore_ascii_case("windir") {
        "WINDIR".to_string()
    } else if key.eq_ignore_ascii_case("pathext") {
        "PATHEXT".to_string()
    } else if key == "主机名" || key.eq_ignore_ascii_case("hostname") {
        "主机名".to_string()
    } else {
        key.to_string()
    }
}

/// 运行环境项的默认值；WINDIR 跟随 SystemRoot。
fn runtime_env_default(key: &str) -> String {
    match key {
        "PATH" => DEFAULT_PATH.to_string(),
        "SystemRoot" => DEFAULT_SYSTEM_ROOT.to_string(),
        "WINDIR" => runtime_env("SystemRoot", DEFAULT_SYSTEM_ROOT),
        "PATHEXT" => DEFAULT_PATHEXT.to_string(),
        _ => DEFAULT_HOST_NAME.to_string(),
    }
}

/// 读取运行环境项；全局变量未设置或为空时用调用方给的 default。
pub fn runtime_env(key: &str, default: &str) -> String {
    match crate::value::get_global_var(&runtime_key(key)) {
        Some(value) => {
            let text = crate::util::any_to_string(&value);
            if text.trim().is_empty() {
                default.to_string()
            } else {
                text
            }
        }
        None => default.to_string(),
    }
}

/// 读取运行环境项的有效值（已合并平台默认值）。
pub fn effective_runtime_env(key: &str) -> String {
    let key = runtime_key(key);
    runtime_env(&key, &runtime_env_default(&key))
}

/// 子进程保留的最小环境：PATH，Windows 另加 SystemRoot / WINDIR，全部来自运行环境。
pub fn process_env_items() -> Vec<(String, String)> {
    let mut items = vec![("PATH".to_string(), runtime_env("PATH", DEFAULT_PATH))];
    if cfg!(windows) {
        let root = runtime_env("SystemRoot", DEFAULT_SYSTEM_ROOT);
        items.push(("SystemRoot".to_string(), root.clone()));
        items.push(("WINDIR".to_string(), runtime_env("WINDIR", &root)));
    }
    items.retain(|(_, v)| !v.is_empty());
    items
}

/// Windows 可执行文件扩展名列表（来自运行环境 PATHEXT）。
pub fn ext_pathex() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    runtime_env("PATHEXT", DEFAULT_PATHEXT)
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// 文件锁记录的主机名（来自运行环境「主机名」）。
pub fn host_name() -> String {
    runtime_env("主机名", DEFAULT_HOST_NAME)
}

// ---------------------------------------------------------------------------
// 写入、secret、schema
// ---------------------------------------------------------------------------

pub fn write_setting(path: &Path, node: &str, value: &str) -> Result<(), String> {
    let current = read_for_update(path)?;
    let out = match ConfigKind::for_path(path) {
        ConfigKind::Yaml => {
            let mut root = parse_yaml(&current);
            set_yaml_path(&mut root, &split_dot(node), value);
            yaml_dump(&root, 0)
        }
        ConfigKind::Ini => {
            let mut map = parse_ini(&current);
            let (section, key) = split_ini_node(node);
            map.entry(section)
                .or_default()
                .insert(key, Node::Str(value.to_string()));
            dump_ini(&map)
        }
    };
    if out.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!(
            "写入后的配置过大：{}（上限 {} 字节）",
            path.display(),
            MAX_CONFIG_BYTES
        ));
    }
    crate::atomic_fs::write_atomic(path, out.as_bytes())
        .map_err(|e| format!("写入配置失败：{}（{}）", path.display(), e))
}

fn read_for_update(path: &Path) -> Result<String, String> {
    match fs::metadata(path) {
        Ok(meta) => {
            if meta.len() > MAX_CONFIG_BYTES {
                return Err(format!(
                    "配置文件过大：{}（上限 {} 字节）",
                    path.display(),
                    MAX_CONFIG_BYTES
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("读取配置失败：{}（{}）", path.display(), e)),
    }
    fs::read_to_string(path).map_err(|e| format!("读取配置失败：{}（{}）", path.display(), e))
}

fn set_yaml_path(cur: &mut Node, segs: &[String], value: &str) {
    if segs.is_empty() {
        return;
    }
    if !matches!(cur, Node::Map(_)) {
        *cur = Node::Map(IndexMap::new());
    }
    let Node::Map(map) = cur else { return };
    if segs.len() == 1 {
        map.insert(segs[0].clone(), Node::Str(value.to_string()));
        return;
    }
    let entry = map
        .entry(segs[0].clone())
        .or_insert_with(|| Node::Map(IndexMap::new()));
    set_yaml_path(entry, &segs[1..], value);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSource {
    File(PathBuf),
}

pub fn parse_secret_ref(raw: &str) -> Option<SecretSource> {
    let rest = raw.trim().strip_prefix("secret://")?;
    if let Some(path) = rest.strip_prefix("file/") {
        return (!path.is_empty()).then(|| SecretSource::File(PathBuf::from(path)));
    }
    None
}

pub fn resolve_secret(raw: &str, config_path: &Path) -> Result<String, String> {
    match parse_secret_ref(raw) {
        Some(SecretSource::File(rel)) => {
            let path = if let Some(id) = crate::tenant::current() {
                crate::tenant::resolve_path(&id, &rel)
                    .map_err(|e| format!("secret 文件路径越界：{e}"))?
            } else if rel.is_absolute() {
                rel
            } else {
                let base = config_path.parent().unwrap_or_else(|| Path::new("."));
                normalize_relative(base, &rel)
                    .ok_or_else(|| format!("secret 文件路径不能包含 ..：{}", rel.display()))?
            };
            crate::sandbox::guard_path_arg(&path.to_string_lossy()).map_err(|e| e.to_string())?;
            let meta = fs::metadata(&path)
                .map_err(|_| format!("secret 文件不存在：{}", path.display()))?;
            if meta.len() > MAX_SECRET_BYTES {
                return Err(format!(
                    "secret 文件过大：{}（上限 {} 字节）",
                    path.display(),
                    MAX_SECRET_BYTES
                ));
            }
            let mut file = fs::File::open(&path)
                .map_err(|e| format!("读取 secret 文件失败：{}（{}）", path.display(), e))?;
            let mut bytes = Vec::new();
            file.by_ref()
                .take(MAX_SECRET_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("读取 secret 文件失败：{}（{}）", path.display(), e))?;
            if bytes.len() as u64 > MAX_SECRET_BYTES {
                return Err(format!(
                    "secret 文件过大：{}（上限 {} 字节）",
                    path.display(),
                    MAX_SECRET_BYTES
                ));
            }
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("secret 文件不是合法 UTF-8：{}", path.display()))?;
            let text = text
                .trim_end_matches(|c| c == '\r' || c == '\n')
                .to_string();
            if text.is_empty() {
                return Err(format!("secret 文件为空：{}", path.display()));
            }
            Ok(text)
        }
        None => Err("不是 secret 引用（需要 secret://file/路径）".to_string()),
    }
}

fn normalize_relative(base: &Path, rel: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(base.join(out))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaIssue {
    pub path: String,
    pub rule: String,
    pub expected: String,
    pub actual: String,
}

/// 启动 schema 文件上限：1 MiB。
pub const MAX_SCHEMA_BYTES: u64 = 1024 * 1024;

/// 启动时配置 schema 校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupCheck {
    /// 实际用于校验的 schema 路径；跳过校验时为 `None`。
    pub schema_path: Option<PathBuf>,
    /// 校验发现的问题；`skipped` 为 true 时为空。
    pub issues: Vec<SchemaIssue>,
    /// 没有配置文件或没有 schema 文件，未执行校验。
    pub skipped: bool,
}

pub fn validate(doc: &ConfigDoc, rules: &serde_json::Value) -> Vec<SchemaIssue> {
    let mut issues = Vec::new();
    let Some(obj) = rules.as_object() else {
        issues.push(SchemaIssue {
            path: String::new(),
            rule: "schema".to_string(),
            expected: "规则必须是 JSON 对象".to_string(),
            actual: rules.to_string(),
        });
        return issues;
    };
    for (path, raw_rule) in obj {
        let rule = match raw_rule {
            serde_json::Value::String(s) => {
                let mut m = serde_json::Map::new();
                m.insert("类型".into(), serde_json::Value::String(s.clone()));
                serde_json::Value::Object(m)
            }
            serde_json::Value::Object(m) => serde_json::Value::Object(m.clone()),
            _ => {
                issues.push(SchemaIssue {
                    path: path.clone(),
                    rule: "schema".into(),
                    expected: "规则必须是类型字符串或对象".into(),
                    actual: raw_rule.to_string(),
                });
                continue;
            }
        };
        let Some(rule_obj) = rule.as_object() else {
            continue;
        };
        let kind = rule_obj
            .get("类型")
            .or_else(|| rule_obj.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("任意")
            .trim()
            .to_ascii_lowercase();
        let required = rule_obj
            .get("必填")
            .or_else(|| rule_obj.get("required"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let node = doc.get_node(path);
        let Some(node) = node else {
            if required {
                issues.push(SchemaIssue {
                    path: path.clone(),
                    rule: kind,
                    expected: "必填".into(),
                    actual: "缺失".into(),
                });
            }
            continue;
        };
        if matches!(node, Node::Null) {
            if required {
                issues.push(SchemaIssue {
                    path: path.clone(),
                    rule: kind,
                    expected: "必填且不能为空".into(),
                    actual: "空".into(),
                });
            }
            continue;
        }
        if !type_matches(node, &kind) {
            issues.push(SchemaIssue {
                path: path.clone(),
                rule: kind.clone(),
                expected: format!("类型 {}", type_label(&kind)),
                actual: redacted_actual(path, node),
            });
            continue;
        }
        if rule_obj
            .get("非空")
            .or_else(|| rule_obj.get("non_empty"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && node.is_empty_text()
        {
            issues.push(SchemaIssue {
                path: path.clone(),
                rule: "非空".into(),
                expected: "不能为空".into(),
                actual: "空".into(),
            });
        }
        check_range(&mut issues, path, node, rule_obj, "最小", "min", true);
        check_range(&mut issues, path, node, rule_obj, "最大", "max", false);
        let len = match node {
            Node::Map(m) => m.len(),
            Node::Seq(s) => s.len(),
            _ => node.as_text().chars().count(),
        };
        for (key, alias, is_min) in [
            ("最小长度", "min_length", true),
            ("最大长度", "max_length", false),
        ] {
            if let Some(limit) = rule_obj
                .get(key)
                .or_else(|| rule_obj.get(alias))
                .and_then(|v| v.as_u64())
            {
                let bad = if is_min {
                    (len as u64) < limit
                } else {
                    (len as u64) > limit
                };
                if bad {
                    issues.push(SchemaIssue {
                        path: path.clone(),
                        rule: key.into(),
                        expected: limit.to_string(),
                        actual: len.to_string(),
                    });
                }
            }
        }
        if let Some(values) = rule_obj
            .get("枚举")
            .or_else(|| rule_obj.get("enum"))
            .and_then(|v| v.as_array())
        {
            let actual = node.as_text();
            if !values.iter().any(|v| v.as_str() == Some(actual.as_str())) {
                issues.push(SchemaIssue {
                    path: path.clone(),
                    rule: "枚举".into(),
                    expected: values
                        .iter()
                        .map(|v| v.as_str().unwrap_or("").to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                    actual: redacted_actual(path, node),
                });
            }
        }
    }
    issues
}

/// 启动时的只读配置校验（显式传入 schema，便于测试与调用方复用）：
/// `<dir>/private/system/config/` 下每个配置文件分别对 schema 校验。
///
/// `schema_path` 为 `None` 时使用 `<dir>/config.schema.json`；相对路径按 `dir` 解析。
/// 配置目录不存在 / 没有配置文件 / schema 不存在时返回 `skipped = true`；schema 过大、
/// 不是合法 JSON 或含未知规则/类型时返回 `Err`（fail-closed）。发现配置问题时：
/// `strict = false` 只写一条启动警告（最多 5 条明细）并返回 `Ok`；`strict = true`
/// 返回以“启动配置校验失败：”开头的错误。
pub fn validate_startup_with(
    dir: &Path,
    schema_path: Option<&Path>,
    strict: bool,
) -> Result<StartupCheck, String> {
    let files = config_files(&dir.join(CONFIG_DIR))?;
    if files.is_empty() {
        return Ok(StartupCheck {
            schema_path: None,
            issues: Vec::new(),
            skipped: true,
        });
    }

    let schema_path = resolve_startup_schema(dir, schema_path);
    let meta = match fs::metadata(&schema_path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StartupCheck {
                schema_path: None,
                issues: Vec::new(),
                skipped: true,
            })
        }
        Err(e) => {
            return Err(format!(
                "读取 schema 文件失败：{}（{}）",
                schema_path.display(),
                e
            ))
        }
    };
    if !meta.is_file() {
        return Err(format!(
            "schema 文件不是普通文件：{}",
            schema_path.display()
        ));
    }
    if meta.len() > MAX_SCHEMA_BYTES {
        return Err(format!(
            "schema 文件过大：{}（上限 {} 字节）",
            schema_path.display(),
            MAX_SCHEMA_BYTES
        ));
    }
    let bytes = fs::read(&schema_path)
        .map_err(|e| format!("读取 schema 文件失败：{}（{}）", schema_path.display(), e))?;
    if bytes.len() as u64 > MAX_SCHEMA_BYTES {
        return Err(format!(
            "schema 文件过大：{}（上限 {} 字节）",
            schema_path.display(),
            MAX_SCHEMA_BYTES
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("schema 文件不是合法 UTF-8：{}", schema_path.display()))?;
    let rules: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("schema 不是合法 JSON：{}（{}）", schema_path.display(), e))?;
    check_schema_rules(&rules)
        .map_err(|e| format!("schema 规则无效：{}（{}）", schema_path.display(), e))?;
    let multiple = files.len() > 1;
    let mut issues = Vec::new();
    for path in &files {
        let doc = ConfigDoc::load(path)?;
        let mut found = validate(&doc, &rules);
        if multiple {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for issue in &mut found {
                issue.path = format!("{name}::{}", issue.path);
            }
        }
        issues.extend(found);
    }
    let check = StartupCheck {
        schema_path: Some(schema_path),
        issues,
        skipped: false,
    };
    if !check.issues.is_empty() {
        let detail = issue_summary(&check.issues);
        if strict {
            return Err(format!("启动配置校验失败：{detail}"));
        }
        let schema = check
            .schema_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        crate::logger::log(
            crate::logger::Level::Warn,
            "startup",
            &format!(
                "启动配置校验发现 {} 项问题（schema：{}）：{detail}",
                check.issues.len(),
                schema
            ),
            &[],
        );
    }
    Ok(check)
}

/// 配置目录下的配置文件（按名称排序）；目录不存在时返回空列表。
fn config_files(config_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rd = match fs::read_dir(config_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "读取配置目录失败：{}（{}）",
                config_dir.display(),
                e
            ))
        }
    };
    let mut files = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| {
            format!("读取配置目录失败：{}（{}）", config_dir.display(), e)
        })?;
        let path = entry.path();
        let meta = fs::metadata(&path)
            .map_err(|e| format!("读取配置文件失败：{}（{}）", path.display(), e))?;
        let lower = path.to_string_lossy().to_lowercase();
        if meta.is_file()
            && (lower.ends_with(".yaml") || lower.ends_with(".yml") || lower.ends_with(".ini"))
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// 生产入口：schema 路径与严格模式来自 `settings.rs`，不读取环境变量。
pub fn validate_startup(dir: &Path) -> Result<StartupCheck, String> {
    let schema = crate::settings::CONFIG_SCHEMA.map(PathBuf::from);
    validate_startup_with(dir, schema.as_deref(), crate::settings::CONFIG_STRICT)
}

/// 解析 schema 路径：未配置时用 `dir/config.schema.json`，相对路径按 `dir` 解析。
fn resolve_startup_schema(dir: &Path, configured: Option<&Path>) -> PathBuf {
    match configured {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => dir.join(path),
        None => dir.join("config.schema.json"),
    }
}

/// 启动校验问题摘要：最多列 5 条明细，其余只报数量。
fn issue_summary(issues: &[SchemaIssue]) -> String {
    let mut out = String::new();
    for (i, issue) in issues.iter().take(5).enumerate() {
        if i > 0 {
            out.push_str("；");
        }
        out.push_str(&format!(
            "{} {}（预期：{}，实际：{}）",
            issue.path, issue.rule, issue.expected, issue.actual
        ));
    }
    if issues.len() > 5 {
        out.push_str(&format!("；另有 {} 项未显示", issues.len() - 5));
    }
    out
}

/// 启动路径对 schema 做结构检查：未知顶层结构/规则/类型一律拒绝，避免配置校验被
/// 拼错的规则静默跳过。
fn check_schema_rules(rules: &serde_json::Value) -> Result<(), String> {
    let Some(obj) = rules.as_object() else {
        return Err("顶层必须是 JSON 对象（节点路径 → 规则）".to_string());
    };
    for (path, raw) in obj {
        if path.trim().is_empty() {
            return Err("节点路径不能为空".to_string());
        }
        match raw {
            serde_json::Value::String(kind) => {
                check_schema_type(kind).map_err(|e| format!("节点 {path}：{e}"))?;
            }
            serde_json::Value::Object(rule) => {
                for (key, value) in rule {
                    check_schema_rule_field(key, value).map_err(|e| format!("节点 {path}：{e}"))?;
                }
            }
            _ => {
                return Err(format!("节点 {path} 的规则必须是类型字符串或对象"));
            }
        }
    }
    Ok(())
}

fn check_schema_type(kind: &str) -> Result<(), String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "任意" | "any" | "字符串" | "string" | "str" | "整数" | "int" | "integer" | "浮点"
        | "float" | "number" | "布尔" | "bool" | "boolean" | "列表" | "list" | "array" | "映射"
        | "map" | "object" => Ok(()),
        _ => Err(format!("未知类型：{kind}")),
    }
}

fn check_schema_rule_field(key: &str, value: &serde_json::Value) -> Result<(), String> {
    match key {
        "类型" | "type" => {
            let Some(kind) = value.as_str() else {
                return Err(format!("{key} 必须是类型字符串"));
            };
            check_schema_type(kind)
        }
        "必填" | "required" | "非空" | "non_empty" => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(format!("{key} 必须是布尔值"))
            }
        }
        "最小" | "min" | "最大" | "max" => {
            if value.as_f64().is_some() {
                Ok(())
            } else {
                Err(format!("{key} 必须是数字"))
            }
        }
        "最小长度" | "min_length" | "最大长度" | "max_length" => {
            if value.as_u64().is_some() {
                Ok(())
            } else {
                Err(format!("{key} 必须是非负整数"))
            }
        }
        "枚举" | "enum" => {
            let Some(values) = value.as_array() else {
                return Err(format!("{key} 必须是字符串数组"));
            };
            if values.iter().all(|v| v.is_string()) {
                Ok(())
            } else {
                Err(format!("{key} 必须是字符串数组"))
            }
        }
        _ => Err(format!("未知规则：{key}")),
    }
}

fn check_range(
    issues: &mut Vec<SchemaIssue>,
    path: &str,
    node: &Node,
    rule: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    alias: &str,
    is_min: bool,
) {
    let Some(limit) = rule
        .get(key)
        .or_else(|| rule.get(alias))
        .and_then(|v| v.as_f64())
    else {
        return;
    };
    let Some(v) = node_num(node) else { return };
    if (is_min && v < limit) || (!is_min && v > limit) {
        issues.push(SchemaIssue {
            path: path.to_string(),
            rule: key.to_string(),
            expected: limit.to_string(),
            actual: redacted_actual(path, node),
        });
    }
}

fn type_matches(node: &Node, kind: &str) -> bool {
    match kind {
        "" | "任意" | "any" => true,
        "字符串" | "string" | "str" => !matches!(node, Node::Map(_) | Node::Seq(_)),
        "整数" | "int" | "integer" => node_as_i64(node).is_some(),
        "浮点" | "float" | "number" => node_num(node).is_some(),
        "布尔" | "bool" | "boolean" => node_as_bool(node).is_some(),
        "列表" | "list" | "array" => matches!(node, Node::Seq(_)),
        "映射" | "map" | "object" => matches!(node, Node::Map(_)),
        _ => false,
    }
}

fn type_label(kind: &str) -> &str {
    match kind {
        "字符串" | "string" | "str" => "字符串",
        "整数" | "int" | "integer" => "整数",
        "浮点" | "float" | "number" => "浮点",
        "布尔" | "bool" | "boolean" => "布尔",
        "列表" | "list" | "array" => "列表",
        "映射" | "map" | "object" => "映射",
        "任意" | "any" => "任意",
        _ => "未知类型",
    }
}

fn node_as_i64(node: &Node) -> Option<i64> {
    match node {
        Node::Int(n) => Some(*n),
        Node::Str(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn node_num(node: &Node) -> Option<f64> {
    match node {
        Node::Int(n) => Some(*n as f64),
        Node::Float(f) => Some(*f),
        Node::Str(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn node_as_bool(node: &Node) -> Option<bool> {
    match node {
        Node::Bool(b) => Some(*b),
        Node::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn is_sensitive_key(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || path.contains("密码")
        || path.contains("密钥")
        || path.contains("令牌")
}

fn redacted_actual(path: &str, node: &Node) -> String {
    if is_sensitive_key(path) {
        return "***".to_string();
    }
    let text = node.as_text();
    if text.chars().count() > 80 {
        let mut s: String = text.chars().take(80).collect();
        s.push('…');
        s
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_env_defaults_cover_minimal_process_set() {
        let items = process_env_items();
        assert!(
            items.iter().any(|(k, v)| k == "PATH" && !v.is_empty()),
            "PATH 必须有平台默认值：{items:?}"
        );
        if cfg!(windows) {
            assert!(
                items.iter().any(|(k, _)| k == "SystemRoot"),
                "Windows 必须注入 SystemRoot：{items:?}"
            );
        }
        assert!(!host_name().is_empty(), "主机名不能为空");
    }

    #[test]
    fn runtime_env_comes_from_global_vars() {
        assert_eq!(runtime_key("path"), "PATH");
        assert_eq!(runtime_key("主机名"), "主机名");

        crate::value::set_global_var("主机名", Value::Str("面板机".to_string()));
        assert_eq!(runtime_env("主机名", ""), "面板机");
        assert_eq!(effective_runtime_env("主机名"), "面板机");

        crate::value::set_global_var("主机名", Value::Str(String::new()));
        assert_eq!(runtime_env("主机名", DEFAULT_HOST_NAME), DEFAULT_HOST_NAME);
    }

    #[test]
    fn yaml_parses_nested_types_comments_and_sequences() {
        let root = parse_yaml(
            "# top\nserver:\n  port: 8080  # comment\n  debug: true\n  names: [a, \"b\"]\n",
        );
        let Node::Map(m) = &root else { panic!("root") };
        let Node::Map(server) = &m["server"] else {
            panic!("server")
        };
        assert_eq!(server["port"], Node::Int(8080));
        assert_eq!(server["debug"], Node::Bool(true));
        assert_eq!(
            server["names"],
            Node::Seq(vec![Node::Str("a".into()), Node::Str("b".into())])
        );
    }

    #[test]
    fn yaml_block_sequence_of_maps_keeps_fields() {
        let root = parse_yaml(
            "servers:\n  - name: a\n    port: 8080\n    tags: [x, y]\n  - name: b\n    port: 8081\n",
        );
        let Node::Map(m) = &root else { panic!("root") };
        let Node::Seq(items) = &m["servers"] else {
            panic!("servers")
        };
        assert_eq!(items.len(), 2, "{items:?}");
        let Node::Map(first) = &items[0] else {
            panic!("first")
        };
        assert_eq!(first["name"], Node::Str("a".into()));
        assert_eq!(first["port"], Node::Int(8080));
        assert_eq!(
            first["tags"],
            Node::Seq(vec![Node::Str("x".into()), Node::Str("y".into())])
        );
        let Node::Map(second) = &items[1] else {
            panic!("second")
        };
        assert_eq!(second["name"], Node::Str("b".into()));
        assert_eq!(second["port"], Node::Int(8081));
    }

    #[test]
    fn ini_text_supports_continuation_and_sectionless_keys() {
        let doc = ConfigDoc::from_text(
            ConfigKind::Ini,
            "\u{feff}名称 = QQ 官方机器人\n描述 = 第一行\n     第二行\n     第三行\n作者 = cjxpj\n\n[QQ]\n启用 = true\n",
        )
        .expect("ini 文本应能解析");
        assert_eq!(doc.effective_text("名称", ""), "QQ 官方机器人");
        assert_eq!(doc.effective_text("描述", ""), "第一行\n第二行\n第三行");
        assert_eq!(doc.effective_text("作者", ""), "cjxpj");
        assert_eq!(doc.effective_text("缺失", "默认"), "默认");
        assert_eq!(doc.effective_text("QQ.启用", ""), "true");
        assert!(kind_from_name("yaml").is_ok());
        assert!(kind_from_name("ini").is_ok());
        assert!(kind_from_name("json").is_err());
    }

    #[test]
    fn schema_reports_type_and_required_errors_without_leaking_secrets() {
        let doc = ConfigDoc {
            path: PathBuf::from("config.yaml"),
            kind: ConfigKind::Yaml,
            raw: String::new(),
            root: parse_yaml("server:\n  port: nope\n  password: hunter2\n"),
        };
        let rules = serde_json::json!({
            "server.port": {"类型": "整数", "必填": true},
            "server.password": {"类型": "整数", "必填": true},
            "missing.key": {"类型": "字符串", "必填": true}
        });
        let issues = validate(&doc, &rules);
        assert_eq!(issues.len(), 3, "{issues:?}");
        assert!(issues
            .iter()
            .any(|i| i.path == "server.password" && i.actual == "***"));
        assert!(issues
            .iter()
            .any(|i| i.path == "missing.key" && i.actual == "缺失"));
    }

    #[test]
    fn secret_file_must_stay_under_config_dir() {
        let base = std::env::temp_dir().join(format!("nebula_cfg_secret_{}", std::process::id()));
        let _ = fs::create_dir_all(&base);
        let cfg = base.join("config.yaml");
        assert!(resolve_secret("secret://file/../escape.txt", &cfg).is_err());
    }

    #[test]
    fn oversized_config_and_secret_are_rejected() {
        let base = std::env::temp_dir().join(format!("nebula_cfg_big_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.yaml");
        let big = vec![b'a'; MAX_CONFIG_BYTES as usize + 1];
        fs::write(&cfg, &big).unwrap();
        let err = write_setting(&cfg, "a", "b").unwrap_err();
        assert!(err.contains("配置文件过大"), "{err}");
        assert_eq!(fs::metadata(&cfg).unwrap().len(), MAX_CONFIG_BYTES + 1);

        let secret = base.join("big.secret");
        fs::write(&secret, vec![b'x'; MAX_SECRET_BYTES as usize + 1]).unwrap();
        let err = resolve_secret("secret://file/big.secret", &cfg).unwrap_err();
        assert!(err.contains("secret 文件过大"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }
}
