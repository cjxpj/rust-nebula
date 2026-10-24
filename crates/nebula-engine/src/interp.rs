//! 词库运行时：叶子语句执行、函数调用、变量插值、块执行与 High-level 执行流水线。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use crate::ast::parse_body_with;
use crate::compile::{compile_with, Instr};
use crate::count;
use crate::error::Result;
use crate::funcs;
use crate::inputs::{Args, DicInputs};
use crate::lower::LowerPlan;
use crate::model::{BuildDic, ClassInstance, ExecCtx, FuncBox, SingleValue, SysState};
use crate::syntax::Decl;
use crate::template::val_text;
use crate::util::{
    any_to_string, escape_control_chars, is_json_result, unescape_text, val_text_test,
};
use crate::value::{DicVal, Val, Value};
use crate::vm::{self, Runtime};

// ===================== 执行入口 =====================

/// 以字节码 VM 执行一段词库正文，返回输出。
pub fn dic_run_line(ctx: &ExecCtx, body: &[String], line_nums: &[i64]) -> String {
    let nodes = parse_body_with(body, line_nums);
    let instrs = compile_with(&nodes, ctx.dic.fold_env());
    dic_run_instrs(ctx, &instrs)
}

/// 执行一个词条（按该词条自己的 Nebula2 模式解析；字节码按词条缓存，行号沿用词条的 `line_nums`）。
pub fn dic_run_entry(ctx: &ExecCtx, entry: &BuildDic) -> String {
    let instrs = entry.compiled_instrs_lines(ctx.dic.fold_env());
    dic_run_instrs(ctx, &instrs)
}

/// 以预编译指令执行。
pub fn dic_run_instrs(ctx: &ExecCtx, instrs: &[Instr]) -> String {
    dic_run_instrs_inner(ctx, instrs, None)
}

/// 同 [`dic_run_instrs`]，可传入预先算好的 `skip_line`（函数热路径复用字节码元信息）。
pub(crate) fn dic_run_instrs_meta(ctx: &ExecCtx, instrs: &[Instr], skip_line: bool) -> String {
    dic_run_instrs_inner(ctx, instrs, Some(skip_line))
}

fn dic_run_instrs_inner(ctx: &ExecCtx, instrs: &[Instr], skip_line: Option<bool>) -> String {
    ctx.output.clear();
    if !ctx.dic.has_classes() {
        if ctx.val.scope.class_is_set() {
            ctx.val.scope.set_class(None);
        }
        if ctx.val.root().class_is_set() {
            ctx.val.root().set_class(None);
        }
    } else {
        let classes = ctx.dic.class_values();
        ctx.val.scope.set_class(Some(classes.clone()));
        ctx.val.root().set_class(Some(classes));
    }

    if ctx.trigger {
        let mut trigger = crate::model::MAIN_TRIGGER.to_string();
        let mut get_dic_trigger = crate::model::MAIN_TRIGGER.to_string();
        if let Some(Value::Str(s)) = ctx.val.scope.get("触发词") {
            trigger = s;
        } else {
            ctx.val.scope.set("触发词", Value::Str(trigger.clone()));
        }
        if let Some(Value::Str(s)) = ctx.val.scope.get("触发") {
            get_dic_trigger = s;
        } else {
            ctx.val.scope.set("触发", Value::Str(get_dic_trigger.clone()));
        }
        run_trigger(&trigger, &get_dic_trigger, &ctx.val.scope);
    }

    let mut rt = Interp {
        ctx,
        fe_frames: Vec::new(),
    };
    vm::run_with(instrs, &mut rt, skip_line)
}

impl ExecCtx {
    /// 子执行实例共享同一词库。
    pub fn child(&self, val: Arc<Val>, trigger: bool) -> ExecCtx {
        if val.parent().is_none() {
            val.set_parent(Some(self.val.root()));
        }
        ExecCtx {
            dic: self.dic.clone(),
            val: DicVal { scope: val },
            sys: SysState::new(),
            output: crate::model::SingleValue::arc(),
            trigger,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: self.owner.clone(),
            caller_p: None,
        }
    }
}

/// `RunTrigger`：按触发词生成 `括号N` 与 `参数N` 变量。
pub fn run_trigger(msg: &str, trigger: &str, v: &Val) {
    v.set("括号0", Value::Str(msg.to_string()));
    // 纯触发词（无正则元字符）不可能有捕获组，跳过正则编译（对应 `run_for` 的纯词快路径）。
    if !crate::model::is_plain_trigger(trigger) {
        if let Ok(re) = regex::Regex::new(&format!("^{}$", trigger)) {
            if let Some(caps) = re.captures(msg) {
                for (i, cap) in caps.iter().enumerate().skip(1) {
                    if let Some(m) = cap {
                        v.set(&format!("括号{}", i), Value::Str(m.as_str().to_string()));
                    }
                }
            }
        }
    }
    for (i, part) in msg.split(' ').enumerate() {
        v.set(&format!("参数{}", i), Value::Str(part.to_string()));
    }
}

/// `ValRunTrigger`：本地函数调用时生成 `括号N`/`参数N`，并对 msg 与各参数再做一次
/// `%变量%` 插值（不含 `$函数$`）；
/// 顶层触发词走 [`run_trigger`]（不插值）。
pub fn run_trigger_interp(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let interp = |s: &str| -> String {
        any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(s.to_string()),
        ))
    };
    v.set("括号0", Value::Str(interp(msg)));
    // 纯触发词无捕获组，跳过正则编译。
    if !crate::model::is_plain_trigger(trigger) {
        if let Ok(re) = regex::Regex::new(&format!("^{}$", trigger)) {
            if let Some(caps) = re.captures(msg) {
                for (i, cap) in caps.iter().enumerate().skip(1) {
                    if let Some(m) = cap {
                        v.set(&format!("括号{}", i), Value::Str(interp(m.as_str())));
                    }
                }
            }
        }
    }
    for (i, part) in msg.split(' ').enumerate() {
        v.set(&format!("参数{}", i), Value::Str(interp(part)));
    }
}

/// 本地函数 / 类方法实参求值：先对整体做 `[算术]`（`count`），再 `%变量%` 插值，
/// 然后生成 `括号N` / `参数N`。
///
/// 全局函数与类方法（脚本词条函数、构造 `new`、回调）统一走本入口，语义一致。
fn run_trigger_eval(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let evaluated = any_to_string(&count::run_count_text(
        &ctx.val,
        &Value::Str(msg.to_string()),
        None,
    ));
    run_trigger_interp(ctx, &evaluated, trigger, v);
}

/// 按 `[函数]名(名,名=默认值)` 的括号规则把命名参数注入函数帧。
///
/// 位置实参已由 [`run_trigger_interp`] 生成 `参数1..`；未提供的位置写入默认值
/// （默认值按普通文本插值一次，与赋值右侧一致）。数字规则不受影响。
fn apply_named_params(ctx: &ExecCtx, rule: &str, funcv: &Val) {
    let spec = crate::inputs::parse_param_spec(rule);
    if !spec.is_named() {
        return;
    }
    for (i, p) in spec.names.iter().enumerate() {
        let pos = format!("参数{}", i + 1);
        let provided = match funcv.get_raw(&pos) {
            Some(Value::Str(s)) if s.is_empty() => None,
            Some(v) => Some(v),
            None => None,
        };
        let value = match provided {
            Some(v) => v,
            None => match &p.default {
                Some(d) => val_text(&ctx.val.scope, Some(&ctx.val.root()), &Value::Str(d.clone())),
                None => Value::Str(String::new()),
            },
        };
        funcv.set(&p.name, value);
    }
}

/// 用真实的参数列表覆盖 `run_trigger_interp` 按空格切分出的 `参数1..`。
///
/// `run_trigger_interp` 收到的是「函数名 + 参数」以空格 join 的整串；`$函数 "含 空格"$`
/// 的引号边界会在 join 时丢失，这里按 `split_with_escape` 的结果重新写回位置参数。
fn apply_positional_args(ctx: &ExecCtx, raw_args: &[String], funcv: &Val) {
    for (i, raw) in raw_args.iter().enumerate() {
        let expanded = if raw.contains('[') {
            expand_brackets(ctx, raw)
        } else {
            raw.clone()
        };
        let evaluated = any_to_string(&count::run_count_text(
            &ctx.val,
            &Value::Str(expanded),
            None,
        ));
        let v = val_text(&ctx.val.scope, Some(&ctx.val.root()), &Value::Str(evaluated));
        funcv.set(&format!("参数{}", i + 1), v);
    }
}

/// 按触发词匹配词条。
pub fn run_for(
    list: &[Arc<BuildDic>],
    trigger: &str,
    run_num: usize,
) -> Option<(Vec<String>, String, usize)> {
    for (i, item) in list.iter().enumerate().skip(run_num) {
        let t = &item.trigger;
        if crate::model::is_plain_trigger(t) {
            if trigger == t {
                return Some((item.text.clone(), t.clone(), i));
            }
            continue;
        }
        if let Ok(re) = regex::Regex::new(&format!("^{}$", t)) {
            if re.is_match(trigger) {
                return Some((item.text.clone(), t.clone(), i));
            }
        }
    }
    None
}

/// 使用预构建触发词索引匹配。
pub fn run_for_indexed(
    idx: &crate::model::TriggerIndex,
    list: &[Arc<BuildDic>],
    trigger: &str,
    run_num: usize,
) -> Option<(Vec<String>, String, usize)> {
    if run_num >= list.len() {
        return None;
    }
    let mut best = list.len();
    if let Some(is) = idx.plain.get(trigger) {
        for &i in is {
            if i >= run_num {
                best = i;
                break;
            }
        }
    }
    for &i in &idx.regex {
        if i < run_num {
            continue;
        }
        if i >= best {
            break;
        }
        if let Ok(re) = regex::Regex::new(&format!("^{}$", list[i].trigger)) {
            if re.is_match(trigger) {
                best = i;
                break;
            }
        }
    }
    if best >= list.len() {
        return None;
    }
    let item = &list[best];
    Some((item.text.clone(), item.trigger.clone(), best))
}

/// 当前执行词库（按 `_词库路径_`）所属的库名（用于直接执行库目录内文件时的模块作用域）。
fn ctx_lib_name(ctx: &ExecCtx) -> Option<String> {
    match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(p)) => crate::runner::lib_name_of_path(&p),
        _ => None,
    }
}

/// 函数查找结果。
pub enum FuncLookup {
    Found {
        entry: Arc<BuildDic>,
        name: String,
        tparts: String,
    },
    ParamErr {
        name: String,
        rule: String,
    },
    None,
}

/// 按函数名与参数个数查找函数词条。
///
/// `caller_owner` 为调用方的库归属（`Executor::owner`，非库为 `None`）。**私有全局函数**
/// （`item.private`）仅对**同 owner** 的调用方可见：owner 不一致时跳过该候选（都不带 owner
/// 时视为同一「非库」根，可互相调用）。
pub fn run_func_indexed(
    idx: &std::collections::HashMap<String, Vec<Arc<BuildDic>>>,
    call_name: &str,
    param_count: usize,
    caller_owner: Option<&str>,
) -> FuncLookup {
    let Some(items) = idx.get(call_name) else {
        return FuncLookup::None;
    };
    for item in items {
        let t = &item.trigger;
        let (res_f, t_name) = match t.rfind("->") {
            Some(i) => (t[i + 2..].to_string(), t[..i].to_string()),
            None => (String::new(), t.clone()),
        };
        let rule = if item.param_rule.is_empty() {
            "0".to_string()
        } else {
            item.param_rule.clone()
        };
        if call_name != t_name {
            continue;
        }
        // 私有全局函数：仅同库（同 owner）调用方可见，否则跳过继续找同名公开/自身定义。
        if item.private && item.owner.as_deref() != caller_owner {
            continue;
        }
        // 新机制：规则中的数字为「最多参数个数」；仅在超出上限时报参数数量错误，
        // 不足上限不报错（缺失位置由调用方补空串占位，函数体内部自行判断）。
        if let Some(cap) = crate::inputs::rule_max(&rule) {
            if param_count > cap {
                return FuncLookup::ParamErr { name: t_name, rule };
            }
        }
        return FuncLookup::Found {
            entry: item.clone(),
            name: t_name,
            tparts: res_f,
        };
    }
    FuncLookup::None
}

/// 函数查找结果（无临时字符串分配）：`name_end` 是 `entry.trigger` 中函数名的结束位置。
enum OwnedLookup {
    Found {
        entry: Arc<BuildDic>,
        name_end: usize,
    },
    ParamErr(String),
    None,
}

/// [`run_func_indexed`] 的无分配版本（供 `$函数$` 热路径使用）。
fn find_func_owned(
    data: &crate::model::BuildValue,
    name: &str,
    argc: usize,
    caller_owner: Option<&str>,
) -> OwnedLookup {
    let idx = data.get_func_index();
    let Some(items) = idx.get(name) else {
        return OwnedLookup::None;
    };
    for item in items {
        let t = item.trigger.as_str();
        let name_end = t.rfind("->").unwrap_or(t.len());
        if &t[..name_end] != name {
            continue;
        }
        if item.private && item.owner.as_deref() != caller_owner {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = crate::inputs::rule_max(rule) {
            if argc > cap {
                return OwnedLookup::ParamErr(rule.to_string());
            }
        }
        return OwnedLookup::Found {
            entry: item.clone(),
            name_end,
        };
    }
    OwnedLookup::None
}

/// 供 JIT 解析「本地函数」：按当前执行归属找到词条（不做参数规则校验）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(crate) fn resolve_local_func(
    ctx: &ExecCtx,
    name: &str,
    argc: usize,
) -> Option<Arc<BuildDic>> {
    match find_func_owned(&ctx.dic, name, argc, ctx.owner.as_deref()) {
        OwnedLookup::Found { entry, .. } => Some(entry),
        _ => None,
    }
}

// ===================== 运行时 =====================

struct FeFrame {
    v1: String,
    v2: String,
    items: Vec<(Value, String)>,
}

pub struct Interp<'a> {
    ctx: &'a ExecCtx,
    fe_frames: Vec<FeFrame>,
}

// ===================== 本地函数帧池 =====================
//
// 本地函数调用每次都要新建局部变量表 / 系统状态 / 输出缓冲。热路径上这些对象的
// 生命周期通常只到本次调用结束，故在线程本地缓存少量实例复用；只有确认没有外部
// 引用（强引用 1 且无弱引用，弱引用来自脚本里的 `&变量` 指针）时才回收，逃逸的
// 帧照常随 `Arc` 正常释放。

/// 每类对象最多缓存的数量（覆盖常见嵌套深度）。
const FRAME_POOL_CAP: usize = 8;

struct FramePool {
    vals: Vec<Arc<Val>>,
    sys: Vec<Arc<SysState>>,
    outs: Vec<Arc<SingleValue>>,
}

thread_local! {
    static FRAME_POOL: RefCell<FramePool> = const {
        RefCell::new(FramePool {
            vals: Vec::new(),
            sys: Vec::new(),
            outs: Vec::new(),
        })
    };
}

/// 取一个可复用的空变量表（池为空时新建）。
fn pooled_val() -> Arc<Val> {
    FRAME_POOL
        .with(|c| c.borrow_mut().vals.pop())
        .unwrap_or_else(Val::arc)
}

