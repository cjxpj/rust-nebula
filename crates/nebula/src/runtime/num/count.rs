use num_bigint::BigInt;
use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::runtime::core::value::convert::any_to_string;
use crate::base::util::fmt_float;
use crate::runtime::core::value::{DicVal, Value};

/// 大整数幂 / 左移的结果位数上限（约 0.5 MiB），防止 `2^4294967295`
/// 这类表达式一次分配掉宿主内存。
const MAX_BIGINT_BITS: u64 = 4_000_000;

#[derive(Clone, Debug)]
enum Cv {
    Null,
    Int(BigInt),
    Float(f64),
    Str(String),
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Int(BigInt),
    Float(f64),
    Str(String),
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    Pow,
    Shl,
    Shr,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    And,
    Or,
    Not,
    In,
    Match,
    Question,
    Colon,
    Coalesce,
    NullLit,
    LBracket,
    RBracket,
    Eof,
}

struct Lexer<'a> {
    text: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a str) -> Lexer<'a> {
        Lexer {
            text: s.trim().as_bytes(),
            pos: 0,
        }
    }

    fn cur(&self) -> u8 {
        *self.text.get(self.pos).unwrap_or(&0)
    }

    fn advance(&mut self) {
        self.pos += 1;
    }

    fn next_is_letter(&self) -> bool {
        self.text
            .get(self.pos + 1)
            .map(|b| b.is_ascii_alphabetic() || *b == b'_')
            .unwrap_or(false)
    }

    fn next_token(&mut self) -> Result<Tok, String> {
        loop {
            if self.cur() == 0 {
                return Ok(Tok::Eof);
            }
            if self.cur() == b' ' {
                while self.cur() == b' ' {
                    self.advance();
                }
                continue;
            }
            if self.cur().is_ascii_digit() {
                let start = self.pos;
                while self.cur().is_ascii_digit() {
                    self.advance();
                }
                if self.cur() == b'.' {
                    self.pos = start;
                    return self.read_float();
                }
                self.pos = start;
                return self.read_int();
            }
            // 中文关键字：空 / 异或 / 按位取反（按字节前缀匹配，整体推进）。
            if self.cur() >= 0x80 {
                let rest = std::str::from_utf8(&self.text[self.pos..])
                    .map_err(|_| "非法字符".to_string())?;
                for (kw, tok) in [
                    ("按位取反", Tok::BitNot),
                    ("异或", Tok::BitXor),
                    ("空", Tok::NullLit),
                ] {
                    if rest.starts_with(kw) {
                        self.pos += kw.len();
                        return Ok(tok);
                    }
                }
                return Err("非法字符".to_string());
            }
            let c = self.cur();
            self.advance();
            return match c {
                b'+' => Ok(Tok::Plus),
                b'-' => Ok(Tok::Minus),
                b'*' => Ok(Tok::Mul),
                b'/' => Ok(Tok::Div),
                b'%' => Ok(Tok::Mod),
                b'^' => Ok(Tok::Pow),
                b'=' => {
                    if self.cur() == b'=' {
                        self.advance();
                        Ok(Tok::Eq)
                    } else {
                        Err("非法 =".to_string())
                    }
                }
                // `!=` 是不等，单独的 `!` 是逻辑非。
                b'!' => {
                    if self.cur() == b'=' {
                        self.advance();
                        Ok(Tok::Ne)
                    } else {
                        Ok(Tok::Not)
                    }
                }
                // `&&` 是逻辑与，`&` 仍为按位与。
                b'&' => {
                    if self.cur() == b'&' {
                        self.advance();
                        Ok(Tok::And)
                    } else {
                        Ok(Tok::BitAnd)
                    }
                }
                b'|' => {
                    if self.cur() == b'|' {
                        self.advance();
                        Ok(Tok::Or)
                    } else {
                        Ok(Tok::BitOr)
                    }
                }
                b'~' => {
                    if self.cur() == b'=' {
                        self.advance();
                        Ok(Tok::Match)
                    } else {
                        Err("非法 ~".to_string())
                    }
                }
                b'i' if self.cur() == b'n' && !self.next_is_letter() => {
                    self.advance();
                    Ok(Tok::In)
                }
                b'<' => {
                    if self.cur() == b'=' {
                        self.advance();
                        Ok(Tok::Le)
                    } else if self.cur() == b'<' {
                        self.advance();
                        Ok(Tok::Shl)
                    } else {
                        Ok(Tok::Lt)
                    }
                }
                b'>' => {
                    if self.cur() == b'=' {
                        self.advance();
                        Ok(Tok::Ge)
                    } else if self.cur() == b'>' {
                        self.advance();
                        Ok(Tok::Shr)
                    } else {
                        Ok(Tok::Gt)
                    }
                }
                b'?' => {
                    if self.cur() == b'?' {
                        self.advance();
                        Ok(Tok::Coalesce)
                    } else {
                        Ok(Tok::Question)
                    }
                }
                b':' => Ok(Tok::Colon),
                b'[' => Ok(Tok::LBracket),
                b']' => Ok(Tok::RBracket),
                b'"' => self.read_string(),
                _ => Err("非法字符".to_string()),
            };
        }
    }

    /// 读取双引号字符串，支持 \" \\ \n \t \r \0 转义。
    fn read_string(&mut self) -> Result<Tok, String> {
        let mut out = String::new();
        loop {
            let c = self.cur();
            if c == 0 {
                return Err("字符串未闭合".to_string());
            }
            if c == b'"' {
                self.advance();
                return Ok(Tok::Str(out));
            }
            if c == b'\\' {
                self.advance();
                let e = self.cur();
                if e == 0 {
                    return Err("字符串未闭合".to_string());
                }
                self.advance();
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'0' => out.push('\0'),
                    _ => return Err(format!("非法转义：\\{}", e as char)),
                }
                continue;
            }
            let rest = std::str::from_utf8(&self.text[self.pos..])
                .map_err(|_| "字符串编码错误".to_string())?;
            let ch = rest
                .chars()
                .next()
                .ok_or_else(|| "字符串未闭合".to_string())?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
    }

    fn read_int(&mut self) -> Result<Tok, String> {
        let start = self.pos;
        while self.cur().is_ascii_digit() {
            self.advance();
        }
        let s = std::str::from_utf8(&self.text[start..self.pos]).unwrap_or("");
        s.parse::<BigInt>()
            .map(Tok::Int)
            .map_err(|_| "整数解析失败".to_string())
    }

    fn read_float(&mut self) -> Result<Tok, String> {
        let start = self.pos;
        while self.cur().is_ascii_digit() || self.cur() == b'.' {
            self.advance();
        }
        let s = std::str::from_utf8(&self.text[start..self.pos]).unwrap_or("");
        s.parse::<f64>()
            .map(Tok::Float)
            .map_err(|_| "浮点解析失败".to_string())
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    cur: Tok,
    err: Option<String>,
}

