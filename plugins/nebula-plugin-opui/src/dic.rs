//! 词库管理域（编译打包见插件 `nebula-plugin-dic-build`）。
//!
//! 覆盖类型：
//!   - `dic_encrypt_file` / `get_dic_list` / `dic_get_content` /
//!     `dic_save_content` / `dic_info_list` / `dic_format` / `get_dic_funcs` / `gen_dic_from_ir` /
//!     `gen_ir_from_dic` / `gen_dic_from_blocks` / `gen_blocks_from_dic` / `gen_blocks_from_code`
//!   - `dic_debug_run` / `dic_run` / `get_thread_vars` /
//!     `set_thread_var` / `del_thread_var` / `dic_thread_vars_clear`
//!   - `list_dic_cache` / `remove_dic_cache` / `clear_dic_cache` /
//!     `get_dic_doc_list` / `get_dic_doc` / `search_dic_doc` / `download_dic_docs`
//!   - `get_dic_tasks` / `add_dic_task` / `del_dic_task` /
//!     `get_dic_config` / `save_dic_config`
//!   - `get_block_config` / `save_block_config` / `get_block_view` /
//!     `save_block_view` / `list_block_view` / `remove_block_view` / `clear_block_view`

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use once_cell::sync::Lazy;
use serde_json::json;

use nebula_engine::ir::{ir_to_nebula, nebula_to_ir, Ir};
use nebula_engine::ir_blocks::{blocks_to_ir, ir_to_blocks};
use nebula_engine::model::BuildWarning;
use nebula_engine::runner::{
    check_dic, dic_has_trigger, dic_run_with_p, dic_run_with_p_cancel, NebulaDic, RunCancel,
};
use nebula_engine::value::{self, Value as NasValue};
use nebula_engine::{archive, dic_debug, format, funcs, globaldb, imports, runtime_bus, sandbox, util};
use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use crate::common::{app_dir, b, dic_dir, err, i, ok, reg, s};

// ===================== 常量 =====================

/// 词库加密密钥。
const APP_KEY: &[u8] = b"cjxpj2960965389 nebula0052 juice";
/// 写入加密词库文件的版本注释。
const APP_VERSION: &str = "20.7.0";

/// 匹配输出中的图片标记。
static OUTPUT_IMG_RE: Lazy<regex::Regex> = Lazy::new(|| {
    regex::Regex::new(
        r#"±img=([^±]+)±|<img[^>]*\bsrc=["']([^"']+)["'][^>]*>|!\[[^\]]*\]\(([^)\s]+)\)"#,
    )
    .unwrap()
});

/// 输出中的错误行号标记。
static ERROR_LINE_RE: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"\(line:(\d+)\)").unwrap());

/// 网页词库静态检查文本的行号前缀（`第 N 行：…`）。
static WEB_WARN_RE: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"^第\s*(\d+)\s*行：(.+)$").unwrap());

/// `<script ...>` 开标签 / `</script>` 闭标签（网页词库脚本块扫描）。
static WEB_SCRIPT_OPEN_RE: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"(?is)<script\b[^>]*>").unwrap());
static WEB_SCRIPT_CLOSE_RE: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"(?is)</script\s*>").unwrap());

/// HTML 标签。
static HTML_TAG_RE: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"<[^>]*>").unwrap());
/// 文档纯文本里的函数名（`$函数名`）。
static DOC_FUNC_RE: Lazy<regex::Regex> = Lazy::new(|| regex::Regex::new(r"\$([^$\s]+)").unwrap());

// ===================== 注册 =====================

pub fn register(ctx: &PluginContext) {
    reg(
        ctx,
        &[
            "dic_encrypt_file",
            "get_dic_list",
            "dic_get_content",
            "dic_save_content",
            "dic_info_list",
            "dic_format",
            "get_dic_funcs",
            "gen_dic_from_ir",
            "gen_ir_from_dic",
            "gen_dic_from_blocks",
            "gen_blocks_from_dic",
            "gen_blocks_from_code",
        ],
        handle_dic,
    );
    reg(
        ctx,
        &[
            "dic_debug_run",
            "dic_run",
            "get_thread_vars",
            "set_thread_var",
            "del_thread_var",
            "dic_thread_vars_clear",
        ],
        handle_debug,
    );
    reg(
        ctx,
        &[
            "list_dic_cache",
            "remove_dic_cache",
            "clear_dic_cache",
            "get_dic_doc_list",
            "get_dic_doc",
            "search_dic_doc",
            "download_dic_docs",
        ],
        handle_doc,
    );
    reg(
        ctx,
        &[
            "get_dic_tasks",
            "add_dic_task",
            "del_dic_task",
            "get_dic_config",
            "save_dic_config",
        ],
        handle_task,
    );
    reg(
        ctx,
        &[
            "get_block_config",
            "save_block_config",
            "get_block_view",
            "save_block_view",
            "list_block_view",
            "remove_block_view",
            "clear_block_view",
        ],
        handle_block,
    );
}

// ===================== 路径校验与文件工具 =====================

/// 校验文件管理路径：仅允许应用目录内的相对路径。
fn check_file_path(path: &str) -> bool {
    if path.is_empty() || Path::new(path).is_absolute() {
        return false;
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if path.contains("..") {
        return false;
    }
    let clean = norm_slash(path);
    clean != "." && clean != ".." && !clean.starts_with("../")
}

/// 校验词库调试路径：应用目录内相对路径的 `.n` 文件。
fn check_dic_path(path: &str) -> bool {
    check_file_path(path) && path.to_ascii_lowercase().ends_with(".n")
}

/// 校验网页词库路径：应用目录内相对路径的 `.wn` 文件。
fn check_web_dic_path(path: &str) -> bool {
    check_file_path(path) && path.to_ascii_lowercase().ends_with(".wn")
}

/// `.n` 或 `.wn`。
fn check_dic_or_web_path(path: &str) -> bool {
    check_dic_path(path) || check_web_dic_path(path)
}

/// 统一分隔符为 `/`。
fn norm_slash(p: &str) -> String {
    p.replace('\\', "/")
}

/// 解析词库/数据文件的绝对路径（相对控制面板数据目录；`docs/`、`skills/` 等内置资源已改为内嵌读取）。
fn app_join(rel: &str) -> PathBuf {
    crate::common::resolve_app_path(rel)
}

/// 读取文本文件（UTF-8 有损解码）。
fn read_text(path: &Path) -> std::io::Result<String> {
    let data = std::fs::read(path)?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// 写入文本文件（自动创建父目录）。
fn write_text(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(path, content.as_bytes())
}

// ===================== 合并配置读写（private/system/config.yaml） =====================

/// 合并配置文件路径。
fn config_path() -> PathBuf {
    app_dir().join("private").join("system").join("config.yaml")
}

/// 去掉 YAML 标量的包裹引号并反转义。
fn cfg_unquote(s: &str) -> String {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        let inner = &s[1..s.len() - 1];
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    s.to_string()
}

/// 生成 YAML 标量（含 `:`/前后空格/以特殊字符开头等需加引号）。
fn cfg_quote(v: &str) -> String {
    let needs = v.is_empty()
        || v.trim() != v
        || v.contains(": ")
        || v.starts_with('#')
        || v.contains(" #")
        || v.starts_with('"')
        || v.starts_with('\'')
        || v.starts_with('[')
        || v.starts_with('{')
        || v.starts_with('-')
        || v.starts_with('@')
        || v.starts_with('&')
        || v.starts_with('*')
        || v.starts_with('!')
        || v.starts_with('|')
        || v.starts_with('%')
        || v.starts_with('`')
        || v.contains('\n')
        || v.contains('\r');
    if needs {
        format!(
            "\"{}\"",
            v.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        )
    } else {
        v.to_string()
    }
}

/// 读取 `[section] key`；节或键不存在返回 `None`。
fn cfg_get(section: &str, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(config_path()).ok()?;
    let sec_header = format!("{}:", section);
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            in_section = trimmed.trim_end() == sec_header;
            continue;
        }
        if in_section {
            if let Some(colon) = trimmed.find(':') {
                if trimmed[..colon].trim() == key {
                    return Some(cfg_unquote(&trimmed[colon + 1..]));
                }
            }
        }
    }
    None
}

