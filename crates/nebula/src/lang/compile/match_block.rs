//! 匹配块编译：分支切分、模式 / 守卫指令与跳转回填。

use crate::lang::ast::{Block, Node};

use super::ctx::{BlockCtx, BlockKindCtx};
use super::driver::Compiler;
use super::flow::{inline_if_start, inline_is_endif};
use super::instr::{Instr, Op};
use super::stmt::fold_arith;

impl Compiler {
    pub(super) fn compile_match(&mut self, b: &Block) {
        let subject = b
            .open
            .strip_prefix(crate::lang::syntax::MATCH_OPEN)
            .unwrap_or("")
            .to_string();
        let branches = split_match_branches(&b.children);
        self.blocks.push(BlockCtx {
            kind: BlockKindCtx::If,
            body_start: 0,
            end_pc: 0,
            pop_pc: 0,
            if_end: 0,
            frame_idx: 0,
            breaks: Vec::new(),
            continues: Vec::new(),
            skips: Vec::new(),
        });
        let mut sw = Instr::new(Op::Switch);
        sw.text = fold_arith(&subject);
        self.emit(sw);

        // 每个分支可能由多段模式组成（旧语法：连续条件行共享正文）。
        // steps 记录该分支的匹配指令；同一分支内前一段匹配成功要跳过后续段。
        let mut steps: Vec<usize> = Vec::new();
        let mut guards: Vec<Option<usize>> = Vec::new();
        let mut group_first: Vec<usize> = Vec::new();
        let mut end_jumps: Vec<usize> = Vec::new();
        let mut default_start: i64 = -1;
        let depth_before = self.scope_depth;
        for (cond, body) in branches.iter() {
            if cond.is_empty() {
                default_start = self.instrs.len() as i64;
                let scoped = Self::body_declares(body);
                if scoped {
                    self.scope_push();
                }
                self.compile_nodes(body);
                if scoped {
                    self.scope_pop_to(depth_before);
                }
                continue;
            }
            let raw_parts: Vec<&str> = if cond.contains(MATCH_CASE_SEP) {
                cond.split(MATCH_CASE_SEP).collect()
            } else {
                vec![cond.as_str()]
            };
            let mut parts: Vec<(String, Option<String>, bool)> = Vec::new();
            for raw in raw_parts {
                let (pat_text, guard) = crate::lang::pattern::split_guard(raw);
                let complex = crate::lang::pattern::looks_complex(&pat_text);
                parts.push((pat_text, guard, complex));
            }
            let split_steps = parts.len() > 1 && parts.iter().any(|p| p.2);
            let n_parts = parts.len();
            group_first.push(steps.len());
            let mut complexity = false;
            let mut body_jumps: Vec<usize> = Vec::new();
            if split_steps {
                for (i, (pat_text, guard, complex)) in parts.into_iter().enumerate() {
                    complexity |= complex;
                    let mut gpc = None;
                    if complex {
                        let mut m_in = Instr::new(Op::MatchPattern);
                        m_in.text = pat_text;
                        m_in.expr = guard.clone().unwrap_or_default();
                        steps.push(self.emit(m_in));
                    } else {
                        let mut c_in = Instr::new(Op::SwitchCase);
                        c_in.text = pat_text;
                        steps.push(self.emit(c_in));
                        if let Some(g) = guard {
                            let mut g_in = Instr::new(Op::Guard);
                            g_in.expr = g;
                            gpc = Some(self.emit(g_in));
                        }
                    }
                    guards.push(gpc);
                    if i + 1 < n_parts {
                        body_jumps.push(self.emit(Instr::new(Op::Jump)));
                    }
                }
            } else {
                let (pat_text, guard, complex) = parts.into_iter().next().unwrap();
                let mut gpc = None;
                if complex {
                    complexity = true;
                    let mut m_in = Instr::new(Op::MatchPattern);
                    m_in.text = pat_text;
                    m_in.expr = guard.clone().unwrap_or_default();
                    steps.push(self.emit(m_in));
                } else {
                    let mut c_in = Instr::new(Op::SwitchCase);
                    c_in.text = cond.clone();
                    steps.push(self.emit(c_in));
                    if let Some(g) = guard {
                        let mut g_in = Instr::new(Op::Guard);
                        g_in.expr = g;
                        gpc = Some(self.emit(g_in));
                    }
                }
                guards.push(gpc);
            }
            let body_pc = self.instrs.len() as i64;
            for j in body_jumps {
                self.instrs[j].arg = body_pc;
            }
            let scoped = Self::body_declares(body);
            if scoped {
                self.scope_push();
            }
            self.compile_nodes(body);
            // 复杂模式在运行时压入绑定作用域，退出分支时必须清理（即使正文没有声明）。
            if scoped || complexity {
                self.scope_pop_to(depth_before);
            }
            end_jumps.push(self.emit(Instr::new(Op::Jump)));
        }
        let end_pop = self.scope_pop_to(depth_before);
        self.emit(Instr::new(Op::SwitchPop));
        let miss_pc = end_pop;
        for (i, pc) in steps.iter().enumerate() {
            let target = if i + 1 < steps.len() && !group_first.contains(&(i + 1)) {
                steps[i + 1]
            } else if let Some(next) = group_first.iter().find(|s| **s > i) {
                steps[*next]
            } else if default_start >= 0 {
                default_start as usize
            } else {
                miss_pc
            };
            self.instrs[*pc].arg = target as i64;
            if let Some(g) = guards[i] {
                self.instrs[g].arg = target as i64;
            }
        }
        for j in end_jumps {
            self.instrs[j].arg = miss_pc as i64;
        }
        let top = self.blocks.pop().unwrap();
        for idx in top.skips {
            self.instrs[idx].arg = miss_pc as i64;
        }
    }
}
pub(super) fn match_case_value(text: &str) -> Option<String> {
    let t = text.strip_prefix('>').unwrap_or(text);
    let head = crate::lang::syntax::MATCH_CASE_HEAD;
    if t.starts_with(head) && t.len() > head.len() {
        let raw = t[head.len()..].trim();
        if raw.is_empty() || raw.ends_with(':') {
            return None;
        }
        let sep = MATCH_CASE_SEP.to_string();
        // 复杂模式（对象/列表/范围/正则）里的 | 属于模式本身，不能按旧语法拆多值。
        let (pat_part, _) = crate::lang::pattern::split_guard(raw);
        if crate::lang::pattern::looks_complex(&pat_part) {
            return Some(raw.to_string());
        }
        let vals: Vec<&str> = raw
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if vals.is_empty() {
            return None;
        }
        return Some(vals.join(&sep));
    }
    None
}

