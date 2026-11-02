use std::collections::HashMap;

use crate::compile::{Instr, Op};
use crate::lower::LowerPlan;

pub trait Runtime {
    fn line(&mut self, line: i64, text: &str, lower: Option<&LowerPlan>) -> String;
    fn append(&mut self, s: &str);
    fn output(&self) -> String;
    fn cond(&mut self, expr: &str) -> bool;
    fn resolve(&mut self, expr: &str) -> String;
    fn set_line(&mut self, line: i64);
    /// 覆盖率/调试钩子：每条带行号指令执行前调用，默认空操作。
    /// `pc` 是该指令在本次字节码里的下标，预留给后续 DAP 的行→指令映射。
    fn cover(&mut self, _line: i64, _pc: usize) {}
    fn jump_abs_offset(&mut self, expr: &str) -> Option<i64>;
    fn set_var_int(&mut self, name: &str, value: i64);
    /// 按静态槽 ID 写循环变量（跳过字符串哈希）。
    fn set_var_int_id(&mut self, id: u32, value: i64);
    fn loop_count(&mut self, expr: &str) -> i64;
    fn loop_range(&mut self, expr: &str) -> (i64, i64);
    fn stop(&self) -> bool;
    /// 每条指令调用一次；返回 false 表示配额耗尽，VM 立即返回当前输出。
    /// 默认 true，供只实现部分能力的测试 Runtime 兼容。
    fn tick(&mut self) -> bool {
        true
    }
    fn halt(&mut self);
    fn loop_var_changed(&mut self, name: &str, cur: i64) -> (i64, bool, bool);
    /// 按静态槽 ID 检查循环变量是否被改写。
    fn loop_var_changed_id(&mut self, id: u32, cur: i64) -> (i64, bool, bool);
    /// 进入块级作用域。
    fn scope_push(&mut self);
    /// 退出块级作用域到指定深度（幂等）。
    fn scope_pop_to(&mut self, depth: usize);
    /// 清空块级作用域（跳行 / 终止执行时复位）。
    fn scope_reset(&mut self);
    /// L11 复杂模式匹配：成功时由实现方压入绑定作用域并返回 true。
    fn match_pattern(&mut self, _subject: &str, _pattern: &str) -> bool {
        false
    }
    /// 模式匹配成功但守卫失败时回滚绑定作用域。
    fn match_unbind(&mut self) {}
    /// a+:1 一类「整数自增/自减/自乘」快路径；未处理时返回 false 回退通用赋值。
    fn assign_int_fast(&mut self, id: u32, v_type: i8, arg: i64) -> bool;
    /// a:[表达式] 的编译期表达式快路径；失败时返回 false 回退通用赋值。
    fn assign_expr_fast(&mut self, id: u32, plan: &crate::expr::ExprPlan) -> bool;
    /// a:字面量 的常量赋值快路径。
    fn assign_const_fast(&mut self, id: u32, value: &str) -> bool;
    /// a:%b% 的整体变量复制快路径；源变量不存在时返回 false 回退通用赋值。
    fn assign_var_fast(&mut self, id: u32, src: u32) -> bool;
    /// 纯输出行：按编译期分段计划渲染。
    fn out_lower(&mut self, plan: &LowerPlan) -> String;
    /// 整行 $函数 …$ 直接调用。
    fn call_fast(&mut self, args: &crate::inputs::Args, slots: &[Option<u32>]) -> String;
    /// 变量:$函数 …$ 直接调用并赋值。
    fn assign_call_fast(
        &mut self,
        id: u32,
        args: &crate::inputs::Args,
        slots: &[Option<u32>],
    ) -> bool;
    fn json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn new_json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String;
    fn try_block(
        &mut self,
        text: &str,
        lines: &[String],
        line_nums: &[i64],
        finally_lines: &[String],
        finally_line_nums: &[i64],
    ) -> String;
    /// `事务: 连接` 块：正文正常结束提交，异常/提前退出回滚。
    #[allow(clippy::too_many_arguments)]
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
    ) -> String;
    fn for_each_init(&mut self, depth: usize, text: &str) -> i64;
    fn for_each_next(&mut self, depth: usize, idx: i64) -> bool;
    /// `并发:` 结构化并发块：各单元并发执行，输出按单元顺序拼接。
    fn concurrent_block(
        &mut self,
        text: &str,
        units: &[Vec<String>],
        unit_line_nums: &[Vec<i64>],
    ) -> String;
    /// `并发遍历>` 块：正文按数据项并发执行，输出按输入顺序拼接。
    fn concurrent_for_each(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String;
    fn var_new_json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn val_chain_block(&mut self, text: &str, lines: &[String]) -> String;
    /// mode：bit0=原文（不插值），bit1=去缩进（语法归一化阶段已应用）。
    fn val_text_block(&mut self, text: &str, lines: &[String], mode: i64) -> String;
    fn assign(&mut self, line: i64, text: &str, v_type: i8, prefix: &str, suffix: &str) -> String;
    /// 尝试用 Cranelift 原生代码执行整条 LoopFast（未启用 / 不满足条件时返回 false）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    fn jit_loop(&mut self, in_: &Instr) -> bool;
}