/// 就地写入 `[section] key = value`（保留文件其它内容）。
fn cfg_set(section: &str, key: &str, value: &str) -> Result<(), String> {
    let path = config_path();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let sec_header = format!("{}:", section);
    let kv_line = format!("  {}: {}", key, cfg_quote(value));

    match lines.iter().position(|l| l.trim_end() == sec_header) {
        Some(start) => {
            let mut sec_end = lines.len();
            for idx in (start + 1)..lines.len() {
                let l = &lines[idx];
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
                if let Some(colon) = t.find(':') {
                    if t[..colon].trim() == key {
                        lines[idx] = kv_line.clone();
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                lines.insert(sec_end, kv_line);
            }
        }
        None => {
            while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(sec_header);
            lines.push(kv_line);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, out).map_err(|e| e.to_string())
}

/// YAML 布尔标量解析（无法识别时返回 `def`）。
fn cfg_parse_bool(v: &str, def: bool) -> bool {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "on" => true,
        "0" | "false" | "f" | "no" | "off" => false,
        _ => def,
    }
}

/// 词库调试默认词库：读合并配置 `[词库调试] 默认词库`，
/// 未配置时回退 `private/debug.n`。
fn default_debug_dic() -> String {
    if let Some(v) = cfg_get("词库调试", "默认词库") {
        let v = v.trim();
        if !v.is_empty() {
            return norm_slash(v);
        }
    }
    "private/debug.n".to_string()
}

/// 「保存自动格式化」开关：读合并配置
/// `[词库调试] 保存自动格式化`，未配置时默认启用（true）。
fn dic_auto_format_enabled() -> bool {
    match cfg_get("词库调试", "保存自动格式化") {
        Some(v) => cfg_parse_bool(&v, true),
        None => true,
    }
}

/// 读取 `[词库调试]` 节的调试运行配置。
fn load_dic_debug_defaults() -> serde_json::Value {
    let mut def = serde_json::Map::new();
    if let Some(v) = cfg_get("词库调试", "默认词库") {
        if !v.is_empty() {
            def.insert("path".to_string(), json!(v));
        }
    }
    if let Some(v) = cfg_get("词库调试", "打开的标签") {
        if let Ok(tabs) = serde_json::from_str::<Vec<String>>(&v) {
            def.insert("tabs".to_string(), json!(tabs));
        }
    }
    if let Some(v) = cfg_get("词库调试", "触发文本") {
        if !v.is_empty() {
            def.insert("trigger".to_string(), json!(v));
        }
    }
    if let Some(v) = cfg_get("词库调试", "保存运行") {
        if let Ok(b) = parse_cfg_bool_strict(&v) {
            def.insert("saveRun".to_string(), json!(b));
        }
    }
    if let Some(v) = cfg_get("词库调试", "实时保存") {
        if let Ok(b) = parse_cfg_bool_strict(&v) {
            def.insert("autoSave".to_string(), json!(b));
        }
    }
    // 保存自动格式化：未配置过时默认启用
    let auto_format = cfg_get("词库调试", "保存自动格式化")
        .map(|v| cfg_parse_bool(&v, true))
        .unwrap_or(true);
    def.insert("autoFormat".to_string(), json!(auto_format));
    if let Some(n) = cfg_get("词库调试", "超时").and_then(|v| v.trim().parse::<i64>().ok()) {
        if n > 0 {
            def.insert("timeout".to_string(), json!(n));
        }
    }
    if let Some(n) = cfg_get("词库调试", "历史记录数量").and_then(|v| v.trim().parse::<i64>().ok())
    {
        if n > 0 {
            def.insert("historyMax".to_string(), json!(n));
        }
    }
    if let Some(v) = cfg_get("词库调试", "全局变量") {
        if !v.is_empty() {
            // 整体按 JSON 数组存储；解析失败时兼容旧格式（每行一个 key=value）
            match serde_json::from_str::<Vec<String>>(&v) {
                Ok(g) => {
                    def.insert("g".to_string(), json!(g));
                }
                Err(_) => {
                    let items: Vec<String> = v
                        .lines()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .collect();
                    if !items.is_empty() {
                        def.insert("g".to_string(), json!(items));
                    }
                }
            }
        }
    }
    serde_json::Value::Object(def)
}

/// 严格布尔解析（仅 "true"/"false" 等可识别值成功，其余为 Err）。
fn parse_cfg_bool_strict(v: &str) -> Result<bool, ()> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "on" => Ok(true),
        "0" | "false" | "f" | "no" | "off" => Ok(false),
        _ => Err(()),
    }
}

/// 读取 `[积木编程]` 节的打开记录。
fn load_block_defaults() -> serde_json::Value {
    let mut def = serde_json::Map::new();
    def.insert("defaultDic".to_string(), json!(default_debug_dic()));
    if let Some(v) = cfg_get("积木编程", "当前词库") {
        if !v.is_empty() {
            def.insert("dic".to_string(), json!(v));
        }
    }
    if let Some(v) = cfg_get("积木编程", "打开的标签") {
        if let Ok(tabs) = serde_json::from_str::<Vec<String>>(&v) {
            def.insert("tabs".to_string(), json!(tabs));
        }
    }
    serde_json::Value::Object(def)
}

/// 编译诊断 → JSON 数组。
fn warnings_value(ws: &[BuildWarning]) -> serde_json::Value {
    serde_json::Value::Array(
        ws.iter()
            .map(|w| {
                json!({
                    "code": w.code,
                    "line": w.line,
                    "column": w.column,
                    "file": w.file,
                    "text": w.text,
                    "level": w.level,
                })
            })
            .collect(),
    )
}

/// 网页词库（`.wn`）静态检查结果 → JSON 数组。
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

/// 读取网页词库正文并做静态检查，返回 `{line,file,text,level}` 数组。
fn web_check_value(path: &str) -> serde_json::Value {
    let resolved = app_join(path).to_string_lossy().to_string();
    let warns = dic_debug::web_check(&resolved);
    web_warnings_value(path, &warns)
}

fn handle_dic(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "dic_encrypt_file" => dic_encrypt_file(req),
        "get_dic_list" => get_dic_list(req),
        "dic_get_content" => dic_get_content(req),
        "dic_save_content" => dic_save_content(req),
        "dic_info_list" => dic_info_list(req),
        "dic_format" => dic_format(req),
        "get_dic_funcs" => get_dic_funcs(req),
        "gen_dic_from_ir" => gen_dic_from_ir(req),
        "gen_ir_from_dic" => gen_ir_from_dic(req),
        "gen_dic_from_blocks" => gen_dic_from_blocks(req),
        "gen_blocks_from_dic" => gen_blocks_from_dic(req),
        "gen_blocks_from_code" => gen_blocks_from_code(req),
        _ => err("未知的词库管理类型"),
    }
}

/// 生成加密词库：读取 `.n` 文件，加密后在原目录生成同名 `.bak` 文件。
fn dic_encrypt_file(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    let data = match std::fs::read(app_join(&path)) {
        Ok(d) => d,
        Err(e) => return err(format!("文件读取失败: {}", e)),
    };
    let plain = String::from_utf8_lossy(&data).into_owned();
    let encoded = match imports::encrypt_dic(&plain, APP_KEY) {
        Ok(v) => v,
        Err(_) => return err("加密失败"),
    };
    let dst = format!("{}.bak", path);
    let content = format!("// {}\n{}", APP_VERSION, encoded);
    if let Err(e) = write_text(&app_join(&dst), &content) {
        return err(format!("文件写入失败: {}", e));
    }
    ok(json!({ "path": dst }))
}

/// 词库打开：读取指定目录下的直接子项（文件夹 + `.n` / `.wn` 文件），逐层浏览，不递归扫描。
fn get_dic_list(req: &ApiRequest) -> ApiResponse {
    let dir_path = s(req, "path").trim().to_string();
    let root = if dir_path.is_empty() {
        // 空路径列出词库根目录（`<appDir>/dic`）。
        dic_dir()
    } else {
        if !check_file_path(&dir_path) {
            return ApiResponse::ok(json!({ "entries": [] }));
        }
        app_join(&dir_path)
    };
    let rd = match std::fs::read_dir(&root) {
        Ok(rd) => rd,
        Err(_) => return ApiResponse::ok(json!({ "entries": [] })),
    };
    let mut entries: Vec<(bool, String, String)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = e.path().is_dir();
        if !is_dir && !name.to_ascii_lowercase().ends_with(".n") && !check_web_dic_path(&name) {
            continue;
        }
        let rel = if dir_path.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", norm_slash(&dir_path), name)
        };
        entries.push((is_dir, name, norm_slash(&rel)));
    }
    // 文件夹在前，文件夹/文件各自按名称（小写）排序。
    entries.sort_by(|a, b| {
        if a.0 != b.0 {
            return b.0.cmp(&a.0);
        }
        a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase())
    });
    let list: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|(dir, name, path)| json!({ "name": name, "path": path, "dir": dir }))
        .collect();
    ApiResponse::ok(json!({ "entries": list }))
}

/// 读取词库内容（含编译诊断 warnings）。
fn dic_get_content(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    if !check_dic_or_web_path(&path) {
        return err("词库路径不合法");
    }
    if crate::filelock::is_locked(&path) {
        return err("file_locked");
    }
    let content = match read_text(&app_join(&path)) {
        Ok(c) => c,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                // 默认调试词库首次打开时自动创建空文件。
                if norm_slash(&path) == default_debug_dic() {
                    let _ = write_text(&app_join(&path), "");
                    String::new()
                } else {
                    return ApiResponse::ok(
                        json!({ "status": "not_found", "error": "词库文件不存在" }),
                    );
                }
            } else {
                return err(format!("词库读取失败: {}", e));
            }
        }
    };

    let mut resp = json!({ "content": content });
    if check_web_dic_path(&path) {
        let wv = web_check_value(&path);
        if wv.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            resp["warnings"] = wv;
        }
    } else if let Ok(ws) = check_dic(&path, &content) {
        if !ws.is_empty() {
            resp["warnings"] = warnings_value(&ws);
        }
    }
    ApiResponse::ok(resp)
}

/// 保存词库内容（`.n` 走块结构格式化，`.wn` 只缩进 HTML 结构）。
fn dic_save_content(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let content_in = s(req, "content");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    if !check_dic_or_web_path(&path) {
        return err("词库路径不合法");
    }
    if crate::filelock::is_locked(&path) {
        return err("file_locked");
    }

    if check_web_dic_path(&path) {
        let mut content = content_in;
        let mut formatted = false;
        if dic_auto_format_enabled() {
            let f = format::format_web_dic(&content);
            if f != content {
                content = f;
                formatted = true;
            }
        }
        if let Err(e) = write_text(&app_join(&path), &content) {
            return err(format!("文件写入失败: {}", e));
        }
        let mut resp = json!({ "status": "ok" });
        if formatted {
            resp["content"] = serde_json::Value::String(content.clone());
        }
        let wv = web_check_value(&path);
        if wv.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            resp["warnings"] = wv;
        }
        return ApiResponse::ok(resp);
    }

    let mut content = content_in;
    let mut formatted = false;
    if dic_auto_format_enabled() {
        let f = format::format_dic(&content);
        if f != content {
            content = f;
            formatted = true;
        }
    }
    if let Err(e) = write_text(&app_join(&path), &content) {
        return err(format!("文件写入失败: {}", e));
    }
    let mut resp = json!({ "status": "ok" });
    if formatted {
        resp["content"] = serde_json::Value::String(content.clone());
    }
    if let Ok(ws) = check_dic(&path, &content) {
        if !ws.is_empty() {
            resp["warnings"] = warnings_value(&ws);
        }
    }
    ApiResponse::ok(resp)
}