impl<'a> Parser<'a> {
    fn new(mut lexer: Lexer<'a>) -> Parser<'a> {
        let (cur, err) = match lexer.next_token() {
            Ok(t) => (t, None),
            Err(e) => (Tok::Eof, Some(e)),
        };
        Parser { lexer, cur, err }
    }

    fn next(&mut self) {
        if self.err.is_some() {
            self.cur = Tok::Eof;
            return;
        }
        match self.lexer.next_token() {
            Ok(t) => self.cur = t,
            Err(e) => {
                self.err = Some(e);
                self.cur = Tok::Eof;
            }
        }
    }

    fn eat(&mut self, t: Tok) {
        if self.err.is_some() {
            return;
        }
        if std::mem::discriminant(&self.cur) != std::mem::discriminant(&t) {
            self.err = Some("语法错误".to_string());
            self.cur = Tok::Eof;
            return;
        }
        self.next();
    }

    fn factor(&mut self) -> Option<Cv> {
        if self.err.is_some() {
            return None;
        }
        if self.cur == Tok::Minus {
            self.eat(Tok::Minus);
            let v = self.factor()?;
            return Some(match v {
                Cv::Int(n) => Cv::Int(-n),
                Cv::Float(f) => Cv::Float(-f),
                Cv::Null => return Err2(&mut self.err, "空值不能取负"),
                Cv::Str(_) => return Err2(&mut self.err, "文本不能取负"),
            });
        }
        if self.cur == Tok::BitNot {
            self.eat(Tok::BitNot);
            let v = self.factor()?;
            return match to_int(&v) {
                Some(n) => Some(Cv::Int(!n)),
                None => Err2(&mut self.err, "文本不支持按位取反"),
            };
        }
        let t = self.cur.clone();
        match t {
            Tok::NullLit => {
                self.eat(Tok::NullLit);
                Some(Cv::Null)
            }
            Tok::Int(n) => {
                self.eat(Tok::Int(BigInt::zero()));
                Some(Cv::Int(n))
            }
            Tok::Float(f) => {
                self.eat(Tok::Float(0.0));
                Some(Cv::Float(f))
            }
            Tok::Str(s) => {
                self.eat(Tok::Str(String::new()));
                Some(Cv::Str(s))
            }
            Tok::LBracket => {
                self.eat(Tok::LBracket);
                let r = self.logic()?;
                self.eat(Tok::RBracket);
                Some(r)
            }
            _ => {
                self.err = Some("Factor 错误".to_string());
                None
            }
        }
    }

    fn power(&mut self) -> Option<Cv> {
        let left = self.factor()?;
        if self.err.is_some() {
            return Some(left);
        }
        if self.cur == Tok::Pow {
            self.eat(Tok::Pow);
            let right = self.power()?;
            if matches!(left, Cv::Str(_)) || matches!(right, Cv::Str(_)) {
                return Err2(&mut self.err, "文本不支持幂运算");
            }
            if matches!(left, Cv::Null) || matches!(right, Cv::Null) {
                return Err2(&mut self.err, "空值不支持幂运算");
            }
            let l = to_int(&left)?;
            let r = to_int(&right)?;
            if r.is_negative() {
                self.err = Some("幂指数不能为负数".to_string());
                return None;
            }
            let e = r.to_u32()?;
            // 结果位数按「基数的位数 × 指数」估算；超过上限直接报错，不真正计算。
            // 0 / ±1 的任意次幂不会增长，放行。
            let trivial = l.is_zero() || l.is_one() || l == BigInt::from(-1);
            if !trivial {
                let estimated = l.bits().saturating_mul(e as u64);
                if estimated > MAX_BIGINT_BITS {
                    self.err = Some(format!(
                        "幂运算结果过大（约 {estimated} 位，上限 {MAX_BIGINT_BITS} 位）"
                    ));
                    return None;
                }
            }
            return Some(Cv::Int(l.pow(e)));
        }
        Some(left)
    }

    fn term(&mut self) -> Option<Cv> {
        let mut result = self.power()?;
        loop {
            if self.err.is_some() {
                return None;
            }
            let op = self.cur.clone();
            if op != Tok::Mul && op != Tok::Div && op != Tok::Mod {
                break;
            }
            self.eat(op.clone());
            let rhs = self.power()?;
            if matches!(result, Cv::Null) || matches!(rhs, Cv::Null) {
                return Err2(&mut self.err, "空值不能参与算术运算");
            }
            if matches!(result, Cv::Str(_)) || matches!(rhs, Cv::Str(_)) {
                return Err2(&mut self.err, "文本只能使用 + 拼接");
            }
            result = match (&result, op) {
                (Cv::Int(l), Tok::Mul) => match &rhs {
                    Cv::Int(r) => Cv::Int(l * r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) * r),
                    Cv::Null => return Err2(&mut self.err, "空值不能参与乘法"),
                    Cv::Str(_) => return Err2(&mut self.err, "文本只能使用 + 拼接"),
                },
                (Cv::Int(l), Tok::Div) => match &rhs {
                    Cv::Int(r) => Cv::Int(euclid_div(l, r)),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) / r),
                    Cv::Null => return Err2(&mut self.err, "空值不能参与除法"),
                    Cv::Str(_) => return Err2(&mut self.err, "文本只能使用 + 拼接"),
                },
                (Cv::Int(l), Tok::Mod) => match &rhs {
                    Cv::Int(r) => Cv::Int(euclid_mod(l, r)),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) % r),
                    Cv::Null => return Err2(&mut self.err, "空值不能参与取余"),
                    Cv::Str(_) => return Err2(&mut self.err, "文本只能使用 + 拼接"),
                },
                (Cv::Float(l), Tok::Mul) => Cv::Float(l * as_f64(&rhs)),
                (Cv::Float(l), Tok::Div) => Cv::Float(l / as_f64(&rhs)),
                (Cv::Float(l), Tok::Mod) => Cv::Float(l % as_f64(&rhs)),
                _ => return Err2(&mut self.err, "非法乘除"),
            };
        }
        Some(result)
    }

    fn expr(&mut self) -> Option<Cv> {
        let mut result = self.term()?;
        loop {
            if self.err.is_some() {
                return None;
            }
            let op = self.cur.clone();
            if op != Tok::Plus && op != Tok::Minus {
                break;
            }
            self.eat(op.clone());
            let rhs = self.term()?;
            if matches!(result, Cv::Null) || matches!(rhs, Cv::Null) {
                return Err2(&mut self.err, "空值不能参与算术运算");
            }
            if matches!(result, Cv::Str(_)) || matches!(rhs, Cv::Str(_)) {
                if op == Tok::Plus {
                    if let (Cv::Str(l), Cv::Str(r)) = (&result, &rhs) {
                        result = Cv::Str(format!("{}{}", l, r));
                        continue;
                    }
                }
                return Err2(&mut self.err, "文本只能使用 + 拼接");
            }
            result = match (&result, op) {
                (Cv::Int(l), Tok::Plus) => match &rhs {
                    Cv::Int(r) => Cv::Int(l + r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) + r),
                    Cv::Null => return Err2(&mut self.err, "空值不能参与加法"),
                    Cv::Str(_) => return Err2(&mut self.err, "文本只能使用 + 拼接"),
                },
                (Cv::Int(l), Tok::Minus) => match &rhs {
                    Cv::Int(r) => Cv::Int(l - r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) - r),
                    Cv::Null => return Err2(&mut self.err, "空值不能参与减法"),
                    Cv::Str(_) => return Err2(&mut self.err, "文本只能使用 + 拼接"),
                },
                (Cv::Float(l), Tok::Plus) => Cv::Float(l + as_f64(&rhs)),
                (Cv::Float(l), Tok::Minus) => Cv::Float(l - as_f64(&rhs)),
                _ => return Err2(&mut self.err, "非法加减"),
            };
        }
        Some(result)
    }

    fn shift(&mut self) -> Option<Cv> {
        let mut result = self.expr()?;
        loop {
            if self.err.is_some() {
                return None;
            }
            let op = self.cur.clone();
            if op != Tok::Shl && op != Tok::Shr {
                break;
            }
            self.eat(op.clone());
            let rhs = self.expr()?;
            if matches!(result, Cv::Str(_)) || matches!(rhs, Cv::Str(_)) {
                return Err2(&mut self.err, "文本不支持位移");
            }
            if matches!(result, Cv::Null) || matches!(rhs, Cv::Null) {
                return Err2(&mut self.err, "空值不支持位移");
            }
            let l = to_int(&result)?;
            let r = to_int(&rhs)?;
            if r.is_negative() {
                return Err2(&mut self.err, "位移位数不能为负");
            }
            let n = match r.to_u32() {
                Some(n) => n,
                None => return Err2(&mut self.err, "位移位数过大"),
            };
            result = if op == Tok::Shl {
                if l.is_zero() {
                    Cv::Int(l)
                } else {
                    let bits = l.bits().saturating_add(n as u64);
                    if bits > MAX_BIGINT_BITS {
                        return Err2(&mut self.err, "位移结果过大");
                    }
                    Cv::Int(l << n)
                }
            } else {
                Cv::Int(l >> n)
            };
        }
        Some(result)
    }

    fn logic(&mut self) -> Option<Cv> {
        self.ternary()
    }

    /// 三元：cond ? a : b，也接受 cond ?: a : b（设计稿写法）。
    /// 只写一支的 `cond ?: b`（仅限设计稿形态）是 elvis：cond 为真取 cond，否则取 b。
    fn ternary(&mut self) -> Option<Cv> {
        let cond = self.or_expr()?;
        if self.err.is_some() || self.cur != Tok::Question {
            return Some(cond);
        }
        self.eat(Tok::Question);
        let design = self.cur == Tok::Colon;
        if design {
            self.eat(Tok::Colon);
        }
        let then_val = self.ternary()?;
        if self.err.is_some() {
            return None;
        }
        if self.cur != Tok::Colon {
            // 少写最后一段。只有 `?:` 设计稿形态才当 elvis；`cond ? 值` 仍按语法错误处理，
            // 否则漏写分支的表达式会被静默当成「为空就用值」，问题更难查。
            if design {
                return Some(if truthy(&cond) { cond } else { then_val });
            }
            self.eat(Tok::Colon);
            return None;
        }
        self.eat(Tok::Colon);
        let else_val = self.ternary()?;
        Some(if truthy(&cond) { then_val } else { else_val })
    }

    /// 逻辑或：`a || b`，结果为 1 / 0。
    /// 短路时跳过右侧表达式：只消费 token，不求值、不触发运算错误。
    /// stops 是当前层的终止 token；嵌套 `[...]` 整组跳过。
    fn skip_operand(&mut self, stops: &[Tok]) {
        let mut depth = 0i32;
        while self.err.is_none() && self.cur != Tok::Eof {
            if depth == 0
                && stops
                    .iter()
                    .any(|t| std::mem::discriminant(&self.cur) == std::mem::discriminant(t))
            {
                return;
            }
            if self.cur == Tok::LBracket {
                depth += 1;
            } else if self.cur == Tok::RBracket && depth > 0 {
                depth -= 1;
            }
            self.next();
        }
    }

    /// 逻辑或：`a || b`，结果为 1 / 0，左侧为真时跳过右侧。
    fn or_expr(&mut self) -> Option<Cv> {
        let mut left = self.and_expr()?;
        while self.err.is_none() && self.cur == Tok::Or {
            self.eat(Tok::Or);
            if truthy(&left) {
                self.skip_operand(&[
                    Tok::Or,
                    Tok::Question,
                    Tok::Colon,
                    Tok::RBracket,
                ]);
                left = Cv::Int(BigInt::one());
            } else {
                let right = self.and_expr()?;
                left = Cv::Int(bool_int(truthy(&left) || truthy(&right)));
            }
        }
        Some(left)
    }

    /// 逻辑与：`a && b`，结果为 1 / 0，左侧为假时跳过右侧。
    fn and_expr(&mut self) -> Option<Cv> {
        let mut left = self.not_expr()?;
        while self.err.is_none() && self.cur == Tok::And {
            self.eat(Tok::And);
            if !truthy(&left) {
                self.skip_operand(&[
                    Tok::And,
                    Tok::Or,
                    Tok::Question,
                    Tok::Colon,
                    Tok::RBracket,
                ]);
                left = Cv::Int(BigInt::zero());
            } else {
                let right = self.not_expr()?;
                left = Cv::Int(bool_int(truthy(&left) && truthy(&right)));
            }
        }
        Some(left)
    }

    /// 逻辑非：`!a`，与条件一致，作用在比较 / 取值结果上。
    fn not_expr(&mut self) -> Option<Cv> {
        if self.err.is_some() {
            return None;
        }
        if self.cur == Tok::Not {
            self.eat(Tok::Not);
            let v = self.not_expr()?;
            return Some(Cv::Int(bool_int(!truthy(&v))));
        }
        self.coalesce()
    }

    /// 空值合并：仅 Null 会回退到右侧，空文本不会。
    fn coalesce(&mut self) -> Option<Cv> {
        let mut left = self.bit_or()?;
        while self.err.is_none() && self.cur == Tok::Coalesce {
            self.eat(Tok::Coalesce);
            let right = self.coalesce()?;
            if matches!(left, Cv::Null) {
                left = right;
            }
        }
        Some(left)
    }

    fn bit_or(&mut self) -> Option<Cv> {
        let mut left = self.bit_xor()?;
        while self.err.is_none() && self.cur == Tok::BitOr {
            self.eat(Tok::BitOr);
            let right = self.bit_xor()?;
            left = match (to_int(&left), to_int(&right)) {
                (Some(a), Some(b)) => Cv::Int(a | b),
                _ => return Err2(&mut self.err, "文本不支持按位或"),
            };
        }
        Some(left)
    }

    fn bit_xor(&mut self) -> Option<Cv> {
        let mut left = self.bit_and()?;
        while self.err.is_none() && self.cur == Tok::BitXor {
            self.eat(Tok::BitXor);
            let right = self.bit_and()?;
            left = match (to_int(&left), to_int(&right)) {
                (Some(a), Some(b)) => Cv::Int(a ^ b),
                _ => return Err2(&mut self.err, "文本不支持异或"),
            };
        }
        Some(left)
    }

    fn bit_and(&mut self) -> Option<Cv> {
        let mut left = self.cmp()?;
        while self.err.is_none() && self.cur == Tok::BitAnd {
            self.eat(Tok::BitAnd);
            let right = self.cmp()?;
            left = match (to_int(&left), to_int(&right)) {
                (Some(a), Some(b)) => Cv::Int(a & b),
                _ => return Err2(&mut self.err, "文本不支持按位与"),
            };
        }
        Some(left)
    }

    fn cmp(&mut self) -> Option<Cv> {
        let mut left = self.shift()?;
        loop {
            if self.err.is_some() {
                return None;
            }
            let op = self.cur.clone();
            if !matches!(
                op,
                Tok::Eq | Tok::Ne | Tok::Gt | Tok::Ge | Tok::Lt | Tok::Le | Tok::In | Tok::Match
            ) {
                break;
            }
            self.eat(op.clone());
            let right = self.shift()?;
            let ok = match compare_vals(&left, &right, &op) {
                Ok(v) => v,
                Err(e) => return Err2(&mut self.err, &e),
            };
            left = Cv::Int(if ok { BigInt::one() } else { BigInt::zero() });
        }
        Some(left)
    }
}

