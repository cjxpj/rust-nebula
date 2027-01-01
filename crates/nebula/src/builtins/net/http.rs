use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::runtime::dict::runner::{dic_run_with_p, NebulaDic};
use crate::runtime::core::value::{Val, Value};

use super::{err};

/// 设置响应 Cookie：`$设置cookie 名称 值 [有效期秒] [路径] [HttpOnly] [SameSite] [Secure]$`。
/// 默认 HttpOnly、SameSite=Lax；HTTPS 请求自动加 Secure。同名覆盖。
pub(crate) fn set_cookie(d: &mut DicInputs) -> crate::Result<Value> {
    let name = d.inputs.string(1);
    let value = d.inputs.string(2);
    let argc = d.inputs.len();
    let max_age = if argc >= 3 {
        d.inputs.int_checked(3, 0, 315_360_000).map_err(super::err)?
    } else {
        0
    };
    let path = if argc >= 4 {
        d.inputs.string(4)
    } else {
        "/".to_string()
    };
    let http_only = if argc >= 5 {
        let raw = d.inputs.string(5);
        if raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("auto") {
            true
        } else {
            d.inputs.bool(5)
        }
    } else {
        true
    };
    let same_site = if argc >= 6 {
        d.inputs.string(6)
    } else {
        String::new()
    };
    let secure = if argc >= 7 {
        let raw = d.inputs.string(7);
        if raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("auto") {
            crate::net::http::request_is_secure()
        } else {
            d.inputs.bool(7)
        }
    } else {
        crate::net::http::request_is_secure()
    };
    crate::net::http::push_cookie(&name, &value, max_age, &path, http_only, &same_site, secure)
        .map_err(|e| err(format!("设置cookie：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 全部查询参数：按键排序的 JSON 对象字符串（无请求上下文时为 `{}`）。
fn query_all_json() -> String {
    match crate::net::http::request_info() {
        Some(info) => map_all_json(&info.query),
        None => "{}".to_string(),
    }
}

/// 全部表单 / JSON 字段：JSON 体原样返回对象（保留嵌套），表单按键排序。
fn form_all_json() -> String {
    let body = crate::net::http::request_body();
    if !body.is_empty() {
        if let Ok(serde_json::Value::Object(v)) = serde_json::from_slice::<serde_json::Value>(&body)
        {
            if let Ok(s) = serde_json::to_string(&v) {
                return s;
            }
        }
    }
    map_all_json(&crate::net::http::request_form())
}

/// 字符串映射 → 按键排序的 JSON 对象。
fn map_all_json(map: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut obj = serde_json::Map::new();
    for k in keys {
        if let Some(v) = map.get(k) {
            obj.insert(k.clone(), serde_json::Value::String(v.clone()));
        }
    }
    serde_json::to_string(&serde_json::Value::Object(obj)).unwrap_or_else(|_| "{}".to_string())
}

/// 内置函数「设置头部」实现。
pub(crate) fn set_header(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = match d.inputs.get(1) {
        Some(Value::Str(s)) => s.clone(),
        _ => return Err(super::err("参数错误1")),
    };
    let val = match d.inputs.get(2) {
        Some(Value::Str(s)) => s.clone(),
        _ => return Err(super::err("参数错误2")),
    };
    crate::net::http::set_response_header(&key, &val);
    Ok(Value::Str(String::new()))
}

/// 内置函数「响应状态」实现。
pub(crate) fn response_status(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let code = d.inputs.int_checked(1, 100, 599).map_err(super::err)? as u16;
    crate::net::http::set_response_status(code);
    Ok(Value::Str(String::new()))
}

/// 内置函数「get」实现。
pub(crate) fn get(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // `$get$` 取全部查询参数；`$get 键$` 取单个（读不到返回空串）；`$get 键 默认值$` 带缺省值。
    if d.inputs.is_empty() {
        return Ok(Value::Str(query_all_json()));
    }
    let key = d.inputs.string(1);
    if !key.is_empty() {
        if let Some(info) = crate::net::http::request_info() {
            if let Some(v) = info.query.get(&key) {
                if !v.is_empty() {
                    return Ok(Value::Str(v.clone()));
                }
            }
        }
    }
    if d.inputs.len_ok(&["2"]) {
        return Ok(Value::Str(d.inputs.string(2)));
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「post」实现。
pub(crate) fn post(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // `$post$` 取全部表单 / JSON 字段；`$post 键$` / `$post 键 默认值$` 与 get 一致。
    if d.inputs.is_empty() {
        return Ok(Value::Str(form_all_json()));
    }
    let key = d.inputs.string(1);
    if !key.is_empty() {
        if let Some(v) = crate::net::http::request_form_get(&key) {
            if !v.is_empty() {
                return Ok(Value::Str(v));
            }
        }
    }
    if d.inputs.len_ok(&["2"]) {
        return Ok(Value::Str(d.inputs.string(2)));
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「输出片段」实现。
pub(crate) fn output_chunk(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // 流式输出一段正文：HTTP/1.1 立即以 chunked 下发，HTTP/2 走 DATA 帧；
    // 不能流式时暂存，随响应一次性返回。
    let data = match d.inputs.get(1) {
        Some(Value::Bytes(b)) => b.to_vec(),
        _ => d.inputs.string(1).into_bytes(),
    };
    crate::net::http::write_stream_chunk(&data);
    Ok(Value::Str(String::new()))
}

/// 内置函数「输出文件」实现。
pub(crate) fn output_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = d.inputs.string(1);
    if path.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    match std::fs::read(&path) {
        Ok(bytes) => {
            crate::net::http::set_response_body(bytes);
            Ok(Value::Str(String::new()))
        }
        Err(_) => {
            crate::net::http::set_response_status(404);
            Ok(Value::Str(String::new()))
        }
    }
}

/// 内置函数「输出静态」实现。
pub(crate) fn output_static(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // 静态直出：按 Accept-Encoding 选择同目录 .br/.gz，处理 ETag/304 与 Range。
    // 第 2 参数是浏览器缓存秒数，0 表示 no-cache（适合 index.html）。
    let path = crate::builtins::expand_at_path(&d.inputs.string(1));
    if path.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let secs = if d.inputs.len_ok(&["2"]) {
        match d.inputs.string(2) {
            s if s.trim().is_empty() => 0,
            s => s.trim().parse::<i64>().map_err(|_| {
                crate::base::error::EngineError::new(format!(
                    "参数错误：缓存秒数需要整数，实际 {}",
                    s.trim()
                ))
            })?,
        }
    } else {
        0
    };
    let cache = if secs > 0 {
        format!("public, max-age={secs}")
    } else {
        "no-cache".to_string()
    };
    if crate::net::http::serve_static_file(std::path::Path::new(&path), Some(&cache)) {
        Ok(Value::Str(String::new()))
    } else {
        crate::net::http::set_response_status(404);
        Ok(Value::Str(String::new()))
    }
}

/// 内置函数「执行词库函数」实现。
pub(crate) fn exec_dic_function(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::runtime::dict::compiled::ensure_external_dic_allowed("执行词库函数")?;
    let path = d.inputs.string(1);
    if path.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let func = d.inputs.string(2);
    if func.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let args: Vec<String> = d
        .inputs
        .list
        .iter()
        .skip(3)
        .map(crate::runtime::core::value::convert::any_to_string)
        .collect();
    match exec_dic_func(d, &path, &func, &args, None) {
        Ok(out) => Ok(Value::Str(out)),
        Err(e) => Err(err(format!("执行词库函数：{}", e.message))),
    }
}

/// 内置函数「执行网页词库文件」实现。
pub(crate) fn exec_web_dic_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::runtime::dict::compiled::ensure_external_dic_allowed("执行网页词库文件")?;
    let path = crate::builtins::expand_at_path(&d.inputs.string(1));
    if path.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    match crate::net::webdic::run_web_file(&path) {
        Ok(o) => Ok(Value::Str(String::from_utf8_lossy(&o.body).to_string())),
        Err(e) => Err(err(format!("执行网页词库文件：{}", e.message))),
    }
}

/// 内置函数「执行网页词库」实现。
pub(crate) fn exec_web_dic(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::runtime::dict::compiled::ensure_external_dic_allowed("执行网页词库")?;
    let data = d.inputs.string(1);
    if data.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    match exec_web_data(&data) {
        Ok(out) => Ok(Value::Str(out)),
        Err(e) => Err(err(format!("执行网页词库：{}", e.message))),
    }
}

/// 内置函数「执行PHP网页词库」实现。
pub(crate) fn exec_php_web_dic(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Err(err("执行PHP网页词库：暂未实现（引擎未内置 PHP 运行时）"))
}

/// 内置函数「执行PHP网页词库文件」实现。
pub(crate) fn exec_php_web_dic_file(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Err(err(
        "执行PHP网页词库文件：暂未实现（引擎未内置 PHP 运行时）",
    ))
}

/// 内置函数「编译词库」实现。
pub(crate) fn compile_dic_entry(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::runtime::dict::compiled::ensure_external_dic_allowed("编译词库")?;
    compile_dic(&d.inputs.string(1))
}

/// 内置函数「创建执行」实现。
pub(crate) fn create_http_runner(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(create_runner(d))
}

/// 注入函数的处理器：调用时把执行器 `设置变量` 的变量作为函数局部变量带入目标函数。
fn injected_handler(
    vars: &Arc<Mutex<HashMap<String, Value>>>,
    path: String,
    func: String,
) -> NasFunc {
    let vars = vars.clone();
    Arc::new(move |di: &mut DicInputs| {
        let mut args: Vec<String> = Vec::new();
        for i in 1..=di.inputs.len() {
            args.push(di.inputs.string(i));
        }
        let seed = vars.lock().unwrap().clone();
        let out = exec_dic_func(di, &path, &func, &args, Some(&seed))?;
        Ok(Value::Str(out))
    })
}

/// 从函数值 / 函数值列表里取 (词库文件, 函数名)：只认词条函数值（`%函数@名%`）。
fn pointer_targets(v: &Value, out: &mut Vec<(String, String)>) -> crate::base::error::Result<()> {
    match v {
        Value::Func(b) => match &b.body {
            crate::runtime::core::model::FuncBody::Entry(e) => {
                let path = e.source_path.to_string();
                if path.is_empty() {
                    return Err(crate::base::error::EngineError::new(format!(
                        "注入函数：函数 {} 没有来源文件",
                        e.trigger
                    )));
                }
                out.push((path, e.trigger.clone()));
            }
            crate::runtime::core::model::FuncBody::Text { .. } => {
                return Err(crate::base::error::EngineError::new(
                    "注入函数：匿名函数块没有可注入的名字，请用 %函数@名%",
                ))
            }
        },
        Value::List(items) => {
            for item in items.iter() {
                pointer_targets(&item, out)?;
            }
        }
        Value::Tuple(items) => {
            for item in items.iter() {
                pointer_targets(item, out)?;
            }
        }
        // 空列表（`f:[]` 还没被装饰器填过）视作没有要注入的函数。
        Value::Str(s) if s.trim() == "[]" => {}
        other => {
            return Err(crate::base::error::EngineError::new(format!(
                "注入函数：需要函数指针或函数指针列表，实际为 {}",
                crate::runtime::core::value::convert::any_to_string(other)
            )))
        }
    }
    Ok(())
}

/// 执行词库函数 <路径> <函数名> [参数…]：加载子词库文件并按名调用其函数。
/// seed 为注入函数准备的上下文变量（执行器 `设置变量` 的产物），会作为函数局部变量注入。
fn exec_dic_func(
    d: &crate::runtime::core::inputs::DicInputs,
    path: &str,
    func: &str,
    args: &[String],
    seed: Option<&HashMap<String, Value>>,
) -> crate::base::error::Result<String> {
    crate::init();
    let path = crate::builtins::expand_at_path(path);
    let mut dic = NebulaDic::from_file(&path)?;
    let root = d.v.root();
    // 调用方根帧被临时借给子词库做作用域：执行入口会往根帧写 `_词库路径_`，
    // 用完必须还原，否则调用方后续报错会被错误归属到被调词库文件。
    let saved_path = root.get_raw("_词库路径_");
    dic.val.scope = root.clone();
    // 调用方根帧临时挂到目标库模块上：子库函数里 `%库目录%` / 库模块变量都能读到。
    // 但必须用完还原——直接把父帧换掉会让调用方自己的模块链断掉，之后它的
    // `@错误{…}` / `@库项 …` 就找不到模板，退化成 `_结构N.键::值@类型` 文本，
    // 面板的失败响应也就成了不可解析的字符串。
    let saved_parent = if let Some(lib) = crate::runtime::dict::runner::lib_name_of_path(&path) {
        let module = crate::runtime::dict::runner::lib_module(&lib);
        // 调用方根帧本身就是该库模块时不能再把父帧指向自己：自引用会让变量查找无限递归。
        if std::sync::Arc::ptr_eq(&root, &module) {
            None
        } else {
            let prev = root.parent();
            root.set_parent(Some(module));
            Some(prev)
        }
    } else {
        None
    };
    {
        let bv = dic.build_mut();
        for (k, v) in d.dic.my_func.iter() {
            bv.my_func.insert(k.clone(), v.clone());
        }
        if !d.dic.class.is_empty() {
            // 子词库自己的类优先：父类只补缺，不能覆盖同名类（库别名类常与业务类重名）。
            for (name, cls) in d.dic.class.iter() {
                bv.class.entry(name.clone()).or_insert_with(|| cls.clone());
            }
            bv.refresh_has_classes();
            bv.class_values = std::sync::OnceLock::new();
        }
        for k in ["函数", "公开函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
                    // 父词库的 main 绝不能并入子词库：执行器「执行」方法的数据里
                    // 没有 main 时，trigger 会回落到父 main，导致执行器无限递归。
                    if f.trigger == crate::runtime::core::model::MAIN_TRIGGER {
                        continue;
                    }
                    if !crate::runtime::core::model::is_merge_reserved(&f.trigger) {
                        list.push(f.clone());
                    }
                }
            }
        }
        bv.func_index = std::sync::OnceLock::new();
    }
    let seed_p = Val::arc();
    if let Some(seed) = seed {
        for (k, v) in seed {
            seed_p.set(k, v.clone());
        }
    }
    let out = crate::runtime::dict::runner::call_func_with_p(&dic, func, args, seed_p);
    match saved_path {
        Some(v) => root.set_raw("_词库路径_", v),
        None => root.remove_key("_词库路径_"),
    }
    if let Some(prev) = saved_parent {
        root.set_parent(prev);
    }
    Ok(out)
}

pub struct ExecOutcome {
    pub output: String,
    pub vars: HashMap<String, Value>,
}

/// 把 [ExecOutcome] 封装为面对象。
fn exec_result_value(outcome: ExecOutcome) -> Value {
    let output = Arc::new(outcome.output);
    let vars = Arc::new(outcome.vars);
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let output = output.clone();
        fn_map.insert(
            "结果".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Str((*output).clone()))) as NasFunc,
        );
    }
    {
        let vars = vars.clone();
        fn_map.insert(
            "变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    let map: IndexMap<String, Value> =
                        vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    return Ok(Value::map(map));
                }
                Ok(vars
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| Value::Str(String::new())))
            }) as NasFunc,
        );
    }
    Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 子词库来源：隔离执行时原样交给 worker，进程内执行时由调用方先编译成 NebulaDic。
