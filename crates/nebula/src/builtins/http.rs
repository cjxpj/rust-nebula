use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::runner::{dic_run_with_p, NebulaDic};
use crate::value::{Val, Value};

use super::{err, reg};

/// 设置响应 Cookie：`$设置cookie 名称 值 [有效期秒] [路径] [HttpOnly] [SameSite] [Secure]$`。
/// 默认 HttpOnly、SameSite=Lax；HTTPS 请求自动加 Secure。同名覆盖。
fn set_cookie(d: &mut DicInputs) -> crate::Result<Value> {
    let name = d.inputs.string(1);
    let value = d.inputs.string(2);
    let argc = d.inputs.len();
    let max_age = if argc >= 3 { d.inputs.int(3) } else { 0 };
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
            crate::httpd::request_is_secure()
        } else {
            d.inputs.bool(7)
        }
    } else {
        crate::httpd::request_is_secure()
    };
    crate::httpd::push_cookie(
        &name,
        &value,
        max_age,
        &path,
        http_only,
        &same_site,
        secure,
    )
    .map_err(|e| err(format!("设置cookie：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 全部查询参数：按键排序的 JSON 对象字符串（无请求上下文时为 `{}`）。
fn query_all_json() -> String {
    match crate::httpd::request_info() {
        Some(info) => map_all_json(&info.query),
        None => "{}".to_string(),
    }
}

/// 全部表单 / JSON 字段：JSON 体原样返回对象（保留嵌套），表单按键排序。
fn form_all_json() -> String {
    let body = crate::httpd::request_body();
    if !body.is_empty() {
        if let Ok(serde_json::Value::Object(v)) = serde_json::from_slice::<serde_json::Value>(&body)
        {
            if let Ok(s) = serde_json::to_string(&v) {
                return s;
            }
        }
    }
    map_all_json(&crate::httpd::request_form())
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

pub fn register() {
    reg("设置头部", 2, false, |d| {
        let key = match d.inputs.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Ok(Value::Str("参数错误1".to_string())),
        };
        let val = match d.inputs.get(2) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Ok(Value::Str("参数错误2".to_string())),
        };
        crate::httpd::set_response_header(&key, &val);
        Ok(Value::Str(String::new()))
    });

    reg("设置cookie", 7, false, set_cookie);

    reg("响应状态", 1, false, |d| {
        let code = d.inputs.int(1).clamp(0, 65535) as u16;
        crate::httpd::set_response_status(code);
        Ok(Value::Str(String::new()))
    });

    reg("get", 2, false, |d| {
        // `$get$` 取全部查询参数；`$get 键$` 取单个（读不到返回空串）；`$get 键 默认值$` 带缺省值。
        if d.inputs.len() == 0 {
            return Ok(Value::Str(query_all_json()));
        }
        let key = d.inputs.string(1);
        if !key.is_empty() {
            if let Some(info) = crate::httpd::request_info() {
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
    });

    reg("post", 2, false, |d| {
        // `$post$` 取全部表单 / JSON 字段；`$post 键$` / `$post 键 默认值$` 与 get 一致。
        if d.inputs.len() == 0 {
            return Ok(Value::Str(form_all_json()));
        }
        let key = d.inputs.string(1);
        if !key.is_empty() {
            if let Some(v) = crate::httpd::request_form_get(&key) {
                if !v.is_empty() {
                    return Ok(Value::Str(v));
                }
            }
        }
        if d.inputs.len_ok(&["2"]) {
            return Ok(Value::Str(d.inputs.string(2)));
        }
        Ok(Value::Str(String::new()))
    });

    reg("上传字段", 1, false, |d| {
        let field = d.inputs.string(1);
        let value = crate::multipart::with_current(|u| {
            u.field(&field).map(str::to_string).unwrap_or_default()
        })
        .unwrap_or_default();
        Ok(Value::Str(value))
    });

    reg("上传文件路径", 2, false, |d| {
        let value = upload_file_attr(d, |f| f.path.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Value::Str(value))
    });

    reg("上传文件名", 2, false, |d| {
        let value = upload_file_attr(d, |f| f.filename.clone()).unwrap_or_default();
        Ok(Value::Str(value))
    });

    reg("上传文件大小", 2, false, |d| {
        Ok(Value::Int(
            upload_file_attr(d, |f| f.size as i64).unwrap_or(0),
        ))
    });

    reg("上传文件列表", 1, false, |d| {
        let filter = if d.inputs.len() >= 1 {
            d.inputs.string(1)
        } else {
            String::new()
        };
        Ok(Value::Str(upload_files_json(&filter)))
    });

    reg("输出文件", 1, false, |d| {
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                crate::httpd::set_response_body(bytes);
                Ok(Value::Str(String::new()))
            }
            Err(_) => {
                crate::httpd::set_response_status(404);
                Ok(Value::Str(String::new()))
            }
        }
    });

    reg("输出静态", 2, false, |d| {
        // 静态直出：按 Accept-Encoding 选择同目录 .br/.gz，处理 ETag/304 与 Range。
        // 第 2 参数是浏览器缓存秒数，0 表示 no-cache（适合 index.html）。
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let secs = if d.inputs.len_ok(&["2"]) {
            d.inputs.string(2).trim().parse::<i64>().unwrap_or(0)
        } else {
            0
        };
        let cache = if secs > 0 {
            format!("public, max-age={secs}")
        } else {
            "no-cache".to_string()
        };
        if crate::httpd::serve_static_file(std::path::Path::new(&path), Some(&cache)) {
            Ok(Value::Str(String::new()))
        } else {
            crate::httpd::set_response_status(404);
            Ok(Value::Str(String::new()))
        }
    });

    reg("执行词库函数", 2, true, |d| {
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
            .map(crate::util::any_to_string)
            .collect();
        match exec_dic_func(d, &path, &func, &args) {
            Ok(out) => Ok(Value::Str(out)),
            Err(e) => Err(err(format!("执行词库函数：{}", e.message))),
        }
    });

    reg("执行网页词库文件", 1, false, |d| {
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        match crate::webdic::run_web_file(&path) {
            Ok(o) => Ok(Value::Str(String::from_utf8_lossy(&o.body).to_string())),
            Err(e) => Err(err(format!("执行网页词库文件：{}", e.message))),
        }
    });

    reg("执行网页词库", 1, false, |d| {
        let data = d.inputs.string(1);
        if data.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        match exec_web_data(&data) {
            Ok(out) => Ok(Value::Str(out)),
            Err(e) => Err(err(format!("执行网页词库：{}", e.message))),
        }
    });

    reg("执行PHP网页词库", 1, false, |_d| {
        Err(err("执行PHP网页词库：暂未实现（引擎未内置 PHP 运行时）"))
    });
    reg("执行PHP网页词库文件", 1, false, |_d| {
        Err(err(
            "执行PHP网页词库文件：暂未实现（引擎未内置 PHP 运行时）",
        ))
    });

    reg("编译词库", 1, false, |d| {
        compile_dic(&d.inputs.string(1))
    });

    reg("创建执行", 1, false, |d| Ok(create_runner(d)));
}

/// 取某个字段下第 idx 个上传文件的一个属性；无上传上下文时返回 None。
fn upload_file_attr<T>(
    d: &DicInputs,
    f: impl Fn(&crate::multipart::UploadFile) -> T,
) -> Option<T> {
    let field = d.inputs.string(1);
    let idx = if d.inputs.len() >= 2 {
        d.inputs.int(2).max(0) as usize
    } else {
        0
    };
    crate::multipart::with_current(|u| u.file(&field, idx).map(&f)).flatten()
}

/// 上传文件列表：JSON 数组，可选按字段名过滤；无上传时为 `[]`。
fn upload_files_json(filter: &str) -> String {
    crate::multipart::with_current(|u| {
        let mut arr: Vec<serde_json::Value> = Vec::new();
        for f in u.files() {
            if !filter.is_empty() && f.field != filter {
                continue;
            }
            arr.push(serde_json::json!({
                "字段": f.field,
                "文件名": f.filename,
                "大小": f.size,
                "路径": f.path.to_string_lossy(),
            }));
        }
        serde_json::to_string(&serde_json::Value::Array(arr)).unwrap_or_else(|_| "[]".to_string())
    })
    .unwrap_or_else(|| "[]".to_string())
}

/// 执行词库函数 <路径> <函数名> [参数…]：加载子词库文件并按名调用其函数。
fn exec_dic_func(
    d: &crate::inputs::DicInputs,
    path: &str,
    func: &str,
    args: &[String],
) -> crate::error::Result<String> {
    crate::init();
    let mut dic = NebulaDic::from_file(path)?;
    dic.val.scope = d.v.root();
    if let Some(lib) = crate::runner::lib_name_of_path(path) {
        dic.val
            .scope
            .set_parent(Some(crate::runner::lib_module(&lib)));
    }
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        for (k, v) in d.dic.my_func.iter() {
            bv.my_func.insert(k.clone(), v.clone());
        }
        if !d.dic.class.is_empty() {
            for (name, cls) in d.dic.class.iter() {
                bv.class.insert(name.clone(), cls.clone());
                bv.refresh_has_classes();
            }
            *bv.class_values.lock().unwrap() = None;
        }
        for k in ["函数", "公开函数", "私有函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
                    // 父词库的 main 绝不能并入子词库：执行器「执行」方法的数据里
                    // 没有 main 时，trigger 会回落到父 main，导致执行器无限递归。
                    if f.trigger == crate::model::MAIN_TRIGGER {
                        continue;
                    }
                    if !crate::model::is_merge_reserved(&f.trigger) {
                        list.push(f.clone());
                    }
                }
            }
        }
        *bv.func_index.lock().unwrap() = None;
    }
    Ok(crate::runner::call_func(&dic, func, args))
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
    let raw = if raw.trim().is_empty() {
        local.get_str("沙箱")
    } else {
        raw
    };
    !matches!(raw.trim(), "false" | "0" | "否" | "关闭")
}

