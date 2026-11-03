use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use mysql::consts::{ColumnFlags, ColumnType};
use mysql::prelude::Queryable;
use mysql::{Params, Value as MysqlValue};
use regex::Regex;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::{err, reg};
use crate::db_pool::PooledConn;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::mysql_pool::{self, Lease};
use crate::util::any_to_string;
use crate::value::{ErrorValue, Val, Value};

/// SQLite 会话：一条连接 + 事务/保存点状态，整体由句柄内的会话锁保护。
///
/// 连接在 打开数据库 时从池里取得，句柄关闭（或最后一个引用丢弃）时归还；
/// 事务期间所有语句固定使用这一条连接，不会从池里另取。
pub(crate) struct SqliteSession {
    conn: SqliteConn,
    /// 引擎自动保存点序号（嵌套事务用）。
    savepoint_seq: u64,
    /// 嵌套事务对应的保存点栈；空表示只有最外层 BEGIN。
    tx_stack: Vec<String>,
}

/// 会话持有的连接：池化连接（文件库）或独立连接（:内存: 与单元测试）。
enum SqliteConn {
    Pooled(PooledConn),
    Direct(Connection),
}

impl SqliteSession {
    fn pooled(conn: PooledConn) -> SqliteSession {
        SqliteSession {
            conn: SqliteConn::Pooled(conn),
            savepoint_seq: 0,
            tx_stack: Vec::new(),
        }
    }

    fn direct(conn: Connection) -> SqliteSession {
        SqliteSession {
            conn: SqliteConn::Direct(conn),
            savepoint_seq: 0,
            tx_stack: Vec::new(),
        }
    }

    fn conn(&self) -> &Connection {
        match &self.conn {
            SqliteConn::Pooled(c) => c.conn(),
            SqliteConn::Direct(c) => c,
        }
    }

    /// 是否处于事务中（含引擎记录的嵌套层）。
    fn in_tx(&self) -> bool {
        !self.conn().is_autocommit() || !self.tx_stack.is_empty()
    }

    /// 开始事务；已在事务中时改用保存点实现嵌套（不报错、不换连接）。
    fn begin(&mut self) -> Result<()> {
        if self.conn().is_autocommit() {
            {
                let conn = self.conn();
                conn.execute_batch("BEGIN")
                    .map_err(|e| database_error(format!("开始事务失败：{e}")))?;
            }
            self.tx_stack.clear();
            self.savepoint_seq = 0;
            return Ok(());
        }
        self.savepoint_seq += 1;
        let name = format!("nebula_sp_{}", self.savepoint_seq);
        {
            let conn = self.conn();
            conn.execute_batch(&format!("SAVEPOINT {name}"))
                .map_err(|e| database_error(format!("开始事务失败：{e}")))?;
        }
        self.tx_stack.push(name);
        Ok(())
    }

    /// 提交事务：嵌套层释放保存点，最外层提交。
    fn commit(&mut self) -> Result<()> {
        if self.conn().is_autocommit() {
            self.tx_stack.clear();
            return Err(database_error("没有活动事务"));
        }
        if let Some(name) = self.tx_stack.pop() {
            let conn = self.conn();
            conn.execute_batch(&format!("RELEASE SAVEPOINT {name}"))
                .map_err(|e| database_error(format!("提交事务失败：{e}")))?;
            return Ok(());
        }
        let conn = self.conn();
        conn.execute_batch("COMMIT")
            .map_err(|e| database_error(format!("提交事务失败：{e}")))?;
        Ok(())
    }

    /// 回滚事务：嵌套层回滚到保存点后释放，最外层整体回滚。
    fn rollback(&mut self) -> Result<()> {
        if self.conn().is_autocommit() {
            self.tx_stack.clear();
            return Err(database_error("没有活动事务"));
        }
        if let Some(name) = self.tx_stack.pop() {
            let conn = self.conn();
            conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {name}"))
                .map_err(|e| database_error(format!("回滚事务失败：{e}")))?;
            conn.execute_batch(&format!("RELEASE SAVEPOINT {name}"))
                .map_err(|e| database_error(format!("回滚事务失败：{e}")))?;
            return Ok(());
        }
        let conn = self.conn();
        conn.execute_batch("ROLLBACK")
            .map_err(|e| database_error(format!("回滚事务失败：{e}")))?;
        Ok(())
    }
}

/// 数据库句柄：一个句柄对应一条 SQLite 或 MySQL 连接。
///
/// 句柄表只保存 Arc；查询时先在表里换出 Arc 再释放表锁，同一句柄的并发由会话锁串行化，
/// 不同句柄之间互不阻塞。
pub(crate) struct DbHandle {
    sqlite: Option<SqliteTarget>,
    mysql: Option<SessionLock<MysqlState>>,
    /// 该句柄占用的 MySQL 池键（不含密码明文）；非 MySQL 句柄为 None。
    mysql_key: Option<String>,
}

struct SqliteTarget {
    session: SessionLock<SqliteSession>,
    /// 池化连接的池；:内存: 数据库为 None。
    pool: Option<Arc<crate::db_pool::SqlitePool>>,
}

impl DbHandle {
    fn sqlite(session: SqliteSession, pool: Option<Arc<crate::db_pool::SqlitePool>>) -> DbHandle {
        DbHandle {
            sqlite: Some(SqliteTarget {
                session: SessionLock::new(session),
                pool,
            }),
            mysql: None,
            mysql_key: None,
        }
    }

    /// 独立连接句柄（:内存: 数据库与单元测试）。
    fn direct(conn: Connection) -> DbHandle {
        DbHandle::sqlite(SqliteSession::direct(conn), None)
    }

    fn mysql(state: MysqlState, key: String) -> DbHandle {
        DbHandle {
            sqlite: None,
            mysql: Some(SessionLock::new(state)),
            mysql_key: Some(key),
        }
    }

    /// 该句柄占用的 MySQL 池键（不是 MySQL 句柄时为 None）。
    fn mysql_pool_key(&self) -> Option<&str> {
        self.mysql_key.as_deref()
    }

