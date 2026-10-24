//! 栈式字节码 VM。

use std::collections::HashMap;

use crate::compile::{Instr, Op};
use crate::lower::LowerPlan;

/// VM 与运行时之间的接口。
pub trait Runtime {
    fn line(&mut self, line: i64, text: &str, lower: Option<&LowerPlan>) -> String;
    fn append(&mut self, s: &str);
    fn output(&self) -> String;
    fn cond(&mut self, expr: &str) -> bool;
    fn resolve(&mut self, expr: &str) -> String;
    fn set_line(&mut self, line: i64);
    fn jump_abs_offset(&mut self, expr: &str) -> Option<i64>;
    fn set_var_int(&mut self, name: &str, value: i64);
    /// 按静态槽 ID 写循环变量（跳过字符串哈希）。
    fn set_var_int_id(&mut self, id: u32, value: i64);
    fn loop_count(&mut self, expr: &str) -> i64;
    fn loop_range(&mut self, expr: &str) -> (i64, i64);
    fn stop(&self) -> bool;
    fn halt(&mut self);
    fn loop_var_changed(&mut self, name: &str, cur: i64) -> (i64, bool, bool);
    /// 按静态槽 ID 检查循环变量是否被改写。
    fn loop_var_changed_id(&mut self, id: u32, cur: i64) -> (i64, bool, bool);
    /// 进入块级作用域。
    fn scope_push(&mut self);
    /// 退出块级作用域到指定深度（幂等）。
    fn scope_pop_to(&mut self, depth: usize);
    /// 清空块级作用域（`跳行` / 终止执行时复位）。
    fn scope_reset(&mut self);
    /// `a+:1` 一类「整数自增/自减/自乘」快路径；未处理时返回 false 回退通用赋值。
    fn assign_int_fast(&mut self, id: u32, v_type: i8, arg: i64) -> bool;
    /// `a:[表达式]` 的编译期表达式快路径；失败时返回 false 回退通用赋值。
    fn assign_expr_fast(&mut self, id: u32, plan: &crate::expr::ExprPlan) -> bool;
    /// `a:字面量` 的常量赋值快路径。
    fn assign_const_fast(&mut self, id: u32, value: &str) -> bool;
    /// `a:%b%` 的整体变量复制快路径；源变量不存在时返回 false 回退通用赋值。
    fn assign_var_fast(&mut self, id: u32, src: u32) -> bool;
    /// 纯输出行：按编译期分段计划渲染。
    fn out_lower(&mut self, plan: &LowerPlan) -> String;
    /// 整行 `$函数 …$` 直接调用。
    fn call_fast(&mut self, args: &crate::inputs::Args, slots: &[Option<u32>]) -> String;
    /// `变量:$函数 …$` 直接调用并赋值。
    fn assign_call_fast(
        &mut self,
        id: u32,
        args: &crate::inputs::Args,
        slots: &[Option<u32>],
    ) -> bool;
    fn json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn new_json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String;
    fn exec_func_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String;
    fn try_block(&mut self, text: &str, lines: &[String], line_nums: &[i64]) -> String;
    fn for_each_init(&mut self, depth: usize, text: &str) -> i64;
    fn for_each_next(&mut self, depth: usize, idx: i64) -> bool;
    fn var_new_json_block(&mut self, text: &str, lines: &[String]) -> String;
    fn val_chain_block(&mut self, text: &str, lines: &[String]) -> String;
    fn val_text_block(&mut self, text: &str, lines: &[String], raw: bool) -> String;
    fn assign(&mut self, line: i64, text: &str, v_type: i8, prefix: &str, suffix: &str) -> String;
    /// 尝试用 Cranelift 原生代码执行整条 `LoopFast`（未启用 / 不满足条件时返回 false）。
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
    /// 循环变量槽 ID（0 = 未槽化）。
    var_id: u32,
    count: i64,
    i: i64,
    /// 本轮内是否有「本层语句」直接改写了循环变量（赋值 / 输出行写同名变量）。
    /// 循环自身每轮的记账写入、以及内层循环的记账写入都不算，避免嵌套同名循环互相干扰。
    own_written: bool,
}

/// 若语句在本层直接写了循环变量（同名），标记最近的同名循环帧。
/// 只用于「循环体内改写循环变量 ⇒ 循环按改写值步进」这一既有语义的判定。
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