#[allow(non_snake_case)]
fn Err2(err: &mut Option<String>, msg: &str) -> Option<Cv> {
    if err.is_none() {
        *err = Some(msg.to_string());
    }
    None
}

fn as_f64(v: &Cv) -> f64 {
    match v {
        Cv::Float(f) => *f,
        Cv::Int(n) => big_to_f64(n),
        Cv::Null => 0.0,
        Cv::Str(_) => 0.0,
    }
}

fn big_to_f64(n: &BigInt) -> f64 {
    n.to_f64().unwrap_or(0.0)
}

fn to_int(v: &Cv) -> Option<BigInt> {
    match v {
        Cv::Int(n) => Some(n.clone()),
        Cv::Float(f) => Some(f64_round(*f)),
        Cv::Null => None,
        Cv::Str(_) => None,
    }
}

/// 四舍五入到整数。
fn f64_round(f: f64) -> BigInt {
    let r = if f >= 0.0 { f + 0.5 } else { f - 0.5 };
    BigInt::from(r.trunc() as i64)
}

/// 逻辑真值（对齐 PHP）：`Null`、`0`、`0.0`、空文本、文本 `"0"` 为假，其余为真。
/// 文本不 trim，也不把 `"false"` / `"否"` / `"假"` 当假——那是布尔文本，判断它请用 `==` 比较。
fn truthy(v: &Cv) -> bool {
    match v {
        Cv::Null => false,
        Cv::Int(n) => !n.is_zero(),
        Cv::Float(f) => *f != 0.0 && !f.is_nan(),
        Cv::Str(s) => !(s.is_empty() || s == "0"),
    }
}