    /// 该句柄占用的连接池键（:内存: 为 None）。
    fn pool_key(&self) -> Option<crate::db_pool::PoolKey> {
        let target = self.sqlite.as_ref()?;
        target.pool.as_ref().map(|p| p.key().clone())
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

struct MysqlState {
    /// 从有界连接池借出的连接；句柄关闭时归还（事务中先回滚）。
    conn: Lease<mysql::Conn>,
    db_name: String,
    /// 是否处于显式事务中；MySQL 没有 SQLite 的 is_autocommit 查询。
    in_tx: bool,
}

impl Drop for MysqlState {
    fn drop(&mut self) {
        if !self.in_tx {
            return;
        }
        // 绝不复用脏连接：句柄关闭时仍在事务中，先回滚再归还。
        let _ = self.conn.exec_drop("ROLLBACK", ());
        crate::logger::log(
            crate::logger::Level::Error,
            "mysql_pool",
            &format!(
                "MySQL 连接归还时仍有未提交事务，已强制回滚：{}",
                self.conn.label()
            ),
            &[],
        );
    }
}

const DB_HANDLE_KEY: &str = "_db_句柄_";
const DB_KIND_KEY: &str = "_db_类型_";
const MAX_QUERY_ROWS: usize = 10_000;

/// 数据库操作的取消检查点：已取消时返回「执行已取消」数据库错误。
fn cancel_check() -> Result<()> {
    crate::cancel::check().map_err(database_error)
}

/// SQLite 进度回调的检查间隔（SQLite 虚拟机指令数）。
const CANCEL_PROGRESS_OPS: std::os::raw::c_int = 1000;

/// SQLite 进度回调：已取消时返回非 0，SQLite 用 SQLITE_INTERRUPT 终止当前语句。
unsafe extern "C" fn cancel_progress(_: *mut std::os::raw::c_void) -> std::os::raw::c_int {
    if crate::cancel::is_cancelled() {
        1
    } else {
        0
    }
}

/// 语句执行期间的 SQLite 进度回调守卫；Drop 清除回调，后续查询不受影响。
///
/// rusqlite 0.32 的 `Connection::progress_handler` 需要 `hooks` 特性，本 crate 未启用，
/// 这里直接调用其底层 C API（与 rusqlite hooks 的实现一致）。
struct SqliteCancelGuard {
    db: *mut rusqlite::ffi::sqlite3,
}

impl SqliteCancelGuard {
    fn install(conn: &Connection) -> Self {
        // SAFETY: handle() 只返回连接持有的 sqlite3 指针；guard 存活期间连接由
        // 句柄的会话锁独占且不会关闭。回调不捕获状态，只读线程局部取消令牌。
        let db = unsafe { conn.handle() };
        unsafe {
            rusqlite::ffi::sqlite3_progress_handler(
                db,
                CANCEL_PROGRESS_OPS,
                Some(cancel_progress),
                std::ptr::null_mut(),
            );
        }
        Self { db }
    }
}

impl Drop for SqliteCancelGuard {
    fn drop(&mut self) {
        // SAFETY: db 来自 install()，guard 存活期间连接未关闭。
        unsafe {
            rusqlite::ffi::sqlite3_progress_handler(self.db, 0, None, std::ptr::null_mut());
        }
    }
}

/// SQLite 语句是否被 SQLITE_INTERRUPT 打断（进度回调返回非 0 的唯一结果）。
fn is_sqlite_interrupt(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::OperationInterrupted
    )
}

/// 语句执行错误：被取消（SQLITE_INTERRUPT）时统一返回「执行已取消」，其它错误保留动作前缀。
fn sqlite_stmt_error(action: &str, e: &rusqlite::Error) -> crate::error::EngineError {
    if is_sqlite_interrupt(e) {
        database_error("执行已取消")
    } else {
        database_error(format!("{action}：{e}"))
    }
}

/// 取消中且需要把错误返回给调用方（对象方法的 JSON 错误通道不能吞掉取消）。
fn cancelled_error() -> Option<crate::error::EngineError> {
    if crate::cancel::is_cancelled() {
        Some(database_error("执行已取消"))
    } else {
        None
    }
}

/// 从参数值解析数据库句柄 id：整数句柄（旧式）或 打开sqlite/创建mysql 返回的对象。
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
///
/// 句柄表只在查找时加锁：换出 Arc 后立即释放表锁，查询不会被别的句柄阻塞。
/// 连接是固定的：句柄自 打开数据库 起就持有同一条连接，事务中的语句不会从池里另取。
fn with_sqlite<T>(id: i64, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    with_sqlite_session(id, |s| f(s.conn()))
}

/// 在 sqlite 会话上执行闭包（事务/保存点操作需要读写会话状态）。
fn with_sqlite_session<T>(id: i64, f: impl FnOnce(&mut SqliteSession) -> Result<T>) -> Result<T> {
    let Some(h) = handle_arc(id) else {
        return Err(err("未打开数据库"));
    };
    let Some(target) = h.sqlite.as_ref() else {
        return Err(err("未打开数据库"));
    };
    target.session.with(f)
}

/// 在 mysql 句柄上执行闭包（未找到句柄时报「未找到MySQL连接」）。
fn with_mysql<T>(id: i64, f: impl FnOnce(&mut MysqlState) -> Result<T>) -> Result<T> {
    let Some(h) = handle_arc(id) else {
        return Err(err("未找到MySQL连接"));
    };
    let Some(session) = h.mysql.as_ref() else {
        return Err(err("未找到MySQL连接"));
    };
    session.with(f)
}

fn handles() -> &'static Mutex<HashMap<i64, Arc<DbHandle>>> {
    static H: OnceLock<Mutex<HashMap<i64, Arc<DbHandle>>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从句柄表换出一个句柄；调用方拿到 Arc 后表锁已释放。
fn handle_arc(id: i64) -> Option<Arc<DbHandle>> {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
}

fn next_handle_id() -> i64 {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

fn store_handle(h: DbHandle) -> i64 {
    let id = next_handle_id();
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, Arc::new(h));
    id
}

fn close_handle(id: i64) -> bool {
    let removed = handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    let Some(h) = removed else {
        return false;
    };
    let key = h.pool_key();
    let mysql_key = h.mysql_pool_key().map(str::to_string);
    // 表锁已释放：归还连接（脏事务回滚 + 健康检查）可能耗时，不能占着句柄表。
    drop(h);
    if let Some(key) = key {
        let still_open = {
            let g = handles().lock().unwrap_or_else(|e| e.into_inner());
            g.values().any(|x| x.pool_key().as_ref() == Some(&key))
        };
        if !still_open {
            crate::db_pool::close_idle_for(&key);
        }
    }
    if let Some(key) = mysql_key {
        let still_open = {
            let g = handles().lock().unwrap_or_else(|e| e.into_inner());
            g.values().any(|x| x.mysql_pool_key() == Some(key.as_str()))
        };
        if !still_open {
            crate::mysql_pool::close_idle_for(&key);
        }
    }
    true
}

/// 关闭全部数据库连接（停机钩子调用）：清空句柄表并关闭池中的空闲连接，返回句柄数。
///
/// 连接在 DbHandle 被丢弃时归还连接池；未处于事务中的连接直接复用，事务中的连接
/// 在归还前强制回滚。幂等。
pub(crate) fn close_all() -> usize {
    let drained: Vec<Arc<DbHandle>> = {
        let mut guard = handles().lock().unwrap_or_else(|e| e.into_inner());
        let drained = std::mem::take(&mut *guard);
        drained.into_values().collect()
    };
    let count = drained.len();
    // 先放掉句柄表，再丢弃句柄（归还连接、回滚脏事务可能耗时）。
    drop(drained);
    let _ = crate::db_pool::close_all_idle();
    let _ = crate::mysql_pool::close_all_idle();
    count
}

const FS_TABLE: &str = "fs_files";

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 当前词库路径（_词库路径_ 为原始键，须用 get_raw 读取）。
fn dic_path_of(d: &DicInputs) -> String {
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    }
}

