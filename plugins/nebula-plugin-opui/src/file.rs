//! 文件与传输域。
//!
//! 覆盖：
//!   - 文件管理：列出/搜索/读取/图片/写入/新建/删除/上传（含分块）/新建文件夹/重命名/复制/移动；
//!   - SQLite 库浏览：`file_db_*`（经引擎导出的 `sqlite_*` 库级 API 实现）；
//!   - FTP 服务端配置 `get_ftp`/`save_ftp` 见 `crate::ftp`，SFTP 服务端 `get_sftp`/`save_sftp` 见 `crate::sftp`；
//!   - FTP 客户端：`ftp_client_*`（基于 `suppaftp`）。
//!
//! 说明：FTP/SFTP 仅实现服务端（未注册 OPUI API type），本域据此做保留/TODO 处理。

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use suppaftp::FtpStream;

use nebula_engine::{
    sqlite_query, sqlite_tables, sqlite_update_cell, ApiRequest, ApiResponse, PluginContext,
};

use crate::common::{app_dir, arr, err, i, ok, reg, resolve_app_path, s, s_or};

// ===================== 注册 =====================

/// 文件管理 type。
const FILE_TYPES: &[&str] = &[
    "file_list",
    "file_search",
    "file_read",
    "file_image",
    "file_write",
    "file_db_tables",
    "file_db_query",
    "file_db_update_cell",
    "file_create",
    "file_delete",
    "file_upload",
    "file_upload_status",
    "file_upload_chunk",
    "file_upload_merge",
    "file_mkdir",
    "file_rename",
    "file_copy",
    "file_move",
    "file_unlock",
    "file_lock_set",
    "file_lock_remove",
];

/// FTP 客户端 type（本仓按 `suppaftp` 能力补充）。
const FTP_CLIENT_TYPES: &[&str] = &[
    "ftp_client_connect",
    "ftp_client_list",
    "ftp_client_upload",
    "ftp_client_download",
    "ftp_client_delete",
    "ftp_client_rename",
    "ftp_client_mkdir",
];

/// 注册本域的 OPUI API。
pub fn register(ctx: &PluginContext) {
    reg(ctx, FILE_TYPES, handle_file_api);
    reg(ctx, FTP_CLIENT_TYPES, handle_ftp_client_api);
}

// ===================== 文件管理 =====================

fn handle_file_api(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "file_list" => file_list(req),
        "file_search" => file_search(req),
        "file_read" => file_read(req),
        "file_image" => file_image(req),
        "file_write" => file_write(req),
        "file_db_tables" => file_db_tables(req),
        "file_db_query" => file_db_query(req),
        "file_db_update_cell" => file_db_update_cell(req),
        "file_create" => file_create(req),
        "file_delete" => file_delete(req),
        "file_upload" => file_upload(req),
        "file_upload_status" => file_upload_status(req),
        "file_upload_chunk" => file_upload_chunk(req),
        "file_upload_merge" => file_upload_merge(req),
        "file_mkdir" => file_mkdir(req),
        "file_rename" => file_rename(req),
        "file_copy" => file_copy(req),
        "file_move" => file_move(req),
        "file_unlock" => file_unlock(req),
        "file_lock_set" => file_lock_set(req),
        "file_lock_remove" => file_lock_remove(req),
        other => err(format!("未知的文件管理类型: {other}")),
    }
}

/// 目录项（name/path/dir/size/mtime）。
struct Entry {
    name: String,
    path: String,
    dir: bool,
    size: i64,
    mtime: i64,
    /// 是否处于文件锁状态（由后端「文件锁」配置决定）。
    locked: bool,
}

impl Entry {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "path": self.path,
            "dir": self.dir,
            "size": self.size,
            "mtime": self.mtime,
            "locked": self.locked,
        })
    }
}

/// 按当前文件锁配置给目录项打标记。
fn apply_lock_flags(entries: &mut [Entry]) {
    let locked = crate::filelock::locked_paths();
    for e in entries {
        e.locked = locked.contains(&crate::filelock::norm(&e.path));
    }
}