pub(crate) fn uses_line_var(instrs: &[Instr]) -> bool {
    for in_ in instrs {
        if in_.text.contains("行数")
            || in_.expr.contains("行数")
            || in_.prefix.contains("行数")
            || in_.suffix.contains("行数")
        {
            return true;
        }
        for l in &in_.lines {
            if l.contains("行数") {
                return true;
            }
        }
    }
    false
}

struct Frame {
    var_name: String,
    var_id: u32,
    count: i64,
    i: i64,
    own_written: bool,
}

/// 若语句在本层直接写了循环变量（同名），标记最近的同名循环帧。
fn mark_loop_var_write(frames: &mut [Frame], write_id: u32, write_name: &str) {
    if write_id != 0 {
        if let Some(f) = frames.iter_mut().rev().find(|f| f.var_id == write_id) {
            f.own_written = true;
        }
        return;
    }
    if write_name.is_empty() {
        return;
    }
    if let Some(f) = frames.iter_mut().rev().find(|f| f.var_name == write_name) {
        f.own_written = true;
    }
}

/// 执行一条赋值指令：有静态槽且右操作数为规范整数时走 ID 快路径。
fn exec_assign<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    if b.prefix_id != 0 {
        if let Some(arg) = b.fast_int {
            if rt.assign_int_fast(b.prefix_id, b.v_type, arg) {
                return String::new();
            }
        }
    }
    rt.assign(b.line, &b.text, b.v_type, &b.prefix, &b.suffix)
}

/// 执行一条表达式赋值：优先编译期计划，失败回退通用赋值。
fn exec_assign_expr<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    if b.prefix_id != 0 {
        if let Some(plan) = &b.expr_plan {
            if rt.assign_expr_fast(b.prefix_id, plan) {
                return String::new();
            }
        }
    }
    rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix)
}

/// 执行一条字面量赋值。
fn exec_assign_const<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    if b.prefix_id != 0 && rt.assign_const_fast(b.prefix_id, &b.suffix) {
        return String::new();
    }
    rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix)
}

/// 执行一条整体变量复制；源变量不存在时回退通用赋值。
fn exec_assign_var<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    if b.prefix_id != 0 && b.src_id != 0 && rt.assign_var_fast(b.prefix_id, b.src_id) {
        return String::new();
    }
    rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix)
}

fn exec_call_fast<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    match &b.call_args {
        Some(args) => rt.call_fast(
            args,
            b.call_arg_slots
                .as_ref()
                .map(|v| v.as_slice())
                .unwrap_or(&[]),
        ),
        None => rt.line(b.line, &b.text, None),
    }
}

fn exec_assign_call_fast<R: Runtime>(rt: &mut R, b: &Instr) -> String {
    if b.prefix_id != 0 {
        if let Some(args) = &b.call_args {
            if rt.assign_call_fast(
                b.prefix_id,
                args,
                b.call_arg_slots
                    .as_ref()
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]),
            ) {
                return String::new();
            }
        }
    }
    rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix)
}

fn set_loop_var<R: Runtime>(rt: &mut R, in_: &Instr, value: i64) {
    if in_.loop_var_id != 0 {
        rt.set_var_int_id(in_.loop_var_id, value);
    } else if !in_.text.is_empty() {
        rt.set_var_int(&in_.text, value);
    }
}

fn sync_loop_var<R: Runtime>(rt: &mut R, frames: &[Frame], id: u32, name: &str) {
    let i = frames.last().map(|f| f.i).unwrap_or(1);
    if id != 0 {
        rt.set_var_int_id(id, i);
    } else if !name.is_empty() {
        rt.set_var_int(name, i);
    }
}

fn sync_loop_var_value<R: Runtime>(rt: &mut R, id: u32, name: &str, value: i64) {
    if id != 0 {
        rt.set_var_int_id(id, value);
    } else if !name.is_empty() {
        rt.set_var_int(name, value);
    }
}

