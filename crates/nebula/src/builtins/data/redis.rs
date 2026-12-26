//! Redis 内置函数：`$创建redis$` / `$打开数据库 "redis" ...$` 与连接对象方法。
//!
//! 与 MongoDB 一致以「连接对象 + 方法」暴露：连接对象里保存一个句柄 id，方法闭包按 id
//! 找到共享的连接状态。连接使用 `redis` crate 的同步 API，断线后下一次操作自动重连。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use redis::Value as RedisValue;
use redis::{Client, Connection, ConnectionInfo, IntoConnectionInfo, RedisError};
use serde_json::{json, Map as JsonMap, Value as Json};

use super::{err, reg};
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::{ErrorValue, Val, Value};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(30);

struct RedisState {
    info: ConnectionInfo,
    client: Client,
    conn: Option<Connection>,
}

struct RedisHandle {
    id: i64,
    state: Mutex<RedisState>,
}

impl RedisHandle {
    fn new(state: RedisState) -> RedisHandle {
        RedisHandle {
            id: next_handle_id(),
            state: Mutex::new(state),
        }
    }
}

impl Drop for RedisHandle {
    fn drop(&mut self) {
        // 强引用释放即从句柄表摘除，避免 Weak 条目长期堆积。
        handles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

const REDIS_HANDLE_KEY: &str = "_redis_句柄_";
const REDIS_KIND_KEY: &str = "_db_类型_";

fn handles() -> &'static Mutex<HashMap<i64, Weak<RedisHandle>>> {
    static H: OnceLock<Mutex<HashMap<i64, Weak<RedisHandle>>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle_id() -> i64 {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 登记句柄并返回脚本对象持有的强引用。
fn store_handle(h: RedisHandle) -> Arc<RedisHandle> {
    let h = Arc::new(h);
    let mut table = handles().lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= 256 {
        table.retain(|_, weak| weak.strong_count() > 0);
    }
    table.insert(h.id, Arc::downgrade(&h));
    h
}

fn handle_arc(id: i64) -> Option<Arc<RedisHandle>> {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(Weak::upgrade)
}

fn close_handle(id: i64) -> bool {
    handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id)
        .is_some()
}

/// 关闭全部 Redis 连接（停机钩子调用），返回句柄数。幂等。
pub(crate) fn close_all() -> usize {
    let drained: Vec<Weak<RedisHandle>> = {
        let mut guard = handles().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard).into_values().collect()
    };
    let count = drained.len();
    drop(drained);
    count
}

fn with_state<T>(id: i64, f: impl FnOnce(&mut RedisState) -> Result<T>) -> Result<T> {
    let h = handle_arc(id).ok_or_else(|| database_error("未找到Redis连接"))?;
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut st)
}

/// 数据库操作取消检查点。
fn cancel_check() -> Result<()> {
    crate::base::cancel::check().map_err(database_error)
}

fn normalize_redis_url(addr: &str) -> String {
    let s = addr.trim();
    if s.contains("://") {
        s.to_string()
    } else {
        format!("redis://{s}")
    }
}

fn parse_db(text: &str) -> Result<Option<i64>> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let n = t
        .parse::<i64>()
        .map_err(|_| database_error("Redis库号必须是整数"))?;
    if n < 0 {
        return Err(database_error("Redis库号不能为负数"));
    }
    Ok(Some(n))
}

/// 地址 + 可选密码 / 库号 → 连接信息；密码与库号参数会覆盖 URL 里的值。
fn build_connection_info(
    addr: &str,
    password: &str,
    db: Option<i64>,
) -> std::result::Result<ConnectionInfo, String> {
    let url = normalize_redis_url(addr);
    let mut info: ConnectionInfo = url.into_connection_info().map_err(|e| e.to_string())?;
    if !password.is_empty() {
        info.redis.password = Some(password.to_string());
    }
    if let Some(db) = db {
        info.redis.db = db;
    }
    Ok(info)
}