/// 已上锁且本次进程尚未解锁时拒绝访问（错误码 `file_locked` 由前端识别并弹出锁密码框）。
///
/// 目录本身未上锁、但其下存在锁定项时同样拒绝：否则删除 / 重命名 / 移动父目录
/// 就能连同锁定文件一起绕过。
fn guard_locked(path: &str) -> Option<ApiResponse> {
    if crate::filelock::is_locked(path) || crate::filelock::has_locked_under(path) {
        Some(err("file_locked"))
    } else {
        None
    }
}

/// 目录项排序：文件夹在前，文件夹/文件各自按名称忽略大小写升序。
fn sort_entries(v: &mut [Entry]) {
    v.sort_by(|a, b| {
        if a.dir != b.dir {
            b.dir.cmp(&a.dir)
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
}

fn mtime_unix(md: &fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 路径安全校验：仅允许应用目录内的相对路径，拒绝绝对路径与 `..` 越权，
/// 并逐段解析符号链接，确认最终位置仍在应用目录内
/// （防止词库 / 解压产物里的链接把读写带到应用目录之外）。
pub(crate) fn check_file_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    // Windows 盘符绝对路径（如 `C:\...`）
    let mut chars = path.chars();
    if let (Some(a), Some(b)) = (chars.next(), chars.next()) {
        if b == ':' && a.is_ascii_alphabetic() {
            return false;
        }
    }
    if path.contains("..") {
        return false;
    }
    let clean = clean_slash(path);
    if clean.is_empty() || clean == "." || clean == ".." || clean.starts_with("../") {
        return false;
    }
    within_app(&clean)
}

/// 逐段确认路径仍在应用目录内（符号链接按真实位置判断，悬空链接直接拒绝）。
fn within_app(clean: &str) -> bool {
    let app = app_dir();
    let Ok(real_app) = app.canonicalize() else {
        // 应用目录尚不可用时不额外限制，交给实际 IO 报错。
        return true;
    };
    let mut cur = app;
    for seg in clean.split('/') {
        cur.push(seg);
        let Ok(md) = fs::symlink_metadata(&cur) else {
            // 该层级尚不存在：最近的已存在祖先已确认在应用目录内。
            return true;
        };
        if md.file_type().is_symlink() {
            match cur.canonicalize() {
                Ok(real) if real.starts_with(&real_app) => {
                    cur = real;
                }
                // 链接指向应用目录外，或为悬空链接。
                _ => return false,
            }
        }
    }
    true
}

/// 归一化 Slash 路径。
fn clean_slash(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split(|c| c == '/' || c == '\\') {
        match seg {
            "" | "." => {}
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// 拼接展示用相对路径（Slash 形式）。
fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// 应用目录 + 相对路径。
fn full_path(rel: &str) -> PathBuf {
    app_dir().join(rel)
}

/// 解析请求目录：空表示应用目录根，否则校验后拼到应用目录下。
fn resolve_root(dir_path: &str) -> Result<PathBuf, ApiResponse> {
    if dir_path.is_empty() {
        Ok(app_dir())
    } else if !check_file_path(dir_path) {
        Err(err("目录路径不合法"))
    } else {
        Ok(app_dir().join(dir_path))
    }
}

fn file_list(req: &ApiRequest) -> ApiResponse {
    let dir_path = s(req, "path").trim().to_string();
    let root = match resolve_root(&dir_path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let rd = match fs::read_dir(&root) {
        Ok(v) => v,
        Err(e) => return err(format!("读取目录失败: {e}")),
    };
    let mut entries: Vec<Entry> = Vec::new();
    for it in rd.flatten() {
        let name = it.file_name().to_string_lossy().to_string();
        let md = match it.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        entries.push(Entry {
            name: name.clone(),
            path: join_rel(&dir_path, &name),
            dir: md.is_dir(),
            size: md.len() as i64,
            mtime: mtime_unix(&md),
            locked: false,
        });
    }
    sort_entries(&mut entries);
    apply_lock_flags(&mut entries);
    let list: Vec<Value> = entries.iter().map(|e| e.to_json()).collect();
    let root_name = app_dir()
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    ok(json!({ "entries": list, "root": root_name }))
}

fn file_search(req: &ApiRequest) -> ApiResponse {
    let dir_path = s(req, "path").trim().to_string();
    let root = match resolve_root(&dir_path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let kw = s(req, "keyword").trim().to_string();
    let deep = req
        .data
        .get("deep")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let use_regex = req
        .data
        .get("regex")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let compiled = if use_regex && !kw.is_empty() {
        match regex::RegexBuilder::new(&kw).case_insensitive(true).build() {
            Ok(re) => Some(re),
            Err(e) => return err(format!("正则表达式无效: {e}")),
        }
    } else {
        None
    };
    let kw_lower = kw.to_lowercase();
    let match_name = |name: &str| -> bool {
        if kw.is_empty() {
            return true;
        }
        if let Some(re) = &compiled {
            return re.is_match(name);
        }
        name.to_lowercase().contains(&kw_lower)
    };

    let mut entries: Vec<Entry> = Vec::new();
    if deep {
        walk_collect(&root, "", &dir_path, &match_name, &mut entries);
        sort_entries(&mut entries);
    } else {
        let rd = match fs::read_dir(&root) {
            Ok(v) => v,
            Err(e) => return err(format!("读取目录失败: {e}")),
        };
        for it in rd.flatten() {
            let name = it.file_name().to_string_lossy().to_string();
            if !match_name(&name) {
                continue;
            }
            let md = match it.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            entries.push(Entry {
                name: name.clone(),
                path: join_rel(&dir_path, &name),
                dir: md.is_dir(),
                size: md.len() as i64,
                mtime: mtime_unix(&md),
                locked: false,
            });
        }
        sort_entries(&mut entries);
    }
    apply_lock_flags(&mut entries);
    let list: Vec<Value> = entries.iter().map(|e| e.to_json()).collect();
    ok(json!({ "entries": list }))
}

/// 深度搜索：递归收集（跳过根目录，目录项也参与匹配）。
fn walk_collect(
    root: &Path,
    rel_prefix: &str,
    dir_path: &str,
    match_name: &dyn Fn(&str) -> bool,
    out: &mut Vec<Entry>,
) {
    let rd = match fs::read_dir(root) {
        Ok(v) => v,
        Err(_) => return,
    };
    for it in rd.flatten() {
        let name = it.file_name().to_string_lossy().to_string();
        let md = match it.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = md.is_dir();
        let rel = join_rel(rel_prefix, &name);
        if match_name(&name) {
            out.push(Entry {
                name: name.clone(),
                path: join_rel(dir_path, &rel),
                dir: is_dir,
                size: md.len() as i64,
                mtime: mtime_unix(&md),
                locked: false,
            });
        }
        if is_dir {
            walk_collect(&it.path(), &rel, dir_path, match_name, out);
        }
    }
}

/// 面板预览 / 图片接口的单文件读取上限（32 MiB），避免一次读入超大文件打满内存。
const MAX_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;

fn file_read(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let full = full_path(&path);
    if fs::metadata(&full).map(|m| m.len() > MAX_PREVIEW_BYTES).unwrap_or(false) {
        return err("文件过大，无法在面板内预览");
    }
    let data = match fs::read(&full) {
        Ok(d) => d,
        Err(e) => return err(format!("文件读取失败: {e}")),
    };
    let binary = data.contains(&0) || std::str::from_utf8(&data).is_err();
    let mut resp = json!({
        "path": path,
        "size": data.len() as i64,
        "binary": binary,
    });
    if !binary {
        resp["content"] = json!(String::from_utf8_lossy(&data).to_string());
    }
    ok(resp)
}

fn file_image(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let full = full_path(&path);
    if fs::metadata(&full).map(|m| m.len() > MAX_PREVIEW_BYTES).unwrap_or(false) {
        return err("图片过大，无法在面板内预览");
    }
    let data = match fs::read(&full) {
        Ok(d) => d,
        Err(e) => return err(format!("文件读取失败: {e}")),
    };
    let ext = Path::new(&path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    };
    ok(json!({
        "path": path,
        "mime": mime,
        "data": base64::engine::general_purpose::STANDARD.encode(&data),
    }))
}

fn file_write(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let content = s(req, "content");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let full = full_path(&path);
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败: {e}"));
        }
    }
    if let Err(e) = fs::write(&full, content.as_bytes()) {
        return err(format!("文件写入失败: {e}"));
    }
    ok(json!({}))
}

// ---------- SQLite 数据库浏览 ----------

/// 解析数据库路径：先做路径合法性校验，再按前缀分流到数据目录/静态资源目录（`resolve_app_path`）。
fn resolve_db_path(path: &str) -> Result<PathBuf, ApiResponse> {
    if !check_file_path(path) {
        return Err(err("文件路径不合法"));
    }
    if let Some(resp) = guard_locked(path) {
        return Err(resp);
    }
    Ok(resolve_app_path(path))
}

/// 列出数据库中的表/视图及建表语句。
fn file_db_tables(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let full = match resolve_db_path(&path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match sqlite_tables(&full.to_string_lossy()) {
        Ok(tables) => {
            let list: Vec<Value> = tables
                .iter()
                .map(|t| json!({ "name": t.name, "type": t.kind, "sql": t.sql }))
                .collect();
            ok(json!({ "tables": list }))
        }
        Err(e) => err(e.to_string()),
    }
}

/// 执行 SQL：查询返回列/行/可编辑标记，写语句返回影响行数与自增 ID。
fn file_db_query(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let sql = s(req, "sql");
    let full = match resolve_db_path(&path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match sqlite_query(&full.to_string_lossy(), &sql, 0, 0) {
        Ok(q) if q.is_query => ok(json!({
            "columns": q.columns,
            "rows": q.rows,
            "editable": q.editable,
            "table": q.table,
        })),
        Ok(q) => ok(json!({
            "rows_affected": q.rows_affected,
            "last_insert_id": q.last_insert_id,
        })),
        // SQL 执行失败时返回 {"status":"ok","error":...}
        Err(e) => ok(json!({ "error": e.to_string() })),
    }
}

/// 按 rowid 更新单个单元格。
fn file_db_update_cell(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let table = s(req, "table");
    let column = s(req, "column");
    let value = s(req, "value");
    let rowid = i(req, "rowid");
    let full = match resolve_db_path(&path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match sqlite_update_cell(
        &full.to_string_lossy(),
        &table,
        &column,
        &value,
        "rowid",
        rowid,
    ) {
        Ok(n) => ok(json!({ "rows_affected": n })),
        Err(e) => err(e.to_string()),
    }
}

fn file_create(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let content = s(req, "content");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let full = full_path(&path);
    if full.exists() {
        return err("文件已存在");
    }
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败: {e}"));
        }
    }
    if let Err(e) = fs::write(&full, content.as_bytes()) {
        return err(format!("文件创建失败: {e}"));
    }
    ok(json!({}))
}

fn file_delete(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    if let Err(e) = fs::remove_dir_all(full_path(&path)).or_else(|e| {
        // 文件（非目录）时 remove_dir_all 会失败，回退 remove_file
        fs::remove_file(full_path(&path)).map_err(|_| e)
    }) {
        return err(format!("删除失败: {e}"));
    }
    ok(json!({}))
}

/// 单次上传允许的最大字节数（1 GiB）。
const MAX_UPLOAD_BYTES: u64 = 1024 * 1024 * 1024;
/// 分块上传允许的最大分块数。
const MAX_UPLOAD_CHUNKS: i64 = 8192;
/// 单个分块允许的最大字节数（64 MiB）。
const MAX_CHUNK_BYTES: u64 = 64 * 1024 * 1024;
/// 分块上传临时目录前缀。
const UPLOAD_TMP_PREFIX: &str = "nebula_upload_";
/// 残留分块目录的保留时长。
const UPLOAD_TMP_TTL_SECS: u64 = 24 * 3600;

fn file_upload(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let raw = match decode_body(req, "data", MAX_UPLOAD_BYTES) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let full = full_path(&path);
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败: {e}"));
        }
    }
    if let Err(e) = fs::write(&full, &raw) {
        return err(format!("文件写入失败: {e}"));
    }
    ok(json!({}))
}

/// 解析上传内容：优先 base64 的 `data`，其次原始字节数组 `bytes`。
///
/// `limit` 为允许的最大字节数：先按长度粗筛再解码，避免超大请求把内存打满。
fn decode_body(req: &ApiRequest, key: &str, limit: u64) -> Result<Vec<u8>, String> {
    if let Some(bytes) = req.data.get("bytes").and_then(|v| v.as_array()) {
        if bytes.len() as u64 > limit {
            return Err("上传内容超出大小限制".to_string());
        }
        return Ok(bytes
            .iter()
            .filter_map(|x| x.as_u64().map(|n| (n & 0xff) as u8))
            .collect());
    }
    let b64 = s(req, key);
    // base64 编码后长度约为原文的 4/3，先按长度粗筛。
    if b64.len() as u64 / 4 * 3 > limit {
        return Err("上传内容超出大小限制".to_string());
    }
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("文件内容解码失败: {e}"))
}

/// 清理残留的分块上传临时目录（每进程只扫一次）。
fn cleanup_stale_uploads() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let Ok(rd) = fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        let now = std::time::SystemTime::now();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with(UPLOAD_TMP_PREFIX) {
                continue;
            }
            let stale = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| now.duration_since(t).ok())
                .map(|d| d.as_secs() > UPLOAD_TMP_TTL_SECS)
                .unwrap_or(false);
            if stale {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    });
}

fn file_upload_status(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    let mut chunks: Vec<i64> = Vec::new();
    if let Ok(items) = fs::read_dir(upload_tmp_dir(&path)) {
        for e in items.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(rest) = name.strip_prefix("chunk_") {
                if let Ok(idx) = rest.parse::<i64>() {
                    chunks.push(idx);
                }
            }
        }
    }
    chunks.sort_unstable();
    ok(json!({ "chunks": chunks }))
}

