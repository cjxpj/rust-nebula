//! 词库加载与执行流水线。

use std::collections::HashMap;
use std::sync::atomic::{AtomicI8, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use crate::error::{EngineError, Result};
use crate::interp::{dic_run_line, run_for_indexed, run_for};
use crate::model::{BuildValue, ExecCtx, SysState, INIT_TRIGGER, MIDDLEWARE_TRIGGER};
use crate::parser::build_dic;
use crate::util::split_lines;
use crate::value::{deep_copy, DicVal, Val, Value};

// ===================== 词库编译缓存开关（.dic_cache） =====================
//
// 开关开启时
// 编译结果落盘到 `private/.dic_cache`（按内容指纹校验），关闭时跳过读写并在启动时清空旧缓存。
// Rust 侧由环境变量 `NEBULA_DIC_CACHE` 或 [`set_dic_cache`] 注入（宿主读取配置后写入）。

/// 缓存开关覆盖：0=未设置（读环境变量），1=强制启用，-1=强制关闭。
static DIC_CACHE_OVERRIDE: AtomicI8 = AtomicI8::new(0);

/// 注入词库编译缓存开关。
/// `None` 表示回退到环境变量 `NEBULA_DIC_CACHE`。
pub fn set_dic_cache(enabled: Option<bool>) {
    DIC_CACHE_OVERRIDE.store(
        match enabled {
            Some(true) => 1,
            Some(false) => -1,
            None => 0,
        },
        Ordering::Relaxed,
    );
}

/// 当前是否启用词库编译缓存。
pub fn dic_cache_enabled() -> bool {
    match DIC_CACHE_OVERRIDE.load(Ordering::Relaxed) {
        1 => true,
        -1 => false,
        _ => match std::env::var("NEBULA_DIC_CACHE") {
            Ok(v) => matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            Err(_) => false,
        },
    }
}

/// 初始化词库编译缓存。
/// 关闭时清空 `private/.dic_cache`，避免旧缓存累积；幂等，宿主可在数据目录确定后调用。
pub fn init_dic_cache() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !dic_cache_enabled() {
            crate::imports::clear_dic_cache(&crate::imports::dic_cache_dir());
        }
    });
}

/// 编译词库并接入磁盘缓存：开启时先读缓存（命中即返回），未命中则编译并落盘。
/// 关闭时退化为普通编译（仍把主文件登记进 `deps`）。
fn build_dic_cached(path: &str, lines: &[String], main_hash: &str, allow_cache: bool) -> BuildValue {
    init_dic_cache();

    let norm_path = crate::imports::import_file_path(path, &crate::layout::private_root_rel(path));
    let build = || {
        let mut v = build_dic(path, lines);
        // Rust 的 build_dic 只登记被引入文件。
        v.deps.insert(norm_path.clone(), main_hash.to_string());
        v
    };

    if !allow_cache || !dic_cache_enabled() {
        return build();
    }

    // 缓存目录按词库**原始路径**推导（账号隔离），缓存键仍用规范化路径。
    let cache_dir = crate::imports::dic_cache_dir_for(path);
    if let Some(v) = crate::imports::load_dic_cache(&cache_dir, &norm_path, main_hash) {
        return v;
    }
    let v = build();
    crate::imports::save_dic_cache(&cache_dir, &norm_path, &v, &v.deps);
    v
}

/// 一个已加载的词库。
pub struct NebulaDic {
    pub data: Arc<BuildValue>,
    pub path: String,
    /// 全局变量表所属的 DicVal（G 用于跨次执行共享）。
    pub val: DicVal,
}

impl NebulaDic {
    /// 从源码文本编译（按内容指纹接入编译缓存）。
    pub fn from_text(path: &str, text: &str) -> NebulaDic {
        let lines = crate::util::split_lines(text.as_bytes());
        NebulaDic::from_lines_hashed(path, &lines, &crate::imports::dic_hash(text), true)
    }