/// 逻辑运算结果统一为 1 / 0。
fn bool_int(b: bool) -> BigInt {
    if b {
        BigInt::one()
    } else {
        BigInt::zero()
    }
}

fn cv_text(v: &Cv) -> String {
    match v {
        Cv::Null => String::new(),
        Cv::Int(n) => n.to_string(),
        Cv::Float(f) => fmt_float(*f),
        Cv::Str(s) => s.clone(),
    }
}

/// 比较两个值；混合类型（数字与文本）返回类型错误。
fn compare_vals(l: &Cv, r: &Cv, op: &Tok) -> Result<bool, String> {
    if matches!(l, Cv::Null) || matches!(r, Cv::Null) {
        return match op {
            Tok::Eq => Ok(matches!(l, Cv::Null) && matches!(r, Cv::Null)),
            Tok::Ne => Ok(!(matches!(l, Cv::Null) && matches!(r, Cv::Null))),
            _ => Err("空值不能比较大小".to_string()),
        };
    }
    let l_num = matches!(l, Cv::Int(_) | Cv::Float(_));
    let r_num = matches!(r, Cv::Int(_) | Cv::Float(_));
    match op {
        Tok::Eq | Tok::Ne => {
            let eq = if l_num && r_num {
                match (l, r) {
                    (Cv::Int(a), Cv::Int(b)) => a == b,
                    _ => as_f64(l) == as_f64(r),
                }
            } else if let (Cv::Str(a), Cv::Str(b)) = (l, r) {
                crate::runtime::core::value::convert::json_structures_equal(a, b).unwrap_or_else(|| a == b)
            } else {
                return Err("类型不匹配".to_string());
            };
            Ok(if *op == Tok::Eq { eq } else { !eq })
        }
        Tok::Gt | Tok::Ge | Tok::Lt | Tok::Le => {
            let ord = if l_num && r_num {
                let a = as_f64(l);
                let b = as_f64(r);
                a.partial_cmp(&b)
            } else if let (Cv::Str(a), Cv::Str(b)) = (l, r) {
                Some(a.cmp(b))
            } else {
                return Err("类型不匹配".to_string());
            };
            let ord = ord.ok_or_else(|| "无法比较".to_string())?;
            Ok(match op {
                Tok::Gt => ord.is_gt(),
                Tok::Ge => ord.is_ge(),
                Tok::Lt => ord.is_lt(),
                Tok::Le => ord.is_le(),
                _ => false,
            })
        }
        Tok::In => Ok(cv_text(r).contains(&cv_text(l))),
        Tok::Match => {
            let pattern = cv_text(r);
            // 模式与输入都走统一上限；避免超长模式编译或超大文本扫描拖垮进程。
            let text = cv_text(l);
            crate::base::regex_util::check_pattern(&pattern)?;
            crate::base::regex_util::check_text(&text)?;
            let re =
                crate::base::regex_util::compile(&pattern).map_err(|_| "正则表达式无效".to_string())?;
            Ok(re.is_match(&text))
        }
        _ => Err("未知比较运算符".to_string()),
    }
}

/// 欧几里得除法（余数恒为非负且小于 |除数|）。
fn euclid_div(a: &BigInt, b: &BigInt) -> BigInt {
    if b.is_zero() {
        return BigInt::zero();
    }
    let mut q = a / b;
    let r = a % b;
    if r.is_negative() {
        if b.is_negative() {
            q += BigInt::one();
        } else {
            q -= BigInt::one();
        }
    }
    q
}