/// 批量读取 `.n` 词库的 `[函数]词库信息`（名称 / 描述 / 价格 / 版本 / 作者 / 介绍 / 背景 / 头像）。
/// 读取失败或未声明的词库不出现在结果里，调用方据此保持原样。
fn dic_info_list(req: &ApiRequest) -> ApiResponse {
    let paths: Vec<String> = req
        .data
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let mut infos = serde_json::Map::new();
    for path in paths {
        if !check_dic_path(&path) {
            continue;
        }
        let Ok(dic) = NebulaDic::from_file(&app_join(&path).to_string_lossy()) else {
            continue;
        };
        let Ok(all) = dic.read_info_all() else {
            continue;
        };
        let pick = |k: &str| {
            all.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        // 背景 / 背景图、头像 / 头像图 两种写法都兼容
        let first = |keys: &[&str]| {
            keys.iter()
                .map(|k| pick(k))
                .find(|v| !v.is_empty())
                .unwrap_or_default()
        };
        let name = pick("名称");
        let desc = pick("描述");
        let price = pick("价格");
        let version = pick("版本");
        let author = pick("作者");
        let intro = first(&["介绍", "简介"]);
        let cover = first(&["背景", "背景图"]);
        let avatar = first(&["头像", "头像图"]);
        if name.is_empty()
            && desc.is_empty()
            && price.is_empty()
            && version.is_empty()
            && author.is_empty()
            && intro.is_empty()
            && cover.is_empty()
            && avatar.is_empty()
        {
            continue;
        }
        infos.insert(
            path,
            json!({
                "name": name,
                "desc": desc,
                "price": price,
                "version": version,
                "author": author,
                "intro": intro,
                "cover": cover,
                "avatar": avatar,
            }),
        );
    }
    ok(json!({ "infos": infos }))
}

/// 词库格式化（与命令行 `-format` 共用实现）。
fn dic_format(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let content = s(req, "content");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    if !check_dic_or_web_path(&path) {
        return err("词库路径不合法");
    }
    let formatted = if check_web_dic_path(&path) {
        format::format_web_dic(&content)
    } else {
        format::format_dic(&content)
    };
    ok(json!({
        "content": formatted,
        "changed": formatted != content,
    }))
}

/// 返回全部已注册词库函数（实时读取注册表），供前端代码补全。
fn get_dic_funcs(_req: &ApiRequest) -> ApiResponse {
    let mut cmds: Vec<serde_json::Value> = funcs::list_funcs()
        .into_iter()
        .map(|(name, rule)| {
            json!({
                "name": name,
                "no_arg": rule == "0",
                "rule": rule,
            })
        })
        .collect();
    // 「自动引入库」（引擎 / 插件内嵌自带库，如 `assets/lib/*.n`）里的函数也要出现在补全 / 积木里。
    let existing: std::collections::HashSet<String> = cmds
        .iter()
        .filter_map(|c| {
            c.get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .collect();
    for (name, rule) in nebula_engine::imports::auto_import_funcs() {
        if existing.contains(&name) {
            continue;
        }
        cmds.push(json!({
            "name": name,
            "no_arg": rule == "0",
            "rule": rule,
        }));
    }
    ApiResponse::ok(json!({ "cmds": cmds }))
}

/// 结构化 JSON IR → `.n` 源码。
fn gen_dic_from_ir(req: &ApiRequest) -> ApiResponse {
    let ir: Ir = match serde_json::from_value(req.data.clone()) {
        Ok(ir) => ir,
        Err(_) => return err("invalid ir json"),
    };
    let code = format::format_dic(&ir_to_nebula(&ir));
    ApiResponse::ok(json!({ "code": code }))
}

/// 磁盘 `.n` 文件 → 结构化 JSON IR。
fn gen_ir_from_dic(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    if !check_dic_or_web_path(&path) {
        return err("词库路径不合法");
    }
    if check_web_dic_path(&path) {
        return ApiResponse::ok(json!({ "ir": Ir::default() }));
    }
    let content = match read_text(&app_join(&path)) {
        Ok(c) => c,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                String::new()
            } else {
                return err(format!("词库读取失败: {}", e));
            }
        }
    };
    ApiResponse::ok(json!({ "ir": nebula_to_ir(&content) }))
}

/// Blockly 工作区 JSON → `.n` 源码。
fn gen_dic_from_blocks(req: &ApiRequest) -> ApiResponse {
    let bytes = match serde_json::to_vec(&req.data) {
        Ok(b) => b,
        Err(_) => return err("invalid workspace json"),
    };
    let ir = match blocks_to_ir(&bytes) {
        Ok(ir) => ir,
        Err(_) => return err("invalid workspace json"),
    };
    let code = format::format_dic(&ir_to_nebula(&ir));
    ApiResponse::ok(json!({ "code": code }))
}

/// 磁盘 `.n` 文件 → Blockly 工作区载入状态。
fn gen_blocks_from_dic(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if path.is_empty() {
        return err("词库路径不能为空");
    }
    if !check_dic_or_web_path(&path) {
        return err("词库路径不合法");
    }
    if check_web_dic_path(&path) {
        return ApiResponse::ok(json!({ "blocks": ir_to_blocks(&Ir::default()) }));
    }
    let content = match read_text(&app_join(&path)) {
        Ok(c) => c,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                String::new()
            } else {
                return err(format!("词库读取失败: {}", e));
            }
        }
    };
    ApiResponse::ok(json!({ "blocks": ir_to_blocks(&nebula_to_ir(&content)) }))
}

/// 编辑器 `.n` 代码文本 → Blockly 工作区载入状态。
fn gen_blocks_from_code(req: &ApiRequest) -> ApiResponse {
    let content = s(req, "content");
    ApiResponse::ok(json!({ "blocks": ir_to_blocks(&nebula_to_ir(&content)) }))
}

fn handle_debug(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "dic_debug_run" => dic_debug_run(req),
        "dic_run" => dic_run(req),
        "get_thread_vars" => get_thread_vars(req),
        "set_thread_var" => set_thread_var(req),
        "del_thread_var" => del_thread_var(req),
        "dic_thread_vars_clear" => dic_thread_vars_clear(req),
        _ => err("未知的词库调试类型"),
    }
}

/// 说明文档「试一试」沙箱模式：函数名包含这些片段即拦截（文件 / 网络 / 进程等副作用）。
const DOC_SANDBOX_DENY_STEMS: &[&str] = &[
    "文件", "目录", "路径", "网络", "访问", "请求", "下载", "上传", "邮件", "数据库",
    "SQL", "终端", "Shell", "进程", "线程", "服务器", "WS", "WebSocket", "定时", "任务",
    "插件", "扩展", "注入", "执行", "设备", "通知", "剪贴板", "浏览器", "截图", "音频",
    "视频", "短信", "电话", "重启", "关机", "注册表", "FTP", "SFTP", "SSH", "压缩",
    "解压", "发送", "接收", "监听", "连接", "端口", "环境变量",
];

/// 名字本身不含上面的片段、但仍会读写外部状态的内置函数。
const DOC_SANDBOX_DENY_NAMES: &[&str] = &["读", "写", "重命名", "复制粘贴", "设置系统变量"];

/// 扫描示例代码里可能产生副作用的函数调用（去重、排序）。
fn doc_sandbox_blocked(text: &str) -> Vec<String> {
    let mut hit: std::collections::BTreeSet<String> = sandbox::scan(text).into_iter().collect();
    for line in text.split('\n') {
        // 行内 `//` 之后是注释，不参与扫描
        let line = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        for cap in DOC_FUNC_RE.captures_iter(line) {
            let Some(m) = cap.get(1) else { continue };
            let name = m.as_str();
            if DOC_SANDBOX_DENY_NAMES.contains(&name)
                || DOC_SANDBOX_DENY_STEMS.iter().any(|s| name.contains(s))
            {
                hit.insert(name.to_string());
            }
        }
    }
    hit.into_iter().collect()
}