fn file_upload_chunk(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    let index = i(req, "index");
    let total = i(req, "total");
    if index < 0 || total <= 0 || index >= total {
        return err("分块参数不合法");
    }
    if total > MAX_UPLOAD_CHUNKS {
        return err("分块总数超出限制");
    }
    let raw = match decode_body(req, "data", MAX_CHUNK_BYTES) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    cleanup_stale_uploads();
    let tmp_dir = upload_tmp_dir(&path);
    if let Err(e) = fs::create_dir_all(&tmp_dir) {
        return err(format!("创建临时目录失败: {e}"));
    }
    let chunk_file = tmp_dir.join(format!("chunk_{index}"));
    if let Err(e) = fs::write(&chunk_file, &raw) {
        return err(format!("分块写入失败: {e}"));
    }
    ok(json!({}))
}

fn file_upload_merge(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let total = i(req, "total");
    if total <= 0 || total > MAX_UPLOAD_CHUNKS {
        return err("分块总数不合法");
    }
    let tmp_dir = upload_tmp_dir(&path);
    let full = full_path(&path);
    if let Some(parent) = full.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return err(format!("创建目录失败: {e}"));
        }
    }
    // 先合并到临时文件，成功后再替换目标：避免失败时把已有目标截断。
    let merged_path = tmp_dir.join("merged");
    let mut out = match fs::File::create(&merged_path) {
        Ok(f) => f,
        Err(e) => return err(format!("创建临时文件失败: {e}")),
    };
    let mut written: u64 = 0;
    for idx in 0..total {
        let chunk_file = tmp_dir.join(format!("chunk_{idx}"));
        let mut f = match fs::File::open(&chunk_file) {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_file(&merged_path);
                return err(format!("分块 {idx} 缺失或读取失败: {e}"));
            }
        };
        match std::io::copy(&mut f, &mut out) {
            Ok(n) => written += n,
            Err(e) => {
                drop(out);
                let _ = fs::remove_file(&merged_path);
                return err(format!("写入临时文件失败: {e}"));
            }
        }
        if written > MAX_UPLOAD_BYTES {
            drop(out);
            let _ = fs::remove_file(&merged_path);
            return err("合并后文件超出大小限制");
        }
    }
    drop(out);
    // 同卷直接改名覆盖；跨卷回退复制（Windows 的临时目录与应用目录可能不同卷）。
    if fs::rename(&merged_path, &full).is_err() {
        if let Err(e) = fs::copy(&merged_path, &full) {
            let _ = fs::remove_file(&merged_path);
            return err(format!("写入目标文件失败: {e}"));
        }
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    ok(json!({}))
}

