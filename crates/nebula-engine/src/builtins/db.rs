//! 数据库类内置函数：sqlite / mysql / 经济系统。
//!
//! 句柄方案：`打开sqlite` / `创建mysql` 返回 `Value::Int(id)`，句柄由进程级注册表
//! `OnceLock<Mutex<HashMap<i64, Handle>>>` 维护；`关闭数据库 <id>` 释放对应句柄。
//!
//! 说明：
//! - sqlite key-value 表结构：`fs_files(key TEXT PRIMARY KEY, data BLOB, updated_at INTEGER)`。
//! - 经济系统 money 表：`money(type TEXT, account TEXT, balance INTEGER, PRIMARY KEY(type,account))`。
//! - 账号数据库目录以「词库目录/database」近似（进程内无账号布局概念）。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use mysql::prelude::Queryable;
use mysql::{Params, Value as MysqlValue};
use regex::Regex;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection};

use super::{err, reg};
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::util::any_to_string;
use crate::value::{Val, Value};

// ===================== 句柄注册表 =====================

/// 数据库句柄：sqlite 连接或 mysql 连接（含默认库名）。
enum Handle {
    Sqlite(Connection),
    Mysql(MysqlState),
}

/// MySQL 连接状态：连接 + 当前默认库名（`切换数据库`/`执行 库名 SQL` 会更新）。
struct MysqlState {
    conn: mysql::Conn,
    db_name: String,
}

/// 对象实例中保存句柄 id 的类变量键（`打开sqlite`/`创建mysql` 返回的对象携带）。
const DB_HANDLE_KEY: &str = "_db_句柄_";

/// 从参数值解析数据库句柄 id：整数句柄（旧式）或 `打开sqlite`/`创建mysql` 返回的对象。
fn db_handle_id(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) if *i > 0 => Some(*i),
        Value::Class(c) => {
            let id = c.local_value.get_int(DB_HANDLE_KEY);
            if id > 0 {
                Some(id)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 在 sqlite 句柄上执行闭包（未找到句柄时报「未打开数据库」）。
fn with_sqlite<T>(id: i64, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let g = handles().lock().unwrap();
    match g.get(&id) {
        Some(Handle::Sqlite(c)) => f(c),
        _ => Err(err("未打开数据库")),
    }
}

/// 在 mysql 句柄上执行闭包（未找到句柄时报「未找到MySQL连接」）。
fn with_mysql<T>(id: i64, f: impl FnOnce(&mut MysqlState) -> Result<T>) -> Result<T> {
    let mut g = handles().lock().unwrap();
    match g.get_mut(&id) {
        Some(Handle::Mysql(st)) => f(st),
        _ => Err(err("未找到MySQL连接")),
    }
}

fn handles() -> &'static Mutex<HashMap<i64, Handle>> {
    static H: OnceLock<Mutex<HashMap<i64, Handle>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle_id() -> i64 {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

fn store_handle(h: Handle) -> i64 {
    let id = next_handle_id();
    handles().lock().unwrap().insert(id, h);
    id
}

fn close_handle(id: i64) -> bool {
    handles().lock().unwrap().remove(&id).is_some()
}

// ===================== 通用工具 =====================

const FS_TABLE: &str = "fs_files";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 当前词库路径（`_词库路径_` 为原始键，须用 `get_raw` 读取）。
fn dic_path_of(d: &DicInputs) -> String {
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    }
}

/// 词库根目录：取 `_词库路径_` 的父目录，缺失时用当前工作目录。
fn dic_root_dir(d: &DicInputs) -> PathBuf {
    let p = dic_path_of(d);
    if !p.is_empty() {
        if let Some(parent) = Path::new(&p).parent() {
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 账号数据库目录：词库位于账号目录内时取 `<账号>/<账号数据库目录>`（由宿主的账号布局下发），
/// 否则退化为 `<词库根>/database`。
fn database_dir(d: &DicInputs) -> PathBuf {
    let dic_path = dic_path_of(d);
    if let Some(account) = crate::layout::account_root_of(&dic_path) {
        return Path::new(&account).join(crate::layout::account_layout().database_dir);
    }
    dic_root_dir(d).join("database")
}

fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let conn = Connection::open(path)?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    Ok(conn)
}

fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    Ok(conn)
}

/// 解析「读sqlite / 写sqlite」的相对数据库路径（限定在账号数据库目录内，拒绝绝对路径与 `..`）。
fn resolve_sqlite_path(d: &DicInputs, raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return Err(err("数据库名不能为空"));
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return Err(err(format!("只允许相对路径（不支持绝对路径）：{}", raw)));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(err(format!("路径越界（超出数据库目录）：{}", raw)));
    }
    let base = database_dir(d);
    std::fs::create_dir_all(&base)
        .map_err(|_| err(format!("数据库目录不可用，拒绝访问：{}", raw)))?;
    Ok(base.join(raw))
}

/// 打开当前词库的账号数据库（`data.db`）；`db_*` / 经济系统共用。
fn open_dic_db(d: &DicInputs) -> Result<Connection> {
    let base = database_dir(d);
    std::fs::create_dir_all(&base).map_err(|e| err(format!("数据库初始化失败: {}", e)))?;
    open_sqlite(&base.join("data.db")).map_err(|e| err(format!("数据库初始化失败: {}", e)))
}

// ===================== sqlite 基础操作 =====================

fn ensure_fs_table(conn: &Connection, table: &str) -> rusqlite::Result<()> {
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)",
        table
    );
    conn.execute(&sql, [])?;
    Ok(())
}

fn ensure_money_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS \"money\" (type TEXT NOT NULL, account TEXT NOT NULL, balance INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (type, account))",
        [],
    )?;
    Ok(())
}

fn fs_upsert(conn: &Connection, table: &str, key: &str, data: &str) -> rusqlite::Result<()> {
    let sql = format!(
        "INSERT INTO \"{}\" (key, data, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
        table
    );
    conn.execute(
        &sql,
        params_from_iter([
            SqlValue::Text(key.to_string()),
            SqlValue::Text(data.to_string()),
            SqlValue::Integer(now_secs()),
        ]),
    )?;
    Ok(())
}

fn fs_read(conn: &Connection, table: &str, key: &str) -> Option<String> {
    let sql = format!("SELECT data FROM \"{}\" WHERE key=?1", table);
    conn.query_row(
        &sql,
        params_from_iter([SqlValue::Text(key.to_string())]),
        |row| Ok(cell_to_string(row.get_ref(0)?)),
    )
    .ok()
}

fn fs_keys(conn: &Connection, table: &str) -> Vec<String> {
    let sql = format!("SELECT key FROM \"{}\"", table);
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(v) = row.get_ref(0) {
                    out.push(cell_to_string(v));
                }
            }
        }
    }
    out
}

fn cell_to_string(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => crate::util::fmt_float(f),
        ValueRef::Text(b) | ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    }
}

