//! 字节码指令集与编译器。

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ast::{Block, BlockKind, Node};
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
    /// `变量:%另一变量%`：整体复制（含类实例 / 指针原样保留），跳过叶子解析与模板求值。
    AssignVar,
    /// 纯输出行：编译期已生成 `%变量%` 分段计划，执行时直接渲染（跳过叶子解析）。
    OutLower,
    /// 整行 `$函数 …$`：直接调用，跳过运行期分段与通用叶子解析。
    CallFast,
    /// `变量:$函数 …$`：直接调用并赋值。
    AssignCallFast,
    JsonBlock,
    NewJsonBlock,
    FuncBlock,
    ExecFuncBlock,
    TryBlock,
    ForEachInit,
    ForEachEnd,
    ForEachPop,
    VarNewJsonBlock,
    ValChainBlock,
    ValTextBlock,
    Switch,
    SwitchCase,
    SwitchPop,
    /// 进入块级作用域（仅块内含 `let` / `const` 声明时生成）。
    ScopePush,
    /// 退出块级作用域：`arg` 为目标深度，截断到该深度（重复执行安全）。
    ScopePop,
}

/// 一条字节码指令。
///
/// 可序列化进编译缓存 / 预编译产物：反序列化后可直接执行，省去每轮的
/// `parse_body` + `compile`。空字段不落盘，控制缓存体积。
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
    /// 赋值键 / 循环变量的 interned 槽 ID（0 = 未槽化）。不序列化，解码后重建。
    #[serde(skip)]
    pub prefix_id: u32,
    #[serde(skip)]
    pub loop_var_id: u32,
    #[serde(skip)]
    pub write_var_id: u32,
    /// `val_text_test` 预计算的“本行写入的变量名”（空 = 非赋值行）。不序列化。
    #[serde(skip)]
    pub write_var: String,
    /// 赋值右操作数为规范整数字面量时的值（`a+:1` 快路径）。
    #[serde(skip)]
    pub fast_int: Option<i64>,
    /// `LoopFast` 的循环变量是否可能在循环体内被读取；否则每轮可跳过写回。
    #[serde(skip)]
    pub loop_var_live: bool,
    /// `LoopFast` 体只有一条可走 ID 整数快路径的赋值（免去逐条分发）。
    #[serde(skip)]
    pub fast_loop: bool,
    /// `LoopFast` 体只有一条编译期表达式赋值。
    #[serde(skip)]
    pub fast_expr_loop: bool,
    /// `AssignExpr` 的编译期表达式计划。不序列化，解码后按 `suffix` 重建。
    #[serde(skip)]
    pub expr_plan: Option<std::sync::Arc<crate::expr::ExprPlan>>,
    /// 整段 `$...$` 调用的预切分参数（含函数名）。不序列化，解码后重建。
    #[serde(skip)]
    pub call_args: Option<std::sync::Arc<crate::inputs::Args>>,
    /// 整段调用各实参「单个 `%变量%`」的静态槽 ID（`None` = 按原文本插值）。
    /// 长度与 `call_args.list[1..]` 对齐。不序列化，解码后由 `prepare_runtime` 重建。
    #[serde(skip)]
    pub call_arg_slots: Option<std::sync::Arc<Vec<Option<u32>>>>,
    /// `AssignVar` 的源变量静态槽 ID（0 = 未槽化）。不序列化，解码后重建。
    #[serde(skip)]
    pub src_id: u32,
    /// 编译期 lowering 计划（`Op::Line` 输出行的 `%变量%` 分段）；`None` 时运行期走原路径。
    /// 不序列化：解码后由 [`Instr::restore_lower`] 按 `text` 重建。
    #[serde(skip)]
    pub lower: Option<std::sync::Arc<crate::lower::LowerPlan>>,
    /// `LoopFast` 的 Cranelift 原生代码（首次执行时编译，`None` = 不可 JIT）。
    /// 不序列化；同一词条的字节码缓存会长期持有该指令。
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
///
/// 加载预编译产物时**不解析**这些字符串（只做外层 JSON 扫描），
/// 首次执行对应词条时才由 [`decode_instrs`] 解码。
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

/// [`encode_instrs`] 的逆操作；解码失败时返回 `None`（调用方回退源码编译）。
pub fn decode_instrs(s: &str) -> Option<Vec<Instr>> {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let gz = crate::util::base64_decode(s)?;
    let mut json = Vec::new();
    GzDecoder::new(&gz[..]).read_to_end(&mut json).ok()?;
    serde_json::from_slice(&json).ok()
}

