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
    fn loop_count(&mut self, expr: &str) -> i64;
    fn loop_range(&mut self, expr: &str) -> (i64, i64);
    fn stop(&self) -> bool;
    fn halt(&mut self);
    fn loop_var_changed(&mut self, name: &str, cur: i64) -> (i64, bool, bool);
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
    fn assign(
        &mut self,
        line: i64,
        text: &str,
        v_type: i8,
        prefix: &str,
        suffix: &str,
    ) -> String;
}

fn uses_line_var(instrs: &[Instr]) -> bool {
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
    count: i64,
    i: i64,
    /// 本轮内是否有「本层语句」直接改写了循环变量（赋值 / 输出行写同名变量）。
    /// 循环自身每轮的记账写入、以及内层循环的记账写入都不算，避免嵌套同名循环互相干扰。
    own_written: bool,
}

/// 若语句在本层直接写了循环变量（同名），标记最近的同名循环帧。
/// 只用于「循环体内改写循环变量 ⇒ 循环按改写值步进」这一既有语义的判定。
fn mark_loop_var_write(frames: &mut [Frame], stmt: &str) {
    let (vt, name, _suffix) = crate::util::val_text_test(stmt);
    if vt == 0 || name.is_empty() {
        return;
    }
    if let Some(f) = frames.iter_mut().rev().find(|f| f.var_name == name) {
        f.own_written = true;
    }
}

/// 执行字节码，返回累积输出。
pub fn run(instrs: &[Instr], rt: &mut dyn Runtime) -> String {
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

    let skip_line = !uses_line_var(instrs);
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
                mark_loop_var_write(&mut frames, &in_.text);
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
                let s = rt.assign(
                    in_.line,
                    &in_.text,
                    in_.v_type,
                    &in_.prefix,
                    &in_.suffix,
                );
                mark_loop_var_write(&mut frames, &in_.text);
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
                    count: in_.arg,
                    i: 1,
                    own_written: false,
                });
                if in_.arg == 0 {
                    pc = in_.end as isize - 1;
                } else if !in_.text.is_empty() {
                    // 死循环框可只写 `死循环>`（无循环变量），此时不写变量表。
                    rt.set_var_int(&in_.text, 1);
                }
            }
            Op::LoopDyn => {
                let count = rt.loop_count(&in_.expr);
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    count,
                    i: 1,
                    own_written: false,
                });
                if count < 1 {
                    pc = in_.end as isize - 1;
                } else {
                    rt.set_var_int(&in_.text, 1);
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
                    count: end,
                    i: start,
                    own_written: false,
                });
                if end < start {
                    pc = in_.end as isize - 1;
                } else {
                    rt.set_var_int(&in_.text, start);
                }
            }
            Op::WhileLoop => {
                frames.push(Frame {
                    var_name: String::new(),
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
                    let (new_val, changed, break_loop) =
                        rt.loop_var_changed(&f.var_name, f.i);
                    if !break_loop && changed {
                        f.i = new_val;
                    }
                }
                f.i += 1;
                if f.count < 0 || f.i <= f.count {
                    let (name, i) = (f.var_name.clone(), f.i);
                    if !name.is_empty() {
                        rt.set_var_int(&name, i);
                    }
                    pc = arg as isize - 1;
                }
            }
            Op::LoopFast => {
                // 融合循环：循环体仅由叶子指令（Nop/Line/Assign，编译期保证）组成，在单条指令内
                // 跑完整个循环，省去每轮一次的指令分发与 OpLoopEnd。步进/改写语义与 OpLoopEnd 保持一致。
                frames.push(Frame {
                    var_name: in_.text.clone(),
                    count: in_.arg,
                    i: 1,
                    own_written: false,
                });
                if !in_.text.is_empty() {
                    rt.set_var_int(&in_.text, 1);
                }
                let loop_name = in_.text.clone();
                let var_safe = in_.var_safe;
                let body = &in_.body;
                loop {
                    // 每轮检查一次停止/取消标志（覆盖空循环体等极端情况）。
                    if rt.stop() {
                        return rt.output();
                    }
                    for b in body {
                        match b.op {
                            Op::Line => {
                                if !skip_line {
                                    rt.set_line(b.line);
                                }
                                let s = rt.line(b.line, &b.text, b.lower.as_deref());
                                mark_loop_var_write(&mut frames, &b.text);
                                if !s.is_empty() {
                                    rt.append(&s);
                                }
                            }
                            Op::Assign => {
                                if !skip_line {
                                    rt.set_line(b.line);
                                }
                                let s = rt.assign(
                                    b.line,
                                    &b.text,
                                    b.v_type,
                                    &b.prefix,
                                    &b.suffix,
                                );
                                mark_loop_var_write(&mut frames, &b.text);
                                if !s.is_empty() {
                                    rt.append(&s);
                                }
                            }
                            _ => {}
                        }
                        if rt.stop() {
                            return rt.output();
                        }
                    }
                    let more = {
                        let f = frames.last_mut().unwrap();
                        // 与 OpLoopEnd 一致：只有本层语句改写了循环变量才跟随改写值步进。
                        let wrote = f.own_written;
                        f.own_written = false;
                        if !var_safe && wrote {
                            let (new_val, changed, break_loop) =
                                rt.loop_var_changed(&f.var_name, f.i);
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
                    let i = frames.last().unwrap().i;
                    if !loop_name.is_empty() {
                        rt.set_var_int(&loop_name, i);
                    }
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
                return rt.output();
            }
            Op::HaltOut => {
                let t = in_.text.clone();
                rt.append(&t);
                rt.halt();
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
                if switch_vals.last().map(|s| s.as_str()) != Some(rt.resolve(&in_.text).as_str()) {
                    pc = in_.arg as isize - 1;
                }
            }
            Op::SwitchPop => {
                switch_vals.pop();
            }
        }
        pc += 1;
    }
    rt.output()
}