fn file_mkdir(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("路径不合法");
    }
    let full = full_path(&path);
    if full.exists() {
        return err("已存在同名项");
    }
    if let Err(e) = fs::create_dir_all(&full) {
        return err(format!("创建文件夹失败: {e}"));
    }
    ok(json!({}))
}

fn file_rename(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("路径不合法");
    }
    if let Some(resp) = guard_locked(&path) {
        return resp;
    }
    let new_name = s(req, "newName").trim().to_string();
    if new_name.is_empty() {
        return err("名称不能为空");
    }
    if new_name == "." || new_name == ".." || new_name.contains('/') || new_name.contains('\\') {
        return err("名称不合法");
    }
    let old_full = full_path(&path);
    if !old_full.exists() {
        return err("原文件不存在");
    }
    let new_full = match old_full.parent() {
        Some(p) => p.join(&new_name),
        None => return err("重命名失败: 无法定位父目录"),
    };
    if new_full.exists() {
        return err("已存在同名项");
    }
    if let Err(e) = fs::rename(&old_full, &new_full) {
        return err(format!("重命名失败: {e}"));
    }
    ok(json!({}))
}

/// 解析 `paths` 数组。
fn paths_of(req: &ApiRequest) -> Vec<String> {
    arr(req, "paths")
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect()
}

