#![allow(unused_imports)]
#![cfg_attr(
    not(any(feature = "sqlite", feature = "mysql")),
    allow(dead_code)
)]

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(feature = "mysql")]
use mysql::prelude::Queryable;
use indexmap::IndexMap;
use regex::Regex;
#[cfg(feature = "sqlite")]
use rusqlite::types::{Value as SqlValue, ValueRef};
#[cfg(feature = "sqlite")]
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::{err, reg};
#[cfg(feature = "sqlite")]
use crate::data::db_pool::PooledConn;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::{ErrorValue, Val, Value};


#[cfg(feature = "sqlite")]
mod sqlite;
#[cfg(feature = "sqlite")]
use sqlite::*;
#[cfg(feature = "mysql")]
#[path = "db/mysql.rs"]
mod mysql_backend;
#[cfg(feature = "mysql")]
use mysql_backend::*;

/// 数据库句柄：一个句柄对应一条 SQLite 或 MySQL 连接。
///
/// 句柄表只保存 Weak 引用；强引用挂在返回给脚本的对象上，对象丢弃即归还连接。
/// 查询时先升级 Weak 再释放表锁，同一句柄的并发由会话锁串行化，不同句柄之间互不阻塞。
pub(crate) struct DbHandle {
    id: i64,
    #[cfg(feature = "sqlite")]
    sqlite: Option<SqliteTarget>,
    #[cfg(feature = "mysql")]
    mysql: Option<SessionLock<MysqlState>>,
    /// 该句柄占用的 MySQL 池键（不含密码明文）；非 MySQL 句柄为 None。
    #[cfg(feature = "mysql")]
    mysql_key: Option<String>,
}


impl DbHandle {
    #[cfg(feature = "sqlite")]
    fn sqlite(session: SqliteSession, pool: Option<Arc<crate::data::db_pool::SqlitePool>>) -> DbHandle {
        DbHandle {
            id: next_handle_id(),
            sqlite: Some(SqliteTarget {
                session: SessionLock::new(session),
                pool,
            }),
            #[cfg(feature = "mysql")]
            mysql: None,
            #[cfg(feature = "mysql")]
            mysql_key: None,
        }
    }

    /// 独立连接句柄（:内存: 数据库与单元测试）。
    #[cfg(feature = "sqlite")]
    fn direct(conn: Connection) -> DbHandle {
        DbHandle::sqlite(SqliteSession::direct(conn), None)
    }

    #[cfg(feature = "mysql")]
    fn mysql(state: MysqlState, key: String) -> DbHandle {
        DbHandle {
            id: next_handle_id(),
            #[cfg(feature = "sqlite")]
            sqlite: None,
            mysql: Some(SessionLock::new(state)),
            mysql_key: Some(key),
        }
    }

    /// 该句柄占用的 MySQL 池键（不是 MySQL 句柄时为 None）。
    #[cfg(feature = "mysql")]
    fn mysql_pool_key(&self) -> Option<&str> {
        self.mysql_key.as_deref()
    }

    /// 该句柄占用的连接池键（:内存: 为 None）。
    #[cfg(feature = "sqlite")]
    fn pool_key(&self) -> Option<crate::data::db_pool::PoolKey> {
        let target = self.sqlite.as_ref()?;
        target.pool.as_ref().map(|p| p.key().clone())
    }
}

impl Drop for DbHandle {
    fn drop(&mut self) {
        // 强引用释放即从句柄表摘除，避免 Weak 条目长期堆积。
        handles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// 句柄内的会话锁：同一线程重入同一个连接直接报错，其它线程排队等待。
struct SessionLock<T> {
    value: Mutex<T>,
    owner: Mutex<Option<std::thread::ThreadId>>,
    cv: Condvar,
}

/// 会话锁的持有者标记；Drop 时清除并唤醒等待者（闭包 panic 也不会卡死连接）。
struct OwnerGuard<'a> {
    owner: &'a Mutex<Option<std::thread::ThreadId>>,
    cv: &'a Condvar,
}

impl Drop for OwnerGuard<'_> {
    fn drop(&mut self) {
        {
            let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
            *owner = None;
        }
        self.cv.notify_all();
    }
}

