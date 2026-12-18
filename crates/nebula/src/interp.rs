use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::ast::parse_body_with;
use crate::compile::{compile_with, Instr};
use crate::count;
use crate::error::Result;
use crate::funcs;
use crate::inputs::{Args, DicInputs};
use crate::lower::LowerPlan;
use crate::model::{BuildDic, ClassInstance, ExecCtx, FuncBox, SingleValue, SysState};
use crate::syntax::{AssignOp, Decl};
use crate::template::val_text;
use crate::util::{
    any_to_string, escape_control_chars, is_json_result, unescape_brackets, unescape_text,
    val_text_test,
};
use crate::value::{DicVal, ErrorValue, Val, Value};
use crate::vm::{self, Runtime};

// 调用层级上限由 quota 提供（默认 64，可在 settings.rs 调整或用执行器收紧）。
// 没有上限时递归会直接撞穿宿主线程栈，进程以 STATUS_STACK_OVERFLOW 中止，
// 根本无法返回可捕获的错误。
thread_local! {
    static CALL_DEPTH: Cell<usize> = Cell::new(0);
}

/// 成员赋值 `.成员:右值` 求值用的临时变量名：右值先按普通赋值写进它，再整体回写成员。
const MEMBER_TEMP: &str = "_成员值_";

pub(crate) struct CallDepthGuard;

impl Drop for CallDepthGuard {
    fn drop(&mut self) {
        CALL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn current_call_depth() -> usize {
    CALL_DEPTH.with(|d| d.get())
}

pub(crate) fn enter_call_depth() -> std::result::Result<CallDepthGuard, usize> {
    let limit = crate::quota::effective_max_call_depth();
    CALL_DEPTH.with(|d| {
        let cur = d.get();
        if cur >= limit {
            Err(limit)
        } else {
            d.set(cur + 1);
            Ok(CallDepthGuard)
        }
    })
}

// 错误调用栈：只记录用户函数 / 类方法 / 函数值 / 词条入口，内置函数不入栈。
// 帧在进入时压入、离开时由 guard 弹出；只有真正报错时才克隆成快照。
thread_local! {
    static CALL_STACK: RefCell<Vec<crate::value::StackFrame>> = const { RefCell::new(Vec::new()) };
}

struct CallStackGuard;

impl Drop for CallStackGuard {
    fn drop(&mut self) {
        CALL_STACK.with(|s| {
            let mut frames = s.borrow_mut();
            frames.pop();
            // 极深递归后不留大缓冲。
            if frames.capacity() > 256 {
                frames.shrink_to(64);
            }
        });
    }
}

/// 压入一帧调用栈。`line` 是调用点行号：先回填到调用方那一帧，
/// 新帧的行号等它自己报错或继续向下调用时再确定。
fn push_call_frame(name: &str, path: &str, line: i64) -> CallStackGuard {
    CALL_STACK.with(|s| {
        let mut frames = s.borrow_mut();
        if let Some(caller) = frames.last_mut() {
            caller.line = line;
        }
        frames.push(crate::value::StackFrame {
            name: name.to_string(),
            path: path.to_string(),
            line: 0,
        });
    });
    CallStackGuard
}

/// 当前线程的调用栈快照；最深一帧的行号替换成出错行，空栈时补一帧「顶层」。
fn capture_stack(ctx: &ExecCtx) -> Vec<crate::value::StackFrame> {
    let mut frames = CALL_STACK.with(|s| s.borrow().clone());
    match frames.last_mut() {
        Some(last) => {
            last.line = ctx.line();
        }
        None => frames.push(crate::value::StackFrame {
            name: String::new(),
            path: current_dic_path(ctx),
            line: ctx.line(),
        }),
    }
    frames
}

/// 当前线程调用栈最内层帧名（空栈返回空串）：调试器用它给函数作用域分组。
pub(crate) fn current_frame_name() -> String {
    CALL_STACK.with(|s| {
        s.borrow()
            .last()
            .map(|frame| frame.name.clone())
            .unwrap_or_default()
    })
}

/// 以字节码 VM 执行一段词库正文，返回输出。
pub fn dic_run_line(ctx: &ExecCtx, body: &[String], line_nums: &[i64]) -> String {
    let nodes = parse_body_with(body, line_nums);
    let instrs = compile_with(&nodes, ctx.dic.fold_env());
    dic_run_instrs(ctx, &instrs)
}

/// 同 [dic_run_line]，但按函数 / 词条边界执行：结束时运行 `结束执行` 登记的 defer。
pub fn dic_run_line_boundary(ctx: &ExecCtx, body: &[String], line_nums: &[i64]) -> String {
    let nodes = parse_body_with(body, line_nums);
    let instrs = compile_with(&nodes, ctx.dic.fold_env());
    dic_run_instrs_boundary(ctx, &instrs)
}

/// 执行一个词条（按该词条自己的 Nebula2 模式解析；字节码按词条缓存，行号沿用词条的 line_nums）。
pub fn dic_run_entry(ctx: &ExecCtx, entry: &BuildDic) -> String {
    let instrs = entry.compiled_instrs_lines(ctx.dic.fold_env());
    let _frame = push_call_frame(&entry.trigger, entry.source_path.as_ref(), ctx.line());
    let _source = crate::runner::enter_source_path(&entry.source_path);
    dic_run_instrs_boundary(ctx, &instrs)
}

/// 以预编译指令执行。
pub fn dic_run_instrs(ctx: &ExecCtx, instrs: &[Instr]) -> String {
    dic_run_instrs_inner(ctx, instrs, None)
}

/// 按函数 / 词条边界执行预编译指令：结束（含报错退出）时按 LIFO 运行 `结束执行`。
pub fn dic_run_instrs_boundary(ctx: &ExecCtx, instrs: &[Instr]) -> String {
    let scope = crate::defer::enter();
    let out = dic_run_instrs_inner(ctx, instrs, None);
    let extra = scope.finish();
    if extra.is_empty() {
        out
    } else {
        format!("{out}{extra}")
    }
}

/// 按函数 / 词条边界执行预编译指令，可传入预先算好的 skip_line。
pub(crate) fn dic_run_instrs_meta_boundary(
    ctx: &ExecCtx,
    instrs: &[Instr],
    skip_line: bool,
) -> String {
    let scope = crate::defer::enter();
    let out = dic_run_instrs_inner(ctx, instrs, Some(skip_line));
    let extra = scope.finish();
    if extra.is_empty() {
        out
    } else {
        format!("{out}{extra}")
    }
}

fn dic_run_instrs_inner(ctx: &ExecCtx, instrs: &[Instr], skip_line: Option<bool>) -> String {
    // `%名%` 的 `[变量]` / `[公开变量]` 按当前词条所属库判定可见性。
    let _owner = crate::template::enter_owner(ctx.owner.clone());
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
            ctx.val
                .scope
                .set("触发", Value::Str(get_dic_trigger.clone()));
        }
        run_trigger(&trigger, &get_dic_trigger, &ctx.val.scope);
    }

    let mut rt = Interp {
        ctx,
        fe_frames: Vec::new(),
    };
    let out = vm::run_with(instrs, &mut rt, skip_line);
    if let Some(kind) = crate::quota::take_exceeded() {
        let mut out = out;
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(kind.message());
        out
    } else {
        out
    }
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

/// RunTrigger：按触发词生成 括号N 与 参数N 变量。
pub fn run_trigger(msg: &str, trigger: &str, v: &Val) {
    v.set("括号0", Value::Str(msg.to_string()));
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

/// ValRunTrigger：本地函数调用时生成 括号N/参数N，并对 msg 与各参数再做一次 %变量% 插值（不含 $函数$）； 顶层触发词走 [run_trigger]（不插值）。
pub fn run_trigger_interp(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let interp = |s: &str| -> String {
        any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(s.to_string()),
        ))
    };
    v.set("括号0", Value::Str(interp(msg)));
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

/// 本地函数 / 类方法实参求值：先对整体做 [算术]（count），再 %变量% 插值， 然后生成 括号N / 参数N。
fn run_trigger_eval(ctx: &ExecCtx, msg: &str, trigger: &str, v: &Val) {
    let evaluated = any_to_string(&count::run_count_text(
        &ctx.val,
        &Value::Str(msg.to_string()),
        None,
    ));
    run_trigger_interp(ctx, &evaluated, trigger, v);
}

/// 按 [函数]名 名 名=默认值 的空格规则把命名参数注入函数帧。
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
                Some(d) => val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &Value::Str(d.clone()),
                ),
                None => Value::Str(String::new()),
            },
        };
        funcv.set(&p.name, value);
    }
}

/// 实参里是否出现与声明参数名匹配的 `名=值`。
fn has_named_args(args: &Args, spec: &crate::inputs::ParamSpec) -> bool {
    spec.is_named()
        && args.list.iter().skip(1).any(|v| match v {
            Value::Str(s) => s
                .split_once('=')
                .is_some_and(|(k, _)| spec.names.iter().any(|p| p.name == k)),
            _ => false,
        })
}

/// 按声明顺序重排 `名=值` 具名实参：命中的名字写入对应位置，其余实参按原顺序补位。
fn reorder_named_args(args: &Args, rule: &str) -> Args {
    let spec = crate::inputs::parse_param_spec(rule);
    if !spec.is_named() || args.list.len() <= 1 || !has_named_args(args, &spec) {
        return args.clone();
    }
    let mut slots: Vec<Option<Value>> = vec![None; spec.names.len()];
    let mut positional: Vec<Value> = Vec::new();
    for arg in args.list.iter().skip(1) {
        if let Value::Str(s) = arg {
            if let Some((key, value)) = s.split_once('=') {
                if let Some(i) = spec.names.iter().position(|p| p.name == key) {
                    slots[i] = Some(Value::Str(value.to_string()));
                    continue;
                }
            }
        }
        positional.push(arg.clone());
    }
    let mut out = Vec::with_capacity(args.list.len());
    out.push(args.list[0].clone());
    let mut pi = 0usize;
    for slot in slots {
        if let Some(v) = slot {
            out.push(v);
        } else if pi < positional.len() {
            out.push(positional[pi].clone());
            pi += 1;
        } else {
            out.push(Value::Str(String::new()));
        }
    }
    out.extend(positional.into_iter().skip(pi));
    Args { list: out }
}

/// 解析函数调用实参：%变量% 保留值、[算术] 求值、其余做变量插值。
fn resolve_call_args(ctx: &ExecCtx, args: &Args) -> Args {
    let mut inputs = Args {
        list: vec![Value::Null; args.len() + 1],
    };
    for (i, line) in args.list.iter().enumerate() {
        if let Value::Str(s) = line {
            if let Some(name) = s.strip_prefix('%').and_then(|t| t.strip_suffix('%')) {
                if crate::value::is_plain_render_name(name) && !s.contains('[') {
                    inputs.list[i] = match ctx.val.get(name) {
                        Some(Value::Str(v)) => Value::Str(v),
                        Some(v @ (Value::Int(_) | Value::Float(_) | Value::Bool(_))) => {
                            Value::Str(any_to_string(&v))
                        }
                        Some(v) => v,
                        None => Value::Str(s.clone()),
                    };
                    continue;
                }
            }
        }
        inputs.list[i] = match line {
            Value::Str(s) => eval_arg_text(ctx, s),
            other => other.clone(),
        };
    }
    inputs
}

/// 绑定变长参数 `...名称`：固定参数之后的实参收成数组写入 `%名称%`。
fn apply_rest_param(rule: &str, funcv: &Val, values: &[Value]) {
    let spec = crate::inputs::parse_param_spec(rule);
    let Some(rest) = &spec.rest else {
        return;
    };
    let items: Vec<Value> = values.iter().skip(spec.names.len()).cloned().collect();
    funcv.set(&rest.name, Value::tuple(items));
}

/// 实参是否为展开写法 `...表达式`（`\...` 表示字面量省略号，不展开）。
fn is_spread_arg(s: &str) -> bool {
    s.starts_with("...") && s.len() > 3 && !s.starts_with("\\...")
}

/// 实参里是否有需要展开的 `...%数组%`。
fn has_spread_args(args: &Args) -> bool {
    args.list
        .iter()
        .skip(1)
        .any(|v| matches!(v, Value::Str(s) if is_spread_arg(s)))
}

/// 展开 `...%值%`：数组元素逐个作为独立实参并保留原始类型，字符串按字符拆分，其它按单个实参处理。
fn expand_spread_args(ctx: &ExecCtx, args: &Args) -> Args {
    let mut out = Vec::with_capacity(args.list.len());
    if let Some(first) = args.list.first() {
        out.push(first.clone());
    }
    for arg in args.list.iter().skip(1) {
        let Value::Str(s) = arg else {
            out.push(arg.clone());
            continue;
        };
        if let Some(lit) = s.strip_prefix("\\...") {
            // `\...` 转义：还原成字面量省略号，不做展开。
            out.push(Value::Str(format!("...{}", lit)));
            continue;
        }
        if let Some(rest) = s.strip_prefix("...") {
            if !rest.is_empty() {
                match eval_arg_text(ctx, rest) {
                    Value::List(items) | Value::Tuple(items) => {
                        // 展开后保留元素原始类型：结构化值（数组 / 对象 / 类等）不转成字符串。
                        out.extend(items.iter().cloned());
                    }
                    // 字符串按字符拆分：`$函数 ...%文本%$` 等价于每个字符一个实参。
                    Value::Str(text) => {
                        out.extend(text.chars().map(|c| Value::Str(c.to_string())));
                    }
                    other => out.push(Value::Str(any_to_string(&other))),
                }
                continue;
            }
        }
        out.push(arg.clone());
    }
    Args { list: out }
}

/// 用真实的参数列表覆盖 run_trigger_interp 按空格切分出的 参数1..。
fn apply_positional_args(ctx: &ExecCtx, raw_args: &[String], funcv: &Val) -> Vec<Value> {
    let values: Vec<Value> = raw_args.iter().map(|s| Value::Str(s.clone())).collect();
    apply_positional_args_values(ctx, &values, funcv)
}

/// Value 版本：结构化实参（List / Map / Func 等）不再被 `string_after_list` 抹成空串。
fn apply_positional_args_values(ctx: &ExecCtx, values: &[Value], funcv: &Val) -> Vec<Value> {
    let mut out = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        let resolved = match v {
            Value::Str(s) => eval_arg_text(ctx, s),
            other => other.clone(),
        };
        funcv.set(&format!("参数{}", i + 1), resolved.clone());
        out.push(resolved);
    }
    out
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

/// 当前执行词库（按 _词库路径_）所属的库名（用于直接执行库目录内文件时的模块作用域）。
fn ctx_lib_name(ctx: &ExecCtx) -> Option<String> {
    match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(p)) => crate::runner::lib_name_of_path(&p),
        _ => None,
    }
}

pub enum FuncLookup {
    Found { entry: Arc<BuildDic>, name: String },
    ParamErr { name: String, rule: String },
    None,
}

/// 按函数名与参数个数查找函数词条。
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
        let t_name = item.trigger.as_str();
        let rule = if item.param_rule.is_empty() {
            "0".to_string()
        } else {
            item.param_rule.clone()
        };
        if call_name != t_name {
            continue;
        }
        if item.private && item.owner.as_deref() != caller_owner {
            continue;
        }
        if let Some(cap) = crate::inputs::rule_max(&rule) {
            if param_count > cap {
                return FuncLookup::ParamErr {
                    name: t_name.to_string(),
                    rule,
                };
            }
        }
        return FuncLookup::Found {
            entry: item.clone(),
            name: t_name.to_string(),
        };
    }
    FuncLookup::None
}

enum OwnedLookup {
    Found { entry: Arc<BuildDic> },
    ParamErr(String),
    None,
}

/// [run_func_indexed] 的无分配版本（供 $函数$ 热路径使用）。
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
        if item.trigger.as_str() != name {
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
        };
    }
    OwnedLookup::None
}

/// 供 JIT 解析「本地函数」：按当前执行归属找到词条（不做参数规则校验）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(crate) fn resolve_local_func(ctx: &ExecCtx, name: &str, argc: usize) -> Option<Arc<BuildDic>> {
    match find_func_owned(&ctx.dic, name, argc, ctx.owner.as_deref()) {
        OwnedLookup::Found { entry, .. } => Some(entry),
        _ => None,
    }
}

struct FeFrame {
    v1: String,
    v2: String,
    items: Vec<(Value, String)>,
}

pub struct Interp<'a> {
    ctx: &'a ExecCtx,
    fe_frames: Vec<FeFrame>,
}

/// 嵌套 `vm::run` 时登记的调试帧；离开作用域（含异常/提前返回）自动回收。
///
/// 只在调试器已挂载时登记，未挂载时 `enter` 只做一次原子读。
struct DebugFrameGuard {
    pushed: bool,
}

impl DebugFrameGuard {
    fn enter(name: &str) -> DebugFrameGuard {
        if !crate::debug::attached() {
            return DebugFrameGuard { pushed: false };
        }
        let depth = crate::debug::frame_depth() + 1;
        crate::debug::push_frame(crate::debug::FrameInfo {
            id: crate::debug::next_frame_id(),
            name: name.to_string(),
            depth,
        });
        DebugFrameGuard { pushed: true }
    }
}

impl Drop for DebugFrameGuard {
    fn drop(&mut self) {
        if self.pushed {
            crate::debug::pop_frame();
        }
    }
}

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

struct PooledFrame(Option<ExecCtx>);

impl PooledFrame {
    fn new(
        dic: Arc<crate::model::BuildValue>,
        g: Arc<Val>,
        p: Arc<Val>,
        owner: Option<Arc<str>>,
    ) -> PooledFrame {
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
            dic,
            val,
            sys,
            output,
            ..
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

/// _继承_ 的静态槽（引擎保留变量，词库构建时已登记，见 BuildValue::new）。
fn give_id() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| crate::value::intern("_继承_"))
}

/// 读取调用方帧的 _继承_（a,b 形式）。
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

fn arith_overflow() -> String {
    "算术溢出：整数运算超出 64 位范围".to_string()
}

fn num_add(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match add_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x + y)),
        _ => None,
    })
}

fn num_sub(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match sub_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x - y)),
        _ => None,
    })
}

fn num_mul(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    if let (Some(x), Some(y)) = (to_int64(a), to_int64(b)) {
        return match mul_int64(x, y) {
            Some(s) => Ok(Some(Value::Int(s))),
            None => Err(arith_overflow()),
        };
    }
    Ok(match (to_float64(a), to_float64(b)) {
        (Some(x), Some(y)) => Some(Value::Float(x * y)),
        _ => None,
    })
}

fn num_div(a: &Value, b: &Value) -> std::result::Result<Option<Value>, String> {
    match (to_float64(a), to_float64(b)) {
        (Some(_), Some(y)) if y == 0.0 => Err("除零".to_string()),
        (Some(x), Some(y)) => Ok(Some(Value::Float(x / y))),
        _ => Ok(None),
    }
}

fn fail_arith(ctx: &ExecCtx, err: String) -> bool {
    handle_func_error(ctx, "算术", &err, false);
    true
}

fn concat_left_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Int(_) | Value::Float(_) => any_to_string(v),
        _ => String::new(),
    }
}

pub(crate) struct FuncSeg {
    is_func: bool,
    text: String,
    args: Vec<String>,
    start: usize,
}

/// 原始字面量在实参里的私有前缀：切分后仍能区分“不要再求值”的参数。
const RAW_ARG_MARK: &str = "\u{1}r\u{1}";

