//! 经济系统规则：桌面与 wasm 共用同一份实现，只依赖 [`crate::storage::Backend`]。
//!
//! 键 `money/{type}\u{1f}{account}`，值为 `Value::Int` 余额（允许负数）。
//! 排名规则：余额降序，同分按账号字典序升序。这条规则只在这里写一次，
//! 两端不会再各写一套 SQL / 内存排序。
//!
//! 旧部署的数据在 `money` 表里（type, account, balance）。首次访问时一次性搬到
//! 键值表并打标记；`money` 表只读保留，出问题可回退。

use std::sync::Arc;

use crate::error::EngineError;
use crate::funcs::{err, reg};
use crate::inputs::DicInputs;
use crate::storage::Backend;
use crate::value::Value;

/// 经济系统在键空间里的前缀。
const PREFIX: &str = "money/";
/// type 与 account 的分隔符：用单元分隔符，避免 type 含 `/` 时切分歧义。
const SEP: char = '\u{1f}';

fn key_of(typ: &str, account: &str) -> String {
    format!("{PREFIX}{typ}{SEP}{account}")
}

/// 拆键：返回 `(type, account)`，不属于经济系统前缀的返回 None。
fn split_key(key: &str) -> Option<(String, String)> {
    let rest = key.strip_prefix(PREFIX)?;
    let (typ, account) = rest.split_once(SEP)?;
    Some((typ.to_string(), account.to_string()))
}