/// 求值一个算术表达式。
pub fn count(text: &str) -> Result<Value, String> {
    let mut p = Parser::new(Lexer::new(text));
    let res = p.logic();
    if let Some(e) = p.err {
        return Err(e);
    }
    if p.cur != Tok::Eof {
        return Err("多余字符".to_string());
    }
    match res {
        Some(Cv::Null) => Ok(Value::Null),
        Some(Cv::Int(n)) => Ok(Value::Str(n.to_string())),
        Some(Cv::Float(f)) => Ok(Value::Str(fmt_float(f))),
        Some(Cv::Str(s)) => Ok(Value::Str(s)),
        None => Err("Factor 错误".to_string()),
    }
}

/// 是否只由数值、运算符、`%变量%`、`[...]` 分组或双引号字符串组成。
/// 用于避免把 JSON 数组 [{"k":"v"}] 之类误当表达式；判定与 [count] 的语法保持一致。
pub(crate) fn is_string_or_arith_expr(raw: &str) -> bool {
    // `%x%?:任意文本` 的 elvis 形态一律交给求值器：右侧允许写裸文本（如 `?:默认值`），
    // 由 elvis_literal_expr 在解析失败时把两边还原成字面量。
    if let Some(at) = find_top_level(raw, b"?:") {
        let left = raw[..at].trim();
        if let Some(name) = left.strip_prefix('%').and_then(|s| s.strip_suffix('%')) {
            if !name.is_empty() && !name.contains('%') {
                return true;
            }
        }
    }
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut has_op = false;
    let mut has_str = false;
    let mut has_ternary = false;
    while i < bytes.len() {
        let c = bytes[i];
        // 双引号字符串：内部内容不参与判定（跳过转义）。
        if c == b'"' {
            has_str = true;
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        // `%` 有两种含义：成对的 `%变量%` 是插值，其余按取模运算符。
        if c == b'%' {
            if let Some(end) = interpolation_end(raw, i) {
                i = end + 1;
            } else {
                has_op = true;
                i += 1;
            }
            continue;
        }
        if c.is_ascii_digit() || c == b'.' || c.is_ascii_whitespace() || c == b'[' || c == b']' {
            i += 1;
            continue;
        }
        if c == b'?' {
            has_op = true;
            has_ternary = true;
            i += 1;
            continue;
        }
        if c == b':' {
            // 冒号只在三目表达式中有意义，避免把 12:30 这类文本当成表达式。
            if !has_ternary {
                return false;
            }
            has_op = true;
            i += 1;
            continue;
        }
        if b"+*/^-<>=!&|~".contains(&c) {
            has_op = true;
            i += 1;
            continue;
        }
        // 中文关键字：空 / 异或 / 按位取反。
        let rest = &raw[i..];
        let mut kw_len = 0usize;
        for kw in ["按位取反", "异或", "空"] {
            if rest.starts_with(kw) {
                kw_len = kw.len();
                break;
            }
        }
        if kw_len > 0 {
            has_op = true;
            i += kw_len;
            continue;
        }
        // `in` 运算符：前后必须是词边界。
        if c == b'i' && bytes.get(i + 1) == Some(&b'n') {
            let after = bytes.get(i + 2).copied().unwrap_or(0);
            if !after.is_ascii_alphabetic() && after != b'_' {
                has_op = true;
                i += 2;
                continue;
            }
        }
        return false;
    }
    has_op || has_str
}

/// `%` 之后到下一个 `%` 的内容像变量名时返回闭合 `%` 的下标（插值）；否则按取模处理。
fn interpolation_end(raw: &str, start: usize) -> Option<usize> {
    let rest = &raw[start + 1..];
    let end = rest.find('%')? + start + 1;
    let name = &raw[start + 1..end];
    if name.is_empty() || name.contains('%') || name.chars().any(char::is_whitespace) {
        return None;
    }
    // 纯数字（含小数点）按取模处理，例如 `5%2%`。
    if name.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some(end)
}

/// RunCountText：把文本中的 [算术] 就地求值。
pub fn run_count_text(
    dv: &DicVal,
    content: &Value,
    reporter: Option<&dyn Fn(&str, &str)>,
) -> Value {
    let text = match content {
        Value::Str(s) => s.clone(),
        _ => return content.clone(),
    };
    if text.is_empty() {
        return content.clone();
    }
    if !text.contains('[') {
        return Value::Str(text);
    }
    let result = replace_bracket_content(&text, &|val: &str| -> String {
        // `%x%?:值` 走宽松 elvis：左操作数一律按变量的文本值处理（`"0.0"` 不会被当数字 0），
        // 右侧允许裸文本。其余形态走常规表达式求值。
        let parsed = match elvis_literal_expr(dv, val) {
            Some(expr) => count(&expr),
            None => {
                let raw = dic_text(dv, val);
                if is_string_or_arith_expr(&raw) {
                    count(&raw)
                } else {
                    Err("非法字符".to_string())
                }
            }
        };
        match parsed {
            Ok(v) => any_to_string(&v),
            Err(e) => {
                if e == "非法字符" || e == "Factor 错误" {
                    return format!("[{}]", val);
                }
                if let Some(rep) = reporter {
                    rep(&e, val);
                    return String::new();
                }
                format!("[{}]", val)
            }
        }
    });
    Value::Str(result)
}

/// 方括号里的变量插值：非文本结果（Null 等）按空文本处理。
fn dic_text(dv: &DicVal, text: &str) -> String {
    match crate::runtime::render::template::dic_val_text(dv, &Value::Str(text.to_string())) {
        Value::Str(s) => s,
        _ => String::new(),
    }
}

/// 在顶层（双引号外、方括号外）找一段字节串。
fn find_top_level(s: &str, needle: &[u8]) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_str {
            match c {
                b'\\' => i += 2,
                b'"' => {
                    in_str = false;
                    i += 1;
                }
                _ => i += 1,
            }
            continue;
        }
        if depth == 0 && b[i..].starts_with(needle) {
            return Some(i);
        }
        match c {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// 包成表达式里的字符串字面量（转义 `\` 与 `"`）。
fn quote_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// 能当表达式操作数就原样返回，否则包成字符串字面量。
fn as_operand(text: &str) -> String {
    let t = text.trim();
    if !t.is_empty() && is_string_or_arith_expr(t) && count(t).is_ok() {
        t.to_string()
    } else {
        quote_literal(t)
    }
}

/// `[...]` 里 `%x%?:值` 的宽松形态：左边是单个变量、右边允许写裸文本。
/// 只在常规解析失败时兜底，返回一个把两边还原成字面量后的表达式。
fn elvis_literal_expr(dv: &DicVal, val: &str) -> Option<String> {
    let t = val.trim();
    let at = find_top_level(t, b"?:")?;
    let left = t[..at].trim();
    let inner = left.strip_prefix('%')?.strip_suffix('%')?;
    if inner.is_empty() || inner.contains('%') {
        return None;
    }
    let rest = dic_text(dv, t[at + 2..].trim());
    if rest.trim().is_empty() {
        return None;
    }
    // 右边可能是三目（`"是":"否"`），按顶层冒号切开分别还原。
    let right = match find_top_level(&rest, b":") {
        Some(c) => format!("{}:{}", as_operand(&rest[..c]), as_operand(&rest[c + 1..])),
        None => as_operand(&rest),
    };
    Some(format!("{}?:{}", quote_literal(&dic_text(dv, left)), right))
}

/// 找到与 open 处 `[` 配对的 `]`，跳过字符串字面量里的括号。
fn find_matching_bracket(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (off, c) in s[open..].char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + off);
                }
            }
            _ => {}
        }
    }
    None
}