    /// 从词法行编译（不接入编译缓存；调用方无法提供原始字节指纹）。
    pub fn from_lines(path: &str, lines: &[String]) -> NebulaDic {
        let data = build_dic(path, lines);
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: DicVal::new(),
        }
    }

    /// 从词法行编译，并携带原始字节的内容指纹（内部使用）。
    fn from_lines_hashed(path: &str, lines: &[String], main_hash: &str, allow_cache: bool) -> NebulaDic {
        let data = build_dic_cached(path, lines, main_hash, allow_cache);
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: DicVal::new(),
        }
    }

    /// 由已编译的 `BuildValue` 构造（用于 `$编译词库$` 产物 / `创建服务器` 编译数据）。
    /// 词库路径固定为 `服务器`。
    pub fn from_build_value(path: &str, data: BuildValue) -> NebulaDic {
        NebulaDic {
            data: Arc::new(data),
            path: path.to_string(),
            val: DicVal::new(),
        }
    }

    /// 从文件加载（按文件内容指纹接入编译缓存；单行文件可能是加密词库，跳过缓存）。
    pub fn from_file(path: &str) -> Result<NebulaDic> {
        let bytes = std::fs::read(path)?;
        let lines = split_lines(&bytes);
        // 单行词库可能是加密词库：其编译产物含解密后的源码，不落缓存。
        let allow_cache = lines.len() != 1;
        Ok(NebulaDic::from_lines_hashed(
            path,
            &lines,
            &crate::imports::dic_hash_bytes(&bytes),
            allow_cache,
        ))
    }

    /// 静态读取 `[函数]词库信息` 的名称 / 描述 / 价格：
    /// 以引擎同一套执行逻辑运行 `[函数]词库信息` 正文，再读取局部变量（名称/描述/价格）。
    /// 未定义该函数时返回错误；价格非「不小于 0 的整数」时同样返回错误。
    pub fn read_info(&self) -> Result<serde_json::Value> {
        let data = self.data.clone();
        let entry = data
            .dic_funcs
            .get("函数")
            .and_then(|v| v.iter().find(|d| d.trigger == "词库信息").cloned());
        let Some(entry) = entry else {
            return Err(EngineError::new("词库未定义 [函数]词库信息"));
        };
        let dv = DicVal {
            g: self.val.g.clone(),
            p: Val::arc(),
        };
        let ctx = ExecCtx {
            dic: data.clone(),
            val: dv,
            sys: SysState::new(),
            output: crate::model::SingleValue::arc(),
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
        };
        data.apply_resources(&ctx.val.p);
        let _ = dic_run_line(&ctx, &entry.text, &entry.line_nums);

        let name = ctx.val.p.get_str("名称");
        let desc = ctx.val.p.get_str("描述");
        let price_str = ctx.val.p.get_str("价格");
        let mut price: i64 = 0;
        if !price_str.trim().is_empty() {
            match price_str.trim().parse::<i64>() {
                Ok(p) if p >= 0 => price = p,
                _ => return Err(EngineError::new("价格必须是不小于 0 的整数")),
            }
        }
        Ok(serde_json::json!({ "name": name, "desc": desc, "price": price }))
    }

    /// 静态读取词库头部 `[函数]词库信息`（读取失败时返回空信息）。
    pub fn info(&self) -> serde_json::Value {
        self.read_info()
            .unwrap_or_else(|_| serde_json::json!({ "name": "", "desc": "", "price": 0 }))
    }
}

/// `_初始化` 快照缓存：fingerprint -> (输出, 变量快照, 是否终止)。
struct InitSnapshot {
    out: String,
    vars: HashMap<String, Value>,
    halt: bool,
}

fn init_cache() -> &'static Mutex<HashMap<String, InitSnapshot>> {
    static C: OnceLock<Mutex<HashMap<String, InitSnapshot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 一次执行实例的准备结果。
struct Prepared {
    ctx: ExecCtx,
}

/// 外部取消令牌：超时入口放弃等待后调用 [`RunCancel::cancel`]，让仍在运行的解释器在
/// 下一个检查点（VM 每条语句 / 每轮循环）退出，避免被放弃的子线程长期驻留。
#[derive(Clone)]
pub struct RunCancel {
    sys: Arc<SysState>,
}

impl Default for RunCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl RunCancel {
    pub fn new() -> RunCancel {
        RunCancel { sys: SysState::new() }
    }
    /// 置位取消标志。
    pub fn cancel(&self) {
        self.sys.cancel.store(true, Ordering::Relaxed);
    }
    /// 是否已取消。
    pub fn cancelled(&self) -> bool {
        self.sys.cancel.load(Ordering::Relaxed)
    }
}

