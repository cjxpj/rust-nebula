//! 全局数据库。
//!
//! 进程级 SQLite（`<数据目录>/database/data.db`），内置函数
//! `$db_写/读/删除$`、控制面板「数据库浏览」、云工具、后台任务表共用。`fs_files`
//! 表承载键值，schema 为 `key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL`；
//! 本模块对齐该 schema。
//!
//! 本模块在 `data` 中存**带类型标签的文本**
//! （见 [`value_to_text`]），读回时还原为字符串/整数/浮点/布尔/列表/对象/空值，避免丢类型；
//! 无标签的旧数据（如面板直接编辑的值）一律按字符串读回，保持向后兼容。
//!
//! 线程安全：进程级**单连接**，`busy_timeout=5000ms`，
//! 由 `Mutex` 串行化；连接与解析出的路径绑定，路径变化（切换 `NEBULA_DATA`）时自动重开。

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use rusqlite::types::ValueRef;

use crate::value::Value;

/// 全局键值表名（固定表 `fs_files`）。
const GLOBAL_TABLE: &str = "fs_files";

/// 数据目录：`NEBULA_DATA` 优先，否则 `<cwd>/NebulaData`。
fn data_dir() -> std::path::PathBuf {
    match std::env::var("NEBULA_DATA") {
        Ok(p) if !p.trim().is_empty() => std::path::PathBuf::from(p),
        _ => std::path::PathBuf::from("NebulaData"),
    }
}

fn db_path() -> String {
    // 路径：<数据目录>/database/data.db
    let dir = data_dir().join("database");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("data.db").to_string_lossy().to_string()
}

/// 全局数据库文件路径（控制面板「数据库浏览」直接读这个文件）。
pub fn path() -> String {
    db_path()
}

/// 进程级共享连接：与打开时解析出的路径绑定，路径变化时重开。
struct Shared {
    path: String,
    conn: rusqlite::Connection,
}

fn shared() -> &'static Mutex<Option<Shared>> {
    static S: OnceLock<Mutex<Option<Shared>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 建表语句。
fn ensure_sql(table: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)",
        table
    )
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 打开（或复用）全局连接并执行闭包。
fn with_conn<T>(f: impl FnOnce(&rusqlite::Connection) -> Result<T, String>) -> Result<T, String> {
    let mut guard = shared().lock().unwrap_or_else(|e| e.into_inner());
    let want = db_path();
    let need_open = guard.as_ref().map(|s| s.path != want).unwrap_or(true);
    if need_open {
        *guard = None; // 先释放旧连接（Drop 关闭句柄）
        let conn =
            rusqlite::Connection::open(&want).map_err(|e| format!("打开全局数据库失败：{}", e))?;
        let _ = conn.busy_timeout(Duration::from_millis(5000));
        conn.execute(&ensure_sql(GLOBAL_TABLE), [])
            .map_err(|e| format!("初始化全局数据库失败：{}", e))?;
        *guard = Some(Shared { path: want, conn });
    }
    f(&guard.as_ref().unwrap().conn)
}

/// 合法表名：长度 1..=32 的 ASCII 字母/数字/下划线。
fn check_table(name: &str) -> Result<String, String> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ok {
        Ok(name.to_string())
    } else {
        Err(format!("非法表名：{}", name))
    }
}

/// SQLite 单元格 → 文本（TEXT/BLOB 按 UTF-8 丢失解码）。
fn cell_text(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => crate::util::fmt_float(f),
        ValueRef::Text(b) | ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    }
}

fn read_row(conn: &rusqlite::Connection, table: &str, key: &str) -> Option<String> {
    conn.query_row(
        &format!("SELECT data FROM \"{}\" WHERE key = ?1", table),
        [key],
        |r| Ok(cell_text(r.get_ref(0)?)),
    )
    .ok()
}

fn write_row(
    conn: &rusqlite::Connection,
    table: &str,
    key: &str,
    data: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO \"{}\" (key, data, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
            table
        ),
        rusqlite::params![key, data, now_secs()],
    )
    .map(|_| ())
}