/// 建立新连接并设置读写超时。
fn connect_client(client: &Client) -> std::result::Result<Connection, RedisError> {
    let conn = client.get_connection_with_timeout(CONNECT_TIMEOUT)?;
    let _ = conn.set_read_timeout(Some(IO_TIMEOUT));
    let _ = conn.set_write_timeout(Some(IO_TIMEOUT));
    Ok(conn)
}

/// 打开连接：失败返回 `fail`（与 `创建mongodb` / `打开数据库` 的失败默认值一致）。
pub(crate) fn open(addr: &str, password: &str, db_text: &str, fail: &str) -> Result<Value> {
    let addr = addr.trim();
    if addr.is_empty() {
        return Err(database_error("Redis地址不能为空"));
    }
    let db = parse_db(db_text)?;
    let info = match build_connection_info(addr, password, db) {
        Ok(info) => info,
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "redis",
                &format!("Redis连接失败：{e}"),
                &[],
            );
            return Ok(Value::Str(fail.to_string()));
        }
    };
    let client = match Client::open(info.clone()) {
        Ok(c) => c,
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "redis",
                &format!("Redis连接失败：{e}"),
                &[],
            );
            return Ok(Value::Str(fail.to_string()));
        }
    };
    let conn = match connect_client(&client) {
        Ok(c) => c,
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "redis",
                &format!("Redis连接失败：{e}"),
                &[],
            );
            return Ok(Value::Str(fail.to_string()));
        }
    };
    let handle = store_handle(RedisHandle::new(RedisState {
        info,
        client,
        conn: Some(conn),
    }));
    Ok(build_class(handle))
}

pub fn register() {
    // 参数：地址 [密码] [库号] [失败默认值]。
    reg("创建redis", 4, false, |d| {
        cancel_check()?;
        let addr = d.inputs.string(1);
        let password = d.inputs.string_default(2, "");
        let db_text = d.inputs.string_default(3, "");
        let fail = d.inputs.string_default(4, "");
        open(&addr, &password, &db_text, &fail)
    });
}

/// 在连接上执行命令闭包；连接断开 / IO 错误时重连并重试一次。
fn exec_raw<T>(
    id: i64,
    mut f: impl FnMut(&mut Connection) -> redis::RedisResult<T>,
) -> Result<T> {
    cancel_check()?;
    with_state(id, |st| {
        cancel_check()?;
        if st.conn.is_none() {
            st.conn = Some(connect_client(&st.client).map_err(redis_error)?);
        }
        let first = f(st.conn.as_mut().expect("连接已建立"));
        match first {
            Ok(v) => Ok(v),
            Err(e) if e.is_connection_dropped() || e.is_io_error() => {
                st.conn = None;
                let conn = connect_client(&st.client).map_err(redis_error)?;
                st.conn = Some(conn);
                let retry = f(st.conn.as_mut().expect("连接已建立"));
                match retry {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        st.conn = None;
                        Err(redis_error(e))
                    }
                }
            }
            Err(e) => Err(redis_error(e)),
        }
    })
}

