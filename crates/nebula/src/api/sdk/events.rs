use super::*;
use std::os::raw::c_void;

/// 编译主词库到当前宿主会话（每次重新编译，不进编译缓存）。
///
/// 解析期通过线程局部作用域安装本会话的注入类表（含全局内置类，同名以会话为准），
/// 退出自动恢复；因此可在会话创建线程之外的线程调用，只需保证同一句柄串行。
/// 返回 1 表示编译流程完成；语法 / 语义问题看 [`NebulaHostDiagnostics`]。
#[no_mangle]
pub extern "C" fn NebulaHostCompile(
    h: *mut c_void,
    path: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else {
        return -1;
    };
    let path = unsafe { cstr(path) };
    let text = unsafe { cstr(text) };
    // 会话作用域：解析期能看见本会话的类（加上全局内置类），结束后自动恢复。
    let classes = session.classes.clone();
    let dic = crate::runtime::dict::imports::with_scoped_classes(classes, || {
        Arc::new(NebulaDic::from_text(&path, &text))
    });
    session.dic = Some(dic);
    1
}

/// 把编译诊断转成 JSON 数组文本；主词库与插件共用。
pub(super) fn warnings_json(warnings: &[crate::runtime::core::model::BuildWarning]) -> String {
    let items: Vec<serde_json::Value> = warnings
        .iter()
        .map(|w| {
            serde_json::json!({
                "code": w.code,
                "level": w.level,
                "file": w.file,
                "line": w.line,
                "column": w.column,
                "text": w.text,
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// 最近一次 `Compile` 留下的诊断（JSON 数组，用 `NebulaFreeString` 释放）。
/// 每项形如 `{"code","level","file","line","column","text"}`；未编译时返回 `[]`。
///
/// 存在的理由：`Compile` 只返回 1/-1，编译错误不会在那里冒出来。
/// 宿主应当在 Compile 之后立刻取一次诊断并决定是否继续。
#[no_mangle]
pub extern "C" fn NebulaHostDiagnostics(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let out = match session.dic.as_ref() {
        Some(dic) => warnings_json(&dic.data.warnings),
        None => "[]".to_string(),
    };
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 某个插件装载时的诊断（JSON 数组，结构同 [`NebulaHostDiagnostics`]）。
/// 插件不存在时返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostPluginDiagnostics(
    h: *mut c_void,
    id: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id) else {
        return std::ptr::null_mut();
    };
    let out = warnings_json(&plugin.dic.data.warnings);
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 某个插件声明的事件名（JSON 字符串数组，已排序去重）。
/// 宿主用它做分发过滤：不订这个事件的插件就别 `DispatchPlugin` 了。插件不存在返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostPluginEventTriggers(
    h: *mut c_void,
    id: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id) else {
        return std::ptr::null_mut();
    };
    let out = serde_json::to_string(&event_names(&plugin.dic)).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// Run one trigger against the compiled dictionary. Free with NebulaFreeString.
#[no_mangle]
pub extern "C" fn NebulaHostRun(h: *mut c_void, trigger: *const c_char) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let trigger = unsafe { cstr(trigger) };
    // 运行期作用域：`$类.方法$` 按名字查变量时，先命中本会话的实例。
    // 快照按需缓存，事件热路径上不再克隆这张表。
    let vars = session.runtime_snapshot();
    let out = crate::runtime::core::value::with_host_vars(vars, || dic_run(dic.as_ref(), &trigger));
    CString::new(out).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

/// 把 `payload_json` 解析成「变量名 → 字符串」。空串当作空对象；
/// 非对象或坏 JSON 返回 None（由调用方决定报错方式）。
pub(super) fn parse_event_payload(payload: &str) -> Option<Vec<(String, String)>> {
    if payload.trim().is_empty() {
        return Some(Vec::new());
    }
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let obj = v.as_object()?;
    Some(
        obj.iter()
            .map(|(k, v)| {
                let text = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), text)
            })
            .collect(),
    )
}

/// 在给定词库上跑一次事件；事件名为空或 payload 不是对象时返回 None。
pub(super) fn dispatch_on(
    dic: &NebulaDic,
    event: &str,
    payload: &str,
    host_vars: Arc<HashMap<String, crate::runtime::core::value::Value>>,
) -> Option<String> {
    if event.is_empty() {
        return None;
    }
    let vars = parse_event_payload(payload)?;
    let scope = crate::runtime::core::value::Val::arc();
    scope.set_call_frame(true);
    for (k, v) in vars {
        scope.set(&k, crate::runtime::core::value::Value::Str(v));
    }
    Some(crate::runtime::core::value::with_host_vars(host_vars, || {
        crate::runtime::dict::runner::dic_run_event_with_p(dic, "事件", event, scope)
    }))
}

/// 分发一个事件到**主词库**：执行 `[事件]<名字>` 的处理体。
///
/// `payload_json` 是对象，键值作为字符串变量注入事件帧（`%名字%` 可直接用）。
/// 返回事件输出（可能为空串）；句柄/词库无效、事件名为空、payload 不是 JSON 对象时
/// 返回 `NULL`。输出由 `NebulaFreeString` 释放。
///
/// 已装载插件的事件用 [`NebulaHostDispatchPlugin`]；按 JNI 语义「遍历所有插件并收集动作」
/// 的聚合分发要等动作队列（P1.3）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatch(
    h: *mut c_void,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let event = unsafe { cstr(event) };
    let payload = unsafe { cstr(payload_json) };
    let host_vars = session.runtime_snapshot();
    match dispatch_on(&dic, &event, &payload, host_vars) {
        Some(out) => CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// 词库里声明的事件名（排序去重）。主词库与插件共用。
pub(super) fn event_names(dic: &NebulaDic) -> Vec<String> {
    let mut names: Vec<String> = dic
        .data
        .dic_funcs
        .get("事件")
        .map(|list| {
            list.iter()
                .map(|e| e.trigger.clone())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.dedup();
    names
}

/// 插件的规模指标：`(自有词条数, 自有事件数)`。
///
/// 必须按 `source_path` 过滤：`dic_funcs` 里混着自动并入的内置库公开函数（几十条），
/// 直接求和会把“21 个内置函数”算成插件的词条。只统计本插件文件里声明的条目。
pub(super) fn plugin_stats(dic: &NebulaDic) -> (usize, usize) {
    let own = |e: &Arc<crate::runtime::core::model::BuildDic>| e.source_path.as_ref() == dic.path.as_str();
    let entries = dic.data.dic.iter().filter(|e| own(e)).count()
        + dic
            .data
            .dic_funcs
            .values()
            .flatten()
            .filter(|e| own(e))
            .count();
    // 事件数与 `PluginEventTriggers` 必须同源：那边给的是“能分发到的全部事件”（含引入库），
    // 所以计数也用 event_names，别另算一套。
    (entries, event_names(dic).len())
}

/// 本会话词库里声明的事件名（JSON 字符串数组，`NebulaFreeString` 释放）。
/// 未编译时返回 `NULL`；没有 `[事件]` 词条时返回 `[]`。
#[no_mangle]
pub extern "C" fn NebulaHostEventTriggers(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let out = serde_json::to_string(&event_names(&dic)).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 在会话作用域里编译一段词库（宿主注入的类对它可见，且不会流到别的会话）。
pub(super) fn compile_in_session(session: &HostSession, path: &str, text: &str) -> Arc<NebulaDic> {
    let classes = session.classes.clone();
    crate::runtime::dict::imports::with_scoped_classes(classes, || Arc::new(NebulaDic::from_text(path, text)))
}

/// 装载（或替换）一个插件。`id` 由宿主指定（同名覆盖，便于热重载）；
/// `path` 用于相对引入与报错定位；`text` 是词库源码 —— **目录扫描与文件读取留在宿主侧**，
/// 引擎不猜布局，也不碰沙箱外的东西。
///
/// 返回 `1` 成功，`-1` 表示句柄/`id`/`path` 为空。返回 `1` 只代表**编译完成**，
/// 语法与语义问题在 [`NebulaHostPluginDiagnostics`] 里 —— 装载后应当立刻查一次，
/// 否则会以为插件是好的。
#[no_mangle]
pub extern "C" fn NebulaHostLoadPlugin(
    h: *mut c_void,
    id: *const c_char,
    path: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else { return -1 };
    let id = unsafe { cstr(id) };
    let path = unsafe { cstr(path) };
    let text = unsafe { cstr(text) };
    if id.is_empty() || path.is_empty() {
        return -1;
    }
    // 与主词库同样走会话作用域：插件里也能用宿主注入的类，且不会被别的会话看见。
    let dic = compile_in_session(session, &path, &text);
    session.plugins.insert(id, HostPlugin { path, dic });
    session.epoch += 1;
    1
}

/// 重载一个已存在的插件：沿用原来的 `id` 与 `path`，重新编译新源码，代次 +1。
/// 返回 `1` 成功；`-1` 表示句柄/`id` 为空或插件不存在（要先 `LoadPlugin`）。
///
/// 这是热重载的原语：宿主自己监听文件变化并读出新源码，再调用这里；
/// 引擎不猜文件时间戳，也不替宿主做目录监视。
#[no_mangle]
pub extern "C" fn NebulaHostReloadPlugin(
    h: *mut c_void,
    id: *const c_char,
    text: *const c_char,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else { return -1 };
    let id = unsafe { cstr(id) };
    let text = unsafe { cstr(text) };
    if id.is_empty() {
        return -1;
    }
    let Some(path) = session.plugins.get(&id).map(|p| p.path.clone()) else {
        return -1;
    };
    let dic = compile_in_session(session, &path, &text);
    session.plugins.insert(id, HostPlugin { path, dic });
    session.epoch += 1;
    1
}

/// 插件注册表的代次（装载/卸载/重载各 +1）。坏句柄返回 `-1`。
#[no_mangle]
pub extern "C" fn NebulaHostEpoch(h: *mut c_void) -> c_longlong {
    match host_session(h) {
        Some(session) => session.epoch,
        None => -1,
    }
}

/// 卸载一个插件。返回 `1` 成功，`-1` 表示句柄/`id` 为空或插件不存在。
#[no_mangle]
pub extern "C" fn NebulaHostUnloadPlugin(h: *mut c_void, id: *const c_char) -> c_int {
    let Some(session) = host_session_exclusive(h) else { return -1 };
    let id = unsafe { cstr(id) };
    if id.is_empty() {
        return -1;
    }
    if session.plugins.remove(&id).is_some() {
        session.epoch += 1;
        1
    } else {
        -1
    }
}

/// 已装载插件列表（JSON 数组，`NebulaFreeString` 释放）：
/// `[{"id","path","entries","events"}]`，按 id 排序。
/// `entries` 是总词条数（正文 + 各类函数/事件），`events` 是 `[事件]` 条目数。
#[no_mangle]
pub extern "C" fn NebulaHostListPlugins(h: *mut c_void) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let mut items: Vec<(String, String, usize, usize)> = session
        .plugins
        .iter()
        .map(|(id, p)| {
            let (entries, events) = plugin_stats(&p.dic);
            (id.clone(), p.path.clone(), entries, events)
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let json: Vec<serde_json::Value> = items
        .into_iter()
        .map(|(id, path, entries, events)| {
            serde_json::json!({
                "id": id,
                "path": path,
                "entries": entries,
                "events": events,
            })
        })
        .collect();
    let out = serde_json::to_string(&json).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 运行指定插件的触发词。返回输出；插件不存在或尚未装载时返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostRunPlugin(
    h: *mut c_void,
    id: *const c_char,
    trigger: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let trigger = unsafe { cstr(trigger) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    let out = crate::runtime::core::value::with_host_vars(host_vars, || dic_run(plugin.dic.as_ref(), &trigger));
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 运行插件里**指定段**的某个触发器（`[指令]商店|shop` 这类）。
///
/// `NebulaHostRunPlugin` 按触发器名在全部段里找，遇到 `[函数]商店` 与 `[指令]商店`
/// 同名就会歧义；指令分发必须点名 `section`，否则跑错段。语义与 `NebulaHostDispatchPlugin`
/// 一致：payload 是对象，键值注入帧变量；空串/NULL 当空对象。
#[no_mangle]
pub extern "C" fn NebulaHostRunSection(
    h: *mut c_void,
    id: *const c_char,
    section: *const c_char,
    trigger: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let section = unsafe { cstr(section) };
    let trigger = unsafe { cstr(trigger) };
    let payload = unsafe { cstr(payload_json) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    if section.is_empty() || trigger.is_empty() {
        return std::ptr::null_mut();
    }
    let host_vars = session.runtime_snapshot();
    // 空 payload 也允许：指令可以不带参数。
    let vars = parse_event_payload(&payload).unwrap_or_default();
    let scope = crate::runtime::core::value::Val::arc();
    scope.set_call_frame(true);
    for (k, v) in vars {
        scope.set(&k, crate::runtime::core::value::Value::Str(v));
    }
    let out = crate::runtime::core::value::with_host_vars(host_vars, || {
        crate::runtime::dict::runner::dic_run_event_with_p(&plugin.dic, &section, &trigger, scope)
    });
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// 向指定插件分发事件（语义同 [`NebulaHostDispatch`]，只是作用在注册表里的某个插件上）。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchPlugin(
    h: *mut c_void,
    id: *const c_char,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let event = unsafe { cstr(event) };
    let payload = unsafe { cstr(payload_json) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    match dispatch_on(&plugin.dic, &event, &payload, host_vars) {
        Some(out) => CString::new(out)
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// 向**所有**声明了该事件的插件分发，返回聚合结果（JSON，`NebulaFreeString` 释放）：
/// `{"outputs":[{"id","text"}],"epoch":N}`，按 id 排序，空输出不收录。
///
/// 这就是 JNI `dispatch` 里「遍历插件 + 收集文本」的那一半；另一半（动作队列、取消标记）
/// 在 FFM 模型里属于宿主 —— 宿主方法本身就是 Java 回调，什么时候执行由宿主决定。
/// 坏句柄 / 空事件名 / 非对象 payload 返回 `NULL`。
#[no_mangle]
pub extern "C" fn NebulaHostDispatchAll(
    h: *mut c_void,
    event: *const c_char,
    payload_json: *const c_char,
) -> *mut c_char {
    let event = unsafe { cstr(event) };
    if event.is_empty() {
        return std::ptr::null_mut();
    }
    let payload = unsafe { cstr(payload_json) };
    if parse_event_payload(&payload).is_none() {
        return std::ptr::null_mut();
    }

    // 先把插件快照、宿主变量与代次取出来，分发期间不再持有会话引用：
    // 回调里重入只读 / 运行类 API 时不会与外部 `&mut HostSession` 冲突。
    let (mut plugins, host_vars, epoch) = {
        let Some(session) = host_session(h) else {
            return std::ptr::null_mut();
        };
        let list: Vec<(String, Arc<NebulaDic>)> = session
            .plugins
            .iter()
            .map(|(id, p)| (id.clone(), p.dic.clone()))
            .collect();
        (list, session.runtime_snapshot(), session.epoch)
    };
    plugins.sort_by(|a, b| a.0.cmp(&b.0));
    let mut outputs: Vec<serde_json::Value> = Vec::new();
    for (id, dic) in plugins {
        // 订了才跑：不然每个事件都要在所有插件上建一次执行帧。
        if !event_names(&dic).iter().any(|n| n == &event) {
            continue;
        }
        match dispatch_on(&dic, &event, &payload, host_vars.clone()) {
            Some(text) if !text.is_empty() => {
                outputs.push(serde_json::json!({ "id": id, "text": text }));
            }
            Some(_) => {}
            None => return std::ptr::null_mut(),
        }
    }

    let out = serde_json::json!({
        "outputs": outputs,
        "epoch": epoch,
    })
    .to_string();
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