impl<T> SessionLock<T> {
    fn new(value: T) -> SessionLock<T> {
        SessionLock {
            value: Mutex::new(value),
            owner: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    /// 独占执行闭包：同一线程在连接上重入（事务块内嵌套使用同一连接）直接报错，
    /// 其它线程等待前一个操作结束。
    fn with<R>(&self, f: impl FnOnce(&mut T) -> Result<R>) -> Result<R> {
        let me = std::thread::current().id();
        {
            let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
            while owner.is_some() {
                if owner.as_ref() == Some(&me) {
                    return Err(database_error(CONN_REENTRY));
                }
                owner = self.cv.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = Some(me);
        }
        let _guard = OwnerGuard {
            owner: &self.owner,
            cv: &self.cv,
        };
        let mut value = self.value.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut value)
    }
}

/// 同一线程重入同一连接的错误文案。
const CONN_REENTRY: &str = "数据库连接重入：事务块内不能嵌套使用同一连接";


const DB_HANDLE_KEY: &str = "_db_句柄_";
const DB_KIND_KEY: &str = "_db_类型_";

/// 数据库操作的取消检查点：已取消时返回「执行已取消」数据库错误。
fn cancel_check() -> Result<()> {
    crate::base::cancel::check().map_err(database_error)
}


/// 从参数值解析数据库句柄 id：只接受 打开sqlite/创建mysql 返回的对象。
fn db_handle_id(v: &Value) -> Option<i64> {
    match v {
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



const DB_HANDLE_PRUNE_LIMIT: usize = 256;

fn handles() -> &'static Mutex<HashMap<i64, Weak<DbHandle>>> {
    static H: OnceLock<Mutex<HashMap<i64, Weak<DbHandle>>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从表里升级出一个句柄；对象已丢弃时报 None。
fn handle_arc(id: i64) -> Option<Arc<DbHandle>> {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(Weak::upgrade)
}

fn next_handle_id() -> i64 {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 登记句柄并返回脚本对象持有的强引用。
fn store_handle(h: DbHandle) -> Arc<DbHandle> {
    let h = Arc::new(h);
    let mut table = handles().lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= DB_HANDLE_PRUNE_LIMIT {
        table.retain(|_, weak| weak.strong_count() > 0);
    }
    table.insert(h.id, Arc::downgrade(&h));
    h
}

fn close_handle(id: i64) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
        .is_some()
}

/// 该池键是否还有其它活着的句柄。
#[cfg(feature = "sqlite")]
fn pool_key_in_use(key: &crate::data::db_pool::PoolKey) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(Weak::upgrade)
        .any(|h| h.pool_key().as_ref() == Some(key))
}

/// 该 MySQL 池键是否还有其它活着的句柄。
#[cfg(feature = "mysql")]
fn mysql_key_in_use(key: &str) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(Weak::upgrade)
        .any(|h| h.mysql_pool_key() == Some(key))
}

/// SQLite 池键类型（未启用 sqlite 时占位为空类型）。
#[cfg(feature = "sqlite")]
type SqlitePoolKey = crate::data::db_pool::PoolKey;
#[cfg(not(feature = "sqlite"))]
type SqlitePoolKey = ();

/// 句柄对象归还连接后，清掉对应库已无人使用的空闲连接。
fn close_unused_pools(sqlite: Option<SqlitePoolKey>, mysql: Option<String>) {
    #[cfg(feature = "sqlite")]
    if let Some(key) = sqlite {
        if !pool_key_in_use(&key) {
            crate::data::db_pool::close_idle_for(&key);
        }
    }
    #[cfg(not(feature = "sqlite"))]
    let _ = sqlite;
    #[cfg(feature = "mysql")]
    if let Some(key) = mysql {
        if !mysql_key_in_use(&key) {
            crate::data::mysql_pool::close_idle_for(&key);
        }
    }
    #[cfg(not(feature = "mysql"))]
    let _ = mysql;
}

/// 关闭全部数据库连接（停机钩子调用）：清空句柄表并关闭池中的空闲连接，返回句柄数。
///
/// 句柄表只存 Weak，脚本对象仍持有的连接随对象丢弃归还；未处于事务中的连接直接复用，
/// 事务中的连接在归还前强制回滚。幂等。
pub(crate) fn close_all() -> usize {
    let drained: Vec<Weak<DbHandle>> = {
        let mut guard = handles().lock().unwrap_or_else(|e| e.into_inner());
        let drained = std::mem::take(&mut *guard);
        drained.into_values().collect()
    };
    let count = drained.len();
    drop(drained);
    #[cfg(feature = "sqlite")]
    let _ = crate::data::db_pool::close_all_idle();
    #[cfg(feature = "mysql")]
    let _ = crate::data::mysql_pool::close_all_idle();
    count
}

const FS_TABLE: &str = "fs_files";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}


fn str_list_json(items: Vec<String>) -> Value {
    Value::Str(any_to_string(&Value::list(
        items.into_iter().map(Value::Str).collect(),
    )))
}

/// 表名规则：^[a-zA-Z0-9_]{1,32}$。
fn normalize_table_name(name: &str) -> Result<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_]{1,32}$").unwrap());
    if re.is_match(name) {
        Ok(name.to_string())
    } else {
        Err(err(format!("非法表名：{}", name)))
    }
}