/// 调试运行词库，返回输出 / 分段 / 警告 / 变量快照 / 响应信息。
fn dic_debug_run(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let trigger = s(req, "trigger");
    let timeout = i(req, "timeout");
    // 说明文档「试一试」：只允许纯计算类函数，并限制单次运行时长
    let doc_sandbox = b(req, "docSandbox");
    // 测试执行：直接执行请求携带的词库文本，不读取也不写入本地文件。
    let inline_text = req
        .data
        .get("content")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let inline_mode = inline_text.is_some();

    if !inline_mode {
        if path.is_empty() {
            return err("词库路径不能为空");
        }
        if !check_dic_path(&path) && !check_web_dic_path(&path) {
            return err("词库路径不合法");
        }
    }

    // 请求携带的全局变量 G（配置里 `key=value` 列表解析结果）。
    let g: Vec<(String, String)> = req
        .data
        .get("g")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default();

    let mut timeout_ms = if timeout > 0 {
        (timeout as u64) * 1000
    } else {
        0
    };
    // 文档示例限时 5 秒，避免示例里的长循环拖住面板
    if doc_sandbox && (timeout_ms == 0 || timeout_ms > 5000) {
        timeout_ms = 5000;
    }

    if check_web_dic_path(&path) && !inline_mode {
        return dic_debug_run_web(&path, timeout_ms);
    }

    // 测试执行没有真实文件：用固定虚拟路径给 `$引入` 提供相对解析基准（不会落盘）。
    let resolved_rel = if path.is_empty() {
        "private/doc_example.n"
    } else {
        path.as_str()
    };
    let resolved = app_join(resolved_rel);
    let resolved_str = resolved.to_string_lossy().to_string();
    let content = match inline_text {
        Some(text) => text,
        None => match read_text(&resolved) {
            Ok(c) => c,
            Err(e) => return err(format!("词库加载失败: {}", e)),
        },
    };
    // 文档示例沙箱模式：命中副作用函数时直接拒绝运行，避免示例改到真实数据
    if doc_sandbox {
        let blocked = doc_sandbox_blocked(&content);
        if !blocked.is_empty() {
            return ApiResponse::ok(json!({
                "output": "",
                "timedOut": false,
                "segments": [],
                "vars": { "P": {}, "G": {}, "GV": {} },
                "compileError": format!(
                    "文档示例沙箱模式已拦截可能产生副作用的调用：{}（仅允许纯计算类函数）",
                    blocked.join("、")
                ),
                "hit": true,
            }));
        }
    }
    let dic = if inline_mode {
        NebulaDic::from_text(&resolved_str, &content)
    } else {
        match NebulaDic::from_file(&resolved_str) {
            Ok(d) => d,
            Err(e) => return err(format!("词库加载失败: {}", e)),
        }
    };

    // 编译存在 error 级诊断时拒绝运行，直接回传错误与诊断。
    if dic.data.warnings.iter().any(|w| w.level == "error") {
        return ApiResponse::ok(json!({
            "output": "",
            "timedOut": false,
            "segments": [],
            "vars": { "P": {}, "G": {}, "GV": {} },
            "warnings": warnings_value(&dic.data.warnings),
            "compileError": "编译存在错误，无法运行",
        }));
    }

    // 注入全局变量 G。
    for (k, v) in &g {
        dic.val.root().set(k, NasValue::Str(v.clone()));
    }

    // 清空上一次运行遗留的响应头收集器（与 run_text_debug 同一口径）。
    let _ = nebula_engine::httpd::take_response_headers();

    let arc = Arc::new(dic);
    let fell_back = !dic_has_trigger(&content, &trigger);
    let p = value::Val::arc();
    let (output, timed_out) = run_n_timeout(&arc, &trigger, timeout_ms, p.clone());

    let mut p_vars = serde_json::Map::new();
    for (k, v) in p.get_all() {
        p_vars.insert(k, var_debug_item(&v));
    }
    let mut g_vars = serde_json::Map::new();
    for (k, v) in arc.val.root().get_all() {
        g_vars.insert(k, var_debug_item(&v));
    }
    let mut gv_vars = serde_json::Map::new();
    for (k, v) in value::global_var().get_all() {
        gv_vars.insert(k, var_debug_item(&v));
    }
    let resp_headers: Vec<serde_json::Value> = nebula_engine::httpd::take_response_headers()
        .into_iter()
        .map(|(k, v)| json!({ "key": k, "value": v }))
        .collect();

    let mut resp = json!({
        "output": output,
        "timedOut": timed_out,
        "segments": parse_output_segments(&output),
        "vars": {
            "P": serde_json::Value::Object(p_vars),
            "G": serde_json::Value::Object(g_vars),
            "GV": serde_json::Value::Object(gv_vars),
        },
        "respStatus": "200",
        "respHeaders": resp_headers,
        "hit": !fell_back,
    });

    // 编译诊断 + 触发词未命中告警。
    let mut warnings = warnings_value(&arc.data.warnings);
    // 文档示例大多是纯语句片段（没有触发词），线性兜底执行属正常，不提示「触发词未命中」；
    // 测试执行同理（临时粘贴的代码通常没有 [f]main）。
    if fell_back && !doc_sandbox && !inline_mode {
        if let Some(arr) = warnings.as_array_mut() {
            arr.push(json!({
                "line": trigger_miss_line(&arc),
                "file": "",
                "text": dic_debug::trigger_miss_warning(&trigger),
                "level": "warning",
            }));
        }
    }
    if warnings.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        resp["warnings"] = warnings;
    }
    if let Some(c) = ERROR_LINE_RE.captures(&output) {
        if let Some(n) = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok()) {
            if n > 0 {
                resp["errorLine"] = json!(n);
            }
        }
    }

    ApiResponse::ok(resp)
}

/// 执行 `.n` 词库并按超时回收（含局部变量表 P）。
/// 超时后取消仍在运行的执行，使其在下一个检查点退出，避免线程与词库长期驻留。
fn run_n_timeout(
    dic: &Arc<NebulaDic>,
    trigger: &str,
    timeout_ms: u64,
    p: Arc<value::Val>,
) -> (String, bool) {
    if timeout_ms == 0 {
        return (dic_run_with_p(dic, trigger, p), false);
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d = dic.clone();
    let t = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let out = dic_run_with_p_cancel(&d, &t, p, &cancel2);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(o) => (o, false),
        Err(_) => {
            cancel.cancel();
            (String::new(), true)
        }
    }
}

/// 触发词未命中告警的定位行：首个真实词条的触发词行（头部触发词行为 0，自动跳过）。
fn trigger_miss_line(dic: &NebulaDic) -> i64 {
    for e in dic.data.dic.iter() {
        if e.trigger_line > 0 {
            return e.trigger_line;
        }
    }
    1
}

/// 网页词库（`.wn`）本地调试：执行脚本块 / 内联块后做模板渲染，返回渲染后的 HTML。
fn dic_debug_run_web(path: &str, timeout_ms: u64) -> ApiResponse {
    let resolved = app_join(path).to_string_lossy().to_string();
    let content = read_text(Path::new(&resolved)).unwrap_or_default();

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
            ApiResponse::ok(web_run_payload(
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
        Err(e) if e.contains("超时") => ApiResponse::ok(web_run_payload(
            path,
            String::new(),
            &warnings,
            "200",
            true,
            block_count,
            &template_keys,
            &render_note,
        )),
        Err(e) => err(format!("词库加载失败: {}", e)),
    }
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
        "segments": parse_output_segments(&output),
        "vars": { "P": {}, "G": {}, "GV": {} },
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
    let re = regex::Regex::new(&pattern).ok()?;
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
        return note + "这些块没有提供任何模板键，页面里的 {{.键}} 都会渲染为空（内联块的结果已经就地写入页面，不需要再取）。";
    }
    format!(
        "{}块内赋值提供的模板键：{}。页面只有用 {{{{.键}}}} 才能取到这些结果。",
        note,
        keys.join("、")
    )
}

/// 运行已编译的本机原生产物（触发词固定为 main）。
fn dic_run(_req: &ApiRequest) -> ApiResponse {
    let host = std::env::consts::OS;
    if host != "windows" && host != "linux" {
        return err("运行仅支持 Windows / Linux 平台");
    }
    let exe_name = if host == "windows" {
        "nebula-dic.exe"
    } else {
        "nebula-dic"
    };
    let exe_path = app_dir().join("private/build/dist").join(exe_name);
    if !exe_path.is_file() {
        return err("未找到编译产物，请先点击「编译」");
    }
    let (stdout, stderr) = run_bundle(&exe_path, "main");
    ok(json!({ "runOutput": stdout, "runErr": stderr }))
}

/// 运行可执行产物并捕获标准输出 / 错误（限时 60 秒）。
fn run_bundle(exe: &Path, trigger: &str) -> (String, String) {
    let mut child = match Command::new(exe)
        .arg(trigger)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return (String::new(), e.to_string()),
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // 独立线程读取两个管道，避免子进程输出量大时管道写满而阻塞。
    let out_handle = stdout.map(|s| std::thread::spawn(move || read_all(s)));
    let err_handle = stderr.map(|s| std::thread::spawn(move || read_all(s)));

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return (String::new(), e.to_string());
            }
        }
    }

    let out = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let err = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    if timed_out {
        let mut e = err;
        if !e.is_empty() && !e.ends_with('\n') {
            e.push('\n');
        }
        e.push_str("运行超时（60 秒），已强制结束子进程");
        return (out, e);
    }
    (out, err)
}

