//! 全局广播函数：`[广播函数]名称` 注册后，`广播 $名称 数据$` 异步调用全部同名函数。

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::runner::NebulaDic;
use crate::value::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Handler {
    name: String,
    file: String,
    trigger: String,
    owner: Option<String>,
}

static HANDLERS: OnceLock<Mutex<Vec<Handler>>> = OnceLock::new();

fn handlers() -> &'static Mutex<Vec<Handler>> {
    HANDLERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 清空注册表（启动词库重新执行前调用，避免旧进程状态残留）。
pub fn clear() {
    handlers().lock().unwrap().clear();
}

/// 注册一个广播函数；同一 (名称, 文件, 词条, 库) 只保留一次。
pub fn register(name: &str, file: &str, trigger: &str, owner: Option<&str>) {
    let name = name.trim();
    let trigger = trigger.trim();
    if name.is_empty() || trigger.is_empty() || file.trim().is_empty() {
        return;
    }
    let h = Handler {
        name: name.to_string(),
        file: file.to_string(),
        trigger: trigger.to_string(),
        owner: owner.map(str::to_string),
    };
    let mut list = handlers().lock().unwrap();
    if !list.contains(&h) {
        list.push(h);
    }
}

/// 从已编译词库登记全部 `[广播函数]`。优先按库名找 `imported_libs` 的入口文件。
pub fn register_from_dic(dic: &NebulaDic) -> usize {
    let Some(list) = dic.data.dic_funcs.get("广播函数") else {
        return 0;
    };
    let imported = crate::imports::imported_libs();
    let mut n = 0usize;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for entry in list {
        let name = entry.trigger.as_str();
        let owner = entry.owner.as_deref().or(entry.source_lib.as_deref());
        // 嵌套引入的库词条 owner 会被外层库覆盖，但 source_path 仍指向它自己的入口文件；
        // 优先用它定位广播函数，外层库引入多个子库时各子库广播才能分别注册。
        let source = entry.source_path.trim();
        let file = if source.ends_with(".n")
            && (std::path::Path::new(source).is_file()
                || crate::imports::read_app_bytes(source).is_some())
        {
            Some(source.to_string())
        } else {
            match owner {
                Some(lib) => imported
                    .iter()
                    .find(|(name, _)| name == lib)
                    .map(|(_, path)| path.clone())
                    .or_else(|| {
                        Some(
                            crate::layout::lib_dir(lib)
                                .join("main.n")
                                .to_string_lossy()
                                .into_owned(),
                        )
                    }),
                None => Some(dic.path.clone()),
            }
        };
        let Some(file) = file else {
            continue;
        };
        // 同一入口文件经不同引入链重复带入时只注册一次，避免重复触发。
        if !seen.insert((name.to_string(), file.clone())) {
            continue;
        }
        register(name, &file, &entry.trigger, owner);
        n += 1;
    }
    n
}

/// 广播：对全部同名处理函数各起一个线程，立即返回投递数量。
/// 数据按值传给处理函数，`%参数1%` 保留原类型（如服务器对象）。
pub fn emit(name: &str, data: &Value) -> usize {
    let list: Vec<Handler> = handlers()
        .lock()
        .unwrap()
        .iter()
        .filter(|h| h.name == name)
        .cloned()
        .collect();
    for h in &list {
        let h = h.clone();
        let data = data.clone();
        let _ = std::thread::Builder::new()
            .name(format!("nebula-broadcast-{}", name))
            .spawn(move || run_handler(h, data));
    }
    list.len()
}

fn run_handler(h: Handler, data: Value) {
    let Ok(dic) = NebulaDic::from_file(&h.file) else {
        return;
    };
    let seed = crate::value::Val::arc();
    let text = crate::util::any_to_string(&data);
    seed.set("数据", Value::Str(text.clone()));
    seed.set("广播数据", Value::Str(text));
    let _ = crate::runner::call_broadcast_func_value(&dic, &h.trigger, &data, seed);
}

/// 供诊断：广播函数总数。
pub fn count() -> usize {
    handlers().lock().unwrap().len()
}

/// 清空 `imported_libs` 后广播表也通常需要重建；这里只暴露路径判断辅助。
pub fn is_empty() -> bool {
    handlers().lock().unwrap().is_empty()
}