/// 关闭：解除登记并释放对象持有的连接。
fn db_method_close(d: &mut DicInputs, id: i64) -> Result<Value> {
    // 先摘除表项：对象持有强引用释放时 Drop 也会摘除，若不先移除返回值会误报未关闭。
    let removed = close_handle(id);
    let keys = d.v.scope.self_class().and_then(|inst| {
        let native = inst.local_value.native_arc()?;
        let handle = native.downcast::<DbHandle>().ok()?;
        #[cfg(feature = "sqlite")]
        let sqlite = handle.pool_key();
        #[cfg(not(feature = "sqlite"))]
        let sqlite: Option<SqlitePoolKey> = None;
        #[cfg(feature = "mysql")]
        let mysql = handle.mysql_key.clone();
        #[cfg(not(feature = "mysql"))]
        let mysql: Option<String> = None;
        let keys = (sqlite, mysql);
        inst.local_value.clear_native();
        // 显式丢弃对象持有的强引用：连接归还池后再清理空闲连接。
        drop(handle);
        drop(inst);
        Some(keys)
    });
    if let Some((sqlite, mysql)) = keys {
        close_unused_pools(sqlite, mysql);
    }
    Ok(Value::Bool(removed))
}



/// 按驱动错误文本归类，保证唯一约束/外键/超时/断连有稳定类型。
fn classify_database_error(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("unique constraint") || m.contains("duplicate entry") || m.contains("primary key")
    {
        "唯一约束"
    } else if m.contains("foreign key") || m.contains("child row") {
        "外键约束"
    } else if m.contains("database is locked")
        || m.contains("lock wait timeout")
        || m.contains("timed out")
    {
        "超时"
    } else if m.contains("server has gone away")
        || m.contains("lost connection")
        || m.contains("connection reset")
    {
        "连接断开"
    } else {
        "数据库"
    }
}

/// 数据库查询结果/执行结果的错误（kind 默认 数据库，按消息细分）。
fn database_error(msg: impl Into<String>) -> crate::base::error::EngineError {
    let msg = msg.into();
    let kind = classify_database_error(&msg);
    err(ErrorValue::new(kind, msg).encode())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbKind {
    Sqlite,
    Mysql,
}

#[derive(Debug, Clone)]
enum Bind {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

enum BindSet {
    Positional(Vec<Bind>),
    Named(IndexMap<String, Bind>),
}

fn bind_from_value(v: &Value) -> std::result::Result<Bind, String> {
    match v {
        Value::Null => Ok(Bind::Null),
        Value::Bool(b) => Ok(Bind::Int(if *b { 1 } else { 0 })),
        Value::Number(n) => {
            let f = crate::runtime::core::value::number::to_f64(n);
            if !f.is_finite() {
                return Err("数值超出范围".to_string());
            }
            if crate::runtime::core::value::number::is_safe_int(n) {
                crate::runtime::core::value::number::to_i64(n)
                    .map(Bind::Int)
                    .ok_or_else(|| "数值超出范围".to_string())
            } else {
                Ok(Bind::Float(f))
            }
        }
        Value::Str(s) => Ok(Bind::Text(s.clone())),
        Value::Bytes(b) => Ok(Bind::Bytes(b.to_vec())),
        Value::Time(_) => Ok(Bind::Text(any_to_string(v))),
        _ => Err("数据库参数只支持空、布尔、数值、文本、字节".to_string()),
    }
}

fn bind_from_json(v: &serde_json::Value) -> std::result::Result<Bind, String> {
    match v {
        serde_json::Value::Null => Ok(Bind::Null),
        serde_json::Value::Bool(b) => Ok(Bind::Int(if *b { 1 } else { 0 })),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Bind::Int(i))
            } else if let Some(f) = n.as_f64() {
                Ok(Bind::Float(f))
            } else {
                Err("数据库参数只支持 64 位整数或双精度浮点".to_string())
            }
        }
        serde_json::Value::String(s) => Ok(Bind::Text(s.clone())),
        _ => Err("数据库参数只支持标量，不能嵌套数组或对象".to_string()),
    }
}

