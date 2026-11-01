use num_traits::ToPrimitive;

use crate::util::fmt_float;
use crate::value::Value;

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
    Int(i64),
    Float(f64),
    Str(String),
    Var(u32),
    Neg(Box<Node>),
    Bin(BinOp, Box<Node>, Box<Node>),
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
enum Num {
    Int(i64),
    Float(f64),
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

    /// 求值并格式化为 count 会返回的字符串；失败时返回 None。
    pub fn eval(&self, mut get: impl FnMut(u32) -> Option<Value>) -> Option<String> {
        let n = eval_node(&self.root, &mut get)?;
        Some(match n {
            Num::Int(i) => i.to_string(),
            Num::Float(f) => fmt_float(f),
            Num::Str(s) => s,
        })
    }

    /// 提取可交给 Cranelift JIT 的后缀程序（整数域）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) fn jit_program(&self) -> Option<crate::jit::JitProgram> {
        use crate::jit::JitProgram;
        let mut vars = Vec::new();
        let mut ops = Vec::new();
        emit_jit(&self.root, &mut vars, &mut ops)?;
        Some(JitProgram {
            vars,
            ops,
            float: false,
        })
    }

    /// 提取浮点域 JIT 程序；只有每个二元运算都至少有一个静态浮点操作数时才成立，
    /// 这样整数子式（如 `1/2`）不会被错误地按浮点求值。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) fn jit_float_program(&self) -> Option<crate::jit::JitProgram> {
        use crate::jit::JitProgram;
        if !is_float_node(&self.root) {
            return None;
        }
        let mut vars = Vec::new();
        let mut ops = Vec::new();
        emit_jit_float(&self.root, &mut vars, &mut ops)?;
        Some(JitProgram {
            vars,
            ops,
            float: true,
        })
    }

    /// 依次尝试整数 / 浮点 JIT 程序。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) fn any_jit_program(&self) -> Option<crate::jit::JitProgram> {
        self.jit_program().or_else(|| self.jit_float_program())
    }
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn jit_var(id: u32, vars: &mut Vec<u32>, ops: &mut Vec<crate::jit::JitOp>) {
    let idx = match vars.iter().position(|v| *v == id) {
        Some(i) => i,
        None => {
            vars.push(id);
            vars.len() - 1
        }
    };
    ops.push(crate::jit::JitOp::Var(idx));
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn emit_jit(node: &Node, vars: &mut Vec<u32>, ops: &mut Vec<crate::jit::JitOp>) -> Option<()> {
    use crate::jit::JitOp;
    match node {
        Node::Int(n) => ops.push(JitOp::Const(*n)),
        Node::Var(id) => jit_var(*id, vars, ops),
        Node::Neg(v) => {
            emit_jit(v, vars, ops)?;
            ops.push(JitOp::Neg);
        }
        Node::Bin(BinOp::Pow, l, r) => {
            // 只有常量指数才能编译：变量指数走解释器，避免运行期展开循环。
            let Node::Int(e) = r.as_ref() else {
                return None;
            };
            if *e < 0 || *e > u32::MAX as i64 {
                return None;
            }
            emit_jit(l, vars, ops)?;
            ops.push(JitOp::PowConst(*e));
        }
        Node::Bin(op, l, r) => {
            emit_jit(l, vars, ops)?;
            emit_jit(r, vars, ops)?;
            ops.push(match op {
                BinOp::Add => JitOp::Add,
                BinOp::Sub => JitOp::Sub,
                BinOp::Mul => JitOp::Mul,
                BinOp::Div => JitOp::Div,
                BinOp::Shl => JitOp::Shl,
                BinOp::Shr => JitOp::Shr,
                BinOp::Pow => return None,
            });
        }
        Node::Float(_) | Node::Str(_) => return None,
    }
    Some(())
}

#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn emit_jit_float(
    node: &Node,
    vars: &mut Vec<u32>,
    ops: &mut Vec<crate::jit::JitOp>,
) -> Option<()> {
    use crate::jit::JitOp;
    match node {
        Node::Float(f) => ops.push(JitOp::ConstF(f.to_bits())),
        // 裸整数常量可以安全转 f64（与 eval 的 `as f64` 一致）；
        // 整数子式由下面的二元检查拒绝。
        Node::Int(n) => ops.push(JitOp::ConstF((*n as f64).to_bits())),
        Node::Var(id) => jit_var(*id, vars, ops),
        Node::Neg(v) => {
            if !is_float_node(v) {
                return None;
            }
            emit_jit_float(v, vars, ops)?;
            ops.push(JitOp::FNeg);
        }
        Node::Bin(op, l, r) => {
            if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
                return None;
            }
            if !is_float_node(l) && !is_float_node(r) {
                return None;
            }
            emit_jit_float(l, vars, ops)?;
            emit_jit_float(r, vars, ops)?;
            ops.push(match op {
                BinOp::Add => JitOp::FAdd,
                BinOp::Sub => JitOp::FSub,
                BinOp::Mul => JitOp::FMul,
                _ => JitOp::FDiv,
            });
        }
        Node::Str(_) => return None,
    }
    Some(())
}

/// 节点在运行期是否一定按浮点求值（浮点常量，或至少一侧是浮点的四则运算）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
fn is_float_node(node: &Node) -> bool {
    match node {
        Node::Float(_) => true,
        Node::Neg(v) => is_float_node(v),
        Node::Bin(op, l, r) => {
            matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
                && (is_float_node(l) || is_float_node(r))
        }
        _ => false,
    }
}

