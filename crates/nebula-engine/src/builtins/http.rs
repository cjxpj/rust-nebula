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

    // 响应状态 <码>：设置本次 HTTP 响应状态码（库路由 / 网页词库通用；未设置时按 200）。
    reg("响应状态", 1, false, |d| {
        let code = d.inputs.int(1).clamp(0, 65535) as u16;
        crate::httpd::set_response_status(code);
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

    // `执行词库文件` / `执行词库` 已迁移为引擎自带库 `assets/lib/词库执行.n`
    // （基于原生类 `创建执行` 实现，见该库文件）；此处不再注册原生实现。

    // 执行词库函数 <路径> <函数名> [参数…]（最少 2 个参数；参数个数无上限）
    // 以继承语义执行该词库文件里的**函数**（子词库作用域挂到调用方实例根；函数内 `%参数1..N%` 为实参），
    // 返回其输出。路径为空 / 函数不存在 → 返回空串（不报错，便于沙箱探测）。
    reg("执行词库函数", 2, true, |d| {
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let func = d.inputs.string(2);
        if func.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        // 实参为第 3 个起（list[3..]）。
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
        Err(err(
            "执行PHP网页词库文件：暂未实现（引擎未内置 PHP 运行时）",
        ))
    });

    // 编译词库 <词库数据>：返回 {编译数据, 报错数据, 警告数据}
    reg("编译词库", 1, false, |d| {
        compile_dic(&d.inputs.string(1))
    });

    // 创建执行 [执行模式]（最多 1 个参数）：返回带函数黑白名单的执行器面对象。
    reg("创建执行", 1, false, |d| Ok(create_runner(d)));
}

/// `执行词库函数 <路径> <函数名> [参数…]`：加载子词库文件并**按名调用其函数**。
///
/// 继承语义（与 `执行词库文件 … 继承` 一致）：子词库作用域挂到调用方实例根
/// （`dic.val.scope = d.v.root()`）、复制调用方原生函数、并入调用方 Class；函数内
/// `%参数1%..%参数N%` 为实参（`%括号0%` 为实参以空格连接）。路径为空 / 函数不存在返回空串。
fn exec_dic_func(
    d: &crate::inputs::DicInputs,
    path: &str,
    func: &str,
    args: &[String],
) -> crate::error::Result<String> {
    crate::init();
    let mut dic = NebulaDic::from_file(path)?;
    // 作用域基座共享调用方（链式继承，而非复制全局表）。
    dic.val.scope = d.v.root();
    if let Some(lib) = crate::runner::lib_name_of_path(path) {
        dic.val
            .scope
            .set_parent(Some(crate::runner::lib_module(&lib)));
    }
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        // 复制调用方原生函数（同名以调用方为准）。
        for (k, v) in d.dic.my_func.iter() {
            bv.my_func.insert(k.clone(), v.clone());
        }
        // 类继承：并入调用方 Class。
        if !d.dic.class.is_empty() {
            for (name, cls) in d.dic.class.iter() {
                bv.class.insert(name.clone(), cls.clone());
                bv.refresh_has_classes();
            }
            *bv.class_values.lock().unwrap() = None;
        }
        // 全局函数词条：与 `执行词库文件 … 继承` 一致，供库类方法体解析同库辅助函数。
        // 生命周期钩子（`初始化` / 头部）不并入，避免调用方头部代码在子词库重复执行。
        for k in ["函数", "公开函数", "私有函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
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

// ===================== 词库执行族共用实现 =====================

/// 子词库执行结果：输出 + 执行结束时的局部变量表 P。
///
/// 面对象（`创建执行.执行` / `执行文件` 的返回值）只暴露两个闭包函数：
///   - `$结果.结果$`：词库输出；
///   - `$结果.变量 [名称]$`：全部局部变量（JSON 对象）或单个变量值。
pub struct ExecOutcome {
    /// 子词库输出。
    pub output: String,
    /// 执行结束时的局部变量表 P（名称 → 值）。
    pub vars: HashMap<String, Value>,
}

/// 把 [`ExecOutcome`] 封装为面对象。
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

/// 以指定执行模式运行一个子词库（数据/文件共用）：
///   - `mode`：独立 / 继承 / 继承函数 / 互通（未知按「独立」处理）；`内部` 表示以 `[内部]触发词` 执行；
///   - `base_p`：`继承` / `互通` 的变量来源（调用方局部变量表；自动引入库的
///     `执行词库` / `执行词库文件` 会传入真正的调用方 P，见 [`crate::model::ExecCtx::caller_p`]）；
///   - `injected`：额外注入到子词库局部变量表 P 的变量（`执行器.设置变量`）；
///   - `sandbox`：`Some((黑名单, 白名单))` 时给子词库打沙箱标记并按名单拦截函数调用；
///   - `injected_funcs`：额外注入到子词库 `my_func` 的原生函数（`执行器.注入函数`）。
///
/// 返回 [`ExecOutcome`]（输出 + 执行结束时的局部变量表），由执行器面对象供脚本按需取用。
///
/// 所有模式都复制调用方原生函数（`maps.Copy(child.MyFunc, d.Dic.MyFunc)`）、并入调用方
/// Class（`ClassText`）与全局函数词条（`函数` / `公开函数` / `私有函数`，不含生命周期钩子）；
/// `继承` / `互通` / 事件执行还共享调用方实例根与变量快照。
fn run_child(
    d: &DicInputs,
    mut dic: NebulaDic,
    trigger: &str,
    mode: &str,
    base_p: Arc<Val>,
    injected: &HashMap<String, Value>,
    sandbox: Option<(HashSet<String>, HashSet<String>)>,
    injected_funcs: &HashMap<String, NasFunc>,
) -> crate::error::Result<ExecOutcome> {
    crate::init();

    // 局部变量表种子：继承取调用方 P 快照；互通复用调用方 P；其余为 None（执行时新建）。
    let seed_p = match mode {
        "继承" => {
            let fv = Val::arc();
            fv.reset(base_p.get_all());
            Some(fv)
        }
        "互通" => Some(base_p.clone()),
        _ => None,
    };
    // 注入变量：在种子基础上覆盖写入。
    let p = seed_p.unwrap_or_else(Val::arc);
    for (k, v) in injected {
        p.set(k, v.clone());
    }

    // 实例根：`独立` 用全新根（避免调用方变量漏给子词库）；其余模式沿用调用方实例根。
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
        // 执行器注入的函数：最后写入，同名覆盖调用方 / 子词库自带函数。
        for (k, v) in injected_funcs {
            bv.my_func.insert(k.clone(), v.clone());
        }
        *bv.callable_names.lock().unwrap() = None;
        // 类继承：所有模式都并入调用方 Class（对应 `calldicrun.ClassText = d.Dic.Class` +
        // 运行期 `maps.Copy(D.Data.Class, D.ClassText)`）。
        if !d.dic.class.is_empty() {
            for (name, cls) in d.dic.class.iter() {
                bv.class.insert(name.clone(), cls.clone());
                bv.refresh_has_classes();
            }
            *bv.class_values.lock().unwrap() = None;
        }
        // 全局函数词条（`函数` / `公开函数` / `私有函数`）：**所有模式**都并入调用方，
        // 使子词库（含事件分发 / 独立执行）里的库类方法体能解析到同库辅助函数（如 `统计存`）。
        // 触发词条不并入：事件分发只看子词库自身的 `[事件]触发词`；
        // 生命周期钩子（`初始化` / 头部）不并入：避免调用方头部代码在子词库重复执行。
        let mut funcs_merged = false;
        for k in ["函数", "公开函数", "私有函数"] {
            if let Some(v) = d.dic.dic_funcs.get(k) {
                let list = bv.dic_funcs.entry(k.to_string()).or_default();
                for f in v {
                    if !crate::model::is_merge_reserved(&f.trigger) {
                        list.push(f.clone());
                    }
                }
                funcs_merged = true;
            }
        }
        // 继承/继承函数/互通：再按类别合并调用方其余词条（触发类词条）。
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

    // `mode` 为「内部」或子词库实际存在的事件名（如 `系统` / `群事件` / `按钮事件`）时，
    // 以 `[<mode>]<触发词>` 执行（对齐原生「事件触发」）；其余按已知执行模式处理。
    let event_mode = mode == "内部" || (!mode.is_empty() && dic.data.dic_funcs.contains_key(mode));
    let g = dic.val.root().clone();
    let (output, p_vars) = if event_mode {
        // 事件路径同样可见调用方上下文（继承快照），单独持有 P 以便取回执行后的变量表。
        let ep = Val::arc();
        ep.reset(base_p.get_all());
        let out = crate::runner::dic_run_event_with_p(&dic, mode, trigger, ep.clone());
        (out, ep.get_all())
    } else {
        let out = dic_run_with_p(&dic, trigger, p.clone());
        (out, p.get_all())
    };
    // 变量可能落在执行帧或实例根：返回变量表取 **两者合并**，
    // 使 `$结果.变量 名$` 仍能取到子词库自己声明的变量。
    let mut vars = p_vars;
    for (k, v) in g.get_all() {
        vars.entry(k).or_insert(v);
    }
    Ok(ExecOutcome { output, vars })
}

/// `执行网页词库`：渲染一段网页词库源码。
fn exec_web_data(data: &str) -> crate::error::Result<String> {
    crate::init();
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    // TODO(port)：Rust 无「按内容渲染」入口，
    // 落盘为临时 .wn 后走 `run_web_file`（近似等价，相对资源解析基准变为临时目录）。
    let path = std::env::temp_dir().join(format!("nebula_execweb_{}_{}.wn", std::process::id(), n));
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

/// `创建执行`：返回执行器面对象。
fn create_runner(d: &DicInputs) -> Value {
    let mode = d.inputs.string_default(1, "独立");

    let local = Val::arc();
    local.set("模式", Value::Str(mode));
    // 默认黑名单为内置高危名单；白名单初始为空（即黑名单模式）。
    let blocked: HashSet<String> = crate::sandbox::default_blocked().into_iter().collect();
    local.set("禁用函数", Value::Str(names_json(&blocked)));
    local.set("允许函数", Value::Str("[]".to_string()));
    // 函数黑/白名单沙箱：默认开启（安全开关，需要时用 `设置沙箱 false` 关闭）。
    local.set("沙箱", Value::Str("true".to_string()));
    // 创建时的调用方局部变量表：自动引入库的快捷函数经运行时透传，供 继承 / 互通 使用。
    let caller_p = d.caller_p.clone();
    let vars: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));
    // 注入函数：别名 -> 原生函数（执行时写入子词库 `my_func`）。
    let funcs: Arc<Mutex<HashMap<String, crate::model::NasFunc>>> =
        Arc::new(Mutex::new(HashMap::new()));
    // 预声明引入：执行时并入子词库（等同编译期 `$引入 <目标>$`）。
    let imports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();

    // 设置执行模式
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

    // 设置沙箱 <true|false>：关闭后 `执行` / `执行文件` 不再按黑白名单拦截函数调用。
    {
        let local = local.clone();
        fn_map.insert(
            "设置沙箱".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let on = !matches!(d.inputs.string(1).trim(), "false" | "0" | "否" | "关闭");
                local.set(
                    "沙箱",
                    Value::Str(if on { "true" } else { "false" }.to_string()),
                );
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
                vars.lock().unwrap().insert(name, d.inputs.get_cloned(2));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );
    }

    // 注入函数 <词库文件> <函数名> [别名]：把目标词库函数注入子词库（别名默认取函数名）。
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

    // 删除注入函数 <别名...>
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

    // 清空注入函数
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

    // 引入 <目标...>：执行时把目标词库 / 库整体并入子词库（等同编译期 `$引入 <目标>$`）。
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

    // 执行 <词库数据> [触发词]（返回 `{结果, 变量}` 面对象）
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
                let mut dic = NebulaDic::from_text("执行", &data);
                apply_imports(&mut dic, &imports)?;
                run_runner(d, &local, &vars, &funcs, caller_p.as_ref(), dic, &trigger)
            }) as NasFunc,
        );
    }

    // 执行文件 <文件路径> [触发词] [真实路径]（返回 `{结果, 变量}` 面对象）
    // `真实路径` 非空时**内容取自该文件**，`文件路径` 仅作执行上下文（供宿主下发的外部词库）。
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
                // 与原 `执行词库文件` 一致：全局沙箱启用时校验词库路径。
                crate::sandbox::guard_call("执行词库文件", &d.inputs)?;
                let mut dic = if real.trim().is_empty() {
                    NebulaDic::from_file(&path).map_err(|e| {
                        crate::error::EngineError::new(format!("执行文件：{}", e.message))
                    })?
                } else {
                    let text = std::fs::read_to_string(&real).map_err(|e| {
                        crate::error::EngineError::new(format!(
                            "执行文件：读取外部词库失败 {}：{}",
                            real, e
                        ))
                    })?;
                    NebulaDic::from_text(&path, &text)
                };
                apply_imports(&mut dic, &imports)?;
                run_runner(d, &local, &vars, &funcs, caller_p.as_ref(), dic, &trigger)
            }) as NasFunc,
        );
    }

    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

