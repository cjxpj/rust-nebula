//! SQLite 后端：会话、连接池、内置方法对象与迁移。
#![allow(unused_imports)]

use super::*;

/// SQLite 会话：一条连接 + 事务/保存点状态，整体由句柄内的会话锁保护。
///
/// 连接在 打开数据库 时从池里取得，句柄关闭（或最后一个引用丢弃）时归还；
/// 事务期间所有语句固定使用这一条连接，不会从池里另取。
pub(super) struct SqliteSession {
    conn: SqliteConn,
    /// 引擎当前是否持有一个最外层事务；用于区分「引擎自己的事务」与外部 SQL 直接
    /// `BEGIN` / 提交失败后残留的无主事务（后者必须清理掉，不能当嵌套保存点）。
    tx_active: bool,
    /// 引擎自动保存点序号（嵌套事务用）。
    savepoint_seq: u64,
    /// 嵌套事务对应的保存点栈；空表示只有最外层 BEGIN。
    pub(super) tx_stack: Vec<String>,
}

/// 会话持有的连接：池化连接（文件库）或独立连接（:内存: 与单元测试）。
enum SqliteConn {
    Pooled(PooledConn),
    Direct(Connection),
}

impl SqliteSession {
    pub(super) fn pooled(conn: PooledConn) -> SqliteSession {
        SqliteSession {
            conn: SqliteConn::Pooled(conn),
            tx_active: false,
            savepoint_seq: 0,
            tx_stack: Vec::new(),
        }
    }

    pub(super) fn direct(conn: Connection) -> SqliteSession {
        SqliteSession {
            conn: SqliteConn::Direct(conn),
            tx_active: false,
            savepoint_seq: 0,
            tx_stack: Vec::new(),
        }
    }

    pub(super) fn conn(&self) -> &Connection {
        match &self.conn {
            SqliteConn::Pooled(c) => c.conn(),
            SqliteConn::Direct(c) => c,
        }
    }

    /// 是否处于事务中（含引擎记录的嵌套层）。
    pub(super) fn in_tx(&self) -> bool {
        !self.conn().is_autocommit() || !self.tx_stack.is_empty()
    }

    /// 开始事务；已在事务中时改用保存点实现嵌套（不报错、不换连接）。
    ///
    /// 连接在事务中、但引擎没有标记自己持有最外层事务时，说明这条事务没有归属（上一次
    /// 最外层 COMMIT/ROLLBACK 报错后残留，或脚本用 `$执行 "BEGIN"$` 直接开启）。先回滚掉它：
    /// 否则后续「提交事务」只会 `RELEASE SAVEPOINT` 并返回成功，数据留在无主事务里，
    /// 连接归还时被整体回滚，表现为「提交成功但写入丢失」。
    pub(super) fn begin(&mut self) -> Result<()> {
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
    pub(super) fn commit(&mut self) -> Result<()> {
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
    pub(super) fn rollback(&mut self) -> Result<()> {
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

pub(super) struct SqliteTarget {
    pub(super) session: SessionLock<SqliteSession>,
    /// 池化连接的池；:内存: 数据库为 None。
    pub(super) pool: Option<Arc<crate::data::db_pool::SqlitePool>>,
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

/// 在 sqlite 句柄上执行闭包（未找到句柄时报「未打开数据库」）。
///
/// 句柄表只在查找时加锁：换出 Arc 后立即释放表锁，查询不会被别的句柄阻塞。
/// 连接是固定的：句柄自 打开数据库 起就持有同一条连接，事务中的语句不会从池里另取。
pub(super) fn with_sqlite<T>(id: i64, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    with_sqlite_session(id, |s| f(s.conn()))
}

/// 在 sqlite 会话上执行闭包（事务/保存点操作需要读写会话状态）。
pub(super) fn with_sqlite_session<T>(id: i64, f: impl FnOnce(&mut SqliteSession) -> Result<T>) -> Result<T> {
    let Some(h) = handle_arc(id) else {
        return Err(err("未打开数据库"));
    };
    let Some(target) = h.sqlite.as_ref() else {
        return Err(err("未打开数据库"));
    };
    target.session.with(f)
}

/// 当前词库路径（_词库路径_ 为原始键，须用 get_raw 读取）。
fn dic_path_of(d: &DicInputs) -> String {
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    }
}

/// 词库根目录：取 _词库路径_ 的父目录，缺失时用当前工作目录。
pub(super) fn dic_root_dir(d: &DicInputs) -> PathBuf {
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
pub(super) fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    crate::data::db_pool::open_connection(path)
}

pub(super) fn open_memory() -> rusqlite::Result<Connection> {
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

pub(super) fn sqlite_sql_denied(sql: &str) -> Option<&'static str> {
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
        m.insert("影响行数".to_string(), Value::number(affected as f64));
        m.insert(
            "最后插入ID".to_string(),
            Value::number(conn.last_insert_rowid() as f64),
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

/// 构建 sqlite 面对象（方法闭包捕获同一句柄 id，对象持有句柄强引用）。
pub(super) fn build_sqlite_class(handle: Arc<DbHandle>) -> Value {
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
    local.set(DB_HANDLE_KEY, Value::number(id as f64));
    local.set_raw(DB_KIND_KEY, Value::Str("sqlite".to_string()));
    local.set_native(handle);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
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
        ValueRef::Integer(i) => Value::number(i as f64),
        ValueRef::Real(f) => Value::number(f),
        ValueRef::Text(b) => Value::Str(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Blob(b) => Value::Bytes(Arc::new(b.to_vec())),
    }
}

pub(super) fn open_sqlite_value(d: &DicInputs, raw: &str, fail: &str) -> Result<Value> {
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
        Ok(Value::number((applied) as f64))
    })
}

pub(super) fn register_sqlite() {
    reg("打开sqlite", 2, false, |d| {
        let raw = d.inputs.string(1);
        let fail = d.inputs.string_default(2, "打开失败");
        open_sqlite_value(d, &raw, &fail)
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
            Err(e) => return Err(err(format!("写sqlite：打开数据库失败：{e}"))),
        };
        if let Err(e) = ensure_fs_table(&conn, FS_TABLE) {
            return Err(err(format!("写sqlite：初始化表失败：{e}")));
        }
        let key = d.inputs.string(2);
        if key.is_empty() {
            return Err(err("写sqlite：键不能为空"));
        }
        let data = d.inputs.string(3);
        fs_upsert(&conn, FS_TABLE, &key, &data).map_err(|e| err(e.to_string()))?;
        Ok(Value::Str(String::new()))
    });
}