/// 参数形式：位置参数、单个列表、单个映射、单个 JSON 数组/对象文本。
fn database_bind_set(d: &DicInputs, start: usize) -> std::result::Result<BindSet, String> {
    if d.inputs.len() < start {
        return Ok(BindSet::Positional(Vec::new()));
    }
    let first = d.inputs.get_cloned(start);
    if d.inputs.len() == start {
        match &first {
            Value::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for v in items.iter() {
                    out.push(bind_from_value(&v)?);
                }
                return Ok(BindSet::Positional(out));
            }
            Value::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for v in items.iter() {
                    out.push(bind_from_value(v)?);
                }
                return Ok(BindSet::Positional(out));
            }
            Value::Map(m) => {
                let mut out = IndexMap::new();
                for (k, v) in m.iter() {
                    out.insert(k, bind_from_value(&v)?);
                }
                return Ok(BindSet::Named(out));
            }
            Value::Str(raw) => {
                let t = raw.trim();
                if t.starts_with('[') {
                    let parsed: serde_json::Value = serde_json::from_str(t)
                        .map_err(|e| format!("数据库参数 JSON 解析失败：{e}"))?;
                    let arr = parsed
                        .as_array()
                        .ok_or_else(|| "数据库参数必须是 JSON 数组".to_string())?;
                    let mut out = Vec::with_capacity(arr.len());
                    for v in arr {
                        out.push(bind_from_json(v)?);
                    }
                    return Ok(BindSet::Positional(out));
                }
                if t.starts_with('{') {
                    let parsed: serde_json::Value = serde_json::from_str(t)
                        .map_err(|e| format!("数据库参数 JSON 解析失败：{e}"))?;
                    let obj = parsed
                        .as_object()
                        .ok_or_else(|| "数据库参数必须是 JSON 对象".to_string())?;
                    let mut out = IndexMap::new();
                    for (k, v) in obj {
                        out.insert(k.clone(), bind_from_json(v)?);
                    }
                    return Ok(BindSet::Named(out));
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for i in start..=d.inputs.len() {
        out.push(bind_from_value(&d.inputs.get_cloned(i))?);
    }
    Ok(BindSet::Positional(out))
}

/// 把 SQL 中的 :name 命名占位符改写为 ?，返回改写文本与按出现顺序的参数名。
/// 跳过单引号、双引号、反引号字符串、双连字符行注释与块注释。
fn rewrite_named_sql(sql: &str) -> (String, Vec<String>) {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::new();
    let mut names = Vec::new();
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                if i + 1 < chars.len() && chars[i + 1] == q {
                    out.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '\'' || c == '"' || c == '\x60' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                out.push(chars[i]);
                i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                out.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                out.push('*');
                if i + 1 < chars.len() {
                    out.push('/');
                }
                i += 2;
            }
            continue;
        }
        if c == ':'
            && chars.get(i.wrapping_sub(1)) != Some(&':')
            && chars
                .get(i + 1)
                .map(|c| c.is_alphabetic() || *c == '_')
                .unwrap_or(false)
        {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            names.push(chars[i + 1..j].iter().collect::<String>());
            out.push('?');
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    (out, names)
}

fn prepare_binds(sql: &str, set: BindSet) -> std::result::Result<(String, Vec<Bind>), String> {
    match set {
        BindSet::Named(map) => {
            let (rewritten, names) = rewrite_named_sql(sql);
            if names.is_empty() {
                return Err("SQL 中没有命名占位符（:name）".to_string());
            }
            let mut vals = Vec::with_capacity(names.len());
            for n in names {
                let v = map.get(&n).ok_or_else(|| format!("缺少命名参数：{n}"))?;
                vals.push(v.clone());
            }
            Ok((rewritten, vals))
        }
        BindSet::Positional(vals) => {
            let (_, names) = rewrite_named_sql(sql);
            if !names.is_empty() {
                return Err("SQL 使用命名占位符，请传入 JSON 对象或映射作为参数".to_string());
            }
            Ok((sql.to_string(), vals))
        }
    }
}

#[cfg(feature = "sqlite")]
fn sql_value(b: &Bind) -> SqlValue {
    match b {
        Bind::Null => SqlValue::Null,
        Bind::Int(i) => SqlValue::Integer(*i),
        Bind::Float(f) => SqlValue::Real(*f),
        Bind::Text(s) => SqlValue::Text(s.clone()),
        Bind::Bytes(v) => SqlValue::Blob(v.clone()),
    }
}



fn db_kind(v: &Value) -> std::result::Result<DbKind, String> {
    let Value::Class(c) = v else {
        return Err("数据库句柄无效".to_string());
    };
    let raw = c
        .local_value
        .get_raw(DB_KIND_KEY)
        .ok_or_else(|| "数据库句柄无效".to_string())?;
    match any_to_string(&raw).to_ascii_lowercase().as_str() {
        "sqlite" => Ok(DbKind::Sqlite),
        "mysql" => Ok(DbKind::Mysql),
        other => Err(format!("未知的数据库类型：{other}")),
    }
}


const MAX_MIGRATION_BYTES: u64 = 1024 * 1024;
const MAX_MIGRATIONS: usize = 1000;

#[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
fn begin_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        #[cfg(feature = "sqlite")]
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            // 已在事务中时退化为保存点，事务期间始终固定这一条连接。
            s.begin()?;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "sqlite"))]
        DbKind::Sqlite => Err(database_error("当前构建未启用 sqlite 支持")),
        #[cfg(feature = "mysql")]
        DbKind::Mysql => with_mysql(id, |st| {
            if st.in_tx {
                return Err(database_error("事务已开启"));
            }
            st.conn
                .query_drop("START TRANSACTION")
                .map_err(|e| database_error(format!("开始事务失败：{e}")))?;
            st.in_tx = true;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "mysql"))]
        DbKind::Mysql => Err(database_error("当前构建未启用 mysql 支持")),
    }
}

