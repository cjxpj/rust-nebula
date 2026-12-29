//! 目录监视：把操作系统的文件变化事件交给词库函数值回调。
//!
//! 用法：
//! ```text
//! 监视:$监视目录 %函数@监视% <目录|留空为整个工作目录> <排除文件> [含内容] [内容排除]$
//! $监视.停止$
//! ```
//!
//! * 回调函数值按 1 个参数执行：`%参数1%`（或函数声明的第一个参数）= 结构变化路径 JSON 数组。
//! * 回调里还能读 `%监视事件%`（同参数）、`%监视写入%`（内容可能变化的路径）、`%监视路径%`、`%监视目录%`。
//! * 默认只保留结构变化（新建 / 删除 / 改名）；第 4 参为 true 时把写入内容（`Modify(Data)`）
//!   也收进 `%监视写入%`，第 5 参可单独排除高频写入路径。
//! * 事件按 250ms 静默窗口合并后执行一次回调。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode, Watcher};

use super::{err, reg};
use crate::security::capability::ScopeSnapshot;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::exec::interp::call_func_value;
use crate::runtime::core::model::{BuildValue, DicClass, FuncBox, NasFunc};
use crate::runtime::core::value::{DicVal, Val, Value};

pub fn register() {
    reg("监视目录", 5, false, start_watch);
}

fn start_watch(d: &mut DicInputs) -> crate::Result<Value> {
    let callback = d.inputs.get_cloned(1);
    let dir = resolve_path(d, &d.inputs.string(2));
    let ignores = parse_ignores(&d.inputs.string(3));
    let include_data = d.inputs.bool(4);
    let data_ignores = parse_ignores(&d.inputs.string(5));
    let Value::Func(func) = callback else {
        return Err(err("监视目录：第 1 个参数需要函数值（%函数@名%）"));
    };
    if !dir.is_dir() {
        return Err(err(format!("监视目录：目录不存在：{}", dir.display())));
    }

    let (tx, rx) = std::sync::mpsc::channel::<Event>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(ev) = res {
            let _ = tx.send(ev);
        }
    })
    .map_err(|e| err(format!("监视目录：创建监视器失败：{e}")))?;
    watcher
        .watch(&dir, RecursiveMode::Recursive)
        .map_err(|e| err(format!("监视目录：监听失败：{e}")))?;

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let watch_dir = dir.clone();
    let dic = Arc::new(d.dic.detached());
    let scope = DicVal {
        scope: d.v.scope.clone_deep(),
    };
    let cap = ScopeSnapshot::capture();
    std::thread::Builder::new()
        .name("nebula-dir-watch".to_string())
        .spawn(move || {
            watch_loop(
                watcher,
                rx,
                thread_stop,
                watch_dir,
                func,
                dic,
                scope,
                cap,
                ignores,
                include_data,
                data_ignores,
            )
        })
        .map_err(|e| err(format!("监视目录：启动监听线程失败：{e}")))?;

    Ok(watch_object(stop, &dir))
}

