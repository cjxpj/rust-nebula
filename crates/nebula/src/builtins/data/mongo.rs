//! MongoDB 内置函数：`$创建mongodb$` / `$打开数据库 "mongodb" ...$` 与连接对象方法。
//!
//! 与 SQLite / MySQL 一样以「连接对象 + 方法」暴露：连接对象里只保存一个句柄 id，
//! 方法闭包按 id 找到共享的连接状态。驱动使用官方 `mongodb` 的同步 API（内部自带
//! tokio 运行时），因此内置函数保持同步，不要求调用方处于 async 上下文。
//!
//! 文档、筛选、更新、管道等参数都是 JSON 文本，支持 MongoDB 扩展 JSON
//! （如 `{"$oid":"..."}`、`{"$date":"..."}`）；查询结果也按扩展 JSON 文本返回，
//! 可以原样再传回筛选条件里。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use mongodb::bson::{doc, to_bson, Bson, Document};
use mongodb::options::IndexOptions;
use mongodb::sync::{Client, ClientSession, Collection};
use mongodb::IndexModel;
use serde_json::{json, Value as Json};

use super::{err, reg};
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::core::value::{ErrorValue, Val, Value};

/// 连接状态：一条 MongoDB 连接（Client 内部自建连接池）加默认库 / 事务会话。
struct MongoState {
    client: Client,
    /// 默认数据库：来自 URI 的 path，或 `$对象.库 名称$` 设置。
    db: String,
    /// 事务会话；不在事务中时为 None。
    session: Option<ClientSession>,
    in_tx: bool,
}

impl MongoState {
    /// 关闭句柄时若仍在事务中，尽力回滚，避免服务端事务悬挂。
    fn abort_pending(&mut self) {
        if !self.in_tx {
            return;
        }
        if let Some(s) = self.session.as_mut() {
            let _ = s.abort_transaction().run();
        }
        self.in_tx = false;
    }
}

struct MongoHandle {
    id: i64,
    state: Mutex<MongoState>,
}

impl MongoHandle {
    fn new(state: MongoState) -> MongoHandle {
        MongoHandle {
            id: next_handle_id(),
            state: Mutex::new(state),
        }
    }
}

impl Drop for MongoHandle {
    fn drop(&mut self) {
        // 强引用释放即从句柄表摘除，避免 Weak 条目长期堆积。
        handles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        self.state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .abort_pending();
    }
}

const MONGO_HANDLE_KEY: &str = "_mongodb_句柄_";
const MONGO_KIND_KEY: &str = "_db_类型_";

fn handles() -> &'static Mutex<HashMap<i64, Weak<MongoHandle>>> {
    static H: OnceLock<Mutex<HashMap<i64, Weak<MongoHandle>>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle_id() -> i64 {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 登记句柄并返回脚本对象持有的强引用。
fn store_handle(h: MongoHandle) -> Arc<MongoHandle> {
    let h = Arc::new(h);
    let mut table = handles().lock().unwrap_or_else(|e| e.into_inner());
    if table.len() >= 256 {
        table.retain(|_, weak| weak.strong_count() > 0);
    }
    table.insert(h.id, Arc::downgrade(&h));
    h
}

fn handle_arc(id: i64) -> Option<Arc<MongoHandle>> {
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

/// 关闭全部 MongoDB 连接（停机钩子调用），返回句柄数。幂等。
pub(crate) fn close_all() -> usize {
    let drained: Vec<Weak<MongoHandle>> = {
        let mut guard = handles().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard).into_values().collect()
    };
    let count = drained.len();
    drop(drained);
    count
}

fn with_state<T>(id: i64, f: impl FnOnce(&mut MongoState) -> Result<T>) -> Result<T> {
    let h = handle_arc(id).ok_or_else(|| database_error("未找到MongoDB连接"))?;
    let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut st)
}