#[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
fn commit_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        #[cfg(feature = "sqlite")]
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            s.commit()?;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "sqlite"))]
        DbKind::Sqlite => Err(database_error("当前构建未启用 sqlite 支持")),
        #[cfg(feature = "mysql")]
        DbKind::Mysql => with_mysql(id, |st| {
            if !st.in_tx {
                return Err(database_error("没有活动事务"));
            }
            st.conn
                .query_drop("COMMIT")
                .map_err(|e| database_error(format!("提交事务失败：{e}")))?;
            st.in_tx = false;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "mysql"))]
        DbKind::Mysql => Err(database_error("当前构建未启用 mysql 支持")),
    }
}

#[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
fn rollback_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        #[cfg(feature = "sqlite")]
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            s.rollback()?;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "sqlite"))]
        DbKind::Sqlite => Err(database_error("当前构建未启用 sqlite 支持")),
        #[cfg(feature = "mysql")]
        DbKind::Mysql => with_mysql(id, |st| {
            if !st.in_tx {
                return Err(database_error("没有活动事务"));
            }
            st.conn
                .query_drop("ROLLBACK")
                .map_err(|e| database_error(format!("回滚事务失败：{e}")))?;
            st.in_tx = false;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "mysql"))]
        DbKind::Mysql => Err(database_error("当前构建未启用 mysql 支持")),
    }
}

/// 事务块入口：按句柄开始事务（已在事务中则退化为保存点）。
pub(crate) fn tx_begin(v: &Value) -> Result<()> {
    let (id, kind) = tx_target(v)?;
    begin_transaction(id, kind).map(|_| ())
}

/// 事务块入口：提交事务（嵌套时释放保存点）。
pub(crate) fn tx_commit(v: &Value) -> Result<()> {
    let (id, kind) = tx_target(v)?;
    commit_transaction(id, kind).map(|_| ())
}

/// 事务块入口：回滚事务（嵌套时回滚到保存点）。
pub(crate) fn tx_rollback(v: &Value) -> Result<()> {
    let (id, kind) = tx_target(v)?;
    rollback_transaction(id, kind).map(|_| ())
}

/// 事务块里把连接表达式（数据库句柄）解析成 (句柄号, 类型)。
fn tx_target(v: &Value) -> Result<(i64, DbKind)> {
    let kind = db_kind(v).map_err(database_error)?;
    let id = db_handle_id(v).ok_or_else(|| database_error("数据库句柄无效"))?;
    Ok((id, kind))
}

#[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
fn transaction_state(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        #[cfg(feature = "sqlite")]
        DbKind::Sqlite => with_sqlite_session(id, |s| Ok(Value::Bool(s.in_tx()))),
        #[cfg(not(feature = "sqlite"))]
        DbKind::Sqlite => Err(database_error("当前构建未启用 sqlite 支持")),
        #[cfg(feature = "mysql")]
        DbKind::Mysql => with_mysql(id, |st| Ok(Value::Bool(st.in_tx))),
        #[cfg(not(feature = "mysql"))]
        DbKind::Mysql => Err(database_error("当前构建未启用 mysql 支持")),
    }
}