/// 监视句柄的所有权守卫：对象被丢弃而未调用 `停止` 时，自动通知监听线程退出。
struct WatchGuard(Arc<AtomicBool>);

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// 监视句柄：只有 `停止` 方法；调用后监听线程在下一个 250ms 周期退出。
fn watch_object(stop: Arc<AtomicBool>, dir: &Path) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    let s = stop.clone();
    fn_map.insert(
        "停止".to_string(),
        Arc::new(move |_d: &mut DicInputs| {
            s.store(true, Ordering::SeqCst);
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );
    let local = Val::arc();
    local.set("目录", Value::Str(dir.to_string_lossy().into_owned()));
    local.set_native(Arc::new(WatchGuard(stop)));
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 目录路径：留空为整个工作目录；`@/` 按当前词库展开，相对路径按数据目录解析。
fn resolve_path(d: &DicInputs, raw: &str) -> PathBuf {
    let raw = crate::builtins::at_path(d, raw).unwrap_or_else(|| raw.to_string());
    if raw.trim().is_empty() {
        return crate::base::paths::app_dir_path();
    }
    crate::base::paths::resolve_app_path(&raw)
}

fn parse_ignores(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn watch_loop(
    _watcher: notify::RecommendedWatcher,
    rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    dir: PathBuf,
    func: Arc<FuncBox>,
    dic: Arc<BuildValue>,
    scope: DicVal,
    cap: ScopeSnapshot,
    ignores: Vec<String>,
    include_data: bool,
    data_ignores: Vec<String>,
) {
    let mut pending: Vec<Event> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(ev) => pending.push(ev),
            Err(RecvTimeoutError::Timeout) => {
                if !pending.is_empty() {
                    flush(
                        &dir,
                        &func,
                        &dic,
                        &scope,
                        &cap,
                        &ignores,
                        include_data,
                        &data_ignores,
                        &pending,
                    );
                    pending.clear();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush(
    dir: &Path,
    func: &Arc<FuncBox>,
    dic: &Arc<BuildValue>,
    scope: &DicVal,
    cap: &ScopeSnapshot,
    ignores: &[String],
    include_data: bool,
    data_ignores: &[String],
    events: &[Event],
) {
    let mut structural: BTreeSet<String> = BTreeSet::new();
    let mut written: BTreeSet<String> = BTreeSet::new();
    for ev in events {
        let Some(class) = classify(&ev.kind) else {
            continue;
        };
        let removed = matches!(ev.kind, EventKind::Remove(_));
        for p in &ev.paths {
            let Ok(rel) = p.strip_prefix(dir) else {
                continue;
            };
            let rel = normalize_rel(rel);
            if rel.is_empty() || is_ignored(&rel, ignores) {
                continue;
            }
            match class {
                EventClass::Structural => {
                    structural.insert(rel.clone());
                    // 删除不会让已打开的文件出现新内容，不必通知编辑器重载。
                    if !removed {
                        written.insert(rel);
                    }
                }
                EventClass::Content => {
                    if !include_data || is_ignored(&rel, data_ignores) {
                        continue;
                    }
                    written.insert(rel);
                }
            }
        }
    }
    if structural.is_empty() && written.is_empty() {
        return;
    }
    let structural_json = json_paths(&structural);
    let written_json = json_paths(&written);
    let first = structural
        .iter()
        .next()
        .or_else(|| written.iter().next())
        .cloned()
        .unwrap_or_default();
    run_callback(
        func,
        dic,
        scope,
        cap,
        dir,
        &structural_json,
        &written_json,
        &first,
    );
}

fn json_paths(paths: &BTreeSet<String>) -> String {
    let list: Vec<serde_json::Value> = paths
        .iter()
        .map(|p| serde_json::Value::String(p.clone()))
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventClass {
    Structural,
    Content,
}

fn classify(kind: &EventKind) -> Option<EventClass> {
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) => {
            Some(EventClass::Structural)
        }
        EventKind::Modify(ModifyKind::Data(_)) | EventKind::Modify(ModifyKind::Any) => {
            Some(EventClass::Content)
        }
        _ => None,
    }
}

fn normalize_rel(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in path.components() {
        let part = c.as_os_str().to_string_lossy();
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part.replace('\\', "/"));
    }
    parts.join("/")
}

fn is_ignored(rel: &str, ignores: &[String]) -> bool {
    if ignores.is_empty() {
        return false;
    }
    let rel_l = rel.to_ascii_lowercase();
    ignores.iter().any(|ig| {
        let ig = ig.replace('\\', "/");
        let ig_l = ig.to_ascii_lowercase();
        if ig.contains('/') {
            // 带路径的排除项按前缀匹配：private/tmp 同时排除其下所有内容。
            rel_l == ig_l || rel_l.starts_with(&(ig_l + "/"))
        } else {
            // 单个名字按路径段匹配：.git 不会误伤 my.git 之类的前缀。
            rel.split('/').any(|seg| seg.eq_ignore_ascii_case(&ig))
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn run_callback(
    func: &Arc<FuncBox>,
    dic: &Arc<BuildValue>,
    scope: &DicVal,
    cap: &ScopeSnapshot,
    dir: &Path,
    json: &str,
    written: &str,
    first: &str,
) {
    scope.root().set("监视事件", Value::Str(json.to_string()));
    scope
        .root()
        .set("监视写入", Value::Str(written.to_string()));
    scope.root().set("监视路径", Value::Str(first.to_string()));
    scope
        .root()
        .set("监视目录", Value::Str(dir.to_string_lossy().into_owned()));
    let _cap = cap.enter();
    match crate::runtime::exec::interp::enter_call_depth() {
        Ok(_guard) => {
            if let Err(e) = call_func_value(dic, scope, func, vec![Value::Str(json.to_string())]) {
                eprintln!("[监视目录] 回调执行失败：{e}");
            }
        }
        Err(e) => eprintln!("[监视目录] 回调执行失败：{e}"),
    }
}