/// `namespace/key` 组合。
fn join_key(namespace: &str, key: &str) -> String {
    if namespace.is_empty() {
        key.to_string()
    } else {
        format!("{}/{}", namespace, key)
    }
}

fn str_list_json(items: Vec<String>) -> Value {
    Value::Str(any_to_string(&Value::list(
        items.into_iter().map(Value::Str).collect(),
    )))
}

// ===================== 经济系统（money 表） =====================

fn money_balance(conn: &Connection, typ: &str, account: &str) -> i64 {
    conn.query_row(
        "SELECT balance FROM \"money\" WHERE type=?1 AND account=?2",
        params_from_iter([
            SqlValue::Text(typ.to_string()),
            SqlValue::Text(account.to_string()),
        ]),
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

fn db_money_add(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    let account = d.inputs.string(2);
    let amount = d.inputs.int(3);
    if typ.is_empty() || account.is_empty() {
        return Err(err("类型和账号不能为空"));
    }
    conn.execute(
        "INSERT INTO \"money\" (type, account, balance) VALUES (?1, ?2, ?3) ON CONFLICT(type, account) DO UPDATE SET balance = balance + excluded.balance",
        params_from_iter([
            SqlValue::Text(typ.clone()),
            SqlValue::Text(account.clone()),
            SqlValue::Integer(amount),
        ]),
    )
    .map_err(|e| err(e.to_string()))?;
    Ok(Value::Str(money_balance(&conn, &typ, &account).to_string()))
}

fn db_money_sub(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    let account = d.inputs.string(2);
    let amount = d.inputs.int(3);
    if typ.is_empty() || account.is_empty() {
        return Err(err("类型和账号不能为空"));
    }
    conn.execute(
        "INSERT INTO \"money\" (type, account, balance) VALUES (?1, ?2, ?3) ON CONFLICT(type, account) DO UPDATE SET balance = balance - excluded.balance",
        params_from_iter([
            SqlValue::Text(typ.clone()),
            SqlValue::Text(account.clone()),
            SqlValue::Integer(amount),
        ]),
    )
    .map_err(|e| err(e.to_string()))?;
    Ok(Value::Str(money_balance(&conn, &typ, &account).to_string()))
}

fn db_money_set(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    let account = d.inputs.string(2);
    let balance = d.inputs.int(3);
    if typ.is_empty() || account.is_empty() {
        return Err(err("类型和账号不能为空"));
    }
    conn.execute(
        "INSERT INTO \"money\" (type, account, balance) VALUES (?1, ?2, ?3) ON CONFLICT(type, account) DO UPDATE SET balance = excluded.balance",
        params_from_iter([
            SqlValue::Text(typ.clone()),
            SqlValue::Text(account.clone()),
            SqlValue::Integer(balance),
        ]),
    )
    .map_err(|e| err(e.to_string()))?;
    Ok(Value::Str(money_balance(&conn, &typ, &account).to_string()))
}

fn db_money_query(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    if typ.is_empty() {
        return Err(err("类型不能为空"));
    }
    let account = d.inputs.string(2);
    if account.is_empty() {
        let mut m: IndexMap<String, Value> = IndexMap::new();
        let mut stmt = conn
            .prepare("SELECT account, balance FROM \"money\" WHERE type=?1 ORDER BY account ASC")
            .map_err(|e| err(e.to_string()))?;
        let rows = stmt
            .query_map(params_from_iter([SqlValue::Text(typ)]), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| err(e.to_string()))?;
        for r in rows.flatten() {
            m.insert(r.0, Value::Int(r.1));
        }
        return Ok(Value::Str(any_to_string(&Value::map(m))));
    }

    let balance = money_balance(&conn, &typ, &account);
    let rank: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM \"money\" WHERE type=?1 AND (balance > ?2 OR (balance = ?2 AND account < ?3))",
            params_from_iter([
                SqlValue::Text(typ),
                SqlValue::Integer(balance),
                SqlValue::Text(account),
            ]),
            |row| row.get(0),
        )
        .unwrap_or(0);
    let mut m: IndexMap<String, Value> = IndexMap::new();
    m.insert("余额".to_string(), Value::Int(balance));
    m.insert("排名".to_string(), Value::Int(rank + 1));
    Ok(Value::Str(any_to_string(&Value::map(m))))
}

fn db_money_rank(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    if typ.is_empty() {
        return Err(err("类型不能为空"));
    }
    let all = d.inputs.len() < 2;
    let mut page = d.inputs.int(2);
    if page < 1 {
        page = 1;
    }
    let mut count = d.inputs.int(3);
    if count < 1 {
        count = 10;
    }

    let mut rank: i64 = 1;
    let (sql, params) = if all {
        (
            "SELECT account, balance FROM \"money\" WHERE type=?1 ORDER BY balance DESC, account ASC"
                .to_string(),
            vec![SqlValue::Text(typ)],
        )
    } else {
        let offset = (page - 1) * count;
        rank = offset + 1;
        (
            "SELECT account, balance FROM \"money\" WHERE type=?1 ORDER BY balance DESC, account ASC LIMIT ?2 OFFSET ?3"
                .to_string(),
            vec![
                SqlValue::Text(typ),
                SqlValue::Integer(count),
                SqlValue::Integer(offset),
            ],
        )
    };

    let mut stmt = conn.prepare(&sql).map_err(|e| err(e.to_string()))?;
    let rows = stmt
        .query_map(params_from_iter(params), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|e| err(e.to_string()))?;

    let mut list: Vec<Value> = Vec::new();
    for r in rows.flatten() {
        let mut m: IndexMap<String, Value> = IndexMap::new();
        m.insert("余额".to_string(), Value::Int(r.1));
        m.insert("排名".to_string(), Value::Int(rank));
        m.insert("账号".to_string(), Value::Str(r.0));
        list.push(Value::map(m));
        rank += 1;
    }
    Ok(Value::Str(any_to_string(&Value::list(list))))
}

fn db_money_clear(d: &mut DicInputs) -> Result<Value> {
    let conn = open_dic_db(d)?;
    ensure_money_table(&conn).map_err(|e| err(e.to_string()))?;
    let typ = d.inputs.string(1);
    if typ.is_empty() {
        conn.execute("DELETE FROM \"money\"", [])
            .map_err(|e| err(e.to_string()))?;
    } else {
        conn.execute(
            "DELETE FROM \"money\" WHERE type=?1",
            params_from_iter([SqlValue::Text(typ)]),
        )
        .map_err(|e| err(e.to_string()))?;
    }
    Ok(Value::Str(String::new()))
}

// ===================== 全局库 key-value =====================
//
// `$db_写/读/删除$` 与 `db_删除文件/删除文件夹` 统一走进程级「全局数据库」
// （`<数据目录>/database/data.db` 的 `fs_files` 表，见 `crate::globaldb`），
// 支持跨词库共享、跨进程重启保持；不再使用本模块的私有连接。

fn db_delete_fs(d: &mut DicInputs) -> Result<Value> {
    crate::globaldb::delete(&d.inputs.string(1)).map_err(|e| err(e))?;
    Ok(Value::Str(String::new()))
}

// ===================== 库级 SQLite API（供控制面板「数据库浏览」使用） =====================
//
// `file_db_*` 处理逻辑：
//   - `sqlite_tables`：列出表/视图及建表语句；
//   - `sqlite_query`：查询语句返回列+行（单表 SELECT 且为 rowid 表时自动补 `_nbid` 便于内联编辑），
//     写语句返回影响行数与自增 ID；
//   - `sqlite_update_cell`：按 rowid（可配置主键列）参数化更新单元格。

/// 表/视图信息（`name`/`type`/`sql` 字段）。
#[derive(Debug, Clone)]
pub struct SqliteTable {
    /// 表/视图名
    pub name: String,
    /// 类型：`table` 或 `view`（序列化为 JSON 的 `type` 字段）
    pub kind: String,
    /// 建表/建视图语句，可能为空
    pub sql: String,
}

/// SQL 执行结果。
#[derive(Debug, Clone)]
pub struct SqliteQuery {
    /// 是否为查询语句（SELECT/WITH/PRAGMA/EXPLAIN/VALUES/RETURNING）；false 表示写语句
    pub is_query: bool,
    /// 查询列名（写语句为空）
    pub columns: Vec<String>,
    /// 查询行数据（单元格为 JSON 值，NULL → `null`）
    pub rows: Vec<Vec<serde_json::Value>>,
    /// 是否可内联编辑（单表 SELECT 且为 rowid 表）
    pub editable: bool,
    /// 可编辑时的表名，否则为空
    pub table: String,
    /// 写语句影响行数（查询时为 0）
    pub rows_affected: i64,
    /// 写语句最后插入 rowid（查询时为 0）
    pub last_insert_id: i64,
}

/// 打开 SQLite 连接（不创建父目录；设置 5s busy_timeout）。
fn open_conn(path: &str) -> Result<Connection> {
    let conn = Connection::open(path).map_err(|e| err(format!("数据库打开失败: {}", e)))?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    Ok(conn)
}

/// 判断字节是否为 SQL 标识符字符（字母/数字/下划线）。
fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// 合法标识符（表名/列名）：非空、长度 ≤128、仅字母数字下划线。
fn is_simple_ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(is_ident_byte)
}