/// 数据库操作取消检查点。
fn cancel_check() -> Result<()> {
    crate::base::cancel::check().map_err(database_error)
}

/// 打开连接：失败返回 `fail`（与 `打开sqlite` / `打开数据库` 的失败默认值一致）。
pub(crate) fn open(raw: &str, db_hint: &str, fail: &str) -> Result<Value> {
    let uri = raw.trim();
    if uri.is_empty() {
        return Err(database_error("MongoDB地址不能为空"));
    }
    let client = match Client::with_uri_str(uri) {
        Ok(c) => c,
        Err(e) => {
            crate::host::logger::log(
                crate::host::logger::Level::Error,
                "mongodb",
                &format!("MongoDB连接失败：{e}"),
                &[],
            );
            return Ok(Value::Str(fail.to_string()));
        }
    };
    let hint = db_hint.trim();
    let db = if hint.is_empty() {
        client
            .default_database()
            .map(|d| d.name().to_string())
            .unwrap_or_default()
    } else {
        hint.to_string()
    };
    let handle = store_handle(MongoHandle::new(MongoState {
        client,
        db,
        session: None,
        in_tx: false,
    }));
    Ok(build_class(handle))
}

pub fn register() {
    // 参数：连接地址（mongodb:// 或 mongodb+srv://）[默认库名] [失败默认值]。
    reg("创建mongodb", 3, false, |d| {
        let raw = d.inputs.string(1);
        let db_hint = d.inputs.string_default(2, "");
        let fail = d.inputs.string_default(3, "");
        cancel_check()?;
        open(&raw, &db_hint, &fail)
    });
}

/// 构建连接对象（方法闭包捕获同一句柄 id，对象持有连接强引用）。
fn build_class(handle: Arc<MongoHandle>) -> Value {
    let id = handle.id;
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    m.insert(
        "库".to_string(),
        Arc::new(move |d: &mut DicInputs| method_use_db(d, id)),
    );
    m.insert(
        "切换数据库".to_string(),
        Arc::new(move |d: &mut DicInputs| method_use_db(d, id)),
    );
    m.insert(
        "PING".to_string(),
        Arc::new(move |_d: &mut DicInputs| method_ping(id)),
    );
    m.insert(
        "插入".to_string(),
        Arc::new(move |d: &mut DicInputs| method_insert(d, id)),
    );
    m.insert(
        "插入多".to_string(),
        Arc::new(move |d: &mut DicInputs| method_insert_many(d, id)),
    );
    m.insert(
        "查询".to_string(),
        Arc::new(move |d: &mut DicInputs| method_query(d, id)),
    );
    m.insert(
        "查询一条".to_string(),
        Arc::new(move |d: &mut DicInputs| method_query_one(d, id)),
    );
    m.insert(
        "更新".to_string(),
        Arc::new(move |d: &mut DicInputs| method_update(d, id)),
    );
    m.insert(
        "删除".to_string(),
        Arc::new(move |d: &mut DicInputs| method_delete(d, id)),
    );
    m.insert(
        "计数".to_string(),
        Arc::new(move |d: &mut DicInputs| method_count(d, id)),
    );
    m.insert(
        "去重".to_string(),
        Arc::new(move |d: &mut DicInputs| method_distinct(d, id)),
    );
    m.insert(
        "聚合".to_string(),
        Arc::new(move |d: &mut DicInputs| method_aggregate(d, id)),
    );
    m.insert(
        "创建索引".to_string(),
        Arc::new(move |d: &mut DicInputs| method_create_index(d, id)),
    );
    m.insert(
        "索引列表".to_string(),
        Arc::new(move |d: &mut DicInputs| method_list_indexes(d, id)),
    );
    m.insert(
        "删除索引".to_string(),
        Arc::new(move |d: &mut DicInputs| method_drop_index(d, id)),
    );
    m.insert(
        "开始事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| method_begin(id)),
    );
    m.insert(
        "提交事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| method_commit(id)),
    );
    m.insert(
        "回滚事务".to_string(),
        Arc::new(move |_d: &mut DicInputs| method_rollback(id)),
    );
    m.insert(
        "事务状态".to_string(),
        Arc::new(move |_d: &mut DicInputs| method_tx_state(id)),
    );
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
    local.set(MONGO_HANDLE_KEY, Value::number(id as f64));
    local.set_raw(MONGO_KIND_KEY, Value::Str("mongodb".to_string()));
    local.set_native(handle);
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

/// 集合名解析：`集合` 用默认库，`库.集合` 显式指定库。
fn split_collection(spec: &str, default_db: &str) -> Result<(String, String)> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(database_error("集合名不能为空"));
    }
    match spec.split_once('.') {
        Some((db, name)) if !db.is_empty() && !name.is_empty() => {
            Ok((db.to_string(), name.to_string()))
        }
        _ => {
            if default_db.is_empty() {
                return Err(database_error(
                    "未指定数据库：请在连接地址中包含库名，或先调用 $对象.库 名称$",
                ));
            }
            Ok((default_db.to_string(), spec.to_string()))
        }
    }
}

