use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ast::{Block, BlockKind, Node};
use crate::syntax::AssignOp;
use crate::util::val_text_test;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Op {
    Nop,
    Line,
    Jump,
    JumpIfFalse,
    JumpAbs,
    Loop,
    LoopDyn,
    LoopRange,
    WhileLoop,
    LoopEnd,
    LoopPop,
    LoopFast,
    Break,
    Halt,
    HaltOut,
    Assign,
    AssignExpr,
    AssignConst,
    AssignVar,
    OutLower,
    CallFast,
    AssignCallFast,
    JsonBlock,
    NewJsonBlock,
    FuncBlock,
    TryBlock,
    TxBlock,
    ForEachInit,
    ForEachEnd,
    ForEachPop,
    VarNewJsonBlock,
    ValChainBlock,
    ValTextBlock,
    Switch,
    SwitchCase,
    SwitchPop,
    /// L11 复杂模式匹配：text=模式，expr=守卫，arg=下一分支。
    MatchPattern,
    /// 简单模式分支的守卫：expr=守卫，失败时 arg=下一分支。
    Guard,
    ScopePush,
    ScopePop,
    /// `结束执行 <语句>`：登记到当前执行边界的 defer，边界结束时 LIFO 执行。
    Defer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instr {
    pub op: Op,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub arg: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub start: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expr: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub end: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub line: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_nums: Vec<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finally_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finally_line_nums: Vec<i64>,
    /// `事务:` 块的 `提交:` 子块正文。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commit_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commit_line_nums: Vec<i64>,
    /// `事务:` 块的 `回滚 变量:` 子块正文。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rollback_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rollback_line_nums: Vec<i64>,
    /// `回滚 变量:` 里绑定的错误变量名。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rollback_var: String,
    #[serde(default, skip_serializing_if = "is_zero_i8")]
    pub v_type: i8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub suffix: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub var_safe: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<Instr>,
    #[serde(skip)]
    pub prefix_id: u32,
    #[serde(skip)]
    pub loop_var_id: u32,
    #[serde(skip)]
    pub write_var_id: u32,
    #[serde(skip)]
    pub write_var: String,
    #[serde(skip)]
    pub fast_int: Option<i64>,
    #[serde(skip)]
    pub loop_var_live: bool,
    #[serde(skip)]
    pub fast_loop: bool,
    #[serde(skip)]
    pub fast_expr_loop: bool,
    #[serde(skip)]
    pub expr_plan: Option<std::sync::Arc<crate::expr::ExprPlan>>,
    #[serde(skip)]
    pub call_args: Option<std::sync::Arc<crate::inputs::Args>>,
    #[serde(skip)]
    pub call_arg_slots: Option<std::sync::Arc<Vec<Option<u32>>>>,
    #[serde(skip)]
    pub src_id: u32,
    #[serde(skip)]
    pub lower: Option<std::sync::Arc<crate::lower::LowerPlan>>,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    #[serde(skip)]
    pub(crate) jit_loop: std::sync::OnceLock<Option<std::sync::Arc<crate::jit::JitLoop>>>,
}

fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}

fn is_zero_i8(n: &i8) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 把指令序列编码为预编译产物里的紧凑字符串：JSON → gzip → base64。
pub fn encode_instrs(instrs: &[Instr]) -> Option<String> {
    use flate2::write::GzEncoder;
    use std::io::Write;

    if instrs.is_empty() {
        return None;
    }
    let json = serde_json::to_vec(instrs).ok()?;
    let mut enc = GzEncoder::new(Vec::new(), flate2::Compression::fast());
    enc.write_all(&json).ok()?;
    Some(crate::util::base64_encode(&enc.finish().ok()?))
}

/// [encode_instrs] 的逆操作；解码失败时返回 None（调用方回退源码编译）。
pub fn decode_instrs(s: &str) -> Option<Vec<Instr>> {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let gz = crate::util::base64_decode(s)?;
    let mut json = Vec::new();
    GzDecoder::new(&gz[..]).read_to_end(&mut json).ok()?;
    serde_json::from_slice(&json).ok()
}