/// 执行字节码，返回累积输出。
pub fn run<R: Runtime>(instrs: &[Instr], rt: &mut R) -> String {
    run_with(instrs, rt, None)
}

/// 同 [run]，可传入预先算好的 skip_line（循环中反复执行同一段字节码时免去每轮扫描）。
pub(crate) fn run_with<R: Runtime>(
    instrs: &[Instr],
    rt: &mut R,
    _skip_line: Option<bool>,
) -> String {
    let mut frames: Vec<Frame> = Vec::new();
    let mut switch_vals: Vec<String> = Vec::new();

    let mut line_to_pc: Option<HashMap<i64, usize>> = None;
    if instrs.iter().any(|i| i.op == Op::JumpAbs) {
        let mut m = HashMap::new();
        for (i, in_) in instrs.iter().enumerate() {
            if (in_.op == Op::Line || in_.op == Op::Assign) && in_.line > 0 {
                m.entry(in_.line).or_insert(i);
            }
        }
        line_to_pc = Some(m);
    }

    // 行号用于错误位置与 %行%：无论是否启用行变量都记录，避免诊断位置恒为 0。
    let mut pc: isize = 0;

    while pc < instrs.len() as isize {
        if !rt.tick() {
            return rt.output();
        }
        let in_ = &instrs[pc as usize];
        if in_.line > 0 {
            rt.cover(in_.line, pc as usize);
        }
        match in_.op {
            Op::Nop => {}
            Op::Line => {
                rt.set_line(in_.line);
                let s = rt.line(in_.line, &in_.text, in_.lower.as_deref());
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::Assign => {
                rt.set_line(in_.line);
                let s = exec_assign(rt, in_);
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::AssignExpr => {
                rt.set_line(in_.line);
                let s = exec_assign_expr(rt, in_);
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::AssignConst => {
                rt.set_line(in_.line);
                let s = exec_assign_const(rt, in_);
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::AssignVar => {
                rt.set_line(in_.line);
                let s = exec_assign_var(rt, in_);
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::OutLower => {
                rt.set_line(in_.line);
                let s = match &in_.lower {
                    Some(plan) => rt.out_lower(plan),
                    None => rt.line(in_.line, &in_.text, None),
                };
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::CallFast => {
                rt.set_line(in_.line);
                let s = exec_call_fast(rt, in_);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::AssignCallFast => {
                rt.set_line(in_.line);
                let s = exec_assign_call_fast(rt, in_);
                mark_loop_var_write(&mut frames, in_.write_var_id, &in_.write_var);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::Jump => {
                if rt.stop() {
                    return rt.output();
                }
                pc = in_.arg as isize - 1;
            }
            Op::JumpIfFalse => {
                if !rt.cond(&in_.text) {
                    pc = in_.arg as isize - 1;
                }
            }
            Op::JumpAbs => {
                rt.set_line(in_.line);
                rt.scope_reset();
                if let Some(target) = rt.jump_abs_offset(&in_.expr) {
                    if let Some(m) = &line_to_pc {
                        if let Some(&dst) = m.get(&target) {
                            pc = dst as isize - 1;
                        }
                    }
                }
            }
            Op::Loop => {
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    var_id: in_.loop_var_id,
                    count: in_.arg,
                    i: 1,
                    own_written: false,
                });
                if in_.arg == 0 {
                    pc = in_.end as isize - 1;
                } else if !in_.text.is_empty() {
                    set_loop_var(rt, in_, 1);
                }
            }
            Op::LoopDyn => {
                let count = rt.loop_count(&in_.expr);
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    var_id: in_.loop_var_id,
                    count,
                    i: 1,
                    own_written: false,
                });
                if count < 1 {
                    pc = in_.end as isize - 1;
                } else {
                    set_loop_var(rt, in_, 1);
                }
            }
            Op::LoopRange => {
                let (start, end) = if !in_.expr.is_empty() {
                    rt.loop_range(&in_.expr)
                } else {
                    (in_.start, in_.arg)
                };
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    var_id: in_.loop_var_id,
                    count: end,
                    i: start,
                    own_written: false,
                });
                if end < start {
                    pc = in_.end as isize - 1;
                } else {
                    set_loop_var(rt, in_, start);
                }
            }
            Op::WhileLoop => {
                frames.push(Frame {
                    var_name: String::new(),
                    var_id: 0,
                    count: -1,
                    i: 0,
                    own_written: false,
                });
            }
            Op::LoopEnd => {
                if rt.stop() {
                    return rt.output();
                }
                let var_safe = in_.var_safe;
                let arg = in_.arg;
                let f = frames.last_mut().unwrap();
                let wrote = f.own_written;
                f.own_written = false;
                if !var_safe && wrote {
                    let (new_val, changed, break_loop) = if f.var_id != 0 {
                        rt.loop_var_changed_id(f.var_id, f.i)
                    } else {
                        rt.loop_var_changed(&f.var_name, f.i)
                    };
                    if !break_loop && changed {
                        f.i = new_val;
                    }
                }
                f.i += 1;
                if f.count < 0 || f.i <= f.count {
                    let (name, i, id) = (f.var_name.clone(), f.i, f.var_id);
                    if id != 0 {
                        rt.set_var_int_id(id, i);
                    } else if !name.is_empty() {
                        rt.set_var_int(&name, i);
                    }
                    pc = arg as isize - 1;
                }
            }
            Op::LoopFast => {
                #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                if rt.jit_loop(in_) {
                    // 停在循环出口的 ScopePop 上：循环变量作用域必须由它弹出。
                    pc = in_.end as isize;
                    continue;
                }
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    var_id: in_.loop_var_id,
                    count: in_.arg,
                    i: 1,
                    own_written: false,
                });
                let loop_name = in_.text.clone();
                let loop_id = in_.loop_var_id;
                let var_safe = in_.var_safe;
                let live = in_.loop_var_live;
                if !loop_name.is_empty() {
                    if loop_id != 0 {
                        rt.set_var_int_id(loop_id, 1);
                    } else {
                        rt.set_var_int(&loop_name, 1);
                    }
                }
                let body = &in_.body;
                let fast_b = if in_.fast_loop {
                    in_.body.first()
                } else {
                    None
                };
                let fast_expr_b = if in_.fast_expr_loop {
                    in_.body.first()
                } else {
                    None
                };
                if let Some(b) = fast_b.or(fast_expr_b) {
                    rt.set_line(b.line);
                }
                loop {
                    if rt.stop() {
                        if !live {
                            sync_loop_var(rt, &frames, loop_id, &loop_name);
                        }
                        return rt.output();
                    }
                    if let Some(b) = fast_b {
                        if !rt.assign_int_fast(b.prefix_id, b.v_type, b.fast_int.unwrap_or(0)) {
                            rt.assign(b.line, &b.text, b.v_type, &b.prefix, &b.suffix);
                        }
                    } else if let Some(b) = fast_expr_b {
                        if let Some(plan) = &b.expr_plan {
                            if !rt.assign_expr_fast(b.prefix_id, plan) {
                                rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix);
                            }
                        }
                    } else {
                        for b in body {
                            match b.op {
                                Op::Line => {
                                    rt.set_line(b.line);
                                    let s = rt.line(b.line, &b.text, b.lower.as_deref());
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::Assign => {
                                    rt.set_line(b.line);
                                    let s = exec_assign(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignExpr => {
                                    rt.set_line(b.line);
                                    let s = exec_assign_expr(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignConst => {
                                    rt.set_line(b.line);
                                    let s = exec_assign_const(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignVar => {
                                    rt.set_line(b.line);
                                    let s = exec_assign_var(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::OutLower => {
                                    rt.set_line(b.line);
                                    let s = match &b.lower {
                                        Some(plan) => rt.out_lower(plan),
                                        None => rt.line(b.line, &b.text, None),
                                    };
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::CallFast => {
                                    rt.set_line(b.line);
                                    let s = exec_call_fast(rt, b);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignCallFast => {
                                    rt.set_line(b.line);
                                    let s = exec_assign_call_fast(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                _ => {}
                            }
                            if rt.stop() {
                                if !live {
                                    sync_loop_var(rt, &frames, loop_id, &loop_name);
                                }
                                return rt.output();
                            }
                        }
                    }
                    let more = {
                        let f = frames.last_mut().unwrap();
                        let wrote = f.own_written;
                        f.own_written = false;
                        if !var_safe && wrote {
                            let (new_val, changed, break_loop) = if f.var_id != 0 {
                                rt.loop_var_changed_id(f.var_id, f.i)
                            } else {
                                rt.loop_var_changed(&f.var_name, f.i)
                            };
                            if !break_loop && changed {
                                f.i = new_val;
                            }
                        }
                        f.i += 1;
                        f.count < 0 || f.i <= f.count
                    };
                    if !more {
                        break;
                    }
                    if live {
                        let i = frames.last().unwrap().i;
                        if !loop_name.is_empty() {
                            if loop_id != 0 {
                                rt.set_var_int_id(loop_id, i);
                            } else {
                                rt.set_var_int(&loop_name, i);
                            }
                        }
                    }
                }
                if !live && !loop_name.is_empty() {
                    let last = frames
                        .last()
                        .map(|f| if f.count < 0 { f.i } else { f.count })
                        .unwrap_or(1);
                    sync_loop_var_value(rt, loop_id, &loop_name, last);
                }
                pc = in_.end as isize - 1;
            }
            Op::LoopPop => {
                frames.pop();
            }
            Op::Break => {
                frames.truncate(in_.end as usize);
                pc = in_.arg as isize - 1;
            }
            Op::Halt => {
                rt.halt();
                rt.scope_reset();
                return rt.output();
            }
            Op::HaltOut => {
                let t = rt.line(in_.line, &in_.text, None);
                rt.append(&t);
                rt.halt();
                rt.scope_reset();
                return rt.output();
            }
            Op::JsonBlock => {
                let s = rt.json_block(&in_.text, &in_.lines);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::NewJsonBlock => {
                let s = rt.new_json_block(&in_.text, &in_.lines);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::FuncBlock => {
                let s = rt.func_block(&in_.text, &in_.lines, &in_.line_nums);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::TryBlock => {
                let s = rt.try_block(
                    &in_.text,
                    &in_.lines,
                    &in_.line_nums,
                    &in_.finally_lines,
                    &in_.finally_line_nums,
                );
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::TxBlock => {
                let s = rt.tx_block(
                    &in_.text,
                    &in_.lines,
                    &in_.line_nums,
                    &in_.commit_lines,
                    &in_.commit_line_nums,
                    &in_.rollback_lines,
                    &in_.rollback_line_nums,
                    &in_.rollback_var,
                );
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::ConcurrentBlock => {
                let s = rt.concurrent_block(&in_.text, &in_.units, &in_.unit_line_nums);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::ConcurrentForEach => {
                let s = rt.concurrent_for_each(&in_.text, &in_.lines, &in_.line_nums);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::ForEachInit => {
                let depth = frames.len();
                let count = rt.for_each_init(depth, &in_.text);
                frames.push(Frame {
                    var_name: String::new(),
                    var_id: 0,
                    count,
                    i: 0,
                    own_written: false,
                });
                if count < 1 {
                    pc = in_.end as isize - 1;
                } else {
                    rt.for_each_next(depth, 0);
                }
            }
            Op::ForEachEnd => {
                let arg = in_.arg;
                let depth = frames.len() - 1;
                let (i, count) = {
                    let f = frames.last_mut().unwrap();
                    f.i += 1;
                    (f.i, f.count)
                };
                if i < count {
                    rt.for_each_next(depth, i);
                    pc = arg as isize - 1;
                }
            }
            Op::ForEachPop => {
                frames.pop();
            }
            Op::VarNewJsonBlock => {
                let s = rt.var_new_json_block(&in_.text, &in_.lines);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::ValChainBlock => {
                let s = rt.val_chain_block(&in_.text, &in_.lines);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::ValTextBlock => {
                let s = rt.val_text_block(&in_.text, &in_.lines, in_.arg);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::Switch => {
                let v = rt.resolve(&in_.text);
                switch_vals.push(v);
            }
            Op::SwitchCase => {
                let subject = switch_vals.last().cloned().unwrap_or_default();
                let case = rt.resolve(&in_.text);
                let matched = case
                    .split(crate::compile::MATCH_CASE_SEP)
                    .any(|v| v == subject);
                if !matched {
                    pc = in_.arg as isize - 1;
                }
            }
            Op::MatchPattern => {
                let subject = switch_vals.last().cloned().unwrap_or_default();
                let mut matched = rt.match_pattern(&subject, &in_.text);
                if matched && !in_.expr.is_empty() {
                    matched = rt.cond(&in_.expr);
                    if !matched {
                        rt.match_unbind();
                    }
                }
                if !matched {
                    pc = in_.arg as isize - 1;
                }
            }
            Op::Guard => {
                if !rt.cond(&in_.expr) {
                    pc = in_.arg as isize - 1;
                }
            }
            Op::SwitchPop => {
                switch_vals.pop();
            }
            Op::ScopePush => {
                rt.scope_push();
            }
            Op::ScopePop => {
                rt.scope_pop_to(in_.arg as usize);
            }
        }
        pc += 1;
    }
    rt.output()
}