/// 词库根目录：取 _词库路径_ 的父目录，缺失时用当前工作目录。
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

/// 账号数据库目录：词库位于账号目录内时取 <账号>/<账号数据库目录>（由宿主的账号布局下发）， 否则退化为 <词库根>/database。
fn database_dir(d: &DicInputs) -> PathBuf {
    let dic_path = dic_path_of(d);
    if let Some(account) = crate::layout::account_root_of(&dic_path) {
        return Path::new(&account).join(crate::layout::account_layout().database_dir);
    }
    dic_root_dir(d).join("database")
}

/// 打开文件库连接（走连接池的建连路径，保证池内外 pragma 一致）。
fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    crate::db_pool::open_connection(path)
}

fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    crate::db_pool::apply_pragmas(&conn, false);
    Ok(conn)
}

/// 解析「读sqlite / 写sqlite」的相对数据库路径（限定在账号数据库目录内，拒绝绝对路径与 ..）。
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

/// 打开当前词库的账号数据库（data.db）；db_* / 经济系统共用。
fn open_dic_db(d: &DicInputs) -> Result<Connection> {
    let base = database_dir(d);
    std::fs::create_dir_all(&base).map_err(|e| err(format!("数据库初始化失败: {}", e)))?;
    open_sqlite(&base.join("data.db")).map_err(|e| err(format!("数据库初始化失败: {}", e)))
}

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

/// namespace/key 组合。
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

fn db_delete_fs(d: &mut DicInputs) -> Result<Value> {
    crate::globaldb::delete(&d.inputs.string(1)).map_err(|e| err(e))?;
    Ok(Value::Str(String::new()))
}

#[derive(Debug, Clone)]
pub struct SqliteTable {
    pub name: String,
    pub kind: String,
    pub sql: String,
}

#[derive(Debug, Clone)]
pub struct SqliteQuery {
    pub is_query: bool,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub editable: bool,
    pub table: String,
    pub rows_affected: i64,
    pub last_insert_id: i64,
}

/// 打开 SQLite 连接（设置 5s busy_timeout；沿用引擎统一的 pragma 加固）。
fn open_conn(path: &str) -> Result<Connection> {
    let conn = crate::db_pool::open_connection(std::path::Path::new(path))
        .map_err(|e| err(format!("数据库打开失败: {}", e)))?;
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

/// 在跳过字符串/引号标识符/方括号标识符/注释与括号嵌套的前提下，定位首个最外层关键词， 返回其字节偏移。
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

/// 在 SELECT（及可选 DISTINCT/ALL 修饰符）之后插入 rowid AS "_nbid" 别名列。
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

/// 执行查询并收集列名与行（最多 max_rows 行）。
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

/// 对 SQLite 数据库执行 SQL： limit <= 0 时默认取 1000 行，offset < 0 视为 0；offset/limit 用于行级分页 （前端 SQL 内嵌 LIMIT/OFFSET，故插件通常传 0, 0）。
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

/// 更新单个单元格：通过 pk_column（默认 rowid）参数化定位行。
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

/// 索引 start 起的入参 → sqlite 绑定值（文本）。
fn sqlite_params(d: &DicInputs, start: usize) -> Vec<SqlValue> {
    let mut out = Vec::new();
    for i in start..=d.inputs.len() {
        out.push(SqlValue::Text(any_to_string(&d.inputs.get_cloned(i))));
    }
    out
}

/// 索引 start 起的入参 → mysql 绑定值（文本）。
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

/// mysql 值 → JSON（执行/查询结果行用）。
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

fn sqlite_method_write(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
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
    cancel_check()?;
    let n = d.inputs.len();
    let raw_table = d.inputs.string(1);
    let key = d.inputs.string(2);
    let default = d.inputs.string(3);
    with_sqlite(id, |conn| {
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
        if n == 1 {
            let Ok(table) = normalize_table_name(&raw_table) else {
                return Ok(str_list_json(Vec::new()));
            };
            return Ok(str_list_json(fs_keys(conn, &table)));
        }
        let Ok(table) = normalize_table_name(&raw_table) else {
            return Ok(Value::Str(default));
        };
        match fs_read(conn, &table, &key) {
            Some(v) => Ok(Value::Str(v)),
            None => Ok(Value::Str(default)),
        }
    })
}

/// 沙箱下禁止会越过数据库文件边界的 SQL 语句。
#[cfg(test)]
mod sql_guard_tests {
    use super::sqlite_sql_denied;

    #[test]
    fn denies_cross_file_sql_in_sandbox() {
        assert_eq!(
            sqlite_sql_denied("ATTACH DATABASE '/tmp/x' AS x"),
            Some("ATTACH")
        );
        assert_eq!(sqlite_sql_denied("  vacuum into '/tmp/x'"), Some("VACUUM"));
        assert_eq!(
            sqlite_sql_denied("SELECT load_extension('x')"),
            Some("load_extension")
        );
        assert_eq!(sqlite_sql_denied("SELECT * FROM t"), None);
    }
}

fn sqlite_sql_denied(sql: &str) -> Option<&'static str> {
    let mut word = String::new();
    let check = |w: &str| -> Option<&'static str> {
        match w {
            "ATTACH" => Some("ATTACH"),
            "DETACH" => Some("DETACH"),
            "VACUUM" => Some("VACUUM"),
            "LOAD_EXTENSION" => Some("load_extension"),
            _ => None,
        }
    };
    for ch in sql.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch.to_ascii_uppercase());
        } else if !word.is_empty() {
            if let Some(hit) = check(&word) {
                return Some(hit);
            }
            word.clear();
        }
    }
    None
}