/// 以指定局部变量表 P 准备执行实例（`dic_run` 传入全新的 P；「继承/互通」由
/// `dic_run_with_p` 注入调用方变量）。
fn prepare_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> Prepared {
    prepare_with_p_sys(d, trigger, p, SysState::new())
}

/// 以指定局部变量表 P 与外部系统状态（携带取消标志）准备执行实例。
fn prepare_with_p_sys(d: &NebulaDic, trigger: &str, p: Arc<Val>, sys: Arc<SysState>) -> Prepared {
    let data = d.data.clone();
    d.val.g.set_raw("_词库路径_", Value::Str(d.path.clone()));

    let dv = DicVal {
        g: d.val.g.clone(),
        p,
    };

    let idx = data.get_trigger_index();
    let matched = run_for_indexed(&idx, &data.dic, trigger, 0);
    let matched_trigger = match matched {
        Some((_, mt, _)) => mt,
        None => String::new(),
    };
    dv.p.set("触发词", Value::Str(trigger.to_string()));
    dv.p.set("触发", Value::Str(matched_trigger));

    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys,
        output: crate::model::SingleValue::arc(),
        trigger: true,
        cur_line: std::sync::atomic::AtomicI64::new(0),
    };
    data.apply_resources(&ctx.val.p);

    Prepared { ctx }
}

fn fingerprint(d: &NebulaDic) -> String {
    if d.data.deps.is_empty() {
        return d.path.clone();
    }
    let mut keys: Vec<&String> = d.data.deps.keys().collect();
    keys.sort();
    let mut b = String::new();
    for k in keys {
        b.push_str(k);
        b.push('=');
        b.push_str(&d.data.deps[k]);
        b.push(';');
    }
    b
}

fn run_init_once(ctx: &ExecCtx, d: &NebulaDic) -> String {
    let Some(entry) = ctx.dic.lifecycle_func(INIT_TRIGGER) else {
        return String::new();
    };
    let key = fingerprint(d);
    if let Some(snap) = init_cache().lock().unwrap().get(&key) {
        for (k, v) in snap.vars.iter() {
            if ctx.val.p.has(k) {
                continue;
            }
            ctx.val.p.set(k, deep_copy(v));
        }
        if snap.halt {
            ctx.set_stop(true);
        }
        return snap.out.clone();
    }

    let out = dic_run_line(ctx, &entry.text, &entry.line_nums);
    // 被外部取消（超时放弃等待）时初始化只跑到一半，不能把不完整的快照写入缓存，
    // 否则会污染后续同指纹的执行。
    if ctx.cancelled() {
        return out;
    }
    let snap = InitSnapshot {
        out: out.clone(),
        vars: ctx.val.p.clone_deep().get_all(),
        halt: ctx.stop(),
    };
    init_cache().lock().unwrap().insert(key, snap);
    out
}

fn run_middleware(ctx: &ExecCtx) -> String {
    let Some(entry) = ctx.dic.lifecycle_func(MIDDLEWARE_TRIGGER) else {
        return String::new();
    };
    ctx.dic
        .in_header
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let out = dic_run_line(ctx, &entry.text, &entry.line_nums);
    ctx.dic
        .in_header
        .store(false, std::sync::atomic::Ordering::Relaxed);
    out
}

/// 执行词库正文（不含超时）。
pub fn dic_run(d: &NebulaDic, trigger: &str) -> String {
    dic_run_with_p(d, trigger, Val::arc())
}

/// 一次调试快照运行的结果（含变量表与诊断）。
pub struct SnapshotRun {
    /// 词库输出。
    pub output: String,
    /// 结束时的局部变量表 P。
    pub p: HashMap<String, Value>,
    /// 结束时的全局变量表 G。
    pub g: HashMap<String, Value>,
    /// 编译期诊断。
    pub warnings: Vec<crate::model::BuildWarning>,
    /// 触发词未命中（走了线性脚本兜底）。
    pub fell_back: bool,
    /// 是否超时（超时时 output 与变量表为空）。
    pub timed_out: bool,
}

