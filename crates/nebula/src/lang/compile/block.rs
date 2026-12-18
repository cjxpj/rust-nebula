//! 各类结构块编译：匹配 / 循环 / JSON 框 / 值链框 / 文本框 / 函数框 / try / 事务。

use crate::lang::ast::{Block, BlockKind, Node};

use super::driver::Compiler;
use super::instr::{Instr, Op};

impl Compiler {
    pub(super) fn compile_block(&mut self, b: &Block) {
        match b.open_kind {
            BlockKind::Match => self.compile_match(b),
            BlockKind::For => self.compile_for(b),
            BlockKind::VarNewJson => self.compile_new_json(b),
            BlockKind::ValChain => self.compile_val_chain(b),
            BlockKind::ValText => self.compile_val_text(b, false),
            BlockKind::ValTextr => self.compile_val_text(b, true),
            BlockKind::Func => self.compile_func(b),
            BlockKind::ForEach => self.compile_for_each(b),
            BlockKind::Try => self.compile_try(b, None),
            BlockKind::Tx => self.compile_tx(b, None, None),
            BlockKind::TxCommit | BlockKind::TxRollback => {
                // 没有配对的 `事务:` 块：解析层已报缩进问题，这里再给一条运行时诊断。
                let mut in_ = Instr::new(Op::Line);
                in_.line = b.open_line;
                in_.text =
                    "$报错 事务块语法错误：`提交:` / `回滚` 缺少配对的 `事务:` 块$".to_string();
                self.emit(in_);
            }
            BlockKind::Finally => {
                for c in &b.children {
                    self.compile_node(c);
                }
            }
        }
    }

    pub(super) fn stmt_texts(children: &[Node]) -> Vec<String> {
        children
            .iter()
            .filter_map(|c| match c {
                Node::Stmt(s) => Some(s.text.clone()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn compile_new_json(&mut self, b: &Block) {
        let lines = if b.raw.len() > 1 {
            b.raw[1..].to_vec()
        } else {
            Vec::new()
        };
        let mut in_ = Instr::new(Op::VarNewJsonBlock);
        in_.text = b.open.clone();
        in_.lines = lines;
        self.emit(in_);
    }

    pub(super) fn compile_val_chain(&mut self, b: &Block) {
        let mut in_ = Instr::new(Op::ValChainBlock);
        in_.text = b.open.clone();
        in_.lines = Self::stmt_texts(&b.children);
        self.emit(in_);
    }

    pub(super) fn compile_val_text(&mut self, b: &Block, raw: bool) {
        let delim = match b.open_kind {
            BlockKind::ValText => "\"\"\"",
            _ => "'''",
        };
        let (dedent, raw_mod, open) = match crate::lang::syntax::text_block_modifiers(&b.open, delim) {
            Some(m) => (m.dedent, m.raw, m.clean),
            None => (false, false, b.open.clone()),
        };
        let mut in_ = Instr::new(Op::ValTextBlock);
        in_.text = open;
        in_.lines = Self::stmt_texts(&b.children);
        // bit0 = 原文（不插值），bit1 = 去缩进（归一化阶段已应用，运行时不再重复处理）。
        in_.arg = (if raw || raw_mod { 1 } else { 0 }) | (if dedent { 2 } else { 0 });
        self.emit(in_);
    }

    pub(super) fn compile_func(&mut self, b: &Block) {
        let mut content = b.raw.clone();
        let mut nums = b.raw_line_nums.clone();
        if !content.is_empty() {
            content.remove(0);
            if !nums.is_empty() {
                nums.remove(0);
            }
        }
        if b.close_line != 0 && !content.is_empty() {
            content.pop();
            if !nums.is_empty() {
                nums.pop();
            }
        }
        let mut in_ = Instr::new(Op::FuncBlock);
        in_.text = b.open.clone();
        in_.lines = content;
        in_.line_nums = nums;
        self.emit(in_);
    }

    /// 取块正文（去掉块头行与 `>` 闭合行）。
    pub(super) fn block_body(b: &Block) -> (Vec<String>, Vec<i64>) {
        let mut content = b.raw.clone();
        let mut nums = b.raw_line_nums.clone();
        if !content.is_empty() {
            content.remove(0);
            if !nums.is_empty() {
                nums.remove(0);
            }
        }
        if b.close_line != 0 && !content.is_empty() {
            content.pop();
            if !nums.is_empty() {
                nums.pop();
            }
        }
        (content, nums)
    }

    pub(super) fn compile_tx(
        &mut self,
        b: &Block,
        commit: Option<&Block>,
        rollback: Option<&Block>,
    ) {
        let (lines, nums) = Self::block_body(b);
        let mut in_ = Instr::new(Op::TxBlock);
        in_.text = b.open.clone();
        in_.lines = lines;
        in_.line_nums = nums;
        if let Some(cb) = commit {
            let (cl, cn) = Self::block_body(cb);
            in_.commit_lines = cl;
            in_.commit_line_nums = cn;
        }
        if let Some(rb) = rollback {
            let (rl, rn) = Self::block_body(rb);
            in_.rollback_lines = rl;
            in_.rollback_line_nums = rn;
            in_.rollback_var = crate::lang::syntax::tx_rollback_var(&rb.open)
                .unwrap_or_default()
                .to_string();
        }
        self.emit(in_);
    }

    pub(super) fn compile_try(&mut self, b: &Block, fin: Option<&Block>) {
        let mut content = b.raw.clone();
        let mut nums = b.raw_line_nums.clone();
        if !content.is_empty() {
            content.remove(0);
            if !nums.is_empty() {
                nums.remove(0);
            }
        }
        if b.close_line != 0 && !content.is_empty() {
            content.pop();
            if !nums.is_empty() {
                nums.pop();
            }
        }
        let mut in_ = Instr::new(Op::TryBlock);
        in_.text = b.open.clone();
        in_.lines = content;
        in_.line_nums = nums;
        if let Some(f) = fin {
            let mut fl = f.raw.clone();
            let mut fnums = f.raw_line_nums.clone();
            if !fl.is_empty() {
                fl.remove(0);
                if !fnums.is_empty() {
                    fnums.remove(0);
                }
            }
            if f.close_line != 0 && !fl.is_empty() {
                fl.pop();
                if !fnums.is_empty() {
                    fnums.pop();
                }
            }
            in_.finally_lines = fl;
            in_.finally_line_nums = fnums;
        }
        self.emit(in_);
    }
}
/// 剥掉循环框头的 `var ` 标记：返回（是否 var 模式, 去掉标记的框头文本）。
pub(super) fn split_loop_scope(open: &str) -> (bool, String) {
    for marker in [
        crate::lang::syntax::FOREVER_OPEN,
        crate::lang::syntax::LOOP_OPEN,
        crate::lang::syntax::EACH_OPEN,
    ] {
        if let Some(rest) = open.strip_prefix(marker) {
            if let Some(rest) = rest.strip_prefix("var ") {
                return (true, format!("{marker}{rest}"));
            }
            return (false, open.to_string());
        }
    }
    if let Some(rest) = open.strip_prefix("var ") {
        (true, rest.to_string())
    } else if let Some(rest) = open.strip_prefix("let ") {
        (false, rest.to_string())
    } else {
        (false, open.to_string())
    }
}
