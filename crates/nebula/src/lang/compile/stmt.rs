//! 单行语句编译：赋值快路径、跳转、返回、break / continue 与普通行。

use crate::lang::syntax::AssignOp;
use crate::lang::syntax::val_text_test;

use super::ctx::BlockKindCtx;
use super::driver::Compiler;
use super::instr::{Instr, Op};

impl Compiler {
    pub(super) fn compile_stmt(&mut self, line: i64, text: &str) {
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
                    crate::lang::lower::fold_const_arith_in_funcs(text, &self.env).is_none();
                if let Some(a) = crate::lang::syntax::lex_assign(text) {
                    if a.decl == crate::lang::syntax::Decl::None
                        && a.op == AssignOp::Value
                        && !a.key.contains('.')
                        && crate::runtime::core::value::is_static_var_name(&a.key)
                    {
                        if fast_call_ok
                            && a.value.starts_with('$')
                            && a.value.ends_with('$')
                            && !a.value.starts_with("$引入 ")
                        {
                            if let Some(args) = crate::runtime::exec::interp::whole_call_args(&a.value) {
                                let mut in_ = Instr::new(Op::AssignCallFast);
                                in_.line = line;
                                in_.text = text.to_string();
                                in_.prefix = a.key.clone();
                                in_.suffix = a.value.clone();
                                in_.call_args = Some(std::sync::Arc::new(
                                    crate::runtime::core::inputs::Args::from_strings(args),
                                ));
                                self.emit(in_);
                                return;
                            }
                        }
                        if a.value.len() >= 2 && a.value.starts_with('[') && a.value.ends_with(']')
                        {
                            let inner = &a.value[1..a.value.len() - 1];
                            if let Some(plan) = crate::lang::expr::ExprPlan::parse(inner) {
                                if let Some(v) = plan.eval(|_| None) {
                                    if let crate::runtime::core::value::Value::Number(n) = v {
                                        let mut in_ = Instr::new(Op::AssignConst);
                                        in_.line = line;
                                        in_.text = text.to_string();
                                        in_.prefix = a.key.clone();
                                        in_.suffix = crate::runtime::core::value::number::fmt(n);
                                        in_.const_num = Some(n);
                                        self.emit(in_);
                                        return;
                                    }
                                    // 文本折叠结果走运行期表达式，避免与数值字面量规则混淆。
                                    let mut in_ = Instr::new(Op::AssignExpr);
                                    in_.line = line;
                                    in_.text = text.to_string();
                                    in_.prefix = a.key.clone();
                                    in_.suffix = inner.to_string();
                                    in_.expr_plan = Some(std::sync::Arc::new(plan));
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
                            if crate::runtime::core::value::is_plain_render_name(inner)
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
                        if is_plain_literal_value(&a.value)
                            && !a.value.trim_start().starts_with('@')
                        {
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
                // 运行期 `$引入 <库名>$` 走叶子执行（同步等待库就绪），不能被函数调用快路径吞掉。
                if fast_call_ok
                    && text.starts_with('$')
                    && text.ends_with('$')
                    && !text.starts_with("$引入 ")
                {
                    if let Some(args) = crate::runtime::exec::interp::whole_call_args(text) {
                        let mut in_ = Instr::new(Op::CallFast);
                        in_.line = line;
                        in_.text = text.to_string();
                        in_.call_args =
                            Some(std::sync::Arc::new(crate::runtime::core::inputs::Args::from_strings(args)));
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
                let final_text = crate::lang::lower::fold_const_arith_in_funcs(text, &self.env)
                    .unwrap_or_else(|| text.to_string());
                let lower = crate::lang::lower::lower_leaf(&final_text);
                if lower.is_some()
                    && crate::lang::syntax::lex_assign(&final_text).is_none()
                    && crate::lang::syntax::json_member_write_path(&final_text).is_none()
                    && crate::lang::syntax::json_member_append_path(&final_text).is_none()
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
}
/// 可安全在编译期固化的普通字面量：不含任何运行期求值 / 指针 / JSON / 转义语法。
pub(super) fn is_plain_literal_value(s: &str) -> bool {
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
/// [算术] 编译期常量折叠（条件 / 循环表达式 / $跳行 表达式）。无法折叠时原样返回。
pub(super) fn fold_arith(text: &str) -> String {
    crate::lang::lower::fold_const_arith(text).unwrap_or_else(|| text.to_string())
}
pub(super) fn parse_jump_abs(text: &str) -> Option<String> {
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

pub(super) fn assignable_leaf(text: &str) -> Option<(crate::lang::syntax::AssignOp, String, String)> {
    let (op, vp, vs) = val_text_test(text);
    if crate::lang::syntax::lex_assign(text).is_some_and(|a| a.decl != crate::lang::syntax::Decl::None) {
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

pub(super) fn is_safe_arith_operand(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s.len() > 2 && s.starts_with('%') && s.ends_with('%') && !s[1..s.len() - 1].contains('%') {
        return true;
    }
    !s.contains('%') && !s.contains('$')
}
