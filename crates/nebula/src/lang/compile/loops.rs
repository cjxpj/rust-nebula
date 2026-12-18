//! 循环块编译：计数 / 范围 / 条件循环、遍历与循环融合快路径判定。

use crate::lang::ast::Block;

use super::block::split_loop_scope;
use super::ctx::{BlockCtx, BlockKindCtx};
use super::driver::Compiler;
use super::instr::{Instr, Op};
use super::stmt::fold_arith;

impl Compiler {
    pub(super) fn compile_for_each(&mut self, b: &Block) {
        let (var_scope, open) = split_loop_scope(&b.open);
        let mut init = Instr::new(Op::ForEachInit);
        init.text = open;
        // 遍历变量默认按 `let` 语义绑定在遍历自有的块级作用域里，嵌套复用同名
        // 变量时内层遮蔽外层；`var` 模式不新建作用域，键值变量写回外层。
        let outer_depth = self.scope_depth;
        if !var_scope {
            self.scope_push();
        }
        let init_idx = self.emit(init);
        let body_start = self.instrs.len();
        let depth_before = self.scope_depth;
        let scoped = Self::body_declares(&b.children);
        if scoped {
            self.scope_push();
        }
        self.blocks.push(BlockCtx {
            kind: BlockKindCtx::ForEach,
            body_start,
            end_pc: 0,
            pop_pc: 0,
            if_end: 0,
            frame_idx: self.frame_depth,
            breaks: Vec::new(),
            continues: Vec::new(),
            skips: Vec::new(),
        });
        self.frame_depth += 1;
        self.compile_nodes(&b.children);
        let body_pop = if scoped {
            Some(self.scope_pop_to(depth_before))
        } else {
            None
        };
        let top = self.blocks.pop().unwrap();
        self.frame_depth -= 1;
        let mut end_in = Instr::new(Op::ForEachEnd);
        end_in.arg = body_start as i64;
        let end_pc = self.emit(end_in);
        let exit_pc = self.scope_pop_to(outer_depth);
        self.emit(Instr::new(Op::ForEachPop));
        self.instrs[init_idx].end = exit_pc as i64;
        for idx in top.breaks {
            self.instrs[idx].arg = exit_pc as i64;
            self.instrs[idx].end = (top.frame_idx + 1) as i64;
        }
        for idx in top.continues {
            self.instrs[idx].arg = body_pop.unwrap_or(end_pc) as i64;
        }
    }
    pub(super) fn compile_for(&mut self, b: &Block) {
        let (var_scope, open) = split_loop_scope(&b.open);
        let mut instr = Instr::new(Op::Loop);
        instr.text = String::new();
        instr.arg = -1;

        if let Some(rest) = open.strip_prefix(crate::lang::syntax::FOREVER_OPEN) {
            let rest = rest.trim();
            if !rest.is_empty() {
                self.compile_for_while(b, rest);
                return;
            }
        } else {
            let rest = open
                .strip_prefix(crate::lang::syntax::LOOP_OPEN)
                .unwrap_or("")
                .to_string();
            if !rest.contains('=') && rest.trim().parse::<i64>().is_ok() {
                instr.text = String::new();
                let n = rest.trim().parse::<i64>().unwrap_or(0);
                instr.arg = if n < 0 { 0 } else { n };
            } else if let Some((before, after)) = rest.split_once('=') {
                instr.text = before.to_string();
                let expr = after.to_string();
                if let Some((se, ee)) = expr.split_once('~') {
                    if se.trim().is_empty() || ee.trim().is_empty() {
                        // 缺边界（`0~` / `~5`）由 NEB0091 报错；运行时按空循环处理，
                        // 不能落到 loop_bound 的兜底值上把区间撑成 0~1 多跑一轮。
                        instr.op = Op::Loop;
                        instr.arg = 0;
                    } else {
                        instr.op = Op::LoopRange;
                        match (se.parse::<i64>(), ee.parse::<i64>()) {
                            (Ok(s1), Ok(s2)) => {
                                instr.start = s1;
                                instr.arg = s2;
                            }
                            _ => instr.expr = fold_arith(&expr),
                        }
                    }
                } else if let Ok(n) = expr.parse::<i64>() {
                    instr.arg = if n < 0 { 0 } else { n };
                } else {
                    instr.op = Op::LoopDyn;
                    instr.expr = fold_arith(&expr);
                }
            } else {
                // 缺次数的 `循环:头` 已由 check_loop_count_required 报错，不再退化成无限循环。
                instr.text = String::new();
                instr.arg = 0;
            }
        }

        // 循环变量默认按 `let` 语义绑定在循环自有的块级作用域里：嵌套循环复用同名
        // 变量时内层遮蔽外层，内层退出后外层变量恢复原值；`var` 模式不新建作用域，
        // 循环变量直接写回外层并在循环结束后保留最后一次的值。
        let outer_depth = self.scope_depth;
        if !instr.text.is_empty() && !var_scope {
            self.scope_push();
        }

        let loop_idx = self.emit(instr);
        let body_start = self.instrs.len();
        let depth_before = self.scope_depth;
        let scoped = Self::body_declares(&b.children);
        if scoped {
            self.scope_push();
        }
        self.blocks.push(BlockCtx {
            kind: BlockKindCtx::For,
            body_start,
            end_pc: 0,
            pop_pc: 0,
            if_end: 0,
            frame_idx: self.frame_depth,
            breaks: Vec::new(),
            continues: Vec::new(),
            skips: Vec::new(),
        });
        self.frame_depth += 1;
        self.compile_nodes(&b.children);
        let body_pop = if scoped {
            Some(self.scope_pop_to(depth_before))
        } else {
            None
        };
        let top = self.blocks.pop().unwrap();
        self.frame_depth -= 1;

        let loop_text = self.instrs[loop_idx].text.clone();
        // 块级作用域包裹（ScopePush / ScopePop）不属于循环体语义：`let` 已在
        // `body_has_decl` 中排除，其余只是隐式赋值收敛用的壳，剥掉后循环体才能
        // 压成单条快路径 / JIT。
        let loop_body = peel_block_scope(&self.instrs[body_start..]).to_vec();
        // 严格模式下隐式赋值要收敛到块作用域，剥掉外壳会改变语义，因此不融合。
        let scoped_body = loop_body.len() != self.instrs.len() - body_start;
        let mut var_safe = true;
        for bi in &loop_body {
            if !matches!(
                bi.op,
                Op::Assign | Op::AssignExpr | Op::AssignConst | Op::AssignVar | Op::AssignCallFast
            ) || bi.prefix == loop_text
            {
                var_safe = false;
                break;
            }
        }

        if self.instrs[loop_idx].op == Op::Loop
            && self.instrs[loop_idx].arg >= 1
            && top.breaks.is_empty()
            && top.continues.is_empty()
            && fusable_loop_body(&loop_body)
            && !Self::body_has_decl(&b.children)
            && (!scoped_body || !crate::lang::strict::enabled())
        {
            self.instrs[loop_idx].op = Op::LoopFast;
            self.instrs[loop_idx].var_safe = var_safe;
            self.instrs[loop_idx].body = loop_body;
            self.instrs[loop_idx].loop_var_live = self.instrs[loop_idx].compute_loop_var_live();
            self.instrs[loop_idx].fast_loop = self.instrs[loop_idx].compute_fast_loop();
            self.instrs[loop_idx].fast_expr_loop = self.instrs[loop_idx].compute_fast_expr_loop();
        }

        let mut end_in = Instr::new(Op::LoopEnd);
        end_in.arg = body_start as i64;
        end_in.var_safe = var_safe;
        let end_pc = self.emit(end_in);
        let exit_pc = self.scope_pop_to(outer_depth);
        self.emit(Instr::new(Op::LoopPop));
        self.instrs[loop_idx].end = exit_pc as i64;
        for idx in top.breaks {
            self.instrs[idx].arg = exit_pc as i64;
            self.instrs[idx].end = (top.frame_idx + 1) as i64;
        }
        for idx in top.continues {
            self.instrs[idx].arg = body_pop.unwrap_or(end_pc) as i64;
        }
    }