/// 调试快照运行：执行词库**文本**并返回输出、变量表 P/G 与编译诊断。
///
/// `timeout_ms == 0` 表示不限制；否则以独立线程执行 + `recv_timeout` 等待，
/// 超时后放弃等待并**取消**仍在运行的执行，
/// 使其在下一个检查点退出，避免线程与其持有的词库长期驻留。
pub fn dic_run_snapshot_timeout(text: &str, trigger: &str, timeout_ms: u64) -> SnapshotRun {
    let d = Arc::new(NebulaDic::from_text("debug.n", text));
    // 触发词未命中判定：与 `dic_run_timeout` 一致。
    let fell_back = run_for(&d.data.dic, trigger, 0).is_none();
    let warnings = d.data.warnings.clone();

    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(&d, trigger, p.clone());
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            g: d.val.get_all(),
            warnings,
            fell_back,
            timed_out: false,
        };
    }

    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let p = Val::arc();
        let out = dic_run_with_p_cancel(&d2, &trigger2, p.clone(), &cancel2);
        let _ = tx.send((out, p.get_all(), d2.val.get_all()));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, g)) => SnapshotRun {
            output,
            p,
            g,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                g: HashMap::new(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 调试运行：按文本执行并返回（输出, 局部变量表 P, 全局变量表 G）。无超时限制。
/// 供控制面板「词库调试」展示变量快照使用。
pub fn dic_run_snapshot(
    text: &str,
    trigger: &str,
) -> Result<(String, HashMap<String, Value>, HashMap<String, Value>)> {
    let r = dic_run_snapshot_timeout(text, trigger, 0);
    Ok((r.output, r.p, r.g))
}

/// 词库文本是否声明了指定触发词（用于「触发词未命中」诊断）。
pub fn dic_has_trigger(text: &str, trigger: &str) -> bool {
    for line in text.lines() {
        let t = line.trim_start();
        if t == trigger || t == format!("{} #{{", trigger) || t.starts_with(&format!("{} ", trigger)) {
            return true;
        }
    }
    false
}

/// 运行一个词库**文件**（触发词为空时用 `Main`），返回输出。
pub fn dic_run_file(path: &str, trigger: &str) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| crate::error::EngineError::new(format!("读取词库失败 {}：{}", path, e)))?;
    let trig = if trigger.trim().is_empty() { "Main" } else { trigger };
    Ok(dic_run(&NebulaDic::from_text(path, &text), trig))
}

/// 以指定的局部变量表 P 执行词库正文。
/// 供 `执行词库文件` 的「继承」（P=调用方快照）与「互通」（P=调用方 P，共享）模式使用。
pub fn dic_run_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> String {
    let ctx = prepare_with_p(d, trigger, p).ctx;
    run_ctx(ctx, d)
}

/// 以外部取消令牌执行词库正文：超时入口用它，取消后解释器在下一个检查点退出。
pub fn dic_run_with_p_cancel(
    d: &NebulaDic,
    trigger: &str,
    p: Arc<Val>,
    cancel: &RunCancel,
) -> String {
    let ctx = prepare_with_p_sys(d, trigger, p, cancel.sys.clone()).ctx;
    run_ctx(ctx, d)
}

/// 执行已准备的上下文：`_初始化` + `_中间件` + 正文。
fn run_ctx(ctx: ExecCtx, d: &NebulaDic) -> String {
    let run_init = run_init_once(&ctx, d);
    let run_middleware = run_middleware(&ctx);

    let mut run_dic = String::new();
    if !ctx.stop() {
        let data = d.data.clone();
        let dv = ctx.val.clone();
        let trigger_now = dv.p.get_str("触发词");
        let idx = data.get_trigger_index();
        let matched = run_for_indexed(&idx, &data.dic, &trigger_now, 0);
        if let Some((text, mt, i)) = matched {
            dv.p.set("触发", Value::Str(mt));
            // 记录当前命中的正文词条下标，供 `$继续执行$` 从下一条继续级联匹配
            dv.p.set_raw("_触发词下标_", Value::Int(i as i64));
            let line_nums = if i < data.dic.len() {
                data.dic[i].line_nums.clone()
            } else {
                Vec::new()
            };
            run_dic = dic_run_line(&ctx, &text, &line_nums);
        }
    }

    format!("{}{}{}", run_init, run_middleware, run_dic)
}

/// 执行结果（结构化）。
pub struct RunOutcome {
    pub output: String,
    pub timed_out: bool,
    pub fell_back: bool,
}