/// 写入函数黑白名单开关，同时镜像旧「沙箱」键以兼容读取它的脚本。
fn set_function_sandbox(local: &Val, raw: &str) -> Value {
    let state = if !matches!(raw.trim(), "false" | "0" | "否" | "关闭") {
        "true"
    } else {
        "false"
    };
    local.set("函数沙箱", Value::Str(state.to_string()));
    local.set("沙箱", Value::Str(state.to_string()));
    Value::Str(String::new())
}

/// local 上路径/网络沙箱开关的原始值；缺省视为 true。
fn path_sandbox_flag(local: &Val) -> bool {
    !matches!(
        local.get_str("路径沙箱").trim(),
        "false" | "0" | "否" | "关闭"
    )
}

/// 执行器当前是否启用路径/网络沙箱。宿主未允许关闭时，直接改变量也不能绕过。
fn path_sandbox_on(local: &Val) -> bool {
    !crate::settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF || path_sandbox_flag(local)
}

/// 关闭路径沙箱的拒绝文本；宿主设置是唯一开关。
const PATH_SANDBOX_LOCKED: &str =
    "执行器路径沙箱不可关闭（宿主未开启 settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF）";

/// 一键隔离：同时切换函数名单与路径/网络沙箱；关闭路径必须由宿主显式允许。
fn set_one_key_sandbox(local: &Val, raw: &str, allow_path_off: bool) -> Value {
    let on = !matches!(raw.trim(), "false" | "0" | "否" | "关闭");
    if !on && !allow_path_off {
        return Value::Str(PATH_SANDBOX_LOCKED.to_string());
    }
    // 先写函数名单再写路径：两个键始终一致，避免出现「路径关闭、名单仍开」的错觉。
    let _ = set_function_sandbox(local, if on { "true" } else { "false" });
    local.set(
        "路径沙箱",
        Value::Str(if on { "true" } else { "false" }.to_string()),
    );
    Value::Str(String::new())
}