fn coll_of(client: &Client, default_db: &str, spec: &str) -> Result<Collection<Document>> {
    let (db, name) = split_collection(spec, default_db)?;
    Ok(client.database(&db).collection::<Document>(&name))
}

fn method_use_db(d: &mut DicInputs, id: i64) -> Result<Value> {
    let name = d.inputs.string(1).trim().to_string();
    if name.is_empty() {
        return Err(database_error("数据库名不能为空"));
    }
    with_state(id, |st| {
        st.db = name.clone();
        Ok(Value::Str(name))
    })
}

fn method_ping(id: i64) -> Result<Value> {
    cancel_check()?;
    with_state(id, |st| {
        let db = if st.db.is_empty() {
            "admin"
        } else {
            st.db.as_str()
        };
        let out = st
            .client
            .database(db)
            .run_command(doc! { "ping": 1 })
            .run()
            .map_err(mongo_error)?;
        Ok(Value::Str(
            Bson::Document(out).into_relaxed_extjson().to_string(),
        ))
    })
}

fn method_insert(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let document = parse_document(&d.inputs.string(2), "文档")?;
    if document.is_empty() {
        return Err(database_error("文档不能为空"));
    }
    with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let res = match session {
            Some(s) => coll.insert_one(document).session(&mut *s).run(),
            None => coll.insert_one(document).run(),
        }
        .map_err(mongo_error)?;
        Ok(Value::Str(
            json!({ "插入ID": res.inserted_id.into_relaxed_extjson() }).to_string(),
        ))
    })
}

fn method_insert_many(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let docs = parse_documents(&d.inputs.string(2), "文档数组")?;
    if docs.is_empty() {
        return Err(database_error("文档数组不能为空"));
    }
    with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let res = match session {
            Some(s) => coll.insert_many(docs).session(&mut *s).run(),
            None => coll.insert_many(docs).run(),
        }
        .map_err(mongo_error)?;
        let mut ids: Vec<(usize, Bson)> = res.inserted_ids.into_iter().collect();
        ids.sort_by_key(|(i, _)| *i);
        let ids: Vec<Json> = ids
            .into_iter()
            .map(|(_, b)| b.into_relaxed_extjson())
            .collect();
        Ok(Value::Str(
            json!({ "插入数": ids.len(), "插入ID": ids }).to_string(),
        ))
    })
}