/// 去掉 SQL 开头的注释与空白。
fn strip_leading_sql_comments(s: &str) -> String {
    let mut cur = s.trim();
    loop {
        if let Some(rest) = cur.strip_prefix("--") {
            match rest.find('\n') {
                Some(i) => {
                    cur = rest[i + 1..].trim();
                    continue;
                }
                None => return String::new(),
            }
        }
        if let Some(rest) = cur.strip_prefix("/*") {
            match rest.find("*/") {
                Some(i) => {
                    cur = rest[i + 2..].trim();
                    continue;
                }
                None => return String::new(),
            }
        }
        return cur.to_string();
    }
}

/// 聚合函数正则（要求函数名前为标识符边界，且大小写不敏感）。
fn agg_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(^|[^A-Za-z0-9_])(COUNT|SUM|AVG|MIN|MAX|TOTAL|GROUP_CONCAT)\s*\(").unwrap()
    })
}

/// 在跳过字符串/引号标识符/方括号标识符/注释与括号嵌套的前提下，定位首个最外层关键词，
/// 返回其字节偏移。
fn find_top_level_keyword(s: &str, kw: &str) -> Option<usize> {
    let b = s.as_bytes();
    let kwb = kw.as_bytes();
    let n = b.len();
    let mut depth: i32 = 0;
    let mut i = 0usize;
    while i < n {
        match b[i] {
            b'\'' | b'"' | b'`' => {
                let q = b[i];
                i += 1;
                while i < n {
                    if b[i] == q {
                        if q == b'\'' && i + 1 < n && b[i + 1] == b'\'' {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'[' => {
                if let Some(j) = s[i + 1..].find(']') {
                    i += j + 2;
                } else {
                    i += 1;
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            b'-' => {
                if i + 1 < n && b[i + 1] == b'-' {
                    while i < n && b[i] != b'\n' {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
            b'/' => {
                if i + 1 < n && b[i + 1] == b'*' {
                    i += 2;
                    while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                        i += 1;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => {
                if depth == 0 && i + kwb.len() <= n {
                    let before_ok = i == 0 || !is_ident_byte(b[i - 1]);
                    let after_ok = i + kwb.len() >= n || !is_ident_byte(b[i + kwb.len()]);
                    if before_ok && after_ok && b[i..i + kwb.len()].eq_ignore_ascii_case(kwb) {
                        return Some(i);
                    }
                }
                i += 1;
            }
        }
    }
    None
}

/// 提取字符串开头的第一个标识符（支持裸标识符及引号/反引号/方括号包裹）。
fn extract_leading_ident(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let b = s.as_bytes();
    match b[0] {
        b'"' | b'`' => {
            let q = b[0];
            let mut i = 1usize;
            while i < b.len() {
                if b[i] == q {
                    if i + 1 < b.len() && b[i + 1] == q {
                        i += 1;
                        continue;
                    }
                    return s[1..i].to_string();
                }
                i += 1;
            }
            String::new()
        }
        b'[' => match s[1..].find(']') {
            Some(j) => s[1..1 + j].to_string(),
            None => String::new(),
        },
        _ => {
            let mut i = 0usize;
            while i < b.len() && is_ident_byte(b[i]) {
                i += 1;
            }
            s[..i].to_string()
        }
    }
}

/// 判断 SQL 是否为可安全附加 rowid 的「单表 SELECT」，返回表名。
fn detect_editable_table(sql: &str) -> Option<String> {
    let s = strip_leading_sql_comments(sql);
    let upper = s.to_ascii_uppercase();
    if !upper.starts_with("SELECT") {
        return None;
    }
    if agg_re().is_match(&upper)
        || upper.contains(" JOIN ")
        || upper.contains(" GROUP BY")
        || upper.contains(" HAVING")
        || upper.contains(" UNION ")
        || upper.contains(" DISTINCT")
    {
        return None;
    }
    let from = find_top_level_keyword(&s, "FROM")?;
    let table = extract_leading_ident(&s[from + "FROM".len()..]);
    if table.is_empty() || !is_simple_ident(&table) {
        return None;
    }
    Some(table)
}

/// 在 SELECT（及可选 DISTINCT/ALL 修饰符）之后插入 `rowid AS "_nbid"` 别名列。
fn prepend_rowid(sql: &str) -> String {
    let from = match find_top_level_keyword(sql, "FROM") {
        Some(i) => i,
        None => return sql.to_string(),
    };
    let head = sql[..from].trim();
    let tail = format!(" {}", sql[from..].trim());
    let hb = head.as_bytes();
    let mut pos = "SELECT".len();
    if pos > hb.len() {
        return sql.to_string();
    }
    let rest_raw = &head[pos..];
    let rest = rest_raw.trim_start_matches(|c| c == ' ' || c == '\t');
    pos += rest_raw.len() - rest.len();
    let up = rest.to_ascii_uppercase();
    let rb = rest.as_bytes();
    for kw in ["DISTINCT", "ALL"] {
        if up.starts_with(kw) && (rest.len() == kw.len() || !is_ident_byte(rb[kw.len()])) {
            pos += kw.len();
            break;
        }
    }
    format!(
        "{} rowid AS \"_nbid\",{}{}",
        &head[..pos],
        &head[pos..],
        tail
    )
}

/// 判断给定表名是否为可编辑的 rowid 表（排除视图与 WITHOUT ROWID 表）。
fn is_rowid_table(conn: &Connection, name: &str) -> bool {
    let r = conn.query_row(
        "SELECT type, sql FROM sqlite_master WHERE name = ?1",
        params_from_iter([SqlValue::Text(name.to_string())]),
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
    );
    match r {
        Ok((typ, ddl)) => {
            typ == "table"
                && ddl
                    .map(|d| !d.to_lowercase().contains("without rowid"))
                    .unwrap_or(true)
        }
        Err(_) => false,
    }
}

/// 将 SQLite 扫描值转为可 JSON 序列化的展示值（BLOB 可打印按文本，否则转 hex）。
fn cell_to_json(v: ValueRef<'_>) -> serde_json::Value {
    match v {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(i) => serde_json::Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        ValueRef::Text(b) => serde_json::Value::String(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Blob(b) => match std::str::from_utf8(b) {
            Ok(s) => serde_json::Value::String(s.to_string()),
            Err(_) => serde_json::Value::String(format!("0x{}", hex_encode(b))),
        },
    }
}

fn hex_encode(b: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        let _ = write!(s, "{:02x}", x);
    }
    s
}

/// 执行查询并收集列名与行（最多 `max_rows` 行）。
fn run_query(
    conn: &Connection,
    sql: &str,
    max_rows: usize,
) -> rusqlite::Result<(Vec<String>, Vec<Vec<serde_json::Value>>)> {
    let mut stmt = conn.prepare(sql)?;
    let columns: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let col_count = columns.len();
    let mut rows = stmt.query([])?;
    let mut out: Vec<Vec<serde_json::Value>> = Vec::new();
    while let Some(row) = rows.next()? {
        if out.len() >= max_rows {
            break;
        }
        let mut r = Vec::with_capacity(col_count);
        for i in 0..col_count {
            r.push(cell_to_json(row.get_ref(i)?));
        }
        out.push(r);
    }
    Ok((columns, out))
}

/// 列出 SQLite 数据库中的表/视图。
pub fn sqlite_tables(path: &str) -> Result<Vec<SqliteTable>> {
    let conn = open_conn(path)?;
    let mut stmt = conn
        .prepare(
            "SELECT name, type, sql FROM sqlite_master \
             WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|e| err(format!("数据库读取失败: {}", e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SqliteTable {
                name: row.get::<_, String>(0)?,
                kind: row.get::<_, String>(1)?,
                sql: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
            })
        })
        .map_err(|e| err(format!("数据库读取失败: {}", e)))?;
    let mut out = Vec::new();
    for t in rows.flatten() {
        out.push(t);
    }
    Ok(out)
}

/// 对 SQLite 数据库执行 SQL：
/// `limit <= 0` 时默认取 1000 行，`offset < 0` 视为 0；`offset`/`limit` 用于行级分页
/// （前端 SQL 内嵌 LIMIT/OFFSET，故插件通常传 `0, 0`）。
pub fn sqlite_query(path: &str, sql: &str, limit: i64, offset: i64) -> Result<SqliteQuery> {
    let conn = open_conn(path)?;
    let trimmed = strip_leading_sql_comments(sql).to_ascii_uppercase();
    let is_query = trimmed.starts_with("SELECT")
        || trimmed.starts_with("WITH")
        || trimmed.starts_with("PRAGMA")
        || trimmed.starts_with("EXPLAIN")
        || trimmed.starts_with("VALUES")
        || trimmed.contains(" RETURNING ");

    if !is_query {
        let affected = conn.execute(sql, []).map_err(|e| err(e.to_string()))?;
        return Ok(SqliteQuery {
            is_query: false,
            columns: Vec::new(),
            rows: Vec::new(),
            editable: false,
            table: String::new(),
            rows_affected: affected as i64,
            last_insert_id: conn.last_insert_rowid(),
        });
    }

    let off = offset.max(0) as usize;
    let cap = if limit <= 0 { 1000 } else { limit as usize };
    let hard = off + cap;

    // 单表 SELECT 且为 rowid 表时自动前置 rowid，使结果支持内联编辑
    let mut editable = false;
    let mut table = String::new();
    let mut exec_sql = sql.to_string();
    if let Some(t) = detect_editable_table(sql) {
        if is_rowid_table(&conn, &t) {
            exec_sql = prepend_rowid(sql);
            editable = true;
            table = t;
        }
    }

    let (columns, mut rows) = match run_query(&conn, &exec_sql, hard) {
        Ok(v) => v,
        // 改写后的查询失败则回退原始查询（只读）
        Err(_) if exec_sql != sql => {
            editable = false;
            table.clear();
            run_query(&conn, sql, hard).map_err(|e| err(e.to_string()))?
        }
        Err(e) => return Err(err(e.to_string())),
    };
    if off > 0 {
        rows = if rows.len() > off {
            rows.split_off(off)
        } else {
            Vec::new()
        };
    }

    Ok(SqliteQuery {
        is_query: true,
        columns,
        rows,
        editable,
        table,
        rows_affected: 0,
        last_insert_id: 0,
    })
}

/// 更新单个单元格：通过 `pk_column`（默认 `rowid`）参数化定位行。
/// 空字符串按 NULL 绑定；表名/列名/主键列名走 `is_simple_ident` 校验后再内联（避免注入）。
pub fn sqlite_update_cell(
    path: &str,
    table: &str,
    column: &str,
    value: &str,
    pk_column: &str,
    pk_value: i64,
) -> Result<usize> {
    if !is_simple_ident(table) || !is_simple_ident(column) || !is_simple_ident(pk_column) {
        return Err(err("参数不合法"));
    }
    let conn = open_conn(path)?;
    let sql = format!(
        "UPDATE \"{}\" SET \"{}\" = ?1 WHERE \"{}\" = ?2",
        table, column, pk_column
    );
    let bind = if value.is_empty() {
        SqlValue::Null
    } else {
        SqlValue::Text(value.to_string())
    };
    conn.execute(&sql, params_from_iter([bind, SqlValue::Integer(pk_value)]))
        .map_err(|e| err(e.to_string()))
}

// ===================== 对象方法（mysql / sqlite） =====================
//
// `打开sqlite` / `创建mysql` 返回面对象（Class），方法含
// sqlite：写 / 读 / 执行 / 删除文件 / 删除文件夹 / 关闭；
// mysql：PING / 执行 / 切换数据库 / 写 / 读 / 删除文件 / 删除文件夹 / 关闭。
// 方法入参从索引 1 起（索引 0 为方法名，Rust 侧不注入接收者）。

/// 表名规则：`^[a-zA-Z0-9_]{1,32}$`。
fn normalize_table_name(name: &str) -> Result<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_]{1,32}$").unwrap());
    if re.is_match(name) {
        Ok(name.to_string())
    } else {
        Err(err(format!("非法表名：{}", name)))
    }
}

/// 结果 JSON（error / last_insert_id / rows_affected / data）。
fn sql_res_json(
    error: &str,
    last_insert_id: i64,
    rows_affected: i64,
    data: Option<Vec<serde_json::Value>>,
) -> String {
    let data = match data {
        Some(v) => serde_json::Value::Array(v),
        None => serde_json::Value::Null,
    };
    serde_json::json!({
        "error": error,
        "last_insert_id": last_insert_id,
        "rows_affected": rows_affected,
        "data": data,
    })
    .to_string()
}

/// 索引 `start` 起的入参 → sqlite 绑定值（文本）。
fn sqlite_params(d: &DicInputs, start: usize) -> Vec<SqlValue> {
    let mut out = Vec::new();
    for i in start..=d.inputs.len() {
        out.push(SqlValue::Text(any_to_string(&d.inputs.get_cloned(i))));
    }
    out
}

/// 索引 `start` 起的入参 → mysql 绑定值（文本）。
fn mysql_params(d: &DicInputs, start: usize) -> Vec<MysqlValue> {
    let mut out = Vec::new();
    for i in start..=d.inputs.len() {
        out.push(MysqlValue::from(any_to_string(&d.inputs.get_cloned(i))));
    }
    out
}

/// mysql 值 → 单行文本（列表/键名用）。
fn mysql_value_text(v: &MysqlValue) -> String {
    match v {
        MysqlValue::NULL => String::new(),
        MysqlValue::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        MysqlValue::Int(i) => i.to_string(),
        MysqlValue::UInt(u) => u.to_string(),
        MysqlValue::Float(f) => crate::util::fmt_float(*f as f64),
        MysqlValue::Double(f) => crate::util::fmt_float(*f),
        MysqlValue::Date(..) | MysqlValue::Time(..) => format!("{:?}", v),
    }
}

/// mysql 值 → JSON（`执行`/查询结果行用）。
fn mysql_value_json(v: &MysqlValue) -> serde_json::Value {
    match v {
        MysqlValue::NULL => serde_json::Value::Null,
        MysqlValue::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => serde_json::Value::String(s.to_string()),
            Err(_) => serde_json::Value::String(String::from_utf8_lossy(b).into_owned()),
        },
        MysqlValue::Int(i) => serde_json::json!(i),
        MysqlValue::UInt(u) => serde_json::json!(u),
        MysqlValue::Float(f) => serde_json::json!(*f as f64),
        MysqlValue::Double(f) => serde_json::json!(f),
        MysqlValue::Date(..) | MysqlValue::Time(..) => {
            serde_json::Value::String(mysql_value_text(v))
        }
    }
}

/// 确保 MySQL 表存在。
fn ensure_mysql_table(conn: &mut mysql::Conn, table: &str) -> Result<()> {
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS `{}` (`key` VARCHAR(255) PRIMARY KEY, `data` LONGTEXT NOT NULL, `updated_at` BIGINT NOT NULL) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
        table
    );
    conn.query_drop(&sql).map_err(|e| err(e.to_string()))
}

// ---------- sqlite 对象方法 ----------

fn sqlite_method_write(d: &mut DicInputs, id: i64) -> Result<Value> {
    let raw_table = d.inputs.string(1);
    let key = d.inputs.string(2);
    let data = d.inputs.string(3);
    if key.is_empty() {
        return Err(err("文件名不能为空"));
    }
    let table = normalize_table_name(&raw_table)?;
    with_sqlite(id, |conn| {
        ensure_fs_table(conn, &table).map_err(|e| err(e.to_string()))?;
        fs_upsert(conn, &table, &key, &data).map_err(|e| err(e.to_string()))
    })?;
    Ok(Value::Str(String::new()))
}

fn sqlite_method_read(d: &mut DicInputs, id: i64) -> Result<Value> {
    // 用户参数个数（`inputs.len()` 不含索引 0 的方法名）。
    let n = d.inputs.len();
    let raw_table = d.inputs.string(1);
    let key = d.inputs.string(2);
    let default = d.inputs.string(3);
    with_sqlite(id, |conn| {
        // 无参数：列出所有表单
        if n == 0 {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
                .map_err(|e| err(e.to_string()))?;
            let names: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| err(e.to_string()))?
                .filter_map(|r| r.ok())
                .collect();
            return Ok(str_list_json(names));
        }
        // 仅表单名：列出全部键
        if n == 1 {
            let Ok(table) = normalize_table_name(&raw_table) else {
                return Ok(str_list_json(Vec::new()));
            };
            return Ok(str_list_json(fs_keys(conn, &table)));
        }
        // 表单 键 [默认值]
        let Ok(table) = normalize_table_name(&raw_table) else {
            return Ok(Value::Str(default));
        };
        match fs_read(conn, &table, &key) {
            Some(v) => Ok(Value::Str(v)),
            None => Ok(Value::Str(default)),
        }
    })
}

fn sqlite_method_exec(d: &mut DicInputs, id: i64) -> Result<Value> {
    let sqlr = d.inputs.string(1);
    let is_query = sqlr.trim().to_uppercase().starts_with("SELECT");
    let params = sqlite_params(d, 2);
    with_sqlite(id, |conn| {
        let mut stmt = match conn.prepare(&sqlr) {
            Ok(s) => s,
            Err(e) => return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None))),
        };
        if is_query {
            let cols: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
            let mut rows = match stmt.query(params_from_iter(params)) {
                Ok(r) => r,
                Err(e) => return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None))),
            };
            let mut data: Vec<serde_json::Value> = Vec::new();
            loop {
                match rows.next() {
                    Ok(Some(row)) => {
                        let mut m = serde_json::Map::new();
                        for (i, c) in cols.iter().enumerate() {
                            match row.get_ref(i) {
                                Ok(v) => {
                                    m.insert(c.clone(), cell_to_json(v));
                                }
                                Err(e) => {
                                    return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None)))
                                }
                            }
                        }
                        data.push(serde_json::Value::Object(m));
                    }
                    Ok(None) => break,
                    Err(e) => return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None))),
                }
            }
            let data = if data.is_empty() { None } else { Some(data) };
            Ok(Value::Str(sql_res_json("", 0, 0, data)))
        } else {
            match stmt.execute(params_from_iter(params)) {
                Ok(affected) => {
                    let last = conn.last_insert_rowid();
                    Ok(Value::Str(sql_res_json("", last, affected as i64, None)))
                }
                Err(e) => Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None))),
            }
        }
    })
}