fn sqlite_method_exec(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let sqlr = d.inputs.string(1);
    if crate::sandbox::active() {
        if let Some(hit) = sqlite_sql_denied(&sqlr) {
            return Ok(Value::Str(sql_res_json(
                &format!("沙箱模式禁止执行 SQL：{hit}"),
                0,
                0,
                None,
            )));
        }
    }
    let is_query = sqlr.trim().to_uppercase().starts_with("SELECT");
    let params = sqlite_params(d, 2);
    with_sqlite(id, |conn| {
        let _cancel = SqliteCancelGuard::install(conn);
        let mut stmt = match conn.prepare(&sqlr) {
            Ok(s) => s,
            Err(e) => {
                if let Some(c) = cancelled_error() {
                    return Err(c);
                }
                return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None)));
            }
        };
        if is_query {
            let cols: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
            let mut rows = match stmt.query(params_from_iter(params)) {
                Ok(r) => r,
                Err(e) => {
                    if let Some(c) = cancelled_error() {
                        return Err(c);
                    }
                    return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None)));
                }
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
                                    if let Some(c) = cancelled_error() {
                                        return Err(c);
                                    }
                                    return Ok(Value::Str(sql_res_json(
                                        &e.to_string(),
                                        0,
                                        0,
                                        None,
                                    )));
                                }
                            }
                        }
                        data.push(serde_json::Value::Object(m));
                    }
                    Ok(None) => break,
                    Err(e) => {
                        if let Some(c) = cancelled_error() {
                            return Err(c);
                        }
                        return Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None)));
                    }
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
                Err(e) => {
                    if let Some(c) = cancelled_error() {
                        return Err(c);
                    }
                    Ok(Value::Str(sql_res_json(&e.to_string(), 0, 0, None)))
                }
            }
        }
    })
}

fn sqlite_method_delete(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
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
    cancel_check()?;
    let n = d.inputs.len();
    let (db_name, sqlr, bind_start) = if n >= 2 {
        (d.inputs.string(1), d.inputs.string(2), 3)
    } else {
        (String::new(), d.inputs.string(1), 2)
    };
    let is_query = sqlr.trim().to_uppercase().starts_with("SELECT");
    let params = mysql_params(d, bind_start);
    let out = with_mysql(id, |st| {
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
    })?;
    // MySQL 语句发出后无法中途打断：返回后再确认取消，取消时丢弃本次结果。
    cancel_check()?;
    Ok(out)
}

fn mysql_method_write(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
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
    cancel_check()?;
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
    cancel_check()?;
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

/// 关闭：释放句柄。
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
    local.set_raw(DB_KIND_KEY, Value::Str("sqlite".to_string()));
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
    local.set_raw(DB_KIND_KEY, Value::Str("mysql".to_string()));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

/// MySQL TLS 模式。默认 verify-full：加密 + 校验证书链 + 校验主机名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MysqlTlsMode {
    VerifyFull,
    VerifyCa,
    Disabled,
}

impl MysqlTlsMode {
    /// 池键与日志里的稳定名字（不随输入别名变化）。
    fn as_str(self) -> &'static str {
        match self {
            MysqlTlsMode::VerifyFull => "verify-full",
            MysqlTlsMode::VerifyCa => "verify-ca",
            MysqlTlsMode::Disabled => "disabled",
        }
    }
}

/// 解析创建mysql 的第 4 个参数。空值表示默认 verify-full。
/// disabled 只有在 settings::MYSQL_ALLOW_PLAINTEXT 为 true 时才允许，避免静默明文。
fn parse_mysql_tls_mode(raw: &str, allow_plaintext: bool) -> Result<MysqlTlsMode> {
    let mode = raw.trim().to_ascii_lowercase();
    match mode.as_str() {
        "" | "verify-full" | "verify_full" | "full" | "strict" => Ok(MysqlTlsMode::VerifyFull),
        "verify-ca" | "verify_ca" | "ca" => Ok(MysqlTlsMode::VerifyCa),
        "disabled" | "disable" | "off" | "none" | "plaintext" => {
            if allow_plaintext {
                Ok(MysqlTlsMode::Disabled)
            } else {
                Err(err(
                    "MySQL 禁止明文连接：如确需关闭 TLS，请在 settings.rs 打开 MYSQL_ALLOW_PLAINTEXT，并在第 4 个参数写 disabled",
                ))
            }
        }
        other => Err(err(format!(
            "未知的 MySQL TLS 模式：{}（支持 verify-full、verify-ca、disabled）",
            other
        ))),
    }
}

/// 根据模式与可选根证书生成 SslOpts；None 表示不启用 TLS（仅 disabled）。
fn mysql_ssl_opts(mode: MysqlTlsMode, root_cert: &str) -> Option<mysql::SslOpts> {
    if mode == MysqlTlsMode::Disabled {
        return None;
    }
    let mut ssl = mysql::SslOpts::default();
    let root = root_cert.trim();
    if !root.is_empty() {
        ssl = ssl.with_root_cert_path(Some(std::path::PathBuf::from(root)));
    }
    if mode == MysqlTlsMode::VerifyCa {
        // 仍然校验证书链，但跳过主机名匹配；用于证书 SAN 与连接地址不一致的旧部署。
        ssl = ssl.with_danger_skip_domain_validation(true);
    }
    Some(ssl)
}