fn file_copy(req: &ApiRequest) -> ApiResponse {
    let paths = paths_of(req);
    if paths.is_empty() {
        return err("未选择文件");
    }
    for p in &paths {
        if !check_file_path(p) {
            return err("源路径不合法");
        }
        if let Some(resp) = guard_locked(p) {
            return resp;
        }
    }
    let target = s(req, "target");
    if !target.is_empty() && !check_file_path(&target) {
        return err("目标路径不合法");
    }
    let target_dir = full_path(&target);
    if let Err(e) = fs::create_dir_all(&target_dir) {
        return err(format!("创建目标目录失败: {e}"));
    }
    for p in &paths {
        let src = full_path(p);
        let base = Path::new(p)
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        let dst = target_dir.join(&base);
        if dst.exists() {
            return err(format!("目标已存在同名项: {base}"));
        }
        if let Err(e) = copy_path(&src, &dst) {
            return err(format!("复制失败: {e}"));
        }
    }
    ok(json!({}))
}

fn file_move(req: &ApiRequest) -> ApiResponse {
    let paths = paths_of(req);
    if paths.is_empty() {
        return err("未选择文件");
    }
    for p in &paths {
        if !check_file_path(p) {
            return err("源路径不合法");
        }
        if let Some(resp) = guard_locked(p) {
            return resp;
        }
    }
    let target = s(req, "target");
    if !target.is_empty() && !check_file_path(&target) {
        return err("目标路径不合法");
    }
    let target_dir = full_path(&target);
    if let Err(e) = fs::create_dir_all(&target_dir) {
        return err(format!("创建目标目录失败: {e}"));
    }
    for p in &paths {
        let src = full_path(p);
        let base = Path::new(p)
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        let dst = target_dir.join(&base);
        if src == dst {
            continue; // 源就在目标目录，无需移动
        }
        if dst.exists() {
            return err(format!("目标已存在同名项: {base}"));
        }
        if let Err(e) = fs::rename(&src, &dst) {
            return err(format!("移动失败: {e}"));
        }
    }
    ok(json!({}))
}