fn sqlite_method_delete(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = d.inputs.string(1);
    with_sqlite(id, |conn| {
        ensure_fs_table(conn, "fs_files").map_err(|e| err(e.to_string()))?;
        conn.execute(
            "DELETE FROM \"fs_files\" WHERE key=?1",
            params_from_iter([SqlValue::Text(key.clone())]),
        )
        .map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(String::new()))
    })
}

// ---------- mysql 对象方法 ----------

fn mysql_method_ping(_d: &mut DicInputs, id: i64) -> Result<Value> {
    let ok = with_mysql(id, |st| Ok(st.conn.ping().is_ok())).unwrap_or(false);
    Ok(Value::Str(ok.to_string()))
}

fn mysql_method_switch_db(d: &mut DicInputs, id: i64) -> Result<Value> {
    let name = d.inputs.string(1);
    with_mysql(id, |st| {
        st.db_name = name;
        Ok(Value::Str(String::new()))
    })
}

fn mysql_method_exec(d: &mut DicInputs, id: i64) -> Result<Value> {
    // 用户参数个数。
    let n = d.inputs.len();
    // 连接 [数据库名] SQL [绑定参数...]
    let (db_name, sqlr, bind_start) = if n >= 2 {
        (d.inputs.string(1), d.inputs.string(2), 3)
    } else {
        (String::new(), d.inputs.string(1), 2)
    };
    let is_query = sqlr.trim().to_uppercase().starts_with("SELECT");
    let params = mysql_params(d, bind_start);
    with_mysql(id, |st| {
        // 先记录默认库名（`执行 库名 SQL`），再做 SQL 校验。
        if !db_name.is_empty() {
            st.db_name = db_name.clone();
        }
        if sqlr.is_empty() {
            return Ok(Value::Str(sql_res_json("SQL语句为空", 0, 0, None)));
        }
        if sqlr.len() <= 6 {
            return Ok(Value::Str(sql_res_json("sql is too short", 0, 0, None)));
        }
        if !st.db_name.is_empty() {
            let db = st.db_name.clone();
            let _ = st.conn.select_db(&db);
        }
        if is_query {
            let mut data: Vec<serde_json::Value> = Vec::new();
            let mut errmsg = String::new();
            match st.conn.exec_iter(&sqlr, Params::Positional(params)) {
                Ok(result) => {
                    for row in result {
                        match row {
                            Ok(r) => {
                                let cols: Vec<String> = r
                                    .columns()
                                    .iter()
                                    .map(|c| c.name_str().to_string())
                                    .collect();
                                let vals = r.unwrap();
                                let mut m = serde_json::Map::new();
                                for (i, c) in cols.iter().enumerate() {
                                    let v = vals.get(i).cloned().unwrap_or(MysqlValue::NULL);
                                    m.insert(c.clone(), mysql_value_json(&v));
                                }
                                data.push(serde_json::Value::Object(m));
                            }
                            Err(e) => {
                                errmsg = e.to_string();
                                break;
                            }
                        }
                    }
                }
                Err(e) => errmsg = e.to_string(),
            }
            let data = if data.is_empty() { None } else { Some(data) };
            Ok(Value::Str(sql_res_json(&errmsg, 0, 0, data)))
        } else {
            match st.conn.exec_drop(&sqlr, Params::Positional(params)) {
                Ok(()) => {
                    let affected = st.conn.affected_rows() as i64;
                    let last = st.conn.last_insert_id() as i64;
                    Ok(Value::Str(sql_res_json("", last, affected, None)))
                }
                Err(e) => Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None))),
            }
        }
    })
}