/// 构建连接对象（方法闭包捕获同一句柄 id，对象持有连接强引用）。
fn build_class(handle: Arc<RedisHandle>) -> Value {
    let id = handle.id;
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    let mut add = |name: &str, f: fn(&mut DicInputs, i64) -> Result<Value>| {
        m.insert(
            name.to_string(),
            Arc::new(move |d: &mut DicInputs| f(d, id)),
        );
    };
    add("PING", |_d, id| {
        let reply = exec_raw(id, |c| redis::cmd("PING").query::<RedisValue>(c))?;
        let pong = match &reply {
            RedisValue::SimpleString(s) => s.eq_ignore_ascii_case("PONG"),
            RedisValue::BulkString(b) => b.eq_ignore_ascii_case(b"PONG"),
            _ => false,
        };
        Ok(Value::Bool(pong))
    });
    add("切换数据库", method_select);
    add("选择", method_select);
    add("执行", method_exec);
    add("设置", method_set);
    add("获取", method_get);
    add("删除", method_del);
    add("存在", method_exists);
    add("增加", method_incr);
    add("减少", method_decr);
    add("过期", method_expire);
    add("剩余过期", method_ttl);
    add("取消过期", method_persist);
    add("类型", method_type);
    add("键列表", method_keys);
    add("重命名", method_rename);
    add("清空当前库", method_flushdb);
    add("哈希设置", method_hset);
    add("哈希获取", method_hget);
    add("哈希全部", method_hgetall);
    add("哈希删除", method_hdel);
    add("哈希字段列表", method_hkeys);
    add("哈希存在", method_hexists);
    add("哈希长度", method_hlen);
    add("列表左推", method_lpush);
    add("列表右推", method_rpush);
    add("列表左弹", method_lpop);
    add("列表右弹", method_rpop);
    add("列表范围", method_lrange);
    add("列表长度", method_llen);
    add("集合添加", method_sadd);
    add("集合成员", method_smembers);
    add("集合移除", method_srem);
    add("集合包含", method_sismember);
    add("集合长度", method_scard);
    add("有序添加", method_zadd);
    add("有序移除", method_zrem);
    add("有序分数", method_zscore);
    add("有序范围", method_zrange);
    add("有序长度", method_zcard);
    add("发布", method_publish);
    m.insert(
        "关闭".to_string(),
        Arc::new(move |d: &mut DicInputs| {
            // 先摘除表项：释放强引用会触发 Drop 摘除，顺序反了会导致返回值恒为 false。
            let removed = close_handle(id);
            if let Some(inst) = d.v.scope.self_class() {
                inst.local_value.clear_native();
            }
            Ok(Value::Bool(removed))
        }),
    );

    let local = Val::arc();
    local.set(REDIS_HANDLE_KEY, Value::number(id as f64));
    local.set_raw(REDIS_KIND_KEY, Value::Str("redis".to_string()));
    local.set_native(handle);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

fn require_text(d: &DicInputs, i: usize, what: &str) -> Result<String> {
    let s = d.inputs.string(i);
    if s.is_empty() {
        return Err(database_error(format!("{what}不能为空")));
    }
    Ok(s)
}

fn tail_args(d: &DicInputs, from: usize, what: &str) -> Result<Vec<String>> {
    let vals = d.inputs.string_after_list(from);
    if vals.is_empty() {
        return Err(database_error(format!("{what}不能为空")));
    }
    Ok(vals)
}

fn parse_step(d: &DicInputs, i: usize) -> Result<i64> {
    let raw = d.inputs.string_default(i, "1");
    let t = raw.trim();
    if t.is_empty() {
        return Ok(1);
    }
    t.parse::<i64>()
        .map_err(|_| database_error("步长必须是整数"))
}

fn parse_switch_text(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" | "是" => Some(true),
        "false" | "0" | "no" | "off" | "否" | "" => Some(false),
        _ => None,
    }
}

fn method_select(d: &mut DicInputs, id: i64) -> Result<Value> {
    let db = parse_db(&d.inputs.string(1))?
        .ok_or_else(|| database_error("Redis库号不能为空"))?;
    exec_raw(id, |c| redis::cmd("SELECT").arg(db).query::<RedisValue>(c))?;
    with_state(id, |st| {
        st.info.redis.db = db;
        st.client = Client::open(st.info.clone()).map_err(redis_error)?;
        Ok(())
    })?;
    Ok(Value::Bool(true))
}