/// 递归复制文件/目录。
fn copy_path(src: &Path, dst: &Path) -> std::io::Result<()> {
    let md = fs::metadata(src)?;
    if !md.is_dir() {
        fs::copy(src, dst)?;
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        copy_path(&e.path(), &dst.join(e.file_name()))?;
    }
    Ok(())
}

/// 分块上传临时目录（用 sha256 摘要避免冲突）。
fn upload_tmp_dir(path: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(path.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    std::env::temp_dir().join(format!("nebula_upload_{hex}"))
}

// ---------- 文件锁 ----------

/// 解锁：校验锁密码后把该文件标记为本次进程已解锁（连续试错会被临时限流）。
fn file_unlock(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if !crate::filelock::is_locked(&path) {
        return ok(json!({}));
    }
    if crate::filelock::is_throttled(&path) {
        return ApiResponse::error(429, "lock_password_throttled");
    }
    if !crate::filelock::verify(&path, &s(req, "password")) {
        crate::filelock::record_failure(&path);
        return ApiResponse::error(401, "lock_password_invalid");
    }
    crate::filelock::clear_failures(&path);
    crate::filelock::mark_unlocked(&path);
    ok(json!({}))
}

/// 上锁 / 修改锁密码：已锁且本次未解锁时需提供 `old_password`。
fn file_lock_set(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if crate::filelock::is_throttled(&path) {
        return ApiResponse::error(429, "lock_password_throttled");
    }
    if crate::filelock::is_locked(&path)
        && !crate::filelock::verify(&path, &s(req, "old_password"))
    {
        crate::filelock::record_failure(&path);
        return ApiResponse::error(401, "lock_password_invalid");
    }
    crate::filelock::clear_failures(&path);
    if let Err(e) = crate::filelock::set_file_password(&path, &s(req, "password")) {
        return err(e);
    }
    ok(json!({}))
}

/// 取消锁定：已锁且本次未解锁时需提供 `password`。
fn file_lock_remove(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    if !check_file_path(&path) {
        return err("文件路径不合法");
    }
    if crate::filelock::is_throttled(&path) {
        return ApiResponse::error(429, "lock_password_throttled");
    }
    if crate::filelock::is_locked(&path)
        && !crate::filelock::verify(&path, &s(req, "password"))
    {
        crate::filelock::record_failure(&path);
        return ApiResponse::error(401, "lock_password_invalid");
    }
    crate::filelock::clear_failures(&path);
    if let Err(e) = crate::filelock::remove_file_lock(&path) {
        return err(e);
    }
    crate::filelock::mark_locked(&path);
    ok(json!({}))
}

// ===================== FTP 客户端（suppaftp） =====================

fn handle_ftp_client_api(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "ftp_client_connect" => ftp_client_connect(req),
        "ftp_client_list" => ftp_client_list(req),
        "ftp_client_upload" => ftp_client_upload(req),
        "ftp_client_download" => ftp_client_download(req),
        "ftp_client_delete" => ftp_client_delete(req),
        "ftp_client_rename" => ftp_client_rename(req),
        "ftp_client_mkdir" => ftp_client_mkdir(req),
        other => err(format!("未知的 FTP 客户端类型: {other}")),
    }
}

