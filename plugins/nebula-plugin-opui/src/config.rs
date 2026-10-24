//! `private/system/config.yaml` 的统一读写（全插件唯一实现）。
//!
//! 结构固定为两层扁平 YAML：
//!
//! ```yaml
//! 节名:
//!   键: "值"
//! ```
//!
//! 之前 `misc` / `ftp` / `sys` / `net` / `tunnel` / `dic` 各有一份解析与写回逻辑，
//! 引号 / 转义 / 缩进规则互不一致（例如 `misc::parse_scalar` 不做反转义，
//! 值里带 `"` 或 `\` 时整文件会被写坏）。这里统一为：
//!
//! - 读取：去引号 + 反转义（`\\` / `\"` / `\n` / `\r` / `\t`）；
//! - 写入：值一律加双引号并转义，节 / 键按名称排序；
//! - 就地更新（[`set`] / [`remove`] / [`remove_section`]）保留文件其它内容与注释；
//! - 全流程持有一把进程级互斥锁，避免「读 → 改 → 写」并发丢更新。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use once_cell::sync::Lazy;
use serde_json::{Map, Value};

use crate::common::app_dir;

/// 「节 → 键 → 值」两层表。
pub type Sections = BTreeMap<String, BTreeMap<String, String>>;

/// 进程级读写锁（同一文件多个模块读写时避免丢更新 / 读到半截文件）。
static LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

/// 配置文件路径。
pub fn path() -> PathBuf {
    app_dir().join("private").join("system").join("config.yaml")
}

// ---------- 转义 / 反转义 ----------

/// 写入时的转义（与 [`unescape`] 互逆）。
fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// 读取时的反转义；未知转义按原字符保留（兼容旧文件）。
fn unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// 去引号（单 / 双均可）。
fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        return &s[1..s.len() - 1];
    }
    s
}

/// 值行：`  键: "转义后的值"`。
fn kv_line(key: &str, value: &str) -> String {
    format!("  {}: \"{}\"", key, escape(value))
}

// ---------- 整文件读写 ----------

/// 解析文本为两层表。
fn parse(text: &str) -> Sections {
    let mut out: Sections = BTreeMap::new();
    let mut section: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            if let Some(rest) = trimmed.strip_suffix(':') {
                let name = unescape(unquote(rest.trim())).trim().to_string();
                if !name.is_empty() {
                    out.entry(name.clone()).or_default();
                    section = Some(name);
                }
            }
            continue;
        }
        let Some(sec) = section.as_ref() else {
            continue;
        };
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = unescape(unquote(k.trim())).trim().to_string();
            if key.is_empty() {
                continue;
            }
            let val = unescape(unquote(v.trim()));
            out.entry(sec.clone()).or_default().insert(key, val);
        }
    }
    out
}

/// 序列化为文本（节 / 键排序，值统一双引号 + 转义）。
fn render(sections: &Sections) -> String {
    let mut out = String::new();
    for (sec, keys) in sections {
        out.push_str(sec);
        out.push_str(":\n");
        for (k, v) in keys {
            out.push_str(&kv_line(k, v));
            out.push('\n');
        }
    }
    out
}

/// 读指定路径（不存在返回空表；加锁）。
pub fn read_from(p: &Path) -> Sections {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_from_unlocked(p)
}

fn read_from_unlocked(p: &Path) -> Sections {
    match std::fs::read_to_string(p) {
        Ok(t) => parse(&t),
        Err(_) => Sections::new(),
    }
}

/// 整文件写入指定路径（加锁）。
pub fn write_to(p: &Path, sections: &Sections) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_to_unlocked(p, sections)
}

fn write_to_unlocked(p: &Path, sections: &Sections) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(p, render(sections)).map_err(|e| e.to_string())
}

/// 读 `config.yaml`。
pub fn read() -> Sections {
    read_from(&path())
}

/// 整文件写 `config.yaml`。
pub fn write(sections: &Sections) -> Result<(), String> {
    write_to(&path(), sections)
}

// ---------- serde_json::Value 适配（misc / ftp 的既有接口） ----------

/// 读为 `{"节":{"键":"值"}}` 形式的 JSON 对象。
pub fn read_value() -> Value {
    let sections = read();
    let mut root = Map::new();
    for (sec, keys) in sections {
        let mut m = Map::new();
        for (k, v) in keys {
            m.insert(k, Value::String(v));
        }
        root.insert(sec, Value::Object(m));
    }
    Value::Object(root)
}

