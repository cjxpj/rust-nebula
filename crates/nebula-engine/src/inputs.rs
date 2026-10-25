//! 函数入参。

use std::sync::Arc;

use crate::model::{BuildValue, SingleValue};
use crate::value::{DicVal, Val, Value};

/// 参数列表：`list[0]` 为函数名，其余为参数。
#[derive(Clone, Debug, Default)]
pub struct Args {
    pub list: Vec<Value>,
}

impl Args {
    pub fn new() -> Args {
        Args { list: Vec::new() }
    }

    pub fn from_strings(items: Vec<String>) -> Args {
        Args {
            list: items.into_iter().map(Value::Str).collect(),
        }
    }

    /// 以空格连接全部参数（不先构造中间 `Vec<String>`）。
    pub fn joined(&self) -> String {
        let mut out = String::new();
        for (i, v) in self.list.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            match v {
                Value::Str(s) => out.push_str(s),
                other => out.push_str(&crate::util::any_to_string(other)),
            }
        }
        out
    }

    pub fn set_string(&mut self, items: Vec<String>) {
        self.list = items.into_iter().map(Value::Str).collect();
    }

    /// 参数个数（不含函数名）。
    pub fn len(&self) -> usize {
        self.list.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> Option<&Value> {
        self.list.get(i)
    }

    pub fn get_cloned(&self, i: usize) -> Value {
        self.list.get(i).cloned().unwrap_or(Value::Null)
    }

    pub fn string(&self, i: usize) -> String {
        match self.list.get(i) {
            Some(Value::Str(s)) => s.clone(),
            // 非字符串参数（JSON 结构 / 类实例 / 指针等）按文本视图取值，
            // 与旧的「参数求值成字符串」保持一致。
            Some(v) => crate::util::any_to_string(v),
            None => String::new(),
        }
    }

    pub fn string_default(&self, i: usize, def: &str) -> String {
        match self.list.get(i) {
            Some(Value::Str(s)) => s.clone(),
            Some(v) => crate::util::any_to_string(v),
            None => def.to_string(),
        }
    }

    pub fn string_ok(&self, i: usize) -> Option<String> {
        match self.list.get(i) {
            Some(Value::Str(s)) => Some(s.clone()),
            _ => None,
        }
    }

    pub fn int(&self, i: usize) -> i64 {
        match self.list.get(i) {
            Some(Value::Int(n)) => *n,
            Some(Value::Float(f)) => *f as i64,
            Some(Value::Str(s)) => s.parse::<i64>().unwrap_or(0),
            _ => 0,
        }
    }

    pub fn float(&self, i: usize) -> f64 {
        match self.list.get(i) {
            Some(Value::Float(f)) => *f,
            Some(Value::Int(n)) => *n as f64,
            Some(Value::Str(s)) => s.parse::<f64>().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    pub fn bool(&self, i: usize) -> bool {
        match self.list.get(i) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Str(s)) => s == "true" || s == "1",
            _ => false,
        }
    }

    /// 全部参数转为字符串（非字符串给空串）。
    pub fn string_list(&self) -> Vec<String> {
        self.list
            .iter()
            .map(|v| match v {
                Value::Str(s) => s.clone(),
                _ => String::new(),
            })
            .collect()
    }

    /// 从第 i 个开始的字符串列表。
    pub fn string_after_list(&self, i: usize) -> Vec<String> {
        if i >= self.list.len() {
            return Vec::new();
        }
        self.list[i..]
            .iter()
            .map(|v| match v {
                Value::Str(s) => s.clone(),
                _ => String::new(),
            })
            .collect()
    }

    /// 从第 i 个开始的字符串以空格连接。
    pub fn string_after(&self, i: usize) -> String {
        self.string_after_list(i).join(" ")
    }

    /// 参数长度是否满足任意规则。
    pub fn len_ok(&self, rules: &[&str]) -> bool {
        let l = self.len();
        rules.iter().any(|r| match_len_rule(l, r))
    }
}