/// 变量 → 浮点：与 `eval` 的 `value_to_num` 一致，只接受整数 / 浮点 / 可解析数字文本。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(crate) fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Str(s) => match num_from_str(s)? {
            Num::Int(i) => Some(i as f64),
            Num::Float(f) => Some(f),
            Num::Str(_) => None,
        },
        _ => None,
    }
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
            b'-' => {
                self.pos += 1;
                let v = self.factor()?;
                Some(Node::Neg(Box::new(v)))
            }
            b'(' => {
                self.pos += 1;
                let v = self.expr()?;
                self.skip_spaces();
                if self.peek() != b')' {
                    return None;
                }
                self.pos += 1;
                Some(v)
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
                if !crate::value::is_plain_render_name(name) {
                    return None;
                }
                Some(Node::Var(crate::value::intern(name)))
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
        let mut is_float = false;
        if self.peek() == b'.' {
            is_float = true;
            self.pos += 1;
            while self.peek().is_ascii_digit() || self.peek() == b'.' {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
        if is_float {
            s.parse::<f64>().ok().map(Node::Float)
        } else {
            s.parse::<i64>().ok().map(Node::Int)
        }
    }
}

fn eval_node(node: &Node, get: &mut impl FnMut(u32) -> Option<Value>) -> Option<Num> {
    match node {
        Node::Int(n) => Some(Num::Int(*n)),
        Node::Float(f) => Some(Num::Float(*f)),
        Node::Str(s) => Some(Num::Str(s.clone())),
        Node::Var(id) => value_to_num(&get(*id)?),
        Node::Neg(v) => match eval_node(v, get)? {
            Num::Int(n) => Some(Num::Int(n.checked_neg()?)),
            Num::Float(f) => Some(Num::Float(-f)),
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
    match op {
        BinOp::Add => match (l, r) {
            (Num::Int(a), Num::Int(b)) => Some(Num::Int(a.checked_add(b)?)),
            (a, b) => Some(Num::Float(as_f64(a) + as_f64(b))),
        },
        BinOp::Sub => match (l, r) {
            (Num::Int(a), Num::Int(b)) => Some(Num::Int(a.checked_sub(b)?)),
            (a, b) => Some(Num::Float(as_f64(a) - as_f64(b))),
        },
        BinOp::Mul => match (l, r) {
            (Num::Int(a), Num::Int(b)) => Some(Num::Int(a.checked_mul(b)?)),
            (a, b) => Some(Num::Float(as_f64(a) * as_f64(b))),
        },
        BinOp::Div => match (l, r) {
            (Num::Int(a), Num::Int(b)) => euclid_div(a, b).map(Num::Int),
            (a, b) => Some(Num::Float(as_f64(a) / as_f64(b))),
        },
        BinOp::Pow => match (l, r) {
            (Num::Int(a), Num::Int(b)) => {
                let e: u32 = b.to_u32()?;
                a.checked_pow(e).map(Num::Int)
            }
            _ => None,
        },
        BinOp::Shl => match (l, r) {
            (Num::Int(a), Num::Int(b)) => {
                let n: u32 = b.to_u32()?;
                if n >= 64 {
                    return None;
                }
                let v = (a as i128).checked_shl(n)?;
                i64::try_from(v).ok().map(Num::Int)
            }
            _ => None,
        },
        BinOp::Shr => match (l, r) {
            (Num::Int(a), Num::Int(b)) => {
                let n: u32 = b.to_u32()?;
                if n >= 64 {
                    return Some(Num::Int(if a < 0 { -1 } else { 0 }));
                }
                Some(Num::Int(a >> n))
            }
            _ => None,
        },
    }
}

fn as_f64(n: Num) -> f64 {
    match n {
        Num::Int(i) => i as f64,
        Num::Float(f) => f,
        Num::Str(_) => 0.0,
    }
}

/// count 的整数除法语义：欧几里得除法（余数恒为非负）；除零返回 0。
fn euclid_div(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        return Some(0);
    }
    let (ai, bi) = (a as i128, b as i128);
    let mut q = ai / bi;
    let r = ai % bi;
    if r < 0 {
        if bi < 0 {
            q += 1;
        } else {
            q -= 1;
        }
    }
    i64::try_from(q).ok()
}

/// 运行期变量 → 数字：只接受整数 / 浮点 / count 词法可等价解析的数字字符串。
fn value_to_num(v: &Value) -> Option<Num> {
    match v {
        Value::Int(n) => Some(Num::Int(*n)),
        Value::Float(f) => Some(Num::Float(*f)),
        Value::Str(s) => num_from_str(s).or_else(|| Some(Num::Str(s.clone()))),
        _ => None,
    }
}

fn num_from_str(s: &str) -> Option<Num> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let mut i = 0;
    if b[0] == b'-' {
        i = 1;
        if i == b.len() {
            return None;
        }
    }
    if !b[i].is_ascii_digit() {
        return None;
    }
    let mut dot = false;
    for &c in &b[i..] {
        if c == b'.' {
            if dot {
                return None;
            }
            dot = true;
        } else if !c.is_ascii_digit() {
            return None;
        }
    }
    if dot {
        s.parse::<f64>().ok().map(Num::Float)
    } else {
        s.parse::<i64>().ok().map(Num::Int)
    }
}