fn method_query(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let filter = parse_document(&d.inputs.string(2), "筛选条件")?;
    let opts = parse_query_options(&d.inputs.string_default(3, ""))?;
    let found = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let mut find = coll.find(filter);
        if let Some(p) = opts.projection {
            find = find.projection(p);
        }
        if let Some(s) = opts.sort {
            find = find.sort(s);
        }
        if let Some(n) = opts.skip {
            find = find.skip(n);
        }
        if let Some(n) = opts.limit {
            find = find.limit(n);
        }
        let mut out: Vec<Document> = Vec::new();
        match session {
            Some(s) => {
                let mut cursor = find.session(&mut *s).run().map_err(mongo_error)?;
                while let Some(item) = cursor.next(&mut *s) {
                    out.push(item.map_err(mongo_error)?);
                }
            }
            None => {
                let cursor = find.run().map_err(mongo_error)?;
                for item in cursor {
                    out.push(item.map_err(mongo_error)?);
                }
            }
        }
        Ok(out)
    })?;
    Ok(Value::Str(docs_json(&found)))
}

fn method_query_one(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let filter = parse_document(&d.inputs.string(2), "筛选条件")?;
    let projection = parse_document(&d.inputs.string_default(3, ""), "投影")?;
    let found = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let mut find = coll.find_one(filter);
        if !projection.is_empty() {
            find = find.projection(projection);
        }
        match session {
            Some(s) => find.session(&mut *s).run(),
            None => find.run(),
        }
        .map_err(mongo_error)
    })?;
    match found {
        Some(doc) => Ok(Value::Str(
            Bson::Document(doc).into_relaxed_extjson().to_string(),
        )),
        None => Ok(Value::Str(String::new())),
    }
}

fn method_update(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let filter = parse_document(&d.inputs.string(2), "筛选条件")?;
    let update = parse_document(&d.inputs.string(3), "更新内容")?;
    if update.is_empty() {
        return Err(database_error("更新内容不能为空"));
    }
    let mut many = true;
    let mut upsert = false;
    let raw_opts = d.inputs.string_default(4, "");
    if !raw_opts.trim().is_empty() {
        let opts = parse_document(&raw_opts, "更新选项")?;
        if let Some(v) = doc_bool(&opts, "多条") {
            many = v;
        }
        if let Some(v) = doc_bool(&opts, "插入不存在") {
            upsert = v;
        }
    }
    let res = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let mut op = if many {
            coll.update_many(filter, update)
        } else {
            coll.update_one(filter, update)
        };
        op = op.upsert(upsert);
        match session {
            Some(s) => op.session(&mut *s).run(),
            None => op.run(),
        }
        .map_err(mongo_error)
    })?;
    Ok(Value::Str(
        json!({
            "匹配": res.matched_count,
            "修改": res.modified_count,
            "插入ID": res.upserted_id.map(|b| b.into_relaxed_extjson()).unwrap_or(Json::Null),
        })
        .to_string(),
    ))
}

fn method_delete(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let filter = parse_document(&d.inputs.string(2), "筛选条件")?;
    let many = parse_switch_text(&d.inputs.string_default(3, "true")).unwrap_or(true);
    let res = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let op = if many {
            coll.delete_many(filter)
        } else {
            coll.delete_one(filter)
        };
        match session {
            Some(s) => op.session(&mut *s).run(),
            None => op.run(),
        }
        .map_err(mongo_error)
    })?;
    Ok(Value::Str(json!({ "删除": res.deleted_count }).to_string()))
}

fn method_count(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let filter = parse_document(&d.inputs.string(2), "筛选条件")?;
    let n = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        match session {
            Some(s) => coll.count_documents(filter).session(&mut *s).run(),
            None => coll.count_documents(filter).run(),
        }
        .map_err(mongo_error)
    })?;
    Ok(Value::number((n as i64) as f64))
}

fn method_distinct(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let field = d.inputs.string(2);
    if field.trim().is_empty() {
        return Err(database_error("字段名不能为空"));
    }
    let filter = parse_document(&d.inputs.string(3), "筛选条件")?;
    let values = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let op = coll.distinct(field.trim(), filter);
        match session {
            Some(s) => op.session(&mut *s).run(),
            None => op.run(),
        }
        .map_err(mongo_error)
    })?;
    let out: Vec<Json> = values.into_iter().map(Bson::into_relaxed_extjson).collect();
    Ok(Value::Str(Json::Array(out).to_string()))
}