/// 解析字符串参数规则为 `(最多参数个数, 是否无上限)`。
///
/// 规则为**单个数字**（最多参数个数）；`N..` 表示无上限（其数字为最小个数，仅作展示）。
/// 用于把外部传入的规则字符串（内置函数注册、扩展清单、云函数 WS 协议等）转成数字；
/// Rust 内部注册接口一律直接传数字 + 开关。
/// 空串或无法解析 → `(0, false)`（不允许任何参数）。
pub fn parse_rule(rule: &str) -> (u32, bool) {
    let rule = rule.trim();
    if let Some(bound) = rule.strip_suffix("..") {
        return match bound.trim().parse::<u32>() {
            Ok(v) => (v, true),
            Err(_) => (0, false),
        };
    }
    match rule.parse::<u32>() {
        Ok(v) => (v, false),
        Err(_) => (0, false),
    }
}

/// 解析规则允许的**最大参数个数**（上限）。
///
/// 对应扩展清单 / 云函数 WS 协议等外部规则字符串；调用方仅在超出上限时报「参数数量错误」，
/// 不足上限不再报错（由函数内部自行判断）。
/// - `N` → `Some(N)`；
/// - `N..` 表示无上限 → `None`；
/// - 命名规则（`[函数]名(甲,乙=默认值)` 的括号内容）→ 命名参数个数；
/// - 空串或无法解析 → `Some(0)`（不允许任何参数）。
pub fn rule_max(rule: &str) -> Option<usize> {
    parse_param_spec(rule).max
}

/// 一个命名参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamName {
    /// 参数名（函数体内直接 `%名%` 读取）。
    pub name: String,
    /// 默认值（调用方未提供该位置实参时使用；仍是普通文本，运行时插值一次）。
    pub default: Option<String>,
}

/// 函数参数规则解析结果。
///
/// 兼容旧的数字规则（`2` / `2..`）；含命名项时按逗号切分，每项为
/// `名` 或 `名=默认值`，末项写 `..` 表示无上限。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParamSpec {
    /// 命名参数；旧的纯数字规则为空。
    pub names: Vec<ParamName>,
    /// 最多参数个数；`None` 表示无上限。
    pub max: Option<usize>,
}

impl ParamSpec {
    /// 是否为命名规则（需要向函数帧注入 `%名%`）。
    pub fn is_named(&self) -> bool {
        !self.names.is_empty()
    }
}

/// 参数名是否合法：避免把旧的非法规则（`1|2`、`..3` 等）误判为命名参数。
fn valid_param_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '|' | '/'
                        | '\\'
                        | '['
                        | ']'
                        | '('
                        | ')'
                        | '>'
                        | '<'
                        | '&'
                        | '*'
                        | '@'
                        | '%'
                        | '$'
                        | '"'
                        | '\''
                        | ':'
                        | ';'
                        | '='
                        | '.'
                )
        })
}

/// 解析函数参数规则（数字规则 / 命名规则）。
pub fn parse_param_spec(rule: &str) -> ParamSpec {
    let rule = rule.trim();
    if rule.is_empty() {
        return ParamSpec {
            names: Vec::new(),
            max: Some(0),
        };
    }
    // 旧规则：纯数字 / N..
    if let Some(bound) = rule.strip_suffix("..") {
        if bound.trim().parse::<usize>().is_ok() {
            return ParamSpec {
                names: Vec::new(),
                max: None,
            };
        }
    }
    if let Ok(n) = rule.parse::<usize>() {
        return ParamSpec {
            names: Vec::new(),
            max: Some(n),
        };
    }
    // 命名规则。
    let mut names = Vec::new();
    let mut unlimited = false;
    for item in rule.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if item == ".." {
            unlimited = true;
            continue;
        }
        let (name, default) = match item.split_once('=') {
            Some((n, d)) => (n.trim(), Some(d.trim().to_string())),
            None => (item, None),
        };
        if !valid_param_name(name) {
            // 非法规则：与旧行为一致，视为不允许任何参数。
            return ParamSpec {
                names: Vec::new(),
                max: Some(0),
            };
        }
        names.push(ParamName {
            name: name.to_string(),
            default,
        });
    }
    ParamSpec {
        max: if unlimited { None } else { Some(names.len()) },
        names,
    }
}