/// 实参是否带原始字面量标记；`@r"..."` 这类前缀也整体按字面量返回。
pub(crate) fn raw_arg_text(text: &str) -> Option<String> {
    if let Some(raw) = text.strip_prefix(RAW_ARG_MARK) {
        return Some(raw.to_string());
    }
    let pos = text.find(RAW_ARG_MARK)?;
    let mut out = String::with_capacity(text.len() - RAW_ARG_MARK.len());
    out.push_str(&text[..pos]);
    out.push_str(&text[pos + RAW_ARG_MARK.len()..]);
    Some(out)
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

/// 是否处于实参值的起点：串首、空白之后、`(` 之后、`名=` 之后（用于识别引号实参）。
fn arg_value_start_at(s: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    matches!(s.as_bytes()[i - 1], b' ' | b'\t' | b'(' | b'=')
}

/// 缓冲内容是否停在具名实参的空值起点（`名=`）。
fn named_value_start(cur: &str) -> bool {
    match cur.rsplit_once('=') {
        Some((key, value)) if value.is_empty() => {
            !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

/// 未转义结束引号的位置：其后为空白、`)` 或结尾。
fn quote_end_at(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut j = open + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => {
                let next = b.get(j + 1).copied();
                if next.is_none()
                    || next == Some(b' ')
                    || next == Some(b'\t')
                    || next == Some(b')')
                    || next == Some(b'$')
                {
                    return Some(j);
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    None
}

/// 从 `open`（指向 `$`）起找调用的结束 `$`；跳过转义、`[...]`、引号与原始字面量。
/// 实参不支持嵌套调用：遇到未转义的 `$` 即视为本次调用结束。
pub(crate) fn find_call_close(s: &str, open: usize) -> Option<usize> {
    if s.as_bytes().get(open) != Some(&b'$') {
        return None;
    }
    let b = s.as_bytes();
    let mut j = open + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'[' => {
                if let Some(end) = find_bracket_end(s, j) {
                    j = end;
                } else {
                    j += 1;
                }
            }
            b'"' if arg_value_start_at(s, j) => {
                if let Some(end) = quote_end_at(s, j) {
                    j = end + 1;
                } else {
                    j += 1;
                }
            }
            b'r' => {
                if let Some((_, end)) = crate::syntax::parse_raw_literal_at(s, j) {
                    j = end;
                } else {
                    j += 1;
                }
            }
            b'$' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// 在 $...$ 内部按空格切分，支持转义、引号与方括号。
pub fn split_with_escape(s: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut b = String::new();
    let mut in_quote = false;
    let mut i = 0usize;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        let raw_here = b.is_empty() || named_value_start(&b) || b.ends_with('@');
        if raw_here {
            if let Some((content, end)) = crate::syntax::parse_raw_literal_at(s, i) {
                b.push_str(RAW_ARG_MARK);
                b.push_str(&content);
                i = end;
                continue;
            }
        }
        match ch {
            '\\' => {
                i += 1;
                match s[i..].chars().next() {
                    Some('\\') => {
                        b.push('\\');
                        i += 1;
                    }
                    Some('$') => {
                        b.push('$');
                        i += 1;
                    }
                    Some('"') => {
                        b.push('"');
                        i += 1;
                    }
                    Some('(') => {
                        b.push('(');
                        i += 1;
                    }
                    Some(')') => {
                        b.push(')');
                        i += 1;
                    }
                    Some('n') if in_quote => {
                        b.push('\n');
                        i += 1;
                    }
                    Some(other) => {
                        b.push('\\');
                        b.push(other);
                        i += other.len_utf8();
                    }
                    None => b.push('\\'),
                }
            }
            '"' => {
                if in_quote {
                    let next = s[i + 1..].chars().next();
                    if next.is_none()
                        || next == Some(' ')
                        || next == Some('\t')
                        || next == Some(')')
                        || next == Some('$')
                    {
                        in_quote = false;
                    } else {
                        b.push('"');
                    }
                } else if (b.is_empty() || named_value_start(&b)) && quote_end_at(s, i).is_some() {
                    in_quote = true;
                } else {
                    b.push('"');
                }
                i += 1;
            }
            '[' if s[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| c == '$' || is_call_char(c)) =>
            {
                if let Some(end) = find_bracket_end(s, i) {
                    b.push_str(&s[i..end]);
                    i = end;
                } else {
                    b.push_str(&s[i..]);
                    i = s.len();
                }
            }
            ' ' if !in_quote => {
                if !b.is_empty() {
                    args.push(std::mem::take(&mut b));
                }
                i += 1;
            }
            other => {
                b.push(other);
                i += other.len_utf8();
            }
        }
    }
    if !b.is_empty() {
        args.push(b);
    }
    args
}

/// 普通实参文本求值：先 `[...]` 算术，再 `%变量%` 插值。
fn eval_arg_text(ctx: &ExecCtx, text: &str) -> Value {
    if let Some(raw) = raw_arg_text(text) {
        return Value::Str(raw);
    }
    // 纯 `%变量%` 实参：保留 List / Map / Func / 类实例等结构化值，避免文本化后再解析导致
    // 含空格 / 引号 / 方括号的值被切碎或整行退化。标量仍保持原有文本语义。
    if text.starts_with('%') && text.ends_with('%') && text.len() > 2 {
        let name = &text[1..text.len() - 1];
        if crate::value::is_plain_render_name(name) {
            if let Some(
                v @ (Value::List(_)
                | Value::Tuple(_)
                | Value::Map(_)
                | Value::Func(_)
                | Value::Bytes(_)
                | Value::Class(_)
                | Value::Ptr(_)
                | Value::Task(_)),
            ) = ctx.val.get(name)
            {
                return v.clone();
            }
        }
    }
    if !text.contains('[') && !text.contains('%') {
        return Value::Str(text.to_string());
    }
    let expanded = if text.contains('[') {
        expand_brackets(ctx, text)
    } else {
        text.to_string()
    };
    let counted = count::run_count_text(&ctx.val, &Value::Str(expanded), None);
    val_text(&ctx.val.scope, Some(&ctx.val.root()), &counted)
}

/// s[i] 是否被反斜杠转义（前置连续反斜杠为奇数）。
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

/// [ 后面首字符是否像函数名（非数字、非空白、非运算符）。
fn is_call_char(c: char) -> bool {
    !c.is_ascii_digit() && !c.is_whitespace() && !"+-*/%()[]!<>=&|^~?:,;.$\\".contains(c)
}

/// 从 i（指向 [）起找配对的 ]，返回其后的字节下标。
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
        if b[j] == b'r' {
            if let Some((_, end)) = crate::syntax::parse_raw_literal_at(s, j) {
                j = end;
                continue;
            }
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

/// 顶层（不在字符串/括号内）的 `??` 位置。
fn top_level_coalesce(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut depth = 0i32;
    while i + 1 < b.len() {
        let c = b[i];
        if in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => depth -= 1,
            b'?' if b[i + 1] == b'?' && depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// `%变量%` 形式且不含嵌套百分号时返回变量名。
fn lone_percent_var(s: &str) -> Option<&str> {
    let t = s.trim();
    let name = t.strip_prefix('%')?.strip_suffix('%')?;
    if name.is_empty() || name.contains('%') {
        None
    } else {
        Some(name)
    }
}

/// 方括号内的 `??`：左侧是单个 `%变量%` 时才走这里，以保留 Null 与空文本的区别。
fn eval_bracket_coalesce(ctx: &ExecCtx, inner: &str) -> Option<String> {
    let at = top_level_coalesce(inner)?;
    let left = inner[..at].trim();
    let right = inner[at + 2..].trim();
    if lone_percent_var(left).is_none() || right.is_empty() {
        return None;
    }
    let value = crate::template::dic_val_text(&ctx.val, &Value::Str(left.to_string()));
    let missing = matches!(&value, Value::Str(s) if s == left);
    if matches!(value, Value::Null) || missing {
        return Some(eval_bracket_expr(ctx, right));
    }
    Some(any_to_string(&value))
}

/// 求值一个 [...] 段：按算术表达式求值（不再执行内部的 `$...$`）。
fn eval_bracket_expr(ctx: &ExecCtx, inner: &str) -> String {
    if let Some(v) = eval_bracket_coalesce(ctx, inner) {
        return v;
    }
    let expr = format!("[{}]", inner);
    let v = any_to_string(&count_text(ctx, &expr));
    if v == expr {
        // 求值器原样返回说明不是合法表达式（`[^=]` / `[1+]` 这类正则字符类会被误判成算术）：
        // 保留原方括号，不能只留里面的内容。
        expr
    } else {
        v
    }
}

/// 把文本里的 [...] 段替换为求值结果（只处理“含 $ / 安全算术”的段）。
fn expand_brackets(ctx: &ExecCtx, text: &str) -> String {
    if !text.contains('[') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < text.len() {
        // `\[` / `\]` 是字面方括号的转义：原样保留、不参与求值，
        // 由输出文本 / 赋值文本阶段还原成 `[` / `]`（`$...$` 实参里的反斜杠保持不动，正则安全）。
        if text.as_bytes()[i] == b'\\' {
            if let Some(&next) = text.as_bytes().get(i + 1) {
                if next == b'[' || next == b']' {
                    out.push('\\');
                    out.push(next as char);
                    i += 2;
                    continue;
                }
            }
        }
        if text.as_bytes()[i] == b'$' && !is_escaped_at(text, i) {
            if let Some(close) = find_call_close(text, i) {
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

/// 一个 [...] 段是否值得求值：只接受算术 / 字符串表达式（`$...$` 不能嵌套在方括号里）。
fn should_eval_bracket(inner: &str) -> bool {
    crate::count::is_string_or_arith_expr(inner)
}

/// 把文本切成「普通文本段 + $...$ 调用段」。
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
        let Some(close) = find_call_close(s, open) else {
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

/// 返回文本中每个 $...$ 函数段内层的字节区间 (start, end)（不含两侧 $）。
pub(crate) fn func_spans(s: &str) -> Vec<(usize, usize)> {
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
        let Some(close) = find_call_close(s, open) else {
            break;
        };
        spans.push((open + 1, close));
        start = close + 1;
    }
    spans
}

const FUNC_SEG_CACHE_CAP: usize = 4096;

fn func_seg_cache() -> &'static Mutex<HashMap<String, Arc<Vec<FuncSeg>>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Vec<FuncSeg>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 若整段文本恰好是一个 $...$ 调用，返回其按原有规则切分好的参数（含函数名）。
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

/// 为整段调用的每个实参（不含函数名）预计算「单个 %变量%」的静态槽 ID。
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

/// 带缓存的 $...$ 分段：同一调用文本在循环中反复执行时只切分一次。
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

/// 文本里是否完全没有求值段（%变量% / $...$ / [...]）。
#[inline]
fn is_plain_text(s: &str) -> bool {
    !s.contains('$') && !s.contains('%') && !s.contains('[')
}

/// 显式 `返回 <字节值>` 暂存的字节；取走时顺带清掉自然结束用的末行字节记录。
fn take_explicit_bytes(sys: &SysState) -> Option<Arc<Vec<u8>>> {
    let _ = sys.take_last_out_bytes();
    sys.take_ret_bytes()
}

/// 函数自然结束时取回原始字节：仅当整个输出恰好是最后一行字节表达式的渲染结果。
fn take_out_bytes(sys: &SysState, res: &str) -> Option<Arc<Vec<u8>>> {
    let (rendered, bytes) = sys.take_last_out_bytes()?;
    if res == rendered {
        Some(bytes)
    } else {
        None
    }
}

pub fn runs(ctx: &ExecCtx, text: &str) -> Value {
    if let Some(raw) = crate::syntax::parse_raw_literal(text) {
        return Value::Str(raw);
    }
    if is_plain_text(text) {
        return Value::Str(unescape_brackets(text));
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    let res_a: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let res_a2 = res_a.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            Ok(Value::Null) => (String::new(), false),
            Ok(other) => (any_to_string(&other), false),
            Err(e) => (e.message, false),
        },
        // 只还原源码字面量里的 `\[` / `\]`，变量与函数返回值原样保留（JSON 里的 `\\[` 不能被吃成 `\[`）。
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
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
    if let Some(raw) = crate::syntax::parse_raw_literal(text) {
        return Value::Str(raw);
    }
    if is_plain_text(text) {
        return Value::Str(unescape_brackets(text));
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
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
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
    runs_val_typed(ctx, text, set_val, decl, None)
}

/// 同 [runs_val]，非文本结果写回时按类型标注校验。
fn runs_val_typed(
    ctx: &ExecCtx,
    text: &str,
    set_val: &str,
    decl: Decl,
    ty: Option<&str>,
) -> (String, bool) {
    if let Some(raw) = crate::syntax::parse_raw_literal(text) {
        put_var_typed(ctx, decl, set_val, Value::Str(raw), ty);
        return (String::new(), false);
    }
    if is_plain_text(text) {
        return (unescape_brackets(text), false);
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
                put_var_typed(ctx, decl, set_val, other, ty);
                str_no1.set(true);
                (String::new(), false)
            }
            Err(e) => (e.message, false),
        },
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
            Value::Str(st) => (st, false),
            other => {
                str_no2.set(true);
                put_var_typed(ctx, decl, set_val, other, ty);
                (String::new(), true)
            }
        },
    );
    (output, str_no.get())
}

/// 当前执行源码文件：优先导入模块/函数体压栈的路径，退回主词库路径。
fn current_dic_path(ctx: &ExecCtx) -> String {
    crate::debug::current_source().unwrap_or_else(|| match ctx.val.root().get_raw("_词库路径_")
    {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    })
}

thread_local! {
    /// 最近一次上报的异常（Arc 地址 + 类型），避免同一错误沿调用栈重复暂停。
    static LAST_REPORTED_EXC: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
}

/// 把异常交给调试器（命中异常过滤器时由解释器线程暂停）。
fn report_exception(ctx: &ExecCtx, ev: &Arc<ErrorValue>, text: &str, caught: bool) {
    if !crate::debug::attached() || text.is_empty() {
        return;
    }
    let key = (Arc::as_ptr(ev) as usize, ev.kind.clone());
    let fresh = LAST_REPORTED_EXC.with(|last| {
        let mut slot = last.borrow_mut();
        let fresh = slot.as_ref() != Some(&key);
        if fresh {
            *slot = Some(key);
        }
        fresh
    });
    if !fresh {
        return;
    }
    let path = current_dic_path(ctx);
    crate::debug::on_exception_with(
        &ev.kind,
        text,
        caught,
        &path,
        ctx.line(),
        &ev.stack,
        Some(&crate::debug_vars::CtxHost(ctx)),
    );
}

/// 把错误文本转成结构化错误值；未带类型的普通错误归为「运行时」。
fn error_value_from_text(ctx: &ExecCtx, err: &str) -> Arc<ErrorValue> {
    let mut ev = ErrorValue::decode(err).unwrap_or_else(|| ErrorValue::new("运行时", err));
    if ev.location.is_empty() {
        ev.location = format!("{}:{}", current_dic_path(ctx), ctx.line());
    }
    Arc::new(ev)
}

/// 构造可被 try 捕获的递归错误（NEB0055），带上限/当前层级/诊断码。
fn depth_error_value(ctx: &ExecCtx, limit: usize, depth: usize) -> Arc<ErrorValue> {
    let mut ev = ErrorValue::new(
        "递归",
        format!("函数调用层级超过上限 {}（可能存在无限递归）", limit),
    );
    let to_i64 = |n: usize| Value::Int(n.min(i64::MAX as usize) as i64);
    ev.details.insert("上限".to_string(), to_i64(limit));
    ev.details.insert("当前".to_string(), to_i64(depth));
    ev.details
        .insert("诊断码".to_string(), Value::Str("NEB0055".to_string()));
    if ev.location.is_empty() {
        ev.location = format!("{}:{}", current_dic_path(ctx), ctx.line());
    }
    Arc::new(ev)
}

/// 返回值类型校验（泛型）：把已绑定的类型变量替换成实际类型再检查。
fn return_type_error_bind(
    fname: &str,
    res: &str,
    ty: &crate::types::Type,
    bindings: &crate::types::TypeBindings,
) -> Option<String> {
    crate::types::check_return_text_with(fname, res, ty, bindings)
        .err()
        .map(|e| crate::types::encode_error(&e))
}

fn handle_func_error(ctx: &ExecCtx, name: &str, err: &str, capture_err: bool) -> String {
    let ev = error_value_from_text(ctx, err);
    handle_error_value(ctx, name, ev, capture_err)
}

fn handle_error_value(ctx: &ExecCtx, name: &str, ev: Arc<ErrorValue>, capture_err: bool) -> String {
    // $STOP$ 是静默终止信号，不是需要展示给用户的错误。
    if ev.kind == "运行时" && ev.message == "STOP" {
        ctx.val.scope.set("报错", Value::Str(String::new()));
        ctx.set_stop(true);
        return String::new();
    }
    // 只在最深处（还没有栈）时抓取快照；error 向上传播时不再覆盖。
    let ev = if ev.stack.is_empty() {
        let mut fixed = (*ev).clone();
        fixed.stack = capture_stack(ctx);
        Arc::new(fixed)
    } else {
        ev
    };
    let text = ev.text();
    let caught = capture_err || ctx.in_try();
    ctx.val.scope.set("报错", Value::Error(ev.clone()));
    report_exception(ctx, &ev, &text, caught);
    if capture_err {
        ctx.set_stop(false);
        return String::new();
    }
    ctx.set_stop(true);
    if !text.is_empty() {
        if ctx.in_try() {
            return String::new();
        }
        ctx.output.clear();
        let path = current_dic_path(ctx);
        let mut shown = text.clone();
        if crate::strict::enabled() && !ev.stack.is_empty() {
            shown.push_str("\n调用栈：\n");
            shown.push_str(&ev.stack_text());
        }
        ctx.output.add(&format!(
            "[{}]{}(line:{})：{}",
            path,
            name,
            ctx.line(),
            shown
        ));
    }
    String::new()
}

/// 拆分 `模块.方法` / `实例.方法`；任一侧为空时返回 None。
fn split_member_call(name: &str) -> Option<(&str, &str)> {
    let (head, tail) = name.split_once('.')?;
    let head = head.trim();
    let tail = tail.trim();
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    Some((head, tail))
}

/// 类型方法调用：`$变量.方法$`。
///
/// 分派顺序固定为「内置方法 → 词库自定义方法 → 明确报错」：
/// 自定义方法不能覆盖同名内置方法（与「禁止覆盖系统内置函数」一致）。
fn type_method_call(
    ctx: &ExecCtx,
    recv: &Value,
    member: &str,
    args: &Args,
    capture_err: bool,
) -> Result<Value> {
    let kind = crate::types::value_kind(recv);
    if member.contains('.') {
        return Ok(Value::Str(handle_func_error(
            ctx,
            member,
            &format!(
                "类型方法不支持链式调用：`{kind}.{member}`；先把中间结果赋给变量再调用"
            ),
            capture_err,
        )));
    }
    let raw_args = args.string_after_list(1);
    if let Some(def) = crate::funcs::type_methods::get(kind, member) {
        if raw_args.len() > def.args as usize {
            return Ok(Value::Str(handle_func_error(
                ctx,
                member,
                &format!(
                    "参数数量错误(需要{}，实际{})",
                    def.args,
                    raw_args.len()
                ),
                capture_err,
            )));
        }
        let values: Vec<Value> = raw_args.iter().map(|raw| eval_arg_text(ctx, raw)).collect();
        return match (def.call)(recv, &values) {
            Ok(v) => Ok(v),
            Err(e) => Ok(Value::Str(handle_func_error(
                ctx,
                member,
                &e.message,
                capture_err,
            ))),
        };
    }
    if let Some(entry) = find_custom_type_method(ctx, kind, member) {
        let mut method_args = vec![member.to_string()];
        method_args.extend(raw_args);
        return Ok(run_type_method(
            ctx,
            &entry,
            recv,
            &method_args,
            capture_err,
        ));
    }
    Ok(Value::Str(handle_func_error(
        ctx,
        member,
        &format!("{kind} 不存在类型函数：{member}"),
        capture_err,
    )))
}

/// 按接收者类别查词库自定义类型方法：私有（本库）优先，其次公开。
fn find_custom_type_method(
    ctx: &ExecCtx,
    kind: &str,
    member: &str,
) -> Option<Arc<BuildDic>> {
    for category in ["类型函数", "公开类型函数"] {
        let key = format!("{category}::{kind}");
        let Some(list) = ctx.dic.dic_funcs.get(&key) else {
            continue;
        };
        for entry in list {
            if entry.trigger != member {
                continue;
            }
            if entry.private && entry.owner.as_deref() != ctx.owner.as_deref() {
                continue;
            }
            return Some(entry.clone());
        }
    }
    None
}

/// 执行一个词库自定义类型方法；接收者通过 `本值` 注入原始 `Value`。
fn run_type_method(
    ctx: &ExecCtx,
    entry: &Arc<BuildDic>,
    recv: &Value,
    method_args: &[String],
    capture_err: bool,
) -> Value {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let ordered_args = reorder_named_args(&Args::from_strings(method_args.to_vec()), cap_rule);
    let method_args = ordered_args.string_list();
    let method_args = method_args.as_slice();
    let t_str = method_args.join(" ");
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        if method_args.len() - 1 > cap {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &format!(
                    "参数数量错误(需要{}，实际{})",
                    cap_rule,
                    method_args.len() - 1
                ),
                capture_err,
            ));
        }
    }
    let funcv = Val::arc();
    funcv.set_call_frame(true);
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| entry.source_lib.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
    // 接收者不占形参位，固定通过 `本值` 读取原始值。
    funcv.set("本值", recv.clone());
    funcv.set("触发", Value::Str(method_args[0].clone()));
    funcv.set("触发词", Value::Str(t_str.clone()));
    run_trigger_eval(ctx, &t_str, &method_args[0], &funcv);
    let bound = apply_positional_args(ctx, &method_args[1..], &funcv);
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in method_args.len()..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        method_args.len() - 1,
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &crate::types::encode_error(&err),
                capture_err,
            ))
        }
    };
    let child = ctx.child_owned(funcv, false, entry.owner.clone());
    let _dbg_src = crate::debug::enter_source(&entry.source_path);
    let _source = crate::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(&method_args[0], entry.source_path.as_ref(), ctx.line());
    let res = {
        let _dbg_frame = DebugFrameGuard::enter(&method_args[0]);
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Value::Str(handle_error_value(ctx, &method_args[0], e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Value::Str(handle_func_error(
            ctx,
            &method_args[0],
            &msg,
            capture_err,
        ));
    }
    if !child.stop() && !child.halted() {
        if let Some(enc) = entry
            .ret_type
            .as_ref()
            .and_then(|ty| return_type_error_bind(&method_args[0], &res, ty, &type_bindings))
        {
            return Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &enc,
                capture_err,
            ));
        }
    }
    if child.halted() {
        if let Some(bytes) = take_explicit_bytes(&child.sys) {
            return Value::Bytes(bytes);
        }
    } else if let Some(bytes) = take_out_bytes(&child.sys, &res) {
        return Value::Bytes(bytes);
    }
    Value::Str(res)
}

/// 函数调用分发。
pub fn funcs(ctx: &ExecCtx, args: &Args) -> Result<Value> {
    funcs_impl(ctx, args, &[], true)
}

/// 函数调用分发的内部实现；slots 为实参「单个 %变量%」的静态槽 ID（可为空）。
fn funcs_impl(
    ctx: &ExecCtx,
    args: &Args,
    slots: &[Option<u32>],
    allow_spread: bool,
) -> Result<Value> {
    if args.list.is_empty() {
        return Ok(Value::Str("$$".to_string()));
    }
    if ctx.stop() {
        return Ok(Value::Str(String::new()));
    }
    // `$函数 ...%数组%$` / `...%文本%$`：数组元素或字符逐个展开成实参；展开后槽位对不上，按无槽重跑一次。
    if allow_spread && has_spread_args(args) {
        let expanded = expand_spread_args(ctx, args);
        return funcs_impl(ctx, &expanded, &[], false);
    }
    if ctx.sys.no_func.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(Value::Str(format!("${}$", args.string_list().join(" "))));
    }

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
    let _call_depth = match enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            let ev = depth_error_value(ctx, limit, current_call_depth());
            return Ok(Value::Str(handle_error_value(ctx, name, ev, capture_err)));
        }
    };

    if name == "广播" {
        // `广播 $名称 参数...$`：第一个参数是广播名，其余是数据。
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rest = args.string_after_list(1);
            if let Some((raw_name, raw_data)) = rest.split_first() {
                let target = crate::util::any_to_string(&eval_arg_text(ctx, raw_name));
                let target = target.trim();
                if !target.is_empty() {
                    let values: Vec<Value> = raw_data
                        .iter()
                        .map(|raw| eval_arg_text(ctx, raw))
                        .collect();
                    // 单个参数保留原值（服务器对象等）；多个参数沿用空格拼接的文本。
                    let data = match values.len() {
                        0 => Value::Str(String::new()),
                        1 => values.into_iter().next().unwrap_or(Value::Str(String::new())),
                        _ => Value::Str(
                            values
                                .iter()
                                .map(crate::util::any_to_string)
                                .collect::<Vec<_>>()
                                .join(" "),
                        ),
                    };
                    crate::broadcast::emit(target, &data);
                }
            }
        }
        return Ok(Value::Str(String::new()));
    }

    if name == "创建JSON" {
        return create_json_struct(ctx, args, capture_err);
    }

    // `类型::方法` 是内部注册键，不能绕开接收者直接调用。
    if name.contains("::") {
        return Ok(Value::Str(handle_func_error(
            ctx,
            name,
            &format!("类型函数不能直接调用：`${}$`；请写成 `$变量.方法$`", name),
            capture_err,
        )));
    }

    if name.len() > 2 && !name.starts_with('.') && !name.starts_with('%') {
        if let Some((var_name, member)) = split_member_call(name) {
            // 当前实例：内部保留名 `_自身_`，或类名（实例所属类 / 任一祖先类）。
            let named_inst = match ctx.val.get(var_name) {
                Some(Value::Class(class_data)) => Some(class_data),
                _ => None,
            };
            let is_self_name = var_name == crate::model::SELF
                || ctx
                    .val
                    .scope
                    .self_class()
                    .map(|i| crate::model::instance_named(&ctx.dic.class, &i, var_name))
                    .unwrap_or(false);
            let self_inst = if is_self_name {
                ctx.val.scope.self_class().or_else(|| {
                    if var_name == crate::model::SELF {
                        ctx.dic
                            .resolve_class_data(&ctx.val.get("Class").unwrap_or(Value::Null))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let self_target = self_inst.is_some();
            let target = if is_self_name {
                self_inst.or(named_inst)
            } else {
                named_inst
            };
            // 任务对象方法（`$任务.执行$` 等）与类实例方法同层派发。
            let task_target = if is_self_name {
                None
            } else {
                match ctx.val.get(var_name) {
                    Some(Value::Task(handle)) => Some(handle),
                    Some(Value::Str(text)) => crate::task::lookup(&text),
                    _ => None,
                }
            };
            let mut method_args = vec![member.to_string()];
            method_args.extend(args.string_after_list(1));
            // 父.方法(...)：显式调用父类实现（仅类内方法上下文有意义）。
            if var_name == "父" {
                if let Some(res) = run_parent_method(ctx, &method_args, capture_err) {
                    return Ok(res);
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    &name,
                    &format!("父类不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            if let Some(handle) = task_target {
                if let Some(res) = run_task_method(ctx, &handle, &method_args, capture_err) {
                    return Ok(res);
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    &name,
                    &format!("任务对象不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            if let Some(class_data) = target {
                if let Some(res) = run_class_method(ctx, &class_data, &method_args, capture_err) {
                    return Ok(res);
                }
                // 类名指向自己但实例没有该方法时，退回类名限定注册函数。
                if self_target {
                    if let Some(res) = run_static_method(ctx, var_name, &method_args, capture_err) {
                        return Ok(res);
                    }
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    &name,
                    &format!("面对象不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            // 类名.注册函数：实例不持有类级可调用名，只有类名限定形态可调用。
            if !is_self_name {
                if let Some(res) = run_static_method(ctx, var_name, &method_args, capture_err) {
                    return Ok(res);
                }
            }
        }
    }

    // 类型方法：`$变量.方法$`。类 / 任务 / 父 / 静态四条既有分支都落空后才尝试，
    // 保证既有语义零回归。接收者必须是取得到的值（类名限定静态调用不在此列）。
    if name.len() > 2 && !name.starts_with('.') && !name.starts_with('%') {
        if let Some((var_name, member)) = split_member_call(name) {
            if let Some(recv) = ctx.val.get(var_name) {
                if !matches!(
                    recv,
                    Value::Class(_) | Value::Task(_) | Value::Func(_) | Value::Ptr(_)
                ) {
                    return type_method_call(ctx, &recv, member, args, capture_err);
                }
            }
        }
    }

    // `$%名% 参数$` 值调用已移除：函数值直接按变量名调用（`$名 参数$`）。
    if name.starts_with('%') {
        return Ok(Value::Str(handle_func_error(
            ctx,
            name,
            "`$%变量%` 值调用已移除：直接写 `$变量 参数$`",
            capture_err,
        )));
    }

    let class_name = name;
    if args.len_ok(&["1.."]) && class_name.len() > 1 && class_name.starts_with('.') {
        let cname = &class_name[1..];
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
        if args.len_ok(&["0"]) {
            return Ok(Value::Str("未知Class方法".to_string()));
        }
        let method_args = args.string_after_list(1);
        if let Some(res) = run_static_method(ctx, cname, &method_args, capture_err) {
            return Ok(res);
        }
        if let Some(res) = run_class_method(ctx, &cd, &method_args, capture_err) {
            return Ok(res);
        }
    } else {
        match find_func_owned(&ctx.dic, name, args.len(), ctx.owner.as_deref()) {
            OwnedLookup::Found { entry } => {
                let fname = entry.trigger.as_str();
                // 函数黑白名单必须覆盖词库内自定义函数：自定义函数走词条索引的快速路径，
                // 不经过下方的内置函数分发表，因此在这里先做同一层检查。
                if ctx.dic.func_sandboxed()
                    && crate::sandbox::is_blocked_with(
                        &ctx.dic.sandbox_funcs,
                        &ctx.dic.sandbox_allow,
                        fname,
                    )
                {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        fname,
                        &format!("沙箱模式下禁止调用函数：{}", fname),
                        capture_err,
                    )));
                }
                if funcs::has_func(name) {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        name,
                        &format!("禁止覆盖系统内置函数：{}", name),
                        capture_err,
                    )));
                }
                let funcv = pooled_val();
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
                let module = module_name.as_deref().map(crate::runner::lib_module);
                if let Some(m) = &module {
                    funcv.set_parent(Some(m.clone()));
                } else {
                    // 函数不继承调用方执行帧的局部变量：只能读自己的帧与包级（实例根）；
                    // 需要读调用方变量时用 `继承`（`_给出_`）显式带过去。
                    funcv.set_parent(Some(ctx.val.root()));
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
                let named_spec = crate::inputs::parse_param_spec(cap_rule);
                let named_rule = named_spec.is_named();
                let has_named = has_named_args(args, &named_spec);
                let ordered_args;
                let args: &Args = if has_named {
                    ordered_args = reorder_named_args(args, cap_rule);
                    &ordered_args
                } else {
                    args
                };
                let arg_has_bracket = args
                    .list
                    .iter()
                    .skip(1)
                    .any(|v| matches!(v, Value::Str(s) if s.contains('[')));
                let arg_has_nested = args
                    .list
                    .iter()
                    .skip(1)
                    .any(|v| matches!(v, Value::Str(s) if s.contains('$')));
                let fast_call = crate::model::is_plain_trigger(fname)
                    && !fname.contains(['%', '$', '['])
                    && !arg_has_bracket
                    && !arg_has_nested
                    && !has_named;
                let need = entry.var_needs();
                let need_params = need.params || named_rule;
                let argc = args.len();
                let type_bindings;
                if fast_call {
                    let (t_id, tw_id, p0_id, param0_id) = crate::runner::reserved_call_ids();
                    if need.trigger {
                        funcv.set_id(t_id, Value::Str(fname.to_string()));
                    }
                    if need_params {
                        funcv.set_id(param0_id, Value::Str(fname.to_string()));
                    }
                    let mut paren0 = if need.paren0 {
                        let mut s = String::with_capacity(fname.len() + 8);
                        s.push_str(fname);
                        Some(s)
                    } else {
                        None
                    };
                    let mut has_space = false;
                    let mut rest_values: Vec<Value> = Vec::new();
                    for (i, arg) in args.list.iter().skip(1).enumerate() {
                        let raw = match arg {
                            Value::Str(s) => s.as_str(),
                            _ => "",
                        };
                        let v = match slots.get(i).copied().flatten() {
                            Some(id) => match ctx.val.get_id(id) {
                                Some(Value::Str(s)) => Value::Str(s),
                                Some(v @ (Value::Int(_) | Value::Float(_))) => {
                                    Value::Str(any_to_string(&v))
                                }
                                Some(v) => v,
                                None => Value::Str(raw.to_string()),
                            },
                            None => match arg {
                                Value::Str(s) => crate::template::val_text_str(
                                    &ctx.val.scope,
                                    Some(&ctx.val.root()),
                                    s,
                                ),
                                _ => arg.clone(),
                            },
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
                        if named_spec.rest.is_some() {
                            rest_values.push(v.clone());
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
                                    funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                                }
                            }
                        }
                    }
                    if named_rule {
                        apply_named_params(ctx, cap_rule, &funcv);
                    }
                    if named_spec.rest.is_some() {
                        apply_rest_param(cap_rule, &funcv, &rest_values);
                    }
                    match crate::types::check_rule_frame_bind(
                        cap_rule,
                        &funcv,
                        argc,
                        &entry.type_params,
                    ) {
                        Ok(b) => type_bindings = b,
                        Err(err) => {
                            return Ok(Value::Str(handle_func_error(
                                ctx,
                                name,
                                &crate::types::encode_error(&err),
                                capture_err,
                            )))
                        }
                    }
                    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                    if let Some(res) = crate::jit::try_call_func(ctx, &entry, &funcv) {
                        if let Some(enc) = entry
                            .ret_type
                            .as_ref()
                            .and_then(|ty| return_type_error_bind(fname, &res, ty, &type_bindings))
                        {
                            recycle_val(funcv);
                            return Ok(Value::Str(handle_func_error(ctx, name, &enc, capture_err)));
                        }
                        recycle_val(funcv);
                        return Ok(Value::Str(res));
                    }
                } else {
                    let text = args.joined();
                    funcv.set("触发", Value::Str(fname.to_string()));
                    funcv.set("触发词", Value::Str(text.clone()));
                    run_trigger_eval(ctx, &text, fname, &funcv);
                    let bound = apply_positional_args_values(ctx, &args.list[1..], &funcv);
                    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
                        for i in args.list.len()..=cap {
                            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                        }
                    }
                    apply_named_params(ctx, cap_rule, &funcv);
                    apply_rest_param(cap_rule, &funcv, &bound);
                    match crate::types::check_rule_frame_bind(
                        cap_rule,
                        &funcv,
                        argc,
                        &entry.type_params,
                    ) {
                        Ok(b) => type_bindings = b,
                        Err(err) => {
                            return Ok(Value::Str(handle_func_error(
                                ctx,
                                name,
                                &crate::types::encode_error(&err),
                                capture_err,
                            )))
                        }
                    }
                }
                let mut child = PooledFrame::new(
                    ctx.dic.clone(),
                    ctx.val.root().clone(),
                    funcv,
                    entry.owner.clone(),
                );
                if entry.auto_import {
                    child.caller_p = Some(ctx.val.scope.clone());
                }
                let cached = crate::runner::compiled_instrs_cached(&entry, ctx.dic.fold_env());
                let _dbg_src = crate::debug::enter_source(&entry.source_path);
                let _source = crate::runner::enter_source_path(&entry.source_path);
                let _stack_frame = push_call_frame(name, entry.source_path.as_ref(), ctx.line());
                let res = {
                    let _dbg_frame = DebugFrameGuard::enter(name);
                    dic_run_instrs_meta_boundary(&child, &cached.instrs, cached.skip_line)
                };
                if child.halted() {
                    if let Some(bytes) = take_explicit_bytes(&child.sys) {
                        return Ok(Value::Bytes(bytes));
                    }
                    return Ok(Value::Str(res));
                }
                if child.stop() {
                    let child_err = child.val.scope.get("报错");
                    if capture_err {
                        let ev = match child_err {
                            Some(Value::Error(e)) => Value::Error(e),
                            Some(v) => Value::Str(any_to_string(&v)),
                            None => Value::Str(res.clone()),
                        };
                        ctx.val.scope.set("报错", ev);
                        return Ok(Value::Str(String::new()));
                    }
                    if let Some(Value::Error(e)) = child_err {
                        return Ok(Value::Str(handle_error_value(ctx, name, e, false)));
                    }
                    let mut err_msg = child.val.scope.get_str("报错");
                    if err_msg.is_empty() {
                        err_msg = res;
                    }
                    return Ok(Value::Str(handle_func_error(ctx, name, &err_msg, false)));
                }
                if let Some(enc) = entry
                    .ret_type
                    .as_ref()
                    .and_then(|ty| return_type_error_bind(fname, &res, ty, &type_bindings))
                {
                    return Ok(Value::Str(handle_func_error(ctx, name, &enc, capture_err)));
                }
                if let Some(bytes) = take_out_bytes(&child.sys, &res) {
                    return Ok(Value::Bytes(bytes));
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

    if let Some(Value::Func(f)) = ctx.val.get(name) {
        let inputs = resolve_call_args(ctx, &reorder_named_args(args, &f.params));
        if let Err(err) = crate::types::check_rule_args_bind(
            &f.params,
            inputs.list.get(1..).unwrap_or(&[]),
            &f.type_params,
        ) {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &crate::types::encode_error(&err),
                capture_err,
            )));
        }
        return Ok(run_func_box(ctx, &f, &inputs, name, capture_err));
    }

    if let Some(Value::Ptr(p)) = ctx.val.get(name) {
        return Ok(Value::Str(crate::runner::ptr_run(
            &p,
            &args.string_after(1),
        )));
    }

    let inputs = resolve_call_args(ctx, &args);

    let func_name = raw_name;
    if func_name.len() > 2 && func_name.starts_with('%') && func_name.ends_with('%') {
        let tstr = args.string_after(1);
        let fname = &func_name[1..func_name.len() - 1];
        if let Some(Value::Func(f)) = ctx.val.get(fname) {
            let inputs = resolve_call_args(ctx, &reorder_named_args(args, &f.params));
            if let Err(err) = crate::types::check_rule_args_bind(
                &f.params,
                inputs.list.get(1..).unwrap_or(&[]),
                &f.type_params,
            ) {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    fname,
                    &crate::types::encode_error(&err),
                    capture_err,
                )));
            }
            return Ok(run_func_box(ctx, &f, &inputs, fname, capture_err));
        }
        if let Some(Value::Ptr(p)) = ctx.val.get(fname) {
            return Ok(Value::Str(crate::runner::ptr_run(&p, &tstr)));
        }
    }

    if ctx.dic.func_sandboxed() {
        let blocked =
            crate::sandbox::is_blocked_with(&ctx.dic.sandbox_funcs, &ctx.dic.sandbox_allow, name);
        if blocked {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &format!("沙箱模式下禁止调用函数：{}", name),
                capture_err,
            )));
        }
    }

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

    if let Some(def) = funcs::get_func_owned(name, ctx.owner.as_deref()) {
        if let Err(e) = crate::sandbox::guard_call(name, &inputs) {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &e.message,
                capture_err,
            )));
        }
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