fn mysql_method_write(d: &mut DicInputs, id: i64) -> Result<Value> {
    let raw_table = d.inputs.string(1);
    let key = d.inputs.string(2);
    let data = d.inputs.string(3);
    with_mysql(id, |st| {
        if st.db_name.is_empty() {
            return Err(err(
                "未设置数据库，请先使用 mysql.切换数据库 或 mysql.执行 指定数据库名",
            ));
        }
        if raw_table.is_empty() {
            return Err(err("表单名不能为空"));
        }
        if key.is_empty() {
            return Err(err("键不能为空"));
        }
        let table = normalize_table_name(&raw_table)?;
        let db = st.db_name.clone();
        let _ = st.conn.select_db(&db);
        ensure_mysql_table(&mut st.conn, &table)?;
        let sql = format!(
            "INSERT INTO `{}` (`key`, `data`, `updated_at`) VALUES (?, ?, ?) ON DUPLICATE KEY UPDATE `data`=VALUES(`data`), `updated_at`=VALUES(`updated_at`)",
            table
        );
        st.conn
            .exec_drop(
                &sql,
                Params::Positional(vec![
                    MysqlValue::from(key),
                    MysqlValue::from(data),
                    MysqlValue::from(now_secs()),
                ]),
            )
            .map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(String::new()))
    })
}