enum ChildSource {
    /// 内联源码（$执行器.执行$）。
    Inline(String),
    /// 词库文件（$执行器.执行文件$）；real 非空表示正文取自另一个文件。
    File { path: String, real: String },
}

/// 执行器隔离错误的统一前缀，与 worker_client 返回的错误文本保持一致。
const ISOLATION_PREFIX: &str = "执行器隔离：";

/// 执行器当前是否处于隔离子进程模式（local 上的「隔离」开关）。
fn isolation_on(local: &Val) -> bool {
    !matches!(
        local.get_str("隔离").trim(),
        "" | "false" | "0" | "否" | "关闭"
    )
}

/// 执行器当前是否启用函数黑白名单（与路径/网络沙箱分开）。
fn function_sandbox_on(local: &Val) -> bool {
    let raw = local.get_str("函数沙箱");
    !matches!(raw.trim(), "false" | "0" | "否" | "关闭")
}

/// 写入函数黑白名单开关。
fn set_function_sandbox(local: &Val, raw: &str) -> Value {
    let state = if !matches!(raw.trim(), "false" | "0" | "否" | "关闭") {
        "true"
    } else {
        "false"
    };
    local.set("函数沙箱", Value::Str(state.to_string()));
    Value::Str(String::new())
}

/// local 上路径/网络沙箱开关的原始值；缺省视为 true。
fn path_sandbox_flag(local: &Val) -> bool {
    !matches!(
        local.get_str("路径沙箱").trim(),
        "false" | "0" | "否" | "关闭"
    )
}