/// 拆分 MySQL 地址：host / host:port / [IPv6]:port / 裸 IPv6。端口默认 3306。
fn mysql_host_port(raw: &str) -> (String, u16) {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = rest[..end].to_string();
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(3306);
            return (host, port);
        }
    }
    if s.matches(':').count() == 1 {
        if let Some((h, p)) = s.rsplit_once(':') {
            if let Ok(port) = p.parse::<u16>() {
                return (h.to_string(), port);
            }
        }
    }
    (s.to_string(), 3306)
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
fn database_error(msg: impl Into<String>) -> crate::error::EngineError {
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
        Value::Int(i) => Ok(Bind::Int(*i)),
        Value::Float(f) => Ok(Bind::Float(*f)),
        Value::Str(s) => Ok(Bind::Text(s.clone())),
        Value::Bytes(b) => Ok(Bind::Bytes(b.to_vec())),
        Value::Time(_) => Ok(Bind::Text(any_to_string(v))),
        _ => Err("数据库参数只支持空、布尔、整数、浮点、文本、字节".to_string()),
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
                    out.push(bind_from_value(v)?);
                }
                return Ok(BindSet::Positional(out));
            }
            Value::Map(m) => {
                let mut out = IndexMap::new();
                for (k, v) in m.iter() {
                    out.insert(k.clone(), bind_from_value(v)?);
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

fn sql_value(b: &Bind) -> SqlValue {
    match b {
        Bind::Null => SqlValue::Null,
        Bind::Int(i) => SqlValue::Integer(*i),
        Bind::Float(f) => SqlValue::Real(*f),
        Bind::Text(s) => SqlValue::Text(s.clone()),
        Bind::Bytes(v) => SqlValue::Blob(v.clone()),
    }
}

fn mysql_value(b: &Bind) -> MysqlValue {
    match b {
        Bind::Null => MysqlValue::NULL,
        Bind::Int(i) => MysqlValue::Int(*i),
        Bind::Float(f) => MysqlValue::Double(*f),
        Bind::Text(s) => MysqlValue::from(s.clone()),
        Bind::Bytes(v) => MysqlValue::Bytes(v.clone()),
    }
}

fn cell_to_value(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(b) => Value::Str(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Blob(b) => Value::Bytes(Arc::new(b.to_vec())),
    }
}

fn mysql_cell_to_value(v: &MysqlValue, ty: ColumnType, flags: ColumnFlags) -> Value {
    match v {
        MysqlValue::NULL => Value::Null,
        MysqlValue::Bytes(b) => {
            // TEXT 与 BLOB 在驱动里都是 Bytes，用列上的 BINARY/BLOB 标记区分。
            let binary = flags.contains(ColumnFlags::BINARY_FLAG)
                || matches!(ty, ColumnType::MYSQL_TYPE_GEOMETRY);
            if binary {
                Value::Bytes(Arc::new(b.clone()))
            } else {
                Value::Str(String::from_utf8_lossy(b).into_owned())
            }
        }
        MysqlValue::Int(i) => Value::Int(*i),
        MysqlValue::UInt(u) => match i64::try_from(*u) {
            Ok(i) => Value::Int(i),
            Err(_) => Value::Float(*u as f64),
        },
        MysqlValue::Float(f) => Value::Float(*f as f64),
        MysqlValue::Double(f) => Value::Float(*f),
        MysqlValue::Date(..) | MysqlValue::Time(..) => Value::Str(mysql_value_text(v)),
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

fn open_sqlite_value(d: &DicInputs, raw: &str, fail: &str) -> Result<Value> {
    let in_memory = raw.is_empty() || raw == ":内存:" || raw.eq_ignore_ascii_case(":memory:");
    if in_memory {
        return match open_memory() {
            Ok(c) => Ok(build_sqlite_class(store_handle(DbHandle::direct(c)))),
            Err(_) => Ok(Value::Str(fail.to_string())),
        };
    }
    let path = Path::new(raw);
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let base = database_dir(d);
        base.join(raw)
    };
    // 文件库的每条句柄独占一条池化连接，事务固定在这条连接上。
    match crate::db_pool::acquire_for(&full) {
        Ok(conn) => {
            let pool = Arc::clone(conn.pool());
            Ok(build_sqlite_class(store_handle(DbHandle::sqlite(
                SqliteSession::pooled(conn),
                Some(pool),
            ))))
        }
        Err(e) => {
            crate::logger::log(
                crate::logger::Level::Warn,
                "db",
                &format!("打开数据库失败：{e}"),
                &[],
            );
            Ok(Value::Str(fail.to_string()))
        }
    }
}

fn query_sql(d: &DicInputs, kind: DbKind, sql: &str) -> Result<Value> {
    cancel_check()?;
    let Some(id) = db_handle_id(&d.inputs.get_cloned(1)) else {
        return Err(database_error("数据库句柄无效"));
    };
    let set = database_bind_set(d, 3).map_err(database_error)?;
    let (sql, vals) = prepare_binds(sql, set).map_err(database_error)?;
    if kind == DbKind::Sqlite && crate::sandbox::active() {
        if let Some(hit) = sqlite_sql_denied(&sql) {
            return Err(database_error(format!("沙箱模式禁止执行 SQL：{hit}")));
        }
    }
    let out = match kind {
        DbKind::Sqlite => with_sqlite(id, |conn| {
            // 语句执行期间每 1000 条 SQLite 虚拟机指令检查一次取消；离开作用域自动清除。
            let _cancel = SqliteCancelGuard::install(conn);
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| sqlite_stmt_error("查询失败", &e))?;
            if stmt.column_count() == 0 {
                return Err(database_error("查询语句没有返回列"));
            }
            let cols: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
            let mut rows = stmt
                .query(params_from_iter(vals.iter().map(sql_value)))
                .map_err(|e| sqlite_stmt_error("查询失败", &e))?;
            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| sqlite_stmt_error("读取查询结果失败", &e))?
            {
                if out.len() >= MAX_QUERY_ROWS {
                    return Err(database_error(format!(
                        "查询结果超过上限 {MAX_QUERY_ROWS} 行"
                    )));
                }
                let mut m = IndexMap::new();
                for (i, c) in cols.iter().enumerate() {
                    let v = row
                        .get_ref(i)
                        .map_err(|e| sqlite_stmt_error("读取查询结果失败", &e))?;
                    m.insert(c.clone(), cell_to_value(v));
                }
                out.push(Value::map(m));
            }
            Ok(Value::list(out))
        }),
        DbKind::Mysql => with_mysql(id, |st| {
            let params: Vec<MysqlValue> = vals.iter().map(mysql_value).collect();
            let rows = st
                .conn
                .exec_iter(&sql, Params::Positional(params))
                .map_err(|e| database_error(format!("查询失败：{e}")))?;
            let mut out = Vec::new();
            for row in rows {
                let r = row.map_err(|e| database_error(format!("读取查询结果失败：{e}")))?;
                if out.len() >= MAX_QUERY_ROWS {
                    return Err(database_error(format!(
                        "查询结果超过上限 {MAX_QUERY_ROWS} 行"
                    )));
                }
                let cols: Vec<(String, ColumnType, ColumnFlags)> = r
                    .columns()
                    .iter()
                    .map(|c| (c.name_str().to_string(), c.column_type(), c.flags()))
                    .collect();
                let values = r.unwrap();
                let mut m = IndexMap::new();
                for (i, (name, ty, flags)) in cols.iter().enumerate() {
                    let v = values.get(i).cloned().unwrap_or(MysqlValue::NULL);
                    m.insert(name.clone(), mysql_cell_to_value(&v, *ty, *flags));
                }
                out.push(Value::map(m));
            }
            Ok(Value::list(out))
        }),
    }?;
    if kind == DbKind::Mysql {
        // MySQL 语句发出后无法中途打断，只能在返回后确认一次取消。
        cancel_check()?;
    }
    Ok(out)
}

fn exec_sql(d: &DicInputs, kind: DbKind, sql: &str) -> Result<Value> {
    cancel_check()?;
    let Some(id) = db_handle_id(&d.inputs.get_cloned(1)) else {
        return Err(database_error("数据库句柄无效"));
    };
    let set = database_bind_set(d, 3).map_err(database_error)?;
    let (sql, vals) = prepare_binds(sql, set).map_err(database_error)?;
    if kind == DbKind::Sqlite && crate::sandbox::active() {
        if let Some(hit) = sqlite_sql_denied(&sql) {
            return Err(database_error(format!("沙箱模式禁止执行 SQL：{hit}")));
        }
    }
    let out = match kind {
        DbKind::Sqlite => with_sqlite(id, |conn| {
            // 语句执行期间每 1000 条 SQLite 虚拟机指令检查一次取消；离开作用域自动清除。
            let _cancel = SqliteCancelGuard::install(conn);
            let affected = conn
                .execute(&sql, params_from_iter(vals.iter().map(sql_value)))
                .map_err(|e| sqlite_stmt_error("执行失败", &e))?;
            let mut m = IndexMap::new();
            m.insert("影响行数".to_string(), Value::Int(affected as i64));
            m.insert(
                "最后插入ID".to_string(),
                Value::Int(conn.last_insert_rowid()),
            );
            Ok(Value::map(m))
        }),
        DbKind::Mysql => with_mysql(id, |st| {
            let params: Vec<MysqlValue> = vals.iter().map(mysql_value).collect();
            st.conn
                .exec_drop(&sql, Params::Positional(params))
                .map_err(|e| database_error(format!("执行失败：{e}")))?;
            let mut m = IndexMap::new();
            m.insert(
                "影响行数".to_string(),
                Value::Int(st.conn.affected_rows() as i64),
            );
            m.insert(
                "最后插入ID".to_string(),
                Value::Int(st.conn.last_insert_id() as i64),
            );
            Ok(Value::map(m))
        }),
    }?;
    if kind == DbKind::Mysql {
        // MySQL 语句发出后无法中途打断，只能在返回后确认一次取消。
        cancel_check()?;
    }
    Ok(out)
}

const MAX_MIGRATION_BYTES: u64 = 1024 * 1024;
const MAX_MIGRATIONS: usize = 1000;

/// 事务/保存点操作的句柄与类型。
fn db_target(d: &DicInputs, idx: usize) -> Result<(i64, DbKind)> {
    let v = d.inputs.get_cloned(idx);
    let kind = db_kind(&v).map_err(database_error)?;
    let id = db_handle_id(&v).ok_or_else(|| database_error("数据库句柄无效"))?;
    Ok((id, kind))
}

fn begin_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            // 已在事务中时退化为保存点，事务期间始终固定这一条连接。
            s.begin()?;
            Ok(Value::Bool(true))
        }),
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
    }
}