fn mysql_method_read(d: &mut DicInputs, id: i64) -> Result<Value> {
    // 用户参数个数。
    let n = d.inputs.len();
    let raw_table = d.inputs.string(1);
    let key = d.inputs.string(2);
    let default = d.inputs.string(3);
    with_mysql(id, |st| {
        if st.db_name.is_empty() {
            return Err(err(
                "未设置数据库，请先使用 mysql.切换数据库 或 mysql.执行 指定数据库名",
            ));
        }
        let db = st.db_name.clone();
        let _ = st.conn.select_db(&db);
        // 无参数：列出所有表单
        if n == 0 {
            let mut tables: Vec<String> = Vec::new();
            if let Ok(result) = st.conn.query_iter("SHOW TABLES") {
                for row in result.flatten() {
                    if let Some(v) = row.unwrap().into_iter().next() {
                        tables.push(mysql_value_text(&v));
                    }
                }
            }
            return Ok(str_list_json(tables));
        }
        // 仅表单名：列出全部键
        if n == 1 {
            let Ok(table) = normalize_table_name(&raw_table) else {
                return Ok(str_list_json(Vec::new()));
            };
            let sql = format!("SELECT `key` FROM `{}`", table);
            let mut keys: Vec<String> = Vec::new();
            if let Ok(result) = st.conn.query_iter(&sql) {
                for row in result.flatten() {
                    if let Some(v) = row.unwrap().into_iter().next() {
                        keys.push(mysql_value_text(&v));
                    }
                }
            }
            return Ok(str_list_json(keys));
        }
        // 表单 键 [默认值]
        let Ok(table) = normalize_table_name(&raw_table) else {
            return Ok(Value::Str(default));
        };
        let sql = format!("SELECT `data` FROM `{}` WHERE `key`=?", table);
        match st
            .conn
            .exec_first::<String, _, _>(&sql, Params::Positional(vec![MysqlValue::from(key)]))
        {
            Ok(Some(v)) => Ok(Value::Str(v)),
            _ => Ok(Value::Str(default)),
        }
    })
}