fn method_exec(d: &mut DicInputs, id: i64) -> Result<Value> {
    let args = d.inputs.string_after_list(1);
    if args.is_empty() || args[0].trim().is_empty() {
        return Err(database_error("Redis命令不能为空"));
    }
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd(&args[0]);
        for a in &args[1..] {
            cmd.arg(a);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(reply_to_value(&reply))
}

fn method_set(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let val = d.inputs.string(2);
    let opts = parse_set_options(&d.inputs.string_default(3, ""))?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("SET");
        cmd.arg(&key).arg(&val);
        for o in &opts {
            cmd.arg(o);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_get(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let default = d.inputs.string_default(2, "");
    let reply = exec_raw(id, |c| redis::cmd("GET").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::Str(reply_text_or(&reply, &default)))
}

fn method_del(d: &mut DicInputs, id: i64) -> Result<Value> {
    let keys = tail_args(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("DEL");
        for k in &keys {
            cmd.arg(k);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_exists(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("EXISTS").arg(&key).query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_incr(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let step = parse_step(d, 2)?;
    let reply = exec_raw(id, |c| {
        redis::cmd("INCRBY").arg(&key).arg(step).query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_decr(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let step = parse_step(d, 2)?;
    let reply = exec_raw(id, |c| {
        redis::cmd("DECRBY").arg(&key).arg(step).query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_expire(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let raw = d.inputs.string(2);
    let secs = raw
        .trim()
        .parse::<i64>()
        .map_err(|_| database_error("过期秒数必须是整数"))?;
    let reply = exec_raw(id, |c| {
        redis::cmd("EXPIRE").arg(&key).arg(secs).query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_ttl(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("TTL").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_persist(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("PERSIST").arg(&key).query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_type(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("TYPE").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::Str(reply_text_or(&reply, "")))
}

fn method_keys(d: &mut DicInputs, id: i64) -> Result<Value> {
    let pattern = d.inputs.string_default(1, "*");
    let pattern = if pattern.trim().is_empty() {
        "*".to_string()
    } else {
        pattern
    };
    let mut cursor = "0".to_string();
    let mut keys: Vec<Json> = Vec::new();
    loop {
        cancel_check()?;
        let reply = exec_raw(id, |c| {
            redis::cmd("SCAN")
                .arg(&cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(100)
                .query::<RedisValue>(c)
        })?;
        let items = reply_items(&reply);
        if items.len() < 2 {
            break;
        }
        cursor = reply_text_or(&items[0], "0");
        for k in reply_items(&items[1]) {
            keys.push(Json::String(reply_text_or(k, "")));
        }
        if cursor == "0" {
            break;
        }
    }
    Ok(Value::Str(Json::Array(keys).to_string()))
}

fn method_rename(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let new_key = require_text(d, 2, "新键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("RENAME")
            .arg(&key)
            .arg(&new_key)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_flushdb(d: &mut DicInputs, id: i64) -> Result<Value> {
    let _ = d;
    let reply = exec_raw(id, |c| redis::cmd("FLUSHDB").query::<RedisValue>(c))?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_hset(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let field = require_text(d, 2, "字段")?;
    let val = d.inputs.string(3);
    let reply = exec_raw(id, |c| {
        redis::cmd("HSET")
            .arg(&key)
            .arg(&field)
            .arg(&val)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_hget(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let field = require_text(d, 2, "字段")?;
    let default = d.inputs.string_default(3, "");
    let reply = exec_raw(id, |c| {
        redis::cmd("HGET")
            .arg(&key)
            .arg(&field)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_text_or(&reply, &default)))
}

fn method_hgetall(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("HGETALL").arg(&key).query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_map_json(&reply)?))
}

fn method_hdel(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let fields = tail_args(d, 2, "字段")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("HDEL");
        cmd.arg(&key);
        for f in &fields {
            cmd.arg(f);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_hkeys(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("HKEYS").arg(&key).query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_array_json(&reply)))
}

fn method_hexists(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let field = require_text(d, 2, "字段")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("HEXISTS")
            .arg(&key)
            .arg(&field)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_hlen(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("HLEN").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_lpush(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let values = tail_args(d, 2, "值")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("LPUSH");
        cmd.arg(&key);
        for v in &values {
            cmd.arg(v);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_rpush(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let values = tail_args(d, 2, "值")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("RPUSH");
        cmd.arg(&key);
        for v in &values {
            cmd.arg(v);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_lpop(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let default = d.inputs.string_default(2, "");
    let reply = exec_raw(id, |c| redis::cmd("LPOP").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::Str(reply_text_or(&reply, &default)))
}

fn method_rpop(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let default = d.inputs.string_default(2, "");
    let reply = exec_raw(id, |c| redis::cmd("RPOP").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::Str(reply_text_or(&reply, &default)))
}

fn method_lrange(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let start = d.inputs.string_default(2, "0");
    let stop = d.inputs.string_default(3, "-1");
    let reply = exec_raw(id, |c| {
        redis::cmd("LRANGE")
            .arg(&key)
            .arg(&start)
            .arg(&stop)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_array_json(&reply)))
}

fn method_llen(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("LLEN").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_sadd(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let members = tail_args(d, 2, "成员")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("SADD");
        cmd.arg(&key);
        for m in &members {
            cmd.arg(m);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_smembers(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("SMEMBERS").arg(&key).query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_array_json(&reply)))
}

fn method_srem(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let members = tail_args(d, 2, "成员")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("SREM");
        cmd.arg(&key);
        for m in &members {
            cmd.arg(m);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_sismember(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let member = require_text(d, 2, "成员")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("SISMEMBER")
            .arg(&key)
            .arg(&member)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Bool(reply_bool(&reply)))
}

fn method_scard(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("SCARD").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_zadd(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let score = require_text(d, 2, "分数")?;
    let member = require_text(d, 3, "成员")?;
    let reply = exec_raw(id, |c| {
        redis::cmd("ZADD")
            .arg(&key)
            .arg(&score)
            .arg(&member)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_zrem(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let members = tail_args(d, 2, "成员")?;
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("ZREM");
        cmd.arg(&key);
        for m in &members {
            cmd.arg(m);
        }
        cmd.query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_zscore(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let member = require_text(d, 2, "成员")?;
    let default = d.inputs.string_default(3, "");
    let reply = exec_raw(id, |c| {
        redis::cmd("ZSCORE")
            .arg(&key)
            .arg(&member)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::Str(reply_text_or(&reply, &default)))
}

fn method_zrange(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let start = d.inputs.string_default(2, "0");
    let stop = d.inputs.string_default(3, "-1");
    let with_scores = parse_switch_text(&d.inputs.string_default(4, "false")).unwrap_or(false);
    let reply = exec_raw(id, |c| {
        let mut cmd = redis::cmd("ZRANGE");
        cmd.arg(&key).arg(&start).arg(&stop);
        if with_scores {
            cmd.arg("WITHSCORES");
        }
        cmd.query::<RedisValue>(c)
    })?;
    if with_scores {
        Ok(Value::Str(ordered_scores_json(&reply)))
    } else {
        Ok(Value::Str(reply_array_json(&reply)))
    }
}

fn method_zcard(d: &mut DicInputs, id: i64) -> Result<Value> {
    let key = require_text(d, 1, "键")?;
    let reply = exec_raw(id, |c| redis::cmd("ZCARD").arg(&key).query::<RedisValue>(c))?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn method_publish(d: &mut DicInputs, id: i64) -> Result<Value> {
    let channel = require_text(d, 1, "频道")?;
    let message = d.inputs.string(2);
    let reply = exec_raw(id, |c| {
        redis::cmd("PUBLISH")
            .arg(&channel)
            .arg(&message)
            .query::<RedisValue>(c)
    })?;
    Ok(Value::number((reply_int(&reply)?) as f64))
}

fn parse_set_options(raw: &str) -> Result<Vec<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let value: Json = serde_json::from_str(raw)
        .map_err(|e| database_error(format!("设置选项不是合法 JSON：{e}")))?;
    let Some(obj) = value.as_object() else {
        return Err(database_error("设置选项必须是 JSON 对象"));
    };
    let mut out = Vec::new();
    for (key, val) in obj {
        match key.as_str() {
            "过期秒" => {
                out.push("EX".to_string());
                out.push(json_positive_int(val, "过期秒")?.to_string());
            }
            "毫秒" => {
                out.push("PX".to_string());
                out.push(json_positive_int(val, "毫秒")?.to_string());
            }
            "仅不存在" => {
                if json_switch(val, "仅不存在")? {
                    out.push("NX".to_string());
                }
            }
            "仅存在" => {
                if json_switch(val, "仅存在")? {
                    out.push("XX".to_string());
                }
            }
            "保留过期" => {
                if json_switch(val, "保留过期")? {
                    out.push("KEEPTTL".to_string());
                }
            }
            other => return Err(database_error(format!("未知的设置选项：{other}"))),
        }
    }
    Ok(out)
}

fn json_positive_int(v: &Json, what: &str) -> Result<u64> {
    let n = match v {
        Json::Number(num) => num.as_i64().or_else(|| num.as_u64().map(|u| u as i64)),
        Json::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
    .ok_or_else(|| database_error(format!("{what}必须是整数")))?;
    if n <= 0 {
        return Err(database_error(format!("{what}必须大于 0")));
    }
    Ok(n as u64)
}

fn json_switch(v: &Json, what: &str) -> Result<bool> {
    match v {
        Json::Bool(b) => Ok(*b),
        Json::Number(n) => Ok(n.as_i64().unwrap_or(0) != 0),
        Json::String(s) => {
            parse_switch_text(s).ok_or_else(|| database_error(format!("{what}必须是布尔值")))
        }
        _ => Err(database_error(format!("{what}必须是布尔值"))),
    }
}

fn bulk_text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn reply_items(v: &RedisValue) -> &[RedisValue] {
    match v {
        RedisValue::Array(items) | RedisValue::Set(items) => items,
        RedisValue::Nil => &[],
        other => std::slice::from_ref(other),
    }
}

fn reply_text_or(v: &RedisValue, default: &str) -> String {
    match v {
        RedisValue::Nil => default.to_string(),
        RedisValue::BulkString(b) => bulk_text(b),
        RedisValue::SimpleString(s) => s.clone(),
        RedisValue::VerbatimString { text, .. } => text.clone(),
        RedisValue::Okay => "OK".to_string(),
        RedisValue::Int(n) => n.to_string(),
        RedisValue::Double(f) => f.to_string(),
        RedisValue::Boolean(b) => b.to_string(),
        other => reply_to_json(other).to_string(),
    }
}

fn reply_int(v: &RedisValue) -> Result<i64> {
    match v {
        RedisValue::Int(n) => Ok(*n),
        RedisValue::BulkString(b) => bulk_text(b)
            .trim()
            .parse::<i64>()
            .map_err(|_| database_error("Redis返回值不是整数")),
        RedisValue::SimpleString(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| database_error("Redis返回值不是整数")),
        RedisValue::Boolean(b) => Ok(i64::from(*b)),
        RedisValue::Nil => Ok(0),
        other => Err(database_error(format!(
            "Redis返回值不是整数：{}",
            reply_to_json(other)
        ))),
    }
}

fn reply_bool(v: &RedisValue) -> bool {
    match v {
        RedisValue::Nil => false,
        RedisValue::Boolean(b) => *b,
        RedisValue::Int(n) => *n != 0,
        RedisValue::Okay | RedisValue::SimpleString(_) | RedisValue::BulkString(_) => true,
        RedisValue::Array(items) | RedisValue::Set(items) => !items.is_empty(),
        _ => false,
    }
}

fn json_key_text(v: &RedisValue) -> String {
    match v {
        RedisValue::BulkString(b) => bulk_text(b),
        RedisValue::SimpleString(s) => s.clone(),
        other => reply_to_json(other).to_string(),
    }
}

fn reply_to_json(v: &RedisValue) -> Json {
    match v {
        RedisValue::Nil => Json::Null,
        RedisValue::Int(n) => json!(n),
        RedisValue::BulkString(b) => Json::String(bulk_text(b)),
        RedisValue::Array(items) | RedisValue::Set(items) => {
            Json::Array(items.iter().map(reply_to_json).collect())
        }
        RedisValue::SimpleString(s) => Json::String(s.clone()),
        RedisValue::Okay => Json::String("OK".to_string()),
        RedisValue::Map(pairs) => {
            let mut map = JsonMap::new();
            for (k, val) in pairs {
                map.insert(json_key_text(k), reply_to_json(val));
            }
            Json::Object(map)
        }
        RedisValue::Attribute { data, .. } => reply_to_json(data),
        RedisValue::Double(f) => serde_json::Number::from_f64(*f)
            .map(Json::Number)
            .unwrap_or(Json::Null),
        RedisValue::Boolean(b) => Json::Bool(*b),
        RedisValue::VerbatimString { text, .. } => Json::String(text.clone()),
        RedisValue::BigNumber(n) => Json::String(n.to_string()),
        RedisValue::Push { data, .. } => {
            Json::Array(data.iter().map(reply_to_json).collect())
        }
        RedisValue::ServerError(e) => Json::String(format!("{e:?}")),
    }
}

fn reply_to_value(v: &RedisValue) -> Value {
    match v {
        RedisValue::Nil => Value::Str(String::new()),
        RedisValue::Int(n) => Value::number(*n as f64),
        RedisValue::BulkString(b) => Value::Str(bulk_text(b)),
        RedisValue::SimpleString(s) => Value::Str(s.clone()),
        RedisValue::Okay => Value::Str("OK".to_string()),
        RedisValue::Double(f) => Value::number(*f),
        RedisValue::Boolean(b) => Value::Bool(*b),
        RedisValue::VerbatimString { text, .. } => Value::Str(text.clone()),
        RedisValue::BigNumber(n) => {
            let text = n.to_string();
            match crate::runtime::core::value::number::parse(&text) {
                Some(d) if crate::runtime::core::value::number::is_safe_int(&d) => Value::number(d),
                _ => Value::Str(text),
            }
        }
        RedisValue::Attribute { data, .. } => reply_to_value(data),
        other => Value::Str(reply_to_json(other).to_string()),
    }
}

fn reply_map_json(v: &RedisValue) -> Result<String> {
    let mut map = JsonMap::new();
    match v {
        RedisValue::Nil => {}
        RedisValue::Map(pairs) => {
            for (k, val) in pairs {
                map.insert(json_key_text(k), reply_to_json(val));
            }
        }
        RedisValue::Array(items) => {
            if items.len() % 2 != 0 {
                return Err(database_error("Redis返回的键值对数量不成对"));
            }
            for pair in items.chunks(2) {
                map.insert(json_key_text(&pair[0]), reply_to_json(&pair[1]));
            }
        }
        other => {
            return Err(database_error(format!(
                "Redis返回值不是哈希：{}",
                reply_to_json(other)
            )))
        }
    }
    Ok(Json::Object(map).to_string())
}

fn reply_array_json(v: &RedisValue) -> String {
    let out: Vec<Json> = reply_items(v).iter().map(reply_to_json).collect();
    Json::Array(out).to_string()
}

fn score_json(v: &RedisValue) -> Json {
    let text = reply_text_or(v, "0");
    match text.trim().parse::<f64>() {
        Ok(f) => serde_json::Number::from_f64(f)
            .map(Json::Number)
            .unwrap_or(Json::String(text)),
        Err(_) => Json::String(text),
    }
}

fn ordered_scores_json(v: &RedisValue) -> String {
    let items = reply_items(v);
    let mut out: Vec<Json> = Vec::new();
    if !items.is_empty()
        && items
            .iter()
            .all(|it| matches!(it, RedisValue::Array(pair) if pair.len() == 2))
    {
        for it in items {
            if let RedisValue::Array(pair) = it {
                out.push(json!({
                    "成员": reply_text_or(&pair[0], ""),
                    "分数": score_json(&pair[1]),
                }));
            }
        }
    } else {
        for pair in items.chunks(2) {
            if pair.len() < 2 {
                break;
            }
            out.push(json!({
                "成员": reply_text_or(&pair[0], ""),
                "分数": score_json(&pair[1]),
            }));
        }
    }
    Json::Array(out).to_string()
}

fn redis_error(e: RedisError) -> crate::base::error::EngineError {
    database_error(e.to_string())
}

fn database_error(msg: impl Into<String>) -> crate::base::error::EngineError {
    let msg = msg.into();
    let kind = classify_error(&msg);
    err(ErrorValue::new(kind, msg).encode())
}

/// 按驱动错误文本归类，保证认证失败 / 类型错误 / 超时 / 断连有稳定类型。
fn classify_error(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("wrongtype") {
        "类型错误"
    } else if m.contains("noauth")
        || m.contains("wrongpass")
        || m.contains("invalid password")
        || m.contains("authentication")
    {
        "认证失败"
    } else if m.contains("timed out") || m.contains("timeout") || m.contains("would block") {
        "超时"
    } else if m.contains("connection refused")
        || m.contains("connection reset")
        || m.contains("broken pipe")
        || m.contains("connection closed")
    {
        "连接断开"
    } else {
        "数据库"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::ConnectionAddr;

    #[test]
    fn plain_address_gets_redis_scheme_and_default_port() {
        let info = build_connection_info("127.0.0.1:6380", "", None).unwrap();
        match info.addr {
            ConnectionAddr::Tcp(host, port) => {
                assert_eq!(host, "127.0.0.1");
                assert_eq!(port, 6380);
            }
            other => panic!("unexpected addr: {other:?}"),
        }
        let info = build_connection_info("127.0.0.1", "", None).unwrap();
        match info.addr {
            ConnectionAddr::Tcp(_, port) => assert_eq!(port, 6379),
            other => panic!("unexpected addr: {other:?}"),
        }
        assert_eq!(info.redis.db, 0);
        assert!(info.redis.password.is_none());
    }

    #[test]
    fn password_and_db_override_url_values() {
        let info = build_connection_info("redis://:old@db.local:6380/2", "new", Some(5)).unwrap();
        assert_eq!(info.redis.password.as_deref(), Some("new"));
        assert_eq!(info.redis.db, 5);
        let from_url = build_connection_info("redis://:secret@db.local:6380/3", "", None).unwrap();
        assert_eq!(from_url.redis.password.as_deref(), Some("secret"));
        assert_eq!(from_url.redis.db, 3);
    }

    #[test]
    fn rediss_uses_tls_address() {
        let info = build_connection_info("rediss://secure.local:6380", "", None).unwrap();
        assert!(matches!(info.addr, ConnectionAddr::TcpTls { .. }));
    }

    #[test]
    fn set_options_accept_json_keys_in_order() {
        let opts = parse_set_options(r#"{"过期秒":60,"仅不存在":true}"#).unwrap();
        assert_eq!(opts, vec!["EX", "60", "NX"]);
        let bad = parse_set_options(r#"{"不存在":1}"#).unwrap_err();
        assert!(bad.message.contains("未知的设置选项"), "{}", bad.message);
        let zero = parse_set_options(r#"{"毫秒":0}"#).unwrap_err();
        assert!(zero.message.contains("必须大于 0"), "{}", zero.message);
    }

    fn bulk(text: &str) -> RedisValue {
        RedisValue::BulkString(text.as_bytes().to_vec())
    }

    #[test]
    fn replies_convert_to_json_and_values() {
        let flat = RedisValue::Array(vec![
            bulk("名字"),
            bulk("甲"),
            bulk("年龄"),
            RedisValue::Int(18),
        ]);
        assert_eq!(
            reply_map_json(&flat).unwrap(),
            r#"{"名字":"甲","年龄":18}"#
        );
        let map = RedisValue::Map(vec![(bulk("k"), bulk("v"))]);
        assert_eq!(reply_map_json(&map).unwrap(), r#"{"k":"v"}"#);
        let zset = RedisValue::Array(vec![bulk("a"), bulk("1.5")]);
        assert_eq!(
            ordered_scores_json(&zset),
            r#"[{"成员":"a","分数":1.5}]"#
        );
        assert_eq!(reply_text_or(&RedisValue::Nil, "默认"), "默认");
        assert_eq!(reply_int(&RedisValue::Int(3)).unwrap(), 3);
        assert!(matches!(
            reply_to_value(&RedisValue::Nil),
            Value::Str(ref s) if s.is_empty()
        ));
    }

    #[test]
    fn errors_are_classified() {
        assert_eq!(classify_error("WRONGTYPE Operation against a key"), "类型错误");
        assert_eq!(classify_error("NOAUTH Authentication required"), "认证失败");
        assert_eq!(classify_error("operation timed out"), "超时");
        assert_eq!(classify_error("Connection refused (os error 111)"), "连接断开");
        assert_eq!(classify_error("ERR unknown command"), "数据库");
    }
}