/// 执行器当前是否启用路径/网络沙箱；未显式设置时默认关闭。
fn path_sandbox_on(local: &Val) -> bool {
    path_sandbox_flag(local)
}

/// 一键隔离：同时切换函数名单与路径/网络沙箱；这是沙箱唯一的运行期开关。
fn set_one_key_sandbox(local: &Val, raw: &str) -> Value {
    let on = !matches!(raw.trim(), "false" | "0" | "否" | "关闭");
    // 先写函数名单再写路径：两个键始终一致，避免出现「路径关闭、名单仍开」的错觉。
    let _ = set_function_sandbox(local, if on { "true" } else { "false" });
    local.set(
        "路径沙箱",
        Value::Str(if on { "true" } else { "false" }.to_string()),
    );
    Value::Str(String::new())
}

/// 单独写路径沙箱开关；关闭路径时函数名单也同步关闭（路径关闭后名单无法生效）。
fn set_path_sandbox(local: &Val, raw: &str) -> Value {
    let on = !matches!(raw.trim(), "false" | "0" | "否" | "关闭");
    local.set(
        "路径沙箱",
        Value::Str(if on { "true" } else { "false" }.to_string()),
    );
    if !on {
        let _ = set_function_sandbox(local, "false");
    }
    Value::Str(String::new())
}

/// 执行器显式能力开关：缺省（未写键）视为关闭。
fn exec_flag_on(local: &Val, key: &str) -> bool {
    matches!(local.get_str(key).trim(), "true" | "1" | "是" | "开启")
}

/// 写入执行器显式能力开关；无参按开启处理。
fn set_exec_flag(local: &Val, key: &str, raw: &str) -> Value {
    let on = !matches!(raw.trim(), "false" | "0" | "否" | "关闭");
    local.set(
        key,
        Value::Str(if on { "true" } else { "false" }.to_string()),
    );
    Value::Str(String::new())
}

/// 隔离模式只支持「源码/文件 + 单次触发 + 标量变量」，其余形式显式拒绝而不是静默回退。
fn isolation_unsupported() -> crate::base::error::EngineError {
    crate::base::error::EngineError::new(format!("{ISOLATION_PREFIX}暂不支持该调用形式"))
}

/// 执行器的工作目录（`@/` 与相对引入的资源根）；空串表示不覆盖子词库路径。
fn runner_workdir(local: &Val) -> String {
    local.get_str("工作目录").trim().to_string()
}

/// 把工作目录解析成编译期虚拟源码路径，让 `@/` 与相对引入落到该目录。
/// 支持数据目录相对路径、绝对路径与 `@/` 前缀；空工作目录返回 None。
fn runner_compile_path(d: &DicInputs, workdir: &str, file_name: &str) -> Option<String> {
    let raw = workdir.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = match crate::builtins::at_path(d, raw) {
        Some(path) => path,
        None => crate::runtime::dict::imports::abs_path_of(raw)
            .to_string_lossy()
            .into_owned(),
    };
    Some(
        Path::new(&dir)
            .join(file_name)
            .to_string_lossy()
            .into_owned(),
    )
}