fn commit_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            s.commit()?;
            Ok(Value::Bool(true))
        }),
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
    }
}

fn rollback_transaction(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            s.rollback()?;
            Ok(Value::Bool(true))
        }),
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

fn transaction_state(id: i64, kind: DbKind) -> Result<Value> {
    match kind {
        DbKind::Sqlite => with_sqlite_session(id, |s| Ok(Value::Bool(s.in_tx()))),
        DbKind::Mysql => with_mysql(id, |st| Ok(Value::Bool(st.in_tx))),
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

fn savepoint(id: i64, kind: DbKind, name: &str, op: SavepointOp) -> Result<Value> {
    if !valid_savepoint_name(name) {
        return Err(database_error(
            "保存点名无效：只能使用字母、数字、下划线，不能以数字开头，最长 64 字节",
        ));
    }
    let sql = op.sql(name);
    match kind {
        DbKind::Sqlite => with_sqlite_session(id, |s| {
            if s.conn().is_autocommit() {
                return Err(database_error("没有活动事务"));
            }
            let conn = s.conn();
            conn.execute_batch(&sql)
                .map_err(|e| database_error(format!("{}失败：{e}", op.action())))?;
            Ok(Value::Bool(true))
        }),
        DbKind::Mysql => with_mysql(id, |st| {
            if !st.in_tx {
                return Err(database_error("没有活动事务"));
            }
            st.conn
                .query_drop(&sql)
                .map_err(|e| database_error(format!("{}失败：{e}", op.action())))?;
            Ok(Value::Bool(true))
        }),
    }
}

struct MigrationFile {
    version: String,
    sql: String,
    checksum: String,
}

fn load_migrations(d: &DicInputs, raw: &str) -> Result<Vec<MigrationFile>> {
    let base = Path::new(raw);
    let dir = if base.is_absolute() {
        base.to_path_buf()
    } else {
        dic_root_dir(d).join(base)
    };
    crate::sandbox::guard_path_arg(&dir.to_string_lossy())?;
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
        crate::sandbox::guard_path_arg(&path.to_string_lossy())?;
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
        if crate::sandbox::active() {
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

fn migrate_sqlite(d: &DicInputs, id: i64, raw: &str) -> Result<Value> {
    cancel_check()?;
    let files = load_migrations(d, raw)?;
    with_sqlite(id, |conn| {
        cancel_check()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _nebula_migrations (
                 version TEXT PRIMARY KEY,
                 applied_at TEXT NOT NULL,
                 checksum TEXT NOT NULL
             )",
        )
        .map_err(|e| database_error(format!("创建迁移记录表失败：{e}")))?;
        let mut applied = 0i64;
        for m in files {
            cancel_check()?;
            let old: Option<String> = conn
                .query_row(
                    "SELECT checksum FROM _nebula_migrations WHERE version = ?1",
                    params![&m.version],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| database_error(format!("读取迁移记录失败：{e}")))?;
            if let Some(old) = old {
                if old != m.checksum {
                    return Err(database_error(format!(
                        "迁移 {} 的内容已变更（校验和不一致）",
                        m.version
                    )));
                }
                continue;
            }
            conn.execute_batch("BEGIN IMMEDIATE")
                .map_err(|e| database_error(format!("开始迁移事务失败：{e}")))?;
            let outcome: std::result::Result<(), rusqlite::Error> = {
                // 只在迁移语句执行期间安装进度回调；ROLLBACK/COMMIT 前已清理，保证收尾不被取消打断。
                let _cancel = SqliteCancelGuard::install(conn);
                (|| {
                    conn.execute_batch(&m.sql)?;
                    conn.execute(
                        "INSERT INTO _nebula_migrations(version, applied_at, checksum) VALUES(?1, ?2, ?3)",
                        params![&m.version, now_secs().to_string(), &m.checksum],
                    )?;
                    Ok(())
                })()
            };
            if let Err(e) = outcome {
                let _ = conn.execute_batch("ROLLBACK");
                if is_sqlite_interrupt(&e) {
                    return Err(database_error("执行已取消"));
                }
                return Err(database_error(format!("迁移 {} 失败：{e}", m.version)));
            }
            if let Err(e) = conn.execute_batch("COMMIT") {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(database_error(format!("提交迁移 {} 失败：{e}", m.version)));
            }
            applied += 1;
        }
        Ok(Value::Int(applied))
    })
}

pub fn register() {
    reg("打开sqlite", 2, false, |d| {
        let raw = d.inputs.string(1);
        let fail = d.inputs.string_default(2, "打开失败");
        open_sqlite_value(d, &raw, &fail)
    });

    reg("打开数据库", 3, false, |d| {
        let kind = d.inputs.string(1).trim().to_ascii_lowercase();
        let raw = d.inputs.string(2);
        let fail = d.inputs.string_default(3, "打开失败");
        if kind.is_empty() || kind == "sqlite" {
            open_sqlite_value(d, &raw, &fail)
        } else {
            Err(database_error(format!(
                "不支持的数据库类型：{kind}（当前支持 sqlite）"
            )))
        }
    });

    reg("查询", 2, true, |d| {
        let sql = d.inputs.string(2);
        if sql.trim().is_empty() {
            return Err(database_error("SQL语句为空"));
        }
        let kind = db_kind(&d.inputs.get_cloned(1)).map_err(database_error)?;
        query_sql(d, kind, &sql)
    });

    reg("执行", 2, true, |d| {
        let sql = d.inputs.string(2);
        if sql.trim().is_empty() {
            return Err(database_error("SQL语句为空"));
        }
        let kind = db_kind(&d.inputs.get_cloned(1)).map_err(database_error)?;
        exec_sql(d, kind, &sql)
    });

    reg("创建mysql", 5, false, |d| {
        // 取消发生在建连之前时直接失败，不发起网络连接。
        cancel_check()?;
        let user = d.inputs.string(1);
        let pass = d.inputs.string(2);
        let host = d.inputs.string(3);
        if user.is_empty() || host.is_empty() {
            return Err(err("MySQL参数未设置：账号或地址为空"));
        }
        let (host, port) = mysql_host_port(&host);
        let tls_raw = d.inputs.string_default(4, "");
        let root_cert = d.inputs.string_default(5, "");
        let mode = parse_mysql_tls_mode(&tls_raw, crate::settings::MYSQL_ALLOW_PLAINTEXT)?;
        if mode == MysqlTlsMode::Disabled && !root_cert.trim().is_empty() {
            return Err(err("MySQL TLS 已 disabled，不能再指定根证书"));
        }
        if !root_cert.trim().is_empty() && !std::path::Path::new(root_cert.trim()).is_file() {
            return Err(err(format!("MySQL根证书不存在：{}", root_cert)));
        }
        let cert = root_cert.trim();
        let key = mysql_pool::mysql_key(
            &host,
            port,
            &user,
            &pass,
            mode.as_str(),
            (!cert.is_empty()).then_some(cert),
        );
        // 池里没有空闲连接时才真正建连；密码只作为指纹进入池键。
        let open = || {
            let opts = mysql::OptsBuilder::new()
                .ip_or_hostname(Some(host.as_str()))
                .tcp_port(port)
                .user(Some(user.as_str()))
                .pass(Some(pass.as_str()))
                .ssl_opts(mysql_ssl_opts(mode, &root_cert));
            mysql::Conn::new(opts).map_err(|e| format!("MySQL连接失败：{}", e))
        };
        let conn = mysql_pool::acquire_mysql(&key, &open).map_err(err)?;
        Ok(build_mysql_class(store_handle(DbHandle::mysql(
            MysqlState {
                conn,
                db_name: String::new(),
                in_tx: false,
            },
            key,
        ))))
    });

    reg("关闭数据库", 1, false, |d| {
        let Some(id) = db_handle_id(&d.inputs.get_cloned(1)) else {
            return Ok(Value::Str("false".to_string()));
        };
        Ok(Value::Str(close_handle(id).to_string()))
    });

    reg("开始事务", 1, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        begin_transaction(id, kind)
    });

    reg("提交事务", 1, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        commit_transaction(id, kind)
    });

    reg("回滚事务", 1, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        rollback_transaction(id, kind)
    });

    reg("事务状态", 1, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        transaction_state(id, kind)
    });

    reg("保存点", 2, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        let name = d.inputs.string(2);
        savepoint(id, kind, &name, SavepointOp::Create)
    });

    reg("回滚保存点", 2, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        let name = d.inputs.string(2);
        savepoint(id, kind, &name, SavepointOp::RollbackTo)
    });

    reg("释放保存点", 2, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        let name = d.inputs.string(2);
        savepoint(id, kind, &name, SavepointOp::Release)
    });

    reg("迁移", 2, false, |d| {
        let (id, kind) = db_target(d, 1)?;
        if kind != DbKind::Sqlite {
            return Err(database_error("迁移目前仅支持 sqlite"));
        }
        let dir = d.inputs.string(2);
        if dir.trim().is_empty() {
            return Err(database_error("迁移目录为空"));
        }
        migrate_sqlite(d, id, &dir)
    });

    reg("读sqlite", 3, false, |d| {
        let raw = d.inputs.string(1);
        let path = resolve_sqlite_path(d, &raw)?;
        let conn = match open_sqlite(&path) {
            Ok(c) => c,
            Err(_) => return Ok(Value::Str(d.inputs.string(3))),
        };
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

    reg("db_添加", 3, false, db_money_add);
    reg("db_减少", 3, false, db_money_sub);
    reg("db_设置", 3, false, db_money_set);
    reg("db_查询", 2, false, db_money_query);
    reg("db_查询排名", 3, false, db_money_rank);
    reg("db_清空经济系统", 1, false, db_money_clear);

    // 数据库浏览（管理面板「数据库」页）：直接面向 sqlite 文件，带表名 / 可编辑标记。
    // 与 `$读sqlite`（键值表语义）不同，这里是可以执行任意 SQL 的浏览接口。
    reg("数据库表", 1, false, |d| {
        let full = resolve_plain_path(&d.inputs.string(1));
        let tables = sqlite_tables(&full.to_string_lossy()).map_err(|e| err(e.to_string()))?;
        let list: Vec<serde_json::Value> = tables
            .iter()
            .map(|t| {
                serde_json::json!({ "name": t.name, "type": t.kind, "sql": t.sql })
            })
            .collect();
        Ok(Value::Str(
            serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string()),
        ))
    });

    reg("数据库查询", 2, false, |d| {
        let full = resolve_plain_path(&d.inputs.string(1));
        let sql = d.inputs.string(2);
        let out = match sqlite_query(&full.to_string_lossy(), &sql, 0, 0) {
            Ok(q) if q.is_query => serde_json::json!({
                "columns": q.columns,
                "rows": q.rows,
                "editable": q.editable,
                "table": q.table,
            }),
            Ok(q) => serde_json::json!({
                "rows_affected": q.rows_affected,
                "last_insert_id": q.last_insert_id,
            }),
            // SQL 错误按「数据里的 error 字段」返回：前端在结果区显示，不当接口错误。
            Err(e) => serde_json::json!({ "error": e.to_string() }),
        };
        Ok(Value::Str(out.to_string()))
    });

    reg("数据库改格", 5, false, |d| {
        let full = resolve_plain_path(&d.inputs.string(1));
        let table = d.inputs.string(2);
        let column = d.inputs.string(3);
        let value = d.inputs.string(4);
        let rowid = d.inputs.int(5);
        let n = sqlite_update_cell(
            &full.to_string_lossy(),
            &table,
            &column,
            &value,
            "rowid",
            rowid,
        )
        .map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(
            serde_json::json!({ "rows_affected": n }).to_string(),
        ))
    });
}

