//! 编译器驱动：持有输出指令与块栈，串起各类语句 / 块的编译入口。

use std::sync::Arc;

use crate::lang::ast::{BlockKind, Node};

use super::ctx::{BlockCtx, BlockKindCtx};
use super::flow::inline_if_start;
use super::instr::{Instr, Op};

pub(super) struct Compiler {
    pub(super) instrs: Vec<Instr>,
    pub(super) blocks: Vec<BlockCtx>,
    pub(super) frame_depth: usize,
    pub(super) scope_depth: usize,
    pub(super) end_jumps: Vec<usize>,
    pub(super) env: Arc<crate::lang::lower::FoldEnv>,
}
impl Compiler {
    pub(super) fn emit(&mut self, mut in_: Instr) -> usize {
        in_.prepare_runtime();
        self.instrs
            .push(std::mem::replace(&mut in_, Instr::new(Op::Nop)));
        self.instrs.len() - 1
    }

    pub(super) fn compile_nodes(&mut self, nodes: &[Node]) {
        let mut i = 0;
        while i < nodes.len() {
            if let Node::Stmt(s) = &nodes[i] {
                if let Some(cond) = inline_if_start(&s.text) {
                    i = self.compile_inline_if(nodes, i, &cond) + 1;
                    continue;
                }
            }
            if let Node::Block(b) = &nodes[i] {
                if b.open_kind == BlockKind::Try {
                    let mut fin = None;
                    let mut next = i + 1;
                    while let Some(Node::Stmt(s)) = nodes.get(next) {
                        if s.text.trim().is_empty() {
                            next += 1;
                        } else {
                            break;
                        }
                    }
                    if let Some(Node::Block(fb)) = nodes.get(next) {
                        if fb.open_kind == BlockKind::Finally {
                            fin = Some(fb);
                            next += 1;
                        }
                    }
                    self.compile_try(b, fin);
                    i = next;
                    continue;
                }
                if b.open_kind == BlockKind::Tx {
                    // 事务块与其同级兄弟块 `提交:` / `回滚 变量:` 合并成一条指令。
                    let mut commit = None;
                    let mut rollback = None;
                    let mut next = i + 1;
                    loop {
                        while let Some(Node::Stmt(s)) = nodes.get(next) {
                            if s.text.trim().is_empty() {
                                next += 1;
                            } else {
                                break;
                            }
                        }
                        match nodes.get(next) {
                            Some(Node::Block(cb))
                                if cb.open_kind == BlockKind::TxCommit && commit.is_none() =>
                            {
                                commit = Some(cb);
                                next += 1;
                            }
                            Some(Node::Block(rb))
                                if rb.open_kind == BlockKind::TxRollback && rollback.is_none() =>
                            {
                                rollback = Some(rb);
                                next += 1;
                            }
                            _ => break,
                        }
                    }
                    self.compile_tx(b, commit, rollback);
                    i = next;
                    continue;
                }
            }
            self.compile_node(&nodes[i]);
            i += 1;
        }
    }

    /// 块体是否需要块级作用域：let / const 声明，或严格模式下要收敛的隐式赋值。
    ///
    /// 隐式赋值在普通模式下仍写函数帧（行为不变）；严格模式会写最内层块，
    /// 因此这里也要为含隐式赋值的块生成作用域。
    pub(super) fn body_declares(body: &[Node]) -> bool {
        body.iter().any(|n| match n {
            Node::Stmt(s) => {
                let t = s.text.trim_start();
                if t.starts_with("let ") || t.starts_with("const ") {
                    return true;
                }
                crate::lang::syntax::lex_assign(&s.text)
                    .is_some_and(|a| a.decl == crate::lang::syntax::Decl::None)
            }
            Node::Block(b) => Self::body_declares(&b.children),
        })
    }

    /// 块体内是否有 let / const 声明（必须保留块级作用域，不能压成循环快路径）。
    pub(super) fn body_has_decl(body: &[Node]) -> bool {
        body.iter().any(|n| match n {
            Node::Stmt(s) => {
                let t = s.text.trim_start();
                t.starts_with("let ") || t.starts_with("const ")
            }
            Node::Block(b) => Self::body_has_decl(&b.children),
        })
    }

    /// 生成进入块级作用域指令。
    pub(super) fn scope_push(&mut self) {
        self.emit(Instr::new(Op::ScopePush));
        self.scope_depth += 1;
    }

    /// 生成退出到 depth 的块级作用域指令，并恢复编译期深度。
    pub(super) fn scope_pop_to(&mut self, depth: usize) -> usize {
        let mut in_ = Instr::new(Op::ScopePop);
        in_.arg = depth as i64;
        let pc = self.emit(in_);
        self.scope_depth = depth;
        pc
    }

    pub(super) fn compile_node(&mut self, n: &Node) {
        match n {
            Node::Stmt(s) => self.compile_stmt(s.line, &s.text),
            Node::Block(b) => self.compile_block(b),
        }
    }
    pub(super) fn find_block(&self, kind: BlockKindCtx) -> Option<usize> {
        (0..self.blocks.len())
            .rev()
            .find(|&i| self.blocks[i].kind == kind)
    }

    pub(super) fn find_loop_block(&self) -> Option<usize> {
        (0..self.blocks.len()).rev().find(|&i| {
            matches!(
                self.blocks[i].kind,
                BlockKindCtx::For | BlockKindCtx::ForEach
            )
        })
    }

    pub(super) fn emit_break(&mut self, kind: BlockKindCtx) -> bool {
        let Some(i) = self.find_block(kind) else {
            return false;
        };
        let idx = self.emit(Instr::new(Op::Break));
        self.blocks[i].breaks.push(idx);
        true
    }

    /// 跳出最内层循环（循环 / 遍历），供 break 使用。
    pub(super) fn emit_break_any_loop(&mut self) -> bool {
        let Some(i) = self.find_loop_block() else {
            return false;
        };
        let idx = self.emit(Instr::new(Op::Break));
        self.blocks[i].breaks.push(idx);
        true
    }

    pub(super) fn emit_skip(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        if let Some(i) = self.find_loop_block() {
            let idx = self.emit(Instr::new(Op::Jump));
            self.blocks[i].continues.push(idx);
            return true;
        }
        let top = self.blocks.len() - 1;
        let idx = self.emit(Instr::new(Op::Jump));
        self.blocks[top].skips.push(idx);
        true
    }

    pub(super) fn emit_inline_break(&mut self) {
        if self.emit_skip() {
            return;
        }
        let idx = self.emit(Instr::new(Op::Jump));
        self.end_jumps.push(idx);
    }
}
/// 编译 AST 为指令序列。
pub fn compile(nodes: &[Node]) -> Vec<Instr> {
    compile_with(nodes, Arc::new(crate::lang::lower::FoldEnv::default()))
}

/// 编译 AST 为指令序列，并携带「所属词库的折叠环境」。
pub fn compile_with(nodes: &[Node], env: Arc<crate::lang::lower::FoldEnv>) -> Vec<Instr> {
    let mut c = Compiler {
        instrs: Vec::new(),
        blocks: Vec::new(),
        frame_depth: 0,
        scope_depth: 0,
        end_jumps: Vec::new(),
        env,
    };
    c.compile_nodes(nodes);
    let end = c.instrs.len() as i64;
    for idx in c.end_jumps {
        c.instrs[idx].arg = end;
    }
    c.instrs
}