impl Instr {
    /// 递归按 text 重建 Op::Line 的 lowering 计划与静态槽 ID（预编译产物解码后调用）。
    pub fn restore_lower(&mut self) {
        if matches!(self.op, Op::Line | Op::OutLower)
            && self.lower.is_none()
            && !self.text.trim_start().starts_with('@')
        {
            self.lower = crate::lower::lower_leaf(&self.text);
        }
        self.prepare_runtime();
        for b in &mut self.body {
            b.restore_lower();
        }
        if self.op == Op::LoopFast {
            self.loop_var_live = self.compute_loop_var_live();
            self.fast_loop = self.compute_fast_loop();
            self.fast_expr_loop = self.compute_fast_expr_loop();
        }
    }

    /// 重建静态槽 ID / 循环写标志。只是加速信息，不改变语义。
    pub fn prepare_runtime(&mut self) {
        use crate::value::{intern, is_static_var_name};

        self.prefix_id = 0;
        self.loop_var_id = 0;
        self.write_var_id = 0;
        self.src_id = 0;
        self.write_var.clear();
        self.fast_int = None;
        if matches!(
            self.op,
            Op::Assign | Op::AssignExpr | Op::AssignConst | Op::AssignCallFast | Op::AssignVar
        ) {
            if is_static_var_name(&self.prefix) {
                self.prefix_id = intern(&self.prefix);
            }
        }
        if self.op == Op::AssignVar {
            if let Some(inner) = self
                .suffix
                .strip_prefix('%')
                .and_then(|s| s.strip_suffix('%'))
            {
                if crate::value::is_plain_render_name(inner) {
                    self.src_id = intern(inner);
                }
            }
        }
        if self.op == Op::AssignExpr && self.expr_plan.is_none() {
            self.expr_plan = crate::expr::ExprPlan::parse(&self.suffix).map(std::sync::Arc::new);
        }
        if self.op == Op::CallFast && self.call_args.is_none() {
            self.call_args = crate::interp::whole_call_args(&self.text)
                .map(|v| std::sync::Arc::new(crate::inputs::Args::from_strings(v)));
        }
        if self.op == Op::AssignCallFast && self.call_args.is_none() {
            self.call_args = crate::interp::whole_call_args(&self.suffix)
                .map(|v| std::sync::Arc::new(crate::inputs::Args::from_strings(v)));
        }
        if matches!(self.op, Op::CallFast | Op::AssignCallFast) {
            self.call_arg_slots = self
                .call_args
                .as_ref()
                .map(|a| std::sync::Arc::new(crate::interp::call_arg_slots(a)));
        }
        if self.op == Op::Assign {
            if matches!(self.v_type, 1 | 2 | 7) {
                if let Ok(n) = self.suffix.parse::<i64>() {
                    if n.to_string() == self.suffix {
                        self.fast_int = Some(n);
                    }
                }
            }
        }
        if matches!(
            self.op,
            Op::Line
                | Op::Assign
                | Op::AssignExpr
                | Op::AssignConst
                | Op::AssignVar
                | Op::AssignCallFast
        ) {
            let (op, name, _) = crate::util::val_text_test(&self.text);
            if op.is_some() && !name.is_empty() {
                if is_static_var_name(&name) {
                    self.write_var_id = intern(&name);
                } else {
                    self.write_var = name;
                }
            }
        }
        if matches!(
            self.op,
            Op::Loop | Op::LoopDyn | Op::LoopRange | Op::LoopFast
        ) && is_static_var_name(&self.text)
        {
            self.loop_var_id = intern(&self.text);
        }
    }

    /// 循环变量是否可能在循环体内被读取（含 $...$ 间接读取）。
    pub fn compute_loop_var_live(&self) -> bool {
        if self.text.is_empty() {
            return true;
        }
        self.body.iter().any(|b| {
            b.text.contains(&self.text) || b.suffix.contains(&self.text) || b.text.contains('$')
        })
    }

