//! MySQL 后端：连接状态、内置方法对象、TLS 选项与创建入口。
#![allow(unused_imports)]

use super::*;

use mysql::consts::{ColumnFlags, ColumnType};
use mysql::prelude::Queryable;
use mysql::{Params, Value as MysqlValue};
use crate::data::mysql_pool::{self, Lease};

pub(super) struct MysqlState {
    /// 从有界连接池借出的连接；句柄关闭时归还（事务中先回滚）。
    pub(super) conn: Lease<mysql::Conn>,
    pub(super) db_name: String,
    /// 是否处于显式事务中；MySQL 没有 SQLite 的 is_autocommit 查询。
    pub(super) in_tx: bool,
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

/// 在 mysql 句柄上执行闭包（未找到句柄时报「未找到MySQL连接」）。
pub(super) fn with_mysql<T>(id: i64, f: impl FnOnce(&mut MysqlState) -> Result<T>) -> Result<T> {
    let Some(h) = handle_arc(id) else {
        return Err(err("未找到MySQL连接"));
    };
    let Some(session) = h.mysql.as_ref() else {
        return Err(err("未找到MySQL连接"));
    };
    session.with(f)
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

/// 构建 mysql 面对象（方法闭包捕获同一句柄 id，对象持有句柄强引用）。
pub(super) fn build_mysql_class(handle: Arc<DbHandle>) -> Value {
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

fn mysql_value(b: &Bind) -> MysqlValue {
    match b {
        Bind::Null => MysqlValue::NULL,
        Bind::Int(i) => MysqlValue::Int(*i),
        Bind::Float(f) => MysqlValue::Double(*f),
        Bind::Text(s) => MysqlValue::from(s.clone()),
        Bind::Bytes(v) => MysqlValue::Bytes(v.clone()),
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

pub(super) fn register_mysql() {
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
}