/// 变量值 → JSON 标量；复合值（列表/映射/类/函数）无法跨进程原样传递。
fn json_scalar(value: &Value) -> Option<serde_json::Value> {
    match value {
        Value::Str(s) => Some(serde_json::Value::String(s.clone())),
        Value::Number(n) => Some(crate::runtime::core::value::number::to_json(n)),
        Value::Bool(b) => Some(serde_json::Value::Bool(*b)),
        _ => None,
    }
}

/// 下发给 worker 的允许路径：全局沙箱放行的前缀 + 执行器默认的应用/库目录，
/// 与进程内 executor_policy 一致；隔离不能让文件范围比进程内执行更宽。
fn isolation_allow_paths() -> Vec<String> {
    let mut out = crate::security::sandbox::current().allow_paths;
    for root in [crate::base::paths::app_dir_path(), crate::base::paths::pkg_root()] {
        let text = root.to_string_lossy().to_string();
        if !text.is_empty() && !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

/// 隔离执行：只把源码/文件、触发词、标量变量与允许路径交给 worker；父进程的函数表、
/// 类与变量都不进入子词库（这些是进程内对象，跨进程等于绕过隔离边界）。
///
/// worker 进程由 worker_client 的常驻池管理（默认 4 个、空闲回收、崩溃重建），
/// 因此复用进程时也不能依赖 worker 里的任何残留状态：每个请求都重新加载词库并注入
/// 变量，隔离执行仍只回输出文本，不回传变量表。
#[allow(clippy::too_many_arguments)]
fn run_child_isolated(
    trigger: &str,
    mode: &str,
    injected: &HashMap<String, Value>,
    injected_funcs: &HashMap<String, NasFunc>,
    source: &ChildSource,
    path_sandbox: bool,
    sandbox: Option<&(HashSet<String>, HashSet<String>)>,
    allow_process: bool,
    allow_caps: bool,
) -> crate::base::error::Result<ExecOutcome> {
    if !matches!(mode.trim(), "" | "独立") {
        // 继承/互通/事件模式依赖父进程的变量表或事件表，worker 拿不到。
        return Err(isolation_unsupported());
    }
    if !injected_funcs.is_empty() {
        // 注入函数是父进程里的函数指针，无法序列化。
        return Err(isolation_unsupported());
    }
    let (source_text, path) = match source {
        ChildSource::Inline(text) => (text.clone(), String::new()),
        ChildSource::File { path, real } => {
            if !real.trim().is_empty() {
                // 真实路径模式用虚拟路径执行另一份正文，而隔离协议只有 source/path 二选一。
                return Err(isolation_unsupported());
            }
            (String::new(), path.clone())
        }
    };
    if source_text.is_empty() && path.is_empty() {
        return Err(isolation_unsupported());
    }
    let mut args = serde_json::Map::new();
    for (name, value) in injected {
        let Some(value) = json_scalar(value) else {
            return Err(isolation_unsupported());
        };
        args.insert(name.clone(), value);
    }
    let program = crate::extension::worker_client::default_worker_program().ok_or_else(|| {
        crate::base::error::EngineError::new(format!(
            "{ISOLATION_PREFIX}找不到 worker 程序（可用 settings::EXECUTOR_WORKER 指定）"
        ))
    })?;
    let request = crate::extension::worker::WorkerRequest {
        // 单次模式不需要编号；池模式由 worker_client 分配并回填。
        id: 0,
        source: source_text,
        path,
        trigger: trigger.to_string(),
        args,
        // 复用宿主的墙钟上限；worker 侧还会用同一超时做自保看门狗。
        timeout_ms: crate::host::settings::max_wall_ms(),
        allow_paths: isolation_allow_paths(),
        path_sandbox,
        func_sandbox: sandbox.is_some(),
        func_block: sandbox.map(|(block, _)| block.iter().cloned().collect()),
        func_allow: sandbox.map(|(_, allow)| allow.iter().cloned().collect()),
        allow_process_exec: allow_process,
        allow_caps,
    };
    // 默认走常驻池复用进程；池被关掉（EXECUTOR_POOL_SIZE = 0）时退回每次新建。
    let output = if crate::extension::worker_client::pool_enabled() {
        crate::extension::worker_client::run_pooled(&request, &program)
    } else {
        crate::extension::worker_client::run_isolated(&request, &program)
    }
    .map_err(crate::base::error::EngineError::new)?;
    // 隔离执行只回输出文本：变量表留在 worker 进程里，不回传（文档记为限制）。
    Ok(ExecOutcome {
        output,
        vars: HashMap::new(),
    })
}

/// 以指定执行模式运行一个子词库（数据/文件共用）： - mode：独立 / 继承 / 继承函数 / 互通（未知按「独立」处理）；内部 表示以 [内部]触发词 执行； - base_p：继承 / 互通 的变量来源（调用方局部变量表；自动引入库的
#[allow(clippy::too_many_arguments)]
fn run_child(
    d: &DicInputs,
    dic: Option<NebulaDic>,
    trigger: &str,
    mode: &str,
    base_p: Arc<Val>,
    injected: &HashMap<String, Value>,
    sandbox: Option<(HashSet<String>, HashSet<String>)>,
    path_sandbox: bool,
    allow_process: bool,
    allow_caps: bool,
    injected_funcs: &HashMap<String, NasFunc>,
    source: Option<&ChildSource>,
) -> crate::base::error::Result<ExecOutcome> {
    // 隔离开启时父词库的函数表、类与变量一律不并进子词库，源码或路径直接交给 worker。
    if let Some(source) = source {
        return run_child_isolated(
            trigger,
            mode,
            injected,
            injected_funcs,
            source,
            path_sandbox,
            sandbox.as_ref(),
            allow_process,
            allow_caps,
        );
    }
    let Some(mut dic) = dic else {
        return Err(crate::base::error::EngineError::new("执行器：子词库缺失"));
    };
    crate::init();

    let seed_p = match mode {
        "继承" => {
            let fv = Val::arc();
            fv.reset(base_p.get_all());
            Some(fv)
        }
        "互通" => Some(base_p.clone()),
        _ => None,
    };
    let p = seed_p.unwrap_or_else(Val::arc);
    for (k, v) in injected {
        p.set(k, v.clone());
    }

    dic.val.scope = if mode == "独立" || mode.is_empty() {
        Val::arc()
    } else {
        d.v.root()
    };
    if let Some(lib) = crate::runtime::dict::runner::lib_name_of_path(&dic.path) {
        let module = crate::runtime::dict::runner::lib_module(&lib);
        // 同上：根帧已经是该库模块时跳过，避免父帧自引用。
        if !std::sync::Arc::ptr_eq(&dic.val.scope, &module) {
            dic.val.scope.set_parent(Some(module));
        }
    }

    // 子词库需要独立的沙箱 / 函数表：命中共享缓存时先浅拷贝一份再改写。
    let bv = dic.build_mut();
    {
        // 路径/网络沙箱由一键隔离开关控制（默认关闭）；函数名单可独立关闭。
        bv.sandbox = path_sandbox;
        bv.func_sandbox = sandbox.is_some();
        if let Some((block, allow)) = &sandbox {
            bv.sandbox_funcs = block.clone();
            bv.sandbox_allow = allow.clone();
        } else {
            bv.sandbox_funcs.clear();
            bv.sandbox_allow.clear();
        }
        for (k, v) in d.dic.my_func.iter() {
            bv.my_func.insert(k.clone(), v.clone());
        }
        for (k, v) in injected_funcs {
            bv.my_func.insert(k.clone(), v.clone());
        }
        bv.callable_names = std::sync::OnceLock::new();
        if !d.dic.class.is_empty() {
            // 子词库自己的类优先：父类只补缺，不能覆盖同名类（库别名类常与业务类重名）。
            for (name, cls) in d.dic.class.iter() {
                bv.class.entry(name.clone()).or_insert_with(|| cls.clone());
            }
            bv.refresh_has_classes();
            bv.class_values = std::sync::OnceLock::new();
        }
        let mut funcs_merged = false;
        for k in ["函数", "公开函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
                    // 父词库的 main 绝不能并入子词库：执行器「执行」方法的数据里
                    // 没有 main 时，trigger 会回落到父 main，导致执行器无限递归。
                    if f.trigger == crate::runtime::core::model::MAIN_TRIGGER {
                        continue;
                    }
                    if !crate::runtime::core::model::is_merge_reserved(&f.trigger) {
                        list.push(f.clone());
                    }
                }
                funcs_merged = true;
            }
        }
        if matches!(mode, "继承" | "继承函数" | "互通") {
            for (k, v) in d.dic.dic_funcs.iter() {
                if matches!(k.as_str(), "函数" | "公开函数") {
                    continue;
                }
                bv.dic_funcs
                    .entry(k.clone())
                    .or_default()
                    .extend(v.iter().cloned());
                funcs_merged = true;
            }
        }
        if funcs_merged {
            bv.func_index = std::sync::OnceLock::new();
        }
    }

    let event_mode = mode == "内部" || (!mode.is_empty() && dic.data.dic_funcs.contains_key(mode));
    let g = dic.val.root().clone();
    let (output, p_vars) = if event_mode {
        let ep = Val::arc();
        ep.reset(base_p.get_all());
        // 事件模式重建局部变量表，注入变量同样要带进来。
        for (k, v) in injected {
            ep.set(k, v.clone());
        }
        // 事件执行不走 run_ctx，需要自己登记词库作用域，子词库的 `[变量]` 才能命中自己。
        let _dic_scope = crate::runtime::render::template::enter_func_index(
            dic.data.get_func_index(),
            dic.data.clone(),
            g.clone(),
        );
        let _getter_root = crate::runtime::render::template::enter_getter_root(dic.data.clone(), ep.clone());
        let out = crate::runtime::dict::runner::dic_run_event_with_p(&dic, mode, trigger, ep.clone());
        (out, ep.get_all())
    } else {
        // 注入变量写在运行帧上；`[变量]` 正文以运行帧为父帧，才能读到这些注入值。
        let _getter_root = crate::runtime::render::template::enter_getter_root(dic.data.clone(), p.clone());
        let out = dic_run_with_p(&dic, trigger, p.clone());
        (out, p.get_all())
    };
    let mut vars = p_vars;
    for (k, v) in g.get_all() {
        vars.entry(k).or_insert(v);
    }
    Ok(ExecOutcome { output, vars })
}