/// 归还一个未执行的函数帧（JIT 直接求值后调用）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn recycle_val(v: Arc<Val>) {
    if Arc::strong_count(&v) == 1 && Arc::weak_count(&v) == 0 {
        if let Ok(v) = Arc::try_unwrap(v) {
            v.reset_for_reuse();
            FRAME_POOL.with(|c| {
                let mut pool = c.borrow_mut();
                if pool.vals.len() < FRAME_POOL_CAP {
                    pool.vals.push(Arc::new(v));
                }
            });
        }
    }
}

/// 本地函数调用的子执行帧；离开作用域时尝试把三件套放回池中。
struct PooledFrame(Option<ExecCtx>);

impl PooledFrame {
    fn new(
        dic: Arc<crate::model::BuildValue>,
        g: Arc<Val>,
        p: Arc<Val>,
        owner: Option<Arc<str>>,
    ) -> PooledFrame {
        // 函数帧：隐式赋值只落本帧（Python / JS 局部语义）。
        p.set_call_frame(true);
        if p.parent().is_none() {
            p.set_parent(Some(g));
        }
        let (sys, output) = FRAME_POOL.with(|c| {
            let mut pool = c.borrow_mut();
            (
                pool.sys.pop().unwrap_or_else(SysState::new),
                pool.outs.pop().unwrap_or_else(SingleValue::arc),
            )
        });
        PooledFrame(Some(ExecCtx {
            dic,
            val: DicVal { scope: p },
            sys,
            output,
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner,
            caller_p: None,
        }))
    }
}

impl std::ops::Deref for PooledFrame {
    type Target = ExecCtx;
    fn deref(&self) -> &ExecCtx {
        self.0.as_ref().expect("函数帧在析构后不可访问")
    }
}

impl std::ops::DerefMut for PooledFrame {
    fn deref_mut(&mut self) -> &mut ExecCtx {
        self.0.as_mut().expect("函数帧在析构后不可访问")
    }
}

impl Drop for PooledFrame {
    fn drop(&mut self) {
        let Some(ctx) = self.0.take() else {
            return;
        };
        let ExecCtx {
            dic, val, sys, output, ..
        } = ctx;
        let DicVal { scope: p } = val;
        drop(dic);
        FRAME_POOL.with(|c| {
            let mut pool = c.borrow_mut();
            if pool.vals.len() < FRAME_POOL_CAP
                && Arc::strong_count(&p) == 1
                && Arc::weak_count(&p) == 0
            {
                if let Ok(v) = Arc::try_unwrap(p) {
                    v.reset_for_reuse();
                    pool.vals.push(Arc::new(v));
                }
            }
            if pool.sys.len() < FRAME_POOL_CAP
                && Arc::strong_count(&sys) == 1
                && Arc::weak_count(&sys) == 0
            {
                if let Ok(s) = Arc::try_unwrap(sys) {
                    s.reset_for_reuse();
                    pool.sys.push(Arc::new(s));
                }
            }
            if pool.outs.len() < FRAME_POOL_CAP
                && Arc::strong_count(&output) == 1
                && Arc::weak_count(&output) == 0
            {
                if let Ok(o) = Arc::try_unwrap(output) {
                    o.reset_for_reuse();
                    pool.outs.push(Arc::new(o));
                }
            }
        });
    }
}

/// `_继承_` 的静态槽（引擎保留变量，词库构建时已登记，见 `BuildValue::new`）。
fn give_id() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| crate::value::intern("_继承_"))
}

/// 读取调用方帧的 `_继承_`（`a,b` 形式）。
///
/// 常见路径只查静态槽；仅当存在外层帧（库模块作用域）时才回退完整查找。
fn caller_give(p: &Val) -> Option<String> {
    let id = give_id();
    let v = match p.get_slot(id) {
        Some(v) => Some(v),
        None if p.has_parent() => p.get_raw_id(id),
        None => None,
    };
    match v {
        Some(Value::Str(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// 读取函数帧里的位置参数文本（仅用于「实参含空格」的罕见补位路径）。
fn param_text(funcv: &Val, i: usize) -> String {
    let id = crate::runner::param_id(i);
    let v = if id != 0 {
        funcv.get_raw_id(id)
    } else {
        funcv.get_raw(&format!("参数{}", i))
    };
    match v {
        Some(v) => any_to_string(&v),
        None => String::new(),
    }
}

// ---------- 数值工具 ----------

fn to_int64(v: &Value) -> Option<i64> {
    match v {
        Value::Int(n) => Some(*n),
        Value::Float(f) => Some(*f as i64),
        Value::Str(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

fn to_float64(v: &Value) -> Option<f64> {
    match v {
        Value::Float(f) => Some(*f),
        Value::Int(n) => Some(*n as f64),
        Value::Str(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

fn add_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_add(b)
}
fn sub_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_sub(b)
}
fn mul_int64(a: i64, b: i64) -> Option<i64> {
    a.checked_mul(b)
}

fn num_add(a: &Value, b: &Value) -> Option<Value> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        if let Some(s) = add_int64(x, y) {
            return Some(Value::Int(s));
        }
        return Some(Value::Float(x as f64 + y as f64));
    }
    match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x + y)),
        _ => None,
    }
}

fn num_sub(a: &Value, b: &Value) -> Option<Value> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        if let Some(s) = sub_int64(x, y) {
            return Some(Value::Int(s));
        }
        return Some(Value::Float(x as f64 - y as f64));
    }
    match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x - y)),
        _ => None,
    }
}

fn num_mul(a: &Value, b: &Value) -> Option<Value> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        if let Some(s) = mul_int64(x, y) {
            return Some(Value::Int(s));
        }
        return Some(Value::Float(x as f64 * y as f64));
    }
    match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x * y)),
        _ => None,
    }
}

fn num_div(a: &Value, b: &Value) -> Option<Value> {
    match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x / y)),
        _ => None,
    }
}

fn concat_left_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Int(_) | Value::Float(_) => any_to_string(v),
        _ => String::new(),
    }
}

// ---------- BuildFuncStr ----------

pub(crate) struct FuncSeg {
    is_func: bool,
    text: String,
    args: Vec<String>,
    start: usize,
}

fn find_unescaped(s: &str, sub: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut from = start;
    loop {
        let idx = s[from..].find(sub)? + from;
        let mut bs = 0;
        let mut j = idx;
        while j > 0 && bytes[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 0 {
            return Some(idx);
        }
        from = idx + sub.len();
    }
}

/// 在 `$...$` 内部按空格切分，支持转义与引号。
///
/// - 双引号包裹的整段保留空格：`$函数 "含 空格" 普通$` → 两个参数；
/// - `\"` / `\\` / `\$` 转义；引号内的 `\n` 转为换行。
///
/// 按 `char` 推进（而不是字节），中文 / 任意 Unicode 参数与转义都不会切坏字符。
pub fn split_with_escape(s: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut b = String::new();
    let mut in_quote = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('\\') => b.push('\\'),
                Some('$') => b.push('$'),
                Some('"') => b.push('"'),
                Some('n') if in_quote => b.push('\n'),
                Some(other) => {
                    b.push('\\');
                    b.push(other);
                }
                None => b.push('\\'),
            },
            '"' => {
                if in_quote {
                    // 结束引号：后跟空格或到达结尾；否则按普通字符处理。
                    if chars.peek().is_none() || chars.peek() == Some(&' ') {
                        in_quote = false;
                    } else {
                        b.push('"');
                    }
                } else if b.is_empty() && has_closing_quote_chars(chars.clone()) {
                    in_quote = true;
                } else {
                    b.push('"');
                }
            }
            '[' if chars.peek().is_some_and(|c| *c == '$' || is_call_char(*c)) => {
                // `[...]` 嵌套段整体属于当前参数：内部空格不切分。
                b.push('[');
                let mut depth = 1usize;
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            b.push('\\');
                            if let Some(n) = chars.next() {
                                b.push(n);
                            }
                        }
                        '[' => {
                            b.push('[');
                            depth += 1;
                        }
                        ']' => {
                            b.push(']');
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        other => b.push(other),
                    }
                }
            }
            ' ' if !in_quote => {
                if !b.is_empty() {
                    args.push(std::mem::take(&mut b));
                }
            }
            other => b.push(other),
        }
    }
    if !b.is_empty() {
        args.push(b);
    }
    args
}

/// 剩余字符里是否存在「可作为结束引号」的 `"`（其后再无字符或紧跟空格）。
fn has_closing_quote_chars<I: Iterator<Item = char>>(chars: I) -> bool {
    let mut escaped = false;
    let mut it = chars.peekable();
    while let Some(c) = it.next() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if c == '"' && (it.peek().is_none() || it.peek() == Some(&' ')) {
            return true;
        }
    }
    false
}

/// `s[i]` 是否被反斜杠转义（前置连续反斜杠为奇数）。
fn is_escaped_at(s: &str, i: usize) -> bool {
    let b = s.as_bytes();
    let mut n = 0usize;
    let mut j = i;
    while j > 0 && b[j - 1] == b'\\' {
        n += 1;
        j -= 1;
    }
    n % 2 == 1
}

/// `[` 后面首字符是否像函数名（非数字、非空白、非运算符）。
fn is_call_char(c: char) -> bool {
    !c.is_ascii_digit()
        && !c.is_whitespace()
        && !"+-*/%()[]!<>=&|^~?:,;.$\\".contains(c)
}

/// 从 `i`（指向 `[`）起找配对的 `]`，返回其后的字节下标。
///
/// 支持内部再嵌套 `[...]`；`\$` 转义不参与配对。
fn find_bracket_end(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    if i >= b.len() || b[i] != b'[' {
        return None;
    }
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == b'[' {
            depth += 1;
        } else if b[j] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(j + 1);
            }
        }
        j += 1;
    }
    None
}

/// 求值一个 `[...]` 段：先执行内部的 `$...$`，再按 `[...]` 算术求值。
///
/// 例：`[$计算 1+1$+$计算 1+1$]` → `2+2` → `4`；`[$加括号 内层$]` → `[内层]`。
/// 不含 `$` 的方括号不会走到这里（见 [`should_eval_bracket`]）。
fn eval_bracket_expr(ctx: &ExecCtx, inner: &str) -> String {
    let expanded = any_to_string(&runs(ctx, inner));
    let expr = format!("[{}]", expanded);
    let v = any_to_string(&count_text(ctx, &expr));
    if v == expr {
        expanded
    } else {
        v
    }
}

/// 找 `$...$` 段的结束 `$`（跳过内部的 `[...]`）。
fn find_dollar_close(s: &str, start: usize) -> Option<usize> {
    let mut j = start;
    while j < s.len() {
        if s.as_bytes()[j] == b'[' {
            if let Some(end) = find_bracket_end(s, j) {
                j = end;
                continue;
            }
        }
        if s.as_bytes()[j] == b'$' && !is_escaped_at(s, j) {
            return Some(j);
        }
        j += 1;
    }
    None
}