/// 读取一个管道至 EOF（UTF-8 有损解码）。
fn read_all(mut r: impl std::io::Read) -> String {
    let mut buf = Vec::new();
    let _ = r.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// 线程变量（分页）。
fn get_thread_vars(req: &ApiRequest) -> ApiResponse {
    let mut limit = i(req, "limit");
    if limit <= 0 {
        limit = 50;
    }
    let mut skip = i(req, "skip");
    if skip < 0 {
        skip = 0;
    }
    let all = value::global_var().get_all();
    let mut keys: Vec<String> = all.keys().cloned().collect();
    keys.sort();
    let total = keys.len() as i64;
    let start = skip.min(total) as usize;
    let end = (skip + limit).min(total) as usize;
    let mut items: Vec<serde_json::Value> = Vec::new();
    for k in &keys[start..end] {
        if let Some(v) = all.get(k) {
            let mut item = var_debug_item(v);
            if let serde_json::Value::Object(ref mut m) = item {
                m.insert("key".to_string(), json!(k));
            }
            items.push(item);
        }
    }
    ApiResponse::ok(json!({
        "list": items,
        "total": total,
        "hasMore": (end as i64) < total,
    }))
}

/// 设置线程变量。
fn set_thread_var(req: &ApiRequest) -> ApiResponse {
    let key = s(req, "key");
    if key.is_empty() {
        return err("线程变量键不能为空");
    }
    value::global_var().set(&key, NasValue::Str(s(req, "value")));
    ok(json!({}))
}

/// 删除线程变量。
fn del_thread_var(req: &ApiRequest) -> ApiResponse {
    let key = s(req, "key");
    if key.is_empty() {
        return err("线程变量键不能为空");
    }
    value::delete_thread_var(&key);
    ok(json!({}))
}

/// 清空全部线程变量。
fn dic_thread_vars_clear(_req: &ApiRequest) -> ApiResponse {
    value::clear_thread_vars();
    ApiResponse::ok(json!({ "ok": true }))
}

fn handle_doc(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "list_dic_cache" => list_dic_cache(req),
        "remove_dic_cache" => remove_dic_cache(req),
        "clear_dic_cache" => clear_dic_cache(req),
        "get_dic_doc_list" => get_dic_doc_list(req),
        "get_dic_doc" => get_dic_doc(req),
        "search_dic_doc" => search_dic_doc(req),
        "download_dic_docs" => download_dic_docs(req),
        _ => err("未知的词库文档类型"),
    }
}

/// 词库编译缓存列表（`private/.dic_cache`）。
fn list_dic_cache(_req: &ApiRequest) -> ApiResponse {
    let items: Vec<serde_json::Value> = imports::list_dic_cache()
        .into_iter()
        .map(|c| {
            json!({
                "name": c.name,
                "dic_path": c.dic_path,
                "size": c.size,
                "mod_time": c.mod_time,
                "deps": c.deps,
            })
        })
        .collect();
    ok(json!({ "items": items }))
}

/// 清理单条词库编译缓存。
fn remove_dic_cache(req: &ApiRequest) -> ApiResponse {
    let name = s(req, "name");
    match imports::remove_dic_cache(&name) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e.to_string()),
    }
}

/// 清空全部词库编译缓存。
fn clear_dic_cache(_req: &ApiRequest) -> ApiResponse {
    imports::clear_dic_cache(&imports::dic_cache_dir());
    ok(json!({}))
}

/// 一篇内置文档。
struct DocEntry {
    /// 资源路径（相对静态资源根，如 `docs/1-内置函数/04-文件操作.md`）。
    path: String,
    title: String,
    group: String,
    content: String,
}

/// 内置说明文档清单（`assets/docs` 下的分篇 md），按资源路径字典序。
fn get_dic_doc_list(_req: &ApiRequest) -> ApiResponse {
    let list: Vec<serde_json::Value> = collect_docs()
        .into_iter()
        .map(|d| {
            json!({
                "path": d.path,
                "title": d.title,
                "group": d.group,
                "chars": d.content.chars().count(),
            })
        })
        .collect();
    ok(json!({ "list": list }))
}