/// JSON 对象整文件写回；非对象节 / 非标量值按文本化处理。
pub fn write_value(root: &Value) -> Result<(), String> {
    let mut sections = Sections::new();
    if let Value::Object(secs) = root {
        for (sec, v) in secs {
            let mut keys = BTreeMap::new();
            if let Value::Object(m) = v {
                for (k, val) in m {
                    keys.insert(k.clone(), value_text(val));
                }
            }
            sections.insert(sec.clone(), keys);
        }
    }
    write(&sections)
}

/// 值 → 文本（与旧 `scalar_text` 的输出保持一致，只是不再需要判断是否加引号）。
fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

// ---------- 单值读写（就地更新，保留其它内容） ----------

/// 读某节某键（不存在返回 `None`）。
pub fn get(section: &str, key: &str) -> Option<String> {
    read()
        .get(section)
        .and_then(|m| m.get(key))
        .cloned()
}

/// 写某节某键（就地更新；节不存在时追加）。
pub fn set(section: &str, key: &str, value: &str) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    edit_file(|lines| {
        set_line(lines, section, key, Some(&kv_line(key, value)));
    })
}

/// 删除整个节（含其下所有键与注释外的空行不动）。
pub fn remove_section(section: &str) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    edit_file(|lines| {
        let header = format!("{section}:");
        let Some(start) = lines.iter().position(|l| l.trim_end() == header) else {
            return;
        };
        let mut end = lines.len();
        for (idx, l) in lines.iter().enumerate().skip(start + 1) {
            if l.trim().is_empty() {
                continue;
            }
            if l.len() - l.trim_start().len() == 0 {
                end = idx;
                break;
            }
        }
        lines.drain(start..end);
    })
}

/// 读文件 → 交给 `f` 就地修改 → 写回。
fn edit_file(f: impl FnOnce(&mut Vec<String>)) -> Result<(), String> {
    let p = path();
    let existing = std::fs::read_to_string(&p).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    f(&mut lines);
    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, out).map_err(|e| e.to_string())
}

/// 在节内写入 / 删除一行（`kv = None` 表示删除）。
fn set_line(lines: &mut Vec<String>, section: &str, key: &str, kv: Option<&str>) {
    let header = format!("{section}:");
    let sec_start = lines.iter().position(|l| l.trim_end() == header);
    match sec_start {
        Some(start) => {
            let mut sec_end = lines.len();
            for (idx, l) in lines.iter().enumerate().skip(start + 1) {
                if l.trim().is_empty() {
                    continue;
                }
                if l.len() - l.trim_start().len() == 0 {
                    sec_end = idx;
                    break;
                }
            }
            let mut found = false;
            for idx in (start + 1)..sec_end {
                let t = lines[idx].trim_start();
                if let Some((k, _)) = t.split_once(':') {
                    if unescape(unquote(k.trim())).trim() == key {
                        found = true;
                        match kv {
                            Some(line) => lines[idx] = line.to_string(),
                            None => {
                                lines.remove(idx);
                            }
                        }
                        break;
                    }
                }
            }
            if !found {
                if let Some(line) = kv {
                    let at = sec_end.min(lines.len());
                    lines.insert(at, line.to_string());
                }
            }
        }
        None => {
            let Some(line) = kv else { return };
            while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(header);
            lines.push(line.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 转义 / 反转义可无损往返（值里带引号、反斜杠、换行）。
    #[test]
    fn escape_round_trip() {
        let raw = "a\"b\\c\nd\te";
        assert_eq!(unescape(&escape(raw)), raw);
        let sections = parse(&render(&{
            let mut s = Sections::new();
            let mut m = BTreeMap::new();
            m.insert("键".to_string(), raw.to_string());
            s.insert("节".to_string(), m);
            s
        }));
        assert_eq!(sections["节"]["键"], raw);
    }

    /// 兼容旧写法：4 空格缩进、值不加引号。
    #[test]
    fn parse_legacy_unquoted_values() {
        let s = parse("AI:\n    模型: glm-4-flash\n    启用: true\n");
        assert_eq!(s["AI"]["模型"], "glm-4-flash");
        assert_eq!(s["AI"]["启用"], "true");
    }

    /// 注释 / 空行 / 顶层非节行都被忽略。
    #[test]
    fn parse_ignores_noise() {
        let s = parse("# 注释\n\n节:\n  # 行内注释\n  键: \"值\"\n无冒号行\n");
        assert_eq!(s["节"]["键"], "值");
        assert_eq!(s.len(), 1);
    }
}
