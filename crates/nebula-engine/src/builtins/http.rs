//! HTTP / 词库执行类内置函数（`设置头部` / `GET` / `POST` / `执行词库文件` / `执行网页词库文件`）。
//!
//! 请求上下文（访问路径 / 查询参数 / 响应头 / 响应状态）由 `crate::httpd` 线程局部承载，
//! 与 HTTP 服务器连接处理共用；网页 / 路由链路下的请求级内置函数由 `webdic` 注入并覆盖本组实现。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::runner::{dic_run_with_p, NebulaDic};
use crate::value::{Val, Value};

use super::{err, reg};

pub fn register() {
    // 设置头部 <名称> <值>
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

    // GET <键> [默认值]（最多 2 个参数）：取查询参数，缺失则返回默认值。
    reg("GET", 2, false, |d| {
        let key = match d.inputs.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Ok(Value::Str(String::new())),
        };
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

    // POST <键> [默认值]（最多 2 个参数）：取表单 / JSON 参数，缺失则返回默认值。
    reg("POST", 2, false, |d| {
        let key = match d.inputs.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => return Ok(Value::Str("参数必须是字符串".to_string())),
        };
        // 请求体已由 httpd 主链路存入线程局部（urlencoded / JSON 顶层字段），此处按 key 取。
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

    // 输出文件 <路径>：把文件内容按原始字节写入响应体（二进制安全），供静态文件 / 图片直出。
    // 文件不存在时置响应状态 404。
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

    // 执行词库文件 <路径> [触发词] [执行模式]（最多 3 个参数；触发词默认 Main，模式默认 独立）
    reg("执行词库文件", 3, false, |d| {
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let trigger = d.inputs.string_default(2, "Main");
        // 第 3 参数为执行模式：独立 / 继承 / 继承函数 / 互通。
        let mode = d.inputs.string_default(3, "独立");
        match exec_dic_file(d, &path, &trigger, &mode) {
            Ok(out) => Ok(Value::Str(out)),
            Err(e) => Err(err(format!("执行词库文件：{}", e.message))),
        }
    });

    // 执行网页词库文件 <路径>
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

    // 执行词库 <词库数据> [触发词] [执行模式]（最多 3 个参数；触发词默认 Main，模式默认 独立）
    reg("执行词库", 3, false, |d| {
        let data = d.inputs.string(1);
        if data.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let trigger = d.inputs.string_default(2, "Main");
        let mode = d.inputs.string_default(3, "独立");
        match exec_dic_data(d, "执行", &data, &trigger, &mode) {
            Ok(out) => Ok(Value::Str(out)),
            Err(e) => Err(err(format!("执行词库：{}", e.message))),
        }
    });

    // 执行网页词库 <网页词库源码>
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

    // 执行PHP网页词库 / 执行PHP网页词库文件：Rust 无等价实现，占位。
    reg("执行PHP网页词库", 1, false, |_d| {
        Err(err("执行PHP网页词库：暂未实现（引擎未内置 PHP 运行时）"))
    });
    reg("执行PHP网页词库文件", 1, false, |_d| {
        Err(err("执行PHP网页词库文件：暂未实现（引擎未内置 PHP 运行时）"))
    });

    // 编译词库 <词库数据>：返回 {编译数据, 报错数据, 警告数据}
    reg("编译词库", 1, false, |d| compile_dic(&d.inputs.string(1)));

    // 创建执行 [执行模式]（最多 1 个参数）：返回带函数黑白名单的执行器面对象。
    reg("创建执行", 1, false, |d| Ok(create_runner(d, false)));
    // 创建执行沙箱：返回默认启用内置高危黑名单的沙箱执行器面对象。
    reg("创建执行沙箱", 0, false, |d| Ok(create_runner(d, true)));
}

/// 以指定执行模式执行一个子词库文件，变量/函数继承规则：
///   - 独立：子词库局部变量表 P 为全新（不继承变量与函数）；
///   - 继承：P 为调用方 P 的快照（浅拷贝），并继承调用方函数词条（FuncText）；
///   - 继承函数：仅继承调用方函数词条，P 仍为全新；
///   - 互通：子词库与调用方共享同一 P（赋值双向可见），并继承调用方函数词条。
///
/// 所有模式都共享调用方全局变量表 G（`SetGlobal_v(d.V.G)`）、复制调用方原生函数
/// （`maps.Copy(child.MyFunc, d.Dic.MyFunc)`）并并入调用方 Class（`ClassText`）。
/// 未知模式按「独立」处理。
fn exec_dic_file(
    d: &crate::inputs::DicInputs,
    path: &str,
    trigger: &str,
    mode: &str,
) -> crate::error::Result<String> {
    let dic = NebulaDic::from_file(path)?;
    run_child(d, dic, trigger, mode, &HashMap::new(), None)
}

// ===================== 词库执行族共用实现 =====================

/// 以指定执行模式运行一个子词库（数据/文件共用）：
///   - `mode`：独立 / 继承 / 继承函数 / 互通（未知按「独立」处理）；
///   - `injected`：额外注入到子词库局部变量表 P 的变量（`执行器.设置变量`）；
///   - `sandbox`：`Some((黑名单, 白名单))` 时给子词库打沙箱标记并按名单拦截函数调用。
///
/// 所有模式都共享调用方全局变量表 G（`SetGlobal_v(d.V.G)`）、复制调用方原生函数
/// （`maps.Copy(child.MyFunc, d.Dic.MyFunc)`）并并入调用方 Class（`ClassText`）。
fn run_child(
    d: &DicInputs,
    mut dic: NebulaDic,
    trigger: &str,
    mode: &str,
    injected: &HashMap<String, Value>,
    sandbox: Option<(HashSet<String>, HashSet<String>)>,
) -> crate::error::Result<String> {
    crate::init();

    // 局部变量表种子：继承取调用方 P 快照；互通复用调用方 P；其余为 None（执行时新建）。
    let seed_p = match mode {
        "继承" => {
            let fv = Val::arc();
            fv.reset(d.v.p.get_all());
            Some(fv)
        }
        "互通" => Some(d.v.p.clone()),
        _ => None,
    };
    // 注入变量：在种子基础上覆盖写入。
    let p = seed_p.unwrap_or_else(Val::arc);
    for (k, v) in injected {
        p.set(k, v.clone());
    }

    // 全局变量表 G 始终共享调用方（对应 SetGlobal_v(d.V.G)）。
    dic.val.g = d.v.g.clone();

    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        // 沙箱标记与黑白名单。
        if let Some((block, allow)) = &sandbox {
            bv.sandbox = true;
            bv.sandbox_funcs = block.clone();
            bv.sandbox_allow = allow.clone();
            // TODO(port)：沙箱路径未收窄到调用方词库目录以限定文件读写；
            // Rust 沙箱路径校验走全局策略（`sandbox::check_path`），暂无按执行上下文的目录收窄。
        }
        // 复制调用方原生函数（同名以调用方为准）。
        for (k, v) in d.dic.my_func.iter() {
            bv.my_func.insert(k.clone(), v.clone());
        }
        // 类继承：所有模式都并入调用方 Class（对应 `calldicrun.ClassText = d.Dic.Class` +
        // 运行期 `maps.Copy(D.Data.Class, D.ClassText)`）。
        if !d.dic.class.is_empty() {
            for (name, cls) in d.dic.class.iter() {
                bv.class.insert(name.clone(), cls.clone());
            }
            *bv.class_values.lock().unwrap() = None;
        }
        // 继承/继承函数/互通：按类别合并调用方函数词条并失效函数索引。
        if matches!(mode, "继承" | "继承函数" | "互通") {
            for (k, v) in d.dic.dic_funcs.iter() {
                bv.dic_funcs
                    .entry(k.clone())
                    .or_default()
                    .extend(v.iter().cloned());
            }
            *bv.func_index.lock().unwrap() = None;
        }
    }

    Ok(dic_run_with_p(&dic, trigger, p))
}

/// `执行词库`：以**词库数据文本**按执行模式运行。
fn exec_dic_data(
    d: &DicInputs,
    path: &str,
    data: &str,
    trigger: &str,
    mode: &str,
) -> crate::error::Result<String> {
    let dic = NebulaDic::from_text(path, data);
    run_child(d, dic, trigger, mode, &HashMap::new(), None)
}

/// `执行网页词库`：渲染一段网页词库源码。
fn exec_web_data(data: &str) -> crate::error::Result<String> {
    crate::init();
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    // TODO(port)：Rust 无「按内容渲染」入口，
    // 落盘为临时 .wn 后走 `run_web_file`（近似等价，相对资源解析基准变为临时目录）。
    let path = std::env::temp_dir().join(format!(
        "nebula_execweb_{}_{}.wn",
        std::process::id(),
        n
    ));
    std::fs::write(&path, data.as_bytes())?;
    let res = crate::webdic::run_web_file(&path.to_string_lossy());
    let _ = std::fs::remove_file(&path);
    match res {
        Ok(o) => Ok(String::from_utf8_lossy(&o.body).to_string()),
        Err(e) => Err(e),
    }
}

/// `编译词库`：返回 `{编译数据, 报错数据, 警告数据}`。
///
/// 「编译数据」为序列化后的编译产物（JSON 格式），可直接作为
/// `$创建服务器$` 第二参数；含自定义函数（bot 注入）无法序列化时为空串。
fn compile_dic(text: &str) -> crate::error::Result<Value> {
    if text.is_empty() {
        return Ok(Value::map(IndexMap::new()));
    }
    // 按词法行编译为词库（去掉结尾空行）。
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
    // 序列化编译产物；无法序列化（含 bot 注入）时留空。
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

/// 函数名集合 → JSON 数组文本（排序，空集为 `[]`）。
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

/// `创建执行` / `创建执行沙箱`：返回执行器面对象。
fn create_runner(d: &DicInputs, sandbox: bool) -> Value {
    let mode = if sandbox {
        "独立".to_string()
    } else {
        d.inputs.string_default(1, "独立")
    };

    let local = Val::arc();
    local.set(
        "模式",
        Value::Str(if sandbox { "沙箱".to_string() } else { mode }),
    );
    // 默认黑名单为内置高危名单；白名单初始为空（即黑名单模式）。
    let blocked: HashSet<String> = crate::sandbox::default_blocked().into_iter().collect();
    local.set("禁用函数", Value::Str(names_json(&blocked)));
    local.set("允许函数", Value::Str("[]".to_string()));
    let vars: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    // 设置执行模式（仅 `创建执行` 提供）。
    if !sandbox {
        let local = local.clone();
        fn_map.insert(
            "设置执行模式".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                local.set("模式", Value::Str(d.inputs.string(1)));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 禁用函数 / 删除禁用函数 / 允许函数 / 删除允许函数（空格分隔多个函数名）。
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
                let key = if allow { "允许函数" } else { "禁用函数" };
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

    // 设置变量 <变量名> <值>
    {
        let vars = vars.clone();
        fn_map.insert(
            "设置变量".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let name = d.inputs.string(1);
                if name.is_empty() {
                    return Err(crate::error::EngineError::new("设置变量：变量名不能为空"));
                }
                vars.lock()
                    .unwrap()
                    .insert(name, d.inputs.get_cloned(2));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 执行 <词库数据> [触发词]
    {
        let local = local.clone();
        let vars = vars.clone();
        fn_map.insert(
            "执行".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let data = d.inputs.string(1);
                if data.is_empty() {
                    return Ok(Value::Str(String::new()));
                }
                let trigger = d.inputs.string_default(2, "Main");
                let dic = NebulaDic::from_text("执行", &data);
                run_runner(d, &local, &vars, dic, &trigger)
            }) as NasFunc,
        );
    }

    // 执行文件 <文件路径> [触发词]
    {
        let local = local.clone();
        let vars = vars.clone();
        fn_map.insert(
            "执行文件".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let path = d.inputs.string(1);
                if path.trim().is_empty() {
                    return Ok(Value::Str(String::new()));
                }
                let trigger = d.inputs.string_default(2, "Main");
                let dic = NebulaDic::from_file(&path)
                    .map_err(|e| crate::error::EngineError::new(format!("执行文件：{}", e.message)))?;
                run_runner(d, &local, &vars, dic, &trigger)
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 执行器面对象的 `执行` / `执行文件` 统一入口：读取当前模式与黑白名单后以沙箱方式运行。
fn run_runner(
    d: &mut DicInputs,
    local: &Arc<Val>,
    vars: &Arc<Mutex<HashMap<String, Value>>>,
    dic: NebulaDic,
    trigger: &str,
) -> crate::error::Result<Value> {
    let mode = local.get_str("模式");
    let blocked = parse_names(&local.get_str("禁用函数"));
    let allowed = parse_names(&local.get_str("允许函数"));
    let injected = vars.lock().unwrap().clone();
    let out = run_child(d, dic, trigger, &mode, &injected, Some((blocked, allowed)))?;
    Ok(Value::Str(out))
}
