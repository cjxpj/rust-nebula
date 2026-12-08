use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::builtins::{err, reg};
use crate::value::Value;

fn money_store() -> &'static Mutex<HashMap<(String, String), i64>> {
    static M: OnceLock<Mutex<HashMap<(String, String), i64>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn money_balance(typ: &str, account: &str) -> i64 {
    *money_store()
        .lock()
        .unwrap()
        .get(&(typ.to_string(), account.to_string()))
        .unwrap_or(&0)
}

/// 返回指定类型的 (账号, 余额) 列表，按余额降序、账号升序。
fn money_sorted(typ: &str) -> Vec<(String, i64)> {
    let map = money_store().lock().unwrap();
    let mut v: Vec<(String, i64)> = map
        .iter()
        .filter(|((t, _), _)| t == typ)
        .map(|((_, a), b)| (a.clone(), *b))
        .collect();
    v.sort_by(|x, y| y.1.cmp(&x.1).then_with(|| x.0.cmp(&y.0)));
    v
}

fn money_set_to(typ: &str, account: &str, balance: i64) {
    money_store()
        .lock()
        .unwrap()
        .insert((typ.to_string(), account.to_string()), balance);
}

fn money_add_to(typ: &str, account: &str, delta: i64) -> i64 {
    let mut map = money_store().lock().unwrap();
    let e = map
        .entry((typ.to_string(), account.to_string()))
        .or_insert(0);
    *e += delta;
    *e
}

fn json_value_to_string(v: serde_json::Value) -> String {
    v.to_string()
}

