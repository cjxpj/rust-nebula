//! 运行期中级表示（MIR）：把热点 `Instr` 序列降维成可解释、可去优化的指令流。
//!
//! 当前版本先覆盖无控制流的前缀指令（常量/变量赋值、表达式赋值、安全整数复合赋值、
//! 单槽输出），遇到不支持或语义不确定的指令立即停止降级，由 VM 从对应指令继续执行；
//! 这正是精确 deopt 协议逐步扩大的基础。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bigdecimal::BigDecimal;

static ENABLED: AtomicBool = AtomicBool::new(true);

/// MIR 前缀执行开关（不可信执行或差分测试可关闭）。
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 打开 / 关闭 MIR 前缀执行；关闭后完全走 VM 解释。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

use crate::lang::compile::{Instr, Op};
use crate::lang::lower::LowerPlan;
use crate::runtime::core::model::ExecCtx;
use crate::runtime::core::value::{number, Value};
use crate::runtime::num::number_ops;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Shl,
    Shr,
}

#[derive(Clone, Debug)]
pub enum MirConst {
    Null,
    Bool(bool),
    Number(BigDecimal),
    Str(String),
}

impl MirConst {
    fn to_value(&self) -> Value {
        match self {
            MirConst::Null => Value::Null,
            MirConst::Bool(b) => Value::Bool(*b),
            MirConst::Number(n) => Value::number(n.clone()),
            MirConst::Str(s) => Value::Str(s.clone()),
        }
    }
}

/// 表达式求值栈上的操作（后序）。
#[derive(Clone, Debug)]
pub enum MirExprOp {
    ConstNumber(BigDecimal),
    ConstStr(String),
    Var(u32),
    Neg,
    Bin(MirBinOp),
}

#[derive(Clone, Debug)]
pub enum MirOpKind {
    Push(MirConst),
    Load(u32),
    UnaryNeg,
    Binary(MirBinOp),
    Store { id: u32 },
    CopySlot { dst: u32, src: u32 },
    AssignConst { id: u32, value: MirConst },
    AssignInt { id: u32, op: MirBinOp, arg: i64 },
    OutSlot { id: u32, plan: Arc<LowerPlan> },
}

#[derive(Clone, Debug)]
pub struct MirOp {
    pub kind: MirOpKind,
    /// 对应的原始 `Instr` 下标（deopt 时从此处继续解释）。
    pub src_pc: usize,
    pub line: i64,
    pub side_effect: bool,
}

#[derive(Clone, Debug)]
pub struct MirFunction {
    pub ops: Vec<MirOp>,
    /// 下一个未降级的 `Instr` 下标。
    pub next_pc: usize,
    /// 是否完整覆盖整个 `instrs`。
    pub complete: bool,
}

/// 解释执行结果。
#[derive(Debug)]
pub enum MirOutcome {
    Done(String),
    Deopt { pc: usize, reason: &'static str },
}

#[derive(Debug)]
enum EvalVal {
    Int(i64),
    Dec(BigDecimal),
    Str(String),
}

impl EvalVal {
    fn from_decimal(v: BigDecimal) -> EvalVal {
        if let Some(i) = number::to_safe_i64(&v) {
            EvalVal::Int(i)
        } else {
            EvalVal::Dec(v)
        }
    }

    fn to_decimal(&self) -> BigDecimal {
        match self {
            EvalVal::Int(i) => BigDecimal::from(*i),
            EvalVal::Dec(v) => v.clone(),
            EvalVal::Str(s) => number::parse(s).unwrap_or_default(),
        }
    }