/// 单独写路径沙箱开关；关闭路径时函数名单也同步关闭（路径关闭后名单无法生效）。
fn set_path_sandbox(local: &Val, raw: &str, allow_path_off: bool) -> Value {
    let on = !matches!(raw.trim(), "false" | "0" | "否" | "关闭");
    if !on && !allow_path_off {
        return Value::Str(PATH_SANDBOX_LOCKED.to_string());
    }
    local.set(
        "路径沙箱",
        Value::Str(if on { "true" } else { "false" }.to_string()),
    );
    if !on {
        let _ = set_function_sandbox(local, "false");
    }
    Value::Str(String::new())
}

/// 隔离模式只支持「源码/文件 + 单次触发 + 标量变量」，其余形式显式拒绝而不是静默回退。
fn isolation_unsupported() -> crate::error::EngineError {
    crate::error::EngineError::new(format!("{ISOLATION_PREFIX}暂不支持该调用形式"))
}

/// 变量值 → JSON 标量；复合值（列表/映射/类/函数）无法跨进程原样传递。
fn json_scalar(value: &Value) -> Option<serde_json::Value> {
    match value {
        Value::Str(s) => Some(serde_json::Value::String(s.clone())),
        Value::Int(n) => Some(serde_json::Value::Number((*n).into())),
        Value::Float(f) if f.is_finite() => {
            serde_json::Number::from_f64(*f).map(serde_json::Value::Number)
        }
        Value::Bool(b) => Some(serde_json::Value::Bool(*b)),
        _ => None,
    }
}