/// 依据请求参数建立并登录 FTP 连接。
fn ftp_open(req: &ApiRequest) -> Result<FtpStream, String> {
    let host = s_or(req, "host", "127.0.0.1");
    let port = {
        let p = i(req, "port");
        if p <= 0 || p > 65535 {
            21
        } else {
            p as u16
        }
    };
    let user = s_or(req, "username", "anonymous");
    let pass = s(req, "password");
    let addr = format!("{host}:{port}");
    let mut ftp = FtpStream::connect(addr).map_err(|e| format!("连接失败: {e}"))?;
    ftp.login(user.as_str(), pass.as_str())
        .map_err(|e| format!("登录失败: {e}"))?;
    Ok(ftp)
}

/// 执行操作后安全退出连接。
fn ftp_finish<R>(mut ftp: FtpStream, res: Result<R, String>) -> Result<R, String> {
    let _ = ftp.quit();
    res
}

fn ftp_client_connect(req: &ApiRequest) -> ApiResponse {
    match ftp_open(req) {
        Ok(mut ftp) => {
            let _ = ftp.quit();
            ok(json!({}))
        }
        Err(e) => err(e),
    }
}

fn ftp_client_list(req: &ApiRequest) -> ApiResponse {
    let path = s(req, "path");
    let path = path.trim().to_string();
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let opt = if path.is_empty() {
        None
    } else {
        Some(path.as_str())
    };
    let res = ftp.list(opt).map_err(|e| format!("列目录失败: {e}"));
    match ftp_finish(ftp, res) {
        Ok(lines) => {
            let entries: Vec<Value> = lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| parse_list_line(l))
                .collect();
            ok(json!({ "entries": entries, "raw": lines }))
        }
        Err(e) => err(e),
    }
}

