use std::sync::Arc;

use bigdecimal::Zero;

use crate::runtime::core::model::{BuildValue, SingleValue};
use crate::runtime::core::value::{DicVal, Val, Value};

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
                other => out.push_str(&crate::runtime::core::value::convert::any_to_string(other)),
            }
        }
        out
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
            Some(v) => crate::runtime::core::value::convert::any_to_string(v),
            None => String::new(),
        }
    }

    pub fn string_default(&self, i: usize, def: &str) -> String {
        match self.list.get(i) {
            Some(Value::Str(s)) => s.clone(),
            Some(v) => crate::runtime::core::value::convert::any_to_string(v),
            None => def.to_string(),
        }
    }

    pub fn string_ok(&self, i: usize) -> Option<String> {
        match self.list.get(i) {
            Some(Value::Str(s)) => Some(s.clone()),
            _ => None,
        }
    }

    /// 宽松整数读取（内部/可选参数用）；脚本实参边界校验走 `int_checked`。
    pub fn int(&self, i: usize) -> i64 {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::as_number_coerced(v)
                .and_then(|f| crate::runtime::core::value::number::to_i64_lossy(&f))
                .unwrap_or(0),
            None => 0,
        }
    }

    /// 宽松浮点读取。
    pub fn float(&self, i: usize) -> f64 {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::as_number_coerced(v)
                .map(|f| crate::runtime::core::value::number::to_f64(&f))
                .unwrap_or(0.0),
            None => 0.0,
        }
    }

    /// 宽松大数读取。
    pub fn decimal(&self, i: usize) -> bigdecimal::BigDecimal {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::as_number_coerced(v)
                .unwrap_or_else(bigdecimal::BigDecimal::zero),
            None => bigdecimal::BigDecimal::zero(),
        }
    }

    /// 严格大数读取：缺失或非数值返回参数错误。
    pub fn decimal_checked(&self, i: usize) -> Result<bigdecimal::BigDecimal, String> {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::as_number_coerced(v).ok_or_else(|| {
                format!(
                    "参数错误：需要数值，实际 {}",
                    crate::runtime::core::value::convert::any_to_string(v)
                )
            }),
            None => Err(format!("参数错误：缺少第 {} 个参数", i)),
        }
    }

    /// 严格整数读取：缺失或非整数/越界返回参数错误。
    pub fn int_checked(&self, i: usize, min: i64, max: i64) -> Result<i64, String> {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::to_i64_checked(v, min, max),
            None => Err(format!(
                "参数错误：缺少第 {} 个参数（需要 {}..{} 范围内的整数）",
                i, min, max
            )),
        }
    }

    /// 可选严格整数读取：缺失返回 None，存在则必须为范围内的整数。
    pub fn int_checked_opt(&self, i: usize, min: i64, max: i64) -> Result<Option<i64>, String> {
        if self.list.get(i).is_none() {
            return Ok(None);
        }
        self.int_checked(i, min, max).map(Some)
    }

    /// 可选严格浮点读取：缺失返回 None，存在则必须可解析为数值。
    pub fn float_checked_opt(&self, i: usize) -> Result<Option<f64>, String> {
        if self.list.get(i).is_none() {
            return Ok(None);
        }
        self.float_checked(i).map(Some)
    }

    /// 严格非负整数读取，返回 usize。
    pub fn usize_checked(&self, i: usize) -> Result<usize, String> {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::to_usize_checked(v),
            None => Err(format!("参数错误：缺少第 {} 个参数（需要整数）", i)),
        }
    }

    /// 严格浮点读取：必须能解析为数值。
    pub fn float_checked(&self, i: usize) -> Result<f64, String> {
        match self.list.get(i) {
            Some(v) => crate::runtime::core::value::number::as_number_coerced(v)
                .map(|n| crate::runtime::core::value::number::to_f64(&n))
                .ok_or_else(|| {
                    format!(
                        "参数错误：需要数值，实际 {}",
                        crate::runtime::core::value::convert::any_to_string(v)
                    )
                }),
            None => Err(format!("参数错误：缺少第 {} 个参数", i)),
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

    /// 从第 i 个开始的字符串列表（非字符串按文本形态转换）。
    pub fn string_after_list(&self, i: usize) -> Vec<String> {
        if i >= self.list.len() {
            return Vec::new();
        }
        self.list[i..]
            .iter()
            .map(|v| match v {
                Value::Str(s) => s.clone(),
                other => crate::runtime::core::value::convert::any_to_string(other),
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

/// 解析字符串参数规则为 (最多参数个数, 是否无上限)。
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

/// 解析规则允许的最大参数个数（上限）。
pub fn rule_max(rule: &str) -> Option<usize> {
    parse_param_spec(rule).max
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamName {
    pub name: String,
    pub default: Option<String>,
    /// 可选类型标注（`名=文本` 里的 `文本`，与赋值 `名=类型:值` 一致）；由运行时做参数检查。
    pub ty: Option<String>,
    /// `*名称`：声明为变量指针参数，调用时必须传指针。
    pub ptr: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParamSpec {
    pub names: Vec<ParamName>,
    /// 末尾命名变长参数 `...名称`：接收其余全部实参，运行时绑定为数组。
    pub rest: Option<ParamName>,
    pub max: Option<usize>,
}

impl ParamSpec {
    /// 是否为命名规则（需要向函数帧注入 %名%）。
    pub fn is_named(&self) -> bool {
        !self.names.is_empty() || self.rest.is_some()
    }

    /// 固定参数个数（不含变长参数）。
    pub fn fixed_len(&self) -> usize {
        self.names.len()
    }
}

/// 参数名是否合法：避免把旧的非法规则（1|2、..3 等）误判为命名参数。
fn valid_param_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    ',' | '，'
                        | '|'
                        | '/'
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

/// 按顶层分隔符拆分：忽略 `[]`/`{}`/`()` 内以及引号内的分隔符。
pub fn split_top_level(s: &str, delim: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = (depth - 1).max(0),
            _ if c == delim && depth == 0 => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 按第一个顶层分隔符拆成两半；没有顶层分隔符时返回 None。
pub fn split_once_top_level(s: &str, delim: char) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = (depth - 1).max(0),
            _ if c == delim && depth == 0 => {
                return Some((&s[..i], &s[i + c.len_utf8()..]));
            }
            _ => {}
        }
    }
    None
}

/// 按顶层空白拆分（参数列表用）：忽略 `[]`/`{}`/`()` 内以及引号内的空白。
pub fn split_top_level_ws(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                start.get_or_insert(i);
            }
            '[' | '{' | '(' => {
                depth += 1;
                start.get_or_insert(i);
            }
            ']' | '}' | ')' => depth = (depth - 1).max(0),
            _ if c.is_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

/// 去掉默认值外层的一对双引号（`乙:"默认 值"` → `默认 值`）。
fn unquote_default(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// 按顶层第一个 `=` 或 `:` 拆分参数项：返回（之前, 分隔符, 之后）。
fn split_param_sep(s: &str) -> Option<(&str, char, &str)> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = (depth - 1).max(0),
            '=' | ':' if depth == 0 => {
                return Some((&s[..i], c, &s[i + c.len_utf8()..]));
            }
            _ => {}
        }
    }
    None
}

/// 解析函数参数规则（数字规则 / 命名规则）。
///
/// 命名参数用空格分隔，写法与赋值一致：`名`、`名:默认值`、`名=类型`、`名=类型:默认值`，
/// 例如 `甲=文本 乙=数值:18 丙:默认丙`；默认值含空格时用双引号包住，
/// 类型里的空格（如 `{名: 文本}`）由花括号保护。末尾 `...名称` / `...名称=类型`
/// 为变长参数，接收其余全部实参并绑定为参数组。
pub fn parse_param_spec(rule: &str) -> ParamSpec {
    let rule = rule.trim();
    if rule.is_empty() {
        return ParamSpec {
            names: Vec::new(),
            rest: None,
            max: Some(0),
        };
    }
    if let Some(bound) = rule.strip_suffix("..") {
        if bound.trim().parse::<usize>().is_ok() {
            return ParamSpec {
                names: Vec::new(),
                rest: None,
                max: None,
            };
        }
    }
    if let Ok(n) = rule.parse::<usize>() {
        return ParamSpec {
            names: Vec::new(),
            rest: None,
            max: Some(n),
        };
    }
    let items = split_top_level_ws(rule);
    let total = items.iter().filter(|s| !s.trim().is_empty()).count();
    let mut names = Vec::new();
    let mut rest: Option<ParamName> = None;
    let mut unlimited = false;
    let mut seen = 0usize;
    for item in items {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        seen += 1;
        // 变长参数 `...名称[=类型]` 与指针参数 `*名称[=类型]` 的前缀。
        let (is_rest, is_ptr, body) = if let Some(r) = item.strip_prefix("...") {
            (true, false, r.trim())
        } else if let Some(r) = item.strip_prefix('*') {
            (false, true, r.trim())
        } else {
            (false, false, item)
        };
        // 与赋值一致：`=` 后是类型（可再接 `:默认值`），没有 `=` 时 `:` 后直接是默认值。
        let (name, ty, default) = match split_param_sep(body) {
            Some((n, '=', rhs)) => {
                let (ty, default) = match split_once_top_level(rhs, ':') {
                    Some((t, d)) => (t.trim(), Some(unquote_default(d))),
                    None => (rhs.trim(), None),
                };
                if ty.is_empty() {
                    return invalid_param_spec();
                }
                (n.trim(), Some(ty.to_string()), default)
            }
            Some((n, ':', d)) => (n.trim(), None, Some(unquote_default(d))),
            Some((n, _, _)) => (n.trim(), None, None),
            None => (body.trim(), None, None),
        };
        if is_rest {
            // 变长参数只能出现一次、必须是最后一项且不能带默认值。
            if rest.is_some() || default.is_some() || !valid_param_name(name) || seen != total {
                return invalid_param_spec();
            }
            rest = Some(ParamName {
                name: name.to_string(),
                default: None,
                ty,
                ptr: false,
            });
            unlimited = true;
            continue;
        }
        // 指针参数不接受默认值。
        if is_ptr && default.is_some() {
            return invalid_param_spec();
        }
        if !valid_param_name(name) {
            return invalid_param_spec();
        }
        names.push(ParamName {
            name: name.to_string(),
            default,
            ty,
            ptr: is_ptr,
        });
    }
    ParamSpec {
        max: if unlimited { None } else { Some(names.len()) },
        names,
        rest,
    }
}

/// 非法命名参数规则的统一返回值（按 0 参数处理，交由预编译报错）。
fn invalid_param_spec() -> ParamSpec {
    ParamSpec {
        names: Vec::new(),
        rest: None,
        max: Some(0),
    }
}

/// 判断参数长度 l 是否满足规则。
pub fn match_len_rule(l: usize, rule: &str) -> bool {
    let rule = rule.trim();
    if let Some(min) = rule.strip_suffix("..") {
        return min.trim().parse::<usize>().map(|m| l >= m).unwrap_or(false);
    }
    rule.parse::<usize>().map(|n| l == n).unwrap_or(false)
}

pub struct DicInputs {
    pub dic: Arc<BuildValue>,
    pub v: DicVal,
    pub inputs: Args,
    pub output: Arc<SingleValue>,
    pub raw: Option<Args>,
    pub in_trigger: bool,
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

    pub fn int_checked(&self, i: usize, min: i64, max: i64) -> Result<i64, String> {
        self.inputs.int_checked(i, min, max)
    }

    pub fn int_checked_opt(&self, i: usize, min: i64, max: i64) -> Result<Option<i64>, String> {
        self.inputs.int_checked_opt(i, min, max)
    }

    pub fn float_checked_opt(&self, i: usize) -> Result<Option<f64>, String> {
        self.inputs.float_checked_opt(i)
    }

    pub fn usize_checked(&self, i: usize) -> Result<usize, String> {
        self.inputs.usize_checked(i)
    }

    pub fn float_checked(&self, i: usize) -> Result<f64, String> {
        self.inputs.float_checked(i)
    }

    pub fn bool(&self, i: usize) -> bool {
        self.inputs.bool(i)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        match_len_rule, parse_param_spec, parse_rule, rule_max, split_once_top_level,
        split_top_level,
    };

    /// parse_rule 只认「单个最大参数数字」与「N.. 无上限」。
    #[test]
    fn parse_rule_accepts_single_number_and_unbounded() {
        assert_eq!(parse_rule("0"), (0, false));
        assert_eq!(parse_rule("2"), (2, false));
        assert_eq!(parse_rule(" 3 "), (3, false));
        assert_eq!(parse_rule("1.."), (1, true));
        assert_eq!(parse_rule("2.."), (2, true));
    }

    /// 旧写法（1|2 / ..N）与空串、非法串一律 → (0, false)。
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

    /// rule_max 是 parse_rule 的上限视图：无上限 → None，其余 → Some(上限)。
    #[test]
    fn rule_max_is_upper_bound_view_of_parse_rule() {
        assert_eq!(rule_max("3"), Some(3));
        assert_eq!(rule_max("2.."), None);
        assert_eq!(rule_max("1|2"), Some(0));
        assert_eq!(rule_max("..3"), Some(0));
        assert_eq!(rule_max(""), Some(0));
    }

    /// match_len_rule 只支持精确数字与 N..（l ≥ N）；| 旧写法不再匹配。
    #[test]
    fn match_len_rule_single_form_only() {
        assert!(match_len_rule(2, "2"));
        assert!(!match_len_rule(3, "2"));
        assert!(match_len_rule(3, "1.."));
        assert!(!match_len_rule(0, "1.."));
        assert!(!match_len_rule(2, "1|2"));
    }

    /// 命名参数与赋值一致：`=` 声明类型，`:` 设置默认值；结构类型里的逗号/空格不能被当成参数分隔符。
    #[test]
    fn typed_params_keep_names_defaults_and_types() {
        let spec = parse_param_spec("名=文本 年龄=数值:18 资料={名:文本, 年龄:数值}");
        assert_eq!(spec.max, Some(3));
        assert_eq!(spec.names[0].name, "名");
        assert_eq!(spec.names[0].ty.as_deref(), Some("文本"));
        assert_eq!(spec.names[1].ty.as_deref(), Some("数值"));
        assert_eq!(spec.names[1].default.as_deref(), Some("18"));
        assert_eq!(spec.names[2].ty.as_deref(), Some("{名:文本, 年龄:数值}"));
        assert_eq!(split_top_level("[文本,整数], 名", ',').len(), 2);
        assert_eq!(
            split_once_top_level("名={文本:数值}", '='),
            Some(("名", "{文本:数值}"))
        );
    }

    /// 无类型默认值写 `名:默认值`；默认值含空格时用双引号包住，引号不进入默认值。
    #[test]
    fn untyped_default_uses_colon_and_keeps_spaces() {
        let spec = parse_param_spec("甲 乙:\"默认 值\" 丙:空");
        assert_eq!(spec.max, Some(3));
        assert_eq!(spec.names[1].name, "乙");
        assert_eq!(spec.names[1].ty, None);
        assert_eq!(spec.names[1].default.as_deref(), Some("默认 值"));
        assert_eq!(spec.names[2].default.as_deref(), Some("空"));
        let empty = parse_param_spec("节:");
        assert_eq!(empty.names[0].default.as_deref(), Some(""));
    }

    /// 末尾 `...名称` 是变长参数：不进 names、不设上限，且可带类型。
    #[test]
    fn rest_param_parses_tail_name() {
        let spec = parse_param_spec("甲 ...余");
        assert_eq!(spec.names.len(), 1);
        assert_eq!(spec.names[0].name, "甲");
        assert_eq!(spec.rest.as_ref().map(|p| p.name.as_str()), Some("余"));
        assert_eq!(spec.max, None);
        assert!(spec.is_named());

        let typed = parse_param_spec("...余=文本");
        assert_eq!(typed.rest.as_ref().and_then(|p| p.ty.as_deref()), Some("文本"));
    }

    /// 变长参数必须最后一项，也不能带默认值；非法写法按 0 参数处理。
    #[test]
    fn rest_param_must_be_last_without_default() {
        assert_eq!(parse_param_spec("...余 甲").max, Some(0));
        assert_eq!(parse_param_spec("...余:默认").max, Some(0));
        assert_eq!(parse_param_spec("...余:").max, Some(0));
    }

    /// 单独的 `..` 已移除：不再表示无上限，按非法参数处理。
    #[test]
    fn standalone_dotdot_is_rejected() {
        let ptr = parse_param_spec("*指针 甲");
        assert_eq!(ptr.names.len(), 2);
        assert_eq!(ptr.names[0].name, "指针");
        assert!(ptr.names[0].ptr);
        assert!(!ptr.names[1].ptr);
        let typed_ptr = parse_param_spec("*指针=文本");
        assert_eq!(typed_ptr.names[0].ty.as_deref(), Some("文本"));
        assert_eq!(parse_param_spec("*指针:默认").max, Some(0));

        let spec = parse_param_spec("甲 ..");
        assert_eq!(spec.max, Some(0));
        assert!(spec.names.is_empty());
        assert!(spec.rest.is_none());
    }
}