fn mysql_method_delete(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = d.inputs.string(1);
    with_mysql(id, |st| {
        if st.db_name.is_empty() {
            return Err(err(
                "未设置数据库，请先使用 mysql.切换数据库 或 mysql.执行 指定数据库名",
            ));
        }
        let db = st.db_name.clone();
        let _ = st.conn.select_db(&db);
        ensure_mysql_table(&mut st.conn, "fs_files")?;
        st.conn
            .exec_drop(
                "DELETE FROM `fs_files` WHERE `key`=?",
                Params::Positional(vec![MysqlValue::from(key)]),
            )
            .map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(String::new()))
    })
}

/// `关闭`：释放句柄。
fn db_method_close(_d: &mut DicInputs, id: i64) -> Result<Value> {
    Ok(Value::Str(close_handle(id).to_string()))
}

/// 构建 sqlite 面对象（方法闭包捕获同一句柄 id）。
fn build_sqlite_class(id: i64) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert(
        "写".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_write(d, id)),
    );
    m.insert(
        "读".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_read(d, id)),
    );
    m.insert(
        "执行".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_exec(d, id)),
    );
    m.insert(
        "删除文件".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_delete(d, id)),
    );
    m.insert(
        "删除文件夹".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_delete(d, id)),
    );
    m.insert(
        "关闭".to_string(),
        Arc::new(move |d: &mut DicInputs| db_method_close(d, id)),
    );
    let local = Val::arc();
    local.set(DB_HANDLE_KEY, Value::Int(id));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

/// 构建 mysql 面对象（方法闭包捕获同一句柄 id）。
fn build_mysql_class(id: i64) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert(
        "PING".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_ping(d, id)),
    );
    m.insert(
        "执行".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_exec(d, id)),
    );
    m.insert(
        "切换数据库".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_switch_db(d, id)),
    );
    m.insert(
        "写".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_write(d, id)),
    );
    m.insert(
        "读".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_read(d, id)),
    );
    m.insert(
        "删除文件".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_delete(d, id)),
    );
    m.insert(
        "删除文件夹".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_delete(d, id)),
    );
    m.insert(
        "关闭".to_string(),
        Arc::new(move |d: &mut DicInputs| db_method_close(d, id)),
    );
    let local = Val::arc();
    local.set(DB_HANDLE_KEY, Value::Int(id));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

// ===================== 注册 =====================

