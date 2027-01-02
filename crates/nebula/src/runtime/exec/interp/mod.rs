//! 字节码解释执行：指令循环、语句执行、函数/类调用与参数绑定。

#![allow(unused_imports)]
use std::cell::{Cell, RefCell};

use std::collections::HashMap;

use std::rc::Rc;

use std::sync::atomic::{AtomicBool, Ordering};

use std::sync::{Arc, Mutex, OnceLock};

use crate::lang::ast::parse_body_with;

use crate::lang::compile::{compile_with, Instr};

use crate::runtime::num::count;

use crate::base::error::Result;

use crate::builtins as funcs;

use crate::runtime::core::inputs::{Args, DicInputs};

use crate::lang::lower::LowerPlan;

use crate::runtime::core::model::{BuildDic, ClassInstance, ExecCtx, FuncBox, SingleValue, SysState};

use crate::lang::syntax::{AssignOp, Decl};

use crate::runtime::render::template::val_text;

use crate::runtime::core::value::convert::{any_to_string, is_json_result};
use crate::base::util::{escape_control_chars, unescape_brackets, unescape_text};
use crate::lang::syntax::val_text_test;

use crate::runtime::core::value::{DicVal, ErrorValue, Val, Value};

use crate::runtime::exec::vm::{self, Runtime};