/// 执行网页词库：渲染一段网页词库源码。
fn exec_web_data(data: &str) -> crate::base::error::Result<String> {
    crate::init();
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("nebula_execweb_{}_{}.wn", std::process::id(), n));
    std::fs::write(&path, data.as_bytes())?;
    let res = crate::net::webdic::run_web_file(&path.to_string_lossy());
    let _ = std::fs::remove_file(&path);
    match res {
        Ok(o) => Ok(String::from_utf8_lossy(&o.body).to_string()),
        Err(e) => Err(e),
    }
}

/// 编译词库：返回 {编译数据, 报错数据, 警告数据}。
fn compile_dic(text: &str) -> crate::base::error::Result<Value> {
    if text.is_empty() {
        return Ok(Value::map(IndexMap::new()));
    }
    let lines = crate::base::util::split_lines(text.as_bytes());
    let bv = crate::lang::parser::build_dic("服务器", &lines);

    let mut errs: Vec<Value> = Vec::new();
    let mut warns: Vec<Value> = Vec::new();
    for w in &bv.warnings {
        let mut m: IndexMap<String, Value> = IndexMap::new();
        m.insert("line".to_string(), Value::number(w.line as f64));
        if !w.file.is_empty() {
            m.insert("file".to_string(), Value::Str(w.file.clone()));
        }
        m.insert("text".to_string(), Value::Str(w.text.clone()));
        m.insert("level".to_string(), Value::Str(w.level.clone()));
        let v = Value::map(m);
        if w.level == "error" {
            errs.push(v);
        } else {
            warns.push(v);
        }
    }
    let compiled = match crate::runtime::dict::imports::marshal_build_value(&bv) {
        Ok(bytes) => Value::Bytes(Arc::new(bytes)),
        Err(_) => Value::Str(String::new()),
    };
    let mut out: IndexMap<String, Value> = IndexMap::new();
    out.insert("编译数据".to_string(), compiled);
    out.insert("报错数据".to_string(), Value::list(errs));
    out.insert("警告数据".to_string(), Value::list(warns));
    Ok(Value::map(out))
}

/// 函数名集合 → JSON 数组文本（排序，空集为 []）。
fn names_json(set: &HashSet<String>) -> String {
    let mut v: Vec<&String> = set.iter().collect();
    v.sort();
    serde_json::to_string(&v).unwrap_or_else(|_| "[]".to_string())
}

/// JSON 数组文本 → 函数名集合（解析失败按空集）。
fn parse_names(s: &str) -> HashSet<String> {
    serde_json::from_str::<Vec<String>>(s)
        .map(|v| v.into_iter().filter(|x| !x.is_empty()).collect())
        .unwrap_or_default()
}