/// 解析类 Unix `ls -l` 列表行（FTP LIST 输出）。
fn parse_list_line(line: &str) -> Value {
    let is_dir = line.starts_with('d');
    let parts: Vec<&str> = line.split_whitespace().collect();
    let size = parts
        .get(4)
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(0);
    let name = if parts.len() > 8 {
        parts[8..].join(" ")
    } else {
        parts.last().map(|x| x.to_string()).unwrap_or_default()
    };
    json!({ "name": name, "dir": is_dir, "size": size, "raw": line })
}

fn ftp_client_upload(req: &ApiRequest) -> ApiResponse {
    let remote = s(req, "path");
    let remote = remote.trim().to_string();
    if remote.is_empty() {
        return err("远程路径不能为空");
    }
    let data = match decode_body(req, "data", MAX_UPLOAD_BYTES) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let res = {
        let mut cur = Cursor::new(data);
        ftp.put_file(remote.as_str(), &mut cur)
            .map_err(|e| format!("上传失败: {e}"))
    };
    match ftp_finish(ftp, res) {
        Ok(n) => ok(json!({ "size": n, "path": remote })),
        Err(e) => err(e),
    }
}

fn ftp_client_download(req: &ApiRequest) -> ApiResponse {
    let remote = s(req, "path");
    let remote = remote.trim().to_string();
    if remote.is_empty() {
        return err("远程路径不能为空");
    }
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let res = ftp
        .retr_as_buffer(remote.as_str())
        .map_err(|e| format!("下载失败: {e}"));
    match ftp_finish(ftp, res) {
        Ok(cur) => {
            let data = cur.into_inner();
            ok(json!({
                "path": remote,
                "size": data.len() as i64,
                "data": base64::engine::general_purpose::STANDARD.encode(&data),
            }))
        }
        Err(e) => err(e),
    }
}

fn ftp_client_delete(req: &ApiRequest) -> ApiResponse {
    let remote = s(req, "path");
    if remote.trim().is_empty() {
        return err("远程路径不能为空");
    }
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let res = ftp.rm(remote.trim()).map_err(|e| format!("删除失败: {e}"));
    match ftp_finish(ftp, res) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}

fn ftp_client_rename(req: &ApiRequest) -> ApiResponse {
    let from = {
        let v = s(req, "from");
        if v.is_empty() {
            s(req, "path")
        } else {
            v
        }
    };
    let to = {
        let v = s(req, "to");
        if v.is_empty() {
            s(req, "newPath")
        } else {
            v
        }
    };
    if from.trim().is_empty() || to.trim().is_empty() {
        return err("重命名参数不合法");
    }
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let res = ftp
        .rename(from.trim(), to.trim())
        .map_err(|e| format!("重命名失败: {e}"));
    match ftp_finish(ftp, res) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}

fn ftp_client_mkdir(req: &ApiRequest) -> ApiResponse {
    let remote = s(req, "path");
    if remote.trim().is_empty() {
        return err("远程路径不能为空");
    }
    let mut ftp = match ftp_open(req) {
        Ok(f) => f,
        Err(e) => return err(e),
    };
    let res = ftp
        .mkdir(remote.trim())
        .map_err(|e| format!("新建目录失败: {e}"));
    match ftp_finish(ftp, res) {
        Ok(_) => ok(json!({})),
        Err(e) => err(e),
    }
}