    pub(super) fn compile_for_while(&mut self, b: &Block, cond: &str) {
        self.emit(Instr::new(Op::WhileLoop));
        let cond_pc = self.instrs.len();
        let mut jf_in = Instr::new(Op::JumpIfFalse);
        jf_in.text = fold_arith(cond);
        let jump_if_false = self.emit(jf_in);
        let body_start = self.instrs.len();
        let depth_before = self.scope_depth;
        let scoped = Self::body_declares(&b.children);
        if scoped {
            self.scope_push();
        }
        self.blocks.push(BlockCtx {
            kind: BlockKindCtx::For,
            body_start,
            end_pc: 0,
            pop_pc: 0,
            if_end: 0,
            frame_idx: self.frame_depth,
            breaks: Vec::new(),
            continues: Vec::new(),
            skips: Vec::new(),
        });
        self.frame_depth += 1;
        self.compile_nodes(&b.children);
        let body_pop = if scoped {
            Some(self.scope_pop_to(depth_before))
        } else {
            None
        };
        let top = self.blocks.pop().unwrap();
        self.frame_depth -= 1;
        let mut jmp = Instr::new(Op::Jump);
        jmp.arg = cond_pc as i64;
        self.emit(jmp);
        let exit_pc = self.scope_pop_to(depth_before);
        self.emit(Instr::new(Op::LoopPop));
        self.instrs[jump_if_false].arg = exit_pc as i64;
        for idx in top.breaks {
            self.instrs[idx].arg = exit_pc as i64;
            self.instrs[idx].end = (top.frame_idx + 1) as i64;
        }
        for idx in top.continues {
            self.instrs[idx].arg = body_pop.unwrap_or(cond_pc) as i64;
        }
    }
}
/// 去掉块级作用域外壳：`[ScopePush, ..., ScopePop]` → 内部指令。
pub(super) fn peel_block_scope(body: &[Instr]) -> &[Instr] {
    if body.len() >= 3
        && body.first().map(|i| i.op) == Some(Op::ScopePush)
        && body.last().map(|i| i.op) == Some(Op::ScopePop)
    {
        &body[1..body.len() - 1]
    } else {
        body
    }
}

/// 循环体是否可融合为 OpLoopFast：仅由无副作用叶子指令（Nop/Line/Assign）组成。
pub(super) fn fusable_loop_body(body: &[Instr]) -> bool {
    body.iter().all(|bi| {
        matches!(
            bi.op,
            Op::Nop
                | Op::Line
                | Op::OutLower
                | Op::Assign
                | Op::AssignExpr
                | Op::AssignConst
                | Op::AssignVar
                | Op::CallFast
                | Op::AssignCallFast
        )
    })
}