#[derive(Clone, Copy)]
enum SavepointOp {
    Create,
    RollbackTo,
    Release,
}

impl SavepointOp {
    fn sql(self, name: &str) -> String {
        match self {
            SavepointOp::Create => format!("SAVEPOINT {name}"),
            SavepointOp::RollbackTo => format!("ROLLBACK TO SAVEPOINT {name}"),
            SavepointOp::Release => format!("RELEASE SAVEPOINT {name}"),
        }
    }

    fn action(self) -> &'static str {
        match self {
            SavepointOp::Create => "创建保存点",
            SavepointOp::RollbackTo => "回滚保存点",
            SavepointOp::Release => "释放保存点",
        }
    }
}

fn valid_savepoint_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && !bytes[0].is_ascii_digit()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

#[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
fn savepoint(id: i64, kind: DbKind, name: &str, op: SavepointOp) -> Result<Value> {
    if !valid_savepoint_name(name) {
        return Err(database_error(
            "保存点名无效：只能使用字母、数字、下划线，不能以数字开头，最长 64 字节",
        ));
    }
    let sql = op.sql(name);
    match kind {
        #[cfg(feature = "sqlite")]
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            if s.conn().is_autocommit() {
                return Err(database_error("没有活动事务"));
            }
            let conn = s.conn();
            conn.execute_batch(&sql)
                .map_err(|e| database_error(format!("{}失败：{e}", op.action())))?;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "sqlite"))]
        DbKind::Sqlite => Err(database_error("当前构建未启用 sqlite 支持")),
        #[cfg(feature = "mysql")]
        DbKind::Mysql => with_mysql(id, |st| {
            if !st.in_tx {
                return Err(database_error("没有活动事务"));
            }
            st.conn
                .query_drop(&sql)
                .map_err(|e| database_error(format!("{}失败：{e}", op.action())))?;
            Ok(Value::Bool(true))
        }),
        #[cfg(not(feature = "mysql"))]
        DbKind::Mysql => Err(database_error("当前构建未启用 mysql 支持")),
    }
}

#[cfg(feature = "sqlite")]
struct MigrationFile {
    version: String,
    sql: String,
    checksum: String,
}

#[cfg(feature = "sqlite")]
fn load_migrations(d: &DicInputs, raw: &str) -> Result<Vec<MigrationFile>> {
    let base = Path::new(raw);
    let dir = if base.is_absolute() {
        base.to_path_buf()
    } else {
        dic_root_dir(d).join(base)
    };
    crate::security::sandbox::guard_path_arg(&dir.to_string_lossy())?;
    if !dir.is_dir() {
        return Err(database_error(format!("迁移目录不存在：{}", dir.display())));
    }
    let mut paths = Vec::new();
    for entry in
        std::fs::read_dir(&dir).map_err(|e| database_error(format!("读取迁移目录失败：{e}")))?
    {
        let entry = entry.map_err(|e| database_error(format!("读取迁移目录失败：{e}")))?;
        let path = entry.path();
        let is_sql = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("sql"))
            .unwrap_or(false);
        if is_sql && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    if paths.len() > MAX_MIGRATIONS {
        return Err(database_error(format!(
            "迁移文件过多：最多 {MAX_MIGRATIONS} 个"
        )));
    }
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        crate::security::sandbox::guard_path_arg(&path.to_string_lossy())?;
        let meta = std::fs::metadata(&path)
            .map_err(|e| database_error(format!("读取迁移文件失败：{e}")))?;
        if meta.len() > MAX_MIGRATION_BYTES {
            return Err(database_error(format!(
                "迁移文件过大：{}（上限 {} 字节）",
                path.display(),
                MAX_MIGRATION_BYTES
            )));
        }
        let bytes =
            std::fs::read(&path).map_err(|e| database_error(format!("读取迁移文件失败：{e}")))?;
        let sql = String::from_utf8(bytes)
            .map_err(|_| database_error(format!("迁移文件不是 UTF-8：{}", path.display())))?;
        if crate::security::sandbox::active() {
            if let Some(hit) = sqlite_sql_denied(&sql) {
                return Err(database_error(format!("沙箱模式禁止迁移执行 SQL：{hit}")));
            }
        }
        let version = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| database_error(format!("迁移文件名无效：{}", path.display())))?
            .to_string();
        let checksum = format!("{:x}", Sha256::digest(sql.as_bytes()));
        out.push(MigrationFile {
            version,
            sql,
            checksum,
        });
    }
    Ok(out)
}