/// `$创建JSON 结构体名 原数据$`：按 `[JSON]结构体` 的字段类型校验原数据（判断），
/// 通过后返回结构体值；不符抛可捕获的类型错误。
fn create_json_struct(ctx: &ExecCtx, args: &Args, capture_err: bool) -> Result<Value> {
    let name = match args.list.get(1) {
        Some(Value::Str(s)) => crate::util::any_to_string(&eval_arg_text(ctx, s)),
        Some(other) => crate::util::any_to_string(other),
        None => {
            let msg = "创建JSON 缺少结构体名".to_string();
            return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
        }
    };
    let name = name.trim().to_string();
    if name.is_empty() {
        let msg = "创建JSON 缺少结构体名".to_string();
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    }
    // 结构体必须是已声明的 [JSON] 常量。
    let Some(template_raw) = ctx.val.get(&name) else {
        let msg = format!("未知的 JSON 结构体：{}", name);
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    };
    // [JSON] 常量以 JSON 文本存储，先解析成值再按字段推断类型。
    let template = match &template_raw {
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => crate::util::json_to_value(&j),
            Err(_) => template_raw.clone(),
        },
        other => other.clone(),
    };
    let Some(raw) = args.list.get(2) else {
        let msg = "创建JSON 缺少原数据".to_string();
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    };
    // 原数据：JSON 文本 / 变量值 → 值。
    let value = match raw {
        Value::Str(s) => {
            let text = crate::util::any_to_string(&eval_arg_text(ctx, s));
            let trimmed = text.trim();
            match serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok(j) => crate::util::json_to_value(&j),
                Err(_) => {
                    let mut shown = trimmed.to_string();
                    if shown.chars().count() > 40 {
                        shown = shown.chars().take(40).collect::<String>() + "…";
                    }
                    let msg = format!("创建JSON 原数据不是合法 JSON：{}", shown);
                    return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
                }
            }
        }
        Value::Map(_) | Value::List(_) => raw.clone(),
        Value::Tuple(items) => Value::List(Arc::clone(items)),
        _ => {
            let msg = "创建JSON 原数据应为 JSON 文本或对象/数组".to_string();
            return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
        }
    };
    // 判断：模板值给出带默认值字段的真实类型；再补上模板里没有的「只声明」字段
    // （`键=?` / `键=@名称` / `键=?@{}` / `键=?@[]` 与内联嵌套结构），出现时按声明校验。
    let mut ty = crate::types::type_of_value(&template);
    if let (Some(declared), crate::types::Type::Record(fields)) =
        (ctx.dic.json_fields.get(&name), &mut ty)
    {
        for (field, field_ty) in declared {
            if !fields.iter().any(|(n, _)| n == field) {
                fields.push((field.clone(), field_ty.clone()));
            }
        }
    }
    if let Err(e) = crate::types::check_value(&value, &ty) {
        let enc = crate::types::encode_error(&format!("结构体「{}」校验失败：{}", name, e));
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &enc, capture_err)));
    }
    Ok(value)
}