/// 解析 `设置变量` 的单参数批量写法：对象值直接取键值，`{…}` 文本先按 JSON 对象解析，
/// 失败再按顶层逗号拆 `键:值` / `键=值`（键值两端引号去掉，值按文本写入）。
/// 返回 None 表示不是对象写法（沿用「变量名」单参数旧行为），`{…}` 写坏时报错。
fn batch_var_pairs(v: &Value) -> crate::Result<Option<Vec<(String, Value)>>> {
    if let Value::Map(map) = v {
        return Ok(Some(
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        ));
    }
    let Value::Str(s) = v else {
        return Ok(None);
    };
    let text = s.trim();
    let Some(inner) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        return Ok(None);
    };
    if let Some(Value::Map(map)) = crate::runtime::core::value::convert::is_json_result(text) {
        return Ok(Some(
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        ));
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    for raw in split_loose_var_items(inner) {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        match crate::runtime::core::inputs::split_once_top_level(item, ':')
            .or_else(|| crate::runtime::core::inputs::split_once_top_level(item, '='))
        {
            Some((k, val)) => {
                let key = unquote_key_value(k.trim());
                if key.is_empty() {
                    return Err(crate::base::error::EngineError::new("设置变量：变量名不能为空"));
                }
                out.push((key, Value::Str(val.trim().to_string())));
            }
            // 值里带逗号时会被拆成多段：没有 `键:` 的段并回上一项的值。
            None => match out.last_mut() {
                Some((_, Value::Str(prev))) => {
                    prev.push(',');
                    prev.push_str(item);
                }
                _ => {
                    return Err(crate::base::error::EngineError::new(
                        "设置变量：对象写法需要 `键:值`，或改用 JSON 对象 `{\"键\":值}`",
                    ))
                }
            },
        }
    }
    for (_, v) in out.iter_mut() {
        if let Value::Str(s) = v {
            *s = unquote_key_value(s.trim());
        }
    }
    Ok(Some(out))
}

/// 按顶层逗号拆分 `{…}` 内容：只跟踪括号深度、不把引号当结构，
/// 这样值里的引号不会吞掉后续键值对（逗号造成的碎段由调用方并回上一个值）。
fn split_loose_var_items(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut escaped = false;
    for (i, c) in inner.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                out.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&inner[start..]);
    out
}