/// 下发给 worker 的允许路径：全局沙箱放行的前缀 + 执行器默认的应用/库目录，
/// 与进程内 executor_policy 一致；隔离不能让文件范围比进程内执行更宽。
fn isolation_allow_paths() -> Vec<String> {
    let mut out = crate::sandbox::current().allow_paths;
    for root in [
        crate::layout::app_dir_path(),
        crate::layout::pkg_root(),
        crate::layout::vendor_root(),
    ] {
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
fn run_child_isolated(
    trigger: &str,
    mode: &str,
    injected: &HashMap<String, Value>,
    injected_funcs: &HashMap<String, NasFunc>,
    source: &ChildSource,
    path_sandbox: bool,
    sandbox: Option<&(HashSet<String>, HashSet<String>)>,
) -> crate::error::Result<ExecOutcome> {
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
    let program = crate::worker_client::default_worker_program().ok_or_else(|| {
        crate::error::EngineError::new(format!(
            "{ISOLATION_PREFIX}找不到 worker 程序（可用 settings::EXECUTOR_WORKER 指定）"
        ))
    })?;
    let request = crate::worker::WorkerRequest {
        // 单次模式不需要编号；池模式由 worker_client 分配并回填。
        id: 0,
        source: source_text,
        path,
        trigger: trigger.to_string(),
        args,
        // 复用宿主的墙钟上限；worker 侧还会用同一超时做自保看门狗。
        timeout_ms: crate::settings::MAX_WALL_MS,
        allow_paths: isolation_allow_paths(),
        path_sandbox: Some(path_sandbox),
        func_sandbox: Some(sandbox.is_some()),
        func_block: sandbox.map(|(block, _)| block.iter().cloned().collect()),
        func_allow: sandbox.map(|(_, allow)| allow.iter().cloned().collect()),
    };
    // 默认走常驻池复用进程；池被关掉（EXECUTOR_POOL_SIZE = 0）时退回每次新建。
    let output = if crate::worker_client::pool_enabled() {
        crate::worker_client::run_pooled(&request, &program)
    } else {
        crate::worker_client::run_isolated(&request, &program)
    }
    .map_err(crate::error::EngineError::new)?;
    let _ = crate::audit::record(
        "executor.isolated",
        "success",
        "script",
        &[("trigger", trigger)],
    );
    // 隔离执行只回输出文本：变量表留在 worker 进程里，不回传（文档记为限制）。
    Ok(ExecOutcome {
        output,
        vars: HashMap::new(),
    })
}

/// 以指定执行模式运行一个子词库（数据/文件共用）： - mode：独立 / 继承 / 继承函数 / 互通（未知按「独立」处理）；内部 表示以 [内部]触发词 执行； - base_p：继承 / 互通 的变量来源（调用方局部变量表；自动引入库的
fn run_child(
    d: &DicInputs,
    dic: Option<NebulaDic>,
    trigger: &str,
    mode: &str,
    base_p: Arc<Val>,
    injected: &HashMap<String, Value>,
    sandbox: Option<(HashSet<String>, HashSet<String>)>,
    path_sandbox: bool,
    injected_funcs: &HashMap<String, NasFunc>,
    source: Option<&ChildSource>,
) -> crate::error::Result<ExecOutcome> {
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
        );
    }
    let Some(mut dic) = dic else {
        return Err(crate::error::EngineError::new("执行器：子词库缺失"));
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
    if let Some(lib) = crate::runner::lib_name_of_path(&dic.path) {
        dic.val
            .scope
            .set_parent(Some(crate::runner::lib_module(&lib)));
    }

    // 子词库必须拿到自己的 BuildValue 副本才能写入沙箱/函数表；共享时静默跳过
    // 等于让「沙箱」失效，因此这里直接报错而不是继续执行。
    let Some(bv) = Arc::get_mut(&mut dic.data) else {
        return Err(crate::error::EngineError::new(
            "执行器：子词库编译产物被共享，无法应用沙箱与函数表",
        ));
    };
    {
        // 路径/网络沙箱由一键隔离开关控制（默认开启）；函数名单可独立关闭。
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
        *bv.callable_names.lock().unwrap() = None;
        if !d.dic.class.is_empty() {
            for (name, cls) in d.dic.class.iter() {
                bv.class.insert(name.clone(), cls.clone());
                bv.refresh_has_classes();
            }
            *bv.class_values.lock().unwrap() = None;
        }
        let mut funcs_merged = false;
        for k in ["函数", "公开函数", "私有函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
                    // 父词库的 main 绝不能并入子词库：执行器「执行」方法的数据里
                    // 没有 main 时，trigger 会回落到父 main，导致执行器无限递归。
                    if f.trigger == crate::model::MAIN_TRIGGER {
                        continue;
                    }
                    if !crate::model::is_merge_reserved(&f.trigger) {
                        list.push(f.clone());
                    }
                }
                funcs_merged = true;
            }
        }
        if matches!(mode, "继承" | "继承函数" | "互通") {
            for (k, v) in d.dic.dic_funcs.iter() {
                if matches!(k.as_str(), "函数" | "公开函数" | "私有函数") {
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
            *bv.func_index.lock().unwrap() = None;
        }
    }

    let event_mode = mode == "内部" || (!mode.is_empty() && dic.data.dic_funcs.contains_key(mode));
    let g = dic.val.root().clone();
    let (output, p_vars) = if event_mode {
        let ep = Val::arc();
        ep.reset(base_p.get_all());
        let out = crate::runner::dic_run_event_with_p(&dic, mode, trigger, ep.clone());
        (out, ep.get_all())
    } else {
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
fn exec_web_data(data: &str) -> crate::error::Result<String> {
    crate::init();
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("nebula_execweb_{}_{}.wn", std::process::id(), n));
    std::fs::write(&path, data.as_bytes())?;
    let res = crate::webdic::run_web_file(&path.to_string_lossy());
    let _ = std::fs::remove_file(&path);
    match res {
        Ok(o) => Ok(String::from_utf8_lossy(&o.body).to_string()),
        Err(e) => Err(e),
    }
}

/// 编译词库：返回 {编译数据, 报错数据, 警告数据}。
fn compile_dic(text: &str) -> crate::error::Result<Value> {
    if text.is_empty() {
        return Ok(Value::map(IndexMap::new()));
    }
    let lines = crate::util::split_lines(text.as_bytes());
    let bv = crate::parser::build_dic("服务器", &lines);

    let mut errs: Vec<Value> = Vec::new();
    let mut warns: Vec<Value> = Vec::new();
    for w in &bv.warnings {
        let mut m: IndexMap<String, Value> = IndexMap::new();
        m.insert("line".to_string(), Value::Int(w.line));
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
    let compiled = match crate::imports::marshal_build_value(&bv) {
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

/// 创建执行：返回执行器面对象。
fn create_runner(d: &DicInputs) -> Value {
    let mode = d.inputs.string_default(1, "独立");

    let local = Val::arc();
    local.set("模式", Value::Str(mode));
    let blocked: HashSet<String> = crate::sandbox::default_blocked().into_iter().collect();
    local.set("禁用函数", Value::Str(names_json(&blocked)));
    local.set("允许函数", Value::Str("[]".to_string()));
    let sandbox_state = if crate::settings::EXECUTOR_FUNCTION_SANDBOX {
        "true"
    } else {
        "false"
    };
    local.set("函数沙箱", Value::Str(sandbox_state.to_string()));
    local.set("沙箱", Value::Str(sandbox_state.to_string()));
    local.set(
        "隔离",
        Value::Str(if crate::settings::EXECUTOR_ISOLATION {
            "true".to_string()
        } else {
            "false".to_string()
        }),
    );
    // 0 表示沿用宿主上限；设置后只能收紧。
    local.set("调用深度", Value::Int(0));
    let caller_p = d.caller_p.clone();
    let vars: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));
    let funcs: Arc<Mutex<HashMap<String, crate::model::NasFunc>>> =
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
            Arc::new(move |d: &mut DicInputs| {
                Ok(set_one_key_sandbox(
                    &local,
                    &d.inputs.string(1),
                    crate::settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF,
                ))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 兼容旧脚本：从「只关函数名单」升级为同时切换路径/网络沙箱。
                Ok(set_one_key_sandbox(
                    &local,
                    &d.inputs.string(1),
                    crate::settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF,
                ))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置函数沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                Ok(set_function_sandbox(&local, &d.inputs.string(1)))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "函数沙箱状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                let state = if function_sandbox_on(&local) {
                    "true"
                } else {
                    "false"
                };
                Ok(Value::Str(state.to_string()))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        local.set("路径沙箱", Value::Str("true".to_string()));
        fn_map.insert(
            "设置路径沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                // 单独关闭路径同样需要宿主设置允许；默认只接受开启。
                Ok(set_path_sandbox(
                    &local,
                    &d.inputs.string(1),
                    crate::settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF,
                ))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "路径沙箱状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| {
                Ok(Value::Str(if path_sandbox_on(&local) {
                    "true".to_string()
                } else {
                    "false".to_string()
                }))
            }) as NasFunc,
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
            Arc::new(move |_d: &mut DicInputs| {
                let state = local.get_str("隔离");
                Ok(Value::Str(state))
            }) as NasFunc,
        );
    }

    {
        let local = local.clone();
        fn_map.insert(
            "设置调用深度".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let raw = d.inputs.string(1);
                let n = raw.trim().parse::<usize>().map_err(|_| {
                    crate::error::EngineError::new(
                        "设置调用深度：需要 8 到 4096 之间的整数",
                    )
                })?;
                if !(crate::quota::MIN_MAX_CALL_DEPTH..=crate::quota::MAX_CONFIGURED_CALL_DEPTH)
                    .contains(&n)
                {
                    return Err(crate::error::EngineError::new(
                        "设置调用深度：需要 8 到 4096 之间的整数",
                    ));
                }
                let cap = n.min(crate::quota::effective_max_call_depth());
                local.set("调用深度", Value::Int(cap as i64));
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
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(crate::error::EngineError::new("设置变量：变量名不能为空"));
                }
                vars.lock().unwrap().insert(name, d.inputs.get_cloned(2));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    {
        let funcs = funcs.clone();
        fn_map.insert(
            "注入函数".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let path = d.inputs.string(1);
                let func = d.inputs.string(2);
                if path.trim().is_empty() || func.trim().is_empty() {
                    return Err(crate::error::EngineError::new(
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
                let path = path.clone();
                let func = func.clone();
                let handler: NasFunc = Arc::new(move |di: &mut DicInputs| {
                    let mut args: Vec<String> = Vec::new();
                    for i in 1..=di.inputs.len() {
                        args.push(di.inputs.string(i));
                    }
                    let out = exec_dic_func(di, &path, &func, &args)?;
                    Ok(Value::Str(out))
                });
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
                let trigger = d.inputs.string_default(2, crate::model::MAIN_TRIGGER);
                let isolate = isolation_on(&local);
                // 隔离开启时父进程不编译、不合并：源码原样交给 worker；关闭时行为与以前一致。
                let mut dic = (!isolate).then(|| NebulaDic::from_text("执行", &data));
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
                let path = d.inputs.string(1);
                if path.trim().is_empty() {
                    return Ok(Value::Str(String::new()));
                }
                let trigger = d.inputs.string_default(2, crate::model::MAIN_TRIGGER);
                let real = d.inputs.string_default(3, "");
                crate::sandbox::guard_call("执行词库文件", &d.inputs)?;
                let isolate = isolation_on(&local);
                let mut dic = if isolate {
                    // 隔离执行：正文由 worker 自己读取，父进程不解析被执行词库。
                    None
                } else if real.trim().is_empty() {
                    Some(NebulaDic::from_file(&path).map_err(|e| {
                        crate::error::EngineError::new(format!("执行文件：{}", e.message))
                    })?)
                } else {
                    let text = std::fs::read_to_string(&real).map_err(|e| {
                        crate::error::EngineError::new(format!(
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
                )
            }) as NasFunc,
        );
    }

    let mode_for_audit = local.get_str("模式");
    let _ = crate::audit::record(
        "executor.create",
        "success",
        "script",
        &[("mode", &mode_for_audit)],
    );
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
) -> crate::error::Result<()> {
    let targets = imports.lock().unwrap().clone();
    if targets.is_empty() {
        return Ok(());
    }
    let path = dic.path.clone();
    let Some(bv) = Arc::get_mut(&mut dic.data) else {
        return Err(crate::error::EngineError::new(
            "引入：子词库编译产物被共享，无法合并",
        ));
    };
    for target in &targets {
        crate::imports::import_into_build(bv, &path, target)?;
    }
    Ok(())
}

/// 执行器面对象的 执行 / 执行文件 统一入口：读取当前模式与黑白名单后运行， 返回带 结果 / 变量 两个闭包函数的结果面对象。
fn run_runner(
    d: &mut DicInputs,
    local: &Arc<Val>,
    vars: &Arc<Mutex<HashMap<String, Value>>>,
    funcs: &Arc<Mutex<HashMap<String, NasFunc>>>,
    caller_p: Option<&Arc<Val>>,
    dic: Option<NebulaDic>,
    trigger: &str,
    source: ChildSource,
) -> crate::error::Result<Value> {
    let isolate = isolation_on(local);
    let mode = local.get_str("模式");
    let blocked = parse_names(&local.get_str("禁用函数"));
    let allowed = parse_names(&local.get_str("允许函数"));
    let injected = vars.lock().unwrap().clone();
    let injected_funcs = funcs.lock().unwrap().clone();
    let base_p = caller_p.cloned().unwrap_or_else(|| d.v.scope.clone());
    // 一键隔离关闭路径时，函数名单也失去意义；两者都开才下发名单。
    let path_sandbox = path_sandbox_on(local);
    let sandbox = (path_sandbox && function_sandbox_on(local)).then(|| (blocked, allowed));
    let depth = local.get_int("调用深度");
    let _depth = (depth > 0).then(|| crate::quota::enter_depth_limit(depth as usize));
    let outcome = run_child(
        d,
        dic,
        trigger,
        &mode,
        base_p,
        &injected,
        sandbox,
        path_sandbox,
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
    fn one_key_off_turns_both_switches_off_when_allowed() {
        let local = Val::arc();
        assert!(path_sandbox_flag(&local));
        assert!(function_sandbox_on(&local));

        assert!(returned_text(set_one_key_sandbox(&local, "false", true)).is_empty());
        assert!(!path_sandbox_flag(&local));
        assert!(!function_sandbox_on(&local));
        // 宿主设置仍为 false：即使变量被写成关闭，实际执行仍按开启处理。
        assert!(path_sandbox_on(&local));

        assert!(returned_text(set_one_key_sandbox(&local, "", true)).is_empty());
        assert!(path_sandbox_flag(&local));
        assert!(function_sandbox_on(&local));
    }

    #[test]
    fn one_key_off_is_rejected_without_host_permission() {
        let local = Val::arc();
        let text = returned_text(set_one_key_sandbox(&local, "false", false));
        assert!(text.contains("宿主未开启"), "拒绝文本={text:?}");
        assert!(path_sandbox_flag(&local));
        assert!(function_sandbox_on(&local));
    }

    #[test]
    fn path_off_also_turns_function_list_off() {
        let local = Val::arc();
        assert!(returned_text(set_path_sandbox(&local, "false", true)).is_empty());
        assert!(!path_sandbox_flag(&local));
        assert!(path_sandbox_on(&local));
        assert!(!function_sandbox_on(&local));
    }
}