/// 把文本里的 `[...]` 段替换为求值结果（只处理“含 `$` / 安全算术”的段）。
///
/// `$...$` 段整体跳过：其中的 `[...]` 留给函数参数求值处理，
/// 这样 `$未注册 [1+2]$` 的回显、`$函数$` / `%变量%` 的返回值都不会被二次求值。
fn expand_brackets(ctx: &ExecCtx, text: &str) -> String {
    if !text.contains('[') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < text.len() {
        if text.as_bytes()[i] == b'$' && !is_escaped_at(text, i) {
            if let Some(close) = find_dollar_close(text, i + 1) {
                out.push_str(&text[i..=close]);
                i = close + 1;
                continue;
            }
        }
        if text.as_bytes()[i] == b'[' {
            if let Some(end) = find_bracket_end(text, i) {
                let inner = &text[i + 1..end - 1];
                if should_eval_bracket(inner) {
                    out.push_str(&eval_bracket_expr(ctx, inner));
                } else {
                    out.push_str(&text[i..end]);
                }
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 一个 `[...]` 段是否值得求值：内部写了 `$...$`，或是算术表达式。
fn should_eval_bracket(inner: &str) -> bool {
    inner.contains('$') || is_safe_arith(inner)
}

/// `[...]` 内容是否为可求值的算术：
/// - 只含数字、空白、`.`、`+ - * / ^ ( )` 与 `%变量%`；
/// - 至少有一个运算符。
///
/// 单次字符遍历、不分配临时 `Vec<char>`（热路径：每个 `[...]` 都会调用）。
pub(crate) fn is_safe_arith(inner: &str) -> bool {
    let mut has_op = false;
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' || c.is_whitespace() || c == '(' || c == ')' {
            continue;
        }
        if "+*/^-".contains(c) {
            has_op = true;
            continue;
        }
        if c == '%' {
            // `%变量%` 段：跳过到配对的 `%`。
            let mut closed = false;
            for d in chars.by_ref() {
                if d == '%' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return false;
            }
            continue;
        }
        return false;
    }
    has_op
}

/// 把文本切成「普通文本段 + `$...$` 调用段」。
///
/// `[...]` 段不在这里识别：它由 [`expand_brackets`] 在函数参数 / 整行求值时处理。
fn parse_func_segments(s: &str) -> Vec<FuncSeg> {
    if !s.contains('$') {
        return vec![FuncSeg {
            is_func: false,
            text: s.to_string(),
            args: Vec::new(),
            start: 0,
        }];
    }
    let mut segs = Vec::new();
    let mut start = 0usize;
    loop {
        let Some(open) = find_unescaped(s, "$", start) else {
            break;
        };
        // 找结束 `$`：跳过方括号段（`[$...$]` 内部的 `$` 不算外层边界）。
        let mut close = None;
        let mut j = open + 1;
        while j < s.len() {
            if s.as_bytes()[j] == b'[' {
                if let Some(end) = find_bracket_end(s, j) {
                    j = end;
                    continue;
                }
            }
            if s.as_bytes()[j] == b'$' && !is_escaped_at(s, j) {
                close = Some(j);
                break;
            }
            j += 1;
        }
        let Some(close) = close else {
            break;
        };
        if open > start {
            segs.push(FuncSeg {
                is_func: false,
                text: s[start..open].to_string(),
                args: Vec::new(),
                start,
            });
        }
        segs.push(FuncSeg {
            is_func: true,
            text: String::new(),
            args: split_with_escape(&s[open + 1..close]),
            start,
        });
        start = close + 1;
    }
    if start < s.len() {
        segs.push(FuncSeg {
            is_func: false,
            text: s[start..].to_string(),
            args: Vec::new(),
            start,
        });
    }
    segs
}

/// 返回文本中每个 `$...$` 函数段**内层**的字节区间 `(start, end)`（不含两侧 `$`）。
///
/// 与 [`parse_func_segments`] 使用同一套 `find_unescaped` 规则（`\$` 不算分隔符），
/// 供编译期对「函数参数」做常量算术折叠时定位 `$...$` 范围。
/// 出现 `[函数 参数]` 段时直接放弃折叠（返回空），避免把内层端点误当外层。
pub(crate) fn func_spans(s: &str) -> Vec<(usize, usize)> {
    // 含 `[$...$]` 段时放弃折叠（避免把内层端点误当外层）。
    for i in 0..s.len() {
        if s.as_bytes()[i] == b'[' {
            if let Some(end) = find_bracket_end(s, i) {
                if s[i + 1..end - 1].contains('$') {
                    return Vec::new();
                }
            }
        }
    }
    let mut spans = Vec::new();
    let mut start = 0usize;
    loop {
        let Some(open) = find_unescaped(s, "$", start) else {
            break;
        };
        let Some(close) = find_unescaped(s, "$", open + 1) else {
            break;
        };
        spans.push((open + 1, close));
        start = close + 1;
    }
    spans
}

/// `$...$` 分段缓存上限（同模板分段缓存，防动态串撑爆）。
const FUNC_SEG_CACHE_CAP: usize = 4096;

fn func_seg_cache() -> &'static Mutex<HashMap<String, Arc<Vec<FuncSeg>>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Vec<FuncSeg>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 若整段文本恰好是一个 `$...$` 调用，返回其按原有规则切分好的参数（含函数名）。
/// 供编译期把 `$函数$` 行 / `变量:$函数$` 压成直接调用指令。
pub(crate) fn whole_call_args(text: &str) -> Option<Vec<String>> {
    if !text.starts_with('$') || !text.ends_with('$') {
        return None;
    }
    let segs = parse_func_segments(text);
    if segs.len() == 1 && segs[0].is_func {
        Some(segs[0].args.clone())
    } else {
        None
    }
}

/// 为整段调用的每个实参（不含函数名）预计算「单个 `%变量%`」的静态槽 ID。
///
/// 仅接受与模板单变量渲染**等价**的形态：普通变量名（不含 `%` / 转义 / `&` 取址前缀）。
/// `None` 表示运行期仍按原文本插值。
pub(crate) fn call_arg_slots(args: &Args) -> Vec<Option<u32>> {
    args.list
        .iter()
        .skip(1)
        .map(|v| match v {
            Value::Str(s) => s
                .strip_prefix('%')
                .and_then(|x| x.strip_suffix('%'))
                .filter(|inner| {
                    !inner.is_empty()
                        && !inner.starts_with('&')
                        && !inner.contains('\\')
                        && crate::value::is_plain_render_name(inner)
                })
                .map(crate::value::intern),
            _ => None,
        })
        .collect()
}

/// 带缓存的 `$...$` 分段：同一调用文本在循环中反复执行时只切分一次。
fn parse_func_segments_cached(s: &str) -> Arc<Vec<FuncSeg>> {
    if let Some(v) = func_seg_cache().lock().unwrap().get(s) {
        return v.clone();
    }
    let segs = Arc::new(parse_func_segments(s));
    let mut c = func_seg_cache().lock().unwrap();
    if c.len() < FUNC_SEG_CACHE_CAP {
        c.insert(s.to_string(), segs.clone());
    }
    segs
}

pub(crate) fn build_func_str<F1, F2>(s: &str, mut process: F1, mut process2: F2) -> String
where
    F1: FnMut(&[String]) -> (String, bool),
    F2: FnMut(&str) -> (String, bool),
{
    if !s.contains('$') {
        let (out, _) = process2(s);
        return out;
    }
    let segs = parse_func_segments_cached(s);
    let mut result = String::new();
    for (i, seg) in segs.iter().enumerate() {
        if !seg.is_func {
            let (out, stop) = process2(&seg.text);
            if stop {
                if i == segs.len() - 1 {
                    result.push_str(&out);
                } else {
                    let (tail, _) = process2(&s[seg.start..]);
                    result.push_str(&tail);
                }
                return result;
            }
            result.push_str(&out);
            continue;
        }
        let (inn, stop) = process(&seg.args);
        if stop {
            if i == segs.len() - 1 {
                return result;
            }
            let (tail, _) = process2(&s[seg.start..]);
            result.push_str(&tail);
            return result;
        }
        result.push_str(&inn);
    }
    result
}

// ---------- Runs / Funcs ----------

/// 文本里是否完全没有求值段（`%变量%` / `$...$` / `[...]`）。
#[inline]
fn is_plain_text(s: &str) -> bool {
    !s.contains('$') && !s.contains('%') && !s.contains('[')
}

pub fn runs(ctx: &ExecCtx, text: &str) -> Value {
    // 纯静态文本（无插值 / 调用 / 算术段）：直接返回，跳过 `[...]` 扫描、
    // 分段缓存查找与结果字符串的二次拼装。等价性：三种段都不存在时
    // `expand_brackets` 与 `build_func_str` 均原样返回输入。
    if is_plain_text(text) {
        return Value::Str(text.to_string());
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    let res_a: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let res_a2 = res_a.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            // 返回空值的方法（绘制 / 设置类）不产生输出文本。
            Ok(Value::Null) => (String::new(), false),
            Ok(other) => (any_to_string(&other), false),
            Err(e) => (e.message, false),
        },
        |s| match val_text(&ctx.val.scope, Some(&ctx.val.root()), &Value::Str(s.to_string())) {
            Value::Str(st) => (st, false),
            other => {
                *res_a2.borrow_mut() = Some(other);
                (String::new(), true)
            }
        },
    );
    if let Some(a) = res_a.borrow().clone() {
        return a;
    }
    Value::Str(output)
}

pub fn runs_any(ctx: &ExecCtx, text: &str) -> Value {
    if is_plain_text(text) {
        return Value::Str(text.to_string());
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    let res_a: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let res_a1 = res_a.clone();
    let res_a2 = res_a.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Null) => (String::new(), false),
            Ok(Value::Str(s)) => (s, false),
            Ok(other) => {
                *res_a1.borrow_mut() = Some(other);
                (String::new(), true)
            }
            Err(e) => (e.message, false),
        },
        |s| match val_text(&ctx.val.scope, Some(&ctx.val.root()), &Value::Str(s.to_string())) {
            Value::Str(st) => (st, false),
            other => {
                *res_a2.borrow_mut() = Some(other);
                (String::new(), true)
            }
        },
    );
    if let Some(a) = res_a.borrow().clone() {
        return a;
    }
    Value::Str(output)
}

pub fn runs_val(ctx: &ExecCtx, text: &str, set_val: &str, decl: Decl) -> (String, bool) {
    // 纯静态文本：无 `$...$` / `%..%` / `[...]` 时不产生 `put_var` 副作用，
    // 等价于原路径的「逐段原样拼接」。
    if is_plain_text(text) {
        return (text.to_string(), false);
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    let str_no = Rc::new(Cell::new(false));
    let str_no1 = str_no.clone();
    let str_no2 = str_no.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            Ok(other) => {
                // 非字符串结果（如原始字节）直接落表：按声明种类写入（默认 → 最近定义处 / 本帧）。
                put_var(ctx, decl, set_val, other);
                str_no1.set(true);
                (String::new(), false)
            }
            Err(e) => (e.message, false),
        },
        |s| match val_text(&ctx.val.scope, Some(&ctx.val.root()), &Value::Str(s.to_string())) {
            Value::Str(st) => (st, false),
            other => {
                str_no2.set(true);
                put_var(ctx, decl, set_val, other);
                (String::new(), true)
            }
        },
    );
    (output, str_no.get())
}

pub fn run_pure(ctx: &ExecCtx, text: &str) -> String {
    if is_plain_text(text) {
        return text.to_string();
    }
    build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            _ => (String::new(), false),
        },
        |s| (s.to_string(), false),
    )
}

fn handle_func_error(ctx: &ExecCtx, name: &str, err: &str, capture_err: bool) -> String {
    ctx.val.scope.set("报错", Value::Str(err.to_string()));
    if capture_err {
        ctx.set_stop(false);
        return String::new();
    }
    ctx.set_stop(true);
    if err != "stop" {
        if ctx.in_try() {
            return String::new();
        }
        ctx.output.clear();
        // `_词库路径_` 为原始键（由 runner 以 set_raw 写入），须用 get_raw 读取。
        let path = match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        };
        ctx.output
            .add(&format!("[{}]{}(line:{})：{}", path, name, ctx.line(), err));
    }
    String::new()
}

/// 函数调用分发。
pub fn funcs(ctx: &ExecCtx, args: &Args) -> Result<Value> {
    funcs_impl(ctx, args, &[])
}

