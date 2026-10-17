//! `[算术]` 表达式求值。
//!
//! 整数使用任意精度 `BigInt`；浮点使用 `f64`。

use num_bigint::BigInt;
use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::util::{any_to_string, fmt_float};
use crate::value::{DicVal, Value};

#[derive(Clone, Debug)]
enum Cv {
    Int(BigInt),
    Float(f64),
}

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Int(BigInt),
    Float(f64),
    Plus,
    Minus,
    Mul,
    Div,
    Pow,
    Shl,
    Shr,
    LParen,
    RParen,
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
            let c = self.cur();
            self.advance();
            return match c {
                b'+' => Ok(Tok::Plus),
                b'-' => Ok(Tok::Minus),
                b'*' => Ok(Tok::Mul),
                b'/' => Ok(Tok::Div),
                b'^' => Ok(Tok::Pow),
                b'<' => {
                    if self.cur() == b'<' {
                        self.advance();
                        Ok(Tok::Shl)
                    } else {
                        Err("非法 <".to_string())
                    }
                }
                b'>' => {
                    if self.cur() == b'>' {
                        self.advance();
                        Ok(Tok::Shr)
                    } else {
                        Err("非法 >".to_string())
                    }
                }
                b'(' => Ok(Tok::LParen),
                b')' => Ok(Tok::RParen),
                _ => Err("非法字符".to_string()),
            };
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
        // 只比较记号类别，不比较字面量。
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
            });
        }
        let t = self.cur.clone();
        match t {
            Tok::Int(n) => {
                self.eat(Tok::Int(BigInt::zero()));
                Some(Cv::Int(n))
            }
            Tok::Float(f) => {
                self.eat(Tok::Float(0.0));
                Some(Cv::Float(f))
            }
            Tok::LParen => {
                self.eat(Tok::LParen);
                let r = self.expr()?;
                self.eat(Tok::RParen);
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
            let l = to_int(&left)?;
            let r = to_int(&right)?;
            if r.is_negative() {
                self.err = Some("幂指数不能为负数".to_string());
                return None;
            }
            let e = r.to_u32()?;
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
            if op != Tok::Mul && op != Tok::Div {
                break;
            }
            self.eat(op.clone());
            let rhs = self.power()?;
            result = match (&result, op) {
                (Cv::Int(l), Tok::Mul) => match &rhs {
                    Cv::Int(r) => Cv::Int(l * r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) * r),
                },
                (Cv::Int(l), Tok::Div) => match &rhs {
                    Cv::Int(r) => Cv::Int(euclid_div(l, r)),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) / r),
                },
                (Cv::Float(l), Tok::Mul) => Cv::Float(l * as_f64(&rhs)),
                (Cv::Float(l), Tok::Div) => Cv::Float(l / as_f64(&rhs)),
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
            result = match (&result, op) {
                (Cv::Int(l), Tok::Plus) => match &rhs {
                    Cv::Int(r) => Cv::Int(l + r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) + r),
                },
                (Cv::Int(l), Tok::Minus) => match &rhs {
                    Cv::Int(r) => Cv::Int(l - r),
                    Cv::Float(r) => Cv::Float(big_to_f64(l) - r),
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
                Cv::Int(l << n)
            } else {
                Cv::Int(l >> n)
            };
        }
        Some(result)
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
    }
}

fn big_to_f64(n: &BigInt) -> f64 {
    n.to_f64().unwrap_or(0.0)
}

fn to_int(v: &Cv) -> Option<BigInt> {
    match v {
        Cv::Int(n) => Some(n.clone()),
        Cv::Float(f) => Some(f64_round(*f)),
    }
}

/// 四舍五入到整数。
fn f64_round(f: f64) -> BigInt {
    let r = if f >= 0.0 { f + 0.5 } else { f - 0.5 };
    BigInt::from(r.trunc() as i64)
}