/// 把执行器上预声明的引入（`$执行器.引入 <目标>$`）并入子词库，等同编译期 `$引入`：
/// 库条目打 `owner`、库入口初始化改名并登记已引入库，之后子词库可直接调用其函数 / 类。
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

/// 执行器面对象的 `执行` / `执行文件` 统一入口：读取当前模式与黑白名单后运行，
/// 返回带 `结果` / `变量` 两个闭包函数的结果面对象。
///
/// `caller_p` 为 `创建执行` 时透传的调用方局部变量表（自动引入库的快捷函数才有值），
/// 用于让 继承 / 互通 落在真正的调用方语境；为空时退回当前执行帧 `d.v.scope`。
fn run_runner(
    d: &mut DicInputs,
    local: &Arc<Val>,
    vars: &Arc<Mutex<HashMap<String, Value>>>,
    funcs: &Arc<Mutex<HashMap<String, NasFunc>>>,
    caller_p: Option<&Arc<Val>>,
    dic: NebulaDic,
    trigger: &str,
) -> crate::error::Result<Value> {
    let mode = local.get_str("模式");
    let blocked = parse_names(&local.get_str("禁用函数"));
    let allowed = parse_names(&local.get_str("允许函数"));
    let injected = vars.lock().unwrap().clone();
    let injected_funcs = funcs.lock().unwrap().clone();
    let base_p = caller_p.cloned().unwrap_or_else(|| d.v.scope.clone());
    let sandbox = if local.get_str("沙箱") == "false" {
        None
    } else {
        Some((blocked, allowed))
    };
    let outcome = run_child(
        d,
        dic,
        trigger,
        &mode,
        base_p,
        &injected,
        sandbox,
        &injected_funcs,
    )?;
    Ok(exec_result_value(outcome))
}