/// 只处理最外层 `[...]`，嵌套方括号与字符串里的内容原样保留。
fn replace_bracket_content(s: &str, process: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] == b'[' {
            let end = match find_matching_bracket(s, i) {
                Some(end) => Some(end),
                // 字符串未闭合时仍交给求值器报错，而不是静默原样输出。
                None => s[i + 1..].find(']').map(|rel| i + 1 + rel),
            };
            if let Some(end) = end {
                out.push_str(&process(&s[i + 1..end]));
                i = end + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 把 str_start...str_end 之间的内容交给 process 处理并替换。
pub fn replace_processed_content(
    s: &str,
    start_marker: &str,
    end_marker: &str,
    process: &dyn Fn(&str) -> String,
) -> String {
    if !s.contains(start_marker) {
        return s.to_string();
    }
    let mut result = String::new();
    let mut start = 0usize;
    loop {
        let open = match s[start..].find(start_marker) {
            Some(i) => start + i,
            None => break,
        };
        let close = match s[open + start_marker.len()..].find(end_marker) {
            Some(i) => open + start_marker.len() + i,
            None => break,
        };
        result.push_str(&s[start..open]);
        let content = &s[open + start_marker.len()..close];
        result.push_str(&process(content));
        start = close + end_marker.len();
    }
    result.push_str(&s[start..]);
    result
}

/// 解析一个操作数：优先按整数（任意精度，保精确）解析，否则按十进制/科学计数浮点。
fn calc_parse(s: &str) -> Option<Cv> {
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<BigInt>() {
        return Some(Cv::Int(n));
    }
    match s.parse::<f64>() {
        Ok(f) if f.is_finite() => Some(Cv::Float(f)),
        _ => None,
    }
}

fn calc_f64(v: &Cv) -> f64 {
    match v {
        Cv::Int(n) => big_to_f64(n),
        Cv::Float(f) => *f,
        Cv::Null => 0.0,
        Cv::Str(_) => 0.0,
    }
}

/// 取整数部分（向零截断）。
fn calc_int(v: &Cv) -> BigInt {
    match v {
        Cv::Int(n) => n.clone(),
        Cv::Null => BigInt::zero(),
        Cv::Str(_) => BigInt::zero(),
        Cv::Float(f) => {
            let t = f.trunc();
            if t >= -9_007_199_254_740_992.0 && t <= 9_007_199_254_740_992.0 {
                BigInt::from(t as i64)
            } else {
                format!("{:.0}", t)
                    .parse::<BigInt>()
                    .unwrap_or_else(|_| BigInt::zero())
            }
        }
    }
}

/// 欧几里得取余（结果与除数同号）。
fn euclid_mod(a: &BigInt, b: &BigInt) -> BigInt {
    if b.is_zero() {
        return BigInt::zero();
    }
    let mut r = a % b;
    if !r.is_zero() && (r.is_negative() != b.is_negative()) {
        r += b;
    }
    r
}

/// 位移位数：取绝对值并对超大位数设上限防 OOM。
fn calc_shift(v: &Cv) -> usize {
    let n = calc_int(v);
    let n = if n.is_negative() { -n } else { n };
    n.to_u64().unwrap_or(u64::MAX).min(1 << 20) as usize
}

/// 参数是否只由数字、小数点、运算符与 `[...]` 分组组成（可交给统一表达式求值器）。
fn symbolic_calc_arg(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    // 中文位运算符也交给统一求值器，保持与 `[...]` 一致。
    if s == "异或" || s == "按位取反" {
        return true;
    }
    let mut has_value = false;
    let mut has_op = false;
    for c in s.chars() {
        match c {
            '0'..='9' | '.' => has_value = true,
            '+' | '-' | '*' | '/' | '^' | '%' | '<' | '>' | '=' | '!' | '&' | '|' | '~' | '['
            | ']' => has_op = true,
            _ => return false,
        }
    }
    has_value || has_op
}

/// $计算：符号表达式走统一求值器（有优先级与括号），中文运算符保持旧语义。
pub fn do_count(d: &crate::runtime::core::inputs::DicInputs) -> Value {
    let l = d.inputs.len() as i64;
    if l < 1 {
        return Value::Str(String::new());
    }
    // 只有单个实参时整段按表达式求值（`$计算 5+2$`），与 `[5+2]` 一致。
    let parts: Vec<String> = (1..=l).map(|i| d.inputs.string(i as usize)).collect();
    if parts.iter().all(|p| symbolic_calc_arg(p)) {
        let expr = parts.join(" ");
        return match count(&expr) {
            Ok(v) => v,
            Err(e) => Value::Str(e),
        };
    }
    do_count_seq(d)
}

/// `计算` 的参数序列求值（无优先级）：含中文运算符或非符号实参时使用。
pub fn do_count_seq(d: &crate::runtime::core::inputs::DicInputs) -> Value {
    let l = d.inputs.len() as i64;
    if l < 1 {
        return Value::Str(String::new());
    }
    let arg = |i: i64| -> String {
        if i < 1 {
            String::new()
        } else {
            d.inputs.string(i as usize)
        }
    };
    let err = || Value::Str("Error".to_string());

    let mut i = 2i64;
    let mut result = if arg(1) == "按位取反" {
        let Some(v) = calc_parse(&arg(2)) else {
            return err();
        };
        i = 3;
        Cv::Int(!calc_int(&v))
    } else {
        match calc_parse(&arg(1)) {
            Some(v) => v,
            None => return err(),
        }
    };
    while i <= l {
        let op = arg(i);

        if op == "根号" || op == "sqrt" {
            let f = calc_f64(&result);
            if f < 0.0 {
                return err();
            }
            result = Cv::Float(f.sqrt());
            i += 1;
            continue;
        }
        if op == "四舍五入" {
            i += 1;
            let digits = if i <= l {
                match calc_parse(&arg(i)) {
                    Some(v) => calc_f64(&v),
                    None => return err(),
                }
            } else {
                0.0
            };
            let factor = 10f64.powf(digits.trunc());
            let scaled = calc_f64(&result) * factor;
            let rounded = (scaled + 0.5).trunc();
            result = Cv::Float(rounded / factor);
            i += 1;
            continue;
        }

        i += 1;
        if i > l {
            return err();
        }
        let operand = match calc_parse(&arg(i)) {
            Some(v) => v,
            None => return err(),
        };

        result = match op.as_str() {
            "加" | "+" => match (&result, &operand) {
                (Cv::Int(x), Cv::Int(y)) => Cv::Int(x + y),
                _ => Cv::Float(calc_f64(&result) + calc_f64(&operand)),
            },
            "减" | "-" => match (&result, &operand) {
                (Cv::Int(x), Cv::Int(y)) => Cv::Int(x - y),
                _ => Cv::Float(calc_f64(&result) - calc_f64(&operand)),
            },
            "乘" | "*" => match (&result, &operand) {
                (Cv::Int(x), Cv::Int(y)) => Cv::Int(x * y),
                _ => Cv::Float(calc_f64(&result) * calc_f64(&operand)),
            },
            "除" | "/" => {
                let f = calc_f64(&operand);
                if f == 0.0 {
                    return Value::Str("0".to_string());
                }
                Cv::Float(calc_f64(&result) / f)
            }
            "^" | "幂" | "次方" => {
                let e = (calc_f64(&operand) + 0.5).trunc();
                let neg = e < 0.0;
                let n = e.abs();
                if !n.is_finite() || n > u32::MAX as f64 {
                    return err();
                }
                let mut p = 1f64;
                let mut base = calc_f64(&result);
                let mut k = n as u64;
                while k > 0 {
                    if k & 1 == 1 {
                        p *= base;
                    }
                    base *= base;
                    k >>= 1;
                }
                if neg {
                    if p == 0.0 {
                        return err();
                    }
                    p = 1.0 / p;
                }
                Cv::Float(p)
            }
            "整除" => Cv::Int(euclid_div(&calc_int(&result), &calc_int(&operand))),
            "除余" | "%" => Cv::Int(euclid_mod(&calc_int(&result), &calc_int(&operand))),
            "按位或" | "|" => Cv::Int(calc_int(&result) | calc_int(&operand)),
            "按位与" | "&" => Cv::Int(calc_int(&result) & calc_int(&operand)),
            "异或" | "按位异或" => Cv::Int(calc_int(&result) ^ calc_int(&operand)),
            "右移" | ">>" => Cv::Int(calc_int(&result) >> calc_shift(&operand)),
            "左移" | "<<" => Cv::Int(calc_int(&result) << calc_shift(&operand)),
            _ => return Value::Str("未知算法".to_string()),
        };
        i += 1;
    }

    Value::Str(match result {
        Cv::Null => String::new(),
        Cv::Int(n) => n.to_string(),
        Cv::Float(f) => fmt_float(f),
        Cv::Str(s) => s,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{count, do_count};
    use crate::runtime::core::inputs::{Args, DicInputs};
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::{DicVal, Value};

    /// 直接以参数序列调用 do_count（首元素固定为函数名「计算」）。
    fn calc(args: &[&str]) -> String {
        let mut list = vec![Value::Str("计算".to_string())];
        list.extend(args.iter().map(|a| Value::Str((*a).to_string())));
        let d = DicInputs::new(
            Arc::new(BuildValue::default()),
            DicVal::default(),
            Args { list },
            SingleValue::arc(),
        );
        match do_count(&d) {
            Value::Str(s) => s,
            other => crate::runtime::core::value::convert::any_to_string(&other),
        }
    }

    #[test]
    fn calc_basic_arithmetic() {
        assert_eq!(calc(&["1", "加", "1"]), "2");
        assert_eq!(calc(&["1", "减", "1"]), "0");
        assert_eq!(calc(&["1", "乘", "1"]), "1");
        assert_eq!(calc(&["1", "除", "1"]), "1");
        assert_eq!(calc(&["10", "除", "4"]), "2.5");
        assert_eq!(calc(&["1", "+", "2", "+", "3"]), "6");
        // 符号表达式走统一求值器：先乘后加。
        assert_eq!(calc(&["1", "+", "2", "*", "3"]), "7");
        assert_eq!(calc(&["1", "+", "[", "2", "*", "3", "]"]), "7");
        // 中文运算符仍按参数序列从左到右。
        assert_eq!(calc(&["10", "除", "2", "加", "3", "乘", "4"]), "32");
        assert_eq!(calc(&["1.5", "加", "1.5"]), "3");
        assert_eq!(calc(&["2.5", "乘", "2"]), "5");
        assert_eq!(calc(&["-5", "加", "3"]), "-2");
        assert_eq!(calc(&["1e3", "加", "1"]), "1001");
        assert_eq!(
            calc(&["99999999999999999999", "加", "1"]),
            "100000000000000000000"
        );
        assert!(calc(&["0.1", "加", "0.2"]).starts_with("0.3"));
    }

    #[test]
    fn calc_int_division_and_mod() {
        assert_eq!(calc(&["5", "整除", "2"]), "2");
        assert_eq!(calc(&["7", "整除", "2"]), "3");
        assert_eq!(calc(&["-7", "整除", "2"]), "-4");
        assert_eq!(calc(&["7", "整除", "-2"]), "-3");
        assert_eq!(calc(&["-7", "整除", "-2"]), "4");
        assert_eq!(calc(&["1", "除余", "1"]), "0");
        assert_eq!(calc(&["7", "除余", "3"]), "1");
        assert_eq!(calc(&["7", "%", "3"]), "1");
        assert_eq!(calc(&["-7", "除余", "2"]), "1");
        assert_eq!(calc(&["7", "除余", "-2"]), "-1");
    }

    #[test]
    fn calc_bitwise_and_shift() {
        assert_eq!(calc(&["6", "按位与", "3"]), "2");
        assert_eq!(calc(&["6", "&", "3"]), "2");
        assert_eq!(calc(&["6", "按位或", "3"]), "7");
        assert_eq!(calc(&["6", "|", "3"]), "7");
        assert_eq!(calc(&["1", "左移", "3"]), "8");
        assert_eq!(calc(&["1", "<<", "3"]), "8");
        assert_eq!(calc(&["1", "左移", "0"]), "1");
        // 统一求值器对超大位移在估算阶段拒绝，避免 BigInt 巨型分配。
        assert!(calc(&["1", "<<", "4294967295"]).contains("位移结果过大"));
        assert_eq!(calc(&["0", "<<", "4294967295"]), "0");
        assert_eq!(calc(&["16", "右移", "2"]), "4");
        assert_eq!(calc(&["16", ">>", "2"]), "4");
    }

    #[test]
    fn calc_logic_short_circuit() {
        let rendered = |s: &str| -> String {
            count(s)
                .map(|v| crate::runtime::core::value::convert::any_to_string(&v))
                .unwrap_or_else(|e| format!("错误:{}", e))
        };
        // && 左侧为假：右侧的按位运算错误不应触发
        assert_eq!(rendered("0&&\"abc\"&1"), "0");
        assert_eq!(rendered("0&&[\"abc\"&1]"), "0");
        // 左侧为真：右侧照常求值
        assert_eq!(rendered("1&&1"), "1");
        assert!(count("1&&\"abc\"&1").is_err());
        // || 左侧为真：右侧跳过
        assert_eq!(rendered("1||\"abc\"&1"), "1");
        assert!(count("0||\"abc\"&1").is_err());
        // 单个 & / | 是按位运算，两侧都算，不短路
        assert!(count("0&\"abc\"&1").is_err());
        assert!(count("1|\"abc\"|1").is_err());
    }

    #[test]
    fn calc_power() {
        assert_eq!(calc(&["2", "幂", "3"]), "8");
        assert_eq!(calc(&["2", "^", "3"]), "8");
        assert_eq!(calc(&["3", "次方", "2"]), "9");
        assert_eq!(calc(&["2", "幂", "0"]), "1");
        assert_eq!(calc(&["2", "幂", "2.6"]), "8");
        assert_eq!(calc(&["2", "幂", "-2"]), "0.5");
        assert_eq!(calc(&["0", "幂", "-2"]), "Error");
        // 统一求值器对超大指数在估算阶段拒绝；0/±1 的任意次幂仍然放行。
        assert!(calc(&["2", "^", "4294967295"]).contains("幂运算结果过大"));
        assert_eq!(calc(&["1", "^", "4294967295"]), "1");
        assert_eq!(calc(&["-1", "^", "4294967295"]), "-1");
    }

    #[test]
    fn calc_unary_root_and_round() {
        assert_eq!(calc(&["4", "根号"]), "2");
        assert_eq!(calc(&["9", "sqrt"]), "3");
        assert_eq!(calc(&["2.25", "根号"]), "1.5");
        assert_eq!(calc(&["-4", "根号"]), "Error");
        assert_eq!(calc(&["2.6", "四舍五入"]), "3");
        assert_eq!(calc(&["1.234", "四舍五入", "2"]), "1.23");
        assert_eq!(calc(&["-1.234", "四舍五入", "2"]), "-1.22");
    }

    #[test]
    fn calc_comparison_and_bit_ops() {
        assert_eq!(calc(&["1", "+", "2", "*", "3", "==", "7"]), "1");
        assert_eq!(calc(&["2", ">", "1", "&", "3", "<", "2"]), "0");
        assert_eq!(calc(&["7", "%", "3"]), "1");
        assert_eq!(calc(&["6", "&", "3"]), "2");
        assert_eq!(calc(&["6", "|", "3"]), "7");
    }

    /// 逻辑判断参与 `[...]` / `$计算$` 求值，结果为 1 / 0。
    #[test]
    fn calc_supports_logical_operators() {
        assert_eq!(calc(&["1", "==", "1", "&&", "2", ">", "1"]), "1");
        assert_eq!(calc(&["1", "==", "2", "||", "0"]), "0");
        assert_eq!(calc(&["1", "==", "2", "||", "2", ">", "1"]), "1");
        assert_eq!(calc(&["!", "0"]), "1");
        assert_eq!(calc(&["!", "5"]), "0");
        assert_eq!(calc(&["!", "0", "&&", "!", "0"]), "1");
        // `!` 与条件一致，作用在比较结果上。
        assert_eq!(calc(&["!", "1", "==", "2"]), "1");
        // 位运算不受影响。
        assert_eq!(calc(&["6", "&", "3"]), "2");
        assert_eq!(calc(&["6", "|", "3"]), "7");
    }

    /// 嵌套 `[]` 分组：由内向外求值；`()` 不再是语法。
    #[test]
    fn calc_nested_brackets_group_and_parens_are_plain_text() {
        let render = |s: &str| crate::runtime::core::value::convert::any_to_string(&count(s).unwrap());
        assert_eq!(render("[1+2]*3"), "9");
        assert_eq!(render("2*[1+[3-1]]"), "6");
        assert_eq!(render("[1<2]?10:20"), "10");
        assert_eq!(render("[[1+2]*3]==9"), "1");
        assert_eq!(count("(1+2)*3").unwrap_err(), "非法字符");
    }

    #[test]
    fn calc_string_comparison_and_match() {
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("\"abc\" == \"abc\"").unwrap()),
            "1"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("\"abc\" != \"abd\"").unwrap()),
            "1"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("\"b\" in \"abc\"").unwrap()),
            "1"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("\"abc\" ~= \"^a\"").unwrap()),
            "1"
        );
        assert!(count("\"abc\" ~= \"^(\"").is_err());
        assert!(count("1 == \"1\"").is_err());
    }

    #[test]
    fn regex_pattern_is_size_bounded() {
        let pattern = "a".repeat(crate::base::regex_util::MAX_PATTERN_BYTES + 1);
        let err = count(&format!("\"a\" ~= \"{}\"", pattern)).unwrap_err();
        assert!(err.contains("正则表达式过长"), "错误={err}");
    }

    #[test]
    fn null_literal_and_comparison() {
        assert!(matches!(count("空").unwrap(), Value::Null));
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count(" 空 == 空 ").unwrap()),
            "1"
        );
        assert_eq!(crate::runtime::core::value::convert::any_to_string(&count(" 1 + 1 ").unwrap()), "2");
        assert_eq!(crate::runtime::core::value::convert::any_to_string(&count("空 == 空").unwrap()), "1");
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("空 == \"\"").unwrap()),
            "0"
        );
        assert_eq!(
            crate::runtime::core::value::convert::any_to_string(&count("空 != \"\"").unwrap()),
            "1"
        );
        assert!(count("1.5 + 空")
            .unwrap_err()
            .contains("空值不能参与算术运算"));
        assert!(count("空 + 1")
            .unwrap_err()
            .contains("空值不能参与算术运算"));
        assert!(!super::is_string_or_arith_expr("12:30"));
        assert!(super::is_string_or_arith_expr("%a% ?: \"x\" : \"y\""));
    }

    #[test]
    fn calc_error_branches() {
        assert_eq!(calc(&["1", "除", "0"]), "0");
        assert_eq!(calc(&["1", "除", "0", "加", "1"]), "0");
        assert_eq!(calc(&["1", "未知", "2"]), "未知算法");
        assert_eq!(calc(&["abc", "加", "1"]), "Error");
        assert_eq!(calc(&["1", "加"]), "Error");
        assert_eq!(calc(&["1", "加", "abc"]), "Error");
        assert_eq!(calc(&[]), "");
        // 单个实参整段按表达式求值。
        assert_eq!(calc(&["1"]), "1");
    }
}