/// 函数调用分发的内部实现；`slots` 为实参「单个 `%变量%`」的静态槽 ID（可为空）。
fn funcs_impl(ctx: &ExecCtx, args: &Args, slots: &[Option<u32>]) -> Result<Value> {
    if args.list.is_empty() {
        return Ok(Value::Str("$$".to_string()));
    }
    if ctx.stop() {
        return Ok(Value::Str(String::new()));
    }
    if ctx.sys.no_func.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(Value::Str(format!("${}$", args.string_list().join(" "))));
    }

    // 函数名直接借用实参中的字符串，避免每次调用都克隆。
    let raw_name = match args.list.first() {
        Some(Value::Str(s)) => s.as_str(),
        _ => "",
    };
    let (name, capture_err) = match raw_name.strip_prefix('!') {
        Some(stripped) => {
            ctx.val.scope.set("报错", Value::Str(String::new()));
            (stripped, true)
        }
        None => (raw_name, false),
    };

    // 创建类实例（`$!new 类` 同样按 `!` 语义吞掉错误，便于可选注入类）。
    if name == "new" {
        return match new_class_instance(ctx, args) {
            Ok(v) => Ok(v),
            Err(e) => {
                if capture_err {
                    Ok(Value::Str(handle_func_error(ctx, "new", &e.message, true)))
                } else {
                    Err(e)
                }
            }
        };
    }

    // 实例方法调用：`$变量.方法 参数$`；`$自己.方法 参数$` 在**当前实例**上调用
    // （`自己` 是特殊词汇，见 [`crate::model::SELF`]：不查普通变量，直接取当前方法所属实例）。
    if name.len() > 2 && !name.starts_with('.') && !name.starts_with('%') {
        if let Some(dot) = name.find('.') {
            if dot > 0 && dot < name.len() - 1 {
                let var_name = &name[..dot];
                let target = if var_name == crate::model::SELF {
                    // 优先取**脚本不可写**的当前实例，回退旧 `Class` 变量（信任判定仍只看 self_class）。
                    ctx.val.scope.self_class().or_else(|| {
                        ctx.dic
                            .resolve_class_data(&ctx.val.get("Class").unwrap_or(Value::Null))
                    })
                } else {
                    match ctx.val.get(var_name) {
                        Some(Value::Class(class_data)) => Some(class_data),
                        _ => None,
                    }
                };
                if let Some(class_data) = target {
                    let mut method_args = vec![name[dot + 1..].to_string()];
                    method_args.extend(args.string_after_list(1));
                    if let Some(res) = run_class_method(ctx, &class_data, &method_args, capture_err)
                    {
                        return Ok(res);
                    }
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        &name,
                        &format!("面对象不存在方法：{}", method_args[0]),
                        capture_err,
                    )));
                }
            }
        }
    }

    // 类对象调用（`.类名` / `%类名%`，如 `$.Q 方法 参数$`）；`name` 已剥掉 `!`（吞错）前缀。
    // **`自己` 不在此列**：它是特殊词汇（见 [`crate::model::SELF`]），只走上面的 `$自己.方法 参数$`。
    let class_name = name;
    if args.len_ok(&["1.."])
        && class_name.len() > 1
        && (class_name.starts_with('.') || class_name.starts_with('%'))
    {
        let class_type = class_name.chars().next().unwrap();
        let cname = &class_name[1..];
        let is_v = class_type == '%' && !cname.ends_with('%');
        // 旧写法 `$.自己 方法$` / `$%自己 成员$` 已移除：调方法用 `$自己.方法 参数$`，
        // 读写成员用 `%自己.成员%` / `.成员:值`。
        if cname.trim_end_matches('%') == crate::model::SELF {
            return Ok(Value::Str(handle_func_error(
                ctx,
                &name,
                &format!(
                    "`$.{} …$` / `$%{} …$` 写法已移除：调方法用 `${}.方法 参数$`，读写成员用 `%{}.成员%` / `.成员:值`",
                    crate::model::SELF,
                    crate::model::SELF,
                    crate::model::SELF,
                    crate::model::SELF
                ),
                capture_err,
            )));
        }
        let mut class_data = ctx
            .dic
            .resolve_class_data(&Value::Str(cname.to_string()))
            .or_else(|| {
                ctx.val
                    .get(cname)
                    .and_then(|v| ctx.dic.resolve_class_data(&v))
            });
        if class_data.is_none() {
            return Err(crate::error::EngineError::new("非Class"));
        }
        let cd = class_data.take().unwrap();
        if is_v {
            if args.len_ok(&["3"]) {
                let vt = any_to_string(&val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &count::run_count_text(&ctx.val, &Value::Str(args.string(1)), None),
                ));
                let vs = any_to_string(&val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &count::run_count_text(&ctx.val, &Value::Str(args.string(2)), None),
                ));
                cd.local_value.set(&vt, Value::Str(vs));
                return Ok(Value::Str(String::new()));
            }
            if args.len_ok(&["2"]) {
                let vt = any_to_string(&val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &count::run_count_text(&ctx.val, &Value::Str(args.string(1)), None),
                ));
                return Ok(cd.local_value.get(&vt).unwrap_or(Value::Str(String::new())));
            }
            return Ok(Value::Str(String::new()));
        }
        if args.len_ok(&["0"]) {
            return Ok(Value::Str("未知Class方法".to_string()));
        }
        if let Some(res) = run_class_method(ctx, &cd, &args.string_after_list(1), capture_err) {
            return Ok(res);
        }
    } else {
        // 局部函数
        match find_func_owned(&ctx.dic, name, args.len(), ctx.owner.as_deref()) {
            OwnedLookup::Found { entry, name_end } => {
                let fname = &entry.trigger[..name_end];
                let tparts = if name_end + 2 <= entry.trigger.len() {
                    &entry.trigger[name_end + 2..]
                } else {
                    ""
                };
                if funcs::has_func(name) {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        name,
                        &format!("禁止覆盖系统内置函数：{}", name),
                        capture_err,
                    )));
                }
                let funcv = pooled_val();
                // 库函数的模块作用域作为外层帧（不再复制模块变量）。
                // owner 为空时（直接执行库目录内的文件）按文件路径归属到所属库。
                let module_name = entry
                    .owner
                    .as_deref()
                    .map(str::to_string)
                    .or_else(|| entry.source_lib.as_deref().map(str::to_string))
                    .or_else(|| {
                        if crate::runner::path_maybe_lib(&ctx.val.root()) {
                            ctx_lib_name(ctx)
                        } else {
                            None
                        }
                    });
                let module = module_name
                    .as_deref()
                    .map(crate::runner::lib_module);
                if let Some(m) = &module {
                    // 库内词条（含显式引入的子包）以库模块作用域为外层帧：
                    // 读模块级状态、写模块级状态，不继承调用方局部变量。
                    funcv.set_parent(Some(m.clone()));
                } else {
                    let root = ctx.val.root();
                    // 顶层执行帧（含 `继承` 快照 / 注入变量）在函数内可见；
                    // 嵌套调用 / 块级作用域沿用实例根，避免函数看到调用方局部变量。
                    let base = if ctx.val.scope.is_call_frame()
                        || ctx.val.scope.innermost_scope().is_some()
                    {
                        root
                    } else {
                        ctx.val.scope.clone()
                    };
                    funcv.set_parent(Some(base));
                }
                let _inherited = if let Some(give) = caller_give(&ctx.val.scope) {
                    for v in give.split(',') {
                        if let Some(Value::Str(set)) = ctx.val.get(v) {
                            funcv.set(v, Value::Str(set));
                        }
                    }
                    ctx.val.scope.set_raw("_继承_", Value::Str(String::new()));
                    true
                } else {
                    false
                };
                let cap_rule = if entry.param_rule.is_empty() {
                    "0"
                } else {
                    entry.param_rule.as_str()
                };
                // 常见路径：纯函数名 + 无 `[...]` 参数。用「按实参求值一次」替代
                // `run_trigger_eval`（整串求值）再 `apply_positional_args`（逐参重算）。
                let arg_has_bracket = args.list.iter().skip(1).any(|v| match v {
                    Value::Str(s) => s.contains('['),
                    _ => true,
                });
                let fast_call = crate::model::is_plain_trigger(fname)
                    && !fname.contains(['%', '$', '['])
                    && !arg_has_bracket;
                // 函数帧保留变量按正文静态扫描结果注入：函数体不读的变量不写，
                // 避免热路径上无谓的字符串分配与变量表写入。
                let need = entry.var_needs();
                let named_rule = cap_rule.contains('=');
                let need_params = need.params || named_rule;
                let argc = args.len();
                if fast_call {
                    let (t_id, tw_id, p0_id, param0_id) = crate::runner::reserved_call_ids();
                    if need.trigger {
                        funcv.set_id(t_id, Value::Str(fname.to_string()));
                    }
                    if need_params {
                        funcv.set_id(param0_id, Value::Str(fname.to_string()));
                    }
                    // `括号0` 为「函数名 + 已求值实参」以空格连接；仅在函数体读 `括号` 时构造。
                    let mut paren0 = if need.paren0 {
                        let mut s = String::with_capacity(fname.len() + 8);
                        s.push_str(fname);
                        Some(s)
                    } else {
                        None
                    };
                    let mut has_space = false;
                    for (i, arg) in args.list.iter().skip(1).enumerate() {
                        let raw = match arg {
                            Value::Str(s) => s.as_str(),
                            _ => "",
                        };
                        // 整个实参就是 `%变量%` 时直接按槽读取（等价于单变量渲染）。
                        let v = match slots.get(i).copied().flatten() {
                            Some(id) => match ctx.val.get_id(id) {
                                Some(Value::Str(s)) => Value::Str(s),
                                Some(v @ (Value::Int(_) | Value::Float(_))) => {
                                    Value::Str(any_to_string(&v))
                                }
                                Some(v) => v,
                                // 未定义变量与模板渲染一致：保留字面量。
                                None => Value::Str(raw.to_string()),
                            },
                            None => crate::template::val_text_str(
                                &ctx.val.scope,
                                Some(&ctx.val.root()),
                                raw,
                            ),
                        };
                        if let Some(p) = &mut paren0 {
                            p.push(' ');
                            match &v {
                                Value::Str(s) => p.push_str(s),
                                other => p.push_str(&any_to_string(other)),
                            }
                        }
                        if matches!(&v, Value::Str(s) if s.contains(' ')) {
                            has_space = true;
                        }
                        if need_params {
                            let id = crate::runner::param_id(i + 1);
                            if id != 0 {
                                funcv.set_id(id, v);
                            } else {
                                funcv.set(&format!("参数{}", i + 1), v);
                            }
                        }
                    }
                    // 与 `run_trigger_interp` 一致：整串按空格切分后，引号内的空格会在
                    // 实参个数之后留下额外的 `参数k`。只在确实出现空格时补这些位置。
                    if need_params && has_space {
                        let mut joined = String::from(fname);
                        for i in 1..=argc {
                            joined.push(' ');
                            joined.push_str(&param_text(&funcv, i));
                        }
                        for (i, part) in joined.split(' ').enumerate().skip(argc + 1) {
                            let id = crate::runner::param_id(i);
                            if id != 0 {
                                funcv.set_id(id, Value::Str(part.to_string()));
                            } else {
                                funcv.set(&format!("参数{}", i), Value::Str(part.to_string()));
                            }
                        }
                    }
                    if let Some(p) = paren0 {
                        funcv.set_id(p0_id, Value::Str(p));
                    }
                    if need.trigger_word {
                        funcv.set_id(tw_id, Value::Str(args.joined()));
                    }
                    if need_params {
                        if let Some(cap) = crate::inputs::rule_max(cap_rule) {
                            for i in (argc + 1)..=cap {
                                let id = crate::runner::param_id(i);
                                if id != 0 {
                                    funcv.set_id(id, Value::Str(String::new()));
                                } else {
                                    funcv.set(
                                        &format!("参数{}", i),
                                        Value::Str(String::new()),
                                    );
                                }
                            }
                        }
                    }
                    if named_rule {
                        apply_named_params(ctx, cap_rule, &funcv);
                    }
                    // Cranelift JIT：纯数值函数直接以原生代码求值（不创建执行帧）。
                    // 作用域语义已由 `JitFunc` / `put_var_slot` 对齐，库函数 / 继承调用同样可 JIT。
                    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                    if let Some(res) = crate::jit::try_call_func(ctx, &entry, &funcv) {
                        recycle_val(funcv);
                        return Ok(Value::Str(res));
                    }
                } else {
                    let text = args.joined();
                    funcv.set("触发", Value::Str(fname.to_string()));
                    funcv.set("触发词", Value::Str(text.clone()));
                    run_trigger_eval(ctx, &text, fname, &funcv);
                    // 用真实参数边界覆盖按空格切分的结果（引号包裹的参数保留空格）。
                    apply_positional_args(ctx, &args.string_after_list(1), &funcv);
                    // 占位空数据：函数头的参数个数 N；实参不足 N 时，
                    // 补齐 `参数1`..`参数N`（缺位置空串），让函数体能安全读 `%参数N%`。
                    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
                        // 参数0 为函数名，实参为 参数1..；args.list.len() 即已生成的末尾下标+1。
                        for i in args.list.len()..=cap {
                            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                        }
                    }
                    apply_named_params(ctx, cap_rule, &funcv);
                }
                let mut child =
                    PooledFrame::new(ctx.dic.clone(), ctx.val.root().clone(), funcv, entry.owner.clone());
                // 自动引入库的公开函数：记录真正的调用方变量表。库内的执行器快捷函数
                // （`执行词库` / `执行词库文件`）据此把 `继承` / `互通` 落到调用方语境。
                if entry.auto_import {
                    child.caller_p = Some(ctx.val.scope.clone());
                }
                let cached = crate::runner::compiled_instrs_cached(&entry, ctx.dic.fold_env());
                let res = dic_run_instrs_meta(&child, &cached.instrs, cached.skip_line);
                if child.halted() {
                    return Ok(Value::Str(res));
                }
                if child.stop() {
                    if capture_err {
                        ctx.val.scope.set("报错", Value::Str(res.clone()));
                        return Ok(Value::Str(String::new()));
                    }
                    let mut err_msg = child.val.scope.get_str("报错");
                    if err_msg.is_empty() {
                        err_msg = res;
                    }
                    return Ok(Value::Str(handle_func_error(ctx, name, &err_msg, false)));
                }
                if !tparts.is_empty() {
                    for setv in tparts.split(',') {
                        // 显式出参：把子帧里的值按调用方的隐式赋值规则写回。
                        if let Some(v) = child.val.get(setv) {
                            put_var_slot_str(ctx, setv, v);
                        }
                    }
                }
                return Ok(Value::Str(res));
            }
            OwnedLookup::ParamErr(rule) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("参数数量错误(需要{}，实际{})", rule, args.len()),
                    capture_err,
                )));
            }
            OwnedLookup::None => {}
        }
    }

    // 函数框变量调用：`$变量$`（`变量:[函数=参数]` / `变量:函数>` 定义）
    // 沿当前作用域链查找（函数局部 / 库模块 / 实例根）。
    if let Some(Value::Func(f)) = ctx.val.get(name) {
        let tstr = args.string_after(1);
        let arg = if tstr.is_empty() {
            f.default.clone()
        } else {
            tstr
        };
        return Ok(Value::Str(run_func_box(ctx, &f, &arg)));
    }

    // 指针变量调用：`$变量$`（`变量:$指针 词库文件 函数$`）
    if let Some(Value::Ptr(p)) = ctx.val.get(name) {
        return Ok(Value::Str(crate::runner::ptr_run(
            &p,
            &args.string_after(1),
        )));
    }

    // 求值参数
    let mut inputs = Args {
        list: vec![Value::Null; args.len() + 1],
    };
    for (i, line) in args.list.iter().enumerate() {
        // 整个实参就是 `%变量%` 时直接取变量值：标量按文本（与旧行为一致），
        // 非标量（JSON 结构 / 类实例 / 指针 / 字节）原样传递，供 `$JSON解析` / `$临时写`
        // 等能「什么都能储存」。含其他字符 / `[...]` 时仍走文本插值。
        if let Value::Str(s) = line {
            if let Some(name) = s.strip_prefix('%').and_then(|t| t.strip_suffix('%')) {
                if crate::value::is_plain_render_name(name) && !s.contains('[') {
                    inputs.list[i] = match ctx.val.get(name) {
                        Some(Value::Str(v)) => Value::Str(v),
                        Some(v @ (Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Null)) => {
                            Value::Str(any_to_string(&v))
                        }
                        Some(v) => v,
                        // 未定义：保留字面量（与模板渲染一致）。
                        None => Value::Str(s.clone()),
                    };
                    continue;
                }
            }
        }
        // 参数里的 `[...]` 先递归求值，结果整体作为该参数（不再按空格切分）。
        let expanded = match line {
            Value::Str(s) if s.contains('[') => Value::Str(expand_brackets(ctx, s)),
            _ => line.clone(),
        };
        let evaluated = count::run_count_text(&ctx.val, &expanded, None);
        let v = val_text(&ctx.val.scope, Some(&ctx.val.root()), &evaluated);
        inputs.list[i] = v;
    }

    // %函数框% 调用
    let func_name = raw_name;
    if func_name.len() > 2 && func_name.starts_with('%') && func_name.ends_with('%') {
        let tstr = args.string_after(1);
        let fname = &func_name[1..func_name.len() - 1];
        if let Some(Value::Func(f)) = ctx.val.get(fname) {
            let arg = if tstr.is_empty() {
                f.default.clone()
            } else {
                tstr
            };
            return Ok(Value::Str(run_func_box(ctx, &f, &arg)));
        }
        // 指针变量调用：`$%变量% 参数$`
        if let Some(Value::Ptr(p)) = ctx.val.get(fname) {
            return Ok(Value::Str(crate::runner::ptr_run(&p, &tstr)));
        }
    }

    // 沙箱执行模式：按当前执行词库的沙箱黑白名单拦截（默认黑名单为内置高危名单），
    // 按执行上下文隔离。`$插件变量 <键> …$` 额外按键判定（键可等价于被禁的全局函数）。
    if ctx.dic.sandbox {
        let blocked =
            crate::sandbox::is_blocked_with(&ctx.dic.sandbox_funcs, &ctx.dic.sandbox_allow, name)
                || (name == "插件变量"
                    && crate::sandbox::is_blocked_with(
                        &ctx.dic.sandbox_funcs,
                        &ctx.dic.sandbox_allow,
                        &inputs.string(1),
                    ));
        if blocked {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &format!("沙箱模式下禁止调用函数：{}", name),
                capture_err,
            )));
        }
    }

    // 自定义原生函数
    if let Some(f) = ctx.dic.my_func.get(name).cloned() {
        let mut di = DicInputs::new(ctx.dic.clone(), ctx.val.clone(), inputs, ctx.output.clone());
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        match f(&mut di) {
            Ok(res) => return Ok(res),
            Err(e) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &e.message,
                    capture_err,
                )))
            }
        }
    }

    // 内置函数
    if let Some(def) = funcs::get_func(name) {
        // 沙箱守卫：文件访问 / 出网前按全局沙箱黑白名单校验（未启用时直接放行）。
        if let Err(e) = crate::sandbox::guard_call(name, &inputs) {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &e.message,
                capture_err,
            )));
        }
        // 新机制：`l` 为「最多参数个数」；仅超出上限时报参数数量错误，
        // 不足上限不再拦截（参数内容是否合法由函数内部判断）。
        if !def.unlimited && inputs.len() > def.l as usize {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &format!("参数数量错误(需要{}，实际{})", def.l, inputs.len()),
                capture_err,
            )));
        }
        let mut di = DicInputs::new(ctx.dic.clone(), ctx.val.clone(), inputs, ctx.output.clone());
        di.raw = Some(args.clone());
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        match (def.func)(&mut di) {
            Ok(res) => return Ok(res),
            Err(e) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &e.message,
                    capture_err,
                )))
            }
        }
    }

    Ok(Value::Str(format!("${}$", args.string_list().join(" "))))
}

