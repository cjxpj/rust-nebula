use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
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
use crate::data::db_pool::PooledConn;
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::data::mysql_pool::{self, Lease};
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::{ErrorValue, Val, Value};

/// SQLite 会话：一条连接 + 事务/保存点状态，整体由句柄内的会话锁保护。
///
/// 连接在 打开数据库 时从池里取得，句柄关闭（或最后一个引用丢弃）时归还；
/// 事务期间所有语句固定使用这一条连接，不会从池里另取。
pub(crate) struct SqliteSession {
    conn: SqliteConn,
    /// 引擎当前是否持有一个最外层事务；用于区分「引擎自己的事务」与外部 SQL 直接
    /// `BEGIN` / 提交失败后残留的无主事务（后者必须清理掉，不能当嵌套保存点）。
    tx_active: bool,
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
            tx_active: false,
            savepoint_seq: 0,
            tx_stack: Vec::new(),
        }
    }

    fn direct(conn: Connection) -> SqliteSession {
        SqliteSession {
            conn: SqliteConn::Direct(conn),
            tx_active: false,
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
    ///
    /// 连接在事务中、但引擎没有标记自己持有最外层事务时，说明这条事务没有归属（上一次
    /// 最外层 COMMIT/ROLLBACK 报错后残留，或脚本用 `$执行 "BEGIN"$` 直接开启）。先回滚掉它：
    /// 否则后续「提交事务」只会 `RELEASE SAVEPOINT` 并返回成功，数据留在无主事务里，
    /// 连接归还时被整体回滚，表现为「提交成功但写入丢失」。
    fn begin(&mut self) -> Result<()> {
        if !self.conn().is_autocommit() && !self.tx_active {
            {
                let conn = self.conn();
                conn.execute_batch("ROLLBACK")
                    .map_err(|e| database_error(format!("清理残留事务失败：{e}")))?;
            }
            self.savepoint_seq = 0;
            self.tx_stack.clear();
            crate::host::logger::log(
                crate::host::logger::Level::Debug,
                "db",
                "检测到未归属的事务，已回滚后重新开始",
                &[],
            );
        }
        if self.conn().is_autocommit() {
            {
                let conn = self.conn();
                conn.execute_batch("BEGIN")
                    .map_err(|e| database_error(format!("开始事务失败：{e}")))?;
            }
            self.tx_stack.clear();
            self.savepoint_seq = 0;
            self.tx_active = true;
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
    ///
    /// 提交失败时事务在 SQLite 里可能仍然开着，这里必须就地回滚并返回错误：把残留事务
    /// 留给下一次「开始事务」，它会退化成保存点，让后续提交变成「返回成功但没落盘」。
    fn commit(&mut self) -> Result<()> {
        if self.conn().is_autocommit() {
            self.tx_stack.clear();
            self.tx_active = false;
            return Err(database_error("没有活动事务"));
        }
        if let Some(name) = self.tx_stack.pop() {
            let conn = self.conn();
            if let Err(e) = conn.execute_batch(&format!("RELEASE SAVEPOINT {name}")) {
                // 释放失败后保存点栈已不可信，清空；残留事务由下一次 begin 清理。
                self.tx_stack.clear();
                self.tx_active = false;
                return Err(database_error(format!("提交事务失败：{e}")));
            }
            return Ok(());
        }
        let conn = self.conn();
        match conn.execute_batch("COMMIT") {
            Ok(()) => {
                if !conn.is_autocommit() {
                    // 驱动返回成功但事务没结束：回滚并报错，绝不把未落盘当成功。
                    let _ = conn.execute_batch("ROLLBACK");
                    self.tx_stack.clear();
                    self.tx_active = false;
                    return Err(database_error("提交事务失败：连接仍处于事务中，已回滚"));
                }
                self.tx_active = false;
                Ok(())
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                self.tx_stack.clear();
                self.tx_active = false;
                Err(database_error(format!("提交事务失败：{e}")))
            }
        }
    }

    /// 回滚事务：嵌套层回滚到保存点后释放，最外层整体回滚。
    fn rollback(&mut self) -> Result<()> {
        if self.conn().is_autocommit() {
            self.tx_stack.clear();
            self.tx_active = false;
            return Err(database_error("没有活动事务"));
        }
        if let Some(name) = self.tx_stack.pop() {
            let conn = self.conn();
            if let Err(e) = conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {name}")) {
                self.tx_stack.clear();
                self.tx_active = false;
                return Err(database_error(format!("回滚事务失败：{e}")));
            }
            if let Err(e) = conn.execute_batch(&format!("RELEASE SAVEPOINT {name}")) {
                self.tx_stack.clear();
                self.tx_active = false;
                return Err(database_error(format!("回滚事务失败：{e}")));
            }
            return Ok(());
        }
        let conn = self.conn();
        if let Err(e) = conn.execute_batch("ROLLBACK") {
            self.tx_stack.clear();
            self.tx_active = false;
            return Err(database_error(format!("回滚事务失败：{e}")));
        }
        self.tx_active = false;
        Ok(())
    }
}

/// 数据库句柄：一个句柄对应一条 SQLite 或 MySQL 连接。
///
/// 句柄表只保存 Weak 引用；强引用挂在返回给脚本的对象上，对象丢弃即归还连接。
/// 查询时先升级 Weak 再释放表锁，同一句柄的并发由会话锁串行化，不同句柄之间互不阻塞。
pub(crate) struct DbHandle {
    id: i64,
    sqlite: Option<SqliteTarget>,
    mysql: Option<SessionLock<MysqlState>>,
    /// 该句柄占用的 MySQL 池键（不含密码明文）；非 MySQL 句柄为 None。
    mysql_key: Option<String>,
}

struct SqliteTarget {
    session: SessionLock<SqliteSession>,
    /// 池化连接的池；:内存: 数据库为 None。
    pool: Option<Arc<crate::data::db_pool::SqlitePool>>,
}

impl DbHandle {
    fn sqlite(session: SqliteSession, pool: Option<Arc<crate::data::db_pool::SqlitePool>>) -> DbHandle {
        DbHandle {
            id: next_handle_id(),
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
            id: next_handle_id(),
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
    fn pool_key(&self) -> Option<crate::data::db_pool::PoolKey> {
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
        crate::host::logger::log(
            crate::host::logger::Level::Error,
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

/// 数据库操作的取消检查点：已取消时返回「执行已取消」数据库错误。
fn cancel_check() -> Result<()> {
    crate::base::cancel::check().map_err(database_error)
}

/// SQLite 进度回调的检查间隔（SQLite 虚拟机指令数）。
const CANCEL_PROGRESS_OPS: std::os::raw::c_int = 1000;

/// SQLite 进度回调：已取消时返回非 0，SQLite 用 SQLITE_INTERRUPT 终止当前语句。
unsafe extern "C" fn cancel_progress(_: *mut std::os::raw::c_void) -> std::os::raw::c_int {
    if crate::base::cancel::is_cancelled() {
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
fn pool_key_in_use(key: &crate::data::db_pool::PoolKey) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(Weak::upgrade)
        .any(|h| h.pool_key().as_ref() == Some(key))
}

/// 该 MySQL 池键是否还有其它活着的句柄。
fn mysql_key_in_use(key: &str) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(Weak::upgrade)
        .any(|h| h.mysql_pool_key() == Some(key))
}

/// 句柄对象归还连接后，清掉对应库已无人使用的空闲连接。
fn close_unused_pools(sqlite: Option<crate::data::db_pool::PoolKey>, mysql: Option<String>) {
    if let Some(key) = sqlite {
        if !pool_key_in_use(&key) {
            crate::data::db_pool::close_idle_for(&key);
        }
    }
    if let Some(key) = mysql {
        if !mysql_key_in_use(&key) {
            crate::data::mysql_pool::close_idle_for(&key);
        }
    }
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
    let _ = crate::data::db_pool::close_all_idle();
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

/// 账号数据库目录：词库位于账号目录内时取 <账号>/<账号数据库目录>（由宿主的账号布局下发），
/// 否则退化为 `<词库根>/_data/database`（11-22 从 `<词库根>/database` 收进来）。
fn database_dir(d: &DicInputs) -> PathBuf {
    let dic_path = dic_path_of(d);
    if let Some(account) = crate::base::paths::account_root_of(&dic_path) {
        return Path::new(&account).join(crate::base::paths::account_layout().database_dir);
    }
    let root = dic_root_dir(d);
    let target = root.join("_data").join("database");
    adopt_legacy_database(&root.join("database"), &target);
    target
}

/// 老部署的 `<词库根>/database` 整体搬进 `_data`：同盘 rename 瞬间完成，
/// 跨盘失败就退回复制，保证经济 / 账号数据不丢。
fn adopt_legacy_database(legacy: &Path, target: &Path) {
    if target.exists() || !legacy.is_dir() {
        return;
    }
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(legacy, target).is_err() {
        let _ = copy_tree(legacy, target);
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dst = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &dst)?;
        } else {
            std::fs::copy(entry.path(), &dst)?;
        }
    }
    Ok(())
}

/// 打开文件库连接（走连接池的建连路径，保证池内外 pragma 一致）。
fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    crate::data::db_pool::open_connection(path)
}

fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    crate::data::db_pool::apply_pragmas(&conn, false);
    Ok(conn)
}

/// 解析「读sqlite / 写sqlite / 打开sqlite」的数据库路径。
///
/// 绝对路径原样使用（启动词库用它连接数据目录里的全局 data.db）；相对路径限定在账号数据库目录内。
fn resolve_sqlite_path(d: &DicInputs, raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        return Err(err("数据库名不能为空"));
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(err(format!("路径越界（超出数据库目录）：{}", raw)));
    }
    let base = database_dir(d);
    std::fs::create_dir_all(&base)
        .map_err(|_| err(format!("数据库目录不可用，拒绝访问：{}", raw)))?;
    Ok(base.join(raw))
}

/// 确保键值表存在（`读sqlite` / `写sqlite` 的 fs_files 语义）。
fn ensure_fs_table(conn: &Connection, table: &str) -> rusqlite::Result<()> {
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL)",
        table
    );
    conn.execute(&sql, [])?;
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
        ValueRef::Real(f) => crate::base::util::fmt_float(f),
        ValueRef::Text(b) | ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
    }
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

/// mysql 值 → 单行文本（列表/键名用）。
fn mysql_value_text(v: &MysqlValue) -> String {
    match v {
        MysqlValue::NULL => String::new(),
        MysqlValue::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        MysqlValue::Int(i) => i.to_string(),
        MysqlValue::UInt(u) => u.to_string(),
        MysqlValue::Float(f) => crate::base::util::fmt_float(*f as f64),
        MysqlValue::Double(f) => crate::base::util::fmt_float(*f),
        MysqlValue::Date(..) | MysqlValue::Time(..) => format!("{:?}", v),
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
    let raw_sql = d.inputs.string(1);
    let set = database_bind_set(d, 2).map_err(database_error)?;
    let (sql, vals) = prepare_binds(&raw_sql, set).map_err(database_error)?;
    if crate::security::sandbox::active() {
        if let Some(hit) = sqlite_sql_denied(&sql) {
            return Err(database_error(format!("沙箱模式禁止执行 SQL：{hit}")));
        }
    }
    with_sqlite(id, |conn| {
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
    })
}

fn sqlite_method_query(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let raw_sql = d.inputs.string(1);
    let set = database_bind_set(d, 2).map_err(database_error)?;
    let (sql, vals) = prepare_binds(&raw_sql, set).map_err(database_error)?;
    if crate::security::sandbox::active() {
        if let Some(hit) = sqlite_sql_denied(&sql) {
            return Err(database_error(format!("沙箱模式禁止执行 SQL：{hit}")));
        }
    }
    with_sqlite(id, |conn| {
        let _cancel = SqliteCancelGuard::install(conn);
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| sqlite_stmt_error("查询失败", &e))?;
        if stmt.column_count() == 0 {
            return Err(database_error("查询语句没有返回列"));
        }
        let cols: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        let mut rows = stmt
            .query(params_from_iter(vals.iter().map(sql_value)))
            .map_err(|e| sqlite_stmt_error("查询失败", &e))?;
        let mut out = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|e| sqlite_stmt_error("读取查询结果失败", &e))?
        {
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
    Ok(Value::Bool(ok))
}

fn mysql_method_switch_db(d: &mut DicInputs, id: i64) -> Result<Value> {
    let name = d.inputs.string(1);
    with_mysql(id, |st| {
        st.db_name = name;
        Ok(Value::Str(String::new()))
    })
}

fn mysql_method_exec(d: &mut DicInputs, id: i64) -> Result<Value> {
    let (db_name, raw_sql, bind_start) = mysql_method_args(d);
    let set = database_bind_set(d, bind_start).map_err(database_error)?;
    let (sql, vals) = prepare_binds(&raw_sql, set).map_err(database_error)?;
    let params: Vec<MysqlValue> = vals.iter().map(mysql_value).collect();
    let out = with_mysql(id, |st| {
        mysql_select_db(st, &db_name);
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
    })?;
    cancel_check()?;
    Ok(out)
}

fn mysql_method_query(d: &mut DicInputs, id: i64) -> Result<Value> {
    let (db_name, raw_sql, bind_start) = mysql_method_args(d);
    let set = database_bind_set(d, bind_start).map_err(database_error)?;
    let (sql, vals) = prepare_binds(&raw_sql, set).map_err(database_error)?;
    let params: Vec<MysqlValue> = vals.iter().map(mysql_value).collect();
    let out = with_mysql(id, |st| {
        mysql_select_db(st, &db_name);
        let rows = st
            .conn
            .exec_iter(&sql, Params::Positional(params))
            .map_err(|e| database_error(format!("查询失败：{e}")))?;
        let mut out = Vec::new();
        for row in rows {
            let r = row.map_err(|e| database_error(format!("读取查询结果失败：{e}")))?;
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
    })?;
    cancel_check()?;
    Ok(out)
}

/// 解析 mysql 对象方法的 (库名, SQL, 参数起始下标)。
fn mysql_method_args(d: &DicInputs) -> (String, String, usize) {
    if d.inputs.len() >= 2 {
        (d.inputs.string(1), d.inputs.string(2), 3)
    } else {
        (String::new(), d.inputs.string(1), 2)
    }
}

/// 切换到方法里指定的库（空串保持当前库）。
fn mysql_select_db(st: &mut MysqlState, db_name: &str) {
    if !db_name.is_empty() {
        st.db_name = db_name.to_string();
    }
    if !st.db_name.is_empty() {
        let db = st.db_name.clone();
        let _ = st.conn.select_db(&db);
    }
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

/// 关闭：解除登记并释放对象持有的连接。
fn db_method_close(d: &mut DicInputs, id: i64) -> Result<Value> {
    let keys = d.v.scope.self_class().and_then(|inst| {
        let native = inst.local_value.native_arc()?;
        let handle = native.downcast::<DbHandle>().ok()?;
        let keys = (handle.pool_key(), handle.mysql_key.clone());
        inst.local_value.clear_native();
        // 显式丢弃对象持有的强引用：连接归还池后再清理空闲连接。
        drop(handle);
        drop(inst);
        Some(keys)
    });
    let removed = close_handle(id);
    if let Some((sqlite, mysql)) = keys {
        close_unused_pools(sqlite, mysql);
    }
    Ok(Value::Bool(removed))
}

/// 构建 sqlite 面对象（方法闭包捕获同一句柄 id，对象持有句柄强引用）。
fn build_sqlite_class(handle: Arc<DbHandle>) -> Value {
    let id = handle.id;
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
        "查询".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_query(d, id)),
    );
    m.insert(
        "执行".to_string(),
        Arc::new(move |d: &mut DicInputs| sqlite_method_exec(d, id)),
    );
    m.insert(
        "开始事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| begin_transaction(id, DbKind::Sqlite)),
    );
    m.insert(
        "提交事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| commit_transaction(id, DbKind::Sqlite)),
    );
    m.insert(
        "回滚事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| rollback_transaction(id, DbKind::Sqlite)),
    );
    m.insert(
        "事务状态".to_string(),
        Arc::new(move |_d: &mut DicInputs| transaction_state(id, DbKind::Sqlite)),
    );
    m.insert(
        "保存点".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            let name = d.inputs.string(1);
            savepoint(id, DbKind::Sqlite, &name, SavepointOp::Create)
        }),
    );
    m.insert(
        "回滚保存点".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            let name = d.inputs.string(1);
            savepoint(id, DbKind::Sqlite, &name, SavepointOp::RollbackTo)
        }),
    );
    m.insert(
        "释放保存点".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            let name = d.inputs.string(1);
            savepoint(id, DbKind::Sqlite, &name, SavepointOp::Release)
        }),
    );
    m.insert(
        "迁移".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            let dir = d.inputs.string(1);
            if dir.trim().is_empty() {
                return Err(database_error("迁移目录为空"));
            }
            migrate_sqlite(d, id, &dir)
        }),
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
    local.set_native(handle);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