    /// 循环体是否可压成单条「整数赋值」快路径。
    pub fn compute_fast_loop(&self) -> bool {
        if self.body.len() != 1 || !self.var_safe || self.loop_var_live {
            return false;
        }
        let b = &self.body[0];
        b.op == Op::Assign
            && b.prefix_id != 0
            && b.fast_int.is_some()
            && matches!(b.v_type, 1 | 2 | 7)
    }

    /// 循环体是否可压成单条「编译期表达式赋值」。
    pub fn compute_fast_expr_loop(&self) -> bool {
        if self.body.len() != 1 || !self.var_safe || self.loop_var_live {
            return false;
        }
        let b = &self.body[0];
        b.op == Op::AssignExpr && b.prefix_id != 0 && b.expr_plan.is_some()
    }
}

impl Instr {
    fn new(op: Op) -> Instr {
        Instr {
            op,
            text: String::new(),
            arg: 0,
            start: 0,
            expr: String::new(),
            end: 0,
            line: 0,
            lines: Vec::new(),
            line_nums: Vec::new(),
            finally_lines: Vec::new(),
            finally_line_nums: Vec::new(),
            commit_lines: Vec::new(),
            commit_line_nums: Vec::new(),
            rollback_lines: Vec::new(),
            rollback_line_nums: Vec::new(),
            rollback_var: String::new(),
            v_type: 0,
            prefix: String::new(),
            suffix: String::new(),
            var_safe: false,
            body: Vec::new(),
            prefix_id: 0,
            loop_var_id: 0,
            write_var_id: 0,
            write_var: String::new(),
            fast_int: None,
            loop_var_live: true,
            fast_loop: false,
            fast_expr_loop: false,
            expr_plan: None,
            call_args: None,
            call_arg_slots: None,
            src_id: 0,
            lower: None,
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_loop: std::sync::OnceLock::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKindCtx {
    If,
    For,
    ForEach,
}

#[allow(dead_code)]
struct BlockCtx {
    kind: BlockKindCtx,
    body_start: usize,
    end_pc: usize,
    pop_pc: usize,
    if_end: usize,
    frame_idx: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
    skips: Vec<usize>,
}

/// 去掉块级作用域外壳：`[ScopePush, ..., ScopePop]` → 内部指令。
fn peel_block_scope(body: &[Instr]) -> &[Instr] {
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
fn fusable_loop_body(body: &[Instr]) -> bool {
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

/// 可安全在编译期固化的普通字面量：不含任何运行期求值 / 指针 / JSON / 转义语法。
fn is_plain_literal_value(s: &str) -> bool {
    s.chars().all(|c| {
        !matches!(
            c,
            '%' | '$'
                | '['
                | ']'
                | '?'
                | ':'
                | '<'
                | '>'
                | '&'
                | '*'
                | '\\'
                | '{'
                | '}'
                | '"'
                | '\''
                | '@'
                | '\r'
                | '\n'
        )
    })
}

struct Compiler {
    instrs: Vec<Instr>,
    blocks: Vec<BlockCtx>,
    frame_depth: usize,
    scope_depth: usize,
    end_jumps: Vec<usize>,
    env: Arc<crate::lower::FoldEnv>,
}

impl Compiler {
    fn emit(&mut self, mut in_: Instr) -> usize {
        in_.prepare_runtime();
        self.instrs
            .push(std::mem::replace(&mut in_, Instr::new(Op::Nop)));
        self.instrs.len() - 1
    }

    fn compile_nodes(&mut self, nodes: &[Node]) {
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
    fn body_declares(body: &[Node]) -> bool {
        body.iter().any(|n| match n {
            Node::Stmt(s) => {
                let t = s.text.trim_start();
                if t.starts_with("let ") || t.starts_with("const ") {
                    return true;
                }
                crate::syntax::lex_assign(&s.text)
                    .is_some_and(|a| a.decl == crate::syntax::Decl::None)
            }
            Node::Block(b) => Self::body_declares(&b.children),
        })
    }

    /// 块体内是否有 let / const 声明（必须保留块级作用域，不能压成循环快路径）。
    fn body_has_decl(body: &[Node]) -> bool {
        body.iter().any(|n| match n {
            Node::Stmt(s) => {
                let t = s.text.trim_start();
                t.starts_with("let ") || t.starts_with("const ")
            }
            Node::Block(b) => Self::body_has_decl(&b.children),
        })
    }

    /// 生成进入块级作用域指令。
    fn scope_push(&mut self) {
        self.emit(Instr::new(Op::ScopePush));
        self.scope_depth += 1;
    }

    /// 生成退出到 depth 的块级作用域指令，并恢复编译期深度。
    fn scope_pop_to(&mut self, depth: usize) -> usize {
        let mut in_ = Instr::new(Op::ScopePop);
        in_.arg = depth as i64;
        let pc = self.emit(in_);
        self.scope_depth = depth;
        pc
    }

    fn compile_node(&mut self, n: &Node) {
        match n {
            Node::Stmt(s) => self.compile_stmt(s.line, &s.text),
            Node::Block(b) => self.compile_block(b),
        }
    }

    fn compile_stmt(&mut self, line: i64, text: &str) {
        if let Some(expr) = parse_jump_abs(text) {
            let mut in_ = Instr::new(Op::JumpAbs);
            in_.expr = fold_arith(&expr);
            in_.line = line;
            self.emit(in_);
            return;
        }
        match text {
            "返回" | "return" => {
                let mut in_ = Instr::new(Op::Halt);
                // 行号必须带上：调试器靠它给 `返回` 行下断点、单步停在返回处。
                in_.line = line;
                self.emit(in_);
            }
            _ if text.starts_with("返回 ") && text.len() > "返回 ".len() => {
                let mut in_ = Instr::new(Op::HaltOut);
                in_.line = line;
                in_.text = text["返回 ".len()..].to_string();
                self.emit(in_);
            }
            _ if text.starts_with("return ") && text.len() > "return ".len() => {
                let mut in_ = Instr::new(Op::HaltOut);
                in_.line = line;
                in_.text = text["return ".len()..].to_string();
                self.emit(in_);
            }
            "break" => {
                if self.emit_break_any_loop() {
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                in_.text = text.to_string();
                self.emit(in_);
            }
            _ if text.starts_with("结束执行 ") => {
                let body = text["结束执行 ".len()..].trim();
                if body.is_empty() {
                    return;
                }
                let mut in_ = Instr::new(Op::Defer);
                in_.line = line;
                in_.text = body.to_string();
                self.emit(in_);
            }
            ">终止循环" | ">中断" => {
                if self.emit_break(BlockKindCtx::For) {
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                in_.text = text.to_string();
                self.emit(in_);
            }
            ">终止遍历" => {
                if self.emit_break(BlockKindCtx::ForEach) {
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                in_.text = text.to_string();
                self.emit(in_);
            }
            ">跳过" => {
                if self.emit_skip() {
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                in_.text = text.to_string();
                self.emit(in_);
            }
            _ => {
                let fast_call_ok =
                    crate::lower::fold_const_arith_in_funcs(text, &self.env).is_none();
                if let Some(a) = crate::syntax::lex_assign(text) {
                    if a.decl == crate::syntax::Decl::None
                        && a.op == AssignOp::Value
                        && !a.key.contains('.')
                        && crate::value::is_static_var_name(&a.key)
                    {
                        if fast_call_ok && a.value.starts_with('$') && a.value.ends_with('$') {
                            if let Some(args) = crate::interp::whole_call_args(&a.value) {
                                let mut in_ = Instr::new(Op::AssignCallFast);
                                in_.line = line;
                                in_.text = text.to_string();
                                in_.prefix = a.key.clone();
                                in_.suffix = a.value.clone();
                                in_.call_args = Some(std::sync::Arc::new(
                                    crate::inputs::Args::from_strings(args),
                                ));
                                self.emit(in_);
                                return;
                            }
                        }
                        if a.value.len() >= 2 && a.value.starts_with('[') && a.value.ends_with(']')
                        {
                            let inner = &a.value[1..a.value.len() - 1];
                            if let Some(plan) = crate::expr::ExprPlan::parse(inner) {
                                if let Some(v) = plan.eval(|_| None) {
                                    let mut in_ = Instr::new(Op::AssignConst);
                                    in_.line = line;
                                    in_.text = text.to_string();
                                    in_.prefix = a.key.clone();
                                    in_.suffix = v;
                                    self.emit(in_);
                                    return;
                                }
                                let mut in_ = Instr::new(Op::AssignExpr);
                                in_.line = line;
                                in_.text = text.to_string();
                                in_.prefix = a.key.clone();
                                in_.suffix = inner.to_string();
                                in_.expr_plan = Some(std::sync::Arc::new(plan));
                                self.emit(in_);
                                return;
                            }
                        }
                        if let Some(inner) =
                            a.value.strip_prefix('%').and_then(|s| s.strip_suffix('%'))
                        {
                            if crate::value::is_plain_render_name(inner)
                                && !inner.starts_with('&')
                                && !inner.contains('\\')
                            {
                                let mut in_ = Instr::new(Op::AssignVar);
                                in_.line = line;
                                in_.text = text.to_string();
                                in_.prefix = a.key.clone();
                                in_.suffix = a.value.clone();
                                self.emit(in_);
                                return;
                            }
                        }
                        // `@结构体名` 是运行期复制，不能当普通字面量固化。
                        if is_plain_literal_value(&a.value) && !a.value.trim_start().starts_with('@') {
                            let mut in_ = Instr::new(Op::AssignConst);
                            in_.line = line;
                            in_.text = text.to_string();
                            in_.prefix = a.key.clone();
                            in_.suffix = a.value.clone();
                            self.emit(in_);
                            return;
                        }
                    }
                }
                if fast_call_ok && text.starts_with('$') && text.ends_with('$') {
                    if let Some(args) = crate::interp::whole_call_args(text) {
                        let mut in_ = Instr::new(Op::CallFast);
                        in_.line = line;
                        in_.text = text.to_string();
                        in_.call_args =
                            Some(std::sync::Arc::new(crate::inputs::Args::from_strings(args)));
                        self.emit(in_);
                        return;
                    }
                }
                if let Some((op, vp, vs)) = assignable_leaf(text) {
                    let mut in_ = Instr::new(Op::Assign);
                    in_.line = line;
                    in_.text = text.to_string();
                    in_.v_type = op.v_type();
                    in_.prefix = vp;
                    in_.suffix = vs;
                    self.emit(in_);
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                let final_text = crate::lower::fold_const_arith_in_funcs(text, &self.env)
                    .unwrap_or_else(|| text.to_string());
                let lower = crate::lower::lower_leaf(&final_text);
                if lower.is_some()
                    && crate::syntax::lex_assign(&final_text).is_none()
                    && crate::syntax::json_member_write_path(&final_text).is_none()
                    && !final_text.starts_with('.')
                    && !final_text.starts_with("#:")
                    && !final_text.starts_with("http://")
                    && !final_text.starts_with("https://")
                    // 裸行结构体实例要交给运行期按字段填值，不能走纯插值的 lower 快路径。
                    && !final_text.trim_start().starts_with('@')
                {
                    in_.op = Op::OutLower;
                }
                in_.lower = lower;
                in_.text = final_text;
                self.emit(in_);
            }
        }
    }

    fn find_block(&self, kind: BlockKindCtx) -> Option<usize> {
        (0..self.blocks.len())
            .rev()
            .find(|&i| self.blocks[i].kind == kind)
    }

    fn find_loop_block(&self) -> Option<usize> {
        (0..self.blocks.len()).rev().find(|&i| {
            matches!(
                self.blocks[i].kind,
                BlockKindCtx::For | BlockKindCtx::ForEach
            )
        })
    }

    fn emit_break(&mut self, kind: BlockKindCtx) -> bool {
        let Some(i) = self.find_block(kind) else {
            return false;
        };
        let idx = self.emit(Instr::new(Op::Break));
        self.blocks[i].breaks.push(idx);
        true
    }

    /// 跳出最内层循环（循环 / 遍历），供 break 使用。
    fn emit_break_any_loop(&mut self) -> bool {
        let Some(i) = self.find_loop_block() else {
            return false;
        };
        let idx = self.emit(Instr::new(Op::Break));
        self.blocks[i].breaks.push(idx);
        true
    }

    fn emit_skip(&mut self) -> bool {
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

    fn emit_inline_break(&mut self) {
        if self.emit_skip() {
            return;
        }
        let idx = self.emit(Instr::new(Op::Jump));
        self.end_jumps.push(idx);
    }

    /// 编译扁平 if 链（`如果:条件` … `否则如果:条件` … `否则` … `如果尾`）。
    fn compile_inline_if(&mut self, nodes: &[Node], start: usize, cond: &str) -> usize {
        let mut branches: Vec<(String, Vec<Node>)> = Vec::new();
        let mut cur_cond = cond.to_string();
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
        let end = self.instrs.len() as i64;
        for idx in if_end_jumps {
            self.instrs[idx].arg = end;
        }
        end_index
    }

    fn compile_block(&mut self, b: &Block) {
        match b.open_kind {
            BlockKind::Match => self.compile_match(b),
            BlockKind::For => self.compile_for(b),
            BlockKind::Json => self.compile_json(b),
            BlockKind::NewJson => self.compile_new_json(b, false),
            BlockKind::VarNewJson => self.compile_new_json(b, true),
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

    fn stmt_texts(children: &[Node]) -> Vec<String> {
        children
            .iter()
            .filter_map(|c| match c {
                Node::Stmt(s) => Some(s.text.clone()),
                _ => None,
            })
            .collect()
    }

    fn compile_json(&mut self, b: &Block) {
        let mut in_ = Instr::new(Op::JsonBlock);
        in_.text = b.open.clone();
        in_.lines = Self::stmt_texts(&b.children);
        self.emit(in_);
    }

    fn compile_new_json(&mut self, b: &Block, var: bool) {
        let lines = if b.raw.len() > 1 {
            b.raw[1..].to_vec()
        } else {
            Vec::new()
        };
        let mut in_ = Instr::new(if var {
            Op::VarNewJsonBlock
        } else {
            Op::NewJsonBlock
        });
        in_.text = b.open.clone();
        in_.lines = lines;
        self.emit(in_);
    }

    fn compile_val_chain(&mut self, b: &Block) {
        let mut in_ = Instr::new(Op::ValChainBlock);
        in_.text = b.open.clone();
        in_.lines = Self::stmt_texts(&b.children);
        self.emit(in_);
    }

    fn compile_val_text(&mut self, b: &Block, raw: bool) {
        let delim = match b.open_kind {
            BlockKind::ValText => "\"\"\"",
            _ => "'''",
        };
        let (dedent, raw_mod, open) = match crate::syntax::text_block_modifiers(&b.open, delim) {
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

    fn compile_func(&mut self, b: &Block) {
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
    fn block_body(b: &Block) -> (Vec<String>, Vec<i64>) {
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

    fn compile_tx(&mut self, b: &Block, commit: Option<&Block>, rollback: Option<&Block>) {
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
            in_.rollback_var = crate::syntax::tx_rollback_var(&rb.open)
                .unwrap_or_default()
                .to_string();
        }
        self.emit(in_);
    }

    fn compile_try(&mut self, b: &Block, fin: Option<&Block>) {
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

    fn compile_for_each(&mut self, b: &Block) {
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

    fn compile_match(&mut self, b: &Block) {
        let subject = b
            .open
            .strip_prefix(crate::syntax::MATCH_OPEN)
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
                let (pat_text, guard) = crate::pattern::split_guard(raw);
                let complex = crate::pattern::looks_complex(&pat_text);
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

    fn compile_for(&mut self, b: &Block) {
        let (var_scope, open) = split_loop_scope(&b.open);
        let mut instr = Instr::new(Op::Loop);
        instr.text = String::new();
        instr.arg = -1;

        if let Some(rest) = open.strip_prefix(crate::syntax::FOREVER_OPEN) {
            let rest = rest.trim();
            if !rest.is_empty() {
                self.compile_for_while(b, rest);
                return;
            }
        } else {
            let rest = open.strip_prefix(crate::syntax::LOOP_OPEN).unwrap_or("").to_string();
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
            && (!scoped_body || !crate::strict::enabled())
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

    fn compile_for_while(&mut self, b: &Block, cond: &str) {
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

/// 编译 AST 为指令序列。
pub fn compile(nodes: &[Node]) -> Vec<Instr> {
    compile_with(nodes, Arc::new(crate::lower::FoldEnv::default()))
}

/// 编译 AST 为指令序列，并携带「所属词库的折叠环境」。
pub fn compile_with(nodes: &[Node], env: Arc<crate::lower::FoldEnv>) -> Vec<Instr> {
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

/// 剥掉循环框头的 `var ` 标记：返回（是否 var 模式, 去掉标记的框头文本）。
fn split_loop_scope(open: &str) -> (bool, String) {
    for marker in [
        crate::syntax::FOREVER_OPEN,
        crate::syntax::LOOP_OPEN,
        crate::syntax::EACH_OPEN,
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

/// [算术] 编译期常量折叠（条件 / 循环表达式 / $跳行 表达式）。无法折叠时原样返回。
fn fold_arith(text: &str) -> String {
    crate::lower::fold_const_arith(text).unwrap_or_else(|| text.to_string())
}

fn inline_if_start(text: &str) -> Option<String> {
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

fn inline_elif_cond(text: &str) -> Option<String> {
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

fn inline_is_else(text: &str) -> bool {
    text == "else" || text == "否则"
}

fn inline_is_endif(text: &str) -> bool {
    text == "如果尾"
}

fn parse_jump_abs(text: &str) -> Option<String> {
    if !text.starts_with("$跳行") || !text.ends_with('$') {
        return None;
    }
    if text.len() == "$跳行$".len() {
        return Some(String::new());
    }
    let inner = &text[1..text.len() - 1];
    let rest = inner.strip_prefix("跳行")?;
    if !rest.starts_with(' ') {
        return None;
    }
    let expr = rest.trim();
    if expr.is_empty() || expr.contains('$') {
        return None;
    }
    Some(expr.to_string())
}

fn assignable_leaf(text: &str) -> Option<(crate::syntax::AssignOp, String, String)> {
    let (op, vp, vs) = val_text_test(text);
    if crate::syntax::lex_assign(text).is_some_and(|a| a.decl != crate::syntax::Decl::None) {
        return None;
    }
    match op? {
        op @ (AssignOp::RawText | AssignOp::IncRawText) => Some((op, vp, vs)),
        op @ (AssignOp::Dec | AssignOp::Inc | AssignOp::Mul | AssignOp::Div) => {
            if is_safe_arith_operand(&vs) {
                Some((op, vp, vs))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_safe_arith_operand(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s.len() > 2 && s.starts_with('%') && s.ends_with('%') && !s[1..s.len() - 1].contains('%') {
        return true;
    }
    !s.contains('%') && !s.contains('$')
}

fn match_case_value(text: &str) -> Option<String> {
    let t = text.strip_prefix('>').unwrap_or(text);
    let head = crate::syntax::MATCH_CASE_HEAD;
    if t.starts_with(head) && t.len() > head.len() {
        let raw = t[head.len()..].trim();
        if raw.is_empty() || raw.ends_with(':') {
            return None;
        }
        let sep = MATCH_CASE_SEP.to_string();
        // 复杂模式（对象/列表/范围/正则）里的 | 属于模式本身，不能按旧语法拆多值。
        let (pat_part, _) = crate::pattern::split_guard(raw);
        if crate::pattern::looks_complex(&pat_part) {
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

fn is_match_default(text: &str) -> bool {
    text == "否则"
}

pub(crate) const MATCH_CASE_SEP: char = '\u{1f}';

fn split_match_branches(children: &[Node]) -> Vec<(String, Vec<Node>)> {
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