fn new_class_instance(ctx: &ExecCtx, args: &Args) -> Result<Value> {
    let class_name = args.string(1);
    if class_name.is_empty() {
        return Err(crate::error::EngineError::new("new 参数错误：$new 类名$"));
    }
    let Some(class_data) = ctx.dic.class.get(&class_name).cloned() else {
        return Err(crate::error::EngineError::new(format!(
            "非Class：{}",
            class_name
        )));
    };
    let new_val = Val::arc();
    // 实例所属类名（引擎内部字段，脚本不可写）。
    new_val.set_class_name(Some(class_name.clone()));
    // 1) 类级变量（静态）快照 → 实例成员。
    new_val.new_obj(class_data.local_value.get_all());
    // 2) 实例成员默认值（含继承链：父类在前、子类覆盖）。
    let mut priv_members: Vec<String> = Vec::new();
    for (mname, body, private) in crate::model::class_member_defaults(&ctx.dic.class, &class_name) {
        if private {
            priv_members.push(mname.clone());
        }
        let v = val_text(&new_val, Some(&ctx.val.root()), &Value::Str(body));
        new_val.set(&mname, v);
    }
    // 私有成员名单（引擎内部字段，供模板层做外部访问拦截；不进 get_all、脚本不可读写）。
    new_val.set_private_members(priv_members);
    let instance = Arc::new(ClassInstance {
        local_value: new_val,
        dic_funcs: class_data.dic_funcs.clone(),
        fn_map: class_data.fn_map.clone(),
    });
    // 3) 构造函数 `[函数:类名]new`（沿继承链查找），支持参数 `%参数1%..`。
    let extra: Vec<String> = args.string_after_list(2);
    if let Some((entry, _private)) = ctx.dic.resolve_class_method(&class_name, "new") {
        let msg = if extra.is_empty() {
            "new".to_string()
        } else {
            format!("new {}", extra.join(" "))
        };
        let funcv = Val::arc();
        funcv.set_call_frame(true);
        // 库类的构造函数同样以模块作用域为外层帧（owner 为空时按定义文件 → 执行文件归属）。
        let module_name = entry
            .owner
            .as_deref()
            .map(str::to_string)
            .or_else(|| entry.source_lib.as_deref().map(str::to_string))
            .or_else(|| ctx_lib_name(ctx));
        wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
        funcv.set("Class", Value::Class(instance.clone()));
        funcv.set_self_class(Some(instance.clone()));
        run_trigger_eval(ctx, &msg, "new", &funcv);
        apply_positional_args(ctx, &extra, &funcv);
        // 与普通函数一致：实参不足规则上限时补齐 `参数1`..`参数N` 空串占位。
        let cap_rule = if entry.param_rule.is_empty() {
            "0"
        } else {
            entry.param_rule.as_str()
        };
        if let Some(cap) = crate::inputs::rule_max(cap_rule) {
            // 已提供 extra.len() 个实参（占用 `参数1`..`参数N`），缺失位置从 N+1 起补空串。
            for i in (extra.len() + 1)..=cap {
                funcv.set(&format!("参数{}", i), Value::Str(String::new()));
            }
        }
        apply_named_params(ctx, cap_rule, &funcv);
        let child = ctx.child_owned(funcv, false, entry.owner.clone());
        let out = dic_run_instrs(&child, &entry.compiled_instrs(ctx.dic.fold_env()));
        ctx.output.add(&out);
    } else if let Some(f) = instance.fn_map.get("new").cloned() {
        // 注入原生类的构造函数：`$new 类名 参数…$` 直接调用其 `new` 方法。
        let mut list = vec![Value::Str("new".to_string())];
        for a in extra.iter() {
            list.push(val_text(
                &ctx.val.scope,
                Some(&ctx.val.root()),
                &count::run_count_text(&ctx.val, &Value::Str(a.clone()), None),
            ));
        }
        let inputs = Args { list };
        let funcv = Val::arc();
        funcv.set("触发", Value::Str("new".to_string()));
        funcv.set(
            "触发词",
            Value::Str(if extra.is_empty() {
                "new".to_string()
            } else {
                format!("new {}", extra.join(" "))
            }),
        );
        funcv.set("Class", Value::Class(instance.clone()));
        funcv.set_self_class(Some(instance.clone()));
        let child = ctx.child(funcv, false);
        let mut di = DicInputs::new(
            ctx.dic.clone(),
            child.val.clone(),
            inputs,
            ctx.output.clone(),
        );
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        f(&mut di)?;
    }
    Ok(Value::Class(instance))
}

fn run_class_method(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    // 内置回调
    if method_args[0] == "回调" {
        let trigger = method_args[1..].join(" ");
        let m = run_for(
            class_data
                .dic_funcs
                .get("内部")
                .map(|v| v.as_slice())
                .unwrap_or(&[]),
            &trigger,
            0,
        );
        let m_idx = match &m {
            Some((_, _, i)) => Some(*i),
            None => None,
        };
        let (text, tstr) = match m {
            Some((t, tt, _)) => (t, tt),
            None => (Vec::new(), String::new()),
        };
        // 进入该类 `[内部]` 词条正文：owner 取该词条的库归属（无则继承调用方）。
        let cb_entry = m_idx.and_then(|i| class_data.dic_funcs.get("内部").and_then(|v| v.get(i)));
        let cb_owner = cb_entry
            .and_then(|e| e.owner.clone())
            .or_else(|| ctx.owner.clone());
        let funcv = Val::arc();
        funcv.set_call_frame(true);
        // 库类方法的模块作用域作为外层帧（owner 为空时按定义文件 → 执行文件归属）。
        let module_name = cb_owner
            .as_deref()
            .map(str::to_string)
            .or_else(|| cb_entry.and_then(|e| e.source_lib.as_deref()).map(str::to_string))
            .or_else(|| ctx_lib_name(ctx));
        wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
        funcv.set("触发", Value::Str(tstr.clone()));
        funcv.set("触发词", Value::Str(trigger.clone()));
        funcv.set("Class", Value::Class(class_data.clone()));
        funcv.set_self_class(Some(class_data.clone()));
        run_trigger_eval(ctx, &method_args.join(" "), &tstr, &funcv);
        let child = ctx.child_owned(funcv, false, cb_owner);
        let res = dic_run_line(&child, &text, &[]);
        if capture_err && child.stop() {
            ctx.val.scope.set("报错", Value::Str(res.clone()));
            return Some(Value::Str(String::new()));
        }
        return Some(Value::Str(res));
    }
    // 自定义原生方法
    if let Some(f) = class_data.fn_map.get(&method_args[0]).cloned() {
        let mut list = vec![Value::Str(method_args[0].clone())];
        for a in &method_args[1..] {
            list.push(val_text(
                &ctx.val.scope,
                Some(&ctx.val.root()),
                &count::run_count_text(&ctx.val, &Value::Str(a.clone()), None),
            ));
        }
        let inputs = Args { list };
        let funcv = Val::arc();
        funcv.set("触发", Value::Str(method_args[0].clone()));
        funcv.set("触发词", Value::Str(method_args.join(" ")));
        funcv.set("Class", Value::Class(class_data.clone()));
        funcv.set_self_class(Some(class_data.clone()));
        let child = ctx.child(funcv, false);
        let mut di = DicInputs::new(
            ctx.dic.clone(),
            child.val.clone(),
            inputs,
            ctx.output.clone(),
        );
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        return match f(&mut di) {
            Ok(res) => Some(res),
            Err(e) => Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &e.message,
                capture_err,
            ))),
        };
    }
    // 类内词条函数（沿继承链查找：本类优先，回退父类）
    let t_str = method_args.join(" ");
    let found = crate::model::class_name_of(&ctx.dic.class, class_data)
        .and_then(|cn| ctx.dic.resolve_class_method(&cn, &method_args[0]));
    match found {
        Some((entry, private)) => {
            // 私有方法：仅同类实例内部（`自己`/同一实例）可调用。
            if private && !class_method_is_internal(ctx, class_data) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    &method_args[0],
                    "私有方法不可外部调用",
                    capture_err,
                )));
            }
            let cap_rule = if entry.param_rule.is_empty() {
                "0"
            } else {
                entry.param_rule.as_str()
            };
            if let Some(cap) = crate::inputs::rule_max(cap_rule) {
                if method_args.len() - 1 > cap {
                    return Some(Value::Str(handle_func_error(
                        ctx,
                        &method_args[0],
                        &format!(
                            "参数数量错误(需要{}，实际{})",
                            cap_rule,
                            method_args.len() - 1
                        ),
                        capture_err,
                    )));
                }
            }
            let funcv = Val::arc();
            funcv.set_call_frame(true);
            // 库类方法的模块作用域作为外层帧（owner 为空时按定义文件 → 执行文件归属）。
            let module_name = entry
                .owner
                .as_deref()
                .map(str::to_string)
                .or_else(|| entry.source_lib.as_deref().map(str::to_string))
                .or_else(|| ctx_lib_name(ctx));
            wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
            funcv.set("触发", Value::Str(method_args[0].clone()));
            funcv.set("触发词", Value::Str(t_str.clone()));
            funcv.set("Class", Value::Class(class_data.clone()));
            funcv.set_self_class(Some(class_data.clone()));
            run_trigger_eval(ctx, &t_str, &method_args[0], &funcv);
            apply_positional_args(ctx, &method_args[1..], &funcv);
            // 与全局函数一致：实参不足规则上限时补齐 `参数1`..`参数N` 空串占位。
            if let Some(cap) = crate::inputs::rule_max(cap_rule) {
                for i in method_args.len()..=cap {
                    funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                }
            }
            apply_named_params(ctx, cap_rule, &funcv);
            let child = ctx.child_owned(funcv, false, entry.owner.clone());
            let res = dic_run_instrs(&child, &entry.compiled_instrs(ctx.dic.fold_env()));
            if capture_err && child.stop() {
                ctx.val.scope.set("报错", Value::Str(res.clone()));
                return Some(Value::Str(String::new()));
            }
            Some(Value::Str(res))
        }
        None => None,
    }
}

/// 连接库类方法 / 构造函数的作用域链：`方法帧 → 调用方作用域 → … → 库模块`。
///
/// 方法需要读取调用方的**注入变量 / `继承` 快照**（如用户词库里的 `%群号%`、`%QQ%`），
/// 同时库模块级状态（`状态表` 等）仍可经实例根回溯访问。
fn wire_lib_method_frame(ctx: &ExecCtx, funcv: &Arc<Val>, module_name: Option<&str>) {
    let mut assign_target = ctx.val.root();
    if let Some(owner) = module_name {
        let m = crate::runner::lib_module(owner);
        let root = ctx.val.root();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m.clone()));
        }
        assign_target = m;
    }
    // 读：沿调用方作用域回溯（注入变量 / `继承` 快照）。
    funcv.set_parent(Some(ctx.val.scope.clone()));
    // 写：落到库模块（未声明的名字仍按函数局部处理），不误改调用方变量。
    funcv.set_assign_parent(Some(assign_target));
}

/// 当前调用点是否位于该类实例内部（`自己` 即目标实例），用于私有方法/成员判定。
/// 依据**脚本不可写**的 `self_class`，避免脚本伪造 `Class` 变量越权访问私有成员/方法。
fn class_method_is_internal(ctx: &ExecCtx, class_data: &Arc<ClassInstance>) -> bool {
    matches!(ctx.val.scope.self_class(), Some(c) if Arc::ptr_eq(&c, class_data))
}

// ---------- 条件与表达式求值 ----------

/// 带错误上报的 `[算术]` 求值。
pub fn count_text(ctx: &ExecCtx, text: &str) -> Value {
    let reporter = |err: &str, raw: &str| {
        ctx.output.clear();
        // `_词库路径_` 为原始键（由 runner 以 set_raw 写入），须用 get_raw 读取。
        let path = match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        };
        ctx.output.add(&format!(
            "[{}]算术错误(line:{})：{}（表达式：{}）",
            path,
            ctx.line(),
            err,
            raw
        ));
        ctx.set_stop(true);
    };
    count::run_count_text(&ctx.val, &Value::Str(text.to_string()), Some(&reporter))
}

/// 求值表达式为字符串。
pub fn resolve_expr(ctx: &ExecCtx, expr: &str) -> String {
    let c = count_text(ctx, expr);
    any_to_string(&runs(ctx, &any_to_string(&c)))
}

/// 条件操作数是否为「纯 `%变量%`」形式（普通变量名），返回变量名。
fn pure_var_operand(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() > 2 && b[0] == b'%' && b[b.len() - 1] == b'%' {
        let inner = &s[1..s.len() - 1];
        if !inner.contains('%') {
            return Some(inner);
        }
    }
    None
}

/// 条件求值。条件解析结果进程级缓存，操作数走槽/直读快路径。
pub fn pd(ctx: &ExecCtx, cond: &str) -> bool {
    let resolve = |operand: &str| -> String {
        // 纯 %变量%：按槽优先直读（未命中回退通用路径，语义不变）。
        if let Some(name) = pure_var_operand(operand) {
            if let Some(v) = ctx.val.get(name) {
                return any_to_string(&v);
            }
        } else if !operand.contains('%') && !operand.contains('$') && !operand.contains('[') {
            // 纯字面量：无需 count_text/runs 解析。
            return operand.to_string();
        }
        let c = count_text(ctx, operand);
        any_to_string(&runs(ctx, &any_to_string(&c)))
    };
    match crate::cond::parse_cached(cond) {
        Ok(parsed) => crate::cond::eval_parsed(&parsed, &resolve),
        Err(e) => {
            ctx.output.add(&e);
            ctx.set_stop(true);
            false
        }
    }
}

// ---------- 赋值 ==========

fn parse_ternary(value: &str) -> Option<(&str, &str, &str)> {
    let q = value.find('?')?;
    if q == 0 {
        return None;
    }
    let bytes = value.as_bytes();
    if q + 1 < value.len() && bytes[q + 1] == b':' {
        return None;
    }
    let rest = &value[q + 1..];
    let c = rest.find(':')?;
    Some((&value[..q], &rest[..c], &rest[c + 1..]))
}

/// 解析指针写入目标：`*p` / `**p` → `(目标变量表, 目标键)`。
fn deref_slot(ctx: &ExecCtx, key: &str) -> Option<(std::sync::Arc<crate::value::Val>, String)> {
    let rest = key.strip_prefix('*')?;
    match ctx.val.get(rest)? {
        Value::Ptr(p) => match &*p {
            crate::value::PtrRef::Var { val, name } => {
                val.upgrade().map(|v| (v, name.clone()))
            }
            crate::value::PtrRef::Func { .. } => None,
        },
        _ => None,
    }
}

/// 若整段文本是 `%&变量%`，返回指向该变量的指针；否则 `None`。
fn addr_of_text(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let name = text
        .trim()
        .strip_prefix("%&")?
        .strip_suffix('%')?
        .trim()
        .to_string();
    if name.is_empty() || crate::util::scan_key_prefix(&name) != name.len() {
        return None;
    }
    Some(var_pointer(ctx, &name))
}

/// 当前执行所属库的模块作用域（不存在返回 `None`）。
///
/// 优先用词条自身的库归属 `owner`，其次按词库路径识别（直接执行库目录内词库）。
fn current_module(ctx: &ExecCtx) -> Option<Arc<Val>> {
    let name = ctx.owner.as_deref().map(str::to_string).or_else(|| {
        // `_词库路径_` 为原始键（由 runner 以 set_raw 写入），须用 get_raw 读取。
        match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(p)) => crate::runner::lib_name_of_path(&p),
            _ => None,
        }
    })?;
    crate::runner::lib_module_get(&name)
}

/// 取变量地址：`&a` → 变量指针。
///
/// 优先级：库模块变量（进程级模块作用域）→ 当前帧链（含块级作用域）→ 实例根 →
/// 未定义时指向当前帧（写入时在当前帧创建）。
fn var_pointer(ctx: &ExecCtx, name: &str) -> Value {
    // 模块变量直接绑定进程级模块作用域，避免指向随调用结束释放的临时帧。
    let slot = current_module(ctx)
        .filter(|m| m.has(name))
        .unwrap_or_else(|| {
            if let Some(scope) = ctx.val.scope.scope_owning(name) {
                return scope;
            }
            if ctx.val.scope.get_raw_inner(name).is_some() {
                ctx.val.scope.clone()
            } else if ctx.val.root().get_raw_inner(name).is_some() {
                ctx.val.root().clone()
            } else {
                ctx.val.scope.clone()
            }
        });
    Value::Ptr(std::sync::Arc::new(crate::value::PtrRef::Var {
        val: std::sync::Arc::downgrade(&slot),
        name: name.to_string(),
    }))
}

/// 指针解引用失败：非致命告警（追加一行诊断到输出，不终止执行）。
fn warn_deref_failed(ctx: &ExecCtx, key: &str) {
    let path = match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    };
    ctx.output.add(&format!(
        "[{}]指针错误(line:{})：无法解引用 `{}`（指针未定义、指向函数，或目标帧已释放）\n",
        path,
        ctx.line(),
        key
    ));
}

/// 执行 `*p:值` 指针写入：成功则改写目标，失败则告警且不写入
/// （避免把 `*p` 当普通变量名创建出字面键）。
fn put_ptr_var(ctx: &ExecCtx, key: &str, val: Value) {
    match deref_slot(ctx, key) {
        Some((slot, name)) => {
            slot.set(&name, val);
        }
        None => warn_deref_failed(ctx, key),
    }
}

