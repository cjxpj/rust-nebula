//! 配置（ini/yaml）类内置函数。
//!
//! 依赖 `gopkg.in/ini.v1` 与 `gopkg.in/yaml.v3`；Rust 无对应依赖，这里实现覆盖常用
//! 语法的轻量 INI/YAML 读写（嵌套映射 + 标量）。

use std::fs;
use std::path::Path;

use indexmap::IndexMap;

use super::{err, reg};
use crate::builtins::string::go_json_marshal_j;
use crate::value::Value;
use serde_json::Value as J;

/// system/config 系列文件名统一指向该路径。
const CONFIG_PATH: &str = "private/system/config.yaml";

type IniMap = IndexMap<String, IndexMap<String, String>>;

// ===================== INI =====================

fn parse_ini(text: &str) -> IniMap {
    let mut map: IniMap = IndexMap::new();
    let mut section = String::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw).trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let kv = line.split_once('=').or_else(|| line.split_once(':'));
        if let Some((k, v)) = kv {
            map.entry(section.clone())
                .or_default()
                .insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

fn save_ini_text(map: &IniMap) -> String {
    let mut out = String::new();
    if let Some(sec) = map.get("") {
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v));
        }
    }
    for (name, sec) in map.iter() {
        if name.is_empty() {
            continue;
        }
        out.push_str(&format!("\n[{}]\n", name));
        for (k, v) in sec {
            out.push_str(&format!("{} = {}\n", k, v));
        }
    }
    out
}

fn read_ini(path: &str, section: &str, key: &str, default: &str) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let map = parse_ini(&text);
    match map.get(section).and_then(|s| s.get(key)) {
        Some(v) if !v.is_empty() => v.clone(),
        _ => default.to_string(),
    }
}

fn write_ini(path: &str, section: &str, key: &str, value: &str) -> Result<(), String> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut map = parse_ini(&text);
    map.entry(section.to_string())
        .or_default()
        .insert(key.to_string(), value.to_string());
    let out = save_ini_text(&map);
    ensure_parent(path);
    fs::write(path, out).map_err(|e| e.to_string())
}

// ===================== YAML（嵌套映射子集） =====================

enum YNode {
    Map(IndexMap<String, YNode>),
    Leaf(String),
}

impl YNode {
    fn map() -> YNode {
        YNode::Map(IndexMap::new())
    }
}

fn parse_yaml(text: &str) -> YNode {
    let mut lines: Vec<(usize, String)> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        lines.push((indent, trimmed.to_string()));
    }
    if lines.is_empty() {
        return YNode::map();
    }
    let indent = lines[0].0;
    let (node, _) = parse_yaml_block(&lines, 0, indent);
    node
}