/// 收集内置 md 文档（相对 `docs` 的路径 + 标题 + 分组 + 正文），按路径排序。
///
/// 文档从**内嵌资源**直接读取，不落盘。
fn collect_docs() -> Vec<DocEntry> {
    let mut out: Vec<DocEntry> = Vec::new();
    for full in crate::assets::list("docs") {
        let Some(rel) = full.strip_prefix("docs/") else {
            continue;
        };
        if !rel.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let Some(data) = crate::assets::read(&full) else {
            continue;
        };
        let content = String::from_utf8_lossy(data).replace("\r\n", "\n");
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let title = doc_first_heading(&content).unwrap_or_else(|| doc_name_from_path(name));
        out.push(DocEntry {
            path: format!("docs/{}", rel),
            title,
            group: doc_group(rel),
            content,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 取正文首个非空行的一级标题（非一级标题则视为无标题）。
fn doc_first_heading(text: &str) -> Option<String> {
    for ln in text.split('\n') {
        let ln = ln.trim();
        if ln.is_empty() {
            continue;
        }
        return ln.strip_prefix("# ").map(|s| s.trim().to_string());
    }
    None
}

/// 由文件名兜底取名（去扩展名与序号前缀）。
fn doc_name_from_path(name: &str) -> String {
    let base = name.strip_suffix(".md").unwrap_or(name);
    match base.find('-') {
        Some(i) if i > 0 => base[i + 1..].to_string(),
        _ => base.to_string(),
    }
}

/// 目录树分组：`docs/1-内置函数/04-文件操作.md` → 内置函数；`docs/3-JS.md` → 平台功能。
fn doc_group(rel: &str) -> String {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() >= 2 {
        doc_name_from_path(parts[parts.len() - 2])
    } else {
        "平台功能".to_string()
    }
}

/// 按名称解析一篇文档：支持完整路径（可省 `docs/` 前缀与 `.md`）、
/// 文件名后缀、或标题；命中多篇时报错并列出候选。
fn doc_find<'a>(list: &'a [DocEntry], name: &str) -> Result<&'a DocEntry, String> {
    if list.is_empty() {
        return Err("内置文档资源缺失".to_string());
    }
    let key = name.replace('\\', "/");
    let key = key.trim().trim_start_matches("./").to_string();
    if key.is_empty() {
        return Err("请提供文档名称".to_string());
    }
    for cand in [
        key.clone(),
        format!("{}.md", key),
        format!("docs/{}", key),
        format!("docs/{}.md", key),
    ] {
        if let Some(e) = list.iter().find(|d| d.path == cand) {
            return Ok(e);
        }
    }
    let mut matches: Vec<&DocEntry> = list
        .iter()
        .filter(|d| {
            d.path.ends_with(&format!("/{}", key)) || d.path.ends_with(&format!("/{}.md", key))
        })
        .collect();
    if matches.is_empty() {
        let title = key.trim_end_matches(".md");
        matches = list.iter().filter(|d| d.title == title).collect();
    }
    match matches.len() {
        0 => Err(format!(
            "文档不存在：{}（不带 doc 参数调用可列出全部文档）",
            name
        )),
        1 => Ok(matches[0]),
        _ => Err(format!(
            "「{}」对应多篇文档：{}，请改用完整路径",
            name,
            matches
                .iter()
                .map(|d| d.path.clone())
                .collect::<Vec<_>>()
                .join("、")
        )),
    }
}

/// 读取并渲染一篇内置文档（Markdown → HTML）。
fn get_dic_doc(req: &ApiRequest) -> ApiResponse {
    let list = collect_docs();
    if list.is_empty() {
        return err("内置文档资源缺失");
    }
    let doc = s(req, "doc");
    let entry = if doc.trim().is_empty() {
        &list[0]
    } else {
        match doc_find(&list, &doc) {
            Ok(e) => e,
            Err(e) => return err(e),
        }
    };
    let html = dic_debug::md_to_html(&entry.content);
    ok(json!({
        "content": html,
        "path": entry.path,
        "title": entry.title,
        "group": entry.group,
    }))
}

/// 跨篇搜索内置文档：命中的 `index` 为该篇渲染后纯文本里的出现序号。
fn search_dic_doc(req: &ApiRequest) -> ApiResponse {
    let keyword = s(req, "keyword");
    ok(json!({ "hits": doc_search(&keyword) }))
}

/// 每篇文档最多返回的命中数。
const DOC_SEARCH_PER_DOC: i64 = 20;
/// 命中片段前后各取的字符数。
const DOC_SEARCH_CONTEXT: usize = 32;

/// 一条搜索命中。
struct DocHit {
    path: String,
    title: String,
    group: String,
    index: i64,
    func: bool,
    snippet: String,
}

/// 跨篇搜索：命中序号以渲染后纯文本为准；函数名命中优先；每篇限流 20 条。
fn doc_search(keyword: &str) -> Vec<serde_json::Value> {
    let kw = keyword.trim();
    if kw.is_empty() {
        return Vec::new();
    }
    let needle = kw.to_lowercase();
    let size = kw.chars().count();

    let mut hits: Vec<DocHit> = Vec::new();
    for doc in collect_docs() {
        let html = dic_debug::md_to_html(&doc.content);
        let text = html_plain_text(&html);
        let runes: Vec<char> = text.chars().collect();
        let hay = text.to_lowercase();
        let spans = doc_func_spans(&text);
        let mut count: i64 = 0;
        let mut offset = 0usize;
        while offset <= hay.len() {
            let Some(rel) = hay[offset..].find(&needle) else {
                break;
            };
            let pos = offset + rel;
            let at = text[..pos].chars().count();
            hits.push(DocHit {
                path: doc.path.clone(),
                title: doc.title.clone(),
                group: doc.group.clone(),
                index: count,
                func: doc_in_func_name(&spans, at, at + size),
                snippet: doc_snippet(&runes, at, size),
            });
            count += 1;
            offset = pos + needle.len();
        }
    }
    // 函数名命中优先（稳定排序，保持篇序 / 篇内序）；限流在排序之后。
    hits.sort_by(|a, b| (!a.func).cmp(&(!b.func)));
    let mut per_doc: HashMap<String, i64> = HashMap::new();
    let mut out = Vec::new();
    for h in hits {
        let c = per_doc.entry(h.path.clone()).or_insert(0);
        if *c >= DOC_SEARCH_PER_DOC {
            continue;
        }
        *c += 1;
        out.push(json!({
            "path": h.path,
            "title": h.title,
            "group": h.group,
            "index": h.index,
            "func": h.func,
            "snippet": h.snippet,
        }));
    }
    out
}

/// 把渲染后的 HTML 还原成纯文本：去标签、反转义实体、折叠空白。
fn html_plain_text(html: &str) -> String {
    let stripped = HTML_TAG_RE.replace_all(html, " ");
    html_unescape(&stripped)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 基础 HTML 实体反转义（命名实体 + 十进制 / 十六进制数字实体）。
fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] == b'&' {
            if let Some(semi) = s[i..].find(';') {
                if semi <= 12 {
                    if let Some(ch) = decode_entity(&s[i + 1..i + semi]) {
                        out.push(ch);
                        i += semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 单个 HTML 实体名 → 字符。
fn decode_entity(e: &str) -> Option<char> {
    match e {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            if let Some(hex) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else {
                e.strip_prefix('#')
                    .and_then(|dec| dec.parse::<u32>().ok())
                    .and_then(char::from_u32)
            }
        }
    }
}

/// 找出纯文本里所有函数名（`$函数名`）的字符区间。
fn doc_func_spans(text: &str) -> Vec<(usize, usize)> {
    DOC_FUNC_RE
        .captures_iter(text)
        .filter_map(|c| {
            let m = c.get(1)?;
            Some((
                text[..m.start()].chars().count(),
                text[..m.end()].chars().count(),
            ))
        })
        .collect()
}

/// 判断 `[at, end)` 这段命中是否完整落在某个函数名里。
fn doc_in_func_name(spans: &[(usize, usize)], at: usize, end: usize) -> bool {
    spans.iter().any(|&(s, e)| s <= at && end <= e)
}

/// 取命中处前后各若干字符作为上下文，两端按需补省略号。
fn doc_snippet(runes: &[char], at: usize, size: usize) -> String {
    let start = at.saturating_sub(DOC_SEARCH_CONTEXT);
    let end = (at + size + DOC_SEARCH_CONTEXT).min(runes.len());
    let mut s: String = runes[start..end].iter().collect();
    if start > 0 {
        s = format!("…{}", s);
    }
    if end < runes.len() {
        s.push('…');
    }
    s
}

/// 打包全部内置文档为 zip（base64 承载）。
///
/// 文档来自**内嵌资源**，直接在内存打包，包内沿用 `docs/` 下的相对路径（保留分组结构）。
fn download_dic_docs(_req: &ApiRequest) -> ApiResponse {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for full in crate::assets::list("docs") {
        let Some(rel) = full.strip_prefix("docs/") else {
            continue;
        };
        if let Some(data) = crate::assets::read(&full) {
            entries.push((rel.to_string(), data.to_vec()));
        }
    }
    if entries.is_empty() {
        return err("内置文档资源缺失");
    }
    match archive::zip_files(&entries) {
        Ok(data) => ok(json!({
            "name": "nebula-docs.zip",
            "content": base64::engine::general_purpose::STANDARD.encode(&data),
        })),
        Err(e) => err(e),
    }
}

fn handle_task(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_dic_tasks" => get_dic_tasks(req),
        "add_dic_task" => add_dic_task(req),
        "del_dic_task" => del_dic_task(req),
        "get_dic_config" => get_dic_config(req),
        "save_dic_config" => save_dic_config(req),
        _ => err("未知的词库任务类型"),
    }
}

/// 返回定时任务（分页）。字段名与前端一致。
fn get_dic_tasks(req: &ApiRequest) -> ApiResponse {
    let mut limit = i(req, "limit");
    if limit <= 0 {
        limit = 50;
    }
    let mut skip = i(req, "skip");
    if skip < 0 {
        skip = 0;
    }
    let all = runtime_bus::list_tasks();
    let items: Vec<serde_json::Value> = all.iter().map(task_info_json).collect();
    let total = items.len() as i64;
    let start = skip.min(total) as usize;
    let end = (skip + limit).min(total) as usize;
    ok(json!({
        "list": items[start..end].to_vec(),
        "total": total,
        "hasMore": (end as i64) < total,
    }))
}

/// 运行时任务 → 前端字段（`dic_path`/`interval`/`run_at_start`/`async`）。
fn task_info_json(t: &runtime_bus::ScheduledTask) -> serde_json::Value {
    json!({
        "id": t.id,
        "dic_path": t.dic,
        "trigger": t.trigger,
        "interval": rule_to_interval_display(&t.rule),
        "once": t.once,
        "run_at_start": t.run_at_start,
        "async": t.async_exec,
    })
}

/// 运行时触发规则 → 间隔写法（展示用）。
fn rule_to_interval_display(rule: &str) -> String {
    if let Some(rest) = rule.strip_prefix("interval:") {
        return match rest {
            "1" => "s".to_string(),
            "60" => "m".to_string(),
            "3600" => "h".to_string(),
            "86400" => "d".to_string(),
            other => other.to_string(),
        };
    }
    if let Some(rest) = rule.strip_prefix("cron:") {
        return match rest {
            "0 * * * *" => "整点".to_string(),
            "* * * * *" => "整分".to_string(),
            _ => rule.to_string(),
        };
    }
    rule.to_string()
}

/// 新增定时任务（`dic_path` 为空时使用合并配置 `[词库调试] 默认词库`）。
fn add_dic_task(req: &ApiRequest) -> ApiResponse {
    let mut dic = s(req, "dic_path");
    if dic.trim().is_empty() {
        dic = default_debug_dic();
    }
    if !check_dic_path(&dic) {
        return err("词库路径不合法");
    }
    let trigger = s(req, "trigger");
    let interval = s(req, "interval");
    let once = b(req, "once");
    let run_at_start = b(req, "run_at_start");
    // 未传 async 时默认异步执行。
    let async_exec = req
        .data
        .get("async")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    match runtime_bus::add_task_scheduled(&dic, &trigger, &interval, once, run_at_start, async_exec)
    {
        Ok(id) => ok(json!({ "id": id })),
        Err(e) => err(e),
    }
}

/// 删除定时任务。
fn del_dic_task(req: &ApiRequest) -> ApiResponse {
    let id = s(req, "id");
    if id.is_empty() {
        return err("定时任务：编号不能为空");
    }
    match runtime_bus::remove_task(&id) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}

/// 读取词库调试运行配置（合并配置 `[词库调试]` 节）。
fn get_dic_config(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(load_dic_debug_defaults())
}

/// 保存词库调试运行配置到合并配置 `[词库调试]` 节。
fn save_dic_config(req: &ApiRequest) -> ApiResponse {
    if !req.data.is_object() {
        return err("invalid json");
    }
    let d = &req.data;
    let mut rs: Vec<Result<(), String>> = Vec::new();

    if let Some(v) = d.get("path").and_then(|v| v.as_str()) {
        if !v.is_empty() {
            rs.push(cfg_set("词库调试", "默认词库", v));
        }
    }
    if let Some(tabs) = d.get("tabs").and_then(|v| v.as_array()) {
        let items: Vec<String> = tabs
            .iter()
            .filter_map(|it| it.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if let Ok(b) = serde_json::to_string(&items) {
            rs.push(cfg_set("词库调试", "打开的标签", &b));
        }
    }
    if let Some(v) = d.get("trigger").and_then(|v| v.as_str()) {
        rs.push(cfg_set("词库调试", "触发文本", v));
    }
    if let Some(v) = d.get("timeout").and_then(|v| v.as_i64()) {
        rs.push(cfg_set("词库调试", "超时", &v.to_string()));
    }
    if let Some(v) = d.get("historyMax").and_then(|v| v.as_i64()) {
        if v > 0 {
            rs.push(cfg_set("词库调试", "历史记录数量", &v.to_string()));
        }
    }
    if let Some(v) = d.get("saveRun").and_then(|v| v.as_bool()) {
        rs.push(cfg_set(
            "词库调试",
            "保存运行",
            if v { "true" } else { "false" },
        ));
    }
    if let Some(v) = d.get("autoSave").and_then(|v| v.as_bool()) {
        rs.push(cfg_set(
            "词库调试",
            "实时保存",
            if v { "true" } else { "false" },
        ));
    }
    if let Some(v) = d.get("autoFormat").and_then(|v| v.as_bool()) {
        rs.push(cfg_set(
            "词库调试",
            "保存自动格式化",
            if v { "true" } else { "false" },
        ));
    }
    if let Some(g) = d.get("g").and_then(|v| v.as_array()) {
        let items: Vec<String> = g
            .iter()
            .filter_map(|it| it.as_str())
            .map(|s| s.to_string())
            .collect();
        if let Ok(b) = serde_json::to_string(&items) {
            rs.push(cfg_set("词库调试", "全局变量", &b));
        }
    }
    if let Some(e) = rs.into_iter().find_map(|r| r.err()) {
        return err(format!("写入配置文件失败: {}", e));
    }
    ok(json!({}))
}

fn handle_block(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_block_config" => get_block_config(req),
        "save_block_config" => save_block_config(req),
        "get_block_view" => get_block_view(req),
        "save_block_view" => save_block_view(req),
        "list_block_view" => list_block_view(req),
        "remove_block_view" => remove_block_view(req),
        "clear_block_view" => clear_block_view(req),
        _ => err("未知的积木编程类型"),
    }
}

/// 读取积木编程页的打开记录（合并配置 `[积木编程]` 节）。
fn get_block_config(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(load_block_defaults())
}

/// 保存积木编程页打开的词库标签到合并配置 `[积木编程]` 节。
fn save_block_config(req: &ApiRequest) -> ApiResponse {
    if !req.data.is_object() {
        return err("invalid json");
    }
    let d = &req.data;
    let mut rs: Vec<Result<(), String>> = Vec::new();
    if let Some(v) = d.get("dic").and_then(|v| v.as_str()) {
        rs.push(cfg_set("积木编程", "当前词库", v));
    }
    if let Some(tabs) = d.get("tabs").and_then(|v| v.as_array()) {
        let items: Vec<String> = tabs
            .iter()
            .filter_map(|it| it.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if let Ok(b) = serde_json::to_string(&items) {
            rs.push(cfg_set("积木编程", "打开的标签", &b));
        }
    }
    if let Some(e) = rs.into_iter().find_map(|r| r.err()) {
        return err(format!("写入配置文件失败: {}", e));
    }
    ok(json!({}))
}

// ---------- 积木视图（全局数据库） ----------

const BLOCK_VIEW_PREFIX: &str = "block_view/";

fn block_view_key(path: &str) -> String {
    format!("{}{}", BLOCK_VIEW_PREFIX, path)
}

/// 保存某个词库的积木视图记录。
fn block_view_save(path: &str, view: &serde_json::Value) -> Result<(), String> {
    let raw = view.to_string();
    let env = json!({
        "v": view,
        "t": chrono::Local::now().timestamp(),
        "s": raw.len(),
    });
    globaldb::set(&block_view_key(path), NasValue::Str(env.to_string()))
}

/// 读取某个词库的积木视图记录（不存在返回 `None`）。
fn block_view_get(path: &str) -> Option<serde_json::Value> {
    let v = globaldb::get(&block_view_key(path))?;
    let text = value_text_of(v)?;
    let env: serde_json::Value = serde_json::from_str(&text).ok()?;
    env.get("v").cloned()
}

/// 全局键值取字符串（本模块只写字符串信封）。
fn value_text_of(v: NasValue) -> Option<String> {
    match v {
        NasValue::Str(s) => Some(s),
        other => other.to_json().as_str().map(|s| s.to_string()),
    }
}

/// 积木视图记录列表（供「清理」页展示并逐条清理），按 updatedAt 倒序。
fn block_view_list() -> Vec<serde_json::Value> {
    let mut items: Vec<serde_json::Value> = Vec::new();
    for key in globaldb::keys(BLOCK_VIEW_PREFIX) {
        let Some(path) = key.strip_prefix(BLOCK_VIEW_PREFIX) else {
            continue;
        };
        let Some(v) = globaldb::get(&key) else {
            continue;
        };
        let text = value_text_of(v).unwrap_or_default();
        let env: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        let size = env
            .get("s")
            .and_then(|x| x.as_u64())
            .unwrap_or(text.len() as u64);
        let updated = env.get("t").and_then(|x| x.as_i64()).unwrap_or(0);
        items.push(json!({ "path": path, "size": size, "updatedAt": updated }));
    }
    items.sort_by(|a, b| {
        b["updatedAt"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["updatedAt"].as_i64().unwrap_or(0))
    });
    items
}

/// 读取某个词库的积木视图记录（画布滚动位置、缩放比例、积木排列坐标）。
fn get_block_view(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let mut resp = serde_json::Map::new();
    if !path.is_empty() {
        if let Some(view) = block_view_get(&path) {
            resp.insert("view".to_string(), view);
        }
    }
    ok(serde_json::Value::Object(resp))
}

/// 保存某个词库的积木视图记录（写入全局数据库，可在「清理」页管理）。
fn save_block_view(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let Some(view) = req.data.get("view").filter(|v| !v.is_null()) else {
        return err("参数不完整");
    };
    if path.is_empty() {
        return err("参数不完整");
    }
    match block_view_save(&path, view) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}

/// 积木视图记录列表：供「清理」页展示并逐条清理。
fn list_block_view(_req: &ApiRequest) -> ApiResponse {
    ok(json!({ "items": block_view_list() }))
}

/// 清理单个词库的积木视图记录（下次打开按积木默认位置展示）。
fn remove_block_view(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if path.is_empty() {
        return err("参数不完整");
    }
    match globaldb::delete(&block_view_key(&path)) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}

/// 清空全部积木视图记录。
fn clear_block_view(_req: &ApiRequest) -> ApiResponse {
    for key in globaldb::keys(BLOCK_VIEW_PREFIX) {
        if let Err(e) = globaldb::delete(&key) {
            return err(e);
        }
    }
    ok(json!({}))
}

// ===================== 调试变量 / 输出分段 =====================

/// 变量值 → 调试展示结构。
fn var_debug_item(v: &NasValue) -> serde_json::Value {
    match v {
        NasValue::Str(s) => string_debug_item(s, 0),
        NasValue::Bool(b) => json!({ "v": b.to_string(), "t": "布尔" }),
        NasValue::Int(n) => json!({ "v": n.to_string(), "t": "数值" }),
        NasValue::Float(f) => json!({ "v": util::fmt_float(*f), "t": "数值" }),
        NasValue::Class(c) => {
            let members = c.local_value.get_all();
            let mut item = json!({
                "v": format!("类实例（{} 个变量）", members.len()),
                "t": "类",
            });
            if !members.is_empty() {
                let mut children = serde_json::Map::new();
                for (k, cv) in members {
                    children.insert(k, var_debug_item(&cv));
                }
                item["children"] = serde_json::Value::Object(children);
            }
            item
        }
        other => json!({ "v": util::any_to_string(other), "t": value_type_name(other) }),
    }
}

/// 值的类型名。
fn value_type_name(v: &NasValue) -> &'static str {
    match v {
        NasValue::Bytes(_) | NasValue::List(_) => "数组",
        NasValue::Map(_) => "字典",
        _ => "未知",
    }
}

/// 字符串变量做类型识别（布尔 / 数值 / JSON 对象 / 数组），其余按字符串展示。
fn string_debug_item(s: &str, depth: i32) -> serde_json::Value {
    if s == "true" || s == "false" {
        return json!({ "v": s, "t": "布尔" });
    }
    if s.parse::<f64>().is_ok() {
        return json!({ "v": s, "t": "数值" });
    }
    if depth < 3 {
        if let Some(j) = util::is_json_result(s) {
            let jv = util::value_to_json(&j);
            match &jv {
                serde_json::Value::Object(m) => {
                    let mut item = json!({ "v": s, "t": "对象" });
                    if !m.is_empty() {
                        let mut children = serde_json::Map::new();
                        for (k, cv) in m {
                            children.insert(k.clone(), json_debug_item(cv, depth + 1));
                        }
                        item["children"] = serde_json::Value::Object(children);
                    }
                    return item;
                }
                serde_json::Value::Array(a) => {
                    let mut item = json!({ "v": s, "t": "数组" });
                    if !a.is_empty() {
                        let mut children = serde_json::Map::new();
                        for (idx, cv) in a.iter().enumerate() {
                            children.insert(idx.to_string(), json_debug_item(cv, depth + 1));
                        }
                        item["children"] = serde_json::Value::Object(children);
                    }
                    return item;
                }
                _ => {}
            }
        }
    }
    json!({ "v": s, "t": "字符串" })
}

/// 已解析的 JSON 子值 → 调试展示结构。
fn json_debug_item(v: &serde_json::Value, depth: i32) -> serde_json::Value {
    match v {
        serde_json::Value::String(s) => string_debug_item(s, depth),
        serde_json::Value::Bool(b) => json!({ "v": b.to_string(), "t": "布尔" }),
        serde_json::Value::Number(n) => json!({ "v": n.to_string(), "t": "数值" }),
        serde_json::Value::Object(_) => json!({ "v": v.to_string(), "t": "对象" }),
        serde_json::Value::Array(_) => json!({ "v": v.to_string(), "t": "数组" }),
        serde_json::Value::Null => json!({ "v": "", "t": "未知" }),
    }
}

/// 把词库输出中的图片标记解析为分段（文本 / 图片）。
fn parse_output_segments(output: &str) -> Vec<serde_json::Value> {
    let mut segments: Vec<serde_json::Value> = Vec::new();
    let mut last = 0usize;
    for cap in OUTPUT_IMG_RE.captures_iter(output) {
        let m0 = cap.get(0).unwrap();
        if m0.start() > last {
            push_text(&output[last..m0.start()], &mut segments);
        }
        let src = cap
            .get(1)
            .or_else(|| cap.get(2))
            .or_else(|| cap.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        segments.push(json!({ "type": "img", "src": resolve_img_src(src) }));
        last = m0.end();
    }
    if last < output.len() {
        push_text(&output[last..], &mut segments);
    }
    if segments.is_empty() {
        push_text(output, &mut segments);
    }
    segments
}

/// 追加文本段：整段本身就是图片二进制、或文本中嵌入图片字节时按魔数拆分为图片分段。
fn push_text(text: &str, segments: &mut Vec<serde_json::Value>) {
    if text.is_empty() {
        return;
    }
    let mut data = text.as_bytes();
    if is_image_data(data) {
        let mime = image_mime(data).unwrap_or("application/octet-stream");
        segments.push(json!({ "type": "img", "src": to_data_uri(data, mime) }));
        return;
    }
    loop {
        let img_start = find_image_start(data);
        if img_start < 0 {
            if !data.is_empty() {
                segments.push(json!({ "type": "text", "text": String::from_utf8_lossy(data) }));
            }
            return;
        }
        let start = img_start as usize;
        if start > 0 {
            segments
                .push(json!({ "type": "text", "text": String::from_utf8_lossy(&data[..start]) }));
        }
        let end = find_image_end(data, start);
        let img = &data[start..end];
        let mime = image_mime(img).unwrap_or("application/octet-stream");
        segments.push(json!({ "type": "img", "src": to_data_uri(img, mime) }));
        if end >= data.len() {
            return;
        }
        data = &data[end..];
    }
}

/// 判断字节数据是否为常见图片格式（按文件头魔数识别）。
fn is_image_data(data: &[u8]) -> bool {
    data.len() >= 8 && image_mime(data).is_some()
}

/// 在字节流中查找第一个图片数据的起始位置，找不到返回 -1。
fn find_image_start(data: &[u8]) -> i64 {
    const MAGICS: [&[u8]; 6] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"\x00\x00\x01\x00",
        b"BM",
    ];
    for i in 0..data.len() {
        if i + 12 <= data.len() && &data[i..i + 4] == b"RIFF" && &data[i + 8..i + 12] == b"WEBP" {
            return i as i64;
        }
        for magic in MAGICS {
            if i + magic.len() <= data.len() && &data[i..i + magic.len()] == magic {
                // 短魔数（如 BMP 仅 2 字节）用内容嗅探二次确认，避免文本误报。
                if magic.len() >= 4 || is_image_data(&data[i..]) {
                    return i as i64;
                }
            }
        }
    }
    -1
}

/// 返回从 `start` 开始图片数据的结束位置（不含）；无法确定时返回 `data.len()`。
fn find_image_end(data: &[u8], start: usize) -> usize {
    let rest = &data[start..];
    if rest.starts_with(b"\x89PNG\r\n\x1a\n") {
        // PNG 以 IEND chunk 结束
        if let Some(idx) = find_subslice(rest, b"\x00\x00\x00\x00IEND\xaeB`\x82") {
            return start + idx + 12;
        }
    } else if rest.starts_with(b"\xff\xd8\xff") {
        // JPEG 以 FFD9 结束
        if let Some(idx) = find_subslice(rest, b"\xff\xd9") {
            return start + idx + 2;
        }
    } else if rest.starts_with(b"GIF87a") || rest.starts_with(b"GIF89a") {
        // GIF 以 0x3B 结束
        if let Some(idx) = rest.iter().position(|&b| b == 0x3B) {
            return start + idx + 1;
        }
    } else if rest.starts_with(b"RIFF") && rest.len() >= 12 && &rest[8..12] == b"WEBP" {
        // WebP：RIFF 头部 4~7 字节为整个文件长度（含 8 字节头）
        let size = rest[4] as usize
            | (rest[5] as usize) << 8
            | (rest[6] as usize) << 16
            | (rest[7] as usize) << 24;
        if size >= 8 && rest.len() >= 8 + size {
            return start + 8 + size;
        }
    }
    data.len()
}

/// 在字节流中查找子串（首个匹配的下标）。
fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 解析图片地址为浏览器可直接显示的地址。
fn resolve_img_src(src: &str) -> String {
    let src = src.trim();
    if src.is_empty() {
        return src.to_string();
    }
    if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:") {
        return src.to_string();
    }
    // 作为本地文件（相对应用目录）。
    if let Ok(data) = std::fs::read(app_join(src)) {
        return to_data_uri(&data, util::mime_type(src));
    }
    // 作为 base64 图片数据。
    if let Ok(dec) = base64::engine::general_purpose::STANDARD.decode(src) {
        if let Some(mime) = image_mime(&dec) {
            return to_data_uri(&dec, mime);
        }
    }
    src.to_string()
}

fn to_data_uri(data: &[u8], mime: &str) -> String {
    format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(data)
    )
}

/// 依据魔数识别图片类型，返回 MIME。
fn image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if data.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if data.starts_with(b"\x00\x00\x01\x00") {
        return Some("image/x-icon");
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

// ===================== 测试 =====================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 所有用例串行执行（共享进程级环境变量 / 运行时任务表 / 全局数据库）。
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn req(type_name: &str, data: serde_json::Value) -> ApiRequest {
        ApiRequest {
            type_name: type_name.to_string(),
            data,
            remote_addr: String::new(),
            headers: HashMap::new(),
        }
    }

    /// 建临时工作目录并注入环境变量；返回目录（用例结束自行清理）。
    fn setup(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nebula_dic_test_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("private/system")).unwrap();
        std::env::set_var("NEBULA_APP_DIR", &dir);
        std::env::set_var("NEBULA_DATA", &dir);
        dir
    }

    /// 定时任务：新增 → 列表（字段名对齐前端）→ 删除。
    #[test]
    fn task_add_list_delete_roundtrip() {
        let _g = ENV_LOCK.lock().unwrap();
        let dir = setup("task");

        let added = add_dic_task(&req(
            "add_dic_task",
            json!({
                "dic_path": "private/a.n",
                "trigger": "main",
                "interval": "h",
                "once": false,
                "run_at_start": false,
                "async": true,
            }),
        ))
        .body;
        assert_eq!(added["status"], "ok");
        let id = added["id"].as_str().unwrap().to_string();

        let list = get_dic_tasks(&req("get_dic_tasks", json!({ "limit": 10, "skip": 0 }))).body;
        assert_eq!(list["total"], 1);
        assert_eq!(list["list"][0]["id"], id);
        assert_eq!(list["list"][0]["dic_path"], "private/a.n");
        assert_eq!(list["list"][0]["interval"], "h");
        assert_eq!(list["list"][0]["async"], true);

        let deled = del_dic_task(&req("del_dic_task", json!({ "id": id }))).body;
        assert_eq!(deled["status"], "ok");
        assert_eq!(
            get_dic_tasks(&req("get_dic_tasks", json!({}))).body["total"],
            0
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 合并配置：[词库调试] / [积木编程] 节真实读写 config.yaml。
    #[test]
    fn config_and_block_roundtrip() {
        let _g = ENV_LOCK.lock().unwrap();
        let dir = setup("cfg");

        let saved = save_dic_config(&req(
            "save_dic_config",
            json!({
                "path": "private/debug.n",
                "trigger": "main",
                "autoFormat": false,
                "g": ["a=1", "b=2"],
            }),
        ))
        .body;
        assert_eq!(saved["status"], "ok");

        let cfg = get_dic_config(&req("get_dic_config", json!({}))).body;
        assert_eq!(cfg["path"], "private/debug.n");
        assert_eq!(cfg["trigger"], "main");
        assert_eq!(cfg["autoFormat"], false);
        assert_eq!(cfg["g"][1], "b=2");

        let sbc = save_block_config(&req(
            "save_block_config",
            json!({ "dic": "private/x.n", "tabs": ["private/x.n", "private/y.n"] }),
        ))
        .body;
        assert_eq!(sbc["status"], "ok");
        let bc = get_block_config(&req("get_block_config", json!({}))).body;
        assert_eq!(bc["dic"], "private/x.n");
        assert_eq!(bc["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(bc["defaultDic"], "private/debug.n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 积木视图：写入全局数据库 → 读取 → 列表 → 逐条 / 全部清理。
    #[test]
    fn block_view_roundtrip() {
        let _g = ENV_LOCK.lock().unwrap();
        let dir = setup("view");

        let view = json!({ "zoom": 1.5, "scroll": [10, 20] });
        let sv = save_block_view(&req(
            "save_block_view",
            json!({ "path": "private/a.n", "view": view }),
        ))
        .body;
        assert_eq!(sv["status"], "ok");

        let gv = get_block_view(&req("get_block_view", json!({ "path": "private/a.n" }))).body;
        assert_eq!(gv["view"]["zoom"], 1.5);

        let lv = list_block_view(&req("list_block_view", json!({}))).body;
        assert_eq!(lv["items"][0]["path"], "private/a.n");
        assert!(lv["items"][0]["size"].as_u64().unwrap() > 0);

        let rv =
            remove_block_view(&req("remove_block_view", json!({ "path": "private/a.n" }))).body;
        assert_eq!(rv["status"], "ok");
        assert_eq!(
            list_block_view(&req("list_block_view", json!({}))).body["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            clear_block_view(&req("clear_block_view", json!({}))).body["status"],
            "ok"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 调试运行变量快照 + 内置文档渲染 / 搜索。
    #[test]
    fn debug_snapshot_and_docs() {
        let _g = ENV_LOCK.lock().unwrap();
        let dir = setup("dbg");

        // 变量快照：最小词库运行后应有输出，且局部变量表 P 非空（引擎注入触发词等）。
        std::fs::create_dir_all(dir.join("private")).unwrap();
        std::fs::write(dir.join("private/t.n"), "\n[f]main\n你好\n").unwrap();
        let r = dic_debug_run(&req(
            "dic_debug_run",
            json!({ "path": "private/t.n", "trigger": "main" }),
        ))
        .body;
        assert_eq!(r["output"].as_str().unwrap().trim(), "你好");
        assert!(r["vars"]["P"].is_object());
        assert!(
            !r["vars"]["P"].as_object().unwrap().is_empty(),
            "P 变量表应非空"
        );
        assert_eq!(r["hit"], true);

        // 文档清单 / 渲染 / 搜索。
        let list = get_dic_doc_list(&req("get_dic_doc_list", json!({}))).body;
        assert!(
            list["list"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false),
            "应能列出内置文档"
        );
        let doc = get_dic_doc(&req("get_dic_doc", json!({}))).body;
        assert!(
            doc["content"].as_str().unwrap().contains('<'),
            "应渲染出 HTML"
        );
        assert!(!doc["title"].as_str().unwrap().is_empty());

        let hits = search_dic_doc(&req("search_dic_doc", json!({ "keyword": "函数" }))).body;
        assert!(
            hits["hits"]
                .as_array()
                .map(|a| !a.is_empty())
                .unwrap_or(false),
            "搜索应有命中"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