/// 词库顶层声明 `let` / `const` / `var` 的落点：实例根帧
/// （库初始化期间作用域直接切到模块，因此自然写模块）。
/// 函数帧写本帧，块内写块级作用域。
fn decl_frame(ctx: &ExecCtx) -> Arc<Val> {
    if ctx.val.scope.innermost_scope().is_none() && !ctx.val.scope.is_call_frame() {
        ctx.val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root())
    } else {
        ctx.val.scope.clone()
    }
}

/// 隐式赋值（按静态槽）：最近定义处优先；未定义时按作用域新建。
///
/// - 函数 / 闭包调用帧：写本帧（函数作用域）；
/// - 词库顶层 / 库内函数：写最近的库模块（无模块时写实例根）。
pub(crate) fn put_var_slot(ctx: &ExecCtx, id: u32, val: Value) {
    let p = &ctx.val.scope;
    if p.try_assign_id(id, &val) {
        return;
    }
    if p.is_call_frame() {
        p.set_base_id(id, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set_id(id, val);
    }
}

/// 隐式赋值（按名字）：语义同 [`put_var_slot`]。
pub(crate) fn put_var_slot_str(ctx: &ExecCtx, key: &str, val: Value) {
    let p = &ctx.val.scope;
    if p.try_assign(key, &val) {
        return;
    }
    if p.is_call_frame() {
        p.set_base_local(key, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set(key, val);
    }
}

/// 按声明种类把值写入对应作用域：
/// - 隐式声明（[`Decl::None`]，`a:值`）：最近定义处优先；未定义时函数帧写本帧，
///   词库顶层写实例根帧（库初始化期间根即模块作用域，见 [`put_var_slot`]）；
/// - [`Decl::Var`] → 当前函数帧（函数作用域，函数返回即消失）；词库顶层为实例根 / 模块；
/// - [`Decl::Let`] / [`Decl::Const`] → 当前作用域（块内为块级作用域，函数内为本帧，
///   词库顶层为模块 / 实例根）；`const` 额外锁定，后续同名赋值被忽略。
fn put_var(ctx: &ExecCtx, decl: Decl, key: &str, val: Value) {
    // Go 风格指针写入：`*p:值` / `**p:值` 直接改写目标变量。
    if key.starts_with('*') {
        put_ptr_var(ctx, key, val);
        return;
    }
    match decl {
        Decl::Let => {
            decl_frame(ctx).set_local(key, val);
        }
        Decl::Const => {
            let f = decl_frame(ctx);
            f.set_local(key, val);
            f.set_lock(key, true);
        }
        Decl::Var => {
            // `var` 是函数作用域声明：不沿链写入，直接落在当前函数帧（块内也落函数帧）。
            if ctx.val.scope.is_call_frame() {
                ctx.val.scope.set_base_local(key, val);
            } else {
                decl_frame(ctx).set_local(key, val);
            }
        }
        Decl::None => put_var_slot_str(ctx, key, val),
    }
}

pub fn run_val_set(ctx: &ExecCtx, prefix: &str, value: &str, decl: Decl) {
    let value = unescape_text(value);
    // Go 风格取址：`p:%&a%` → 指向变量 a 的指针。
    if let Some(v) = addr_of_text(ctx, &value) {
        put_var(ctx, decl, prefix, v);
        return;
    }
    // 指针原样复制：`q:%p%`（整值引用时保留指针本身，不转成 `[指针]` 文本）。
    if let Some(name) = value
        .trim()
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
    {
        if !name.is_empty() && !name.contains('%') {
            if let Some(v @ Value::Ptr(_)) = ctx.val.get(name) {
                put_var(ctx, decl, prefix, v);
                return;
            }
        }
    }
    if let Some((cond, tv, fv)) = parse_ternary(&value) {
        let ok = pd(ctx, cond);
        let branch = if ok { tv } else { fv };
        let (rt, stop) = runs_val(ctx, branch, prefix, decl);
        if !stop {
            put_var(ctx, decl, prefix, Value::Str(rt));
        }
        return;
    }

    // `?:` 回退链：取第一个非空值。JSON 路径统一走变量快捷 `%变量.键%`（旧版同）。
    for get_if_key in value.split("?:") {
        let (rt, stop) = runs_val(ctx, get_if_key, prefix, decl);
        if stop {
            break;
        }
        let empty = matches!(
            rt.as_str(),
            "" | "null" | "NULL" | "Null" | "false" | "False" | "FALSE"
        );
        put_var(ctx, decl, prefix, Value::Str(rt));
        if !empty {
            break;
        }
    }
}

fn run_num_operand(ctx: &ExecCtx, vs: &str) -> Value {
    if vs.len() > 2 && vs.starts_with('%') && vs.ends_with('%') {
        let name = &vs[1..vs.len() - 1];
        if !name.contains('%') {
            if let Some(v) = ctx.val.get(name) {
                return v;
            }
        }
    }
    let c = count_text(ctx, vs);
    runs(ctx, &any_to_string(&c))
}

/// 读变量（按名，走词法作用域链）。
fn load_var(ctx: &ExecCtx, name: &str) -> Option<Value> {
    ctx.val.get(name)
}

fn run_simple_assign(ctx: &ExecCtx, v_type: i8, prefix: &str, suffix: &str, decl: Decl) -> bool {
    match v_type {
        1 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            if let Some(res) = num_sub(&left, &right) {
                put_var(ctx, decl, prefix, res);
            }
        }
        2 => {
            let right = run_num_operand(ctx, suffix);
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            // JSON 文本 / 原样 JSON 框（真实 List / Map）都按「追加元素」处理；
            // 真实结构先转成 JSON 文本再追加，避免落到字符串拼接把结构清空。
            let json_text = match &left {
                Value::Str(s) => Some(s.clone()),
                Value::List(_) | Value::Map(_) => Some(any_to_string(&left)),
                _ => None,
            };
            if let Some(s) = json_text {
                if let Some(j) = is_json_result(&s) {
                    let add = any_to_string(&right);
                    match j {
                        Value::List(l) => {
                            let mut list = (*l).clone();
                            list.push(Value::Str(add));
                            if let Ok(js) = serde_json::to_string(&crate::util::value_to_json(
                                &Value::list(list),
                            )) {
                                put_var(ctx, decl, prefix, Value::Str(js));
                                return true;
                            }
                        }
                        Value::Map(m) => {
                            let mut mm = (*m).clone();
                            mm.insert(mm.len().to_string(), Value::Str(add));
                            if let Ok(js) =
                                serde_json::to_string(&crate::util::value_to_json(&Value::map(mm)))
                            {
                                put_var(ctx, decl, prefix, Value::Str(js));
                                return true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(res) = num_add(&left, &right) {
                put_var(ctx, decl, prefix, res);
            } else {
                // 字符串累加：移动复用左值（String 直接 push_str），省去一次整串拷贝。
                let mut buf = match left {
                    Value::Str(s) => s,
                    other => concat_left_str(&other),
                };
                buf.push_str(&any_to_string(&right));
                put_var(ctx, decl, prefix, Value::Str(buf));
            }
        }
        7 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            if let Some(res) = num_mul(&left, &right) {
                put_var(ctx, decl, prefix, res);
            } else if let Some(n) = to_float64(&right) {
                if n >= 0.0 {
                    put_var(
                        ctx,
                        decl,
                        prefix,
                        Value::Str(concat_left_str(&left).repeat(n as usize)),
                    );
                }
            }
        }
        8 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            if let Some(res) = num_div(&left, &right) {
                put_var(ctx, decl, prefix, res);
            }
        }
        3 => {
            let v = runs(ctx, suffix);
            put_var(ctx, decl, prefix, v);
        }
        4 => {
            let v = val_text(
                &ctx.val.scope,
                Some(&ctx.val.root()),
                &Value::Str(suffix.to_string()),
            );
            put_var(ctx, decl, prefix, v);
        }
        5 => {
            put_var(ctx, decl, prefix, Value::Str(suffix.to_string()));
        }
        _ => return false,
    }
    true
}

// ---------- JSON 辅助 ----------

pub fn json_set_value(data: Value, keys: &[String], dvalue: &str, str_: bool) -> Value {
    json_set_value_any(data, keys, &Value::Str(dvalue.to_string()), str_)
}

/// 同 [`json_set_value`]，但值可以是真实结构（原样 JSON 框 / 类实例等）：
/// 非字符串值按原值写入，字符串仍按 `str_` 决定是否解析为 JSON。
pub fn json_set_value_any(data: Value, keys: &[String], dvalue: &Value, str_: bool) -> Value {
    if keys.is_empty() {
        return data;
    }
    let leaf = || -> Value {
        if str_ {
            return Value::Str(crate::util::any_to_string(dvalue));
        }
        match dvalue {
            Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
                Ok(j) => crate::util::json_to_value(&j),
                Err(_) => Value::Str(s.clone()),
            },
            other => other.clone(),
        }
    };
    match &data {
        Value::Map(m) => {
            let mut mm = (**m).clone();
            let key = &keys[0];
            if keys.len() == 1 {
                mm.insert(key.clone(), leaf());
            } else {
                let child = mm.get(key).cloned().unwrap_or(Value::Null);
                let child = if child.is_null() {
                    if keys[1].parse::<i64>().is_ok() {
                        Value::list(Vec::new())
                    } else {
                        Value::map_empty()
                    }
                } else {
                    child
                };
                mm.insert(key.clone(), json_set_value_any(child, &keys[1..], dvalue, str_));
            }
            Value::map(mm)
        }
        Value::List(l) => {
            if let Ok(idx) = keys[0].parse::<usize>() {
                let mut list = (**l).clone();
                while idx >= list.len() {
                    list.push(Value::Null);
                }
                if keys.len() == 1 {
                    list[idx] = leaf();
                } else {
                    let child = list[idx].clone();
                    let child = if child.is_null() {
                        if keys[1].parse::<i64>().is_ok() {
                            Value::list(Vec::new())
                        } else {
                            Value::map_empty()
                        }
                    } else {
                        child
                    };
                    list[idx] = json_set_value_any(child, &keys[1..], dvalue, str_);
                }
                return Value::list(list);
            }
            data.clone()
        }
        _ => data.clone(),
    }
}

/// 原样 JSON 框：解析成**真实结构**（Map / List / Int / …），占位符按变量值填入。
///
/// 占位写法（自动识别带引号 / 不带引号）：
/// - `"键": %变量%`（不带引号）：整个值按变量类型填入——整数 → 数字、
///   JSON 文本 → 结构、类实例 / 指针 / 字节 → 原对象；
/// - `"键": "%变量%"` 或 `"s%变量%"`（带引号）：专门按字符串注入，变量是数组 / 对象 / 数字也只取文本。
///
/// 解析失败返回 `None`（调用方回退为 `error` 文本）。
pub fn new_json_value(ctx: &ExecCtx, json_str: &str) -> Option<Value> {
    let mut injected: Vec<Value> = Vec::new();
    let prepared = substitute_bare_placeholders(json_str, &ctx.val, &mut injected);
    let parsed: serde_json::Value = serde_json::from_str(&prepared).ok()?;
    Some(apply_json_placeholders(
        crate::util::json_to_value(&parsed),
        &ctx.val,
        &injected,
    ))
}

/// 内部哨兵串：字符串外的 `%变量%` 先换成它在 `injected` 里的下标（保持 JSON 合法）。
fn json_sentinel(idx: usize) -> String {
    format!("__NEBULA_NV_{}__", idx)
}

/// 占位变量名：非空，且不含空白 / JSON 结构字符。
fn valid_placeholder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(|c| {
            c.is_whitespace() || matches!(c, '%' | '"' | '{' | '}' | '[' | ']' | ',' | ':')
        })
}

/// 扫描 JSON 文本，把**字符串外**的 `%变量%` 换成哨兵串，变量值另存进 `injected`；
/// 解析后再回填，从而能保留类实例 / 指针等非 JSON 值。
fn substitute_bare_placeholders(text: &str, val: &DicVal, injected: &mut Vec<Value>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '%' {
            if let Some(off) = chars[i + 1..].iter().position(|&x| x == '%') {
                let name: String = chars[i + 1..i + 1 + off].iter().collect();
                if valid_placeholder_name(&name) {
                    injected.push(json_placeholder_value(val, &name));
                    out.push('"');
                    out.push_str(&json_sentinel(injected.len() - 1));
                    out.push('"');
                    i += off + 2;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 变量 → 占位值：整数 / JSON 文本自动展开，其余类型原样保留。
fn json_placeholder_value(val: &DicVal, name: &str) -> Value {
    match val.get(name) {
        Some(Value::Str(s)) => {
            if let Ok(n) = s.trim().parse::<i64>() {
                return Value::Int(n);
            }
            if let Some(j) = is_json_result(&s) {
                return j;
            }
            Value::Str(s)
        }
        Some(v) => v,
        // 未定义：保留字面量（与旧行为一致）。
        None => Value::Str(format!("%{}%", name)),
    }
}

/// 解析后回填哨兵（不带引号的类型注入）与字符串内 `"%变量%"` / `"s%变量%"`（字符串注入）。
fn apply_json_placeholders(v: Value, val: &DicVal, injected: &[Value]) -> Value {
    match v {
        Value::Str(s) => {
            if let Some(idx) = s
                .strip_prefix("__NEBULA_NV_")
                .and_then(|t| t.strip_suffix("__"))
                .and_then(|n| n.parse::<usize>().ok())
            {
                if let Some(x) = injected.get(idx) {
                    return x.clone();
                }
            }
            // 带引号的占位专门注入字符串：数组 / 对象 / 数字也只取文本形态。
            if let Some(key) = json_placeholder_key(&s, "s%") {
                if let Some(raw) = val.get(key) {
                    return Value::Str(any_to_string(&raw));
                }
                return Value::Str(s);
            }
            if let Some(key) = json_placeholder_key(&s, "%") {
                if let Some(raw) = val.get(key) {
                    return Value::Str(any_to_string(&raw));
                }
                return Value::Str(s);
            }
            Value::Str(s)
        }
        Value::Map(m) => Value::Map(Arc::new(
            m.iter()
                .map(|(k, x)| (k.clone(), apply_json_placeholders(x.clone(), val, injected)))
                .collect(),
        )),
        Value::List(l) => Value::List(Arc::new(
            l.iter()
                .map(|x| apply_json_placeholders(x.clone(), val, injected))
                .collect(),
        )),
        other => other,
    }
}

/// 原样 JSON 框的**文本**形态（结构序列化为 JSON 文本）。
pub fn new_json(ctx: &ExecCtx, json_str: &str) -> String {
    match new_json_value(ctx, json_str) {
        Some(v) => any_to_string(&v),
        None => "error".to_string(),
    }
}

/// 原样 JSON 框里的 `"%变量%"` / `"s%变量%"` 占位：取出变量名。
/// 必须前后都闭合（`%名%`），否则按字面处理——旧实现只剥了前缀 `%`、
/// 把 `%` 留在变量名里，导致占位永远匹配不到变量。
fn json_placeholder_key<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.strip_prefix(prefix)?.strip_suffix('%')
}

// ---------- Runtime 实现 ==========

impl<'a> Runtime for Interp<'a> {
    fn line(&mut self, line: i64, text: &str, lower: Option<&LowerPlan>) -> String {
        run_leaf(self.ctx, line, text, lower)
    }

    fn append(&mut self, s: &str) {
        self.ctx.output.add(s);
    }

    fn output(&self) -> String {
        self.ctx.output.get()
    }

    fn cond(&mut self, expr: &str) -> bool {
        pd(self.ctx, expr)
    }

    fn resolve(&mut self, expr: &str) -> String {
        resolve_expr(self.ctx, expr)
    }

    fn set_line(&mut self, line: i64) {
        self.ctx.set_line(line);
        self.ctx.val.scope.set("行数", Value::Int(line));
    }

    fn jump_abs_offset(&mut self, expr: &str) -> Option<i64> {
        let run_text = any_to_string(&runs(self.ctx, &any_to_string(&count_text(self.ctx, expr))));
        run_text.parse::<i64>().ok()
    }

    fn set_var_int(&mut self, name: &str, value: i64) {
        // 循环变量写**本帧**：它随循环过程反复改写，落外层帧会被嵌套调用的同名循环串掉。
        self.ctx.val.scope.set_int64(name, value);
    }

    fn set_var_int_id(&mut self, id: u32, value: i64) {
        self.ctx.val.scope.set_int_id(id, value);
    }

    fn loop_count(&mut self, expr: &str) -> i64 {
        let run_text = any_to_string(&runs(self.ctx, &any_to_string(&count_text(self.ctx, expr))));
        match run_text.parse::<i64>() {
            Ok(n) if n < 0 => 0,
            Ok(n) => n,
            Err(_) => 1,
        }
    }

    fn loop_range(&mut self, expr: &str) -> (i64, i64) {
        match expr.split_once('~') {
            Some((s, e)) => (self.loop_bound(s), self.loop_bound(e)),
            None => (1, 1),
        }
    }

    fn stop(&self) -> bool {
        self.ctx.stop()
    }

    fn halt(&mut self) {
        self.ctx
            .sys
            .halted
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.ctx.set_stop(true);
    }

    fn loop_var_changed(&mut self, name: &str, cur: i64) -> (i64, bool, bool) {
        match self.ctx.val.scope.get(name) {
            Some(Value::Int(n)) => {
                let n = n as i64;
                if n != cur {
                    (n as i64, true, false)
                } else {
                    (cur, false, false)
                }
            }
            Some(Value::Str(s)) => {
                if s == cur.to_string() {
                    (cur, false, false)
                } else {
                    match s.parse::<i64>() {
                        Ok(x) => (x, true, false),
                        Err(_) => (cur, false, true),
                    }
                }
            }
            _ => (cur, false, false),
        }
    }

    fn loop_var_changed_id(&mut self, id: u32, cur: i64) -> (i64, bool, bool) {
        match self.ctx.val.scope.get_raw_id(id) {
            Some(Value::Int(n)) => {
                if n != cur {
                    (n, true, false)
                } else {
                    (cur, false, false)
                }
            }
            Some(Value::Str(s)) => {
                if s == cur.to_string() {
                    (cur, false, false)
                } else {
                    match s.parse::<i64>() {
                        Ok(x) => (x, true, false),
                        Err(_) => (cur, false, true),
                    }
                }
            }
            _ => (cur, false, false),
        }
    }

    fn scope_push(&mut self) {
        self.ctx.val.scope.push_scope();
    }

    fn scope_pop_to(&mut self, depth: usize) {
        self.ctx.val.scope.truncate_scopes(depth);
    }

    fn scope_reset(&mut self) {
        self.ctx.val.scope.truncate_scopes(0);
    }

    fn assign_int_fast(&mut self, id: u32, v_type: i8, arg: i64) -> bool {
        // `a+:值` 对 JSON（文本或原样 JSON 框的真实结构）是「追加元素」，不是数值自增：
        // 交给通用路径。
        if v_type == 2 {
            match self.ctx.val.get_id(id) {
                Some(Value::Str(s)) if crate::util::is_json_result(&s).is_some() => return false,
                Some(Value::List(_)) | Some(Value::Map(_)) => return false,
                _ => {}
            }
        }
        // Int 单态快路径：避免 Value 构造 / 类型解析。
        if let Some(left) = self.ctx.val.get_int_id(id) {
            let checked = match v_type {
                1 => left.checked_sub(arg),
                2 => left.checked_add(arg),
                7 => left.checked_mul(arg),
                _ => None,
            };
            if let Some(res) = checked {
                put_var_slot(self.ctx, id, Value::Int(res));
                return true;
            }
            // 溢出：落回通用路径（与既有语义一致，转 Float / 字符串重复）。
        }
        let left = self.ctx.val.get_id(id).unwrap_or(Value::Null);
        let right = Value::Int(arg);
        match v_type {
            1 => {
                if let Some(res) = num_sub(&left, &right) {
                    put_var_slot(self.ctx, id, res);
                }
                true
            }
            2 => {
                if let Some(res) = num_add(&left, &right) {
                    put_var_slot(self.ctx, id, res);
                } else {
                    let mut buf = match left {
                        Value::Str(s) => s,
                        other => concat_left_str(&other),
                    };
                    buf.push_str(&arg.to_string());
                    put_var_slot(self.ctx, id, Value::Str(buf));
                }
                true
            }
            7 => {
                if let Some(res) = num_mul(&left, &right) {
                    put_var_slot(self.ctx, id, res);
                } else if arg >= 0 {
                    put_var_slot(
                        self.ctx,
                        id,
                        Value::Str(concat_left_str(&left).repeat(arg as usize)),
                    );
                }
                true
            }
            _ => false,
        }
    }

    fn assign_expr_fast(&mut self, id: u32, plan: &crate::expr::ExprPlan) -> bool {
        let Some(s) = plan.eval(|vid| self.ctx.val.get_id(vid)) else {
            return false;
        };
        put_var_slot(self.ctx, id, Value::Str(s));
        true
    }

    fn assign_const_fast(&mut self, id: u32, value: &str) -> bool {
        put_var_slot(self.ctx, id, Value::Str(value.to_string()));
        true
    }

    fn assign_var_fast(&mut self, id: u32, src: u32) -> bool {
        // 与 `val_text` 的单变量渲染一致：字符串/数值转文本，其它类型原样保留；未定义回退。
        let v = match self.ctx.val.get_id(src) {
            Some(Value::Str(s)) => Value::Str(s),
            Some(v @ (Value::Int(_) | Value::Float(_))) => Value::Str(any_to_string(&v)),
            Some(v) => v,
            None => return false,
        };
        put_var_slot(self.ctx, id, v);
        true
    }

    fn out_lower(&mut self, plan: &LowerPlan) -> String {
        if self.ctx.stop() {
            return String::new();
        }
        any_to_string(&crate::template::render_segments(
            &self.ctx.val.scope,
            Some(&self.ctx.val.root()),
            &plan.segs,
        ))
    }

    fn call_fast(&mut self, args: &crate::inputs::Args, slots: &[Option<u32>]) -> String {
        let s = match funcs_impl(self.ctx, args, slots) {
            Ok(Value::Str(s)) => s,
            // 返回空值的方法（绘制 / 设置类）不产生输出文本。
            Ok(Value::Null) => String::new(),
            Ok(other) => any_to_string(&other),
            Err(e) => e.message,
        };
        if self.ctx.stop() {
            String::new()
        } else {
            s
        }
    }

    fn assign_call_fast(
        &mut self,
        id: u32,
        args: &crate::inputs::Args,
        slots: &[Option<u32>],
    ) -> bool {
        match funcs_impl(self.ctx, args, slots) {
            Ok(Value::Str(s)) => put_var_slot(self.ctx, id, Value::Str(s)),
            // 与 `run_val_set` 一致：非字符串结果（类实例 / 字节等）原值落表。
            Ok(other) => put_var_slot(self.ctx, id, other),
            Err(e) => put_var_slot(self.ctx, id, Value::Str(e.message)),
        }
        true
    }

    fn json_block(&mut self, text: &str, lines: &[String]) -> String {
        json_block(self.ctx, text, lines)
    }

    fn new_json_block(&mut self, text: &str, lines: &[String]) -> String {
        new_json_block(self.ctx, text, lines)
    }

    fn func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String {
        func_block(self.ctx, text, lines, line_nums)
    }

    fn exec_func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String {
        exec_func_block(self.ctx, text, lines, line_nums)
    }

    fn try_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String {
        try_block(self.ctx, text, lines, line_nums)
    }

    fn for_each_init(&mut self, depth: usize, text: &str) -> i64 {
        for_each_init(self.ctx, &mut self.fe_frames, depth, text)
    }

    fn for_each_next(&mut self, depth: usize, idx: i64) -> bool {
        for_each_next(self.ctx, &mut self.fe_frames, depth, idx)
    }

    fn var_new_json_block(&mut self, text: &str, lines: &[String]) -> String {
        var_new_json_block(self.ctx, text, lines)
    }

    fn val_chain_block(&mut self, text: &str, lines: &[String]) -> String {
        val_chain_block(self.ctx, text, lines)
    }

    fn val_text_block(&mut self, text: &str, lines: &[String], raw: bool) -> String {
        val_text_block(self.ctx, text, lines, raw)
    }

    fn assign(&mut self, line: i64, text: &str, v_type: i8, prefix: &str, suffix: &str) -> String {
        if run_simple_assign(self.ctx, v_type, prefix, suffix, Decl::None) {
            return String::new();
        }
        run_leaf(self.ctx, line, text, None)
    }

    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    fn jit_loop(&mut self, in_: &Instr) -> bool {
        crate::jit::run_loop(self.ctx, in_)
    }
}

impl<'a> Interp<'a> {
    fn loop_bound(&mut self, expr: &str) -> i64 {
        let run_text = any_to_string(&runs(self.ctx, &any_to_string(&count_text(self.ctx, expr))));
        run_text.parse::<i64>().unwrap_or(1)
    }
}

// ---------- 叶子语句 ----------

/// 执行一条叶子语句，返回该行产生的输出文本。
///
/// 返回的文本由 VM 追加到共享输出；仅错误处理会直接写入共享输出。
pub fn run_leaf(ctx: &ExecCtx, line: i64, text: &str, lower: Option<&LowerPlan>) -> String {
    if text.contains('%') || text.contains('$') || text.starts_with('.') {
        if !ctx.dic.has_classes() {
            if ctx.val.scope.class_is_set() {
                ctx.val.scope.set_class(None);
            }
        } else {
            let classes = ctx.dic.class_values();
            ctx.val.scope.set_class(Some(classes));
        }
    }
    ctx.set_line(line);

    if ctx.stop() {
        return String::new();
    }

    let assign = crate::syntax::lex_assign(text);
    let decl = assign.as_ref().map(|a| a.decl).unwrap_or(Decl::None);
    let (vt, mut vp, vs) = match &assign {
        Some(a) => (a.op.v_type(), a.key.clone(), a.value.clone()),
        None => (0, String::new(), String::new()),
    };
    // 声明式动态键：键内的 `%变量%` 先插值成实际键名（`var AT%n%:值`）。
    if decl != Decl::None && vp.contains('%') {
        vp = any_to_string(&runs(ctx, &unescape_text(&vp)));
    }

    if vt != 0 && vt != 6 {
        if run_simple_assign(ctx, vt, &vp, &vs, decl) {
            return String::new();
        }
    }

    // 异步执行 #:：在独立线程内执行，结果写回子词库 `#` 并打印，
    // 不等待、不阻塞，也不回写调用方变量表。
    if text.len() > 2 && text.starts_with("#:") {
        let body = &text[2..];
        let parts: Vec<String> = if body.contains(">>>") && is_json_result(body).is_none() {
            split_val_chain(body)
        } else {
            vec![body.to_string()]
        };
        spawn_async_val_chain(ctx, parts);
        return String::new();
    }

    // 网络请求文本
    if text.starts_with("https://") || text.starts_with("http://") {
        let res = any_to_string(&runs(ctx, text));
        if ctx.stop() {
            return String::new();
        }
        return res;
    }

    // 类成员变量赋值：.成员名:值
    if text.len() > 2 && text.starts_with('.') {
        if let Some(idx) = text.find(':') {
            if idx > 1 {
                if let Some(class_data) = ctx.val.scope.self_class() {
                    let v = runs_any(ctx, &text[idx + 1..]);
                    class_data.local_value.set(&text[1..idx], v);
                    return String::new();
                }
            }
        }
    }

    // vType 6 普通赋值
    if vt == 6 {
        if vp.is_empty() {
            let res = any_to_string(&runs(ctx, text));
            if ctx.stop() {
                return String::new();
            }
            return res;
        }
        if vs.is_empty() {
            put_var(ctx, decl, &vp, Value::Str(String::new()));
            return String::new();
        }
        if vs.contains(">>>") && is_json_result(&vs).is_none() {
            for chain_part in split_val_chain(&vs) {
                if chain_part.is_empty() {
                    continue;
                }
                run_val_set(ctx, &vp, &chain_part, decl);
            }
            return String::new();
        }
        if vp.contains("->") {
            let parts: Vec<&str> = vp.split("->").collect();
            let base = parts[0];
            let set_head: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
            // JSON 文本 / 原样 JSON 框（真实 List / Map）都按路径写；真实结构先转文本。
            let base_val = ctx.val.get(base);
            let json_text = match &base_val {
                Some(Value::Str(s)) => Some(s.clone()),
                Some(Value::List(_)) | Some(Value::Map(_)) => {
                    base_val.as_ref().map(crate::util::any_to_string)
                }
                _ => None,
            };
            if let Some(txt) = json_text {
                if let Some(j) = is_json_result(&txt) {
                    let v_set = any_to_string(&runs(ctx, &any_to_string(&count_text(ctx, &vs))));
                    let j2 = json_set_value(j, &set_head, &v_set, false);
                    put_var(ctx, decl, base, Value::Str(any_to_string(&j2)));
                    return String::new();
                }
            }
            return String::new();
        }
        if vs.starts_with('[') && vs.ends_with(']') {
            let c = count_text(ctx, &any_to_string(&runs(ctx, &vs)));
            put_var(ctx, decl, &vp, c);
            return String::new();
        }
        run_val_set(ctx, &vp, &vs, decl);
        return String::new();
    }

    // 默认纯文本输出
    // 编译期 lowering 命中时（`%变量%` 分段已预编译），直接按分段渲染，
    // 跳过 `unescape_text` + `runs` + 全局分段缓存查找。等价性见 `lower::lower_leaf`。
    if let Some(plan) = lower {
        return any_to_string(&crate::template::render_segments(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &plan.segs,
        ));
    }
    // 纯文本输出：没有插值 / 调用 / 算术 / 转义时原样返回，
    // 跳过 `unescape_text` 的复制与整条求值链路（循环里打印静态文本的主路径）。
    if !text.contains('%')
        && !text.contains('$')
        && !text.contains('[')
        && !text.contains('\\')
    {
        return text.to_string();
    }
    let text = unescape_text(text);
    let res = any_to_string(&runs(ctx, &text));
    if ctx.stop() {
        return String::new();
    }
    res
}

/// 异步执行 `#:` 体：复制调用方局部变量表后在独立线程内
/// 逐段写回子词库 `#`，全部执行完后把 `#` 打印到终端。不阻塞调用方，结果不回写调用方变量表。
fn spawn_async_val_chain(ctx: &ExecCtx, parts: Vec<String>) {
    let val = ctx.val.scope.clone_deep();
    // 异步体是独立执行帧：隐式赋值留在本帧，不回写调用方 / 全局。
    val.set_call_frame(true);
    let child = ctx.child(val, ctx.trigger);
    // 库内异步链同样共享模块作用域。
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runner::lib_module_get);
    let _ = std::thread::Builder::new()
        .name("nebula-async".to_string())
        .spawn(move || {
            if let Some(m) = module {
                child.val.scope.set_parent(Some(m));
            }
            for part in parts {
                if part.is_empty() {
                    continue;
                }
                run_val_set(&child, "#", &part, Decl::None);
            }
            let s = any_to_string(&child.val.scope.get("#").unwrap_or(Value::Null));
            if !s.is_empty() {
                println!("{}", escape_control_chars(&s));
            }
        });
}

/// 异步执行 `#:执行函数>` 框：复制调用方局部变量表后在独立
/// 线程内执行函数框内容，返回内容写回子词库 `#` 并打印，不阻塞调用方。
fn spawn_async_exec_func(ctx: &ExecCtx, trigger: String, lines: Vec<String>, line_nums: Vec<i64>) {
    let val = ctx.val.scope.clone_deep();
    // 异步体是独立执行帧：隐式赋值留在本帧，不回写调用方 / 全局。
    val.set_call_frame(true);
    let child = ctx.child(val, false);
    child.val.scope.set("触发", Value::Str(trigger));
    child.val.scope.set("触发词", Value::Str(String::new()));
    // 库内异步「执行函数>」同样共享模块作用域。
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runner::lib_module_get);
    let _ = std::thread::Builder::new()
        .name("nebula-async".to_string())
        .spawn(move || {
            if let Some(m) = module {
                child.val.scope.set_parent(Some(m));
            }
            let out = dic_run_line(&child, &lines, &line_nums);
            child.val.scope.set("#", Value::Str(out.clone()));
            if !out.is_empty() {
                println!("{}", escape_control_chars(&out));
            }
        });
}

/// `SplitValChain`：按 `>>>` 分割（跳过 `$...$` 内部）。
pub fn split_val_chain(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut b = String::new();
    let mut in_func = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'$' {
            let mut bs = 0;
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                bs += 1;
                j -= 1;
            }
            if bs % 2 == 0 {
                in_func = !in_func;
            }
            b.push('$');
            i += 1;
            continue;
        }
        if !in_func
            && c == b'>'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'>'
            && bytes[i + 2] == b'>'
        {
            parts.push(std::mem::take(&mut b));
            i += 3;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        b.push(ch);
        i += ch.len_utf8();
    }
    if !b.is_empty() {
        parts.push(b);
    }
    parts
}

// ---------- 块执行 ----------

fn json_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    let get_input = &text["JSON>".len()..];
    let mut value_name = String::new();
    let json_text;
    if let Some(idx) = get_input.find('=') {
        value_name = get_input[..idx].to_string();
        json_text = any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(get_input[idx + 1..].to_string()),
        ));
    } else {
        json_text = any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(get_input.to_string()),
        ));
    }
    let mut data: Value = match serde_json::from_str::<serde_json::Value>(&json_text) {
        Ok(j) => crate::util::json_to_value(&j),
        Err(_) => {
            // 退化：初始 JSON 反序列化失败时按普通正文执行。
            let mut body: Vec<String> = lines.to_vec();
            body.push("<JSON".to_string());
            return dic_run_line(ctx, &body, &[]);
        }
    };

    let mut ok_len = false;
    let mut ln = 0i64;
    for line in lines {
        let Some(idx) = line.find('=') else {
            continue;
        };
        let mut str_ = true;
        let mut key = line[..idx].to_string();
        if idx > 0 && line.as_bytes()[idx - 1] == b':' {
            key = line[..idx - 1].to_string();
            str_ = false;
        }
        let mut keys: Vec<String> = key.split("->").map(|s| s.to_string()).collect();
        if keys[0] == "[]" {
            if !ok_len {
                ln = match &data {
                    Value::Map(m) => m.len() as i64,
                    Value::List(l) => l.len() as i64,
                    _ => 0,
                };
                ok_len = true;
            } else {
                ln += 1;
            }
            keys[0] = ln.to_string();
        }
        let value = any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(line[idx + 1..].to_string()),
        ));
        for k in keys.iter_mut() {
            *k = any_to_string(&val_text(
                &ctx.val.scope,
                Some(&ctx.val.root()),
                &Value::Str(k.clone()),
            ));
        }
        data = json_set_value(data, &keys, &value, str_);
    }
    let json_string = serde_json::to_string(&crate::util::value_to_json(&data)).unwrap_or_default();
    if !value_name.is_empty() {
        put_var_slot_str(ctx, &value_name, Value::Str(json_string));
        return String::new();
    }
    json_string
}