/// `打开数据库` 支持的后端列表（按已启用的 feature 拼接，用于错误提示）。
fn supported_db_kinds() -> String {
    #[allow(unused_mut)]
    let mut kinds: Vec<&str> = Vec::new();
    #[cfg(feature = "sqlite")]
    kinds.push("sqlite");
    #[cfg(feature = "mysql")]
    kinds.push("mysql");
    #[cfg(feature = "mongodb")]
    kinds.push("mongodb");
    #[cfg(feature = "redis")]
    kinds.push("redis");
    if kinds.is_empty() {
        "（当前构建未启用数据库后端）".to_string()
    } else {
        kinds.join("、")
    }
}

pub fn register() {
    crate::runtime::dict::tx::install(tx_begin, tx_commit, tx_rollback);
    #[cfg(feature = "sqlite")]
    register_sqlite();

    reg("打开数据库", 3, false, |d| {
        let kind = d.inputs.string(1).trim().to_ascii_lowercase();
        #[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
        let raw = d.inputs.string(2);
        #[cfg_attr(not(feature = "sqlite"), allow(unused_variables))]
        let fail = d.inputs.string_default(3, "打开失败");
        if kind.is_empty() || kind == "sqlite" {
            #[cfg(feature = "sqlite")]
            {
                open_sqlite_value(d, &raw, &fail)
            }
            #[cfg(not(feature = "sqlite"))]
            {
                Err(database_error(
                    "当前构建未启用 sqlite 支持（需启用 feature = \"sqlite\"）",
                ))
            }
        } else if kind == "mongodb" || kind == "mongo" {
            #[cfg(feature = "mongodb")]
            {
                super::mongo::open(&raw, "", &fail)
            }
            #[cfg(not(feature = "mongodb"))]
            {
                Err(database_error(format!(
                    "当前构建未启用 mongodb 支持（需启用 feature = \"mongodb\"）：{kind}"
                )))
            }
        } else if kind == "redis" {
            #[cfg(feature = "redis")]
            {
                super::redis::open(&raw, "", "", &fail)
            }
            #[cfg(not(feature = "redis"))]
            {
                Err(database_error(
                    "当前构建未启用 redis 支持（需启用 feature = \"redis\"）",
                ))
            }
        } else {
            Err(database_error(format!(
                "不支持的数据库类型：{kind}（当前支持 {}）",
                supported_db_kinds()
            )))
        }
    });

    #[cfg(feature = "mysql")]
    register_mysql();
}