fn method_aggregate(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let pipeline = parse_documents(&d.inputs.string(2), "聚合管道")?;
    let found = with_state(id, |st| {
        let MongoState {
            client,
            db,
            session,
            ..
        } = &mut *st;
        let coll = coll_of(client, db, &spec)?;
        let mut out: Vec<Document> = Vec::new();
        match session {
            Some(s) => {
                let mut cursor = coll
                    .aggregate(pipeline)
                    .session(&mut *s)
                    .run()
                    .map_err(mongo_error)?;
                while let Some(item) = cursor.next(&mut *s) {
                    out.push(item.map_err(mongo_error)?);
                }
            }
            None => {
                let cursor = coll.aggregate(pipeline).run().map_err(mongo_error)?;
                for item in cursor {
                    out.push(item.map_err(mongo_error)?);
                }
            }
        }
        Ok(out)
    })?;
    Ok(Value::Str(docs_json(&found)))
}

fn method_create_index(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let keys = parse_document(&d.inputs.string(2), "索引键")?;
    if keys.is_empty() {
        return Err(database_error("索引键不能为空"));
    }
    let mut options = IndexOptions::default();
    let raw_opts = d.inputs.string_default(3, "");
    if !raw_opts.trim().is_empty() {
        let opts = parse_document(&raw_opts, "索引选项")?;
        if let Some(v) = doc_bool(&opts, "唯一") {
            options.unique = Some(v);
        }
        if let Some(name) = doc_text(&opts, "名称") {
            options.name = Some(name);
        }
    }
    let model = IndexModel::builder().keys(keys).options(options).build();
    let name = with_state(id, |st| {
        let coll = coll_of(&st.client, &st.db, &spec)?;
        coll.create_index(model)
            .run()
            .map_err(mongo_error)
            .map(|res| res.index_name)
    })?;
    Ok(Value::Str(name))
}

fn method_list_indexes(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let list = with_state(id, |st| {
        let coll = coll_of(&st.client, &st.db, &spec)?;
        let cursor = coll.list_indexes().run().map_err(mongo_error)?;
        let mut out: Vec<Json> = Vec::new();
        for item in cursor {
            let model = item.map_err(mongo_error)?;
            let bson =
                to_bson(&model).map_err(|e| database_error(format!("索引信息序列化失败：{e}")))?;
            out.push(bson.into_relaxed_extjson());
        }
        Ok(out)
    })?;
    Ok(Value::Str(Json::Array(list).to_string()))
}

fn method_drop_index(d: &mut DicInputs, id: i64) -> Result<Value> {
    cancel_check()?;
    let spec = d.inputs.string(1);
    let name = d.inputs.string(2);
    if name.trim().is_empty() {
        return Err(database_error("索引名不能为空"));
    }
    with_state(id, |st| {
        let coll = coll_of(&st.client, &st.db, &spec)?;
        coll.drop_index(name.trim()).run().map_err(mongo_error)?;
        Ok(Value::Str(String::new()))
    })
}

fn method_begin(id: i64) -> Result<Value> {
    cancel_check()?;
    with_state(id, |st| {
        if st.in_tx {
            return Err(database_error("已在事务中"));
        }
        if st.session.is_none() {
            let session = st.client.start_session().run().map_err(mongo_error)?;
            st.session = Some(session);
        }
        st.session
            .as_mut()
            .expect("会话已创建")
            .start_transaction()
            .run()
            .map_err(mongo_error)?;
        st.in_tx = true;
        Ok(Value::Str(String::new()))
    })
}

fn method_commit(id: i64) -> Result<Value> {
    with_state(id, |st| {
        if !st.in_tx {
            return Err(database_error("没有活动事务"));
        }
        let session = st
            .session
            .as_mut()
            .ok_or_else(|| database_error("没有活动事务"))?;
        session.commit_transaction().run().map_err(mongo_error)?;
        st.in_tx = false;
        Ok(Value::Str(String::new()))
    })
}