pub(super) fn is_match_default(text: &str) -> bool {
    text == "否则"
}

pub(crate) const MATCH_CASE_SEP: char = '\u{1f}';

pub(super) fn split_match_branches(children: &[Node]) -> Vec<(String, Vec<Node>)> {
    let mut branches: Vec<(String, Vec<Node>)> = Vec::new();
    // 分支体里的 `如果:` 是扁平 if 链（`如果尾` 闭合）：它内部的 `否则` 属于这个 if，
    // 不能当成匹配的兜底分支，否则后续语句会被切进不可达的默认分支里。
    // 更深的 `匹配:` 是独立 Block，嵌套 match 的分支头不会出现在这一层。
    let mut if_depth = 0usize;
    for n in children {
        if let Node::Stmt(s) = n {
            let t = s.text.trim();
            if inline_if_start(t).is_some() {
                if_depth += 1;
            } else if inline_is_endif(t) {
                if_depth = if_depth.saturating_sub(1);
            } else if if_depth == 0 {
                if is_match_default(t) {
                    branches.push((String::new(), Vec::new()));
                    continue;
                }
                if let Some(val) = match_case_value(&s.text) {
                    if let Some(last) = branches.last_mut() {
                        if last.1.is_empty() && !last.0.is_empty() {
                            last.0.push(MATCH_CASE_SEP);
                            last.0.push_str(&val);
                            continue;
                        }
                    }
                    branches.push((val, Vec::new()));
                    continue;
                }
            }
        }
        if branches.is_empty() {
            branches.push((String::new(), Vec::new()));
        }
        branches.last_mut().unwrap().1.push(n.clone());
    }
    branches
}
