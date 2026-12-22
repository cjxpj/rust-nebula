use bigdecimal::BigDecimal;

use crate::runtime::core::value::number;
use crate::runtime::core::value::Value;
use crate::runtime::num::number_ops;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Shl,
    Shr,
}

#[derive(Clone, Debug)]
enum Node {
    Num(BigDecimal),
    Str(String),
    Var(u32),
    Neg(Box<Node>),
    Bin(BinOp, Box<Node>, Box<Node>),
}

#[derive(Clone, Debug)]
enum Num {
    Num(BigDecimal),
    Str(String),
}

#[derive(Clone, Debug)]
pub struct ExprPlan {
    root: Node,
}

impl ExprPlan {
    /// 解析 [...] 内部原文；无法保证与 count 等价时返回 None。
    pub fn parse(text: &str) -> Option<ExprPlan> {
        let mut p = Parser {
            s: text.as_bytes(),
            pos: 0,
        };
        let root = p.shift()?;
        p.skip_spaces();
        if p.pos != p.s.len() {
            return None;
        }
        Some(ExprPlan { root })
    }

    /// 求值为结构化 Value：数值为 Number，文本为 Str；失败时返回 None。
    pub fn eval(&self, mut get: impl FnMut(u32) -> Option<Value>) -> Option<Value> {
        let n = eval_node(&self.root, &mut get)?;
        Some(match n {
            Num::Num(v) => Value::number(v),
            Num::Str(s) => Value::Str(s),
        })
    }