fn list_keys(conn: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(&format!("SELECT key FROM \"{}\" ORDER BY key", table)) {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(v) = row.get_ref(0) {
                    out.push(cell_text(v));
                }
            }
        }
    }
    out
}

/// 读全局键（对应 `$db_读$` 的键值语义）；键不存在返回 `None`。
pub fn get(key: &str) -> Option<Value> {
    let text = with_conn(|c| Ok(read_row(c, GLOBAL_TABLE, key)))
        .ok()
        .flatten()?;
    Some(value_from_text(&text))
}

/// 写全局键（`data` 列存带类型标签文本）。
pub fn set(key: &str, v: Value) -> Result<(), String> {
    let text = value_to_text(&v);
    with_conn(|c| write_row(c, GLOBAL_TABLE, key, &text).map_err(|e| e.to_string()))
}

/// 删除全局键。
pub fn delete(key: &str) -> Result<(), String> {
    delete_in(GLOBAL_TABLE, key)
}

/// 按前缀列出键（空前缀列出全部），结果按 key 升序。
pub fn keys(prefix: &str) -> Vec<String> {
    with_conn(|c| Ok(list_keys(c, GLOBAL_TABLE)))
        .unwrap_or_default()
        .into_iter()
        .filter(|k| prefix.is_empty() || k.starts_with(prefix))
        .collect()
}

/// 删除指定表中的记录（供 `$db_删除 <表名> <key>$`）。
pub fn delete_in(table: &str, key: &str) -> Result<(), String> {
    let table = check_table(table)?;
    with_conn(|c| {
        c.execute(&ensure_sql(&table), [])
            .map_err(|e| e.to_string())?;
        c.execute(&format!("DELETE FROM \"{}\" WHERE key = ?1", table), [key])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
}

/// 值 → 存储文本：带类型标签，读回时可还原类型。
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => "n:".to_string(),
        Value::Bool(b) => format!("b:{}", b),
        Value::Int(i) => format!("i:{}", i),
        Value::Float(f) => format!("f:{}", f),
        Value::Str(s) => format!("s:{}", s),
        // 列表 / 对象 / 时间 / 字节 / 类与函数框：以 JSON 文本承载
        other => format!("j:{}", other.to_json()),
    }
}

/// 存储文本 → 值。带标签的按标签还原类型；无标签（旧数据/面板写入）按字符串返回。
pub fn value_from_text(t: &str) -> Value {
    if t.starts_with("n:") {
        return Value::Null;
    }
    if let Some(rest) = t.strip_prefix("b:") {
        return Value::Bool(rest == "true" || rest == "1");
    }
    if let Some(rest) = t.strip_prefix("i:") {
        return Value::Int(rest.parse().unwrap_or(0));
    }
    if let Some(rest) = t.strip_prefix("f:") {
        return Value::Float(rest.parse().unwrap_or(0.0));
    }
    if let Some(rest) = t.strip_prefix("s:") {
        return Value::Str(rest.to_string());
    }
    if let Some(rest) = t.strip_prefix("j:") {
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(rest) {
            return json_to_value(&j);
        }
        return Value::Str(rest.to_string());
    }
    Value::Str(t.to_string())
}