/// 同 [`run`]，可传入预先算好的 `skip_line`（循环中反复执行同一段字节码时免去每轮扫描）。
pub(crate) fn run_with<R: Runtime>(instrs: &[Instr], rt: &mut R, skip_line: Option<bool>) -> String {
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

    let skip_line = skip_line.unwrap_or_else(|| !uses_line_var(instrs));
    let mut pc: isize = 0;

    while pc < instrs.len() as isize {
        let in_ = &instrs[pc as usize];
        match in_.op {
            Op::Nop => {}
            Op::Line => {
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
                let s = exec_call_fast(rt, in_);
                if !s.is_empty() {
                    rt.append(&s);
                }
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::AssignCallFast => {
                if !skip_line {
                    rt.set_line(in_.line);
                }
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
                // 每轮回跳（while/重复等循环的条件回跳）检查一次停止/取消标志。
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
                if !skip_line {
                    rt.set_line(in_.line);
                }
                // 跳行可能跨出块，作用域一律复位到函数帧，避免残留块级绑定。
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
                    // 死循环框可只写 `死循环>`（无循环变量），此时不写变量表。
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
                // 每轮循环结束检查一次停止/取消标志（覆盖未融合的 `循环`）。
                if rt.stop() {
                    return rt.output();
                }
                let var_safe = in_.var_safe;
                let arg = in_.arg;
                let f = frames.last_mut().unwrap();
                // 只有「本层语句」改写了循环变量时才跟随改写值步进；内层循环的记账写入不算，
                // 否则嵌套同名循环会把外层的计数带乱。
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
                // 原生循环：整段在 JIT 内完成（成功时未压循环帧）。
                #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                if rt.jit_loop(in_) {
                    // `end` 指向配对的 LoopPop；未压帧，直接前进到它之后。
                    pc = in_.end as isize + 1;
                    continue;
                }
                // 融合循环：循环体仅由叶子指令（Nop/Line/Assign，编译期保证）组成，在单条指令内
                // 跑完整个循环，省去每轮一次的指令分发与 OpLoopEnd。步进/改写语义与 OpLoopEnd 保持一致。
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
                // 循环变量在体内完全未被读取时，每轮免去写回；结束 / 提前退出时补齐。
                let live = in_.loop_var_live;
                if !loop_name.is_empty() {
                    if loop_id != 0 {
                        rt.set_var_int_id(loop_id, 1);
                    } else {
                        rt.set_var_int(&loop_name, 1);
                    }
                }
                let body = &in_.body;
                let fast_b = if in_.fast_loop { in_.body.first() } else { None };
                let fast_expr_b = if in_.fast_expr_loop {
                    in_.body.first()
                } else {
                    None
                };
                if let Some(b) = fast_b.or(fast_expr_b) {
                    if !skip_line {
                        rt.set_line(b.line);
                    }
                }
                loop {
                    // 每轮检查一次停止/取消标志（覆盖空循环体等极端情况）。
                    if rt.stop() {
                        if !live {
                            sync_loop_var(rt, &frames, loop_id, &loop_name);
                        }
                        return rt.output();
                    }
                    if let Some(b) = fast_b {
                        // 单条整数赋值：免去逐指令分发 / mark / 输出检查。
                        // 快路径拒绝（如 JSON 文本追加）时回退通用赋值。
                        if !rt.assign_int_fast(b.prefix_id, b.v_type, b.fast_int.unwrap_or(0)) {
                            rt.assign(b.line, &b.text, b.v_type, &b.prefix, &b.suffix);
                        }
                    } else if let Some(b) = fast_expr_b {
                        // 单条编译期表达式赋值。
                        if let Some(plan) = &b.expr_plan {
                            if !rt.assign_expr_fast(b.prefix_id, plan) {
                                rt.assign(b.line, &b.text, 6, &b.prefix, &b.suffix);
                            }
                        }
                    } else {
                        for b in body {
                            match b.op {
                                Op::Line => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = rt.line(b.line, &b.text, b.lower.as_deref());
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::Assign => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = exec_assign(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignExpr => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = exec_assign_expr(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignConst => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = exec_assign_const(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignVar => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = exec_assign_var(rt, b);
                                    mark_loop_var_write(&mut frames, b.write_var_id, &b.write_var);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::OutLower => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = match &b.lower {
                                        Some(plan) => rt.out_lower(plan),
                                        None => rt.line(b.line, &b.text, None),
                                    };
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::CallFast => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
                                    let s = exec_call_fast(rt, b);
                                    if !s.is_empty() {
                                        rt.append(&s);
                                    }
                                }
                                Op::AssignCallFast => {
                                    if !skip_line {
                                        rt.set_line(b.line);
                                    }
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
                        // 与 OpLoopEnd 一致：只有本层语句改写了循环变量才跟随改写值步进。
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
                        // count < 0 = 无限循环（死循环框），与 OpLoopEnd 语义一致。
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
                pc = in_.end as isize - 1; // 落到 OpLoopPop 弹出帧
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
                // `>返回 文案` 的文案按普通输出行求值（`%变量%` / `$函数$`），再终止执行体。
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
            Op::ExecFuncBlock => {
                let s = rt.exec_func_block(&in_.text, &in_.lines, &in_.line_nums);
                rt.append(&s);
                if rt.stop() {
                    return rt.output();
                }
            }
            Op::TryBlock => {
                let s = rt.try_block(&in_.text, &in_.lines, &in_.line_nums);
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
                let s = rt.val_text_block(&in_.text, &in_.lines, in_.arg == 1);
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