/// 浏览接口的路径解析：相对路径按数据目录拼，绝对路径原样用。
fn resolve_plain_path(raw: &str) -> std::path::PathBuf {
    let pb = std::path::PathBuf::from(raw.trim());
    if pb.is_absolute() {
        pb
    } else {
        crate::layout::app_dir_path().join(pb)
    }
}

#[cfg(test)]
mod mysql_tls_tests {
    use super::*;

    #[test]
    fn tls_mode_defaults_to_verify_full() {
        assert_eq!(
            parse_mysql_tls_mode("", false).unwrap(),
            MysqlTlsMode::VerifyFull
        );
        assert_eq!(
            parse_mysql_tls_mode("verify-full", false).unwrap(),
            MysqlTlsMode::VerifyFull
        );
        assert_eq!(
            parse_mysql_tls_mode("verify-ca", false).unwrap(),
            MysqlTlsMode::VerifyCa
        );
    }

    #[test]
    fn plaintext_requires_explicit_environment_switch() {
        let e = parse_mysql_tls_mode("disabled", false).unwrap_err();
        assert!(e.to_string().contains("MYSQL_ALLOW_PLAINTEXT"));
        assert_eq!(
            parse_mysql_tls_mode("disabled", true).unwrap(),
            MysqlTlsMode::Disabled
        );
        assert!(parse_mysql_tls_mode("bogus", true).is_err());
    }

