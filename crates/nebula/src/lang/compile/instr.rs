//! 字节码指令：`Op` / `Instr` 定义、序列化与预编译产物编解码。

use serde::{Deserialize, Serialize};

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
    pub expr_plan: Option<std::sync::Arc<crate::lang::expr::ExprPlan>>,
    #[serde(skip)]
    pub call_args: Option<std::sync::Arc<crate::runtime::core::inputs::Args>>,
    #[serde(skip)]
    pub call_arg_slots: Option<std::sync::Arc<Vec<Option<u32>>>>,
    #[serde(skip)]
    pub src_id: u32,
    #[serde(skip)]
    pub lower: Option<std::sync::Arc<crate::lang::lower::LowerPlan>>,
    #[serde(skip)]
    pub(crate) inline_cache: std::sync::OnceLock<std::sync::Arc<crate::runtime::exec::inline_cache::InlineCache>>,
    #[serde(skip)]
    pub(crate) mir_cache: std::sync::OnceLock<Option<std::sync::Arc<crate::runtime::exec::mir::MirFunction>>>,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    #[serde(skip)]
    pub(crate) jit_loop: std::sync::OnceLock<Option<std::sync::Arc<crate::runtime::exec::jit::JitLoop>>>,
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
    Some(crate::base::util::base64_encode(&enc.finish().ok()?))
}

/// [encode_instrs] 的逆操作；解码失败时返回 None（调用方回退源码编译）。
pub fn decode_instrs(s: &str) -> Option<Vec<Instr>> {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let gz = crate::base::util::base64_decode(s)?;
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
            self.lower = crate::lang::lower::lower_leaf(&self.text);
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
        use crate::runtime::core::value::{intern, is_static_var_name};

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
                if crate::runtime::core::value::is_plain_render_name(inner) {
                    self.src_id = intern(inner);
                }
            }
        }
        if self.op == Op::AssignExpr && self.expr_plan.is_none() {
            self.expr_plan = crate::lang::expr::ExprPlan::parse(&self.suffix).map(std::sync::Arc::new);
        }
        if self.op == Op::CallFast && self.call_args.is_none() {
            self.call_args = crate::runtime::exec::interp::whole_call_args(&self.text)
                .map(|v| std::sync::Arc::new(crate::runtime::core::inputs::Args::from_strings(v)));
        }
        if self.op == Op::AssignCallFast && self.call_args.is_none() {
            self.call_args = crate::runtime::exec::interp::whole_call_args(&self.suffix)
                .map(|v| std::sync::Arc::new(crate::runtime::core::inputs::Args::from_strings(v)));
        }
        if matches!(self.op, Op::CallFast | Op::AssignCallFast) {
            self.call_arg_slots = self
                .call_args
                .as_ref()
                .map(|a| std::sync::Arc::new(crate::runtime::exec::interp::call_arg_slots(a)));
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
            let (op, name, _) = crate::lang::syntax::val_text_test(&self.text);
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
    pub(super) fn new(op: Op) -> Instr {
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
            inline_cache: std::sync::OnceLock::new(),
            mir_cache: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_loop: std::sync::OnceLock::new(),
        }
    }

    /// 取（或惰性创建）本指令站点的内联缓存。
    pub(crate) fn inline_cache(
        &self,
    ) -> &std::sync::Arc<crate::runtime::exec::inline_cache::InlineCache> {
        self.inline_cache
            .get_or_init(|| std::sync::Arc::new(crate::runtime::exec::inline_cache::InlineCache::default()))
    }

    /// 取（或惰性编译）以本指令为首条指令的字节码前缀 MIR。
    pub(crate) fn mir_compiled(
        &self,
        instrs: &[Instr],
    ) -> Option<std::sync::Arc<crate::runtime::exec::mir::MirFunction>> {
        match self.mir_cache.get() {
            Some(cached) => cached.clone(),
            None => {
                let compiled = crate::runtime::exec::mir::compile_prefix(instrs).map(std::sync::Arc::new);
                let _ = self.mir_cache.set(compiled.clone());
                compiled
            }
        }
    }
}