/// 判断参数长度 l 是否满足规则。
/// 支持精确数字 `N`、`N..`（l ≥ N）。
pub fn match_len_rule(l: usize, rule: &str) -> bool {
    let rule = rule.trim();
    if let Some(min) = rule.strip_suffix("..") {
        return min.trim().parse::<usize>().map(|m| l >= m).unwrap_or(false);
    }
    rule.parse::<usize>().map(|n| l == n).unwrap_or(false)
}

/// 函数上下文入参。
pub struct DicInputs {
    pub dic: Arc<BuildValue>,
    pub v: DicVal,
    pub inputs: Args,
    pub output: Arc<SingleValue>,
    /// 未展开的原始参数（保持 `%变量%`/`[算术]` 原样），`None` 时退回 `inputs`。
    pub raw: Option<Args>,
    pub in_trigger: bool,
    /// 调用方局部变量表（仅自动引入库的 `[公开函数]` 帧非空，见 [`crate::model::ExecCtx::caller_p`]）。
    pub caller_p: Option<Arc<Val>>,
}

impl DicInputs {
    pub fn new(
        dic: Arc<BuildValue>,
        v: DicVal,
        inputs: Args,
        output: Arc<SingleValue>,
    ) -> DicInputs {
        DicInputs {
            dic,
            v,
            inputs,
            output,
            raw: None,
            in_trigger: false,
            caller_p: None,
        }
    }

    pub fn len(&self) -> usize {
        self.inputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn string(&self, i: usize) -> String {
        self.inputs.string(i)
    }

    pub fn int(&self, i: usize) -> i64 {
        self.inputs.int(i)
    }

    pub fn float(&self, i: usize) -> f64 {
        self.inputs.float(i)
    }

    pub fn bool(&self, i: usize) -> bool {
        self.inputs.bool(i)
    }
}

#[cfg(test)]
mod tests {
    use super::{match_len_rule, parse_rule, rule_max};

    /// `parse_rule` 只认「单个最大参数数字」与「`N..` 无上限」。
    #[test]
    fn parse_rule_accepts_single_number_and_unbounded() {
        assert_eq!(parse_rule("0"), (0, false));
        assert_eq!(parse_rule("2"), (2, false));
        assert_eq!(parse_rule(" 3 "), (3, false));
        assert_eq!(parse_rule("1.."), (1, true));
        assert_eq!(parse_rule("2.."), (2, true));
    }

    /// 旧写法（`1|2` / `..N`）与空串、非法串一律 → `(0, false)`。
    #[test]
    fn parse_rule_rejects_legacy_and_invalid() {
        assert_eq!(parse_rule("1|2"), (0, false));
        assert_eq!(parse_rule("1|2|3"), (0, false));
        assert_eq!(parse_rule("..3"), (0, false));
        assert_eq!(parse_rule("2|3.."), (0, false));
        assert_eq!(parse_rule(""), (0, false));
        assert_eq!(parse_rule("|"), (0, false));
        assert_eq!(parse_rule(".."), (0, false));
        assert_eq!(parse_rule("abc"), (0, false));
        assert_eq!(parse_rule("1.5"), (0, false));
        assert_eq!(parse_rule("-1"), (0, false));
    }

    /// `rule_max` 是 `parse_rule` 的上限视图：无上限 → `None`，其余 → `Some(上限)`。
    #[test]
    fn rule_max_is_upper_bound_view_of_parse_rule() {
        assert_eq!(rule_max("3"), Some(3));
        assert_eq!(rule_max("2.."), None);
        assert_eq!(rule_max("1|2"), Some(0));
        assert_eq!(rule_max("..3"), Some(0));
        assert_eq!(rule_max(""), Some(0));
    }

    /// `match_len_rule` 只支持精确数字与 `N..`（l ≥ N）；`|` 旧写法不再匹配。
    #[test]
    fn match_len_rule_single_form_only() {
        assert!(match_len_rule(2, "2"));
        assert!(!match_len_rule(3, "2"));
        assert!(match_len_rule(3, "1.."));
        assert!(!match_len_rule(0, "1.."));
        assert!(!match_len_rule(2, "1|2"));
    }
}
