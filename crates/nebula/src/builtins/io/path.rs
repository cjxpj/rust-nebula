//! 路径处理：纯字符串语义，不访问文件系统（不解析符号链接、不要求路径存在）。
//!
//! 分隔符统一按 `/` 处理，同时接受 Windows 的 `\`。保留盘符（`C:`）与 UNC 前缀
//! （`\\server\share`），跨平台行为一致。

use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

type E = crate::base::error::EngineError;

/// 把 Windows 反斜杠归一为 `/`（不碰 UNC 开头 `\` 的语义，统一后仍是 `//server/share`）。
fn normalize_sep(s: &str) -> String {
    s.replace('\\', "/")
}

/// 提取路径前缀：盘符 `C:`、UNC `//server/share`、`/` 根，返回 (前缀, 剩余)。
fn split_root(s: &str) -> (String, &str) {
    if let Some(rest) = s.strip_prefix("//") {
        let mut parts = rest.splitn(3, '/');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if !server.is_empty() && !share.is_empty() {
            let consumed = 2 + server.len() + 1 + share.len();
            return (format!("//{server}/{share}"), &s[consumed..]);
        }
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let prefix = &s[..2];
        let rest = &s[2..];
        if let Some(rest) = rest.strip_prefix('/') {
            return (format!("{prefix}/"), rest);
        }
        return (prefix.to_string(), rest);
    }
    if let Some(rest) = s.strip_prefix('/') {
        return ("/".to_string(), rest);
    }
    (String::new(), s)
}

/// 把前缀与剩余段重新拼回路径（`root` 已含末尾 `/` 时不再补）。
fn reassemble(root: &str, segs: &[&str]) -> String {
    let body = segs.join("/");
    if root.is_empty() {
        body
    } else if root.ends_with('/') {
        format!("{root}{body}")
    } else if body.is_empty() {
        root.to_string()
    } else {
        format!("{root}/{body}")
    }
}

/// 纯字符串消解 `.` 与 `..`，返回结果（保留前缀语义）。
fn lexical_normalize(s: &str) -> String {
    let s = normalize_sep(s);
    let (root, rest) = split_root(&s);
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.last().is_some_and(|p| *p != "..") {
                    stack.pop();
                } else if root.is_empty() {
                    stack.push("..");
                }
                // 有根路径到达顶部时 `..` 被吞掉。
            }
            other => stack.push(other),
        }
    }
    reassemble(&root, &stack)
}

/// 上移 `levels` 层（`parent` 与 `directory` 共用）。
fn take_parent(p: &str, levels: usize) -> String {
    let p = lexical_normalize(&normalize_sep(p));
    let (root, rest) = split_root(&p);
    let mut stack: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    for _ in 0..levels {
        if stack.pop().is_none() {
            break;
        }
    }
    reassemble(&root, &stack)
}

/// `路径合并`：多个片段用 `/` 连接后规范化。
fn join(d: &mut DicInputs) -> Result<Value, E> {
    let parts = d.inputs.string_after_list(1);
    if parts.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let mut acc = parts[0].clone();
    for p in &parts[1..] {
        if p.is_empty() {
            continue;
        }
        if acc.is_empty() {
            acc = p.clone();
        } else if acc.ends_with('/') || p.starts_with('/') {
            acc.push_str(p);
        } else {
            acc.push('/');
            acc.push_str(p);
        }
    }
    Ok(Value::Str(lexical_normalize(&acc)))
}

/// `绝对路径`：基于进程当前工作目录解析（此处只用 cwd 字符串，不校验存在）。
fn absolute(d: &mut DicInputs) -> Result<Value, E> {
    let p = normalize_sep(&d.inputs.string(1));
    let (root, _) = split_root(&p);
    if !root.is_empty() {
        return Ok(Value::Str(lexical_normalize(&p)));
    }
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    Ok(Value::Str(lexical_normalize(&format!("{cwd}/{p}"))))
}

/// `父路径`：取父级，可选层数（默认 1）。
fn parent(d: &mut DicInputs) -> Result<Value, E> {
    let levels = if d.inputs.len() >= 2 {
        d.inputs
            .int_checked(2, 0, i64::MAX)
            .map_err(E::new)? as usize
    } else {
        1
    };
    Ok(Value::Str(take_parent(&d.inputs.string(1), levels)))
}

/// `路径规范`：消解 `.` / `..`、统一分隔符、去尾部斜杠。
fn canonical(d: &mut DicInputs) -> Result<Value, E> {
    if d.inputs.is_empty() {
        return Err(err("路径规范 缺少路径参数"));
    }
    Ok(Value::Str(lexical_normalize(&normalize_sep(
        &d.inputs.string(1),
    ))))
}