#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sqlite")]
    fn tmp_db(tag: &str) -> String {
        let mut p = std::env::temp_dir();
        p.push(format!("nebula_db_test_{}_{}.db", std::process::id(), tag));
        let _ = std::fs::remove_file(&p);
        p.to_string_lossy().to_string()
    }

    #[test]
    fn named_sql_rewrite_skips_literals_and_comments() {
        let (sql, names) = rewrite_named_sql("select ':x', :a, \"-- :b\", :c -- :d");
        assert_eq!(sql, "select ':x', ?, \"-- :b\", ? -- :d");
        assert_eq!(names, vec!["a", "c"]);
    }

    #[test]
    fn positional_params_reject_named_placeholders() {
        let e = prepare_binds("select :x", BindSet::Positional(Vec::new())).unwrap_err();
        assert!(e.contains("命名占位符"), "{e}");
    }

    #[test]
    fn database_error_kinds_are_classified() {
        assert_eq!(
            classify_database_error("UNIQUE constraint failed: t.id"),
            "唯一约束"
        );
        assert_eq!(
            classify_database_error("FOREIGN KEY constraint failed"),
            "外键约束"
        );
        assert_eq!(classify_database_error("database is locked"), "超时");
        assert_eq!(classify_database_error("server has gone away"), "连接断开");
        assert_eq!(classify_database_error("no such table: t"), "数据库");
    }

    #[cfg(feature = "sqlite")]
    use crate::runtime::core::inputs::Args;
    #[cfg(feature = "sqlite")]
    use crate::runtime::core::model::{BuildValue, SingleValue};
    #[cfg(feature = "sqlite")]
    use crate::runtime::core::value::DicVal;

    /// 构造一次对象方法调用的入参（list[0] 为方法名占位，用户参数从索引 1 起）。
    #[cfg(feature = "sqlite")]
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
    #[cfg(feature = "sqlite")]
    fn call_method(class: &Value, name: &str, args: &[&str]) -> Result<String> {
        let Value::Class(c) = class else {
            panic!("非 Class");
        };
        let f = c.fn_map.get(name).cloned().expect("缺少方法");
        let mut di = method_inputs(args);
        f(&mut di).map(|v| any_to_string(&v))
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_object_methods_roundtrip() {
        let path = tmp_db("objmethods");
        let conn = open_sqlite(std::path::Path::new(&path)).unwrap();
        let class = build_sqlite_class(store_handle(DbHandle::direct(conn)));

        assert_eq!(call_method(&class, "写", &["t", "k1", "v1"]).unwrap(), "");
        assert_eq!(call_method(&class, "读", &["t", "k1"]).unwrap(), "v1");
        assert_eq!(
            call_method(&class, "读", &["t", "missing", "def"]).unwrap(),
            "def"
        );
        let keys = call_method(&class, "读", &["t"]).unwrap();
        assert!(keys.contains("k1"), "keys={keys}");
        let tables = call_method(&class, "读", &[]).unwrap();
        assert!(tables.contains('t'), "tables={tables}");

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
        assert_eq!(ij["影响行数"], serde_json::json!(1));

        let sel = call_method(&class, "查询", &["SELECT data FROM t WHERE key=?", "k2"]).unwrap();
        let sj: serde_json::Value = serde_json::from_str(&sel).unwrap();
        assert_eq!(sj[0]["data"], serde_json::json!("v2"));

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

        assert_eq!(call_method(&class, "关闭", &[]).unwrap(), "true");
        assert!(call_method(&class, "写", &["t", "k3", "v3"]).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_object_supports_query_and_transactions() {
        let path = tmp_db("objtx");
        let conn = open_sqlite(std::path::Path::new(&path)).unwrap();
        let class = build_sqlite_class(store_handle(DbHandle::direct(conn)));
        call_method(&class, "执行", &["CREATE TABLE t(x INTEGER)"]).unwrap();

        assert_eq!(call_method(&class, "开始事务", &[]).unwrap(), "true");
        assert_eq!(call_method(&class, "事务状态", &[]).unwrap(), "true");
        call_method(&class, "执行", &["INSERT INTO t(x) VALUES (1)"]).unwrap();
        assert_eq!(call_method(&class, "回滚事务", &[]).unwrap(), "true");
        assert_eq!(call_method(&class, "事务状态", &[]).unwrap(), "false");

        let rows = call_method(&class, "查询", &["SELECT count(*) AS n FROM t"]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&rows).unwrap();
        assert_eq!(v[0]["n"], serde_json::json!(0));

        assert_eq!(call_method(&class, "开始事务", &[]).unwrap(), "true");
        call_method(&class, "保存点", &["sp1"]).unwrap();
        call_method(&class, "执行", &["INSERT INTO t(x) VALUES (2)"]).unwrap();
        call_method(&class, "回滚保存点", &["sp1"]).unwrap();
        call_method(&class, "释放保存点", &["sp1"]).unwrap();
        assert_eq!(call_method(&class, "提交事务", &[]).unwrap(), "true");

        let rows = call_method(&class, "查询", &["SELECT count(*) AS n FROM t"]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&rows).unwrap();
        assert_eq!(v[0]["n"], serde_json::json!(0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn session_lock_reports_same_thread_reentry() {
        let lock = SessionLock::new(1i32);
        let out = lock.with(|v| {
            *v += 1;
            lock.with(|_| Ok(()))
        });
        let e = out.expect_err("同一线程重入应报错");
        assert!(e.message.contains("数据库连接重入"), "msg={}", e.message);
        // 报错后锁已释放，同一连接可以继续使用。
        assert_eq!(lock.with(|v| Ok(*v)).unwrap(), 2);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn nested_session_transaction_uses_savepoints() {
        let mut s = SqliteSession::direct(Connection::open_in_memory().unwrap());
        s.begin().unwrap();
        s.conn().execute_batch("CREATE TABLE t(x INTEGER)").unwrap();
        s.conn().execute_batch("INSERT INTO t VALUES (1)").unwrap();
        s.begin().unwrap();
        s.conn().execute_batch("INSERT INTO t VALUES (2)").unwrap();
        assert_eq!(s.tx_stack.len(), 1);
        s.rollback().unwrap();
        let n: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "内层回滚只撤销保存点之后的写入");
        assert!(s.in_tx());
        s.begin().unwrap();
        s.conn().execute_batch("INSERT INTO t VALUES (3)").unwrap();
        s.commit().unwrap();
        s.commit().unwrap();
        let n: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        assert!(s.commit().is_err(), "没有活动事务时提交应报错");
    }
}