/// 去掉键值两端成对的引号（`"名"` / `'名'`）。
fn unquote_key_value(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

/// 创建执行：返回执行器面对象。
fn create_runner(d: &DicInputs) -> Value {
    let mode = d.inputs.string_default(1, "独立");
    let workdir = d.inputs.string_default(2, "");

    let local = Val::arc();
    local.set("模式", Value::Str(mode));
    let blocked: HashSet<String> = crate::security::sandbox::default_blocked().into_iter().collect();
    local.set("禁用函数", Value::Str(names_json(&blocked)));
    local.set("允许函数", Value::Str("[]".to_string()));
    // 沙箱开关全部由词库按需打开，创建时默认关闭。
    local.set("函数沙箱", Value::Str("false".to_string()));
    local.set("进程执行", Value::Str("false".to_string()));
    local.set("高危能力", Value::Str("false".to_string()));
    local.set("路径沙箱", Value::Str("false".to_string()));
    local.set(
        "隔离",
        Value::Str(if crate::host::settings::executor_isolation() {
            "true".to_string()
        } else {
            "false".to_string()
        }),
    );
    // 0 表示沿用宿主上限；设置后只能收紧。
    local.set("调用深度", Value::number(0.0));
    // 空串表示沿用子词库自身的路径；设置后 `@/` 与相对引入都落到该目录。
    local.set("工作目录", Value::Str(workdir));
    let caller_p = d.caller_p.clone();
    let vars: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));
    let funcs: Arc<Mutex<HashMap<String, crate::runtime::core::model::NasFunc>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let imports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    {
        let local = local.clone();
        fn_map.insert(
            "设置执行模式".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                local.set("模式", Value::Str(d.inputs.string(1)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置一键隔离".to_string(),
            Arc::new(move |d: &mut DicInputs| Ok(set_one_key_sandbox(&local, &d.inputs.string(1))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置函数沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| Ok(set_function_sandbox(&local, &d.inputs.string(1))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "函数沙箱状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(function_sandbox_on(&local))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置路径沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| Ok(set_path_sandbox(&local, &d.inputs.string(1))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "路径沙箱状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(path_sandbox_on(&local)))) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置进程执行".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                Ok(set_exec_flag(&local, "进程执行", &d.inputs.string(1)))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "进程执行状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(exec_flag_on(&local, "进程执行"))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置高危能力".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                Ok(set_exec_flag(&local, "高危能力", &d.inputs.string(1)))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "高危能力状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(exec_flag_on(&local, "高危能力"))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置隔离".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 与函数沙箱不同：隔离是部署选项，允许被执行的词库按调用点关闭。
                let on = !matches!(d.inputs.string(1).trim(), "false" | "0" | "否" | "关闭");
                let state = if on { "true" } else { "false" };
                local.set("隔离", Value::Str(state.to_string()));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "隔离状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| Ok(Value::Bool(exec_flag_on(&local, "隔离"))))
                as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置调用深度".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let raw = d.inputs.string(1);
                let min = crate::security::quota::min_max_call_depth();
                let max = crate::security::quota::max_configured_call_depth();
                let msg = format!("设置调用深度：需要 {min} 到 {max} 之间的整数");
                let n = raw
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| crate::base::error::EngineError::new(msg.clone()))?;
                if !(min..=max).contains(&n) {
                    return Err(crate::base::error::EngineError::new(msg));
                }
                let cap = n.min(crate::security::quota::effective_max_call_depth());
                local.set("调用深度", Value::number(cap as f64));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置工作目录".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                local.set("工作目录", Value::Str(d.inputs.string(1)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    for (name, allow, del) in [
        ("禁用函数", false, false),
        ("删除禁用函数", false, true),
        ("允许函数", true, false),
        ("删除允许函数", true, true),
    ] {
        let local = local.clone();
        fn_map.insert(
            name.to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let key = if allow {
                    "允许函数"
                } else {
                    "禁用函数"
                };
                let mut set = parse_names(&local.get_str(key));
                for n in d.inputs.string_after_list(1) {
                    if n.is_empty() {
                        continue;
                    }
                    if del {
                        set.remove(&n);
                    } else {
                        set.insert(n);
                    }
                }
                local.set(key, Value::Str(names_json(&set)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let vars = vars.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 单参数写 `{…}` 对象时一次写入整张变量表；其余写法仍按「变量名 值」写单个变量。
                if d.inputs.len() == 1 {
                    if let Some(pairs) = batch_var_pairs(&d.inputs.get_cloned(1))? {
                        let mut g = vars.lock().unwrap();
                        for (k, v) in pairs {
                            g.insert(k, v);
                        }
                        return Ok(Value::Str(String::new()));
                    }
                }
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(crate::base::error::EngineError::new("设置变量：变量名不能为空"));
                }
                vars.lock().unwrap().insert(name, d.inputs.get_cloned(2));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let funcs = funcs.clone();
        let vars = vars.clone();
        fn_map.insert(
            "注入函数".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 也可以直接注入函数指针 / 函数指针列表（如装饰器正文 `.f+:%f%` 收集的 `%f%`）：
                // 词库文件与函数名都从指针本身取，按词条名注入，返回注入个数。
                let first = d.inputs.get_cloned(1);
                if matches!(first, Value::Func(_) | Value::List(_) | Value::Tuple(_)) {
                    let mut targets: Vec<(String, String)> = Vec::new();
                    pointer_targets(&first, &mut targets)?;
                    let mut count: i64 = 0;
                    for (path, name) in targets {
                        let handler = injected_handler(&vars, path, name.clone());
                        funcs.lock().unwrap().insert(name, handler);
                        count += 1;
                    }
                    return Ok(Value::number((count) as f64));
                }
                let path = d.inputs.string(1);
                let func = d.inputs.string(2);
                if path.trim().is_empty() || func.trim().is_empty() {
                    return Err(crate::base::error::EngineError::new(
                        "注入函数：词库文件与函数名不能为空",
                    ));
                }
                let alias = {
                    let a = d.inputs.string(3);
                    if a.trim().is_empty() {
                        func.clone()
                    } else {
                        a
                    }
                };
                let handler = injected_handler(&vars, path, func);
                funcs.lock().unwrap().insert(alias, handler);
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let funcs = funcs.clone();
        fn_map.insert(
            "删除注入函数".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let mut g = funcs.lock().unwrap();
                for name in d.inputs.string_after_list(1) {
                    g.remove(&name);
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let funcs = funcs.clone();
        fn_map.insert(
            "清空注入函数".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                funcs.lock().unwrap().clear();
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let imports = imports.clone();
        fn_map.insert(
            "引入".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let mut list = imports.lock().unwrap();
                for t in d.inputs.string_after_list(1) {
                    let t = t.trim().to_string();
                    if !t.is_empty() && !list.contains(&t) {
                        list.push(t);
                    }
                }
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        let vars = vars.clone();
        let funcs = funcs.clone();
        let imports = imports.clone();
        let caller_p = caller_p.clone();
        fn_map.insert(
            "执行".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let data = d.inputs.string(1);
                if data.is_empty() {
                    return Ok(Value::Str(String::new()));
                }
                crate::runtime::dict::compiled::ensure_external_dic_allowed("执行器执行词库")?;
                let trigger = d.inputs.string_default(2, crate::runtime::core::model::MAIN_TRIGGER);
                let isolate = isolation_on(&local);
                let workdir = runner_workdir(&local);
                if isolate && !workdir.is_empty() {
                    return Err(isolation_unsupported());
                }
                // 隔离开启时父进程不编译、不合并：源码原样交给 worker；关闭时行为与以前一致。
                // 指定工作目录时用该目录下的虚拟路径编译，`@/` 与相对引入都会落到那里。
                let compile_path = runner_compile_path(d, &workdir, "执行.n");
                let mut dic = (!isolate).then(|| match &compile_path {
                    Some(path) => NebulaDic::from_text(path, &data),
                    None => NebulaDic::from_text("执行", &data),
                });
                if let Some(dic) = dic.as_mut() {
                    apply_imports(dic, &imports)?;
                } else if !imports.lock().unwrap().is_empty() {
                    // 引入是编译期合并，worker 拿不到父进程的库状态。
                    return Err(isolation_unsupported());
                }
                run_runner(
                    d,
                    &local,
                    &vars,
                    &funcs,
                    caller_p.as_ref(),
                    dic,
                    &trigger,
                    ChildSource::Inline(data),
                    None,
                )
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        let vars = vars.clone();
        let funcs = funcs.clone();
        let imports = imports.clone();
        let caller_p = caller_p.clone();
        fn_map.insert(
            "执行文件".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                crate::runtime::dict::compiled::ensure_external_dic_allowed("执行器执行词库文件")?;
                // 隔离执行时正文由 worker 读取，路径必须先展开成真实绝对路径。
                let path = crate::builtins::expand_at_path(&d.inputs.string(1));
                if path.trim().is_empty() {
                    return Ok(Value::Str(String::new()));
                }
                let trigger = d.inputs.string_default(2, crate::runtime::core::model::MAIN_TRIGGER);
                let real = d.inputs.string_default(3, "");
                crate::security::sandbox::guard_call("执行词库文件", &d.inputs)?;
                let isolate = isolation_on(&local);
                let workdir = runner_workdir(&local);
                if isolate && !workdir.is_empty() {
                    return Err(isolation_unsupported());
                }
                let mut dic = if isolate {
                    // 隔离执行：正文由 worker 自己读取，父进程不解析被执行词库。
                    None
                } else if !workdir.is_empty() {
                    // 指定工作目录：正文照常从原文件读，编译路径换到工作目录下，
                    // 这样 `@/` 与相对引入都以该目录为根。
                    let text = if real.trim().is_empty() {
                        let full = crate::runtime::dict::imports::abs_path_of(&path);
                        std::fs::read_to_string(&full).map_err(|e| {
                            crate::base::error::EngineError::new(format!(
                                "执行文件：读取词库失败 {}：{}",
                                path, e
                            ))
                        })?
                    } else {
                        std::fs::read_to_string(&real).map_err(|e| {
                            crate::base::error::EngineError::new(format!(
                                "执行文件：读取外部词库失败 {}：{}",
                                real, e
                            ))
                        })?
                    };
                    let file_name = Path::new(&path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("执行.n");
                    let compile =
                        runner_compile_path(d, &workdir, file_name).unwrap_or_else(|| path.clone());
                    Some(NebulaDic::from_text(&compile, &text))
                } else if real.trim().is_empty() {
                    Some(NebulaDic::from_file(&path).map_err(|e| {
                        crate::base::error::EngineError::new(format!("执行文件：{}", e.message))
                    })?)
                } else {
                    let text = std::fs::read_to_string(&real).map_err(|e| {
                        crate::base::error::EngineError::new(format!(
                            "执行文件：读取外部词库失败 {}：{}",
                            real, e
                        ))
                    })?;
                    Some(NebulaDic::from_text(&path, &text))
                };
                if let Some(dic) = dic.as_mut() {
                    apply_imports(dic, &imports)?;
                } else if !imports.lock().unwrap().is_empty() {
                    return Err(isolation_unsupported());
                }
                run_runner(
                    d,
                    &local,
                    &vars,
                    &funcs,
                    caller_p.as_ref(),
                    dic,
                    &trigger,
                    ChildSource::File { path, real },
                    None,
                )
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        let vars = vars.clone();
        let funcs = funcs.clone();
        let imports = imports.clone();
        let caller_p = caller_p.clone();
        fn_map.insert(
            "执行事件".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let path = crate::builtins::expand_at_path(&d.inputs.string(1));
                let kind = d.inputs.string(2);
                let trigger = d.inputs.string_default(3, crate::runtime::core::model::MAIN_TRIGGER);
                if path.trim().is_empty() || kind.trim().is_empty() {
                    return Err(crate::base::error::EngineError::new(
                        "执行事件：词库文件与事件分类不能为空",
                    ));
                }
                // 事件分类要在父进程的事件表里执行，worker 侧没有这张表。
                if isolation_on(&local) {
                    return Err(crate::base::error::EngineError::new(
                        "执行事件：事件分类依赖父进程事件表，不能与 `设置隔离 true` 同时使用",
                    ));
                }
                crate::security::sandbox::guard_call("执行词库文件", &d.inputs)?;
                let mut dic = NebulaDic::from_file(&path).map_err(|e| {
                    crate::base::error::EngineError::new(format!("执行事件：{}", e.message))
                })?;
                apply_imports(&mut dic, &imports)?;
                run_runner(
                    d,
                    &local,
                    &vars,
                    &funcs,
                    caller_p.as_ref(),
                    Some(dic),
                    &trigger,
                    ChildSource::File {
                        path,
                        real: String::new(),
                    },
                    Some(kind.trim()),
                )
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 把执行器上预声明的引入（$执行器.引入 <目标>$）并入子词库，等同编译期 $引入： 库条目打 owner、库入口初始化改名并登记已引入库，之后子词库可直接调用其函数 / 类。
fn apply_imports(
    dic: &mut NebulaDic,
    imports: &Arc<Mutex<Vec<String>>>,
) -> crate::base::error::Result<()> {
    let targets = imports.lock().unwrap().clone();
    if targets.is_empty() {
        return Ok(());
    }
    let path = dic.path.clone();
    let bv = dic.build_mut();
    for target in &targets {
        crate::runtime::dict::imports::import_into_build(bv, &path, target)?;
    }
    Ok(())
}

/// 执行器面对象的 执行 / 执行文件 / 执行事件 统一入口：读取当前模式与黑白名单后运行，
/// 返回带 结果 / 变量 两个闭包函数的结果面对象。
#[allow(clippy::too_many_arguments)]
fn run_runner(
    d: &mut DicInputs,
    local: &Arc<Val>,
    vars: &Arc<Mutex<HashMap<String, Value>>>,
    funcs: &Arc<Mutex<HashMap<String, NasFunc>>>,
    caller_p: Option<&Arc<Val>>,
    dic: Option<NebulaDic>,
    trigger: &str,
    source: ChildSource,
    mode_override: Option<&str>,
) -> crate::base::error::Result<Value> {
    let isolate = isolation_on(local);
    // `执行事件` 用分类名代替执行模式（事件模式下变量按独立帧 + 注入变量走）。
    let mode = match mode_override {
        Some(m) => m.to_string(),
        None => local.get_str("模式"),
    };
    let blocked = parse_names(&local.get_str("禁用函数"));
    let allowed = parse_names(&local.get_str("允许函数"));
    let injected = vars.lock().unwrap().clone();
    let injected_funcs = funcs.lock().unwrap().clone();
    let base_p = caller_p.cloned().unwrap_or_else(|| d.v.scope.clone());
    // 一键隔离关闭路径时，函数名单也失去意义；两者都开才下发名单。
    let path_sandbox = path_sandbox_on(local);
    let sandbox = (path_sandbox && function_sandbox_on(local)).then_some((blocked, allowed));
    let depth = local.get_int("调用深度");
    let _depth = (depth > 0).then(|| crate::security::quota::enter_depth_limit(depth as usize));
    // 进程执行 / 高危内置由词库在执行器上显式放行，沙箱开启时同样生效。
    let allow_process = exec_flag_on(local, "进程执行");
    let allow_caps = exec_flag_on(local, "高危能力");
    let _caps = crate::security::sandbox::enter_exec_caps(allow_process, allow_caps);
    let outcome = run_child(
        d,
        dic,
        trigger,
        &mode,
        base_p,
        &injected,
        sandbox,
        path_sandbox,
        allow_process,
        allow_caps,
        &injected_funcs,
        isolate.then_some(&source),
    )?;
    Ok(exec_result_value(outcome))
}

#[cfg(test)]
mod sandbox_switch_tests {
    use super::*;

    fn returned_text(value: Value) -> String {
        match value {
            Value::Str(text) => text,
            other => panic!("预期字符串返回值，实际 {other:?}"),
        }
    }

    #[test]
    fn one_key_isolation_toggles_both_switches() {
        let local = Val::arc();
        local.set("函数沙箱", Value::Str("false".to_string()));
        local.set("路径沙箱", Value::Str("false".to_string()));
        assert!(!path_sandbox_on(&local));
        assert!(!function_sandbox_on(&local));

        assert!(returned_text(set_one_key_sandbox(&local, "true")).is_empty());
        assert!(path_sandbox_on(&local));
        assert!(function_sandbox_on(&local));

        assert!(returned_text(set_one_key_sandbox(&local, "false")).is_empty());
        assert!(!path_sandbox_on(&local));
        assert!(!function_sandbox_on(&local));
    }

    #[test]
    fn one_key_without_value_defaults_to_on() {
        let local = Val::arc();
        assert!(returned_text(set_one_key_sandbox(&local, "")).is_empty());
        assert!(path_sandbox_flag(&local));
        assert!(function_sandbox_on(&local));
    }

    #[test]
    fn path_off_also_turns_function_list_off() {
        let local = Val::arc();
        assert!(returned_text(set_path_sandbox(&local, "true")).is_empty());
        assert!(path_sandbox_on(&local));
        assert!(returned_text(set_path_sandbox(&local, "false")).is_empty());
        assert!(!path_sandbox_on(&local));
        assert!(!function_sandbox_on(&local));
    }
}