pub fn register() {
    #[cfg(not(target_arch = "wasm32"))]
    reg("外部词库", 1, false, |d| {
        let root = d.inputs.string(1);
        let items: Vec<serde_json::Value> = crate::runtime_bus::extra_dics(&root)
            .into_iter()
            .map(|(v, r)| serde_json::json!({ "虚拟": v, "真实": r }))
            .collect();
        Ok(Value::Str(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        ))
    });

    reg("工作目录", 0, false, |_d| {
        Ok(Value::Str(crate::layout::app_dir()))
    });

    reg("程序目录", 0, false, |_d| {
        Ok(Value::Str(crate::layout::program_dir()))
    });

    reg("程序文件", 0, false, |_d| {
        Ok(Value::Str(crate::layout::program_file()))
    });

    // ==== 经济系统：wasm 目标的兜底实现 ====
    //
    // 非 wasm 下 `db.rs` 会注册同名的 `db_*`（mod.rs 里 `db` 模块带
    // `#[cfg(not(target_arch = "wasm32"))]`），而 `db::register()` 在 `misc::register()` 之后执行，
    // 同名直接覆盖 —— 所以下面这 6 个（db_添加 / db_减少 / db_设置 / db_查询 / db_查询排名 /
    // db_清空经济系统）实际只在 wasm 生效。
    //
    // 别当「重复定义」删掉：wasm 没有 SQLite，删了这组函数在网页端会整组消失。
    // 代价是数据只落在进程内 map（`money_store`）、不落盘，与 db.rs 的持久化实现并不等价，
    // 属有意取舍；要统一语义请先给 wasm 补一套持久化存储。
    reg("db_添加", 3, false, |d| {
        let typ = d.inputs.string(1);
        let account = d.inputs.string(2);
        let amount = d.inputs.int(3);
        if typ.is_empty() || account.is_empty() {
            return Err(err("类型和账号不能为空"));
        }
        let b = money_add_to(&typ, &account, amount);
        Ok(Value::Str(b.to_string()))
    });
    reg("db_减少", 3, false, |d| {
        let typ = d.inputs.string(1);
        let account = d.inputs.string(2);
        let amount = d.inputs.int(3);
        if typ.is_empty() || account.is_empty() {
            return Err(err("类型和账号不能为空"));
        }
        let b = money_add_to(&typ, &account, -amount);
        Ok(Value::Str(b.to_string()))
    });
    reg("db_设置", 3, false, |d| {
        let typ = d.inputs.string(1);
        let account = d.inputs.string(2);
        let balance = d.inputs.int(3);
        if typ.is_empty() || account.is_empty() {
            return Err(err("类型和账号不能为空"));
        }
        money_set_to(&typ, &account, balance);
        Ok(Value::Str(money_balance(&typ, &account).to_string()))
    });
    reg("db_查询", 2, false, |d| {
        let typ = d.inputs.string(1);
        if typ.is_empty() {
            return Err(err("类型不能为空"));
        }
        let account = d.inputs.string(2);
        if account.is_empty() {
            let mut btree: std::collections::BTreeMap<String, i64> =
                std::collections::BTreeMap::new();
            for (a, b) in money_sorted(&typ) {
                btree.insert(a, b);
            }
            let mut m = serde_json::Map::new();
            for (a, b) in btree {
                m.insert(a, serde_json::Value::Number(b.into()));
            }
            return Ok(Value::Str(json_value_to_string(serde_json::Value::Object(
                m,
            ))));
        }
        let bal = money_balance(&typ, &account);
        let rank = money_sorted(&typ)
            .iter()
            .filter(|(a, b)| *b > bal || (*b == bal && a.as_str() < account.as_str()))
            .count() as i64
            + 1;
        let mut m = serde_json::Map::new();
        m.insert("余额".to_string(), serde_json::Value::Number(bal.into()));
        m.insert("排名".to_string(), serde_json::Value::Number(rank.into()));
        Ok(Value::Str(json_value_to_string(serde_json::Value::Object(
            m,
        ))))
    });
    // wasm 兜底（同一组，见上方「经济系统」块注释）。
    reg("db_查询排名", 3, false, |d| {
        let typ = d.inputs.string(1);
        if typ.is_empty() {
            return Err(err("类型不能为空"));
        }
        let all = d.inputs.len() < 2;
        let mut page = if d.inputs.len() >= 2 {
            let v = d.inputs.int(2);
            if v == 0 {
                1
            } else {
                v
            }
        } else {
            1
        };
        let mut count = if d.inputs.len() >= 3 {
            let v = d.inputs.int(3);
            if v == 0 {
                10
            } else {
                v
            }
        } else {
            10
        };
        if page < 1 {
            page = 1;
        }
        if count < 1 {
            count = 10;
        }

        let sorted = money_sorted(&typ);
        let mut list: Vec<serde_json::Value> = Vec::new();
        let mut rank = 1i64;
        if all {
            for (a, b) in sorted.iter() {
                let mut m = serde_json::Map::new();
                m.insert("余额".to_string(), serde_json::Value::Number((*b).into()));
                m.insert("排名".to_string(), serde_json::Value::Number(rank.into()));
                m.insert("账号".to_string(), serde_json::Value::String(a.clone()));
                list.push(serde_json::Value::Object(m));
                rank += 1;
            }
        } else {
            let offset = ((page - 1) * count) as usize;
            rank = offset as i64 + 1;
            for (a, b) in sorted.iter().skip(offset).take(count as usize) {
                let mut m = serde_json::Map::new();
                m.insert("余额".to_string(), serde_json::Value::Number((*b).into()));
                m.insert("排名".to_string(), serde_json::Value::Number(rank.into()));
                m.insert("账号".to_string(), serde_json::Value::String(a.clone()));
                list.push(serde_json::Value::Object(m));
                rank += 1;
            }
        }
        Ok(Value::Str(json_value_to_string(serde_json::Value::Array(
            list,
        ))))
    });
    // wasm 兜底（同一组，见上方「经济系统」块注释）。
    reg("db_清空经济系统", 1, false, |d| {
        let typ = d.inputs.string(1);
        let mut map = money_store().lock().unwrap();
        if typ.is_empty() {
            map.clear();
        } else {
            map.retain(|(t, _), _| t != &typ);
        }
        Ok(Value::Str(String::new()))
    });

    #[cfg(not(target_arch = "wasm32"))]
    crate::runtime_bus::start_scheduler();
    #[cfg(not(target_arch = "wasm32"))]
    reg("添加定时任务", 6, false, |d| {
        let interval = d.inputs.string(1);
        let mut trigger = d.inputs.string_default(2, crate::model::MAIN_TRIGGER);
        let mut dic_path = d.inputs.string(3);
        if dic_path.is_empty() {
            if let Some(Value::Str(s)) = d.v.root().get_raw("_词库路径_") {
                dic_path = s;
            }
        }
        let once = d.inputs.bool(4);
        let run_at_start = d.inputs.bool(5);
        let mut async_exec = true;
        if d.inputs.list.len() > 6 {
            async_exec = d.inputs.bool(6);
        }
        if trigger.is_empty() {
            trigger = crate::model::MAIN_TRIGGER.to_string();
        }
        match crate::runtime_bus::add_task_scheduled(
            &dic_path,
            &trigger,
            &interval,
            once,
            run_at_start,
            async_exec,
        ) {
            Ok(id) => Ok(Value::Str(id)),
            Err(e) => Err(err(e)),
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    reg("删除定时任务", 1, false, |d| {
        let id = d.inputs.string(1);
        if id.is_empty() {
            return Err(err("定时任务：编号不能为空"));
        }
        match crate::runtime_bus::remove_task(&id) {
            Ok(()) => Ok(Value::Str(String::new())),
            Err(e) => Err(err(e)),
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    reg("定时任务列表", 0, false, |_d| {
        let list = crate::runtime_bus::list_tasks();
        let arr: Vec<serde_json::Value> = list
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "dic_path": t.dic,
                    "trigger": t.trigger,
                    "interval": t.rule,
                    "once": t.once,
                    "run_at_start": t.run_at_start,
                    "async": t.async_exec,
                })
            })
            .collect();
        Ok(Value::Str(serde_json::Value::Array(arr).to_string()))
    });
}