fn new_json_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    let prefix = if text == "JSON>[" { "[" } else { "{" };
    let mut b = prefix.to_string();
    let mut depth = 1i32;
    for line in lines {
        b.push_str(line);
        if line.ends_with('{') || line.ends_with('[') {
            depth += 1;
        }
        if line == "}" || line == "]" || line == "}," || line == "]," {
            depth -= 1;
            if depth == 0 && (line == "}" || line == "]") {
                return new_json(ctx, &b);
            }
        }
    }
    new_json(ctx, &b)
}

fn var_new_json_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    let (_, var_name, suffix) = val_text_test(text);
    let prefix = if suffix == "[" { "[" } else { "{" };
    let mut b = prefix.to_string();
    let mut depth = 1i32;
    let store = |ctx: &ExecCtx, b: &str| {
        // 存**真实结构**（Map / List / …）：占位值可保留类实例等非 JSON 值。
        let v = new_json_value(ctx, b).unwrap_or_else(|| Value::Str("error".to_string()));
        put_var_slot_str(ctx, &var_name, v);
    };
    for line in lines {
        b.push_str(line);
        if line.ends_with('{') || line.ends_with('[') {
            depth += 1;
        }
        if line == "}" || line == "]" || line == "}," || line == "]," {
            depth -= 1;
            if depth == 0 && (line == "}" || line == "]") {
                store(ctx, &b);
                return String::new();
            }
        }
    }
    store(ctx, &b);
    String::new()
}