/// serde_json 值 → 运行时值（整数/浮点按 JSON 数值子类型区分，不丢类型）。
fn json_to_value(j: &serde_json::Value) -> Value {
    match j {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else if let Some(u) = n.as_u64() {
                if u <= i64::MAX as u64 {
                    Value::Int(u as i64)
                } else {
                    Value::Float(u as f64)
                }
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(a) => Value::list(a.iter().map(json_to_value).collect()),
        serde_json::Value::Object(o) => {
            let mut m: IndexMap<String, Value> = IndexMap::with_capacity(o.len());
            for (k, v) in o.iter() {
                m.insert(k.clone(), json_to_value(v));
            }
            Value::map(m)
        }
    }
}

// ===================== 通用 SQL（供云工具等服务端模块使用） =====================
//
// 云工具直接执行任意 SQL 建表/读写；Rust 全局连接由本模块独占，
// 故在此暴露一组通用 SQL 入口（同一进程级连接 + `Mutex` 串行化）。

/// SQL 绑定参数。
#[derive(Clone)]
pub enum SqlParam {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlParam {
    pub fn text(v: impl Into<String>) -> SqlParam {
        SqlParam::Text(v.into())
    }
    pub fn int(v: i64) -> SqlParam {
        SqlParam::Int(v)
    }
    pub fn blob(v: Vec<u8>) -> SqlParam {
        SqlParam::Blob(v)
    }
}

impl rusqlite::ToSql for SqlParam {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        use rusqlite::types::{ToSqlOutput, ValueRef};
        Ok(match self {
            SqlParam::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            SqlParam::Int(i) => ToSqlOutput::Borrowed(ValueRef::Integer(*i)),
            SqlParam::Real(f) => ToSqlOutput::Borrowed(ValueRef::Real(*f)),
            SqlParam::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
            SqlParam::Blob(b) => ToSqlOutput::Borrowed(ValueRef::Blob(b)),
        })
    }
}

/// 查询返回的单元格值（按列序，无列名）。
#[derive(Clone, Debug)]
pub enum SqlValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlValue {
    pub fn is_null(&self) -> bool {
        matches!(self, SqlValue::Null)
    }
    /// 按字符串读取（整数/浮点/文本/二进制一律转文本）。
    pub fn as_str(&self) -> String {
        match self {
            SqlValue::Null => String::new(),
            SqlValue::Int(i) => i.to_string(),
            SqlValue::Real(f) => crate::util::fmt_float(*f),
            SqlValue::Text(s) => s.clone(),
            SqlValue::Blob(b) => String::from_utf8_lossy(b).into_owned(),
        }
    }
    /// 按整数读取（文本/浮点尽力解析，失败为 0）。
    pub fn as_i64(&self) -> i64 {
        match self {
            SqlValue::Int(i) => *i,
            SqlValue::Real(f) => *f as i64,
            SqlValue::Text(s) => s.trim().parse().unwrap_or(0),
            SqlValue::Blob(_) | SqlValue::Null => 0,
        }
    }
    /// 按二进制读取（文本取其 UTF-8 字节）。
    pub fn as_blob(&self) -> Vec<u8> {
        match self {
            SqlValue::Blob(b) => b.clone(),
            SqlValue::Text(s) => s.clone().into_bytes(),
            SqlValue::Int(i) => i.to_string().into_bytes(),
            SqlValue::Real(f) => crate::util::fmt_float(*f).into_bytes(),
            SqlValue::Null => Vec::new(),
        }
    }
}

fn sql_value(v: ValueRef<'_>) -> SqlValue {
    match v {
        ValueRef::Null => SqlValue::Null,
        ValueRef::Integer(i) => SqlValue::Int(i),
        ValueRef::Real(f) => SqlValue::Real(f),
        ValueRef::Text(b) => SqlValue::Text(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Blob(b) => SqlValue::Blob(b.to_vec()),
    }
}

/// 执行一条写语句（INSERT/UPDATE/DELETE/DDL），返回受影响行数。
pub fn exec(sql: &str, params: &[SqlParam]) -> Result<usize, String> {
    with_conn(|c| {
        c.execute(sql, rusqlite::params_from_iter(params.iter()))
            .map_err(|e| e.to_string())
    })
}

/// 执行一段多语句 SQL（用于建表，忽略逐条错误由调用方按需处理）。
pub fn execute_batch(sql: &str) -> Result<(), String> {
    with_conn(|c| c.execute_batch(sql).map_err(|e| e.to_string()))
}

/// 执行查询，返回全部行（每行为按列序的值）。
pub fn query(sql: &str, params: &[SqlParam]) -> Result<Vec<Vec<SqlValue>>, String> {
    with_conn(|c| {
        let mut stmt = c.prepare(sql).map_err(|e| e.to_string())?;
        let ncols = stmt.column_count();
        let mut rows = stmt
            .query(rusqlite::params_from_iter(params.iter()))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let mut vals = Vec::with_capacity(ncols);
            for i in 0..ncols {
                vals.push(sql_value(row.get_ref(i).map_err(|e| e.to_string())?));
            }
            out.push(vals);
        }
        Ok(out)
    })
}

/// 执行查询并返回首行（无结果返回 `None`）。
pub fn query_row(sql: &str, params: &[SqlParam]) -> Result<Option<Vec<SqlValue>>, String> {
    Ok(query(sql, params)?.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 所有用例串行执行（共享进程级 `NEBULA_DATA` 环境变量与全局连接）。
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("nebula_globaldb_{}_{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn value_text_roundtrip_keeps_types() {
        let mut m: IndexMap<String, Value> = IndexMap::new();
        m.insert("整数".to_string(), Value::Int(7));
        m.insert("浮点".to_string(), Value::Float(2.5));
        m.insert(
            "列表".to_string(),
            Value::list(vec![Value::Int(1), Value::Str("x".into())]),
        );
        let cases = vec![
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(-42),
            Value::Float(1.5),
            Value::Str("hello".to_string()),
            Value::list(vec![
                Value::Int(1),
                Value::Str("a".into()),
                Value::Bool(false),
            ]),
            Value::map(m),
        ];
        for v in cases {
            let text = value_to_text(&v);
            let back = value_from_text(&text);
            assert_eq!(back.to_json(), v.to_json(), "往返失败：{}", text);
        }
    }

    #[test]
    fn untagged_text_reads_as_string() {
        // 旧数据 / 面板写入的裸文本按字符串返回
        assert_eq!(
            value_from_text("1").to_json(),
            Value::Str("1".to_string()).to_json()
        );
        assert_eq!(
            value_from_text("{\"a\":1}").to_json(),
            Value::Str("{\"a\":1}".to_string()).to_json()
        );
    }

    #[test]
    fn set_get_delete_keys_and_cross_connection() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("kv");
        std::env::set_var("NEBULA_DATA", &dir);

        set("system/启动次数", Value::Int(7)).unwrap();
        assert_eq!(
            get("system/启动次数").unwrap().to_json(),
            Value::Int(7).to_json()
        );
        assert!(get("system/不存在").is_none());

        // 类型往返（经数据库：写 → 读）
        set(
            "types/list",
            Value::list(vec![Value::Int(1), Value::Float(1.5), Value::Bool(true)]),
        )
        .unwrap();
        let mut m: IndexMap<String, Value> = IndexMap::new();
        m.insert("k".to_string(), Value::Str("v".into()));
        set("types/map", Value::map(m)).unwrap();
        assert_eq!(
            get("types/list").unwrap().to_json(),
            Value::list(vec![Value::Int(1), Value::Float(1.5), Value::Bool(true)]).to_json()
        );
        assert_eq!(
            get("types/map").unwrap().to_json()["k"],
            serde_json::json!("v")
        );

        // keys 前缀过滤
        set("a/1", Value::Int(1)).unwrap();
        set("a/2", Value::Int(2)).unwrap();
        set("b/1", Value::Int(3)).unwrap();
        assert_eq!(keys("a/"), vec!["a/1".to_string(), "a/2".to_string()]);
        assert!(keys("").contains(&"b/1".to_string()));

        // 跨连接可见 + 落盘（等价进程重启后重新打开）：
        // 另开一个连接直接读文件，验证数据确已提交到磁盘。
        {
            let conn = rusqlite::Connection::open(path()).unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT data FROM fs_files WHERE key = 'system/启动次数'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(raw, "i:7");
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM fs_files WHERE key LIKE 'a/%'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 2);
        }

        // 删除
        delete("a/1").unwrap();
        assert!(get("a/1").is_none());
        assert_eq!(keys("a/"), vec!["a/2".to_string()]);

        // 表级删除（`$db_删除 <表名> <key>$`）
        delete_in("fs_files", "b/1").unwrap();
        assert!(get("b/1").is_none());
        assert!(delete_in("bad name!", "x").is_err());

        std::env::remove_var("NEBULA_DATA");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