pub fn register() {
    // ---------- 打开/关闭句柄 ----------
    reg("打开sqlite", 2, false, |d| {
        let raw = d.inputs.string(1);
        let conn = if raw.is_empty() || raw == ":内存:" {
            open_memory()
        } else {
            let path = Path::new(&raw);
            if path.is_absolute() {
                open_sqlite(path)
            } else {
                let base = database_dir(d);
                let _ = std::fs::create_dir_all(&base);
                open_sqlite(&base.join(&raw))
            }
        };
        match conn {
            Ok(c) => Ok(build_sqlite_class(store_handle(Handle::Sqlite(c)))),
            Err(_) => Ok(Value::Str(d.inputs.string_default(2, "打开失败"))),
        }
    });

    reg("创建mysql", 3, false, |d| {
        let user = d.inputs.string(1);
        let pass = d.inputs.string(2);
        let host = d.inputs.string(3);
        if user.is_empty() || host.is_empty() {
            return Err(err("MySQL参数未设置：账号或地址为空"));
        }
        let (host, port) = match host.split_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(3306)),
            None => (host, 3306),
        };
        let opts = mysql::OptsBuilder::new()
            .ip_or_hostname(Some(host))
            .tcp_port(port)
            .user(Some(user))
            .pass(Some(pass));
        let conn = mysql::Conn::new(opts).map_err(|e| err(format!("MySQL连接失败：{}", e)))?;
        Ok(build_mysql_class(store_handle(Handle::Mysql(MysqlState {
            conn,
            db_name: String::new(),
        }))))
    });

    // 关闭数据库 <句柄|对象>
    reg("关闭数据库", 1, false, |d| {
        let Some(id) = db_handle_id(&d.inputs.get_cloned(1)) else {
            return Ok(Value::Str("false".to_string()));
        };
        Ok(Value::Str(close_handle(id).to_string()))
    });

    // ---------- 读sqlite / 写sqlite（按文件路径） ----------
    reg("读sqlite", 3, false, |d| {
        let raw = d.inputs.string(1);
        let path = resolve_sqlite_path(d, &raw)?;
        let conn = match open_sqlite(&path) {
            Ok(c) => c,
            Err(_) => return Ok(Value::Str(d.inputs.string(3))),
        };
        // 仅传数据库名：返回全部 key
        if d.inputs.len_ok(&["1"]) {
            return Ok(str_list_json(fs_keys(&conn, FS_TABLE)));
        }
        let key = d.inputs.string(2);
        let default = d.inputs.string(3);
        match fs_read(&conn, FS_TABLE, &key) {
            Some(v) => Ok(Value::Str(v)),
            None => Ok(Value::Str(default)),
        }
    });

    reg("写sqlite", 3, false, |d| {
        let raw = d.inputs.string(1);
        let path = resolve_sqlite_path(d, &raw)?;
        let conn = match open_sqlite(&path) {
            Ok(c) => c,
            Err(_) => return Ok(Value::Str(String::new())),
        };
        if ensure_fs_table(&conn, FS_TABLE).is_err() {
            return Ok(Value::Int(0));
        }
        let key = d.inputs.string(2);
        if key.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let data = d.inputs.string(3);
        fs_upsert(&conn, FS_TABLE, &key, &data).map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(String::new()))
    });

    // ---------- db_写 / db_读 / db_删除（全局数据库） ----------
    reg("db_写", 3, false, |d| {
        let namespace = d.inputs.string(1);
        let raw_key = d.inputs.string(2);
        if raw_key.is_empty() {
            return Err(err("key不能为空"));
        }
        let key = join_key(&namespace, &raw_key);
        let data = if d.inputs.len() >= 3 {
            d.inputs.get_cloned(3)
        } else {
            Value::Str(String::new())
        };
        crate::globaldb::set(&key, data).map_err(|e| err(e))?;
        Ok(Value::Str(String::new()))
    });

    reg("db_读", 3, false, |d| {
        let namespace = d.inputs.string(1);
        // 仅传命名空间：返回该命名空间下的全部 key
        if d.inputs.len_ok(&["1"]) {
            let prefix = format!("{}/", namespace);
            let src = if namespace.is_empty() {
                crate::globaldb::keys("")
            } else {
                crate::globaldb::keys(&prefix)
            };
            let mut out: Vec<String> = Vec::new();
            for k in src {
                if namespace.is_empty() {
                    out.push(k);
                } else if let Some(rest) = k.strip_prefix(&prefix) {
                    out.push(rest.to_string());
                }
            }
            return Ok(str_list_json(out));
        }
        let key = join_key(&namespace, &d.inputs.string(2));
        let default = if d.inputs.len() >= 3 {
            d.inputs.get_cloned(3)
        } else {
            Value::Str(String::new())
        };
        Ok(crate::globaldb::get(&key).unwrap_or(default))
    });

    reg("db_删除", 2, false, |d| {
        let table = d.inputs.string(1);
        let key = d.inputs.string(2);
        crate::globaldb::delete_in(&table, &key).map_err(|e| err(e))?;
        Ok(Value::Str(String::new()))
    });

    reg("db_删除文件", 1, false, db_delete_fs);
    reg("db_删除文件夹", 1, false, db_delete_fs);

    // ---------- 经济系统 ----------
    reg("db_添加", 3, false, db_money_add);
    reg("db_减少", 3, false, db_money_sub);
    reg("db_设置", 3, false, db_money_set);
    reg("db_查询", 2, false, db_money_query);
    reg("db_查询排名", 3, false, db_money_rank);
    reg("db_清空经济系统", 1, false, db_money_clear);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(tag: &str) -> String {
        let mut p = std::env::temp_dir();
        p.push(format!("nebula_db_test_{}_{}.db", std::process::id(), tag));
        let _ = std::fs::remove_file(&p);
        p.to_string_lossy().to_string()
    }

    #[test]
    fn sqlite_browse_and_update_roundtrip() {
        let path = tmp_db("browse");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, note TEXT);
                 INSERT INTO t(name, note) VALUES ('a','x'),('b','');",
            )
            .unwrap();
        }

        let tables = sqlite_tables(&path).unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].name, "t");
        assert_eq!(tables[0].kind, "table");
        assert!(tables[0].sql.contains("CREATE TABLE"));

        // 单表 SELECT 自动前置 rowid（`_nbid`），可用于内联编辑
        let q = sqlite_query(&path, "SELECT name, note FROM t ORDER BY id", 0, 0).unwrap();
        assert!(q.is_query);
        assert!(q.editable);
        assert_eq!(q.table, "t");
        assert_eq!(q.columns, vec!["_nbid", "name", "note"]);
        assert_eq!(q.rows.len(), 2);
        assert_eq!(q.rows[0][1], serde_json::json!("a"));
        let rowid = q.rows[1][0].as_i64().unwrap();

        let n = sqlite_update_cell(&path, "t", "note", "hello", "rowid", rowid).unwrap();
        assert_eq!(n, 1);
        let q2 = sqlite_query(&path, "SELECT note FROM t ORDER BY id", 0, 0).unwrap();
        assert_eq!(q2.rows[1][1], serde_json::json!("hello"));

        // 写语句返回影响行数
        let exec = sqlite_query(&path, "UPDATE t SET note='z' WHERE name='a'", 0, 0).unwrap();
        assert!(!exec.is_query);
        assert_eq!(exec.rows_affected, 1);

        // 标识符校验拒绝注入
        assert!(sqlite_update_cell(&path, "t; DROP TABLE t", "note", "x", "rowid", 1).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sqlite_query_marks_join_not_editable() {
        let path = tmp_db("join");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE a(id INTEGER PRIMARY KEY);
                 CREATE TABLE b(id INTEGER PRIMARY KEY);",
            )
            .unwrap();
        }
        let q = sqlite_query(&path, "SELECT * FROM a JOIN b ON a.id=b.id", 0, 0).unwrap();
        assert!(q.is_query);
        assert!(!q.editable);
        assert!(q.table.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    use crate::inputs::Args;
    use crate::model::{BuildValue, SingleValue};
    use crate::value::DicVal;

    /// 构造一次对象方法调用的入参（`list[0]` 为方法名占位，用户参数从索引 1 起）。
    fn method_inputs(args: &[&str]) -> DicInputs {
        let mut list = vec!["方法".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    /// 取对象方法闭包并调用，返回文本结果。
    fn call_method(class: &Value, name: &str, args: &[&str]) -> Result<String> {
        let Value::Class(c) = class else {
            panic!("非 Class");
        };
        let f = c.fn_map.get(name).cloned().expect("缺少方法");
        let mut di = method_inputs(args);
        f(&mut di).map(|v| any_to_string(&v))
    }

    #[test]
    fn sqlite_object_methods_roundtrip() {
        let path = tmp_db("objmethods");
        let conn = open_sqlite(std::path::Path::new(&path)).unwrap();
        let class = build_sqlite_class(store_handle(Handle::Sqlite(conn)));

        // 写 表单 键 值
        assert_eq!(call_method(&class, "写", &["t", "k1", "v1"]).unwrap(), "");
        // 读 表单 键
        assert_eq!(call_method(&class, "读", &["t", "k1"]).unwrap(), "v1");
        // 读 表单 键 默认值：不存在返回默认值
        assert_eq!(
            call_method(&class, "读", &["t", "missing", "def"]).unwrap(),
            "def"
        );
        // 读 表单：列出全部键
        let keys = call_method(&class, "读", &["t"]).unwrap();
        assert!(keys.contains("k1"), "keys={keys}");
        // 读：列出所有表单
        let tables = call_method(&class, "读", &[]).unwrap();
        assert!(tables.contains('t'), "tables={tables}");

        // 执行 INSERT（带绑定参数）：rows_affected=1
        let ins = call_method(
            &class,
            "执行",
            &[
                "INSERT INTO t (key, data, updated_at) VALUES (?, ?, 0)",
                "k2",
                "v2",
            ],
        )
        .unwrap();
        let ij: serde_json::Value = serde_json::from_str(&ins).unwrap();
        assert_eq!(ij["rows_affected"], serde_json::json!(1));
        assert_eq!(ij["error"], serde_json::json!(""));

        // 执行 SELECT（带绑定参数）
        let sel = call_method(&class, "执行", &["SELECT data FROM t WHERE key=?", "k2"]).unwrap();
        let sj: serde_json::Value = serde_json::from_str(&sel).unwrap();
        assert_eq!(sj["data"][0]["data"], serde_json::json!("v2"));

        // 删除文件：固定作用于 fs_files 表
        assert_eq!(
            call_method(&class, "写", &["fs_files", "k9", "v9"]).unwrap(),
            ""
        );
        assert_eq!(
            call_method(&class, "读", &["fs_files", "k9"]).unwrap(),
            "v9"
        );
        assert_eq!(call_method(&class, "删除文件", &["k9"]).unwrap(), "");
        assert_eq!(call_method(&class, "读", &["fs_files", "k9"]).unwrap(), "");

        // 关闭 → true；关闭后句柄释放，写应报错
        assert_eq!(call_method(&class, "关闭", &[]).unwrap(), "true");
        assert!(call_method(&class, "写", &["t", "k3", "v3"]).is_err());

        let _ = std::fs::remove_file(&path);
    }
}