fn val_chain_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    if text == "#:>>>" {
        // 异步变体（`#:>>>` 分支）：独立线程内逐行写回 `#` 并打印。
        spawn_async_val_chain(ctx, lines.to_vec());
        return String::new();
    }
    let (_, var_name, _) = val_text_test(text);
    for line in lines {
        if line.is_empty() {
            continue;
        }
        run_val_set(ctx, &var_name, line, Decl::None);
    }
    String::new()
}

fn val_text_block(ctx: &ExecCtx, text: &str, lines: &[String], raw: bool) -> String {
    // 开启行：`"""`/`'''`（无变量名时整块直接输出），可加变量名前缀
    // （`变量名:"""`）与行间分隔符后缀（`"""分隔符`，缺省为一个真实换行）。
    let delim = if raw { "'''" } else { "\"\"\"" };
    let (vt, vp, vs) = val_text_test(text);
    let (var_name, open) = if vt == 6 && vs.starts_with(delim) {
        (vp, vs)
    } else {
        (String::new(), text.to_string())
    };
    let sep_raw = open.strip_prefix(delim).unwrap_or("");
    let sep = if sep_raw.is_empty() {
        "\n".to_string()
    } else {
        any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(sep_raw.to_string()),
        ))
    };
    let content: Vec<String> = if raw {
        lines.iter().map(|l| l.replace("\\'''", "'''")).collect()
    } else {
        lines
            .iter()
            .map(|l| {
                any_to_string(&val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &Value::Str(l.clone()),
                ))
                .replace("\\\"\"\"", "\"\"\"")
            })
            .collect()
    };
    let joined = content.join(&sep);
    if var_name.is_empty() {
        return joined;
    }
    put_var_slot_str(ctx, &var_name, Value::Str(joined));
    String::new()
}

/// 调用函数框值：以调用方变量表为种子执行框内正文，返回输出。
fn run_func_box(ctx: &ExecCtx, f: &FuncBox, arg: &str) -> String {
    let funcv = Val::arc();
    funcv.set_call_frame(true);
    funcv.reset(ctx.val.scope.get_all());
    // 库内函数框同样共享模块作用域（直接执行库文件时按路径归属）。
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    if let Some(owner) = module_name.as_deref() {
        funcv.set_parent(Some(crate::runner::lib_module(owner)));
    }
    funcv.set("触发", Value::Str(f.default.clone()));
    funcv.set("触发词", Value::Str(arg.to_string()));
    let child = ctx.child(funcv, false);
    dic_run_instrs(
        &child,
        &f.compiled_instrs(ctx.dic.fold_env()),
    )
}

fn func_block(ctx: &ExecCtx, text: &str, lines: &[String], line_nums: &[i64]) -> String {
    let (_, value_name, suffix) = val_text_test(text);
    let default_param = {
        let d = suffix.strip_prefix("函数>").unwrap_or("").to_string();
        if d.is_empty() {
            "0".to_string()
        } else {
            d
        }
    };
    ctx.val.scope.set(
        &value_name,
        Value::Func(Arc::new(FuncBox {
            default: default_param,
            content: lines.to_vec(),
            line_nums: line_nums.to_vec(),
            compiled: Arc::new(Mutex::new(crate::model::CompiledBody::None)),
        })),
    );
    String::new()
}

fn exec_func_block(ctx: &ExecCtx, text: &str, lines: &[String], line_nums: &[i64]) -> String {
    let (value_name, suffix, is_async) = if let Some(rest) = text.strip_prefix("#:执行函数>") {
        ("#".to_string(), format!("执行函数>{}", rest), true)
    } else if text.starts_with("执行函数>") {
        (String::new(), text.to_string(), false)
    } else {
        let (_, vp, vs) = val_text_test(text);
        (vp, vs, false)
    };
    let trigger = suffix.strip_prefix("执行函数>").unwrap_or("").to_string();

    // 异步变体（`#:执行函数>` 分支）：独立线程内执行并打印。
    if is_async {
        spawn_async_exec_func(ctx, trigger, lines.to_vec(), line_nums.to_vec());
        return String::new();
    }

    let funcv = Val::arc();
    funcv.set_call_frame(true);
    funcv.reset(ctx.val.scope.get_all());
    // 库内「执行函数>」框同样共享模块作用域（直接执行库文件时按路径归属）。
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    if let Some(owner) = module_name.as_deref() {
        funcv.set_parent(Some(crate::runner::lib_module(owner)));
    }
    funcv.set("触发", Value::Str(trigger.clone()));
    funcv.set("触发词", Value::Str(String::new()));
    let child = ctx.child(funcv, false);
    let out = dic_run_line(&child, lines, line_nums);
    if value_name.is_empty() {
        return out;
    }
    put_var_slot_str(ctx, &value_name, Value::Str(out));
    String::new()
}

fn try_block(ctx: &ExecCtx, text: &str, lines: &[String], line_nums: &[i64]) -> String {
    let mut value_name = String::new();
    let (vt, vp, vs) = val_text_test(text);
    if vt == 6 && !vp.is_empty() && vs.starts_with("测试>") {
        value_name = vp;
    }
    if !value_name.is_empty() {
        put_var_slot_str(ctx, &value_name, Value::Str(String::new()));
    }
    ctx.val.scope.set("报错", Value::Str(String::new()));

    let sub = ExecCtx {
        dic: ctx.dic.clone(),
        val: ctx.val.clone(),
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: ctx.owner.clone(),
        caller_p: ctx.caller_p.clone(),
    };
    sub.sys
        .in_try
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let out = dic_run_line(&sub, lines, line_nums);

    if sub.halted() {
        if !out.is_empty() {
            ctx.output.add(&out);
        }
        ctx.sys
            .halted
            .store(true, std::sync::atomic::Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }
    if sub.stop() {
        if !out.is_empty() {
            ctx.output.add(&out);
        }
        if !value_name.is_empty() {
            let err = ctx.val.scope.get_str("报错");
            put_var_slot_str(ctx, &value_name, Value::Str(err));
        }
        return String::new();
    }
    if !out.is_empty() {
        ctx.output.add(&out);
    }
    String::new()
}

fn for_each_init(ctx: &ExecCtx, frames: &mut Vec<FeFrame>, depth: usize, text: &str) -> i64 {
    let rest = &text["遍历>".len()..];
    let (value_name, value_expr) = match rest.find('=') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    let (v1, v2) = match value_name.find(',') {
        Some(i) => (value_name[..i].to_string(), value_name[i + 1..].to_string()),
        None => (value_name.to_string(), "_".to_string()),
    };
    while frames.len() <= depth {
        frames.push(FeFrame {
            v1: "_".to_string(),
            v2: "_".to_string(),
            items: Vec::new(),
        });
    }
    frames[depth].v1 = v1;
    frames[depth].v2 = v2;
    frames[depth].items = Vec::new();

    if !value_expr.is_empty() {
        let run_text = any_to_string(&runs(ctx, &any_to_string(&count_text(ctx, value_expr))));
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(&run_text) {
            let items = match j {
                serde_json::Value::Object(o) => o
                    .iter()
                    .map(|(k, v)| {
                        let s = match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        (Value::Str(k.clone()), s)
                    })
                    .collect(),
                serde_json::Value::Array(a) => a
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let s = match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        (Value::Int(i as i64), s)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            frames[depth].items = items;
        }
    }
    frames[depth].items.len() as i64
}

fn for_each_next(ctx: &ExecCtx, frames: &mut [FeFrame], depth: usize, idx: i64) -> bool {
    if depth >= frames.len() {
        return false;
    }
    let f = &frames[depth];
    if idx < 0 || idx as usize >= f.items.len() {
        return false;
    }
    let (key, value) = f.items[idx as usize].clone();
    let (v1, v2) = (f.v1.clone(), f.v2.clone());
    ctx.val.scope.set_local(&v1, key);
    ctx.val.scope.set_local(&v2, Value::Str(value));
    true
}

#[cfg(test)]
mod nested_scan_tests {
    use super::*;

    #[test]
    fn scan_bracket_nested() {
        let s = "前[加括号 中]后";
        assert_eq!(find_bracket_end(s, 3), Some(s.len() - 3));
        // 嵌套：内层结果整体作为外层参数。
        let d = "[外层 [内层 参数]]";
        assert_eq!(find_bracket_end(d, 0), Some(d.len()));
        // 含 `$` 或算术才求值；逗号 / 纯文字不执行。
        assert!(should_eval_bracket("$加括号 内层$"));
        assert!(should_eval_bracket("1+2"));
        assert!(should_eval_bracket("0-9"));
        assert!(!should_eval_bracket("1,2"));
        assert!(!should_eval_bracket("加括号 内层"));
    }
}