    fn into_value(self) -> Value {
        match self {
            EvalVal::Int(i) => Value::number(i),
            EvalVal::Dec(v) => Value::number(v),
            EvalVal::Str(s) => Value::Str(s),
        }
    }
}

fn from_value(v: &Value) -> Option<EvalVal> {
    match v {
        Value::Number(n) => Some(EvalVal::from_decimal(n.clone())),
        Value::Str(s) => Some(
            number::parse(s.trim())
                .map(EvalVal::from_decimal)
                .unwrap_or_else(|| EvalVal::Str(s.clone())),
        ),
        _ => None,
    }
}

fn safe_int(r: i64) -> Option<i64> {
    if (-number::MAX_SAFE_INT_I64..=number::MAX_SAFE_INT_I64).contains(&r) {
        Some(r)
    } else {
        None
    }
}

fn apply_bin(op: MirBinOp, l: EvalVal, r: EvalVal) -> Option<EvalVal> {
    if matches!(l, EvalVal::Str(_)) || matches!(r, EvalVal::Str(_)) {
        return match op {
            MirBinOp::Add => match (l, r) {
                (EvalVal::Str(a), EvalVal::Str(b)) => Some(EvalVal::Str(format!("{}{}", a, b))),
                _ => None,
            },
            _ => None,
        };
    }
    if let (EvalVal::Int(a), EvalVal::Int(b)) = (&l, &r) {
        let fast = match op {
            MirBinOp::Add => a.checked_add(*b).and_then(safe_int),
            MirBinOp::Sub => a.checked_sub(*b).and_then(safe_int),
            MirBinOp::Mul => a.checked_mul(*b).and_then(safe_int),
            _ => None,
        };
        if let Some(v) = fast {
            return Some(EvalVal::Int(v));
        }
    }
    let a = l.to_decimal();
    let b = r.to_decimal();
    let v = match op {
        MirBinOp::Add => a + b,
        MirBinOp::Sub => a - b,
        MirBinOp::Mul => a * b,
        MirBinOp::Div => number_ops::div(&a, &b).ok()?,
        MirBinOp::Pow => number_ops::pow(&a, &b).ok()?,
        MirBinOp::Shl => number_ops::shl(&a, &b).ok()?,
        MirBinOp::Shr => number_ops::shr(&a, &b).ok()?,
    };
    Some(EvalVal::from_decimal(v))
}

/// 把 `Instr` 序列的可安全翻译前缀降级为 MIR；没有任何可降级指令时返回 None。
pub fn compile_prefix(instrs: &[Instr]) -> Option<MirFunction> {
    let mut ops = Vec::new();
    let mut next_pc = 0usize;
    for (pc, in_) in instrs.iter().enumerate() {
        let mut local: Vec<MirOp> = Vec::new();
        match in_.op {
            Op::AssignConst if in_.prefix_id != 0 => {
                let value = if in_.suffix.trim() == "null" {
                    MirConst::Null
                } else {
                    match number::parse_canonical_literal(&in_.suffix)
                        .or_else(|| number::parse(&in_.suffix))
                    {
                        Some(n) => MirConst::Number(n),
                        None => MirConst::Str(in_.suffix.clone()),
                    }
                };
                local.push(MirOp {
                    kind: MirOpKind::AssignConst {
                        id: in_.prefix_id,
                        value,
                    },
                    src_pc: pc,
                    line: in_.line,
                    side_effect: true,
                });
            }
            Op::AssignVar if in_.prefix_id != 0 && in_.src_id != 0 => {
                local.push(MirOp {
                    kind: MirOpKind::CopySlot {
                        dst: in_.prefix_id,
                        src: in_.src_id,
                    },
                    src_pc: pc,
                    line: in_.line,
                    side_effect: true,
                });
            }
            Op::AssignExpr if in_.prefix_id != 0 => {
                let Some(plan) = in_.expr_plan.as_ref() else {
                    break;
                };
                let expr_ops = plan.mir_ops();
                if expr_ops.is_empty() {
                    break;
                }
                for e in expr_ops {
                    let kind = match e {
                        MirExprOp::ConstNumber(n) => MirOpKind::Push(MirConst::Number(n)),
                        MirExprOp::ConstStr(s) => MirOpKind::Push(MirConst::Str(s)),
                        MirExprOp::Var(id) => MirOpKind::Load(id),
                        MirExprOp::Neg => MirOpKind::UnaryNeg,
                        MirExprOp::Bin(op) => MirOpKind::Binary(op),
                    };
                    local.push(MirOp {
                        kind,
                        src_pc: pc,
                        line: in_.line,
                        side_effect: false,
                    });
                }
                local.push(MirOp {
                    kind: MirOpKind::Store { id: in_.prefix_id },
                    src_pc: pc,
                    line: in_.line,
                    side_effect: true,
                });
            }
            Op::Assign
                if in_.prefix_id != 0
                    && in_.fast_int.is_some()
                    && matches!(in_.v_type, 1 | 2 | 7) =>
            {
                let op = match in_.v_type {
                    1 => MirBinOp::Sub,
                    2 => MirBinOp::Add,
                    _ => MirBinOp::Mul,
                };
                local.push(MirOp {
                    kind: MirOpKind::AssignInt {
                        id: in_.prefix_id,
                        op,
                        arg: in_.fast_int.unwrap_or(0),
                    },
                    src_pc: pc,
                    line: in_.line,
                    side_effect: true,
                });
            }
            Op::OutLower => {
                let Some(plan) = in_.lower.as_ref() else {
                    break;
                };
                let [crate::runtime::render::template::Seg::Slot(id)] = plan.segs.as_slice() else {
                    break;
                };
                local.push(MirOp {
                    kind: MirOpKind::OutSlot {
                        id: *id,
                        plan: plan.clone(),
                    },
                    src_pc: pc,
                    line: in_.line,
                    side_effect: true,
                });
            }
            _ => break,
        }
        if local.is_empty() {
            break;
        }
        ops.extend(local);
        next_pc = pc + 1;
    }
    if ops.is_empty() {
        return None;
    }
    let complete = next_pc == instrs.len();
    Some(MirFunction {
        ops,
        next_pc,
        complete,
    })
}

fn resolve_slot_value(ctx: &ExecCtx, id: u32, plan: &Arc<LowerPlan>) -> Value {
    let v = crate::runtime::render::template::render_lower_cached(
        &ctx.val.scope,
        Some(&ctx.val.root()),
        plan,
    );
    let _ = id;
    v
}

/// 解释执行 MIR；遇到需要回退的指令时返回 `Deopt { pc }`，由调用方从该 `Instr` 继续。
pub fn interpret(ctx: &ExecCtx, func: &MirFunction) -> MirOutcome {
    let mut stack: Vec<EvalVal> = Vec::new();
    let mut last_pc: Option<usize> = None;

    for op in &func.ops {
        if ctx.stop() {
            return MirOutcome::Done(ctx.output.get());
        }
        if last_pc != Some(op.src_pc) {
            if !crate::security::quota::tick(1) {
                ctx.set_stop(true);
                return MirOutcome::Done(ctx.output.get());
            }
            last_pc = Some(op.src_pc);
        }
        crate::runtime::exec::interp::set_line_state(ctx, op.line);
        match &op.kind {
            MirOpKind::Push(c) => stack.push(match c {
                MirConst::Null | MirConst::Bool(_) => return MirOutcome::Deopt {
                    pc: op.src_pc,
                    reason: "const-not-expression",
                },
                MirConst::Number(n) => EvalVal::from_decimal(n.clone()),
                MirConst::Str(s) => EvalVal::Str(s.clone()),
            }),
            MirOpKind::Load(id) => {
                let Some(v) = ctx.val.get_id(*id) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "missing-slot",
                    };
                };
                let Some(ev) = from_value(&v) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "non-numeric",
                    };
                };
                stack.push(ev);
            }
            MirOpKind::UnaryNeg => {
                let Some(v) = stack.pop() else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "stack-underflow",
                    };
                };
                match v {
                    EvalVal::Int(i) => match i.checked_neg().and_then(safe_int) {
                        Some(n) => stack.push(EvalVal::Int(n)),
                        None => stack.push(EvalVal::Dec(-BigDecimal::from(i))),
                    },
                    EvalVal::Dec(n) => stack.push(EvalVal::Dec(-n)),
                    EvalVal::Str(_) => {
                        return MirOutcome::Deopt {
                            pc: op.src_pc,
                            reason: "neg-type",
                        }
                    }
                }
            }
            MirOpKind::Binary(bin) => {
                let Some(r) = stack.pop() else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "stack-underflow",
                    };
                };
                let Some(l) = stack.pop() else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "stack-underflow",
                    };
                };
                let Some(v) = apply_bin(*bin, l, r) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "binary-semantics",
                    };
                };
                stack.push(v);
            }
            MirOpKind::Store { id } => {
                let Some(v) = stack.pop() else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "stack-underflow",
                    };
                };
                crate::runtime::exec::interp::put_var_slot(ctx, *id, v.into_value());
            }
            MirOpKind::CopySlot { dst, src } => {
                let Some(v) = ctx.val.get_id(*src) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "missing-src-slot",
                    };
                };
                crate::runtime::exec::interp::put_var_slot(ctx, *dst, v);
            }
            MirOpKind::AssignConst { id, value } => {
                crate::runtime::exec::interp::put_var_slot(ctx, *id, value.to_value());
            }
            MirOpKind::AssignInt { id, op: bin, arg } => {
                let Some(current) = ctx.val.get_id(*id) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "missing-assign-slot",
                    };
                };
                let Value::Number(n) = current else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "non-numeric-assign",
                    };
                };
                let Some(x) = number::to_safe_i64(&n) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "unsafe-int",
                    };
                };
                let res = match bin {
                    MirBinOp::Sub => x.checked_sub(*arg),
                    MirBinOp::Add => x.checked_add(*arg),
                    MirBinOp::Mul => x.checked_mul(*arg),
                    _ => None,
                };
                let Some(r) = res.and_then(safe_int) else {
                    return MirOutcome::Deopt {
                        pc: op.src_pc,
                        reason: "int-overflow",
                    };
                };
                crate::runtime::exec::interp::put_var_slot(ctx, *id, Value::number(r));
            }
            MirOpKind::OutSlot { id, plan } => {
                let v = resolve_slot_value(ctx, *id, plan);
                let s = crate::runtime::core::value::convert::any_to_string(&v);
                if !s.is_empty() {
                    if let Value::Bytes(b) = &v {
                        ctx.sys.set_last_out_bytes(s.clone(), b.clone());
                    } else {
                        crate::runtime::exec::interp::record_out_value(
                            ctx.sys.as_ref(),
                            &s,
                            &v,
                        );
                    }
                }
                crate::runtime::exec::interp::append_output(ctx, &s);
            }
        }
        if ctx.stop() {
            return MirOutcome::Done(ctx.output.get());
        }
    }

    if func.complete {
        MirOutcome::Done(ctx.output.get())
    } else {
        MirOutcome::Deopt {
            pc: func.next_pc,
            reason: "unsupported-instruction",
        }
    }
}