fn method_rollback(id: i64) -> Result<Value> {
    with_state(id, |st| {
        if !st.in_tx {
            return Err(database_error("没有活动事务"));
        }
        let session = st
            .session
            .as_mut()
            .ok_or_else(|| database_error("没有活动事务"))?;
        session.abort_transaction().run().map_err(mongo_error)?;
        st.in_tx = false;
        Ok(Value::Str(String::new()))
    })
}

fn method_tx_state(id: i64) -> Result<Value> {
    with_state(id, |st| Ok(Value::Bool(st.in_tx)))
}

/// 查询选项：投影 / 排序 / 跳过 / 限制（默认 100 条，`限制:0` 表示不限制）。
struct QueryOptions {
    projection: Option<Document>,
    sort: Option<Document>,
    skip: Option<u64>,
    limit: Option<i64>,
}

fn parse_query_options(raw: &str) -> Result<QueryOptions> {
    let mut out = QueryOptions {
        projection: None,
        sort: None,
        skip: None,
        limit: Some(100),
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(out);
    }
    let opts = parse_document(raw, "查询选项")?;
    if let Some(v) = opts.get("投影") {
        out.projection = Some(as_document(v, "投影")?);
    }
    if let Some(v) = opts.get("排序") {
        out.sort = Some(as_document(v, "排序")?);
    }
    if let Some(v) = opts.get("跳过") {
        let n = as_i64(v, "跳过")?;
        if n < 0 {
            return Err(database_error("跳过不能为负数"));
        }
        out.skip = Some(n as u64);
    }
    if let Some(v) = opts.get("限制") {
        let n = as_i64(v, "限制")?;
        out.limit = if n > 0 { Some(n) } else { None };
    }
    Ok(out)
}

/// JSON 文本 → BSON（支持 MongoDB 扩展 JSON）。
fn parse_bson(raw: &str, what: &str) -> Result<Bson> {
    let value: Json = serde_json::from_str(raw.trim())
        .map_err(|e| database_error(format!("{what}不是合法 JSON：{e}")))?;
    Bson::try_from(value)
        .map_err(|e| database_error(format!("{what}不是合法的 MongoDB 扩展 JSON：{e}")))
}

/// JSON 文本 → 文档；空文本按空文档处理（筛选条件常见用法）。
fn parse_document(raw: &str, what: &str) -> Result<Document> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Document::new());
    }
    match parse_bson(raw, what)? {
        Bson::Document(d) => Ok(d),
        _ => Err(database_error(format!("{what}必须是 JSON 对象"))),
    }
}

/// JSON 文本 → 文档数组（批量插入 / 聚合管道）。
fn parse_documents(raw: &str, what: &str) -> Result<Vec<Document>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    match parse_bson(raw, what)? {
        Bson::Array(arr) => arr
            .into_iter()
            .map(|v| match v {
                Bson::Document(d) => Ok(d),
                _ => Err(database_error(format!("{what}的每一项都必须是 JSON 对象"))),
            })
            .collect(),
        _ => Err(database_error(format!("{what}必须是 JSON 数组"))),
    }
}

fn as_document(value: &Bson, what: &str) -> Result<Document> {
    match value {
        Bson::Document(d) => Ok(d.clone()),
        _ => Err(database_error(format!("{what}必须是 JSON 对象"))),
    }
}

fn as_i64(value: &Bson, what: &str) -> Result<i64> {
    match value {
        Bson::Int32(n) => Ok(*n as i64),
        Bson::Int64(n) => Ok(*n),
        Bson::Double(n) => Ok(*n as i64),
        Bson::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| database_error(format!("{what}必须是整数"))),
        _ => Err(database_error(format!("{what}必须是整数"))),
    }
}