    /// 只接受「整数常量 + 变量 + 加减乘与一元负号」的表达式 JIT；
    /// 其余（除法 / 幂 / 小数常量）由 BigDecimal 解释器求值，避免二进制浮点误差。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) fn any_jit_program(&self) -> Option<crate::runtime::exec::jit::JitProgram> {
        use crate::runtime::exec::jit::JitProgram;
        let mut vars = Vec::new();
        let mut ops = Vec::new();
        emit_int_expr(&self.root, &mut vars, &mut ops)?;
        Some(JitProgram { vars, ops })
    }
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn jit_var(id: u32, vars: &mut Vec<u32>, ops: &mut Vec<crate::runtime::exec::jit::JitOp>) {
    let idx = match vars.iter().position(|v| *v == id) {
        Some(i) => i,
        None => {
            vars.push(id);
            vars.len() - 1
        }
    };
    ops.push(crate::runtime::exec::jit::JitOp::Var(idx));
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn emit_int_expr(
    node: &Node,
    vars: &mut Vec<u32>,
    ops: &mut Vec<crate::runtime::exec::jit::JitOp>,
) -> Option<()> {
    use crate::runtime::exec::jit::JitOp;
    match node {
        Node::Num(v) => {
            if !number::is_safe_int(v) {
                return None;
            }
            let i = number::to_i64(v)?;
            ops.push(JitOp::ConstF((i as f64).to_bits()));
        }
        Node::Var(id) => jit_var(*id, vars, ops),
        Node::Neg(v) => {
            emit_int_expr(v, vars, ops)?;
            ops.push(JitOp::FNeg);
        }
        Node::Bin(op, l, r) => {
            emit_int_expr(l, vars, ops)?;
            emit_int_expr(r, vars, ops)?;
            ops.push(match op {
                BinOp::Add => JitOp::FAdd,
                BinOp::Sub => JitOp::FSub,
                BinOp::Mul => JitOp::FMul,
                _ => return None,
            });
        }
        Node::Str(_) => return None,
    }
    Some(())
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_spaces(&mut self) {
        while self.s.get(self.pos) == Some(&b' ') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> u8 {
        *self.s.get(self.pos).unwrap_or(&0)
    }

    fn shift(&mut self) -> Option<Node> {
        let mut left = self.expr()?;
        loop {
            self.skip_spaces();
            let op = if self.s[self.pos..].starts_with(b"<<") {
                self.pos += 2;
                BinOp::Shl
            } else if self.s[self.pos..].starts_with(b">>") {
                self.pos += 2;
                BinOp::Shr
            } else {
                break;
            };
            let right = self.expr()?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn expr(&mut self) -> Option<Node> {
        let mut left = self.term()?;
        loop {
            self.skip_spaces();
            let op = match self.peek() {
                b'+' => BinOp::Add,
                b'-' => BinOp::Sub,
                _ => break,
            };
            self.pos += 1;
            let right = self.term()?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn term(&mut self) -> Option<Node> {
        let mut left = self.power()?;
        loop {
            self.skip_spaces();
            let op = match self.peek() {
                b'*' => BinOp::Mul,
                b'/' => BinOp::Div,
                _ => break,
            };
            self.pos += 1;
            let right = self.power()?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn power(&mut self) -> Option<Node> {
        let left = self.factor()?;
        self.skip_spaces();
        if self.peek() == b'^' {
            self.pos += 1;
            let right = self.power()?;
            return Some(Node::Bin(BinOp::Pow, Box::new(left), Box::new(right)));
        }
        Some(left)
    }

    fn factor(&mut self) -> Option<Node> {
        self.skip_spaces();
        match self.peek() {
            // `()` 不是表达式语法：不接这种写法，交给 count 按原文处理。
            b'-' => {
                self.pos += 1;
                let v = self.factor()?;
                Some(Node::Neg(Box::new(v)))
            }
            b'%' => {
                self.pos += 1;
                let start = self.pos;
                while self.peek() != b'%' {
                    if self.peek() == 0 {
                        return None;
                    }
                    self.pos += 1;
                }
                let name = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
                self.pos += 1;
                if !crate::runtime::core::value::is_plain_render_name(name) {
                    return None;
                }
                Some(Node::Var(crate::runtime::core::value::intern(name)))
            }
            c if c.is_ascii_digit() => self.number(),
            b'"' => self.string(),
            _ => None,
        }
    }

    fn string(&mut self) -> Option<Node> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return None;
            }
            if c == b'"' {
                self.pos += 1;
                return Some(Node::Str(out));
            }
            if c == b'\\' {
                self.pos += 1;
                let e = self.peek();
                self.pos += 1;
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'0' => out.push('\0'),
                    _ => return None,
                }
                continue;
            }
            let rest = std::str::from_utf8(&self.s[self.pos..]).ok()?;
            let ch = rest.chars().next()?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
    }

    fn number(&mut self) -> Option<Node> {
        let start = self.pos;
        while self.peek().is_ascii_digit() {
            self.pos += 1;
        }
        if self.peek() == b'.' {
            self.pos += 1;
            while self.peek().is_ascii_digit() {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
        number::parse(s).map(Node::Num)
    }
}

fn eval_node(node: &Node, get: &mut impl FnMut(u32) -> Option<Value>) -> Option<Num> {
    match node {
        Node::Num(v) => Some(Num::Num(v.clone())),
        Node::Str(s) => Some(Num::Str(s.clone())),
        Node::Var(id) => value_to_num(&get(*id)?),
        Node::Neg(v) => match eval_node(v, get)? {
            Num::Num(n) => Some(Num::Num(-n)),
            Num::Str(_) => None,
        },
        Node::Bin(op, l, r) => {
            let l = eval_node(l, get)?;
            let r = eval_node(r, get)?;
            eval_bin(*op, l, r)
        }
    }
}

fn eval_bin(op: BinOp, l: Num, r: Num) -> Option<Num> {
    if matches!(l, Num::Str(_)) || matches!(r, Num::Str(_)) {
        return match op {
            BinOp::Add => match (l, r) {
                (Num::Str(a), Num::Str(b)) => Some(Num::Str(format!("{}{}", a, b))),
                _ => None,
            },
            _ => None,
        };
    }
    let (a, b) = match (l, r) {
        (Num::Num(a), Num::Num(b)) => (a, b),
        _ => return None,
    };
    Some(Num::Num(match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        BinOp::Div => number_ops::div(&a, &b).ok()?,
        BinOp::Pow => number_ops::pow(&a, &b).ok()?,
        BinOp::Shl => number_ops::shl(&a, &b).ok()?,
        BinOp::Shr => number_ops::shr(&a, &b).ok()?,
    }))
}

/// 运行期变量 → 数字：只接受 Number / 可等价解析的数字字符串，其余作为文本处理。
fn value_to_num(v: &Value) -> Option<Num> {
    match v {
        Value::Number(n) => Some(Num::Num(n.clone())),
        Value::Str(s) => num_from_str(s).or_else(|| Some(Num::Str(s.clone()))),
        _ => None,
    }
}

fn num_from_str(s: &str) -> Option<Num> {
    let t = s.trim();
    number::parse(t).map(Num::Num)
}
