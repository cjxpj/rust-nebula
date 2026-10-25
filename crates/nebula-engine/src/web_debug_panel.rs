//! 网页词库（`.wn`）调试面板：本地渲染 + 静态检查 + 执行块摘要。

use std::path::{Path, PathBuf};
use std::time::Duration;

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::json;

use crate::dic_debug;

/// 网页词库静态检查文本的行号前缀（`第 N 行：…`）。
static WEB_WARN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^第\s*(\d+)\s*行：(.+)$").unwrap());
/// `<script ...>` 开标签 / `</script>` 闭标签。
static WEB_SCRIPT_OPEN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?is)<script\b[^>]*>").unwrap());
static WEB_SCRIPT_CLOSE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?is)</script\s*>").unwrap());

/// 以本地请求上下文渲染网页词库，返回面板调试载荷。
pub fn run(path: &str, timeout_ms: u64) -> Result<serde_json::Value, String> {
    let resolved = app_join(path).to_string_lossy().to_string();
    // 与内置 `read_text` 一致：有损解码，GBK / ANSI 保存的网页词库也能做静态检查。
    let content = std::fs::read(&resolved)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();

    let warnings = web_check_value(path);
    let (block_count, template_keys) = web_render_info(&content);
    let render_note = web_dic_render_note(block_count, &template_keys);

    let run = if timeout_ms == 0 {
        dic_debug::web_local_render(&resolved)
    } else {
        web_render_timeout(&resolved, timeout_ms)
    };

    match run {
        Ok((status, _ct, body)) => {
            let output = String::from_utf8_lossy(&body).into_owned();
            Ok(web_run_payload(
                path,
                output,
                &warnings,
                &status.to_string(),
                false,
                block_count,
                &template_keys,
                &render_note,
            ))
        }
        // 超时：与 .n 一致返回 timedOut 标记。
        Err(e) if e.contains("超时") => Ok(web_run_payload(
            path,
            String::new(),
            &warnings,
            "200",
            true,
            block_count,
            &template_keys,
            &render_note,
        )),
        Err(e) => Err(format!("词库加载失败: {}", e)),
    }
}

/// 读取网页词库正文并做静态检查，返回 `{line,file,text,level}` 数组。
fn web_check_value(path: &str) -> serde_json::Value {
    let resolved = app_join(path).to_string_lossy().to_string();
    let warns = dic_debug::web_check(&resolved);
    web_warnings_value(path, &warns)
}

/// 网页词库静态检查结果 → JSON 数组。
fn web_warnings_value(path: &str, warns: &[String]) -> serde_json::Value {
    serde_json::Value::Array(
        warns
            .iter()
            .map(|w| {
                let (line, text) = match WEB_WARN_RE.captures(w) {
                    Some(c) => (
                        c.get(1)
                            .and_then(|m| m.as_str().parse::<i64>().ok())
                            .unwrap_or(0),
                        c.get(2).map(|m| m.as_str().to_string()).unwrap_or_default(),
                    ),
                    None => (0i64, w.clone()),
                };
                json!({ "line": line, "file": path, "text": text, "level": "warning" })
            })
            .collect(),
    )
}

/// 组装网页词库调试结果。
#[allow(clippy::too_many_arguments)]
fn web_run_payload(
    path: &str,
    output: String,
    warnings: &serde_json::Value,
    status: &str,
    timed_out: bool,
    block_count: usize,
    template_keys: &[String],
    render_note: &str,
) -> serde_json::Value {
    json!({
        "path": path,
        "output": output,
        "warnings": warnings,
        "timedOut": timed_out,
        "segments": crate::output_segments::parse(&output),
        "webDic": true,
        "respStatus": status,
        "respHeaders": [],
        "scriptBlockCount": block_count,
        "templateKeys": template_keys,
        "renderNote": render_note,
    })
}

/// 以本地请求上下文渲染网页词库（超时按放弃等待处理）。
fn web_render_timeout(path: &str, timeout_ms: u64) -> Result<(u16, String, Vec<u8>), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let p = path.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(dic_debug::web_local_render(&p));
    });
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(r) => r,
        Err(_) => Err("执行超时".to_string()),
    }
}

/// 网页词库执行块统计：（执行块数, 模板键）。
fn web_render_info(content: &str) -> (usize, Vec<String>) {
    let mut keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut blocks = 0usize;

    for m in WEB_SCRIPT_OPEN_RE.find_iter(content) {
        let tag = m.as_str();
        let is_nebula = web_tag_attr(tag, "type")
            .map(|t| t.eq_ignore_ascii_case("nebula"))
            .unwrap_or(false);
        if !is_nebula {
            continue;
        }
        blocks += 1;
        match web_tag_attr(tag, "id").filter(|s| !s.is_empty()) {
            Some(id) => {
                keys.insert(id);
            }
            None => {
                let start = m.end();
                let end = WEB_SCRIPT_CLOSE_RE
                    .find(&content[start..])
                    .map(|c| start + c.start())
                    .unwrap_or(content.len());
                for name in web_assigned_vars(&content[start..end]) {
                    keys.insert(name);
                }
            }
        }
    }

    let mut pos = 0usize;
    while let Some(rel) = content[pos..].find("<?n") {
        blocks += 1;
        let open = pos + rel + 3;
        match content[open..].find("?>") {
            Some(ci) => pos = open + ci + 2,
            None => break,
        }
    }

    let mut list: Vec<String> = keys.into_iter().collect();
    list.sort();
    (blocks, list)
}

/// 从脚本块正文里收集赋值变量名（`名:值` 形式的赋值行）。
fn web_assigned_vars(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("--") {
            continue;
        }
        let Some(colon) = t.find(':') else { continue };
        let name = t[..colon].trim();
        if name.is_empty()
            || name.contains(|c: char| c.is_whitespace() || c == '$' || c == '(' || c == '%')
            || name.chars().any(|c| "<>=+-*/\"'\\".contains(c))
            || matches!(
                name,
                "如果" | "否则如果" | "否则" | "如果尾" | "if" | "elif" | "else" | "end"
            )
        {
            continue;
        }
        out.push(name.to_string());
    }
    out
}

/// 取 HTML 标签属性值（支持 `a="x"` / `a='x'` / `a=x`，大小写不敏感）。
fn web_tag_attr(tag: &str, name: &str) -> Option<String> {
    let pattern = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(tag)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| m.as_str().to_string())
}

/// 网页词库渲染摘要。
fn web_dic_render_note(block_count: usize, keys: &[String]) -> String {
    if block_count == 0 {
        return "本文件没有执行块（<?n ... ?> 内联块或 <script type=\"nebula\"> 脚本块）：页面不会执行任何 Nebula 语句，\
HTML 里的赋值行 / 框开启行 / $函数$ / %变量% 都会作为普通文字原样显示。\
若要让页面渲染词库结果，请把逻辑写进 <?n ... ?> 内联块（推荐，就地输出）或 <script type=\"nebula\"> ... </script> 脚本块。"
            .to_string();
    }
    let note = format!(
        "已执行 {} 个执行块（<?n ... ?> 内联块 / <script type=\"nebula\"> 脚本块）。",
        block_count
    );
    if keys.is_empty() {
        return note
            + "这些块没有提供任何模板键，页面里的 {{.键}} 都会渲染为空（内联块的结果已经就地写入页面，不需要再取）。";
    }
    format!(
        "{}块内赋值提供的模板键：{}。页面只有用 {{{{.键}}}} 才能取到这些结果。",
        note,
        keys.join("、")
    )
}

fn app_join(rel: &str) -> PathBuf {
    Path::new(&crate::layout::app_dir()).join(rel)
}
