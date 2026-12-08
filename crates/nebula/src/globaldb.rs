use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use rusqlite::types::ValueRef;

use crate::value::Value;

pub(crate) const GLOBAL_TABLE: &str = "fs_files";

/// 数据根：由宿主装载插件时下发（`<词库根>/_data`）。
///
/// 引擎在服务端形态下没有「应用目录」这个概念（`app_dir` 是进程工作目录），
/// 靠它把 `data.db` 和词库其他运行数据收到一处，而不是散落在工作目录的 `database/`。
static DATA_ROOT: OnceLock<String> = OnceLock::new();

/// 由插件装载时调用：传插件目录，内部取父目录 + `_data`，只认第一次。
pub fn set_data_root(plugin_path: &str) {
    let p = std::path::Path::new(plugin_path.trim());
    let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let root = parent.join("_data");
    let _ = DATA_ROOT.set(root.to_string_lossy().into_owned());
}

/// 数据目录：插件下发过数据根就用它，否则回退应用工作目录。
fn data_dir() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(dir) = test_dir_override().lock().unwrap().clone() {
        return std::path::PathBuf::from(dir);
    }
    if let Some(root) = DATA_ROOT.get() {
        return std::path::PathBuf::from(root);
    }
    crate::layout::app_dir_path()
}

#[cfg(test)]
fn test_dir_override() -> &'static Mutex<Option<String>> {
    static D: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(None))
}

fn db_path() -> String {
    let dir = data_dir().join("database");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("data.db").to_string_lossy().to_string()
}

/// 全局数据库文件路径（控制面板「数据库浏览」直接读这个文件）。
pub fn path() -> String {
    db_path()
}

struct Shared {
    path: String,
    conn: rusqlite::Connection,
}

fn shared() -> &'static Mutex<Option<Shared>> {
    static S: OnceLock<Mutex<Option<Shared>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 关闭全局数据库连接（停机钩子调用）：丢弃连接即关闭文件句柄；幂等。
pub fn close() {
    let mut guard = shared().lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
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
        *guard = None;
        let conn =
            rusqlite::Connection::open(&want).map_err(|e| format!("打开全局数据库失败：{}", e))?;
        let _ = conn.busy_timeout(Duration::from_millis(5000));
        crate::db_pool::apply_pragmas(&conn, true);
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

/// 读全局键（对应 $db_读$ 的键值语义）；键不存在返回 None。
pub fn get(key: &str) -> Option<Value> {
    let text = with_conn(|c| Ok(read_row(c, GLOBAL_TABLE, key)))
        .ok()
        .flatten()?;
    Some(value_from_text(&text))
}

/// 写全局键（data 列存带类型标签文本）。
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

/// 按前缀导出键与值（一次查表，供排名 / 统计这类需要全量的场景）。
///
/// 逐键 `get` 会变成 N 次查表；这里把边界压到 1 次，结果按 key 升序。
pub fn snapshot(prefix: &str) -> Vec<(String, Value)> {
    with_conn(|c| Ok(list_pairs(c, GLOBAL_TABLE)))
        .unwrap_or_default()
        .into_iter()
        .filter(|(k, _)| prefix.is_empty() || k.starts_with(prefix))
        .map(|(k, text)| (k, value_from_text(&text)))
        .collect()
}

fn list_pairs(conn: &rusqlite::Connection, table: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let sql = format!("SELECT key, data FROM \"{}\" ORDER BY key", table);
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                if let (Ok(k), Ok(d)) = (row.get_ref(0), row.get_ref(1)) {
                    out.push((cell_text(k), cell_text(d)));
                }
            }
        }
    }
    out
}

/// 删除指定表中的记录（供 $db_删除 <表名> <key>$）。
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

/// 执行查询并返回首行（无结果返回 None）。
pub fn query_row(sql: &str, params: &[SqlParam]) -> Result<Option<Vec<SqlValue>>, String> {
    Ok(query(sql, params)?.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        *test_dir_override().lock().unwrap() = Some(dir.to_string_lossy().into_owned());

        set("system/启动次数", Value::Int(7)).unwrap();
        assert_eq!(
            get("system/启动次数").unwrap().to_json(),
            Value::Int(7).to_json()
        );
        assert!(get("system/不存在").is_none());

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

        set("a/1", Value::Int(1)).unwrap();
        set("a/2", Value::Int(2)).unwrap();
        set("b/1", Value::Int(3)).unwrap();
        assert_eq!(keys("a/"), vec!["a/1".to_string(), "a/2".to_string()]);
        assert!(keys("").contains(&"b/1".to_string()));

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

        delete("a/1").unwrap();
        assert!(get("a/1").is_none());
        assert_eq!(keys("a/"), vec!["a/2".to_string()]);

        delete_in("fs_files", "b/1").unwrap();
        assert!(get("b/1").is_none());
        assert!(delete_in("bad name!", "x").is_err());

        *test_dir_override().lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同一个契约，两个后端跑同一套断言（这里跑桌面后端，内存后端见 storage 的测试）。
    #[test]
    fn global_backend_satisfies_storage_contract() {
        use crate::storage::Backend;

        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("backend");
        *test_dir_override().lock().unwrap() = Some(dir.to_string_lossy().into_owned());

        let be = crate::storage::GlobalBackend;
        assert!(!be.volatile());
        assert!(be.get("k/缺失").is_none());

        be.put("k/a", &Value::Int(1)).unwrap();
        be.put("k/b", &Value::Str("二".into())).unwrap();
        be.put("other/x", &Value::Int(9)).unwrap();

        assert_eq!(be.get("k/a").unwrap().to_json(), Value::Int(1).to_json());
        assert_eq!(
            be.get("k/b").unwrap().to_json(),
            Value::Str("二".to_string()).to_json()
        );
        assert_eq!(be.keys("k/"), vec!["k/a".to_string(), "k/b".to_string()]);
        assert_eq!(be.snapshot("k/").len(), 2);

        be.del("k/a").unwrap();
        assert!(be.get("k/a").is_none());
        assert_eq!(be.keys("k/"), vec!["k/b".to_string()]);

        *test_dir_override().lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旧 `money` 表的数据在迁移后必须原样可读，且重复迁移不叠加。
    #[test]
    fn legacy_money_table_migrates_into_kv_once() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("money_migrate");
        *test_dir_override().lock().unwrap() = Some(dir.to_string_lossy().into_owned());

        execute_batch(
            "CREATE TABLE money (type TEXT NOT NULL, account TEXT NOT NULL, \
             balance INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (type, account))",
        )
        .unwrap();
        execute_batch("INSERT INTO money(type, account, balance) VALUES('金币','甲',100)").unwrap();
        execute_batch("INSERT INTO money(type, account, balance) VALUES('金币','乙',-5)").unwrap();

        crate::builtins::money::migrate_legacy().unwrap();

        let key = "money/金币\u{1f}甲";
        assert_eq!(get(key).unwrap().to_json(), Value::Int(100).to_json());
        assert_eq!(
            get("money/金币\u{1f}乙").unwrap().to_json(),
            Value::Int(-5).to_json()
        );
        assert_eq!(snapshot("money/").len(), 2);

        // 幂等：再跑一次不会把余额翻倍，也不会丢标记。
        crate::builtins::money::migrate_legacy().unwrap();
        assert_eq!(get(key).unwrap().to_json(), Value::Int(100).to_json());
        assert_eq!(snapshot("money/").len(), 2);

        *test_dir_override().lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