fn parse_yaml_block(lines: &[(usize, String)], mut i: usize, indent: usize) -> (YNode, usize) {
    let mut map: IndexMap<String, YNode> = IndexMap::new();
    while i < lines.len() {
        let (ind, content) = (&lines[i].0, &lines[i].1);
        let ind = *ind;
        if ind < indent {
            break;
        }
        if ind > indent {
            i += 1;
            continue;
        }
        if let Some(colon) = content.find(':') {
            let key = content[..colon].trim().to_string();
            let rest = content[colon + 1..].trim();
            if rest.is_empty() {
                if i + 1 < lines.len() && lines[i + 1].0 > indent {
                    let (child, ni) = parse_yaml_block(lines, i + 1, lines[i + 1].0);
                    map.insert(key, child);
                    i = ni;
                } else {
                    map.insert(key, YNode::Leaf(String::new()));
                    i += 1;
                }
            } else {
                map.insert(key, YNode::Leaf(parse_yaml_scalar(rest)));
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    (YNode::Map(map), i)
}

fn parse_yaml_scalar(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

fn ynode_to_string(node: &YNode) -> String {
    match node {
        YNode::Leaf(s) => s.clone(),
        YNode::Map(_) => yaml_dump(node, 0),
    }
}

fn set_yaml_path(cur: &mut YNode, segs: &[String], value: &str) {
    if segs.is_empty() {
        return;
    }
    if !matches!(cur, YNode::Map(_)) {
        *cur = YNode::map();
    }
    let map = match cur {
        YNode::Map(m) => m,
        _ => return,
    };
    let seg = segs[0].clone();
    if segs.len() == 1 {
        map.insert(seg, YNode::Leaf(value.to_string()));
        return;
    }
    let entry = map.entry(seg).or_insert_with(YNode::map);
    set_yaml_path(entry, &segs[1..], value);
}

fn yaml_dump(node: &YNode, indent: usize) -> String {
    let mut out = String::new();
    if let YNode::Map(m) = node {
        let pad = " ".repeat(indent);
        for (k, v) in m {
            match v {
                YNode::Map(cm) if !cm.is_empty() => {
                    out.push_str(&format!("{}{}:\n", pad, k));
                    out.push_str(&yaml_dump(v, indent + 2));
                }
                YNode::Leaf(s) => {
                    out.push_str(&format!("{}{}: {}\n", pad, k, yaml_scalar(s)));
                }
                _ => {
                    out.push_str(&format!("{}{}: {}\n", pad, k, "{}"));
                }
            }
        }
    }
    out
}

fn yaml_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.trim() != s
        || s.chars()
            .next()
            .map(|c| {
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
                        | '`'
                        | '-'
                        | '?'
                        | ':'
                )
            })
            .unwrap_or(false)
        || s.contains(": ")
        || s.contains(" #")
        || matches!(
            s,
            "true" | "false" | "null" | "~" | "True" | "False" | "Null"
        )
        || s.parse::<f64>().is_ok();
    if needs_quote {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

fn read_yaml(path: &str, segs: &[String], default: &str) -> String {
    if segs.is_empty() {
        return default.to_string();
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return default.to_string(),
    };
    let root = parse_yaml(&text);
    let mut cur = &root;
    for seg in segs {
        match cur {
            YNode::Map(m) => match m.get(seg) {
                Some(v) => cur = v,
                None => return default.to_string(),
            },
            _ => return default.to_string(),
        }
    }
    let s = ynode_to_string(cur);
    if s.is_empty() {
        default.to_string()
    } else {
        s
    }
}

fn write_yaml(path: &str, segs: &[String], value: &str) -> Result<(), String> {
    let mut root = match fs::read_to_string(path) {
        Ok(t) => parse_yaml(&t),
        Err(_) => YNode::map(),
    };
    set_yaml_path(&mut root, segs, value);
    ensure_parent(path);
    fs::write(path, yaml_dump(&root, 0)).map_err(|e| e.to_string())
}

// ===================== 辅助 =====================

fn ensure_parent(path: &str) {
    if let Some(dir) = Path::new(path).parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
}

fn is_yaml_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".yaml") || lower.ends_with(".yml")
}

fn parse_ini_node(node: &str) -> (String, String) {
    match node.rfind('.') {
        Some(i) => (node[..i].to_string(), node[i + 1..].to_string()),
        None => (String::new(), node.to_string()),
    }
}

fn parse_yaml_path(node: &str) -> Vec<String> {
    node.split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

/// 文件名简写解析为词库目录内相对文件名（此处相对当前工作目录）。
fn resolve_config_path(file_name: &str) -> String {
    match file_name {
        "system" | "system.ini" | "system.yaml" | "system.yml" | "config" | "config.ini"
        | "config.yaml" | "config.yml" => CONFIG_PATH.to_string(),
        _ => {
            let ext = Path::new(file_name)
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();
            if ext.is_empty() {
                for e in [".ini", ".yml", ".yaml"] {
                    if Path::new(&format!("{}{}", file_name, e)).exists() {
                        return format!("{}{}", file_name, e);
                    }
                }
                format!("{}.ini", file_name)
            } else {
                file_name.to_string()
            }
        }
    }
}

// ===================== 注册 =====================

pub fn register() {
    // 读配置 <文件> <节点> [默认值]
    reg("读配置", 3, false, |d| {
        if d.inputs.len() < 2 {
            return Err(err("参数不足：$读配置 文件 节点 [默认值]$"));
        }
        let file_name = d.inputs.string(1);
        if file_name.is_empty() {
            return Err(err("文件名不能为空"));
        }
        let file_path = resolve_config_path(&file_name);
        let node = d.inputs.string(2);
        let default_val = if d.inputs.len() >= 3 {
            d.inputs.string(3)
        } else {
            String::new()
        };
        if is_yaml_file(&file_path) {
            Ok(Value::Str(read_yaml(
                &file_path,
                &parse_yaml_path(&node),
                &default_val,
            )))
        } else {
            let (section, key) = parse_ini_node(&node);
            Ok(Value::Str(read_ini(
                &file_path,
                &section,
                &key,
                &default_val,
            )))
        }
    });

    // 配置节 <文件> [前缀]：返回顶层节名 JSON 数组（YAML 取顶层映射键、INI 取 section 名），
    // 供词库按配置动态枚举账号节（如 `$配置节 config.yaml QQ$` → QQ / QQ2 / QQ3 / QQ4 …）。
    reg("配置节", 2, false, |d| {
        if d.inputs.len() < 2 {
            return Err(err("参数不足：$配置节 文件 [前缀]$"));
        }
        let file_name = d.inputs.string(1);
        if file_name.is_empty() {
            return Err(err("文件名不能为空"));
        }
        let prefix = d.inputs.string_default(2, "");
        let file_path = resolve_config_path(&file_name);
        let text = fs::read_to_string(&file_path).unwrap_or_default();
        let names: Vec<String> = if is_yaml_file(&file_path) {
            match parse_yaml(&text) {
                YNode::Map(m) => m.keys().cloned().collect(),
                YNode::Leaf(_) => Vec::new(),
            }
        } else {
            parse_ini(&text)
                .keys()
                .filter(|k| !k.is_empty())
                .cloned()
                .collect()
        };
        let arr: Vec<J> = names
            .into_iter()
            .filter(|n| prefix.is_empty() || n.starts_with(&prefix))
            .map(J::String)
            .collect();
        Ok(Value::Str(go_json_marshal_j(&J::Array(arr))))
    });

    // 写配置 <文件> <节点> [值]
    reg("写配置", 3, false, |d| {
        if d.inputs.len() < 2 {
            return Err(err("参数不足：$写配置 文件 节点 [值]$"));
        }
        let file_name = d.inputs.string(1);
        if file_name.is_empty() {
            return Err(err("文件名不能为空"));
        }
        let file_path = resolve_config_path(&file_name);
        let node = d.inputs.string(2);
        let value = if d.inputs.len() >= 3 {
            d.inputs.string(3)
        } else {
            String::new()
        };
        if is_yaml_file(&file_path) {
            write_yaml(&file_path, &parse_yaml_path(&node), &value).map_err(|e| err(e))?;
        } else {
            let (section, key) = parse_ini_node(&node);
            write_ini(&file_path, &section, &key, &value).map_err(|e| err(e))?;
        }
        Ok(Value::Str(String::new()))
    });
}