/// `相对路径`：计算 target 相对于 base 的路径。
fn relative(d: &mut DicInputs) -> Result<Value, E> {
    let target = lexical_normalize(&normalize_sep(&d.inputs.string(1)));
    let base = lexical_normalize(&normalize_sep(&d.inputs.string(2)));
    let (tr, trs) = split_root(&target);
    let (br, brs) = split_root(&base);
    if tr != br {
        return Ok(Value::Str(target));
    }
    let t: Vec<&str> = trs.split('/').filter(|s| !s.is_empty()).collect();
    let b: Vec<&str> = brs.split('/').filter(|s| !s.is_empty()).collect();
    let mut common = 0usize;
    while common < t.len() && common < b.len() && t[common] == b[common] {
        common += 1;
    }
    let mut out: Vec<&str> = vec![".."; b.len() - common];
    out.extend_from_slice(&t[common..]);
    Ok(Value::Str(if out.is_empty() {
        ".".to_string()
    } else {
        out.join("/")
    }))
}

/// `路径后缀`：最后一段的扩展名（不含点），无扩展名返回空文本。
fn extension(d: &mut DicInputs) -> Result<Value, E> {
    let p = lexical_normalize(&normalize_sep(&d.inputs.string(1)));
    let name = p.rsplit('/').next().unwrap_or("");
    let ext = name
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext)
        .unwrap_or("");
    Ok(Value::Str(ext.to_string()))
}

/// `路径文件名`：最后一段（不含目录）。
fn file_name(d: &mut DicInputs) -> Result<Value, E> {
    let p = lexical_normalize(&normalize_sep(&d.inputs.string(1)));
    Ok(Value::Str(p.rsplit('/').next().unwrap_or("").to_string()))
}

/// `路径目录`：去掉最后一段后的目录部分（与 `父路径` 的纯字符串语义一致）。
fn directory(d: &mut DicInputs) -> Result<Value, E> {
    Ok(Value::Str(take_parent(&d.inputs.string(1), 1)))
}

pub fn register() {
    reg("路径合并", 1, true, join);
    reg("绝对路径", 1, false, absolute);
    reg("父路径", 2, false, parent);
    reg("路径规范", 1, false, canonical);
    reg("相对路径", 2, false, relative);
    reg("路径后缀", 1, false, extension);
    reg("路径文件名", 1, false, file_name);
    reg("路径目录", 1, false, directory);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_posix_and_windows() {
        assert_eq!(lexical_normalize("a/b/../c/./d"), "a/c/d");
        assert_eq!(lexical_normalize("a\\b\\..\\c"), "a/c");
        assert_eq!(lexical_normalize("/a/../../b"), "/b");
        assert_eq!(lexical_normalize("C:\\a\\..\\b"), "C:/b");
        assert_eq!(
            lexical_normalize("//server/share/a/../b"),
            "//server/share/b"
        );
        assert_eq!(lexical_normalize("a/b/"), "a/b");
    }

    #[test]
    fn join_and_relative() {
        assert_eq!(
            lexical_normalize(&format!("{}/{}", "a/b", "c/../d")),
            "a/b/d"
        );
        let target = lexical_normalize("/a/b/c/d");
        let base = lexical_normalize("/a/b/x/y");
        let (tr, trs) = split_root(&target);
        let (br, brs) = split_root(&base);
        assert_eq!(tr, br);
        let t: Vec<&str> = trs.split('/').filter(|s| !s.is_empty()).collect();
        let b: Vec<&str> = brs.split('/').filter(|s| !s.is_empty()).collect();
        let mut common = 0;
        while common < t.len() && common < b.len() && t[common] == b[common] {
            common += 1;
        }
        let mut out: Vec<&str> = vec![".."; b.len() - common];
        out.extend_from_slice(&t[common..]);
        assert_eq!(out.join("/"), "../../c/d");
    }

    #[test]
    fn parent_and_names() {
        let p = lexical_normalize("C:\\a\\b\\c.txt");
        let (root, rest) = split_root(&p);
        assert_eq!(root, "C:/");
        assert_eq!(rest, "a/b/c.txt");
        assert_eq!(p.rsplit('/').next().unwrap(), "c.txt");
        assert_eq!(
            "c.txt".rsplit_once('.').map(|(_, e)| e).unwrap_or(""),
            "txt"
        );
    }
}