fn new_class_instance(ctx: &ExecCtx, args: &Args, capture_err: bool) -> Result<Value> {
    let class_name = args.string(1);
    if class_name.is_empty() {
        return Err(crate::error::EngineError::new(
            "new 参数错误：变量:new $类名 参数...$",
        ));
    }
    let Some(class_data) = ctx.dic.class.get(&class_name).cloned() else {
        return Err(crate::error::EngineError::new(format!(
            "非Class：{}",
            class_name
        )));
    };
    // 原生类构造前按同一张守卫表检查参数。ZIP 没有 new 脚本方法，只靠方法内的
    // guard_path_arg 拦不住 `变量:new $ZIP 沙箱外路径$`，所以这里必须先校验。
    if crate::sandbox::is_native_class(&class_name)
        && crate::sandbox::native_method_spec(&class_name, "new").is_some()
    {
        let mut params = Vec::new();
        for a in args.string_after_list(2) {
            let v = eval_arg_text(ctx, &a);
            params.push(match v {
                Value::Str(s) => s,
                _ => String::new(),
            });
        }
        if let Err(e) = crate::sandbox::guard_native(&class_name, "new", &params) {
            return Err(crate::error::EngineError::new(e.message));
        }
    }
    let new_val = Val::arc();
    new_val.set_class_name(Some(class_name.clone()));
    let statics: Vec<String> = class_data.local_value.statics();
    for (k, v) in class_data.local_value.get_all() {
        if !statics.iter().any(|s| s == &k) {
            new_val.set(&k, v);
        }
    }
    if let Some(props) = class_data.local_value.props() {
        new_val.set_props(props);
    }
    let extra: Vec<String> = args.string_after_list(2);
    let chain = crate::model::class_chain(&ctx.dic.class, &class_name);
    let instance = Arc::new(ClassInstance {
        local_value: new_val.clone(),
        dic_funcs: class_data.dic_funcs.clone(),
        fn_map: class_data.fn_map.clone(),
    });
    // 构造顺序：父构造 → … → 子构造（逐层）。
    let mut scripted = false;
    for cn in chain.iter().rev() {
        if let Some(entry) = crate::model::class_own_new(&ctx.dic.class, cn) {
            scripted = true;
            let layer = match ctx.dic.class.get(cn) {
                Some(c) if cn != &class_name => Arc::new(ClassInstance {
                    local_value: new_val.clone(),
                    dic_funcs: c.dic_funcs.clone(),
                    fn_map: c.fn_map.clone(),
                }),
                _ => instance.clone(),
            };
            if let Some(err) =
                run_script_ctor(ctx, &layer, &entry, &extra, capture_err, &class_name)
            {
                return Ok(Value::Str(err));
            }
        }
    }
    if !scripted {
        if let Some(f) = instance.fn_map.get("new").cloned() {
            let mut list = vec![Value::Str("new".to_string())];
            for a in extra.iter() {
                list.push(eval_arg_text(ctx, a));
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
    }
    Ok(Value::Class(instance))
}

fn invoke_class_entry(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    entry: &Arc<BuildDic>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let ordered_args = reorder_named_args(&Args::from_strings(method_args.to_vec()), cap_rule);
    let method_args = ordered_args.string_list();
    let method_args = method_args.as_slice();
    let t_str = method_args.join(" ");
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
    let bound = apply_positional_args(ctx, &method_args[1..], &funcv);
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in method_args.len()..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        method_args.len() - 1,
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &crate::types::encode_error(&err),
                capture_err,
            )))
        }
    };
    let child = ctx.child_owned(funcv, false, entry.owner.clone());
    let _dbg_src = crate::debug::enter_source(&entry.source_path);
    let _source = crate::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(&method_args[0], entry.source_path.as_ref(), ctx.line());
    let res = {
        let _dbg_frame = DebugFrameGuard::enter(&method_args[0]);
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    // 方法体内的报错按普通函数调用的方式向调用方传播（含成员类型校验失败）；
    // `返回` 是正常收尾，不算错误。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Some(Value::Str(handle_error_value(
                ctx,
                &method_args[0],
                e,
                capture_err,
            )));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Some(Value::Str(handle_func_error(
            ctx,
            &method_args[0],
            &msg,
            capture_err,
        )));
    }
    if !child.stop() && !child.halted() {
        if let Some(enc) = entry
            .ret_type
            .as_ref()
            .and_then(|ty| return_type_error_bind(&method_args[0], &res, ty, &type_bindings))
        {
            return Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &enc,
                capture_err,
            )));
        }
    }
    if child.halted() {
        if let Some(bytes) = take_explicit_bytes(&child.sys) {
            return Some(Value::Bytes(bytes));
        }
    } else if let Some(bytes) = take_out_bytes(&child.sys, &res) {
        return Some(Value::Bytes(bytes));
    }
    Some(Value::Str(res))
}

/// 运行一层脚本构造器；Some 为已按 capture_err 规则处理的错误文本。
fn run_script_ctor(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    entry: &Arc<BuildDic>,
    extra: &[String],
    capture_err: bool,
    class_name: &str,
) -> Option<String> {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let mut raw_extra = Vec::with_capacity(extra.len() + 1);
    raw_extra.push("new".to_string());
    raw_extra.extend(extra.iter().cloned());
    let ordered_args = reorder_named_args(&Args::from_strings(raw_extra), cap_rule);
    let extra: Vec<String> = ordered_args.string_list().into_iter().skip(1).collect();
    let extra = extra.as_slice();
    let msg = if extra.is_empty() {
        "new".to_string()
    } else {
        format!("new {}", extra.join(" "))
    };
    let funcv = Val::arc();
    funcv.set_call_frame(true);
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| entry.source_lib.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
    funcv.set("Class", Value::Class(class_data.clone()));
    funcv.set_self_class(Some(class_data.clone()));
    run_trigger_eval(ctx, &msg, "new", &funcv);
    let bound = apply_positional_args(ctx, extra, &funcv);
    if let Some(cap) = crate::inputs::rule_max(cap_rule) {
        for i in (extra.len() + 1)..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        extra.len(),
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Some(handle_func_error(
                ctx,
                class_name,
                &crate::types::encode_error(&err),
                capture_err,
            ))
        }
    };
    let child = ctx.child_owned(funcv, false, entry.owner.clone());
    let _dbg_src = crate::debug::enter_source(&entry.source_path);
    let _source = crate::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(class_name, entry.source_path.as_ref(), ctx.line());
    let out = {
        let _dbg_frame = DebugFrameGuard::enter(class_name);
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    // 构造体内的报错按普通函数调用的方式向调用方传播（含成员类型校验失败）；
    // `返回` 是正常收尾，不算错误。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Some(handle_error_value(ctx, class_name, e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = out;
        }
        return Some(handle_func_error(ctx, class_name, &msg, capture_err));
    }
    if let Some(err) = entry
        .ret_type
        .as_ref()
        .and_then(|ty| return_type_error_bind(class_name, &out, ty, &type_bindings))
    {
        return Some(handle_func_error(ctx, class_name, &err, capture_err));
    }
    ctx.output.add(&out);
    None
}

/// 任务对象方法：执行 / 等待 / 取消 / 状态。
fn run_task_method(
    ctx: &ExecCtx,
    task: &Arc<crate::task::TaskHandle>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    let method = method_args.first()?.as_str();
    match method {
        "执行" => {
            if let Err(e) = task.execute() {
                return Some(Value::Str(handle_func_error(ctx, method, &e, capture_err)));
            }
            Some(Value::Str(task.display()))
        }
        "等待" => {
            let timeout_ms = match method_args.get(1) {
                Some(raw) => {
                    let text = any_to_string(&eval_arg_text(ctx, raw));
                    let text = text.trim();
                    if text.is_empty() {
                        None
                    } else {
                        match text.parse::<i64>() {
                            Ok(ms) if ms >= 0 => (ms > 0).then_some(ms as u64),
                            Ok(_) => {
                                return Some(Value::Str(handle_func_error(
                                    ctx,
                                    method,
                                    "超时毫秒不能为负数",
                                    capture_err,
                                )))
                            }
                            Err(_) => {
                                return Some(Value::Str(handle_func_error(
                                    ctx,
                                    method,
                                    &format!("超时毫秒需要非负整数，实际为：{text}"),
                                    capture_err,
                                )))
                            }
                        }
                    }
                }
                None => None,
            };
            match task.wait(timeout_ms) {
                Ok(out) => Some(Value::Str(out)),
                Err(msg) => Some(Value::Str(handle_func_error(ctx, method, &msg, capture_err))),
            }
        }
        "取消" => {
            task.request_cancel();
            Some(Value::Str("true".to_string()))
        }
        "状态" => Some(Value::Str(task.status_name().to_string())),
        _ => None,
    }
}

/// 调用类命名空间里的原生可调用名（`fn_map`，注入类方法）：构造方法输入并执行。
/// `inputs` 为预先求值好的参数（已过原生守卫）；为空时按 `method_args` 现场求值。
fn call_native_class_method(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    method_args: &[String],
    inputs: Option<Args>,
    capture_err: bool,
) -> Value {
    let Some(f) = class_data.fn_map.get(&method_args[0]).cloned() else {
        return Value::Str(String::new());
    };
    let inputs = match inputs {
        Some(inputs) => inputs,
        None => {
            let mut list = vec![Value::Str(method_args[0].clone())];
            for a in &method_args[1..] {
                list.push(eval_arg_text(ctx, a));
            }
            Args { list }
        }
    };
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
    match f(&mut di) {
        Ok(res) => res,
        Err(e) => Value::Str(handle_func_error(ctx, &method_args[0], &e.message, capture_err)),
    }
}

/// 调用类名注册函数（`//@注册 类.方法`）：经 类名.名 访问，不绑定实例。
fn run_static_method(
    ctx: &ExecCtx,
    class_name: &str,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    let cd = ctx.dic.class.get(class_name)?.clone();
    // 注入类（原生类）只有方法表、没有静态函数词条：类名限定调用直接落到 fn_map，
    // 让 `$输出.打印 …$` 这种写法不必先 `new` 一次。
    if cd.fn_map.contains_key(&method_args[0]) {
        let mut list = vec![Value::Str(method_args[0].clone())];
        for a in &method_args[1..] {
            list.push(eval_arg_text(ctx, a));
        }
        let inputs = Args { list };
        if crate::sandbox::is_native_class(class_name) {
            if let Err(e) = crate::sandbox::guard_native(
                class_name,
                &method_args[0],
                &inputs.string_after_list(1),
            ) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    &method_args[0],
                    &e.message,
                    capture_err,
                )));
            }
        }
        return Some(call_native_class_method(
            ctx,
            &cd,
            method_args,
            Some(inputs),
            capture_err,
        ));
    }
    let entry = crate::model::class_find_static_method(
        &ctx.dic.class,
        class_name,
        &method_args[0],
        ctx.owner.as_deref(),
    )?;
    invoke_class_entry(ctx, &cd, &entry, method_args, capture_err)
}

/// 父.方法(...)：显式调用父类实现，沿用当前实例。
fn run_parent_method(ctx: &ExecCtx, method_args: &[String], capture_err: bool) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    let inst = ctx.val.scope.self_class()?;
    let cn = crate::model::class_name_of(&ctx.dic.class, &inst)?;
    let chain = crate::model::class_chain(&ctx.dic.class, &cn);
    let parent = chain.get(1)?.clone();
    let entry = crate::model::class_find_method(&ctx.dic.class, &parent, &method_args[0])?;
    invoke_class_entry(ctx, &inst, &entry, method_args, capture_err)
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
    // 原生类方法不经过函数名分发表（guard_call），必须在分派前走统一守卫表。
    // 未登记的方法会被 guard_native 拒绝：新增原生方法漏补表时不会静默放行。
    let native_class = crate::model::class_name_of(&ctx.dic.class, class_data)
        .filter(|n| crate::sandbox::is_native_class(n));
    let mut native_inputs: Option<Args> = None;
    if let Some(class_name) = native_class.as_deref() {
        if method_args[0] != "回调" {
            let mut list = vec![Value::Str(method_args[0].clone())];
            for a in &method_args[1..] {
                list.push(eval_arg_text(ctx, a));
            }
            let inputs = Args { list };
            if let Err(e) = crate::sandbox::guard_native(
                class_name,
                &method_args[0],
                &inputs.string_after_list(1),
            ) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    &method_args[0],
                    &e.message,
                    capture_err,
                )));
            }
            native_inputs = Some(inputs);
        }
    }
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
        let cb_entry = m_idx.and_then(|i| class_data.dic_funcs.get("内部").and_then(|v| v.get(i)));
        let cb_owner = cb_entry
            .and_then(|e| e.owner.clone())
            .or_else(|| ctx.owner.clone());
        let funcv = Val::arc();
        funcv.set_call_frame(true);
        let module_name = cb_owner
            .as_deref()
            .map(str::to_string)
            .or_else(|| {
                cb_entry
                    .and_then(|e| e.source_lib.as_deref())
                    .map(str::to_string)
            })
            .or_else(|| ctx_lib_name(ctx));
        wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
        funcv.set("触发", Value::Str(tstr.clone()));
        funcv.set("触发词", Value::Str(trigger.clone()));
        funcv.set("Class", Value::Class(class_data.clone()));
        funcv.set_self_class(Some(class_data.clone()));
        run_trigger_eval(ctx, &method_args.join(" "), &tstr, &funcv);
        let child = ctx.child_owned(funcv, false, cb_owner);
        let _stack_frame = push_call_frame(&trigger, "", ctx.line());
        let res = {
            let _dbg_frame = DebugFrameGuard::enter(&trigger);
            dic_run_line_boundary(&child, &text, &[])
        };
        if capture_err && child.stop() {
            let ev = child
                .val
                .scope
                .get("报错")
                .unwrap_or(Value::Str(res.clone()));
            ctx.val.scope.set("报错", ev);
            return Some(Value::Str(String::new()));
        }
        return Some(Value::Str(res));
    }
    if class_data.fn_map.contains_key(&method_args[0]) {
        return Some(call_native_class_method(
            ctx,
            class_data,
            method_args,
            native_inputs,
            capture_err,
        ));
    }
    let found = crate::model::class_name_of(&ctx.dic.class, class_data)
        .and_then(|cn| ctx.dic.resolve_class_method(&cn, &method_args[0]));
    match found {
        Some(entry) => invoke_class_entry(ctx, class_data, &entry, method_args, capture_err),
        None => None,
    }
}

/// 连接库类方法 / 构造函数的作用域链：方法帧 → 包级作用域（库模块 / 实例根）。
fn wire_lib_method_frame(ctx: &ExecCtx, funcv: &Arc<Val>, module_name: Option<&str>) {
    let mut assign_target = ctx.val.root();
    if let Some(owner) = module_name {
        let m = crate::runner::lib_module(owner);
        let root = ctx.val.root();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m.clone()));
        }
        for key in ["库目录"] {
            if let Some(v) = m.get(key) {
                funcv.set(key, v);
            }
        }
        assign_target = m;
    }
    if assign_target.is_module() {
        funcv.set_parent(Some(assign_target.clone()));
    } else {
        // 非库类方法同样不继承调用方执行帧的局部变量。
        funcv.set_parent(Some(assign_target));
    }
}

/// 带错误上报的 [算术] 求值。
pub fn count_text(ctx: &ExecCtx, text: &str) -> Value {
    let reporter = |err: &str, raw: &str| {
        ctx.output.clear();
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

/// 条件操作数是否为「纯 %变量%」形式（普通变量名），返回变量名。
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

/// 条件整体被一对 `[...]` 包住时剥掉这层括号：`如果:[%x%<0]` 等价于 `如果:%x%<0`。
/// 括号内若还有 `]==[...]` 这类并列片段（第一对方括号没到最后），原样返回。
pub(crate) fn strip_cond_brackets(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b'[' || b[b.len() - 1] != b']' {
        return s;
    }
    let mut depth = 0i32;
    for (i, &c) in b.iter().enumerate() {
        if c == b'[' {
            depth += 1;
        } else if c == b']' {
            depth -= 1;
            if depth == 0 {
                return if i == b.len() - 1 {
                    &s[1..s.len() - 1]
                } else {
                    s
                };
            }
        }
    }
    s
}

/// 方括号条件里出现的逻辑运算符（`&&` / `||` / `!`，`!=` 除外）。
pub(crate) fn bracket_logical_op(s: &str) -> Option<&'static str> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'&' if b.get(i + 1) == Some(&b'&') => return Some("&&"),
            b'|' if b.get(i + 1) == Some(&b'|') => return Some("||"),
            b'!' if b.get(i + 1) != Some(&b'=') => return Some("!"),
            _ => {}
        }
        i += 1;
    }
    None
}

/// 方括号条件的结果真值：0、空、false/否/假 为假；未被求值的 `[...]` 也按假处理。
fn bracket_truthy(text: &str) -> bool {
    let t = text.trim();
    !(t.is_empty() || t == "0" || t == "false" || t == "否" || t == "假" || t.contains('['))
}

/// 条件求值。`[...]` 外壳内按表达式求值（支持 `&&` / `||` / `!` 与位运算），其余走条件解析（带缓存）。
pub fn pd(ctx: &ExecCtx, cond: &str) -> bool {
    let raw = cond.trim();
    let inner = strip_cond_brackets(raw);
    if inner.len() != raw.len() {
        // 方括号里含逻辑 / 位运算时交给统一表达式求值器（结果为 1 / 0）。
        if bracket_logical_op(inner).is_some() || inner.contains('&') || inner.contains('|') {
            return bracket_truthy(&resolve_expr(ctx, raw));
        }
        return cond_eval(ctx, inner);
    }
    cond_eval(ctx, raw)
}