/// 欧几里得除法（余数恒为非负且小于 |除数|）。
fn euclid_div(a: &BigInt, b: &BigInt) -> BigInt {
    if b.is_zero() {
        return BigInt::zero();
    }
    // 先取截断商，再按需补 |b|。
    let mut q = a / b;
    let r = a % b;
    if r.is_negative() {
        // 截断余数落在 (-|b|, 0)；补一个 |b|：除数 > 0 时商减 1，除数 < 0 时商加 1。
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
    let res = p.shift();
    if let Some(e) = p.err {
        return Err(e);
    }
    match res {
        Some(Cv::Int(n)) => Ok(Value::Str(n.to_string())),
        Some(Cv::Float(f)) => Ok(Value::Str(fmt_float(f))),
        None => Err("Factor 错误".to_string()),
    }
}

/// `RunCountText`：把文本中的 `[算术]` 就地求值。
/// `reporter` 在算术出错且非「非法字符/Factor 错误」时被调用（`raw` 为方括号内原文）。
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
    let result = replace_processed_content(&text, "[", "]", &|val: &str| -> String {
        let raw_v = crate::template::dic_val_text(dv, &Value::Str(val.to_string()));
        let raw = match &raw_v {
            Value::Str(s) => s.clone(),
            _ => return format!("[{}]", val),
        };
        if !raw.contains(['+', '-', '*', '/', '^', '<', '>', '(', ')']) {
            return format!("[{}]", raw);
        }
        match count(&raw) {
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

/// 把 `str_start`...`str_end` 之间的内容交给 `process` 处理并替换。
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

// ===================== `$计算` =====================
//
// 注意：这与 `[...]`（上面的 `count`）是**两套不同**的实现：
// `[...]` 是按运算符优先级的表达式求值；`$计算` 是「初值 + 逐个『运算符 操作数』参数」的
// 顺序求值，且支持 `根号`/`四舍五入`/`整除`/`除余`/`按位或`/`按位与`/`左移`/`右移` 与中文运算符。
//
// 浮点部分用 `f64`：整数与十进制输入下的常见结果一致，
// 但无理数/循环小数（如 1/3、根号 2）输出的位数会更少。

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
    }
}

/// 取整数部分（向零截断）。
fn calc_int(v: &Cv) -> BigInt {
    match v {
        Cv::Int(n) => n.clone(),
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

/// `$计算`：按参数序列顺序求值（无优先级）。
/// 参数：`$计算 <初值> [运算符 操作数 ...]$`；`根号`/`sqrt` 与 `四舍五入 [位数]` 为一元。
/// 返回字符串：正常为结果，非法输入 `"Error"`、除零 `"0"`、未知运算符 `"未知算法"`。
pub fn do_count(d: &crate::inputs::DicInputs) -> Value {
    let l = d.inputs.len() as i64; // 实参个数（不含函数名）
    if l < 2 {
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

    let mut result = match calc_parse(&arg(1)) {
        Some(v) => v,
        None => return err(),
    };
    let mut i = 2i64;
    while i <= l {
        let op = arg(i);

        // 一元：根号 / sqrt
        if op == "根号" || op == "sqrt" {
            let f = calc_f64(&result);
            if f < 0.0 {
                return err();
            }
            result = Cv::Float(f.sqrt());
            i += 1;
            continue;
        }
        // 一元：四舍五入 [位数]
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

        // 二元：需要一个操作数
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
                // 指数 +0.5 后取整（截断），负数取倒数。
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
            "右移" | ">>" => Cv::Int(calc_int(&result) >> calc_shift(&operand)),
            "左移" | "<<" => Cv::Int(calc_int(&result) << calc_shift(&operand)),
            _ => return Value::Str("未知算法".to_string()),
        };
        i += 1;
    }

    Value::Str(match result {
        Cv::Int(n) => n.to_string(),
        Cv::Float(f) => fmt_float(f),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::do_count;
    use crate::inputs::{Args, DicInputs};
    use crate::model::{BuildValue, SingleValue};
    use crate::value::{DicVal, Value};

    /// 直接以参数序列调用 `do_count`（首元素固定为函数名「计算」）。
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
            other => crate::util::any_to_string(&other),
        }
    }

    #[test]
    fn calc_basic_arithmetic() {
        assert_eq!(calc(&["1", "加", "1"]), "2");
        assert_eq!(calc(&["1", "减", "1"]), "0");
        assert_eq!(calc(&["1", "乘", "1"]), "1");
        assert_eq!(calc(&["1", "除", "1"]), "1");
        // 除为真除法（big.Float.Quo）：10/4 = 2.5
        assert_eq!(calc(&["10", "除", "4"]), "2.5");
        // 符号写法等价
        assert_eq!(calc(&["1", "+", "2", "+", "3"]), "6");
        // 严格从左到右，无优先级：(1+2)*3 = 9
        assert_eq!(calc(&["1", "+", "2", "*", "3"]), "9");
        assert_eq!(calc(&["10", "除", "2", "加", "3", "乘", "4"]), "32");
        // 小数与负数
        assert_eq!(calc(&["1.5", "加", "1.5"]), "3");
        assert_eq!(calc(&["2.5", "乘", "2"]), "5");
        assert_eq!(calc(&["-5", "加", "3"]), "-2");
        // 科学计数
        assert_eq!(calc(&["1e3", "加", "1"]), "1001");
        // 整数字符串走 BigInt：任意精度不失真
        assert_eq!(
            calc(&["99999999999999999999", "加", "1"]),
            "100000000000000000000"
        );
        // 浮点用 f64，极小部分十进制不精确 —— 只锁前缀
        assert!(calc(&["0.1", "加", "0.2"]).starts_with("0.3"));
    }

    #[test]
    fn calc_int_division_and_mod() {
        // 整除（欧几里得）：商使余数落在 [0, |除数|)
        assert_eq!(calc(&["5", "整除", "2"]), "2");
        assert_eq!(calc(&["7", "整除", "2"]), "3");
        assert_eq!(calc(&["-7", "整除", "2"]), "-4");
        assert_eq!(calc(&["7", "整除", "-2"]), "-3");
        assert_eq!(calc(&["-7", "整除", "-2"]), "4");
        // 除余（结果与除数同号）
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
        assert_eq!(calc(&["16", "右移", "2"]), "4");
        assert_eq!(calc(&["16", ">>", "2"]), "4");
    }

    #[test]
    fn calc_power() {
        assert_eq!(calc(&["2", "幂", "3"]), "8");
        assert_eq!(calc(&["2", "^", "3"]), "8");
        assert_eq!(calc(&["3", "次方", "2"]), "9");
        assert_eq!(calc(&["2", "幂", "0"]), "1");
        // 指数先 +0.5 取整：2.6 → 3
        assert_eq!(calc(&["2", "幂", "2.6"]), "8");
        // 负指数取倒数
        assert_eq!(calc(&["2", "幂", "-2"]), "0.5");
        // 0 的负指数 → Error
        assert_eq!(calc(&["0", "幂", "-2"]), "Error");
    }

    #[test]
    fn calc_unary_root_and_round() {
        // 根号作用于「当前结果」（一元）
        assert_eq!(calc(&["4", "根号"]), "2");
        assert_eq!(calc(&["9", "sqrt"]), "3");
        assert_eq!(calc(&["2.25", "根号"]), "1.5");
        assert_eq!(calc(&["-4", "根号"]), "Error");
        // 四舍五入 [位数]（缺省 0）
        assert_eq!(calc(&["2.6", "四舍五入"]), "3");
        assert_eq!(calc(&["1.234", "四舍五入", "2"]), "1.23");
        // 负数按「一律 +0.5 再截断」处理（非对称）
        assert_eq!(calc(&["-1.234", "四舍五入", "2"]), "-1.22");
    }

    #[test]
    fn calc_error_branches() {
        assert_eq!(calc(&["1", "除", "0"]), "0"); // 除零 → 字符串 "0"，且立即返回
        assert_eq!(calc(&["1", "除", "0", "加", "1"]), "0");
        assert_eq!(calc(&["1", "未知", "2"]), "未知算法");
        assert_eq!(calc(&["abc", "加", "1"]), "Error"); // 非法操作数
        assert_eq!(calc(&["1", "加"]), "Error"); // 缺操作数
        assert_eq!(calc(&["1", "加", "abc"]), "Error"); // 非法操作数（右）
        assert_eq!(calc(&[]), ""); // 无参数
        assert_eq!(calc(&["1"]), ""); // 参数不足（<2）
    }
}
