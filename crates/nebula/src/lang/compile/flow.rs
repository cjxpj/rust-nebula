//! 扁平 if 链（`如果:` … `否则如果:` … `否则` … `如果尾`）的编译。

use crate::lang::ast::Node;

use super::driver::Compiler;
use super::instr::{Instr, Op};
use super::stmt::fold_arith;

impl Compiler {
    /// 编译扁平 if 链（`如果:条件` … `否则如果:条件` … `否则` … `如果尾`）。
    pub(super) fn compile_inline_if(&mut self, nodes: &[Node], start: usize, cond: &str) -> usize {
        // 初始化语句 `如果:赋值;条件`：先执行赋值，再按条件分支；声明式赋值把作用域限定在整个判断链内。
        let (init_text, first_cond) = match crate::lang::syntax::split_if_init(cond) {
            Some((init, rest)) => (Some(init), rest),
            None => (None, cond),
        };
        let init_line = match &nodes[start] {
            Node::Stmt(s) => s.line,
            _ => 0,
        };
        let init_depth = self.scope_depth;
        let mut init_scoped = false;
        if let Some(init) = init_text {
            let decl = crate::lang::syntax::lex_assign(init)
                .map(|a| a.decl)
                .unwrap_or(crate::lang::syntax::Decl::None);
            if matches!(decl, crate::lang::syntax::Decl::Let | crate::lang::syntax::Decl::Const) {
                self.scope_push();
                init_scoped = true;
            }
            self.compile_stmt(init_line, init);
        }
        let mut branches: Vec<(String, Vec<Node>)> = Vec::new();
        let mut cur_cond = first_cond.to_string();
        let mut cur_body: Vec<Node> = Vec::new();
        let mut i = start + 1;
        let mut end_index = nodes.len() - 1;
        let mut has_endif = false;
        let mut nested = 0i32;

        'parse: while i < nodes.len() {
            let s = match &nodes[i] {
                Node::Stmt(s) => s,
                other => {
                    cur_body.push(other.clone());
                    i += 1;
                    continue;
                }
            };
            let t = &s.text;
            if inline_if_start(t).is_some() {
                nested += 1;
                cur_body.push(nodes[i].clone());
                i += 1;
                continue;
            }
            if nested > 0 {
                if inline_is_endif(t) {
                    nested -= 1;
                }
                cur_body.push(nodes[i].clone());
                i += 1;
                continue;
            }
            if let Some(c2) = inline_elif_cond(t) {
                branches.push((cur_cond.clone(), std::mem::take(&mut cur_body)));
                cur_cond = c2;
                i += 1;
                continue;
            }
            if inline_is_else(t) {
                branches.push((cur_cond.clone(), std::mem::take(&mut cur_body)));
                let mut depth = 0i32;
                let mut j = i + 1;
                while j < nodes.len() {
                    if let Node::Stmt(s2) = &nodes[j] {
                        if inline_if_start(&s2.text).is_some() {
                            depth += 1;
                        } else if inline_is_endif(&s2.text) {
                            if depth == 0 {
                                break;
                            }
                            depth -= 1;
                        }
                    }
                    j += 1;
                }
                branches.push((String::new(), nodes[i + 1..j].to_vec()));
                if j < nodes.len() {
                    has_endif = true;
                    end_index = j;
                }
                break 'parse;
            }
            if inline_is_endif(t) {
                branches.push((cur_cond.clone(), std::mem::take(&mut cur_body)));
                has_endif = true;
                end_index = i;
                break 'parse;
            }
            cur_body.push(nodes[i].clone());
            i += 1;
        }
        if i >= nodes.len() {
            branches.push((cur_cond.clone(), cur_body));
        }

        let mut if_end_jumps: Vec<usize> = Vec::new();
        let last_idx = branches.len().saturating_sub(1);
        for (idx, (bcond, bbody)) in branches.iter().enumerate() {
            let last = idx == last_idx;
            if bcond.is_empty() {
                let outer = self.scope_depth;
                let scoped = Self::body_declares(bbody);
                if scoped {
                    self.scope_push();
                }
                self.compile_nodes(bbody);
                if scoped {
                    self.scope_pop_to(outer);
                }
                if !last {
                    break;
                }
                continue;
            }
            let mut jf_in = Instr::new(Op::JumpIfFalse);
            jf_in.text = fold_arith(bcond);
            let jf = self.emit(jf_in);
            let outer = self.scope_depth;
            let scoped = Self::body_declares(bbody);
            if scoped {
                self.scope_push();
            }
            self.compile_nodes(bbody);
            if scoped {
                self.scope_pop_to(outer);
            }
            if !last && has_endif {
                let jmp = self.emit(Instr::new(Op::Jump));
                if_end_jumps.push(jmp);
            } else if !last {
                self.emit_inline_break();
            }
            self.instrs[jf].arg = self.instrs.len() as i64;
        }
        let end = if init_scoped {
            self.scope_pop_to(init_depth)
        } else {
            self.instrs.len()
        } as i64;
        for idx in if_end_jumps {
            self.instrs[idx].arg = end;
        }
        end_index
    }
}
pub(super) fn inline_if_start(text: &str) -> Option<String> {
    if let Some(rest) = text.strip_prefix("如果:") {
        let cond = rest.trim();
        return (!cond.ends_with(':')).then(|| cond.to_string());
    }
    if let Some(rest) = text.strip_prefix("if:") {
        let cond = rest.trim();
        return (!cond.ends_with(':')).then(|| cond.to_string());
    }
    None
}

pub(super) fn inline_elif_cond(text: &str) -> Option<String> {
    if text.len() > 13 && text.starts_with("否则如果:") {
        let cond = text[13..].trim();
        return (!cond.is_empty() && !cond.ends_with(':')).then(|| cond.to_string());
    }
    if text.len() > 5 && text.starts_with("elif:") {
        let cond = text[5..].trim();
        return (!cond.is_empty() && !cond.ends_with(':')).then(|| cond.to_string());
    }
    None
}

pub(super) fn inline_is_else(text: &str) -> bool {
    text == "else" || text == "否则"
}

pub(super) fn inline_is_endif(text: &str) -> bool {
    text == "如果尾"
}