/// 条件表达式求值（操作数走槽/直读快路径，解析结果进程级缓存）。
fn cond_eval(ctx: &ExecCtx, cond: &str) -> bool {
    let resolve = |operand: &str| -> String {
        if let Some(name) = pure_var_operand(operand) {
            if let Some(v) = ctx.val.get(name) {
                return any_to_string(&v);
            }
        } else if !operand.contains('%') && !operand.contains('$') && !operand.contains('[') {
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

/// 解析指针写入目标：*p / p → 变量指针（持有真实槽位地址）。
fn ptr_target(ctx: &ExecCtx, key: &str) -> Option<std::sync::Arc<crate::value::PtrRef>> {
    let rest = key.strip_prefix('*')?;
    match ctx.val.get(rest)? {
        Value::Ptr(p) => match &*p {
            crate::value::PtrRef::Var { .. } => Some(p),
            crate::value::PtrRef::Func { .. } => None,
        },
        _ => None,
    }
}

/// 若整段文本是 %&变量%，返回指向该变量的指针；否则 None。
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

/// 当前执行所属库的模块作用域（不存在返回 None）。
fn current_module(ctx: &ExecCtx) -> Option<Arc<Val>> {
    let name = ctx.owner.as_deref().map(str::to_string).or_else(|| {
        match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(p)) => crate::runner::lib_name_of_path(&p),
            _ => None,
        }
    })?;
    crate::runner::lib_module_get(&name)
}

/// 取变量地址：&a → 变量指针（记录所属帧与静态槽 ID）。
fn var_pointer(ctx: &ExecCtx, name: &str) -> Value {
    let slot = ctx
        .val
        .scope
        .owner_of(name)
        .or_else(|| current_module(ctx).filter(|m| m.has_own(name)))
        // 目标尚未定义时，落到隐式赋值的落点（库内为库模块，普通词库为当前帧）。
        .or_else(|| current_module(ctx))
        .unwrap_or_else(|| ctx.val.scope.clone());
    Value::Ptr(std::sync::Arc::new(crate::value::PtrRef::Var {
        val: std::sync::Arc::downgrade(&slot),
        id: crate::value::lookup_id(name),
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

/// 执行 *p:值 指针写入：成功则改写目标槽位，失败则告警且不写入 （避免把 *p 当普通变量名创建出字面键）。
fn put_ptr_var(ctx: &ExecCtx, key: &str, val: Value) {
    match ptr_target(ctx, key) {
        Some(p) if p.write_target(val) => {}
        _ => warn_deref_failed(ctx, key),
    }
}

/// 词库顶层声明 let / const / var 的落点：实例根帧 （库初始化期间作用域直接切到模块，因此自然写模块）。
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

/// 隐式赋值（按静态槽）：函数帧内优先本帧 / 块级作用域，可更新包级变量（库模块 / 实例根，
/// 结构体常量除外）；非函数帧按最近定义处，未定义落模块根。
pub(crate) fn put_var_slot(ctx: &ExecCtx, id: u32, val: Value) {
    let name = crate::value::name_of_id(id);
    if name.as_deref() == Some("_") {
        return;
    }
    let p = &ctx.val.scope;
    if p.is_call_frame() {
        // 页面脚本块等挂了赋值外层帧的执行帧：仍按「最近定义处」写页面级变量。
        if p.assign_parent().is_some() {
            if p.try_assign_id(id, &val) {
                return;
            }
        } else if p.try_assign_id_within_frame(id, &val) {
            return;
        } else if !name
            .as_deref()
            .map(|n| ctx.dic.json_names.contains(n))
            .unwrap_or(false)
        {
            // 函数只能更新包级变量（库模块；普通词库为实例根），不写调用方局部帧；
            // `[JSON]` 模板常量不可被裸名覆盖，落本帧。
            let pkg = p
                .nearest_module()
                .unwrap_or_else(|| ctx.val.root());
            if pkg.try_assign_id_within_frame(id, &val) {
                return;
            }
        }
        if crate::strict::enabled() {
            p.set_id(id, val);
        } else {
            p.set_base_id(id, val);
        }
        return;
    }
    // 词库顶层 / 词条正文里的裸名写入同样不能覆盖结构体模板常量
    // （头部生成常量那一轮除外），否则会落到当前执行帧成为局部值。
    if !ctx.dic.in_header.load(std::sync::atomic::Ordering::Relaxed)
        && name
            .as_deref()
            .map(|n| ctx.dic.json_fields.contains_key(n))
            .unwrap_or(false)
    {
        p.set_base_id(id, val);
        return;
    }
    if p.try_assign_id(id, &val) {
        return;
    }
    if crate::strict::enabled() && ctx.owner.is_none() {
        // 普通词条（非库初始化）在严格模式下也写当前块 / 当前帧，不落模块根。
        p.set_id(id, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set_id(id, val);
    }
}

/// 隐式赋值（按名字）：语义同 [put_var_slot]。
pub(crate) fn put_var_slot_str(ctx: &ExecCtx, key: &str, val: Value) {
    if key.trim() == "_" {
        return;
    }
    let p = &ctx.val.scope;
    if p.is_call_frame() {
        // 页面脚本块等挂了赋值外层帧的执行帧：仍按「最近定义处」写页面级变量。
        if p.assign_parent().is_some() {
            if p.try_assign(key, &val) {
                return;
            }
        } else if p.try_assign_within_frame(key, &val) {
            return;
        } else if !ctx.dic.json_names.contains(key) {
            // 函数只能更新包级变量（库模块；普通词库为实例根），不写调用方局部帧；
            // `[JSON]` 模板常量不可被裸名覆盖，落本帧。
            let pkg = p
                .nearest_module()
                .unwrap_or_else(|| ctx.val.root());
            if pkg.try_assign_within_frame(key, &val) {
                return;
            }
        }
        if crate::strict::enabled() {
            p.set_local(key, val);
        } else {
            p.set_base_local(key, val);
        }
        return;
    }
    // 词库顶层 / 词条正文里的裸名写入同样不能覆盖结构体模板常量
    // （头部生成常量那一轮除外），否则会落到当前执行帧成为局部值。
    if !ctx.dic.in_header.load(std::sync::atomic::Ordering::Relaxed)
        && ctx.dic.json_fields.contains_key(key)
    {
        p.set_base_local(key, val);
        return;
    }
    if p.try_assign(key, &val) {
        return;
    }
    if crate::strict::enabled() && ctx.owner.is_none() {
        // 普通词条（非库初始化）在严格模式下也写当前块 / 当前帧，不落模块根。
        p.set_local(key, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set(key, val);
    }
}

/// 按声明种类把值写入对应作用域： - 隐式声明（[Decl::None]，a:值）：函数帧内优先本帧 / 块级作用域， 可更新包级变量（库模块 / 实例根，结构体常量除外）；词库顶层按最近定义处、未定义落模块根（见 [put_var_slot]）； - [Decl::Var] →…
fn put_var(ctx: &ExecCtx, decl: Decl, key: &str, val: Value) {
    if key.trim() == "_" {
        return;
    }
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
            if ctx.val.scope.is_call_frame() {
                ctx.val.scope.set_base_local(key, val);
            } else {
                decl_frame(ctx).set_local(key, val);
            }
        }
        Decl::None => put_var_slot_str(ctx, key, val),
    }
}

/// 带类型标注的写入：先校验再写；不符时报可捕获的类型错误，变量保持原值。
fn put_var_typed(ctx: &ExecCtx, decl: Decl, key: &str, val: Value, ty: Option<&str>) -> bool {
    let Some(raw) = ty else {
        put_var(ctx, decl, key, val);
        return true;
    };
    let parsed = if raw.contains('@') {
        let structs: HashMap<String, crate::types::Type> = ctx
            .dic
            .json_fields
            .iter()
            .map(|(name, fields)| (name.clone(), crate::types::Type::Record(fields.clone())))
            .collect();
        crate::types::parse_type_with_structs(raw, &structs)
    } else {
        crate::types::parse_type(raw)
    };
    let parsed = match parsed {
        Ok(t) => t,
        Err(e) => {
            handle_func_error(
                ctx,
                key,
                &crate::types::encode_error(&format!("变量「{}」类型标注无效：{}", key, e)),
                false,
            );
            return false;
        }
    };
    if let Err(e) = crate::types::check_value(&val, &parsed) {
        handle_func_error(
            ctx,
            key,
            &crate::types::encode_error(&format!("变量「{}」{}", key, e)),
            false,
        );
        return false;
    }
    put_var(ctx, decl, key, val);
    true
}

/// 多值解构 `a,b,c:$函数$`：函数返回 JSON 数组时按顺序写入各变量；缺项写空文本。
fn assign_multi(ctx: &ExecCtx, decl: Decl, keys: &str, call: &str) {
    let names: Vec<&str> = keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let v = runs(ctx, call.trim());
    if ctx.stop() {
        return;
    }
    let items = match &v {
        Value::List(l) | Value::Tuple(l) => Some((**l).clone()),
        Value::Str(s) => match is_json_result(s) {
            Some(Value::List(l)) => Some((*l).clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(items) = items else {
        let mut actual = any_to_string(&v);
        if actual.chars().count() > 40 {
            actual = actual.chars().take(40).collect::<String>() + "…";
        }
        handle_func_error(
            ctx,
            "多值返回",
            &crate::types::encode_error(&format!(
                "多值解构需要函数返回 JSON 数组，实际值「{}」",
                actual
            )),
            false,
        );
        return;
    };
    for (i, name) in names.iter().enumerate() {
        let text = items.get(i).map(any_to_string).unwrap_or_default();
        put_var(ctx, decl, name, Value::Str(text));
    }
}

/// 同值多赋 `a,b,c:值`：右值只求值一次，按普通赋值语义写入每个变量。
fn assign_same(ctx: &ExecCtx, decl: Decl, keys: &str, value: &str) {
    let names: Vec<&str> = keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    // `_` 写入会被丢弃、读不回来，用第一个真实变量求值后再复制。
    let Some(anchor) = names.iter().find(|name| **name != "_") else {
        if let Some(first) = names.first() {
            run_val_set(ctx, first, value, decl);
        }
        return;
    };
    run_val_set(ctx, anchor, value, decl);
    if ctx.stop() {
        return;
    }
    let Some(v) = ctx.val.get(anchor) else {
        return;
    };
    for name in &names {
        if *name != *anchor {
            put_var(ctx, decl, name, v.clone());
        }
    }
}

/// 是否为单行 JSON 数组字面量：`[]` 或顶层含逗号的 `[...]`。
///
/// 单元素 `[x]` 仍按表达式 / 字符串字面量处理（`["文本"]` 是文本，不是列表），
/// 避免改变 `[%变量%]`、`[1]` 这类原有写法。
fn is_json_array_literal(text: &str) -> bool {
    let t = text.trim();
    let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    if inner.trim().is_empty() {
        return true;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// 是否为 Null 字面量表达式：`[空]` 或带空白的 `[ 空 ]`。
fn is_null_literal_expr(s: &str) -> bool {
    s.trim()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .map_or(false, |inner| inner.trim() == "空")
}

pub fn run_val_set(ctx: &ExecCtx, prefix: &str, value: &str, decl: Decl) {
    run_val_set_typed(ctx, prefix, value, decl, None);
}

/// 带类型标注的赋值（`let 名=类型:值`）；`ty` 为 None 时与 [run_val_set] 等价。
pub fn run_val_set_typed(ctx: &ExecCtx, prefix: &str, value: &str, decl: Decl, ty: Option<&str>) {
    if try_runtime_import(ctx, value) {
        return;
    }
    // 任务体 / `#:` 链式语句：`结束执行 <语句>` 按 defer 登记，不当作赋值表达式。
    if let Some(body) = value.trim().strip_prefix("结束执行 ") {
        let body = body.trim();
        if !body.is_empty() {
            crate::defer::push(ctx, body.to_string(), ctx.line());
        }
        return;
    }
    if let Some(raw) = crate::syntax::parse_raw_literal(value) {
        put_var_typed(ctx, decl, prefix, Value::Str(raw), ty);
        return;
    }
    let value = unescape_text(value);
    // 兼容：a: 仍是空文本；要存 Null 必须显式写 a:[空]。
    if is_null_literal_expr(&value) {
        put_var_typed(ctx, decl, prefix, Value::Null, ty);
        return;
    }
    if let Some(v) = addr_of_text(ctx, &value) {
        put_var_typed(ctx, decl, prefix, v, ty);
        return;
    }
    if let Some(name) = value
        .trim()
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
    {
        if !name.is_empty() && !name.contains('%') {
            if let Some(v @ Value::Ptr(_)) = ctx.val.get(name) {
                put_var_typed(ctx, decl, prefix, v, ty);
                return;
            }
        }
    }
    if let Some(rest) = value.trim().strip_prefix('@') {
        // `@名{}`：空结构块的单行写法，等价 `@名`（不带字段覆盖）。
        let rest = match rest.trim().strip_suffix("{}") {
            Some(name)
                if !name.is_empty()
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                name
            }
            _ => rest.trim(),
        };
        // `@%变量%`：复制变量里的对象 / JSON 文本（结构块 `键:@%变量%{ … }` 展开后即此形态）。
        if rest.starts_with('%') && rest.ends_with('%') && rest.len() > 2 {
            let inner = &rest[1..rest.len() - 1];
            if !inner.is_empty()
                && !inner.contains('%')
                && !inner.chars().any(char::is_whitespace)
            {
                let v = val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &Value::Str(rest.to_string()),
                );
                let is_struct = match &v {
                    Value::Map(_) | Value::List(_) | Value::Tuple(_) => true,
                    Value::Str(s) => crate::util::is_json(s),
                    _ => false,
                };
                if is_struct {
                    put_var_typed(ctx, decl, prefix, v, ty);
                    return;
                }
            }
        }
        // `@结构体名`：复制 [JSON] 结构体常量；后续参数按字段声明顺序依次填值。
        let parts = split_struct_args(rest);
        if let Some((name, _)) = parts.first() {
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                if let Some(v) = ctx.val.get(name) {
                    let is_struct = match &v {
                        Value::Map(_) | Value::List(_) | Value::Tuple(_) => true,
                        Value::Str(s) => crate::util::is_json(s),
                        _ => false,
                    };
                    if is_struct {
                        let inst = if parts.len() > 1 {
                            fill_json_struct_fields(ctx, v, name, &parts[1..])
                        } else {
                            v
                        };
                        put_var_typed(ctx, decl, prefix, inst, ty);
                        return;
                    }
                }
                // 模板不在作用域（`$执行词库函数` 不跑目标文件头部，库头部的 `[JSON]名`
                // 就没有登记）：按空对象起步，结构块 `@名{ … }` 展开出来的
                // `_结构N:@名` + `_结构N.键::值` 才能照常建对象。否则整块退化成
                // 文本 `_结构N.键::值@名`，调用方拿到的就不是 JSON 了。
                if parts.len() == 1 {
                    put_var_typed(ctx, decl, prefix, Value::map_empty(), ty);
                    return;
                }
            }
        }
    }
    // 单行 JSON 字面量（`变量:{ … }` / `变量:[ … ]`）：按 JSON 框语义求值，
    // 裸 %名% 保留原类型、带引号的 "%名%"（含 "…%名%…" 内嵌）只注入字符串；类实例等非 JSON 值原样保留。
    // `@` 前缀（`变量:@{…}` / `变量:@[…]`）是显式字面量，与 `变量+:@…` 一致：剥掉 `@` 后按同一套规则求值。
    let trimmed = value.trim();
    let literal = trimmed.strip_prefix('@').map(str::trim).unwrap_or(trimmed);
    let json_literal = (literal.starts_with('{') && literal.ends_with('}'))
        || (literal.starts_with('[') && literal.ends_with(']'));
    if json_literal {
        if let Some(v) = new_json_value(ctx, literal) {
            put_var_typed(ctx, decl, prefix, v, ty);
            return;
        }
    }
    let (rt, stop) = runs_val_typed(ctx, &value, prefix, decl, ty);
    if !stop && !ctx.stop() {
        put_var_typed(ctx, decl, prefix, Value::Str(rt), ty);
    }
}

/// 单行空结构块字面量 `@名{}` 里的结构体名；其它写法返回 None。
fn empty_struct_literal_name(text: &str) -> Option<&str> {
    let name = text.trim().strip_prefix('@')?.strip_suffix("{}")?;
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
}

/// 按 `[JSON]` 名称取一份结构体副本（对象 / 数组 / JSON 文本），其它类型返回 None。
fn struct_copy(ctx: &ExecCtx, name: &str) -> Option<Value> {
    let v = ctx.val.get(name)?;
    match &v {
        Value::Map(_) | Value::List(_) | Value::Tuple(_) => Some(v),
        Value::Str(s) if crate::util::is_json(s) => Some(v),
        _ => None,
    }
}

/// `变量.字段:@…` 右值的结构实例：`@名` / `@名{}` / `@%变量%`。
///
/// 结构块 `键:@名{ … }` 展开成 `变量.键:@名`，这里按结构复制写入字段；
/// 其它写法返回 None，仍走 `$JSON设置` 的文本路径。
fn struct_ref_value(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let rest = text.trim().strip_prefix('@')?.trim();
    if rest.starts_with('%') && rest.ends_with('%') && rest.len() > 2 {
        let name = &rest[1..rest.len() - 1];
        if name.is_empty() || name.contains('%') || name.chars().any(char::is_whitespace) {
            return None;
        }
        let v = ctx.val.get(name)?;
        return match &v {
            Value::Map(_) | Value::List(_) | Value::Tuple(_) => Some(v),
            Value::Str(s) if crate::util::is_json(s) => Some(v),
            _ => None,
        };
    }
    let name = rest.strip_suffix("{}").unwrap_or(rest).trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    struct_copy(ctx, name)
}

/// 裸行 `@结构体名 [参数...]`：直接输出实例（名称必须是当前作用域里的结构体常量）。
/// 用于 `let 临时:@结构体名 参数...` 紧跟 `%临时%` 的等价简写；普通文本里的 `@名字` 不受影响。
fn bare_struct_output(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let rest = text.trim().strip_prefix('@')?;
    if rest.contains(['{', '}']) {
        return None;
    }
    let parts = split_struct_args(rest);
    let (name, _) = parts.first()?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let template = struct_copy(ctx, name)?;
    if parts.len() > 1 {
        Some(fill_json_struct_fields(ctx, template, name, &parts[1..]))
    } else {
        Some(template)
    }
}

/// 拆分 `@结构体名` 后面的参数：返回（去引号后的参数, 是否整段被双引号包住）。
/// 引号参数强制按文本写入，用于替代原构建函数里的 `字段::%参数%`。
fn split_struct_args(s: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut buf = String::new();
    let mut depth = 0i32;
    let mut in_quote = false;
    let mut escaped = false;
    let mut started = false;
    let mut quoted = false;
    for c in s.chars() {
        if in_quote {
            if escaped {
                match c {
                    'n' => buf.push('\n'),
                    't' => buf.push('\t'),
                    '"' => buf.push('"'),
                    '\\' => buf.push('\\'),
                    other => {
                        buf.push('\\');
                        buf.push(other);
                    }
                }
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_quote = false;
            } else {
                buf.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                if !started {
                    started = true;
                    quoted = true;
                } else {
                    buf.push('"');
                }
                in_quote = true;
            }
            '[' | '{' | '(' => {
                depth += 1;
                started = true;
                buf.push(c);
            }
            ']' | '}' | ')' => {
                depth = (depth - 1).max(0);
                started = true;
                buf.push(c);
            }
            _ if c.is_whitespace() && depth == 0 => {
                if started {
                    out.push((std::mem::take(&mut buf), quoted));
                    started = false;
                    quoted = false;
                }
            }
            _ => {
                started = true;
                buf.push(c);
            }
        }
    }
    if escaped {
        buf.push('\\');
    }
    if started {
        out.push((buf, quoted));
    }
    out
}

/// `@结构体名 参数...`：复制结构体常量后，按字段声明顺序把参数填入顶层字段。
/// 带引号参数 / `=` 文本字段按纯文本写入，其余字段按 JSON 值尝试解析。
fn fill_json_struct_fields(
    ctx: &ExecCtx,
    template: Value,
    name: &str,
    args: &[(String, bool)],
) -> Value {
    use crate::types::Type;
    let mut inst = match &template {
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => crate::util::json_to_value(&j),
            Err(_) => template,
        },
        _ => template,
    };
    // 没有字段元数据时，退化为按常量已有键顺序填值（可选字段不会出现）。
    let fields: Vec<(String, Type)> = match ctx.dic.json_fields.get(name) {
        Some(f) => f.clone(),
        None => match &inst {
            Value::Map(m) => m.keys().map(|k| (k.clone(), Type::Any)).collect(),
            _ => Vec::new(),
        },
    };
    for (i, (raw, quoted)) in args.iter().enumerate() {
        let Some((field, field_ty)) = fields.get(i) else {
            break;
        };
        let arg = eval_arg_text(ctx, raw);
        inst = json_set_value_any(
            inst,
            std::slice::from_ref(field),
            &arg,
            *quoted || json_field_is_text(field_ty),
        );
    }
    inst
}

/// 字段是否为纯文本：`=` 声明的字段 / 显式文本类型按文本写入，不做 JSON 解析。
fn json_field_is_text(ty: &crate::types::Type) -> bool {
    match ty {
        crate::types::Type::Text => true,
        crate::types::Type::Optional(inner) => json_field_is_text(inner),
        _ => false,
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

/// 追加值：`@{...}` / `@[...]` 是显式对象 / 数组字面量，剥掉 `@` 后按结构追加；
/// 其余仍按 JSON 文本推断（`{"x":1}` 同样入结构），推断不出就存文本。
///
/// 只有 `+:` 走这里，`+::` 强制文本，不剥 `@`。
fn json_literal_or_text(text: &str) -> Value {
    if let Some(body) = text.strip_prefix('@') {
        // `@` 是显式字面量：`@{…}` / `@[…]` 按结构，`1` / `true` 这类标量也按 JSON 值；
        // 解析不出（`ok` / 变量里的普通文本）就去掉 `@` 存文本。
        return json_value_or_text(body);
    }
    is_json_result(text).unwrap_or_else(|| Value::Str(text.to_string()))
}

/// 整段文本按 JSON 解析成任意值（对象 / 数组 / 数字 / 布尔 / null / 字符串），解析不出返回文本。
fn json_value_or_text(text: &str) -> Value {
    let t = text.trim();
    if t.is_empty() {
        return Value::Str(text.to_string());
    }
    match serde_json::from_str::<serde_json::Value>(t) {
        Ok(v) => crate::util::json_to_value(&v),
        Err(_) => Value::Str(text.to_string()),
    }
}

fn run_simple_assign(ctx: &ExecCtx, v_type: i8, prefix: &str, suffix: &str, decl: Decl) -> bool {
    match v_type {
        1 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_sub(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Ok(None) => {}
                Err(e) => return fail_arith(ctx, e),
            }
        }
        2 | 9 => {
            // `+::` 追加时值一律按纯文本存，不把 `{...}` / `[...]` 解析成 JSON 结构。
            let force_string = v_type == 9;
            // `+:@结构名 参数...`：按结构体模板复制并填值后整体追加，与 `变量:@结构名 参数...` 等价。
            let struct_inst = if force_string {
                None
            } else {
                bare_struct_output(ctx, suffix.trim())
            };
            let is_struct = struct_inst.is_some();
            let right = struct_inst.unwrap_or_else(|| run_num_operand(ctx, suffix));
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            if left.is_tuple() {
                return fail_arith(ctx, "参数组（元组）不可追加".to_string());
            }
            let json_text = match &left {
                Value::Str(s) => Some(s.clone()),
                Value::List(_) | Value::Map(_) => Some(any_to_string(&left)),
                _ => None,
            };
            if let Some(s) = json_text {
                if let Some(j) = is_json_result(&s) {
                    let add = any_to_string(&right);
                    // JSON 对象 / 数组按结构追加，其余仍按文本；`+::` 强制按文本。
                    let add_value = if force_string {
                        Value::Str(add)
                    } else if is_struct {
                        right.clone()
                    } else {
                        json_literal_or_text(&add)
                    };
                    match j {
                        Value::List(l) => {
                            let mut list = (*l).clone();
                            list.push(add_value);
                            if let Ok(js) = serde_json::to_string(&crate::util::value_to_json(
                                &Value::list(list),
                            )) {
                                put_var(ctx, decl, prefix, Value::Str(js));
                                return true;
                            }
                        }
                        Value::Map(m) => {
                            let mut mm = (*m).clone();
                            mm.insert(mm.len().to_string(), add_value);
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
            match num_add(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Err(e) => return fail_arith(ctx, e),
                Ok(None) => {
                    let mut buf = match left {
                        Value::Str(s) => s,
                        other => concat_left_str(&other),
                    };
                    buf.push_str(&any_to_string(&right));
                    put_var(ctx, decl, prefix, Value::Str(buf));
                }
            }
        }
        7 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_mul(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Err(e) => return fail_arith(ctx, e),
                Ok(None) => {
                    if let Some(n) = to_float64(&right) {
                        if n >= 0.0 {
                            match crate::limits::repeat_str(&concat_left_str(&left), n as usize) {
                                Ok(text) => put_var(ctx, decl, prefix, Value::Str(text)),
                                Err(e) => return fail_arith(ctx, e),
                            }
                        }
                    }
                }
            }
        }
        8 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_div(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Ok(None) => {}
                Err(e) => return fail_arith(ctx, e),
            }
        }
        5 => {
            put_var(ctx, decl, prefix, Value::Str(suffix.to_string()));
        }
        10 => {
            // `变量:new $类名 参数...$`：右值整段是构造调用。
            let Some(mut parts) = whole_call_args(suffix.trim()) else {
                return false;
            };
            parts.insert(0, "new".to_string());
            let args = Args::from_strings(parts);
            match new_class_instance(ctx, &args, false) {
                Ok(v) => put_var(ctx, decl, prefix, v),
                Err(e) => {
                    let text = handle_func_error(ctx, "new", &e.message, false);
                    put_var(ctx, decl, prefix, Value::Str(text));
                }
            }
        }
        _ => return false,
    }
    true
}

pub fn json_set_value(data: Value, keys: &[String], dvalue: &str, str_: bool) -> Value {
    json_set_value_any(data, keys, &Value::Str(dvalue.to_string()), str_)
}

/// 同 [json_set_value]，但值可以是真实结构（原样 JSON 框 / 类实例等）： 非字符串值按原值写入，字符串仍按 str_ 决定是否解析为 JSON。
pub fn json_set_value_any(data: Value, keys: &[String], dvalue: &Value, str_: bool) -> Value {
    if keys.is_empty() {
        return data;
    }
    let leaf = || json_leaf_value(dvalue, str_);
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
                mm.insert(
                    key.clone(),
                    json_set_value_any(child, &keys[1..], dvalue, str_),
                );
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

/// 写入 / 追加用的叶子值：`str_` 强制文本，字符串按 JSON 解析（解析不出退回文本）。
fn json_leaf_value(dvalue: &Value, str_: bool) -> Value {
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
}

/// 同 [json_set_value_any]，但把值追加进路径末端：字段不存在时新建单元素数组，
/// 已有数组 push、对象按数字键追加、文本按文本拼接。
pub fn json_append_value_any(data: Value, keys: &[String], dvalue: &Value, str_: bool) -> Value {
    if keys.is_empty() {
        return data;
    }
    let leaf = json_leaf_value(dvalue, str_);
    match &data {
        Value::Map(m) => {
            let mut mm = (**m).clone();
            let key = &keys[0];
            if keys.len() == 1 {
                let cur = mm.get(key).cloned().unwrap_or(Value::Null);
                mm.insert(key.clone(), json_append_into(cur, leaf));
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
                mm.insert(
                    key.clone(),
                    json_append_value_any(child, &keys[1..], dvalue, str_),
                );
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
                    let cur = std::mem::replace(&mut list[idx], Value::Null);
                    list[idx] = json_append_into(cur, leaf);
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
                    list[idx] = json_append_value_any(child, &keys[1..], dvalue, str_);
                }
                return Value::list(list);
            }
            data.clone()
        }
        _ => data.clone(),
    }
}

/// 追加到已有值：数组 push、对象按数字键插入、文本拼接；空值新建单元素数组。
fn json_append_into(cur: Value, add: Value) -> Value {
    match cur {
        Value::Null => Value::list(vec![add]),
        Value::List(l) => {
            let mut list = (*l).clone();
            list.push(add);
            Value::list(list)
        }
        Value::Map(m) => {
            let mut mm = (*m).clone();
            mm.insert(mm.len().to_string(), add);
            Value::map(mm)
        }
        other => Value::Str(format!(
            "{}{}",
            any_to_string(&other),
            any_to_string(&add)
        )),
    }
}

/// 原样 JSON 框：解析成真实结构（Map / List / Int / …），占位符按变量值填入。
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

/// 内部哨兵串：字符串外的 %变量% 先换成它在 injected 里的下标（保持 JSON 合法）。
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

/// 扫描 JSON 文本，把字符串外的 %变量% 换成哨兵串，变量值另存进 injected； 解析后再回填，从而能保留类实例 / 指针等非 JSON 值。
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
        None => Value::Str(format!("%{}%", name)),
    }
}

/// 解析后回填哨兵（不带引号的类型注入）与字符串内 "%变量%" / "s%变量%"（字符串注入）。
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
            if let Some(key) = json_placeholder_key(&s, "s%") {
                if let Some(raw) = val.get(key) {
                    return Value::Str(any_to_string(&raw));
                }
                return Value::Str(s);
            }
            // 字符串内嵌 `%变量%`（如 `"ok %a%"`）按变量文本替换；变量不存在时保留原样。
            if s.contains('%') {
                return Value::Str(interpolate_json_string(&s, val));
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

/// 原样 JSON 框的文本形态（结构序列化为 JSON 文本）。
pub fn new_json(ctx: &ExecCtx, json_str: &str) -> String {
    match new_json_value(ctx, json_str) {
        Some(v) => any_to_string(&v),
        None => "error".to_string(),
    }
}

/// 原样 JSON 框里的 "%变量%" / "s%变量%" 占位：取出变量名。
fn json_placeholder_key<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.strip_prefix(prefix)?.strip_suffix('%')
}

/// 替换字符串内嵌的 `%变量%`（含纯占位）；变量不存在时保留原样。
fn interpolate_json_string(s: &str, val: &DicVal) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(off) = chars[i + 1..].iter().position(|&c| c == '%') {
                let name: String = chars[i + 1..i + 1 + off].iter().collect();
                if valid_placeholder_name(&name) {
                    if let Some(v) = val.get(&name) {
                        out.push_str(&any_to_string(&v));
                        i += off + 2;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 模式绑定文本转 Nebula 值：数字/布尔/null 还原为类型值，其余保留文本。
fn bound_value(text: &str) -> Value {
    if let Ok(i) = text.parse::<i64>() {
        return Value::Int(i);
    }
    if let Ok(f) = text.parse::<f64>() {
        return Value::Float(f);
    }
    match text {
        "真" => Value::Bool(true),
        "假" => Value::Bool(false),
        "空" => Value::Null,
        _ => Value::Str(text.to_string()),
    }
}

impl<'a> Runtime for Interp<'a> {
    fn line(&mut self, line: i64, text: &str, lower: Option<&LowerPlan>) -> String {
        self.ctx.set_line(line);
        if self.ctx.stop() {
            return String::new();
        }
        // 裸行 `@结构体名 参数...`：等价 `let 临时:@结构体名 参数...` + `%临时%`，直接输出实例。
        if let Some(v) = bare_struct_output(self.ctx, text) {
            return any_to_string(&v);
        }
        run_leaf(self.ctx, line, text, lower)
    }

    fn return_line(&mut self, line: i64, text: &str) -> String {
        self.ctx.set_line(line);
        if self.ctx.stop() {
            return String::new();
        }
        // `@结构体名 参数...` 直接输出 / 返回实例（与裸行输出同一套解析）。
        if let Some(v) = bare_struct_output(self.ctx, text) {
            return any_to_string(&v);
        }
        // `返回 @名{}`：空结构块的单行写法，等价 `返回 @名{` 换行 `}`。
        if let Some(name) = empty_struct_literal_name(text) {
            if let Some(v) = struct_copy(self.ctx, name) {
                return any_to_string(&v);
            }
        }
        // 字节值（画布快照、读文件等）原样登记，调用方按字节返回；其余照旧转文本。
        let v = runs_any(self.ctx, text);
        if let Value::Bytes(b) = &v {
            self.ctx.sys.set_ret_bytes(b.clone());
        }
        any_to_string(&v)
    }

    fn append(&mut self, s: &str) {
        if !crate::quota::add_output(s.len()) {
            self.ctx.set_stop(true);
            return;
        }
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

    fn cover(&mut self, line: i64, _pc: usize) {
        crate::coverage::hit(self.ctx.owner.as_deref(), line);
        if !crate::debug::attached() {
            return;
        }
        let path = current_dic_path(self.ctx);
        crate::debug::on_line_with(&path, line, Some(&crate::debug_vars::CtxHost(self.ctx)));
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

    fn tick(&mut self) -> bool {
        if crate::quota::tick(1) {
            true
        } else {
            self.ctx.set_stop(true);
            false
        }
    }

    fn halt(&mut self) {
        self.ctx
            .sys
            .halted
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.ctx.set_stop(true);
    }

    fn defer(&mut self, text: &str, line: i64) {
        crate::defer::push(self.ctx, text.to_string(), line);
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

    fn match_pattern(&mut self, subject: &str, pattern: &str) -> bool {
        let Ok(pat) = crate::pattern::parse_pattern(pattern) else {
            return false;
        };
        let mut binds = std::collections::HashMap::new();
        let Ok(true) = crate::pattern::match_value(&pat, subject, &mut binds) else {
            return false;
        };
        self.ctx.val.scope.push_scope();
        for (name, text) in binds {
            self.ctx.val.scope.set(&name, bound_value(&text));
        }
        true
    }

    fn match_unbind(&mut self) {
        self.ctx.val.scope.pop_scope();
    }

    fn assign_int_fast(&mut self, id: u32, v_type: i8, arg: i64) -> bool {
        if v_type == 2 {
            match self.ctx.val.get_id(id) {
                Some(Value::Str(s)) if crate::util::is_json_result(&s).is_some() => return false,
                Some(Value::List(_)) | Some(Value::Tuple(_)) | Some(Value::Map(_)) => return false,
                _ => {}
            }
        }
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
            if matches!(v_type, 1 | 2 | 7) {
                handle_func_error(self.ctx, "算术", &arith_overflow(), false);
                return true;
            }
        }
        let left = self.ctx.val.get_id(id).unwrap_or(Value::Null);
        let right = Value::Int(arg);
        match v_type {
            1 => match num_sub(&left, &right) {
                Ok(Some(res)) => {
                    put_var_slot(self.ctx, id, res);
                    true
                }
                Ok(None) => true,
                Err(e) => fail_arith(self.ctx, e),
            },
            2 => match num_add(&left, &right) {
                Ok(Some(res)) => {
                    put_var_slot(self.ctx, id, res);
                    true
                }
                Err(e) => fail_arith(self.ctx, e),
                Ok(None) => {
                    let mut buf = match left {
                        Value::Str(s) => s,
                        other => concat_left_str(&other),
                    };
                    buf.push_str(&arg.to_string());
                    put_var_slot(self.ctx, id, Value::Str(buf));
                    true
                }
            },
            7 => match num_mul(&left, &right) {
                Ok(Some(res)) => {
                    put_var_slot(self.ctx, id, res);
                    true
                }
                Err(e) => fail_arith(self.ctx, e),
                Ok(None) => {
                    if arg >= 0 {
                        match crate::limits::repeat_str(&concat_left_str(&left), arg as usize) {
                            Ok(text) => put_var_slot(self.ctx, id, Value::Str(text)),
                            Err(e) => return fail_arith(self.ctx, e),
                        }
                    }
                    true
                }
            },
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
        let v = crate::template::render_segments(
            &self.ctx.val.scope,
            Some(&self.ctx.val.root()),
            &plan.segs,
        );
        let s = any_to_string(&v);
        if !s.is_empty() {
            if let Value::Bytes(b) = &v {
                self.ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            }
        }
        s
    }

    fn call_fast(&mut self, args: &crate::inputs::Args, slots: &[Option<u32>]) -> String {
        let v = match funcs_impl(self.ctx, args, slots, true) {
            Ok(v) => v,
            Err(e) => Value::Str(e.message),
        };
        let s = match &v {
            Value::Str(s) => s.clone(),
            Value::Null => String::new(),
            other => any_to_string(other),
        };
        if let Value::Bytes(b) = &v {
            if !s.is_empty() {
                self.ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            }
        }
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
        match funcs_impl(self.ctx, args, slots, true) {
            Ok(Value::Str(s)) => put_var_slot(self.ctx, id, Value::Str(s)),
            Ok(other) => put_var_slot(self.ctx, id, other),
            Err(e) => put_var_slot(self.ctx, id, Value::Str(e.message)),
        }
        true
    }

    fn func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String {
        func_block(self.ctx, text, lines, line_nums)
    }

    fn try_block(
        &mut self,
        text: &str,
        lines: &[String],
        line_nums: &[i64],
        finally_lines: &[String],
        finally_line_nums: &[i64],
    ) -> String {
        try_block(
            self.ctx,
            text,
            lines,
            line_nums,
            finally_lines,
            finally_line_nums,
        )
    }

    fn tx_block(
        &mut self,
        text: &str,
        lines: &[String],
        line_nums: &[i64],
        commit_lines: &[String],
        commit_line_nums: &[i64],
        rollback_lines: &[String],
        rollback_line_nums: &[i64],
        rollback_var: &str,
    ) -> String {
        tx_block(
            self.ctx,
            text,
            lines,
            line_nums,
            commit_lines,
            commit_line_nums,
            rollback_lines,
            rollback_line_nums,
            rollback_var,
        )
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

    fn val_text_block(&mut self, text: &str, lines: &[String], mode: i64) -> String {
        val_text_block(self.ctx, text, lines, mode)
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

/// JSON 点路径的基座：类实例（`类名` 指向自己 / `实例` 变量）时，第一段键是实例字段，
/// 返回字段底层值、剩余键与写回目标；普通变量原样返回。
fn json_member_base(
    ctx: &ExecCtx,
    base: &str,
    keys: Vec<String>,
) -> Option<(
    Value,
    Vec<String>,
    Option<(Arc<crate::model::ClassInstance>, String)>,
)> {
    let (val, owner) = match ctx.val.get(base) {
        Some(Value::Class(ci)) => {
            let first = keys.first()?.clone();
            let cur = ci.local_value.get_raw(&first).unwrap_or(Value::Null);
            (cur, Some((ci, first)))
        }
        Some(v) => (v, None),
        None => {
            let inst = ctx.val.scope.self_class()?;
            if base != crate::model::SELF
                && !crate::model::instance_named(&ctx.dic.class, &inst, base)
            {
                return None;
            }
            let first = keys.first()?.clone();
            let cur = inst.local_value.get_raw(&first).unwrap_or(Value::Null);
            (cur, Some((inst, first)))
        }
    };
    let rest = if owner.is_some() {
        keys[1..].to_vec()
    } else {
        keys
    };
    Some((val, rest, owner))
}

/// 成员赋值右值：按普通赋值语义求值（`@` 复制 / `[算式]` / `::` 纯文本等）。
/// `seed` 为复合赋值的起点值。返回 None 表示求值中已触发停止，调用方直接收尾。
fn eval_member_assign(
    ctx: &ExecCtx,
    line: i64,
    op: &str,
    rhs: &str,
    seed: Option<Value>,
) -> Option<Value> {
    if let Some(s) = seed {
        ctx.val.scope.set(MEMBER_TEMP, s);
    }
    let synthesized = format!("{MEMBER_TEMP}{op}{rhs}");
    run_leaf(ctx, line, &synthesized, None);
    let v = ctx.val.get(MEMBER_TEMP).unwrap_or(Value::Null);
    ctx.val.scope.remove_key(MEMBER_TEMP);
    if let Some(module) = ctx.val.scope.nearest_module() {
        module.remove_key(MEMBER_TEMP);
    }
    if ctx.stop() {
        return None;
    }
    Some(v)
}

/// 运行期 `$引入 <目标>$`（正文 / 任务体，如 `_#:$引入 %库%$`）：
/// 编译库入口并执行初始化、登记广播函数；头部 `$引入` 仍走编译期合并。
fn try_runtime_import(ctx: &ExecCtx, text: &str) -> bool {
    let text = text.trim();
    if !text.starts_with("$引入 ") || !text.ends_with('$') {
        return false;
    }
    let Some((_, raw)) = crate::syntax::parse_import_line(text) else {
        return false;
    };
    let target = any_to_string(&runs(ctx, &raw));
    let target = target.trim();
    if target.is_empty() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(e) = crate::startup::import_library_runtime(target) {
        handle_func_error(ctx, "引入", &e.message, false);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = target;
        handle_func_error(ctx, "引入", "运行期引入不支持当前平台", false);
    }
    true
}

/// 执行一条叶子语句，返回该行产生的输出文本。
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

    if try_runtime_import(ctx, text) {
        return String::new();
    }

    // `结束执行 <语句>`：登记到当前执行边界的 defer（函数 / 词条 / 函数框结束或报错时执行）。
    if let Some(body) = text.strip_prefix("结束执行 ") {
        let body = body.trim();
        if !body.is_empty() {
            crate::defer::push(ctx, body.to_string(), line);
        }
        return String::new();
    }

    let assign = crate::syntax::lex_assign(text);
    let decl = assign.as_ref().map(|a| a.decl).unwrap_or(Decl::None);
    let (vt, mut vp, vs) = match &assign {
        Some(a) => (a.op.v_type(), a.key.clone(), a.value.clone()),
        None => (0, String::new(), String::new()),
    };
    if decl != Decl::None && vp.contains('%') {
        vp = any_to_string(&runs(ctx, &unescape_text(&vp)));
    }

    if vt != 0 && vt != 6 {
        if run_simple_assign(ctx, vt, &vp, &vs, decl) {
            return String::new();
        }
    }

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

    // `_#: 语句`：创建任务对象并立即执行、丢弃句柄；任务体不打印结果
    // （等价 `异步=任务:语句` + `_:$任务.执行$`，但一行写完且不落变量）。
    if let Some(body) = text.strip_prefix("_#:") {
        let body = body.trim();
        if !body.is_empty() {
            let task = create_task(ctx, Decl::None, "_", body);
            let _ = task.execute();
            return String::new();
        }
    }

    if text.starts_with("https://") || text.starts_with("http://") {
        let res = any_to_string(&runs(ctx, text));
        if ctx.stop() {
            return String::new();
        }
        return res;
    }

    // `.变量:值`：显式写库作用域变量（最近模块，普通词库为实例根）；类内同样写库作用域，
    // 写自己的成员用类名：`类名.成员:值`（见下方成员赋值）。
    if let Some(a) = crate::syntax::lex_dot_assign(text) {
        let module = ctx
            .val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root());
        // 复合赋值以库作用域里的当前值为起点。
        if matches!(
            a.op,
            AssignOp::Dec
                | AssignOp::Inc
                | AssignOp::IncRawText
                | AssignOp::Mul
                | AssignOp::Div
        ) {
            if let Some(cur) = module.get(&a.key) {
                ctx.val.scope.set(MEMBER_TEMP, cur);
            }
        }
        let synthesized = match a.op {
            AssignOp::New => format!("{MEMBER_TEMP}:new {}", a.value),
            op => format!("{MEMBER_TEMP}{}{}", op.text(), a.value),
        };
        run_leaf(ctx, line, &synthesized, None);
        if ctx.stop() {
            return String::new();
        }
        let v = ctx.val.get(MEMBER_TEMP).unwrap_or(Value::Null);
        ctx.val.scope.remove_key(MEMBER_TEMP);
        module.remove_key(MEMBER_TEMP);
        module.set_raw(&a.key, v);
        return String::new();
    }

    // 成员赋值：`字段.名:值` 在类内直写底层存储（不触发写块，防递归）；
    // `类名.名:值` 在类内写当前实例；`对象.名:值` 写该实例（有写块时触发写块）。
    if let Some(idx) = text.find(':') {
        if idx > 1 && !text.starts_with('.') {
            let mut lhs = text[..idx].trim();
            // 复合赋值：`对象.成员+:值` / `-:` / `*:` / `/:`（成员数组块追加也用它）。
            let comb = match lhs.chars().last() {
                Some(c @ ('+' | '-' | '*' | '/')) => {
                    lhs = lhs[..lhs.len() - 1].trim_end();
                    Some(c)
                }
                _ => None,
            };
            if let Some(dot) = lhs.find('.') {
                let base = &lhs[..dot];
                let member = &lhs[dot + 1..];
                let plain =
                    |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
                if plain(base) && plain(member) {
                    let raw = text[idx..].starts_with("::");
                    let rhs = if raw {
                        &text[idx + 2..]
                    } else {
                        &text[idx + 1..]
                    };
                    let op = match (comb, raw) {
                        (Some('+'), true) => "+::",
                        (Some('+'), false) => "+:",
                        (Some('-'), _) => "-:",
                        (Some('*'), _) => "*:",
                        (Some('/'), _) => "/:",
                        (None, true) => "::",
                        _ => ":",
                    };
                    let self_inst = ctx.val.scope.self_class();
                    let is_field = base == "字段";
                    let named = match ctx.val.get(base) {
                        Some(Value::Class(c)) => Some(c),
                        _ => None,
                    };
                    let is_self = base == crate::model::SELF
                        || (!is_field
                            && self_inst
                                .as_ref()
                                .map(|i| crate::model::instance_named(&ctx.dic.class, i, base))
                                .unwrap_or(false));
                    let target = if is_field || is_self {
                        self_inst.clone()
                    } else {
                        named
                    };
                    if let Some(inst) = target {
                        // 复合赋值以成员当前值为起点。
                        let seed = || {
                            comb.map(|_| inst.local_value.get_raw(member).unwrap_or(Value::Null))
                        };
                        // 类内写自己的字段是直写（与 `字段.` 相同，不触发写块）；外部实例写才触发写块。
                        if is_field || is_self {
                            let Some(v) = eval_member_assign(ctx, line, op, rhs, seed()) else {
                                return String::new();
                            };
                            inst.local_value.set_field(member, v);
                            return String::new();
                        }
                        if let Some(acc) = inst.local_value.prop(member) {
                            let Some(lines) = acc.write else {
                                return format!("属性不可写（只读）：{}", member);
                            };
                            let Some(v) = eval_member_assign(ctx, line, op, rhs, seed()) else {
                                return String::new();
                            };
                            if inst.local_value.in_accessor() {
                                inst.local_value.set_field(member, v);
                                return String::new();
                            }
                            let vtxt = any_to_string(&v);
                            let temp = Val::arc();
                            temp.set_self_class(Some(inst.clone()));
                            temp.set("值", v);
                            let child = ctx.child(temp, false);
                            inst.local_value.enter_accessor();
                            for (i, ln) in lines.iter().enumerate() {
                                let no = acc.write_lines.get(i).copied().unwrap_or(0);
                                let rendered = ln.replace("%值%", &vtxt);
                                dic_run_line(&child, std::slice::from_ref(&rendered), &[no]);
                            }
                            inst.local_value.leave_accessor();
                            return String::new();
                        }
                        // 外部实例的普通字段仍只支持写块，缺写块时明确报错而不是静默丢弃。
                        return format!("字段不可写（无写块）：{}", member);
                    }
                }
            }
        }
    }

    // JSON 成员赋值：`变量.字段:值` 按点路径写 JSON（等价 `$JSON设置 %变量% 字段 值$`）；
    // `变量.字段::值` 按字符串写（等价 `$JSON设置文本`）。
    // 基座是类实例（`类名` 指向自己 / `实例` 变量）时，第一段键落到实例字段。
    if let Some((base, path, value_at, str_)) = crate::syntax::json_member_write_path(text) {
        let keys: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        if let Some((base_val, keys, owner)) = json_member_base(ctx, base, keys) {
            if matches!(&base_val, Value::Tuple(_)) {
                fail_arith(ctx, "参数组（元组）不可修改".to_string());
                return String::new();
            }
            let json_text = match &base_val {
                Value::Str(s) => Some(s.clone()),
                Value::List(_) | Value::Map(_) => Some(crate::util::any_to_string(&base_val)),
                _ => None,
            };
            if let Some(txt) = json_text {
                if let Some(j) = is_json_result(&txt) {
                    let raw = &text[value_at..];
                    // 结构块 `键:@名{ … }` 展开成 `变量.键:@名`：这里复制结构写入字段，
                    // 不能按普通文本存（否则字段会变成字面量 "@名"）。
                    let j2 = match struct_ref_value(ctx, raw) {
                        Some(v) => json_set_value_any(j, &keys, &v, str_),
                        None => {
                            let v = any_to_string(&runs_any(ctx, raw));
                            json_set_value(j, &keys, &v, str_)
                        }
                    };
                    match owner {
                        Some((inst, member)) => {
                            inst.local_value
                                .set_field(&member, Value::Str(any_to_string(&j2)))
                        }
                        None => put_var(ctx, Decl::None, base, Value::Str(any_to_string(&j2))),
                    }
                    return String::new();
                }
            }
        }
    }

    // JSON 成员追加：`变量.字段+:值` 把值追加进字段数组（字段不存在时新建数组），
    // `变量.字段+::值` 按纯文本追加；`@名` / `@%变量%` 右值按结构副本追加。
    if let Some((base, path, value_at, str_)) = crate::syntax::json_member_append_path(text) {
        let keys: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        if let Some((base_val, keys, owner)) = json_member_base(ctx, base, keys) {
            if matches!(&base_val, Value::Tuple(_)) {
                fail_arith(ctx, "参数组（元组）不可修改".to_string());
                return String::new();
            }
            let json_text = match &base_val {
                Value::Str(s) => Some(s.clone()),
                Value::List(_) | Value::Map(_) => Some(crate::util::any_to_string(&base_val)),
                _ => None,
            };
            if let Some(txt) = json_text {
                if let Some(j) = is_json_result(&txt) {
                    let raw = &text[value_at..];
                    let add = if str_ {
                        Value::Str(any_to_string(&runs_any(ctx, raw)))
                    } else {
                        match struct_ref_value(ctx, raw) {
                            Some(v) => v,
                            None => json_literal_or_text(&any_to_string(&runs_any(ctx, raw))),
                        }
                    };
                    let j2 = json_append_value_any(j, &keys, &add, str_);
                    match owner {
                        Some((inst, member)) => {
                            inst.local_value
                                .set_field(&member, Value::Str(any_to_string(&j2)))
                        }
                        None => put_var(ctx, Decl::None, base, Value::Str(any_to_string(&j2))),
                    }
                    return String::new();
                }
            }
        }
    }

    if vt == 6 {
        // 声明式类型标注（`let 名=类型:值`）；`let 名=类型:` 只声明、不校验空值。
        let typed = assign.as_ref().and_then(|a| a.ty.as_deref());
        // 多值赋值：右值整段 `$...$` 按 JSON 数组解构（a,b,c:$函数$）；
        // 其余右值（a,b,c:0）为同值多赋，右值只求值一次后写入每个变量。
        if vp.contains(',') {
            let call = vs.trim();
            if call.len() > 2 && call.starts_with('$') && call.ends_with('$') {
                assign_multi(ctx, decl, &vp, &vs);
            } else {
                assign_same(ctx, decl, &vp, &vs);
            }
            return String::new();
        }
        // 原始字面量必须最先处理：内容里的 >>> / -> / [ ] 都不参与后续语法拆分。
        if !vp.is_empty() {
            if let Some(raw) = crate::syntax::parse_raw_literal(&vs) {
                put_var_typed(ctx, decl, &vp, Value::Str(raw), typed);
                return String::new();
            }
        }
        // `异步=变量:语句` 创建任务对象；独立的 `#: 语句` 行仍是上面的异步打印语义。
        if let Some(body) = vs.trim_start().strip_prefix("#:") {
            if !vp.is_empty() {
                create_task(ctx, decl, &vp, body);
                return String::new();
            }
        }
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
                run_val_set_typed(ctx, &vp, &chain_part, decl, typed);
            }
            return String::new();
        }
        if is_null_literal_expr(&vs) {
            put_var_typed(ctx, decl, &vp, Value::Null, typed);
            return String::new();
        }
        if vs.starts_with('[') && vs.ends_with(']') {
            // 空数组 / 顶层带逗号的数组按 JSON 数组字面量存真实 List；
            // 其余 `[表达式]` 仍走算术求值（单元素 `["文本"]` 是字符串字面量）。
            if is_json_array_literal(&vs) {
                if let Some(v) = new_json_value(ctx, &vs) {
                    put_var_typed(ctx, decl, &vp, v, typed);
                    return String::new();
                }
            }
            let c = count_text(ctx, &any_to_string(&runs(ctx, &vs)));
            put_var_typed(ctx, decl, &vp, c, typed);
            return String::new();
        }
        run_val_set_typed(ctx, &vp, &vs, decl, typed);
        return String::new();
    }

    // 原始字面量输出行：整行按字面量打印，不做 %var% / $fn$ / [算术] 求值。
    if let Some(raw) = crate::syntax::parse_raw_literal(text) {
        return raw;
    }

    if let Some(plan) = lower {
        let v = crate::template::render_segments(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &plan.segs,
        );
        let s = any_to_string(&v);
        if !s.is_empty() {
            if let Value::Bytes(b) = &v {
                ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            }
        }
        return s;
    }
    if !text.contains('%') && !text.contains('$') && !text.contains('[') && !text.contains('\\') {
        return text.to_string();
    }
    let text = unescape_text(text);
    let v = runs(ctx, &text);
    let res = any_to_string(&v);
    if !res.is_empty() {
        if let Value::Bytes(b) = &v {
            ctx.sys.set_last_out_bytes(res.clone(), b.clone());
        }
    }
    if ctx.stop() {
        return String::new();
    }
    res
}

/// 异步执行 #: 体：复制调用方局部变量表后在池工作线程内逐段写回子词库 #，全部执行完后把 # 打印到终端。不阻塞调用方，结果不回写调用方变量表。
/// 提交到 [crate::pool] 有界线程池；队列满或池已关闭时抛可 try 捕获的「并发上限」错误。

fn spawn_async_val_chain(ctx: &ExecCtx, parts: Vec<String>) {
    let val = ctx.val.scope.clone_deep();
    val.set_call_frame(true);
    let child = ctx.child(val, ctx.trigger);
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runner::lib_module_get);
    // 异步线程不继承父线程的 thread-local，必须显式把沙箱态与执行配额带过去。
    let sandboxed = ctx.dic.sandboxed();
    let quota = crate::quota::current();
    // 异步线程不共享父 SysState，但必须继承完整取消链，否则二级异步会丢掉最初的令牌。
    let mut cancel_tokens = crate::cancel::tokens();
    if !cancel_tokens
        .iter()
        .any(|token| Arc::ptr_eq(token, &ctx.sys.cancel))
    {
        cancel_tokens.push(ctx.sys.cancel.clone());
    }
    // 异步线程有独立栈和独立的 CALL_DEPTH，但必须继承父线程生效的层级上限。
    let depth_limit = crate::quota::effective_max_call_depth();
    // 租户作用域同样不跨线程，必须显式带入，否则异步写文件会落到应用根。
    let tenant = crate::tenant::current();
    // 会话作用域（WS 注入的 ws / 访问数据）也是线程局部的：按创建时的快照带进任务线程。
    let session = crate::value::session_scope_snapshot();
    let body = move || {
        let _session = session
            .as_ref()
            .map(|vars| crate::value::enter_session_scope(vars.clone()));
        let _tenant = tenant.clone().map(crate::tenant::enter);
        let _inherit = crate::sandbox::enter_inherit(sandboxed);
        let _quota = quota.as_ref().map(|q| crate::quota::enter(q.clone()));
        let _depth = crate::quota::enter_depth_limit(depth_limit);
        let _cancel = crate::cancel::enter_tokens(cancel_tokens);
        if let Some(m) = module {
            child.val.scope.set_parent(Some(m));
        }
        let defer_scope = crate::defer::enter();
        for part in parts {
            if part.is_empty() {
                continue;
            }
            run_val_set(&child, "#", &part, Decl::None);
        }
        let defer_out = defer_scope.finish();
        let mut s = any_to_string(&child.val.scope.get("#").unwrap_or(Value::Null));
        s.push_str(&defer_out);
        if !s.is_empty() {
            println!("{}", escape_control_chars(&s));
        }
    };
    if let Err(e) = crate::pool::submit_global(body) {
        // 池拒绝（队列满/已关闭）时不能静默丢弃异步体，按普通运行时错误上抛。
        handle_func_error(ctx, "异步", &e, false);
    }
}

/// 创建任务对象（`异步=变量:语句` / `异步=变量:函数名`）：只保存任务体，不立即执行；
/// 调用 `$变量.执行$` 时才提交线程池。继承规则与异步 `#:` 一致（沙箱态、执行配额、调用深度、完整取消链、会话作用域）。
fn create_task(ctx: &ExecCtx, decl: Decl, key: &str, body: &str) -> Arc<crate::task::TaskHandle> {
    // `异步=变量:语句` 里的空格只是排版，任务体两侧和 `>>>` 分段两侧都去掉空白。
    let body = body.trim();
    let parts: Vec<String> = if body.contains(">>>") && is_json_result(body).is_none() {
        split_val_chain(body)
            .into_iter()
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect()
    } else {
        vec![body.to_string()]
    };
    let val = ctx.val.scope.clone_deep();
    val.set_call_frame(true);
    let mut child = ctx.child(val, ctx.trigger);
    // 取消令牌必须在 move 之前写进子上下文：线程内的 run_leaf、$延迟$ 都看 sys.cancel。
    let token = Arc::new(AtomicBool::new(false));
    child.sys = Arc::new(SysState {
        stop: AtomicBool::new(false),
        halted: AtomicBool::new(false),
        in_try: AtomicBool::new(false),
        no_func: AtomicBool::new(false),
        ret_bytes: Mutex::new(None),
        last_out_bytes: Mutex::new(None),
        cancel: token.clone(),
    });
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runner::lib_module_get);
    let sandboxed = ctx.dic.sandboxed();
    let quota = crate::quota::current();
    let mut cancel_tokens = crate::cancel::tokens();
    if !cancel_tokens
        .iter()
        .any(|token| Arc::ptr_eq(token, &ctx.sys.cancel))
    {
        cancel_tokens.push(ctx.sys.cancel.clone());
    }
    cancel_tokens.push(token.clone());
    let depth_limit = crate::quota::effective_max_call_depth();
    let tenant = crate::tenant::current();
    // 会话作用域同样是线程局部的：按任务创建时的快照带进执行线程，
    // 这样任务体（含它调用的函数）里 `%ws%` / `%访问数据%` 仍可读。
    let session = crate::value::session_scope_snapshot();
    let stop_token = token.clone();
    let handle = crate::task::TaskHandle::new(
        token.clone(),
        Box::new(move || {
            let _session = session
                .as_ref()
                .map(|vars| crate::value::enter_session_scope(vars.clone()));
            let _tenant = tenant.clone().map(crate::tenant::enter);
            let _inherit = crate::sandbox::enter_inherit(sandboxed);
            let _quota = quota.as_ref().map(|q| crate::quota::enter(q.clone()));
            let _depth = crate::quota::enter_depth_limit(depth_limit);
            let _cancel = crate::cancel::enter_tokens(cancel_tokens);
            if let Some(m) = module {
                child.val.scope.set_parent(Some(m));
            }
            // 子作用域是父作用域的深拷贝，先清掉可能残留的报错，避免把旧错误当成本次失败。
            child.val.scope.set("报错", Value::Str(String::new()));
            let defer_scope = crate::defer::enter();
            for part in &parts {
                if part.is_empty() {
                    continue;
                }
                run_val_set(&child, "#", part, Decl::None);
                if child.stop() {
                    break;
                }
            }
            // 任务体结束（含报错 / 取消）都执行 `结束执行` 登记的动作。
            let defer_out = defer_scope.finish();
            if stop_token.load(Ordering::SeqCst) {
                return crate::task::TaskOutcome::cancelled();
            }
            if child.stop() {
                let error = match child.val.scope.get("报错") {
                    Some(Value::Error(e)) => e.text(),
                    Some(Value::Str(s)) if !s.is_empty() => s,
                    _ => String::new(),
                };
                return crate::task::TaskOutcome::failed(if error.is_empty() {
                    "任务执行失败".to_string()
                } else {
                    error
                });
            }
            let mut out = any_to_string(&child.val.scope.get("#").unwrap_or(Value::Null));
            out.push_str(&defer_out);
            crate::task::TaskOutcome::success(out)
        }),
    );
    put_var(ctx, decl, key, Value::Task(handle.clone()));
    handle
}

/// SplitValChain：按 >>> 分割（跳过 $...$ 内部）。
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

fn var_new_json_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    let (_, var_name, suffix) = val_text_test(text);
    let prefix = if suffix == "[" { "[" } else { "{" };
    let mut b = prefix.to_string();
    let mut depth = 1i32;
    let store = |ctx: &ExecCtx, b: &str| {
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

fn val_text_block(ctx: &ExecCtx, text: &str, lines: &[String], mode: i64) -> String {
    // 去缩进位（mode & 2）已在语法归一化阶段应用，正文行就是最终缩进；这里只关心原文位。
    let raw = mode & 1 != 0;
    let (op, vp, vs) = val_text_test(text);
    let (var_name, open) =
        if op == Some(AssignOp::Value) && (vs.starts_with("\"\"\"") || vs.starts_with("'''")) {
            (vp, vs)
        } else {
            (String::new(), text.to_string())
        };
    let delim = if open.starts_with("'''") {
        "'''"
    } else {
        "\"\"\""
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
///
/// 深度计数由调用它的 funcs_impl 统一负责；这里再计一次会让函数值调用
/// 在普通函数一半的层级就失败。
fn run_func_box(
    ctx: &ExecCtx,
    f: &Arc<FuncBox>,
    args: &Args,
    fname: &str,
    capture_err: bool,
) -> Value {
    debug_assert!(current_call_depth() > 0, "函数值调用必须经 funcs_impl 计数");
    // 函数体内 `%函数@名%` 应解析到该函数所属词库的函数表。
    let _func_index = crate::template::enter_func_index(
        ctx.dic.get_func_index(),
        ctx.dic.clone(),
        ctx.val.root(),
    );
    let spec = crate::inputs::parse_param_spec(&f.params);
    // 声明了参数时与普通函数一致：多传实参报「参数数量错误」。
    if !f.params.trim().is_empty() {
        if let Some(max) = spec.max {
            let argc = args.len();
            if argc > max {
                return Value::Str(handle_func_error(
                    ctx,
                    fname,
                    &format!("参数数量错误(需要{}，实际{})", f.params, argc),
                    capture_err,
                ));
            }
        }
    }
    // 函数值也可能声明泛型：返回类型校验前先按实参绑定类型变量。
    let type_bindings = crate::types::check_rule_args_bind(
        &f.params,
        args.list.get(1..).unwrap_or(&[]),
        &f.type_params,
    )
    .unwrap_or_default();
    let funcv = Val::arc();
    funcv.set_call_frame(true);
    // 闭包按定义时的快照播种；普通函数值（%函数@名%）仍按调用方作用域播种。
    match &f.captured {
        Some(env) => funcv.reset((**env).clone()),
        None => funcv.reset(ctx.val.scope.get_all()),
    }
    // 自引用：函数框定义时的变量名在调用帧里补一份，支持 `$自身$` 递归。
    if !f.self_name.is_empty() && funcv.get_raw(&f.self_name).is_none() {
        funcv.set(&f.self_name, Value::Func(f.clone()));
    }
    let module_name = f
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx.owner.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    if let Some(owner) = module_name.as_deref() {
        funcv.set_parent(Some(crate::runner::lib_module(owner)));
    }
    // 调用元变量与普通函数一致：函数名取调用点，`触发词` / `括号0` 为完整调用文本。
    let mut call_text = fname.to_string();
    for value in args.list.iter().skip(1) {
        call_text.push(' ');
        call_text.push_str(&any_to_string(value));
    }
    funcv.set("参数0", Value::Str(fname.to_string()));
    funcv.set("触发", Value::Str(fname.to_string()));
    funcv.set("触发词", Value::Str(call_text.clone()));
    funcv.set("括号0", Value::Str(call_text));
    for (i, value) in args.list.iter().enumerate().skip(1) {
        funcv.set(&format!("参数{}", i), value.clone());
        funcv.set(&format!("括号{}", i), value.clone());
    }
    apply_named_params(ctx, &f.params, &funcv);
    let bound: Vec<Value> = args.list.iter().skip(1).cloned().collect();
    apply_rest_param(&f.params, &funcv, &bound);
    // 声明的参数个数内，未传的位置补空串（与普通函数的 `参数1..N` 一致）。
    if let Some(max) = spec.max {
        for i in 1..=max {
            let key = format!("参数{}", i);
            if funcv.get_raw(&key).is_none() {
                funcv.set(&key, Value::Str(String::new()));
            }
        }
    }
    // 词条函数值（%函数@名%）属于定义它的库：执行帧沿用函数自身的 owner，
    // 否则库内私有函数调用会因 caller_owner 不匹配而解析失败（WS 回调里整段变字面文本）。
    let child = ctx.child_owned(funcv, false, f.owner.clone());
    let _dbg_src = crate::debug::enter_source(&f.source_path);
    let _source = crate::runner::enter_source_path(&f.source_path);
    let _dbg_frame = DebugFrameGuard::enter(&f.default);
    let _stack_frame = push_call_frame(&f.default, f.source_path.as_ref(), ctx.line());
    let res = dic_run_instrs_boundary(&child, &f.compiled_instrs(ctx.dic.fold_env()));
    // 函数值体内的报错按普通函数调用的方式向调用方传播（`返回` 是正常收尾）。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Value::Str(handle_error_value(ctx, fname, e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Value::Str(handle_func_error(ctx, fname, &msg, capture_err));
    }
    if let Some(enc) = f
        .ret_type
        .as_ref()
        .and_then(|ty| return_type_error_bind(fname, &res, ty, &type_bindings))
    {
        return Value::Str(handle_func_error(ctx, fname, &enc, capture_err));
    }
    if child.halted() {
        if let Some(bytes) = take_explicit_bytes(&child.sys) {
            return Value::Bytes(bytes);
        }
    } else if let Some(bytes) = take_out_bytes(&child.sys, &res) {
        return Value::Bytes(bytes);
    }
    Value::Str(res)
}

/// 内置高阶函数调用函数值：以闭包捕获环境为种子，注入实参后执行。
///
/// 返回结构化结果（输出文本能解析成 JSON 时转成对应值）；函数体内报错返回 Err。
pub fn call_func_value(
    dic: &Arc<crate::model::BuildValue>,
    scope: &DicVal,
    f: &Arc<FuncBox>,
    args: Vec<Value>,
) -> std::result::Result<Value, String> {
    let ctx = ExecCtx {
        dic: dic.clone(),
        val: scope.clone(),
        sys: SysState::new(),
        output: crate::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    let mut list = vec![Value::Str(f.default.clone())];
    list.extend(args);
    let inputs = Args { list };
    let out = run_func_box(&ctx, f, &inputs, "高阶函数", false);
    if ctx.stop() {
        let mut msg = match ctx.val.scope.get("报错") {
            Some(Value::Error(e)) => e.text(),
            Some(v) => any_to_string(&v),
            None => String::new(),
        };
        if msg.is_empty() {
            msg = any_to_string(&out);
        }
        return Err(msg);
    }
    Ok(callback_result_value(&any_to_string(&out)))
}

/// 回调输出 → 结构化值：JSON 对象/数组按结构，标量（数字/布尔/null/带引号字符串）
/// 按 JSON 标量解析，其余保持文本（避免把 `001` 之类的文本误转成数字）。
fn callback_result_value(text: &str) -> Value {
    if let Some(v) = is_json_result(text) {
        return v;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Value::Str(text.to_string());
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(j) => crate::util::json_to_value(&j),
        Err(_) => Value::Str(text.to_string()),
    }
}

/// 由函数框块体构造函数框值；`tail` 是 `[函数]` 后面的参数 / 返回类型文本。
fn make_func_box(
    ctx: &ExecCtx,
    self_name: &str,
    tail: &str,
    lines: &[String],
    line_nums: &[i64],
) -> FuncBox {
    // `[函数]<T> 甲 乙=默认值 => 类型`：参数、泛型与返回类型。
    let header = crate::syntax::parse_func_box_header(tail);
    let ret_type = header
        .ret
        .as_deref()
        .and_then(|r| func_box_ret_type(ctx, r, &header.type_params));
    // 值捕获：在函数帧里定义的函数框，记住定义时的局部变量快照，
    // 之后被带出该帧调用时仍能看到这些变量（模块 / 实例根仍沿父帧实时读取）。
    let captured = if ctx.val.scope.is_call_frame() {
        Some(Arc::new(ctx.val.scope.get_all()))
    } else {
        None
    };
    FuncBox {
        // 函数框没有默认参数：不带实参调用时沿用历来的占位值 "0"。
        default: "0".to_string(),
        body: crate::model::FuncBody::Text {
            content: lines.to_vec(),
            line_nums: line_nums.to_vec(),
            compiled: Arc::new(crate::model::CompiledBody::none()),
        },
        params: header.params,
        ret_type,
        type_params: header.type_params,
        owner: ctx.owner.clone(),
        source_path: Arc::<str>::from(""),
        captured,
        self_name: self_name.to_string(),
    }
}

fn func_block(ctx: &ExecCtx, text: &str, lines: &[String], line_nums: &[i64]) -> String {
    // `_#:[函数] … 结束`：函数框任务立即执行、丢弃句柄，任务体不打印结果。
    if let Some(params) = crate::syntax::discard_async_func_header(text) {
        let key = "__丢弃异步任务";
        let f = make_func_box(ctx, key, &params, lines, line_nums);
        ctx.val.scope.set(key, Value::Func(Arc::new(f)));
        let task = create_task(ctx, Decl::None, key, &format!("${key}$"));
        let _ = task.execute();
        ctx.val.scope.remove_key(key);
        return String::new();
    }
    // `异步=变量:[函数] … 结束`：块体先做成函数框，再包成任务对象；调用 `.执行` 才运行。
    if let Some((name, params)) = crate::syntax::async_func_header(text) {
        let f = make_func_box(ctx, &name, &params, lines, line_nums);
        ctx.val.scope.set(&name, Value::Func(Arc::new(f)));
        create_task(ctx, Decl::None, &name, &format!("${name}$"));
        return String::new();
    }
    let (_, value_name, value_text) = val_text_test(text);
    let tail = value_text
        .trim()
        .strip_prefix(crate::syntax::FUNC_OPEN)
        .or_else(|| value_text.trim().strip_prefix("[函数]"))
        .unwrap_or("");
    let f = make_func_box(ctx, &value_name, tail, lines, line_nums);
    ctx.val.scope.set(&value_name, Value::Func(Arc::new(f)));
    String::new()
}

/// 函数框 `=>` 返回类型：内置类型 / 泛型变量 / 顶层逗号多值 / 已声明的 JSON 结构体。
fn func_box_ret_type(
    ctx: &ExecCtx,
    raw: &str,
    vars: &[String],
) -> Option<crate::types::Type> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let groups = crate::inputs::split_top_level(raw, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(func_box_ret_type(ctx, group, vars)?);
        }
        return Some(crate::types::Type::Tuple(ts));
    }
    if let Ok(t) = crate::types::parse_type_in(raw, vars) {
        return Some(t);
    }
    ctx.dic
        .json_fields
        .get(raw)
        .map(|fields| crate::types::Type::Record(fields.clone()))
}

fn try_block(
    ctx: &ExecCtx,
    text: &str,
    lines: &[String],
    line_nums: &[i64],
    finally_lines: &[String],
    finally_line_nums: &[i64],
) -> String {
    let mut value_name = String::new();
    let (op, vp, vs) = val_text_test(text);
    if op == Some(AssignOp::Value) && !vp.is_empty() && vs.starts_with(crate::syntax::TRY_OPEN) {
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
    let body_err = if sub.stop() {
        ctx.val
            .scope
            .get("报错")
            .unwrap_or(Value::Str(String::new()))
    } else {
        Value::Str(String::new())
    };

    let mut fin_out = String::new();
    let mut fin_error = false;
    let mut fin_halted = false;
    if !finally_lines.is_empty() {
        let fsub = ExecCtx {
            dic: ctx.dic.clone(),
            val: ctx.val.clone(),
            sys: SysState::new(),
            output: crate::model::SingleValue::arc(),
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner: ctx.owner.clone(),
            caller_p: ctx.caller_p.clone(),
        };
        fsub.sys.in_try.store(ctx.in_try(), Ordering::Relaxed);
        fin_out = dic_run_line(&fsub, finally_lines, finally_line_nums);
        fin_halted = fsub.halted();
        // 返回 是正常结束，不应被当成错误；清理块的报错则覆盖原错误。
        fin_error = fsub.stop() && !fin_halted;
    }

    fn merge_out(ctx: &ExecCtx, out: &str, fin_out: &str) {
        if !out.is_empty() {
            ctx.output.add(out);
        }
        if !fin_out.is_empty() {
            ctx.output.add(fin_out);
        }
    }

    // 清理块自身报错：覆盖原错误并终止后续语句，不由同一个 try 捕获。
    // 正文已经报错时，把正文错误挂到新错误的「原因」上，形成错误链。
    if fin_error {
        let body_cause = match &body_err {
            Value::Error(e) => Some(e.clone()),
            Value::Str(s) if !s.is_empty() => Some(Arc::new(ErrorValue::new("运行时", s.clone()))),
            _ => None,
        };
        let fin_val = ctx.val.scope.get("报错");
        if let (Some(body), Some(Value::Error(fin))) = (body_cause, fin_val) {
            if fin.cause.is_none() {
                let mut outer = (*fin).clone();
                outer.cause = Some(body);
                ctx.val.scope.set("报错", Value::Error(Arc::new(outer)));
            }
        }
        merge_out(ctx, &out, &fin_out);
        ctx.set_stop(true);
        return String::new();
    }
    // 清理块里的 返回 覆盖原有控制流。
    if fin_halted {
        merge_out(ctx, &out, &fin_out);
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }

    if sub.halted() {
        merge_out(ctx, &out, &fin_out);
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }
    if sub.stop() {
        merge_out(ctx, &out, &fin_out);
        if !value_name.is_empty() {
            put_var_slot_str(ctx, &value_name, body_err);
        }
        return String::new();
    }
    merge_out(ctx, &out, &fin_out);
    String::new()
}

/// 事务块的数据库入口：wasm 目标没有数据库模块，给中文诊断而不是编译失败。
#[cfg(not(target_arch = "wasm32"))]
mod tx_db {
    use crate::value::Value;

    pub(super) fn begin(conn: &Value) -> Result<(), String> {
        crate::funcs::db::tx_begin(conn).map_err(|e| e.message)
    }

    pub(super) fn commit(conn: &Value) -> Result<(), String> {
        crate::funcs::db::tx_commit(conn).map_err(|e| e.message)
    }

    pub(super) fn rollback(conn: &Value) -> Result<(), String> {
        crate::funcs::db::tx_rollback(conn).map_err(|e| e.message)
    }
}

#[cfg(target_arch = "wasm32")]
mod tx_db {
    use crate::value::Value;

    pub(super) fn begin(_conn: &Value) -> Result<(), String> {
        Err("事务块不支持当前平台".to_string())
    }

    pub(super) fn commit(_conn: &Value) -> Result<(), String> {
        Err("事务块不支持当前平台".to_string())
    }

    pub(super) fn rollback(_conn: &Value) -> Result<(), String> {
        Err("事务块不支持当前平台".to_string())
    }
}

/// `事务: 连接` 块：正文自然执行到结尾提交，报错或提前退出则回滚。
///
/// `提交:` / `回滚 变量:` 是 `事务:` 的同级兄弟块，编译层已把它们合并进同一条指令。
#[allow(clippy::too_many_arguments)]
fn tx_block(
    ctx: &ExecCtx,
    text: &str,
    lines: &[String],
    line_nums: &[i64],
    commit_lines: &[String],
    commit_line_nums: &[i64],
    rollback_lines: &[String],
    rollback_line_nums: &[i64],
    rollback_var: &str,
) -> String {
    /// 在独立子上下文里跑一个块，返回 (输出, 是否 返回, 是否报错)。
    fn run_sub(
        ctx: &ExecCtx,
        lines: &[String],
        nums: &[i64],
        in_try: bool,
    ) -> (String, bool, bool) {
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
        sub.sys.in_try.store(in_try, Ordering::Relaxed);
        let out = dic_run_line(&sub, lines, nums);
        let halted = sub.halted();
        (out, halted, sub.stop() && !halted)
    }
    fn merge(ctx: &ExecCtx, out: &str) {
        if !out.is_empty() {
            ctx.output.add(out);
        }
    }
    fn fail(ctx: &ExecCtx, msg: &str) -> String {
        let ev = error_value_from_text(ctx, msg);
        handle_error_value(ctx, "事务", ev, false)
    }

    let expr = text
        .strip_prefix("事务:")
        .or_else(|| text.strip_prefix(crate::syntax::TX_OPEN))
        .unwrap_or("")
        .trim();
    if expr.is_empty() {
        return fail(ctx, "事务块缺少连接表达式：写成 `事务: %连接%`");
    }
    let conn = runs(ctx, expr);
    if ctx.stop() {
        return String::new();
    }
    if let Err(e) = tx_db::begin(&conn) {
        return fail(ctx, &e);
    }

    let (out, halted, errored) = run_sub(ctx, lines, line_nums, true);

    // 返回 等提前离开：任何非正常退出都必须回滚，再继续传播控制流。
    if halted {
        if let Err(e) = tx_db::rollback(&conn) {
            merge(ctx, &out);
            return fail(ctx, &e);
        }
        merge(ctx, &out);
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
        return String::new();
    }

    if errored {
        if let Err(e) = tx_db::rollback(&conn) {
            merge(ctx, &out);
            return fail(ctx, &e);
        }
        if rollback_lines.is_empty() {
            // 没有 `回滚` 块：回滚后继续上抛原错误。
            merge(ctx, &out);
            ctx.set_stop(true);
            return String::new();
        }
        // 把错误对象绑定到 `回滚 变量:` 的变量上，供 `%变量.信息%` 读取。
        let err_val = match ctx.val.scope.get("报错") {
            Some(Value::Error(e)) => Value::Error(e),
            Some(Value::Str(s)) if !s.is_empty() => Value::Error(error_value_from_text(ctx, &s)),
            other => other.unwrap_or(Value::Str(String::new())),
        };
        if !rollback_var.is_empty() {
            put_var_slot_str(ctx, rollback_var, err_val);
        }
        let (rb_out, rb_halted, rb_errored) =
            run_sub(ctx, rollback_lines, rollback_line_nums, ctx.in_try());
        merge(ctx, &out);
        merge(ctx, &rb_out);
        if rb_halted {
            ctx.sys.halted.store(true, Ordering::Relaxed);
            ctx.set_stop(true);
            return String::new();
        }
        if rb_errored {
            ctx.set_stop(true);
            return String::new();
        }
        // 回滚块正常结束：错误视为已处理，不再上抛。
        ctx.set_stop(false);
        return String::new();
    }

    // 正文自然执行到结尾才算成功：先提交；提交块自身报错不回滚已提交的事务。
    if let Err(e) = tx_db::commit(&conn) {
        merge(ctx, &out);
        return fail(ctx, &e);
    }
    if commit_lines.is_empty() {
        merge(ctx, &out);
        return String::new();
    }
    let (c_out, c_halted, c_errored) = run_sub(ctx, commit_lines, commit_line_nums, ctx.in_try());
    merge(ctx, &out);
    merge(ctx, &c_out);
    if c_halted {
        ctx.sys.halted.store(true, Ordering::Relaxed);
        ctx.set_stop(true);
    } else if c_errored {
        ctx.set_stop(true);
    }
    String::new()
}

fn for_each_init(ctx: &ExecCtx, frames: &mut Vec<FeFrame>, depth: usize, text: &str) -> i64 {
    let rest = text.strip_prefix(crate::syntax::EACH_OPEN).unwrap_or("");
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
        // 参数组（元组）不是 JSON 文本，先按原值展开成「下标 → 元素」。
        if let Some(items) = tuple_items_of(ctx, value_expr) {
            frames[depth].items = items;
            return frames[depth].items.len() as i64;
        }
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

/// `遍历` 头里的纯 `%名%`：变量是参数组时直接返回「下标 → 元素文本」，
/// 避免先渲染成 `(A, B)` 再按 JSON 解析而丢掉全部元素。
fn tuple_items_of(ctx: &ExecCtx, expr: &str) -> Option<Vec<(Value, String)>> {
    let trimmed = expr.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 3 || chars[0] != '%' || chars[chars.len() - 1] != '%' {
        return None;
    }
    let name: String = chars[1..chars.len() - 1].iter().collect();
    if name.contains('%') {
        return None;
    }
    let Value::Tuple(items) = ctx.val.get(&name)? else {
        return None;
    };
    Some(
        items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let text = match v {
                    Value::Str(s) => s.clone(),
                    other => any_to_string(other),
                };
                (Value::Int(i as i64), text)
            })
            .collect(),
    )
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
        let d = "[外层 [内层 参数]]";
        assert_eq!(find_bracket_end(d, 0), Some(d.len()));
        assert!(!should_eval_bracket("$加括号 内层$"));
        assert!(should_eval_bracket("1+2"));
        assert!(should_eval_bracket("0-9"));
        assert!(!should_eval_bracket("1,2"));
        assert!(!should_eval_bracket("加括号 内层"));
        // `%` 既可作取模，也可构成 `%变量%` 插值。
        assert!(should_eval_bracket("5%2"));
        assert!(should_eval_bracket("%a%+1"));
        assert!(should_eval_bracket("5 异或 3"));
        assert!(should_eval_bracket("按位取反 0"));
        // 逻辑判断与嵌套 `[]` 分组。
        assert!(should_eval_bracket("%a%>1&&%b%<2"));
        assert!(should_eval_bracket("!%a%"));
        assert!(should_eval_bracket("[1+2]*3"));
    }
}