fn doc_bool(d: &Document, key: &str) -> Option<bool> {
    match d.get(key) {
        Some(Bson::Boolean(b)) => Some(*b),
        Some(Bson::String(s)) => parse_switch_text(s),
        Some(Bson::Int32(n)) => Some(*n != 0),
        Some(Bson::Int64(n)) => Some(*n != 0),
        _ => None,
    }
}

fn doc_text(d: &Document, key: &str) -> Option<String> {
    match d.get(key) {
        Some(Bson::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn parse_switch_text(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" | "是" => Some(true),
        "false" | "0" | "no" | "off" | "否" | "" => Some(false),
        _ => None,
    }
}

/// 文档数组 → 扩展 JSON 数组文本。
fn docs_json(docs: &[Document]) -> String {
    let out: Vec<Json> = docs
        .iter()
        .map(|d| Bson::Document(d.clone()).into_relaxed_extjson())
        .collect();
    Json::Array(out).to_string()
}

fn mongo_error(e: mongodb::error::Error) -> crate::base::error::EngineError {
    database_error(e.to_string())
}

fn database_error(msg: impl Into<String>) -> crate::base::error::EngineError {
    let msg = msg.into();
    let kind = classify_error(&msg);
    err(ErrorValue::new(kind, msg).encode())
}

/// 按驱动错误文本归类，保证唯一键冲突 / 超时 / 断连有稳定类型。
fn classify_error(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("e11000") || m.contains("duplicate key") {
        "唯一约束"
    } else if m.contains("server selection timeout") || m.contains("timed out") {
        "超时"
    } else if m.contains("connection") && (m.contains("reset") || m.contains("refused")) {
        "连接断开"
    } else {
        "数据库"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_accept_extended_json_and_render_back() {
        let raw = r#"[{"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "n": 1, "标签": ["a"]}]"#;
        let docs = parse_documents(raw, "文档数组").unwrap();
        assert_eq!(docs.len(), 1);
        let out = docs_json(&docs);
        assert!(
            out.contains(r#""$oid":"65a1b2c3d4e5f60718293a4b""#),
            "{out}"
        );
        assert!(out.contains(r#""标签":["a"]"#), "{out}");
    }

    #[test]
    fn query_options_default_to_100_and_zero_disables_limit() {
        let default = parse_query_options("").unwrap();
        assert_eq!(default.limit, Some(100));
        let unlimited = parse_query_options(r#"{"限制": 0}"#).unwrap();
        assert_eq!(unlimited.limit, None);
        let custom = parse_query_options(
            r#"{"投影": {"_id": 0}, "排序": {"n": -1}, "跳过": 5, "限制": 20}"#,
        )
        .unwrap();
        assert_eq!(custom.skip, Some(5));
        assert_eq!(custom.limit, Some(20));
        assert!(custom.projection.unwrap().contains_key("_id"));
    }

    #[test]
    fn switches_and_numbers_are_lenient() {
        assert_eq!(parse_switch_text("否"), Some(false));
        assert_eq!(parse_switch_text("YES"), Some(true));
        let doc = parse_document(r#"{"多条": "false", "跳过": "3"}"#, "选项").unwrap();
        assert_eq!(doc_bool(&doc, "多条"), Some(false));
        assert_eq!(as_i64(doc.get("跳过").unwrap(), "跳过").unwrap(), 3);
    }

    #[test]
    fn collection_spec_splits_database_and_requires_default() {
        let (db, coll) = split_collection("库.集合", "").unwrap();
        assert_eq!((db.as_str(), coll.as_str()), ("库", "集合"));
        let err = split_collection("集合", "").unwrap_err();
        assert!(err.message.contains("未指定数据库"), "{}", err.message);
        let (db, coll) = split_collection("集合", "默认库").unwrap();
        assert_eq!((db.as_str(), coll.as_str()), ("默认库", "集合"));
    }
}