/// 带超时执行。`timeout_ms == 0` 表示不限制。
/// 超时后放弃等待并**取消**仍在运行的执行，使其在下一个检查点退出，避免线程与词库长期驻留。
pub fn dic_run_timeout(d: &Arc<NebulaDic>, trigger: &str, timeout_ms: u64) -> RunOutcome {
    let fell_back = run_for(&d.data.dic, trigger, 0).is_none();
    if timeout_ms == 0 {
        return RunOutcome {
            output: dic_run(d, trigger),
            timed_out: false,
            fell_back,
        };
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let out = dic_run_with_p_cancel(&d2, &trigger2, Val::arc(), &cancel2);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(out) => RunOutcome {
            output: out,
            timed_out: false,
            fell_back,
        },
        Err(_) => {
            cancel.cancel();
            RunOutcome {
                output: String::new(),
                timed_out: true,
                fell_back,
            }
        }
    }
}

/// 执行特殊事件（`[事件]触发词`）。
pub fn dic_run_event(d: &NebulaDic, event: &str, trigger: &str) -> String {
    let data = d.data.clone();
    d.val.g.set_raw("_词库路径_", Value::Str(d.path.clone()));
    let dv = DicVal {
        g: d.val.g.clone(),
        p: Val::arc(),
    };
    let entry = run_for(
        data.dic_funcs.get(event).map(|v| v.as_slice()).unwrap_or(&[]),
        trigger,
        0,
    );
    let (text, mt) = match entry {
        Some((t, tt, _)) => (t, tt),
        None => (Vec::new(), String::new()),
    };
    dv.p.set("触发词", Value::Str(trigger.to_string()));
    dv.p.set("触发", Value::Str(mt));
    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
    };
    data.apply_resources(&ctx.val.p);
    dic_run_line(&ctx, &text, &[])
}

/// 向词库注入一个带参数规则 L 的原生函数。
///
/// - `name`：函数名（词库内以 `$name 参数…$` 调用）。
/// - `l`：**最多参数个数**；`unlimited` 为无上限开关（为真时不校验参数个数）。
/// - `f`：Rust 原生函数（[`crate::model::NasFunc`]）。
///
/// 仅对**本词库实例**生效（注入到 `BuildValue.my_func`），同名覆盖先注入者。
///
/// 注入需独占改写 `dic.data`（`Arc<BuildValue>`）；若该 `Arc` 已被克隆（`Arc::get_mut`
/// 返回 `None`，例如已把词库包装进 `Arc` 后再注入），无法原地注入，返回 `Err`。
/// 调用方应在把词库交给执行入口（`Arc::new`）**之前**完成注入。
pub fn inject_func(
    dic: &mut NebulaDic,
    name: &str,
    l: u32,
    unlimited: bool,
    f: crate::model::NasFunc,
) -> Result<()> {
    let bv = Arc::get_mut(&mut dic.data).ok_or_else(|| {
        EngineError::new("注入原生函数失败：词库编译产物已被共享（Arc 引用数 > 1）")
    })?;
    bv.my_func.insert(
        name.to_string(),
        crate::model::InjectableFunc::new(l, unlimited, f).into_nas(),
    );
    // 可调用名字集合含注入的原生函数，失效缓存以便后续编译纳入折叠判定。
    *bv.callable_names.lock().unwrap() = None;
    *bv.fold_env.lock().unwrap() = None;
    Ok(())
}

/// 以私有局部变量表运行 `[内部]触发词`。
///
/// 新建局部变量表 P（**不继承**调用方的 P），但**共享**全局变量表 G（与词库同一份），
/// 然后以给定触发词执行 `DicFuncs["内部"]`。本实现等价于 [`dic_run_event`] 传 `event = "内部"`。
/// 供机器人把「延迟回调 / 私有触发」等不以普通触发词派发的 `[内部]` 词条跑起来。
pub fn dic_run_private(dic: &NebulaDic, trigger: &str) -> String {
    dic_run_event(dic, "内部", trigger)
}

/// 编译检测：返回诊断列表。
pub fn check_dic(path: &str, text: &str) -> Result<Vec<crate::model::BuildWarning>> {
    if text.trim().is_empty() {
        return Err(EngineError::new("词库内容为空"));
    }
    let d = NebulaDic::from_text(path, text);
    Ok(d.data.warnings.clone())
}