/// 值 → 余额。非整数（旧数据或手改）按文本解析，解析不出按 0。
fn as_balance(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Float(f) => *f as i64,
        Value::Bool(b) => i64::from(*b),
        Value::Str(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn balance_of(be: &dyn Backend, typ: &str, account: &str) -> i64 {
    be.get(&key_of(typ, account))
        .as_ref()
        .map(as_balance)
        .unwrap_or(0)
}

fn write_balance(be: &dyn Backend, typ: &str, account: &str, v: i64) -> Result<(), EngineError> {
    be.put(&key_of(typ, account), &Value::Int(v))
        .map_err(crate::storage::map_err)
}

/// 某个 type 下的全部账号，按账号升序。
fn accounts_of(be: &dyn Backend, typ: &str) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = be
        .snapshot(PREFIX)
        .into_iter()
        .filter_map(|(k, v)| {
            let (t, a) = split_key(&k)?;
            (t == typ).then_some((a, as_balance(&v)))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn require_type(d: &DicInputs) -> Result<String, EngineError> {
    let typ = d.inputs.string(1);
    if typ.is_empty() {
        return Err(err("类型不能为空"));
    }
    Ok(typ)
}

fn require_account(d: &DicInputs) -> Result<(String, String), EngineError> {
    let typ = d.inputs.string(1);
    let account = d.inputs.string(2);
    if typ.is_empty() || account.is_empty() {
        return Err(err("类型和账号不能为空"));
    }
    Ok((typ, account))
}

pub fn add(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let (typ, account) = require_account(d)?;
    let amount = d.inputs.int(3);
    let next = balance_of(be, &typ, &account) + amount;
    write_balance(be, &typ, &account, next)?;
    Ok(Value::Str(next.to_string()))
}

pub fn sub(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let (typ, account) = require_account(d)?;
    let amount = d.inputs.int(3);
    let next = balance_of(be, &typ, &account) - amount;
    write_balance(be, &typ, &account, next)?;
    Ok(Value::Str(next.to_string()))
}

pub fn set(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let (typ, account) = require_account(d)?;
    let balance = d.inputs.int(3);
    write_balance(be, &typ, &account, balance)?;
    Ok(Value::Str(balance.to_string()))
}

/// `db_查询 类型 [账号]`：不给账号返回整表 `{账号: 余额}`，给了返回 `{余额, 排名}`。
pub fn query(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let typ = require_type(d)?;
    let account = d.inputs.string(2);
    let list = accounts_of(be, &typ);

    if account.is_empty() {
        let mut map = indexmap::IndexMap::new();
        for (name, balance) in list {
            map.insert(name, Value::Int(balance));
        }
        // 降级后端（不落盘）时明确标注，避免调用方把内存数据当成已持久化。
        if be.volatile() {
            map.insert("临时".to_string(), Value::Bool(true));
        }
        return Ok(Value::Str(crate::util::any_to_string(&Value::map(map))));
    }

    let balance = list
        .iter()
        .find(|(name, _)| name == &account)
        .map(|(_, b)| *b)
        .unwrap_or(0);
    // 严格高于我的，加上同分但账号字典序在我之前的，再 +1 就是名次。
    let ahead = list
        .iter()
        .filter(|(name, b)| *b > balance || (*b == balance && name.as_str() < account.as_str()))
        .count() as i64;
    let mut map = indexmap::IndexMap::new();
    map.insert("余额".to_string(), Value::Int(balance));
    map.insert("排名".to_string(), Value::Int(ahead + 1));
    if be.volatile() {
        map.insert("临时".to_string(), Value::Bool(true));
    }
    Ok(Value::Str(crate::util::any_to_string(&Value::map(map))))
}

/// `db_查询排名 类型 [页数] [每页条数]`：余额降序、同分按账号升序。
pub fn rank(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let typ = require_type(d)?;
    let mut list = accounts_of(be, &typ);
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let all = d.inputs.len() < 2;
    let mut page = d.inputs.int(2);
    if page < 1 {
        page = 1;
    }
    let mut count = d.inputs.int(3);
    if count < 1 {
        count = 10;
    }
    let (offset, take, mut rank_no) = if all {
        (0usize, list.len(), 1i64)
    } else {
        let offset = ((page - 1) * count).max(0) as usize;
        (offset, count.max(1) as usize, offset as i64 + 1)
    };

    let mut out: Vec<Value> = Vec::new();
    for (account, balance) in list.into_iter().skip(offset).take(take) {
        let mut m = indexmap::IndexMap::new();
        m.insert("余额".to_string(), Value::Int(balance));
        m.insert("排名".to_string(), Value::Int(rank_no));
        m.insert("账号".to_string(), Value::Str(account));
        out.push(Value::map(m));
        rank_no += 1;
    }
    Ok(Value::Str(crate::util::any_to_string(&Value::list(out))))
}

/// `db_清空经济系统 [类型]`：不给类型清空整张表。
pub fn clear(d: &mut DicInputs, be: &dyn Backend) -> Result<Value, EngineError> {
    let typ = d.inputs.string(1);
    let targets: Vec<String> = be
        .keys(PREFIX)
        .into_iter()
        .filter(|k| match split_key(k) {
            Some((t, _)) => typ.is_empty() || t == typ,
            None => false,
        })
        .collect();
    for key in targets {
        be.del(&key).map_err(crate::storage::map_err)?;
    }
    Ok(Value::Str(String::new()))
}

/// 取当前平台后端。非 wasm 端在首次取用时顺带完成旧 `money` 表的一次性迁移。
fn backend() -> Result<Arc<dyn Backend>, EngineError> {
    #[cfg(not(target_arch = "wasm32"))]
    migrate_legacy_once()?;
    crate::storage::active()
}

/// 把旧 `money` 表搬进键值表，只做一次；结果缓存下来，失败会一直冒泡给每个调用方。
///
/// 迁移失败**不能静默**：键值表还是空的，此时若照常返回，调用方看到的余额全是 0，
/// 会误以为数据丢了。宁可让 `db_*` 明确失败，把原因摆出来。
#[cfg(not(target_arch = "wasm32"))]
fn migrate_legacy_once() -> Result<(), EngineError> {
    use std::sync::OnceLock;
    static RESULT: OnceLock<Result<(), String>> = OnceLock::new();
    let outcome = RESULT.get_or_init(migrate_legacy);
    outcome.clone().map_err(|e| {
        err(format!(
            "经济系统数据迁移失败：{e}（旧 money 表仍保留可只读查询）"
        ))
    })
}

/// 迁移的实际逻辑（幂等，可重复调用）。拆出来是为了让测试能绕过 `Once`。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn migrate_legacy() -> Result<(), String> {
    let table = crate::globaldb::GLOBAL_TABLE;
    crate::globaldb::execute_batch(
        "CREATE TABLE IF NOT EXISTS _nebula_storage_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    )
    .map_err(|e| format!("创建迁移记录表失败：{e}"))?;
    let done = crate::globaldb::query(
        "SELECT value FROM _nebula_storage_meta WHERE key = 'money_kv_migrated'",
        &[],
    )
    .map(|rows| !rows.is_empty())
    .unwrap_or(false);
    if done {
        return Ok(());
    }
    // 旧表不存在 = 没有历史数据可迁，直接打标记，避免每次启动都试一遍。
    let legacy = crate::globaldb::query(
        "SELECT name FROM sqlite_master WHERE type='table' AND name='money'",
        &[],
    )
    .map(|rows| !rows.is_empty())
    .unwrap_or(false);
    if legacy {
        let sql = format!(
            "INSERT OR IGNORE INTO \"{table}\"(key, data, updated_at) \
             SELECT '{PREFIX}' || type || char(31) || account, \
                    'i:' || CAST(balance AS TEXT), \
                    CAST(strftime('%s','now') AS INTEGER) \
             FROM \"money\""
        );
        crate::globaldb::execute_batch(&sql).map_err(|e| format!("搬运 money 表失败：{e}"))?;
    }
    crate::globaldb::execute_batch(
        "INSERT OR REPLACE INTO _nebula_storage_meta(key, value) \
         VALUES('money_kv_migrated', '1')",
    )
    .map_err(|e| format!("写入迁移标记失败：{e}"))
}

/// 把「取后端 + 调用规则」合成一个内置函数入口。
fn with_backend<F>(
    f: F,
) -> impl Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync + 'static
where
    F: Fn(&mut DicInputs, &dyn Backend) -> Result<Value, EngineError> + Send + Sync + 'static,
{
    move |d| {
        let be = backend()?;
        f(d, &*be)
    }
}

pub fn register() {
    reg("db_添加", 3, false, with_backend(add));
    reg("db_减少", 3, false, with_backend(sub));
    reg("db_设置", 3, false, with_backend(set));
    reg("db_查询", 2, false, with_backend(query));
    reg("db_查询排名", 3, false, with_backend(rank));
    reg("db_清空经济系统", 1, false, with_backend(clear));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Args;
    use crate::model::{BuildValue, SingleValue};
    use crate::storage::MemoryBackend;
    use crate::value::DicVal;

    fn inputs(args: &[&str]) -> DicInputs {
        let mut list = vec!["db".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    fn text(v: Result<Value, EngineError>) -> String {
        crate::util::any_to_string(&v.unwrap())
    }

    #[test]
    fn add_sub_set_roundtrip() {
        let be = MemoryBackend::default();
        assert_eq!(text(add(&mut inputs(&["金币", "甲", "100"]), &be)), "100");
        assert_eq!(text(sub(&mut inputs(&["金币", "甲", "30"]), &be)), "70");
        assert_eq!(text(set(&mut inputs(&["金币", "甲", "-5"]), &be)), "-5");
        // 不存在的账号按 0 起算。
        assert_eq!(text(add(&mut inputs(&["金币", "乙", "7"]), &be)), "7");
    }

    #[test]
    fn query_returns_table_and_rank_with_tie_break() {
        let be = MemoryBackend::default();
        for (name, v) in [("甲", "10"), ("乙", "30"), ("丙", "10")] {
            let _ = add(&mut inputs(&["金币", name, v]), &be);
        }
        // 整表：账号升序。
        let table = text(query(&mut inputs(&["金币"]), &be));
        let v: serde_json::Value = serde_json::from_str(&table).unwrap();
        assert_eq!(v["甲"], 10);
        assert_eq!(v["乙"], 30);

        // 单账号：同分按账号字典序（丙 U+4E19 < 甲 U+7532），乙最高。
        let a = text(query(&mut inputs(&["金币", "甲"]), &be));
        let va: serde_json::Value = serde_json::from_str(&a).unwrap();
        assert_eq!(va["余额"], 10);
        assert_eq!(va["排名"], 3);
        let c = text(query(&mut inputs(&["金币", "丙"]), &be));
        let vc: serde_json::Value = serde_json::from_str(&c).unwrap();
        assert_eq!(vc["排名"], 2);
    }

    #[test]
    fn rank_pages_by_balance_desc_then_account() {
        let be = MemoryBackend::default();
        for (name, v) in [("甲", "10"), ("乙", "30"), ("丙", "10")] {
            let _ = add(&mut inputs(&["金币", name, v]), &be);
        }
        let all = text(rank(&mut inputs(&["金币"]), &be));
        let v: serde_json::Value = serde_json::from_str(&all).unwrap();
        assert_eq!(v[0]["账号"], "乙");
        assert_eq!(v[0]["排名"], 1);
        assert_eq!(v[1]["账号"], "丙");
        assert_eq!(v[1]["排名"], 2);

        // 第 2 页、每页 1 条：排名从 offset+1 起。
        let page2 = text(rank(&mut inputs(&["金币", "2", "1"]), &be));
        let p: serde_json::Value = serde_json::from_str(&page2).unwrap();
        assert_eq!(p.as_array().unwrap().len(), 1);
        assert_eq!(p[0]["排名"], 2);
        assert_eq!(p[0]["账号"], "丙");
    }

    #[test]
    fn clear_by_type_and_all() {
        let be = MemoryBackend::default();
        let _ = add(&mut inputs(&["金币", "甲", "1"]), &be);
        let _ = add(&mut inputs(&["钻石", "甲", "2"]), &be);
        let _ = clear(&mut inputs(&["金币"]), &be);
        assert!(be.keys("money/").iter().all(|k| k.contains("钻石")));

        let _ = clear(&mut inputs(&[]), &be);
        assert!(be.keys("money/").is_empty());
    }

    #[test]
    fn volatile_backend_marks_result_temporary() {
        // 降级后端不落盘，查询结果必须带「临时」标记。
        let be = MemoryBackend::default();
        let _ = add(&mut inputs(&["金币", "甲", "5"]), &be);
        let one = text(query(&mut inputs(&["金币", "甲"]), &be));
        let v: serde_json::Value = serde_json::from_str(&one).unwrap();
        assert_eq!(v["临时"], true);
        let all = text(query(&mut inputs(&["金币"]), &be));
        let t: serde_json::Value = serde_json::from_str(&all).unwrap();
        assert_eq!(t["临时"], true);
    }

    #[test]
    fn type_or_account_empty_is_rejected() {
        let be = MemoryBackend::default();
        assert!(add(&mut inputs(&["", "甲", "1"]), &be).is_err());
        assert!(add(&mut inputs(&["金币", "", "1"]), &be).is_err());
        assert!(query(&mut inputs(&[""]), &be).is_err());
    }
}