    #[test]
    fn ssl_options_follow_mode_and_root_cert() {
        let full = mysql_ssl_opts(MysqlTlsMode::VerifyFull, "").unwrap();
        assert!(!full.skip_domain_validation());
        assert!(!full.accept_invalid_certs());
        let ca = mysql_ssl_opts(MysqlTlsMode::VerifyCa, "C:/ca.pem").unwrap();
        assert!(ca.skip_domain_validation());
        assert_eq!(ca.root_cert_path(), Some(std::path::Path::new("C:/ca.pem")));
        assert!(mysql_ssl_opts(MysqlTlsMode::Disabled, "").is_none());
    }

    #[test]
    fn host_port_supports_ipv4_ipv6_and_defaults() {
        assert_eq!(mysql_host_port("db:3307"), ("db".to_string(), 3307));
        assert_eq!(mysql_host_port("db"), ("db".to_string(), 3306));
        assert_eq!(mysql_host_port("[::1]:3308"), ("::1".to_string(), 3308));
        assert_eq!(mysql_host_port("::1"), ("::1".to_string(), 3306));
    }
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

    #[test]
    fn sqlite_browse_and_update_roundtrip() {
        let path = tmp_db("browse");
        {
            // 用引擎自己的建连路径（含 journal_mode pragma），避免测试夹具直接绕开加固。
            let conn = crate::db_pool::open_connection(std::path::Path::new(&path)).unwrap();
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

        let exec = sqlite_query(&path, "UPDATE t SET note='z' WHERE name='a'", 0, 0).unwrap();
        assert!(!exec.is_query);
        assert_eq!(exec.rows_affected, 1);

        assert!(sqlite_update_cell(&path, "t; DROP TABLE t", "note", "x", "rowid", 1).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sqlite_query_marks_join_not_editable() {
        let path = tmp_db("join");
        {
            let conn = crate::db_pool::open_connection(std::path::Path::new(&path)).unwrap();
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

    /// 构造一次对象方法调用的入参（list[0] 为方法名占位，用户参数从索引 1 起）。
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
        assert_eq!(ij["rows_affected"], serde_json::json!(1));
        assert_eq!(ij["error"], serde_json::json!(""));

        let sel = call_method(&class, "执行", &["SELECT data FROM t WHERE key=?", "k2"]).unwrap();
        let sj: serde_json::Value = serde_json::from_str(&sel).unwrap();
        assert_eq!(sj["data"][0]["data"], serde_json::json!("v2"));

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