/// 构建 mysql 面对象（方法闭包捕获同一句柄 id，对象持有句柄强引用）。
fn build_mysql_class(handle: Arc<DbHandle>) -> Value {
    let id = handle.id;
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert(
        "PING".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_ping(d, id)),
    );
    m.insert(
        "查询".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_query(d, id)),
    );
    m.insert(
        "执行".to_string(),
        Arc::new(move |d: &mut DicInputs| mysql_method_exec(d, id)),
    );
    m.insert(
        "开始事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| begin_transaction(id, DbKind::Mysql)),
    );
    m.insert(
        "提交事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| commit_transaction(id, DbKind::Mysql)),
    );
    m.insert(
        "回滚事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| rollback_transaction(id, DbKind::Mysql)),
    );
    m.insert(
        "事务状态".to_string(),
        Arc::new(move |_d: &mut DicInputs| transaction_state(id, DbKind::Mysql)),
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
    local.set_native(handle);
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

/// 解析创建mysql 的第 4 个参数。空值表示默认 verify-full；显式写 disabled 即允许明文。
fn parse_mysql_tls_mode(raw: &str) -> Result<MysqlTlsMode> {
    let mode = raw.trim().to_ascii_lowercase();
    match mode.as_str() {
        "" | "verify-full" | "verify_full" | "full" | "strict" => Ok(MysqlTlsMode::VerifyFull),
        "verify-ca" | "verify_ca" | "ca" => Ok(MysqlTlsMode::VerifyCa),
        "disabled" | "disable" | "off" | "none" | "plaintext" => Ok(MysqlTlsMode::Disabled),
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
            Value::List(items) | Value::Tuple(items) => {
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

/// 语句执行错误：被取消（SQLITE_INTERRUPT）时统一返回「执行已取消」，其它错误保留动作前缀。
fn sqlite_stmt_error(action: &str, e: &rusqlite::Error) -> crate::base::error::EngineError {
    if is_sqlite_interrupt(e) {
        database_error("执行已取消")
    } else {
        database_error(format!("{action}：{e}"))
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
    match crate::data::db_pool::acquire_for(&full) {
        Ok(conn) => {
            let pool = Arc::clone(conn.pool());
            Ok(build_sqlite_class(store_handle(DbHandle::sqlite(
                SqliteSession::pooled(conn),
                Some(pool),
            ))))
        }
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Warn,
                "db",
                &format!("打开数据库失败：{e}"),
                &[],
            );
            Ok(Value::Str(fail.to_string()))
        }
    }
}

const MAX_MIGRATION_BYTES: u64 = 1024 * 1024;
const MAX_MIGRATIONS: usize = 1000;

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
    crate::runtime::dict::tx::install(tx_begin, tx_commit, tx_rollback);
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
        } else if kind == "mongodb" || kind == "mongo" {
            super::mongo::open(&raw, "", &fail)
        } else if kind == "redis" {
            super::redis::open(&raw, "", "", &fail)
        } else {
            Err(database_error(format!(
                "不支持的数据库类型：{kind}（当前支持 sqlite、mysql、mongodb、redis）"
            )))
        }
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
        let mode = parse_mysql_tls_mode(&tls_raw)?;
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
}

#[cfg(test)]
mod mysql_tls_tests {
    use super::*;

    #[test]
    fn tls_mode_defaults_to_verify_full() {
        assert_eq!(parse_mysql_tls_mode("").unwrap(), MysqlTlsMode::VerifyFull);
        assert_eq!(
            parse_mysql_tls_mode("verify-full").unwrap(),
            MysqlTlsMode::VerifyFull
        );
        assert_eq!(
            parse_mysql_tls_mode("verify-ca").unwrap(),
            MysqlTlsMode::VerifyCa
        );
    }

    #[test]
    fn plaintext_is_dictionary_controlled() {
        assert_eq!(
            parse_mysql_tls_mode("disabled").unwrap(),
            MysqlTlsMode::Disabled
        );
        assert!(parse_mysql_tls_mode("bogus").is_err());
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

    use crate::runtime::core::inputs::Args;
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::DicVal;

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