// 调用层级上限由 quota 提供（默认 64，可在 settings.rs 调整或用执行器收紧）。
// 没有上限时递归会直接撞穿宿主线程栈，进程以 STATUS_STACK_OVERFLOW 中止，
// 根本无法返回可捕获的错误。
thread_local! {
    static CALL_DEPTH: Cell<usize> = const { Cell::new(0) };
    /// 当前线程的函数 / 方法 / 函数框体执行深度：`$?函数$` 只允许在这些边界内传播失败。
    static RESULT_FN_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// `$?函数$` 所在的函数边界守卫：进入函数体执行时登记，离开自动回收。
pub(crate) struct ResultFnGuard;

impl ResultFnGuard {
    /// 进入一个函数 / 方法 / 函数框体。
    pub(crate) fn enter() -> Self {
        RESULT_FN_DEPTH.with(|d| d.set(d.get() + 1));
        ResultFnGuard
    }
}

impl Drop for ResultFnGuard {
    fn drop(&mut self) {
        RESULT_FN_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// 当前是否处在可承载 `?` 传播的函数 / 方法 / 函数框边界内。
pub(crate) fn in_result_fn() -> bool {
    RESULT_FN_DEPTH.with(|d| d.get() > 0)
}

/// 成员赋值 `.成员:右值` 求值用的临时变量名：右值先按普通赋值写进它，再整体回写成员。
const MEMBER_TEMP: &str = "_成员值_";

// 错误调用栈：只记录用户函数 / 类方法 / 函数值 / 词条入口，内置函数不入栈。
// 帧在进入时压入、离开时由 guard 弹出；只有真正报错时才克隆成快照。
thread_local! {
    static CALL_STACK: RefCell<Vec<crate::runtime::core::value::StackFrame>> = const { RefCell::new(Vec::new()) };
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
    let _source = crate::runtime::dict::runner::enter_source_path(&entry.source_path);
    dic_run_instrs_boundary(ctx, &instrs)
}

/// 以预编译指令执行。
pub fn dic_run_instrs(ctx: &ExecCtx, instrs: &[Instr]) -> String {
    dic_run_instrs_inner(ctx, instrs, None)
}

/// 按函数 / 词条边界执行预编译指令：结尾（含报错退出）时按 LIFO 运行 `结束执行`。
pub fn dic_run_instrs_boundary(ctx: &ExecCtx, instrs: &[Instr]) -> String {
    let scope = crate::runtime::exec::defer::enter();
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
    let scope = crate::runtime::exec::defer::enter();
    let out = dic_run_instrs_inner(ctx, instrs, Some(skip_line));
    let extra = scope.finish();
    if extra.is_empty() {
        out
    } else {
        format!("{out}{extra}")
    }
}

/// 当前执行词库（按 _词库路径_）所属的库名（用于直接执行库目录内文件时的模块作用域）。
fn ctx_lib_name(ctx: &ExecCtx) -> Option<String> {
    match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(p)) => crate::runtime::dict::runner::lib_name_of_path(&p),
        _ => None,
    }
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

thread_local! {
    /// 最近一次上报的异常（Arc 地址 + 类型），避免同一错误沿调用栈重复暂停。
    static LAST_REPORTED_EXC: RefCell<Option<(usize, String)>> = const { RefCell::new(None) };
}

/// 更新当前行号与 `行数` 变量（VM 与 MIR 共用）。
pub(crate) fn set_line_state(ctx: &ExecCtx, line: i64) {
    ctx.set_line(line);
    // 行号已被编译期登记过时走静态槽写入，避免每行重复做字符串哈希；
    // 未登记时保持按名字写入的原语义（不主动 intern 新名字）。
    static LINE_ID: OnceLock<u32> = OnceLock::new();
    let value = Value::number(line);
    if let Some(&id) = LINE_ID.get() {
        ctx.val.scope.set_id(id, value);
    } else if let Some(id) = crate::runtime::core::value::lookup_id("行数") {
        let _ = LINE_ID.set(id);
        ctx.val.scope.set_id(id, value);
    } else {
        ctx.val.scope.set("行数", value);
    }
}

/// MIR / VM 共用的输出追加（带输出配额检查）。
pub(crate) fn append_output(ctx: &ExecCtx, s: &str) {
    if s.is_empty() {
        return;
    }
    if !crate::security::quota::add_output(s.len()) {
        ctx.set_stop(true);
        return;
    }
    ctx.output.add(s);
}

impl<'a> Runtime for Interp<'a> {
    fn line(&mut self, line: i64, text: &str, lower: Option<&LowerPlan>) -> String {
        self.ctx.set_line(line);
        if self.ctx.stop() {
            return String::new();
        }
        // 裸行 `@结构体名 参数...`：等价 `let 临时:@结构体名 参数...` + `%临时%`，直接输出实例。
        if let Some(res) = bare_struct_output(self.ctx, text) {
            let v = match res {
                Ok(v) => v,
                Err(msg) => {
                    handle_func_error(
                        self.ctx,
                        "结构体",
                        &crate::lang::types::encode_error(&msg),
                        false,
                    );
                    return String::new();
                }
            };
            let s = any_to_string(&v);
            if !s.is_empty() {
                record_out_value(self.ctx.sys.as_ref(), &s, &v);
            }
            return s;
        }
        run_leaf(self.ctx, line, text, lower)
    }

    fn return_line(&mut self, line: i64, text: &str) -> String {
        self.ctx.set_line(line);
        if self.ctx.stop() {
            return String::new();
        }
        // `@结构体名 参数...` 直接输出 / 返回实例（与裸行输出同一套解析）。
        if let Some(res) = bare_struct_output(self.ctx, text) {
            let v = match res {
                Ok(v) => v,
                Err(msg) => {
                    handle_func_error(
                        self.ctx,
                        "结构体",
                        &crate::lang::types::encode_error(&msg),
                        false,
                    );
                    return String::new();
                }
            };
            let s = any_to_string(&v);
            if !s.is_empty() {
                record_out_value(self.ctx.sys.as_ref(), &s, &v);
            }
            return s;
        }
        // `返回 @名{}`：空结构块的单行写法，等价 `返回 @名{` 换行 `}`。
        if let Some(name) = empty_struct_literal_name(text) {
            if let Some(v) = struct_copy(self.ctx, name) {
                let s = any_to_string(&v);
                if !s.is_empty() {
                    record_out_value(self.ctx.sys.as_ref(), &s, &v);
                }
                return s;
            }
        }
        // 字节值（画布快照、读文件等）原样登记，调用方按字节返回；
        // 对象 / 数组 / 类实例登记原值，函数输出只有这一行时按原值返回。
        let v = runs_any(self.ctx, text);
        let s = any_to_string(&v);
        if let Value::Bytes(b) = &v {
            self.ctx.sys.set_ret_bytes(b.clone());
        } else if !s.is_empty() {
            record_out_value(self.ctx.sys.as_ref(), &s, &v);
        }
        s
    }

    fn append(&mut self, s: &str) {
        if !crate::security::quota::add_output(s.len()) {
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
        crate::toolkit::coverage::hit(self.ctx.owner.as_deref(), line);
        crate::toolkit::monitor::on_line(self.ctx, line);
        if !crate::toolkit::debug::attached() {
            return;
        }
        let path = current_dic_path(self.ctx);
        crate::toolkit::debug::on_line_with(&path, line, Some(&crate::toolkit::debug::vars::CtxHost(self.ctx)));
    }

    fn set_line(&mut self, line: i64) {
        set_line_state(self.ctx, line);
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
        if crate::security::quota::tick(1) {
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
        crate::runtime::exec::defer::push(self.ctx, text.to_string(), line);
    }

    fn loop_var_changed(&mut self, name: &str, cur: i64) -> (i64, bool, bool) {
        match self.ctx.val.scope.get(name) {
            Some(Value::Number(n)) => {
                let n = crate::runtime::core::value::number::to_i64_lossy(&n).unwrap_or(cur);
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

    fn loop_var_changed_id(&mut self, id: u32, cur: i64) -> (i64, bool, bool) {
        match self.ctx.val.scope.get_raw_id(id) {
            Some(Value::Number(n)) => {
                let n = crate::runtime::core::value::number::to_i64_lossy(&n).unwrap_or(cur);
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
        let Ok(pat) = crate::lang::pattern::parse_pattern(pattern) else {
            return false;
        };
        let mut binds = std::collections::HashMap::new();
        let Ok(true) = crate::lang::pattern::match_value(&pat, subject, &mut binds) else {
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
        // 保持既有读取次数：仅对列表 / JSON 文本的 `+:` / `-:` 提前回退。
        if v_type == 1 || v_type == 2 {
            match self.ctx.val.get_id(id) {
                Some(Value::Str(s))
                    if crate::runtime::core::value::convert::is_json_result(&s).is_some() =>
                {
                    return false;
                }
                Some(Value::List(_)) | Some(Value::Tuple(_)) | Some(Value::Map(_)) => {
                    return false;
                }
                _ => {}
            }
        }
        let left = self.ctx.val.get_id(id).unwrap_or(Value::Null);
        // 安全整数域用 i64 直接算，避免每轮循环都构造 BigDecimal 做加减乘。
        if matches!(v_type, 1 | 2 | 7) {
            if let Value::Number(n) = &left {
                if let Some(x) = crate::runtime::core::value::number::to_safe_i64(n) {
                    let res = match v_type {
                        1 => x.checked_sub(arg),
                        2 => x.checked_add(arg),
                        _ => x.checked_mul(arg),
                    };
                    if let Some(r) = res.filter(|r| {
                        (-crate::runtime::core::value::number::MAX_SAFE_INT_I64
                            ..=crate::runtime::core::value::number::MAX_SAFE_INT_I64)
                            .contains(r)
                    }) {
                        put_var_slot(self.ctx, id, Value::number(r));
                        return true;
                    }
                }
            }
        }
        let right = Value::number(arg);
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
                    buf.push_str(&crate::runtime::core::value::number::fmt(&bigdecimal::BigDecimal::from(arg)));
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
                        match crate::security::limits::repeat_str(&concat_left_str(&left), arg as usize) {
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

    fn assign_expr_fast(&mut self, id: u32, plan: &crate::lang::expr::ExprPlan) -> bool {
        let Some(v) = plan.eval(|vid| self.ctx.val.get_id(vid)) else {
            return false;
        };
        put_var_slot(self.ctx, id, v);
        true
    }

    fn assign_const_fast(&mut self, id: u32, value: &str) -> bool {
        let v = if value.trim() == "null" {
            Value::Null
        } else {
            match crate::runtime::core::value::number::parse_canonical_literal(value)
                .or_else(|| crate::runtime::core::value::number::parse(value))
            {
                Some(n) => Value::number(n),
                None => Value::Str(value.to_string()),
            }
        };
        put_var_slot(self.ctx, id, v);
        true
    }

    fn assign_var_fast(&mut self, id: u32, src: u32) -> bool {
        let Some(v) = self.ctx.val.get_id(src) else {
            return false;
        };
        put_var_slot(self.ctx, id, v);
        true
    }

    fn out_lower(&mut self, plan: &LowerPlan) -> String {
        if self.ctx.stop() {
            return String::new();
        }
        let v = crate::runtime::render::template::render_lower_cached(
            &self.ctx.val.scope,
            Some(&self.ctx.val.root()),
            plan,
        );
        let s = any_to_string(&v);
        if !s.is_empty() {
            if let Value::Bytes(b) = &v {
                self.ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            } else {
                record_out_value(self.ctx.sys.as_ref(), &s, &v);
            }
        }
        s
    }

    fn call_fast(
        &mut self,
        args: &crate::runtime::core::inputs::Args,
        slots: &[Option<u32>],
        cache: &crate::runtime::exec::inline_cache::InlineCache,
    ) -> String {
        let v = match funcs_impl(self.ctx, args, slots, true, Some(cache)) {
            Ok(v) => v,
            Err(e) => Value::Str(e.message),
        };
        let s = match &v {
            Value::Str(s) => s.clone(),
            Value::Null => String::new(),
            other => any_to_string(other),
        };
        if !s.is_empty() {
            if let Value::Bytes(b) = &v {
                self.ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            } else {
                record_out_value(self.ctx.sys.as_ref(), &s, &v);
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
        args: &crate::runtime::core::inputs::Args,
        slots: &[Option<u32>],
        cache: &crate::runtime::exec::inline_cache::InlineCache,
    ) -> bool {
        match funcs_impl(self.ctx, args, slots, true, Some(cache)) {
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
        crate::runtime::exec::jit::run_loop(self.ctx, in_)
    }
}

impl<'a> Interp<'a> {
    fn loop_bound(&mut self, expr: &str) -> i64 {
        let run_text = any_to_string(&runs(self.ctx, &any_to_string(&count_text(self.ctx, expr))));
        run_text.parse::<i64>().unwrap_or(1)
    }
}

/// 事务块的数据库入口：wasm 目标没有数据库模块，给中文诊断而不是编译失败。
#[cfg(not(target_arch = "wasm32"))]
mod tx_db {
    use crate::runtime::core::value::Value;

    pub(super) fn begin(conn: &Value) -> Result<(), String> {
        crate::runtime::dict::tx::begin(conn).map_err(|e| e.message)
    }

    pub(super) fn commit(conn: &Value) -> Result<(), String> {
        crate::runtime::dict::tx::commit(conn).map_err(|e| e.message)
    }

    pub(super) fn rollback(conn: &Value) -> Result<(), String> {
        crate::runtime::dict::tx::rollback(conn).map_err(|e| e.message)
    }
}

#[cfg(target_arch = "wasm32")]
mod tx_db {
    use crate::runtime::core::value::Value;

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

mod stack;
mod instr;
mod trigger;
mod args;
mod loops;
mod call;
mod num;
mod text;
mod runs;
mod type_method;
mod class;
mod cond;
mod assign;
mod json_ops;
mod leaf;
mod func_box;
mod inject;
mod blocks;
pub(crate) use stack::CallDepthGuard;
#[allow(unused_imports)]
use stack::current_call_depth;
pub(crate) use stack::enter_call_depth;
#[allow(unused_imports)]
use stack::CallStackGuard;
#[allow(unused_imports)]
use stack::push_call_frame;
#[allow(unused_imports)]
use stack::capture_stack;
pub(crate) use stack::current_frame_name;
#[allow(unused_imports)]
use stack::FeFrame;
pub use stack::Interp;
#[allow(unused_imports)]
use stack::DebugFrameGuard;
#[allow(unused_imports)]
use stack::FRAME_POOL_CAP;
#[allow(unused_imports)]
use stack::FramePool;
#[allow(unused_imports)]
pub(crate) use stack::pooled_val;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
#[allow(unused_imports)]
pub(crate) use stack::recycle_val;
#[allow(unused_imports)]
pub(crate) use stack::PooledFrame;
#[allow(unused_imports)]
use instr::dic_run_instrs_inner;
#[allow(unused_imports)]
use instr::json_member_base;
#[allow(unused_imports)]
use instr::eval_member_assign;
#[allow(unused_imports)]
use instr::try_runtime_import;
pub use trigger::run_trigger;
pub use trigger::run_trigger_interp;
#[allow(unused_imports)]
use trigger::run_trigger_eval;
#[allow(unused_imports)]
use args::apply_named_params;
#[allow(unused_imports)]
use args::apply_named_params_spec;
#[allow(unused_imports)]
use args::has_named_args;
#[allow(unused_imports)]
use args::reorder_named_args;
#[allow(unused_imports)]
use args::reorder_named_args_spec;
#[allow(unused_imports)]
use args::resolve_call_args;
#[allow(unused_imports)]
use args::apply_rest_param;
#[allow(unused_imports)]
use args::apply_rest_param_spec;
#[allow(unused_imports)]
use args::is_spread_arg;
#[allow(unused_imports)]
use args::has_spread_args;
#[allow(unused_imports)]
use args::expand_spread_args;
#[allow(unused_imports)]
use args::apply_positional_args;
#[allow(unused_imports)]
use args::apply_positional_args_values;
pub use loops::run_for;
pub use loops::run_for_indexed;
#[allow(unused_imports)]
use loops::for_each_init;
#[allow(unused_imports)]
use loops::tuple_items_of;
#[allow(unused_imports)]
use loops::for_each_next;
pub use call::FuncLookup;
pub use call::run_func_indexed;
#[allow(unused_imports)]
use call::OwnedLookup;
#[allow(unused_imports)]
use call::find_func_owned;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(crate) use call::resolve_local_func;
pub use call::funcs;
#[allow(unused_imports)]
use call::funcs_impl;
#[allow(unused_imports)]
use num::give_id;
#[allow(unused_imports)]
use num::caller_give;
#[allow(unused_imports)]
use num::param_text;
#[allow(unused_imports)]
use num::num_add;
#[allow(unused_imports)]
use num::num_sub;
#[allow(unused_imports)]
use num::num_mul;
#[allow(unused_imports)]
use num::num_div;
#[allow(unused_imports)]
use num::fail_arith;
#[allow(unused_imports)]
use num::concat_left_str;
pub(crate) use text::FuncSeg;
#[allow(unused_imports)]
use text::RAW_ARG_MARK;
pub(crate) use text::raw_arg_text;
#[allow(unused_imports)]
use text::find_unescaped;
pub(crate) use text::arg_value_start_at;
#[allow(unused_imports)]
use text::named_value_start;
pub(crate) use text::quote_end_at;
pub(crate) use text::find_call_close;
pub use text::split_with_escape;
#[allow(unused_imports)]
use text::eval_arg_text;
#[allow(unused_imports)]
use text::is_escaped_at;
#[allow(unused_imports)]
use text::is_call_char;
#[allow(unused_imports)]
use text::find_bracket_end;
#[allow(unused_imports)]
use text::top_level_coalesce;
#[allow(unused_imports)]
use text::lone_percent_var;
#[allow(unused_imports)]
use text::eval_bracket_coalesce;
#[allow(unused_imports)]
use text::eval_bracket_expr;
#[allow(unused_imports)]
use text::expand_brackets;
#[allow(unused_imports)]
use text::should_eval_bracket;
#[allow(unused_imports)]
use text::parse_func_segments;
pub(crate) use text::func_spans;
#[allow(unused_imports)]
use text::FUNC_SEG_CACHE_CAP;
#[allow(unused_imports)]
use text::func_seg_cache;
pub(crate) use text::whole_call_args;
pub(crate) use text::call_arg_slots;
#[allow(unused_imports)]
use text::parse_func_segments_cached;
pub(crate) use text::build_func_str;
#[allow(unused_imports)]
use text::is_plain_text;
#[allow(unused_imports)]
use runs::take_explicit_bytes;
#[allow(unused_imports)]
use runs::take_out_bytes;
#[allow(unused_imports)]
pub(crate) use runs::record_out_value;
#[allow(unused_imports)]
use runs::is_structured_out;
#[allow(unused_imports)]
pub(crate) use runs::take_call_result;
#[allow(unused_imports)]
use runs::bind_return_value;
#[allow(unused_imports)]
use runs::force_text_return;
pub use runs::runs;
pub use runs::runs_any;
pub use runs::runs_val;
#[allow(unused_imports)]
use runs::runs_val_typed;
#[allow(unused_imports)]
use runs::current_dic_path;
#[allow(unused_imports)]
use runs::report_exception;
#[allow(unused_imports)]
use runs::error_value_from_text;
#[allow(unused_imports)]
use runs::depth_error_value;
#[allow(unused_imports)]
use runs::return_type_error_bind;
use runs::check_return_bound;
use runs::result_return_type_error;
#[allow(unused_imports)]
use runs::handle_func_error;
#[allow(unused_imports)]
use runs::handle_error_value;

/// 运行器在解释执行之外（如库初始化就绪门闩）报错时复用统一的错误写入路径。
pub(crate) fn report_runner_error(ctx: &ExecCtx, name: &str, err: &str) -> String {
    runs::handle_func_error(ctx, name, err, false)
}
#[allow(unused_imports)]
use type_method::split_member_call;
#[allow(unused_imports)]
use type_method::type_method_call;
#[allow(unused_imports)]
use type_method::find_custom_type_method;
#[allow(unused_imports)]
use type_method::run_type_method;
#[allow(unused_imports)]
use class::create_json_struct;
#[allow(unused_imports)]
use class::new_class_instance;
#[allow(unused_imports)]
use class::invoke_class_entry;
#[allow(unused_imports)]
use class::run_script_ctor;
#[allow(unused_imports)]
use class::run_task_method;
#[allow(unused_imports)]
use class::run_ctx_method;
#[allow(unused_imports)]
use class::call_native_class_method;
#[allow(unused_imports)]
use class::run_static_method;
#[allow(unused_imports)]
use class::run_parent_method;
#[allow(unused_imports)]
use class::run_class_method;
#[allow(unused_imports)]
use class::wire_lib_method_frame;
pub use cond::count_text;
pub use cond::resolve_expr;
#[allow(unused_imports)]
use cond::pure_var_operand;
pub(crate) use cond::strip_cond_brackets;
pub(crate) use cond::bracket_logical_op;
#[allow(unused_imports)]
use cond::bracket_truthy;
pub use cond::pd;
#[allow(unused_imports)]
use cond::cond_eval;
#[allow(unused_imports)]
use cond::ptr_target;
#[allow(unused_imports)]
use cond::addr_of_text;
#[allow(unused_imports)]
use cond::current_module;
#[allow(unused_imports)]
use cond::var_pointer;
#[allow(unused_imports)]
use cond::warn_deref_failed;
#[allow(unused_imports)]
use cond::put_ptr_var;
#[allow(unused_imports)]
use cond::decl_frame;
pub(crate) use assign::put_var_slot;
pub(crate) use assign::put_var_slot_str;
#[allow(unused_imports)]
use assign::put_var;
#[allow(unused_imports)]
use assign::put_var_typed;
#[allow(unused_imports)]
use assign::assign_assert;
#[allow(unused_imports)]
use assign::assign_multi;
#[allow(unused_imports)]
use assign::assign_same;
#[allow(unused_imports)]
use json_ops::is_json_array_literal;
#[allow(unused_imports)]
use json_ops::is_null_literal_expr;
pub use json_ops::run_val_set;
pub use json_ops::run_val_set_typed;
#[allow(unused_imports)]
use json_ops::empty_struct_literal_name;
#[allow(unused_imports)]
use json_ops::struct_copy;
#[allow(unused_imports)]
use json_ops::struct_ref_value;
#[allow(unused_imports)]
use json_ops::bare_struct_output;
#[allow(unused_imports)]
use json_ops::split_struct_args;
#[allow(unused_imports)]
use json_ops::json_field_is_text;
#[allow(unused_imports)]
use json_ops::run_num_operand;
#[allow(unused_imports)]
use json_ops::load_var;
#[allow(unused_imports)]
use json_ops::json_literal_or_text;
#[allow(unused_imports)]
use json_ops::json_value_or_text;
#[allow(unused_imports)]
use json_ops::run_simple_assign;
pub use json_ops::json_set_value;
pub use json_ops::json_set_value_any;
#[allow(unused_imports)]
use json_ops::json_leaf_value;
pub use json_ops::json_append_value_any;
#[allow(unused_imports)]
pub use json_ops::new_json_value;
#[allow(unused_imports)]
use json_ops::json_sentinel;
#[allow(unused_imports)]
use json_ops::valid_placeholder_name;
#[allow(unused_imports)]
use json_ops::substitute_bare_placeholders;
#[allow(unused_imports)]
use json_ops::json_placeholder_value;
#[allow(unused_imports)]
use json_ops::apply_json_placeholders;
pub use json_ops::new_json;
#[allow(unused_imports)]
use json_ops::json_placeholder_key;
#[allow(unused_imports)]
use json_ops::interpolate_json_string;
#[allow(unused_imports)]
use json_ops::bound_value;
pub use leaf::run_leaf;
#[allow(unused_imports)]
use leaf::spawn_async_val_chain;
#[allow(unused_imports)]
use leaf::create_task;
pub use leaf::split_val_chain;
#[allow(unused_imports)]
use leaf::var_new_json_block;
#[allow(unused_imports)]
use leaf::val_chain_block;
#[allow(unused_imports)]
use leaf::val_text_block;
#[allow(unused_imports)]
use func_box::run_func_box;
use inject::try_injected_call;
use inject::try_injected_lib_method;
pub use func_box::call_func_value;
#[allow(unused_imports)]
use func_box::callback_result_value;
#[allow(unused_imports)]
use func_box::make_func_box;
#[allow(unused_imports)]
use func_box::func_block;
#[allow(unused_imports)]
use func_box::func_box_ret_type;
#[allow(unused_imports)]
use blocks::try_block;
#[allow(unused_imports)]
use blocks::tx_block;
#[cfg(test)]
mod nested_scan_tests;