impl Instr {
    /// 递归按 `text` 重建 `Op::Line` 的 lowering 计划与静态槽 ID（预编译产物解码后调用）。
    pub fn restore_lower(&mut self) {
        if matches!(self.op, Op::Line | Op::OutLower) && self.lower.is_none() {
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
            self.expr_plan = crate::expr::ExprPlan::parse(&self.suffix)
                .map(std::sync::Arc::new);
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
                    // 只接受规范整数：保留 `a+:"01"` 这类字符串追加语义。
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
            let (vt, name, _) = crate::util::val_text_test(&self.text);
            if vt != 0 && !name.is_empty() {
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

    /// 循环变量是否可能在循环体内被读取（含 `$...$` 间接读取）。
    pub fn compute_loop_var_live(&self) -> bool {
        if self.text.is_empty() {
            return true;
        }
        self.body.iter().any(|b| {
            b.text.contains(&self.text)
                || b.suffix.contains(&self.text)
                || b.text.contains('$')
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

/// 循环体是否可融合为 `OpLoopFast`：仅由无副作用叶子指令（`Nop`/`Line`/`Assign`）组成。
/// 含跳转、嵌套块或循环控制时不融合，保持原跳转/帧语义不变。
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
            '%' | '$' | '[' | ']' | '?' | ':' | '<' | '>' | '&' | '*' | '\\' | '{' | '}'
                | '"' | '\'' | '@' | '\r' | '\n'
        )
    })
}

struct Compiler {
    instrs: Vec<Instr>,
    blocks: Vec<BlockCtx>,
    frame_depth: usize,
    /// 当前块级作用域深度（编译期镜像；运行期由 `ScopePush` / `ScopePop` 维护）。
    scope_depth: usize,
    end_jumps: Vec<usize>,
    /// 所属词库的折叠环境（可调用函数名 + 类方法名），供编译期折叠函数参数常量算术。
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
                    // compile_inline_if 返回最后一个已消费节点下标，
                    // 需再步进 1，否则 如果尾/end 或 else 正文末尾会被重复当作叶子编译。
                    i = self.compile_inline_if(nodes, i, &cond) + 1;
                    continue;
                }
            }
            self.compile_node(&nodes[i]);
            i += 1;
        }
    }

    /// 块体内是否有 `let` / `const` 声明（含嵌套块；只有声明才需要块级作用域）。
    ///
    /// 嵌套声明也要让外层块带作用域，否则 `跳过` / `中断` 直接跳到循环出口时会绕过
    /// 内层 `ScopePop`，导致作用域逐轮累积。
    fn body_declares(body: &[Node]) -> bool {
        body.iter().any(|n| match n {
            Node::Stmt(s) => {
                let t = s.text.trim_start();
                t.starts_with("let ") || t.starts_with("const ")
            }
            Node::Block(b) => Self::body_declares(&b.children),
        })
    }

    /// 生成进入块级作用域指令。
    fn scope_push(&mut self) {
        self.emit(Instr::new(Op::ScopePush));
        self.scope_depth += 1;
    }

    /// 生成退出到 `depth` 的块级作用域指令，并恢复编译期深度。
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
            ">终止" | ">返回" | "return" => {
                self.emit(Instr::new(Op::Halt));
            }
            // `>终止` 不接受文案（`>终止 文案` 不再是终止语句）；带文案一律用 `>返回 文案`（别名 `return 文案`）。
            _ if text.starts_with(">返回 ") && text.len() > ">返回 ".len() => {
                let mut in_ = Instr::new(Op::HaltOut);
                in_.text = text[">返回 ".len()..].to_string();
                self.emit(in_);
            }
            _ if text.starts_with("return ") && text.len() > "return ".len() => {
                let mut in_ = Instr::new(Op::HaltOut);
                in_.text = text["return ".len()..].to_string();
                self.emit(in_);
            }
            // `break`：跳出最内层循环（`循环` 或 `遍历`）。
            "break" => {
                if self.emit_break_any_loop() {
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                in_.text = text.to_string();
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
                // 含可折叠 `$...$` 常量的行仍走原 Line 路径，保证编译产物与折叠结果一致。
                let fast_call_ok =
                    crate::lower::fold_const_arith_in_funcs(text, &self.env).is_none();
                // `a:[表达式]`：编译期把表达式解析成计划，运行期免去 lex_assign +
                // 字符串插值 + count 重新分词。无法等价解析时回退普通输出行路径。
                if let Some(a) = crate::syntax::lex_assign(text) {
                    // `a->键:值` 是 JSON 路径写（运行期按 `$JSON存` 语义处理）：
                    // 键不是普通变量名，不能压成常量 / 变量 / 表达式快路径。
                    if a.decl == crate::syntax::Decl::None
                        && a.op.v_type() == 6
                        && !a.key.contains("->")
                        && crate::value::is_static_var_name(&a.key)
                    {
                        // `变量:$函数 …$`：整段单次调用，直接走函数分发。
                        if fast_call_ok && a.value.starts_with('$') && a.value.ends_with('$') {
                            if let Some(args) = crate::interp::whole_call_args(&a.value) {
                                let mut in_ = Instr::new(Op::AssignCallFast);
                                in_.line = line;
                                in_.text = text.to_string();
                                in_.prefix = a.key.clone();
                                in_.suffix = a.value.clone();
                                in_.call_args =
                                    Some(std::sync::Arc::new(crate::inputs::Args::from_strings(args)));
                                self.emit(in_);
                                return;
                            }
                        }
                        if a.value.len() >= 2
                            && a.value.starts_with('[')
                            && a.value.ends_with(']')
                        {
                            let inner = &a.value[1..a.value.len() - 1];
                            if let Some(plan) = crate::expr::ExprPlan::parse(inner) {
                                // 纯常量表达式：编译期直接固化，运行期免去每轮求值与格式化。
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
                        // `a:%b%`：整体复制单个变量（类实例 / 指针原样保留），跳过模板求值。
                        if let Some(inner) = a
                            .value
                            .strip_prefix('%')
                            .and_then(|s| s.strip_suffix('%'))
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
                        // `a:字面量`：无插值 / 函数 / 算术 / 指针 / JSON 语法时直接写字符串。
                        if is_plain_literal_value(&a.value) {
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
                // 整行 `$函数 …$`：与 `runs` 的单段调用等价，跳过叶子解析与分段缓存。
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
                if let Some((vt, vp, vs)) = assignable_leaf(text) {
                    let mut in_ = Instr::new(Op::Assign);
                    in_.line = line;
                    in_.text = text.to_string();
                    in_.v_type = vt;
                    in_.prefix = vp;
                    in_.suffix = vs;
                    self.emit(in_);
                    return;
                }
                let mut in_ = Instr::new(Op::Line);
                in_.line = line;
                // 函数参数（`$...$` 段）内的常量算术：编译期折叠为字面量，
                // 运行期免去 lex + parse + `BigInt` 求值。折叠只作用于 `$...$` 段内，
                // 不影响输出行的字面 `[...]`（输出行不参与 `[算术]` 求值）。
                let final_text = crate::lower::fold_const_arith_in_funcs(text, &self.env)
                    .unwrap_or_else(|| text.to_string());
                let lower = crate::lower::lower_leaf(&final_text);
                // 纯输出行（非赋值 / 非 `#:` 异步 / 非类成员写入 / 非 URL 原样输出）：
                // 直接按分段渲染。
                if lower.is_some()
                    && crate::syntax::lex_assign(&final_text).is_none()
                    && !final_text.starts_with('.')
                    && !final_text.starts_with("#:")
                    && !final_text.starts_with("http://")
                    && !final_text.starts_with("https://")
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

    /// 跳出**最内层**循环（`循环` / `遍历`），供 `break` 使用。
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

    fn compile_inline_if(&mut self, nodes: &[Node], start: usize, cond: &str) -> usize {
        let mut branches: Vec<(String, Vec<Node>, bool)> = Vec::new();
        let mut cur_cond = cond.to_string();
        let mut cur_body: Vec<Node> = Vec::new();
        let mut cur_break_after = false;
        let mut i = start + 1;
        let mut end_index = nodes.len() - 1;
        let mut has_endif = false;
        // 本层分支正文中嵌套的行内判断层数：其 `否则` / `如果尾` 属于内层，
        // 不参与本层的分支切分。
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
                branches.push((
                    cur_cond.clone(),
                    std::mem::take(&mut cur_body),
                    cur_break_after,
                ));
                cur_cond = c2;
                cur_break_after = false;
                i += 1;
                continue;
            }
            if inline_is_else(t) {
                branches.push((
                    cur_cond.clone(),
                    std::mem::take(&mut cur_body),
                    cur_break_after,
                ));
                // else 正文延续到闭合本判断的 如果尾/end，否则到节点末尾。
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
                let body: Vec<Node> = nodes[i + 1..j].to_vec();
                branches.push((String::new(), body, false));
                if j < nodes.len() {
                    has_endif = true;
                    end_index = j;
                }
                break 'parse;
            }
            if inline_is_endif(t) {
                branches.push((
                    cur_cond.clone(),
                    std::mem::take(&mut cur_body),
                    cur_break_after,
                ));
                has_endif = true;
                end_index = i;
                break 'parse;
            }
            if t == "返回" && i + 1 < nodes.len() {
                if let Node::Stmt(nxt) = &nodes[i + 1] {
                    if inline_is_endif(&nxt.text) {
                        cur_break_after = true;
                        branches.push((
                            cur_cond.clone(),
                            std::mem::take(&mut cur_body),
                            cur_break_after,
                        ));
                        end_index = i + 1;
                        break 'parse;
                    }
                }
            }
            cur_body.push(nodes[i].clone());
            i += 1;
        }
        if i >= nodes.len() {
            branches.push((cur_cond.clone(), cur_body, cur_break_after));
        }

        let mut if_end_jumps: Vec<usize> = Vec::new();
        let last_idx = branches.len().saturating_sub(1);
        for (idx, (bcond, bbody, break_after)) in branches.iter().enumerate() {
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
                continue;
            }
            let mut jf_in = Instr::new(Op::JumpIfFalse);
            jf_in.text = fold_arith(&bcond);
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
            if *break_after {
                self.emit_inline_break();
            } else if !last && has_endif {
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
            BlockKind::If => self.compile_if(b),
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
            BlockKind::Try => self.compile_try(b),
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
        let mut in_ = Instr::new(Op::ValTextBlock);
        in_.text = b.open.clone();
        in_.lines = Self::stmt_texts(&b.children);
        in_.arg = if raw { 1 } else { 0 };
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
        let op = if b.open.contains("执行函数>") {
            Op::ExecFuncBlock
        } else {
            Op::FuncBlock
        };
        let mut in_ = Instr::new(op);
        in_.text = b.open.clone();
        in_.lines = content;
        in_.line_nums = nums;
        self.emit(in_);
    }

    fn compile_try(&mut self, b: &Block) {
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
        self.emit(in_);
    }

    fn compile_for_each(&mut self, b: &Block) {
        let mut init = Instr::new(Op::ForEachInit);
        init.text = b.open.clone();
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
        let exit_pc = self.scope_pop_to(depth_before);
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

    fn compile_if(&mut self, b: &Block) {
        let branches = split_if_branches(&b.open, &b.children);
        let mut end_jumps: Vec<usize> = Vec::new();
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
        let last = branches.len().saturating_sub(1);
        let depth_before = self.scope_depth;
        for (i, (cond, body)) in branches.iter().enumerate() {
            let has_cond = !cond.is_empty();
            let mut jf = 0usize;
            if has_cond {
                let mut in_ = Instr::new(Op::JumpIfFalse);
                in_.text = fold_arith(cond);
                jf = self.emit(in_);
            }
            let scoped = Self::body_declares(body);
            if scoped {
                self.scope_push();
            }
            self.compile_nodes(body);
            if scoped {
                self.scope_pop_to(depth_before);
            }
            if i != last {
                end_jumps.push(self.emit(Instr::new(Op::Jump)));
            }
            if has_cond {
                self.instrs[jf].arg = self.instrs.len() as i64;
            }
        }
        // 统一的幂等退出点：`跳过` / 内联判断跳转也能把作用域截断回进入前深度。
        let end_pop = self.scope_pop_to(depth_before);
        for idx in end_jumps {
            self.instrs[idx].arg = end_pop as i64;
        }
        let top = self.blocks.pop().unwrap();
        for idx in top.skips {
            self.instrs[idx].arg = end_pop as i64;
        }
    }

    fn compile_match(&mut self, b: &Block) {
        let subject = b.open.strip_prefix("匹配>").unwrap_or("").to_string();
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

        let mut cases: Vec<usize> = Vec::new();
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
            let mut c_in = Instr::new(Op::SwitchCase);
            c_in.text = cond.clone();
            cases.push(self.emit(c_in));
            let scoped = Self::body_declares(body);
            if scoped {
                self.scope_push();
            }
            self.compile_nodes(body);
            if scoped {
                self.scope_pop_to(depth_before);
            }
            end_jumps.push(self.emit(Instr::new(Op::Jump)));
        }
        // 幂等退出点：未命中 / `跳过` 都会先把块级作用域截断回进入前深度。
        let end_pop = self.scope_pop_to(depth_before);
        self.emit(Instr::new(Op::SwitchPop));
        let miss_pc = end_pop;
        for (i, pc) in cases.iter().enumerate() {
            let target = if i + 1 < cases.len() {
                cases[i + 1]
            } else if default_start >= 0 {
                default_start as usize
            } else {
                miss_pc
            };
            self.instrs[*pc].arg = target as i64;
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
        if b.open.starts_with("判断循环>") {
            self.compile_for_while(b);
            return;
        }
        let mut instr = Instr::new(Op::Loop);
        instr.text = String::new();
        // -1 = 无限循环（死循环框）；计数 / 区间循环由下方解析出的 arg 覆盖。
        instr.arg = -1;

        if let Some(var) = b.open.strip_prefix("死循环>") {
            // `死循环>` / `死循环>变量`：永不自动退出的循环，体内用 >中断 / >终止循环 退出。
            instr.text = var.trim().to_string();
        } else {
            let rest = b.open.strip_prefix("循环>").unwrap_or("").to_string();
            if !rest.contains('=') && rest.trim().parse::<i64>().is_ok() {
                // `循环>10`：自动匹配整数指定循环次数（不带循环变量）。
                instr.text = String::new();
                let n = rest.trim().parse::<i64>().unwrap_or(0);
                // 负数次数等价 0 次（与 `循环>i=-1` 语义一致，避免与无限循环哨兵 -1 冲突）。
                instr.arg = if n < 0 { 0 } else { n };
            } else {
                instr.text = rest.clone();
                if let Some((before, after)) = rest.split_once('=') {
                    instr.text = before.to_string();
                    let expr = after.to_string();
                    if let Some((se, ee)) = expr.split_once('~') {
                        instr.op = Op::LoopRange;
                        match (se.parse::<i64>(), ee.parse::<i64>()) {
                            (Ok(s1), Ok(s2)) => {
                                instr.start = s1;
                                instr.arg = s2;
                            }
                            _ => instr.expr = fold_arith(&expr),
                        }
                    } else if let Ok(n) = expr.parse::<i64>() {
                        instr.arg = if n < 0 { 0 } else { n };
                    } else {
                        instr.op = Op::LoopDyn;
                        instr.expr = fold_arith(&expr);
                    }
                }
            }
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
        // 循环体仅由「无副作用赋值且都不写循环变量」组成时，运行时免去每轮改写检查（VarSafe）。
        let mut var_safe = true;
        for i in body_start..self.instrs.len() {
            let bi = &self.instrs[i];
            if !matches!(
                bi.op,
                Op::Assign
                    | Op::AssignExpr
                    | Op::AssignConst
                    | Op::AssignVar
                    | Op::AssignCallFast
            ) || bi.prefix == loop_text
            {
                var_safe = false;
                break;
            }
        }

        // 循环体仅由叶子指令组成时融合为 OpLoopFast：VM 在单条指令内
        // 跑完整个循环，省去每轮一次的指令分发与 OpLoopEnd。break/跳过 为空、且为字面量正次数时才融合。
        // 循环体指令仍原样保留在指令流中（供 $跳行 行号映射），仅额外持有副本。
        if self.instrs[loop_idx].op == Op::Loop
            && self.instrs[loop_idx].arg >= 1
            && top.breaks.is_empty()
            && top.continues.is_empty()
            && fusable_loop_body(&self.instrs[body_start..])
        {
            self.instrs[loop_idx].op = Op::LoopFast;
            self.instrs[loop_idx].var_safe = var_safe;
            self.instrs[loop_idx].body = self.instrs[body_start..].to_vec();
            self.instrs[loop_idx].loop_var_live = self.instrs[loop_idx].compute_loop_var_live();
            self.instrs[loop_idx].fast_loop = self.instrs[loop_idx].compute_fast_loop();
            self.instrs[loop_idx].fast_expr_loop = self.instrs[loop_idx].compute_fast_expr_loop();
        }

        let mut end_in = Instr::new(Op::LoopEnd);
        end_in.arg = body_start as i64;
        end_in.var_safe = var_safe;
        let end_pc = self.emit(end_in);
        let exit_pc = self.scope_pop_to(depth_before);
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

    fn compile_for_while(&mut self, b: &Block) {
        let cond = b.open.strip_prefix("判断循环>").unwrap_or("").to_string();
        self.emit(Instr::new(Op::WhileLoop));
        let cond_pc = self.instrs.len();
        let mut jf_in = Instr::new(Op::JumpIfFalse);
        jf_in.text = fold_arith(&cond);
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
///
/// `env` 用于编译期判定 `$名 参数$` 是否必然解析到函数/方法，从而安全地折叠其参数中的
/// 常量算术；不传（或为空）时行为等价于 [`compile`]。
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

// ===================== 辅助识别 =====================

/// `[算术]` 编译期常量折叠（条件 / 循环表达式 / `$跳行` 表达式）。无法折叠时原样返回。
fn fold_arith(text: &str) -> String {
    crate::lower::fold_const_arith(text).unwrap_or_else(|| text.to_string())
}

fn inline_if_start(text: &str) -> Option<String> {
    if text.len() > 7 && text.starts_with("如果:") {
        return Some(text[7..].to_string());
    }
    if text.len() > 3 && text.starts_with("if:") {
        return Some(text[3..].to_string());
    }
    None
}

fn inline_elif_cond(text: &str) -> Option<String> {
    if text.len() > 13 && text.starts_with("否则如果:") {
        return Some(text[13..].to_string());
    }
    if text.len() > 5 && text.starts_with("elif:") {
        return Some(text[5..].to_string());
    }
    None
}

fn inline_is_else(text: &str) -> bool {
    text == "else" || text == "否则"
}

fn inline_is_endif(text: &str) -> bool {
    text == "如果尾" || text == "end"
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

fn assignable_leaf(text: &str) -> Option<(i8, String, String)> {
    let (vt, vp, vs) = val_text_test(text);
    // 声明式（`let` / `var` / `const`）一律走运行期 `run_leaf`：
    // 其作用域选择与动态键插值不在编译期固定，故不压成 `Op::Assign`。
    if crate::syntax::lex_assign(text).is_some_and(|a| a.decl != crate::syntax::Decl::None) {
        return None;
    }
    match vt {
        4 | 5 => Some((vt, vp, vs)),
        1 | 2 | 7 | 8 => {
            if is_safe_arith_operand(&vs) {
                Some((vt, vp, vs))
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

fn split_if_branches(open: &str, children: &[Node]) -> Vec<(String, Vec<Node>)> {
    let cond = open.strip_prefix("如果>").unwrap_or("").to_string();
    let mut branches: Vec<(String, Vec<Node>)> = vec![(cond, Vec::new())];
    for n in children {
        if let Node::Stmt(s) = n {
            if let Some(rest) = s.text.strip_prefix(">否则如果:") {
                branches.push((rest.to_string(), Vec::new()));
                continue;
            }
            if s.text == ">否则" {
                branches.push((String::new(), Vec::new()));
                continue;
            }
        }
        branches.last_mut().unwrap().1.push(n.clone());
    }
    branches
}

fn match_case_value(text: &str) -> Option<String> {
    let t = text.strip_prefix('>').unwrap_or(text);
    // 一行可写多个值（`|` 分隔，语义同 Go 的 `case a, b:`）。
    if t.starts_with("如果:") && t.len() > "如果:".len() {
        let raw = t["如果:".len()..].trim();
        if raw.is_empty() {
            return None;
        }
        let sep = MATCH_CASE_SEP.to_string();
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
    text == "否则" || text == ">否则"
}

/// 匹配框分支值分隔符（一个 `如果:` 可写多个 `|` 分隔的值，也可与上一条空分支合并，语义同 switch 的 case）。
pub(crate) const MATCH_CASE_SEP: char = '\u{1f}';

fn split_match_branches(children: &[Node]) -> Vec<(String, Vec<Node>)> {
    let mut branches: Vec<(String, Vec<Node>)> = Vec::new();
    for n in children {
        if let Node::Stmt(s) = n {
            if is_match_default(&s.text) {
                branches.push((String::new(), Vec::new()));
                continue;
            }
            if let Some(val) = match_case_value(&s.text) {
                // switch 式贯穿：上一条 `如果:` 分支体为空时，把当前值并入上一条。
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
        if branches.is_empty() {
            branches.push((String::new(), Vec::new()));
        }
        branches.last_mut().unwrap().1.push(n.clone());
    }
    branches
}
