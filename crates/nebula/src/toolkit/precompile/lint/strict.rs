//! 严格模式检查：只报「运行时不报错，但写法会让内容静默失效」的模式。
//!
//! 这些写法（字段被丢弃 / 整行被原样输出 / 实参被切碎 / 未定义变量当字面量）
//! 都不会产生编译错误，靠诊断收敛时容易被误判为成功，因此默认不报、`--strict` 显式开启。
//!
//! 规则码统一用 `T3-xxx`（与 `RULES` 一致），不混入编译期 `NEB` 诊断码，
//! 否则同一行会被两套码重复报出，`--deny` 也只能拦到其中一套。

use std::collections::{HashMap, HashSet};

use super::{add, lint_text, prepare, Finding, Line};

/// 在普通 lint 之上追加静默失效检查。
pub fn lint_text_strict(text: &str, web: bool) -> Vec<Finding> {
    let lines = prepare(text);
    let mut out = lint_text(text, web);

    check_unclosed_textbox(&lines, &mut out);
    check_frame_fields(&lines, &mut out);
    check_call_separators(&lines, &mut out);
    check_undefined_in_expr(&lines, &mut out);
    check_too_few_args(&lines, &mut out);

    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out
}

/// 文本框跨到文件末尾仍未闭合：其间的 `如果尾` / `结尾` 会被吞进文本，块永不收尾。
fn check_unclosed_textbox(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    // 只认独占定界符行的闭合；行内 `"""` 是三引号字符串，不算文本框。
    let mut open: Option<usize> = None;
    for line in lines {
        let raw = line.raw.trim();
        if open.is_some() {
            if raw == "\"\"\"" || raw == "'''" {
                open = None;
            }
            continue;
        }
        if let Some((delim, pos)) = textbox_start(raw) {
            // 同一行既是开启又是闭合（如 `x:"""内容"""`）不算跨行文本框。
            if !raw[pos + delim.len()..].contains(delim) {
                open = Some(line.no);
            }
        }
    }
    if let Some(no) = open {
        if let Some(line) = lines.iter().find(|l| l.no == no) {
            add(
                out,
                line,
                "T3-016",
                0,
                "文本框到文件末尾仍未闭合：`如果尾` / `结尾` 会被吞进文本，块永不收尾且内容原样输出",
            );
        }
    }
}

/// `@{}` / `@[]` 块只认 `键:值` / `键::值`；写成 `键=值` 不算字段，会被带变量名前缀原样输出。
///
/// `[JSON]结构体` 的字段声明由编译期直接报 error，这里不重复报。
fn check_frame_fields(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let mut frame = Frame::None;
    let mut depth = 0i32;
    for line in lines {
        let code = line.code.trim();
        if code.is_empty() {
            continue;
        }
        if frame.is_open() {
            if frame.is_close(code) {
                if depth == 0 {
                    frame = Frame::None;
                    continue;
                }
                depth -= 1;
            } else if frame.opens_nested(code) {
                depth += 1;
            }
            if let Some(pos) = field_separator_pos(code) {
                let (key, sep, _) = field_parts(code, pos);
                if is_field_key(key) && sep == "=" {
                    add(
                        out,
                        line,
                        "T3-014",
                        pos,
                        "`@{}` 块里的 `键=值` 不算字段，会带变量名前缀原样输出，改用 `键:值` 或 `键::值`",
                    );
                }
            }
            continue;
        }
        frame = Frame::detect(code);
        depth = 0;
    }
}

/// 当前所在的「字段框」种类。
#[derive(Clone, Copy)]
enum Frame {
    None,
    /// `@{}` / `@[]` 块：`键:值` / `键::值`，按 `}` / `]` 配对。
    AtBlock,
}

impl Frame {
    fn detect(code: &str) -> Self {
        let code = code
            .strip_prefix("返回 ")
            .or_else(|| code.strip_prefix("return "))
            .unwrap_or(code)
            .trim_start();
        if matches!(code, "@{" | "@[") || code.ends_with(":@{") || code.ends_with(":@[") {
            return Frame::AtBlock;
        }
        Frame::None
    }

    fn is_open(self) -> bool {
        !matches!(self, Frame::None)
    }

    /// 用裸 `}` / `]` 闭合。
    fn is_close(self, code: &str) -> bool {
        self.is_open() && (code == "}" || code == "]")
    }

    /// 行尾多一个 `{` / `[` 表示进入嵌套层，外层 `}` 要等它先闭合。
    fn opens_nested(self, code: &str) -> bool {
        self.is_open() && (code.ends_with('{') || code.ends_with('['))
    }
}

/// `$...$` 实参里的逗号 / 分号：插值前就被切碎并静默失效。
///
/// JSON 字面量（`{}` / `[]` 内）的逗号是数据的一部分；独立成实参的逗号
/// （如 `$分割匹配 , 文本$`）是合法分隔符，都不报。只报粘在其它字符旁边的。
fn check_call_separators(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    for line in lines {
        let code = line.code.trim();
        for (start, end) in call_spans(code) {
            if has_glued_separator(&code[start..end]) {
                add(
                    out,
                    line,
                    "T3-015",
                    start,
                    "$...$ 实参含逗号或分号，会被切碎并静默失效",
                );
                break;
            }
        }
    }
}

fn has_glued_separator(args: &str) -> bool {
    let chars: Vec<char> = args.chars().collect();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in chars.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if *ch == '\\' {
                escaped = true;
            } else if *ch == q {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '"' | '\'') {
            quote = Some(*ch);
            continue;
        }
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' | ';' if depth <= 0 => {
                let left = i == 0 || chars[i - 1].is_whitespace();
                let right = i + 1 >= chars.len() || chars[i + 1].is_whitespace();
                if !left && !right {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// `[...]` 表达式里引用了全篇未定义的 `%变量%`：会原样保留成字面量并被当成真值。
/// `%?名%` 是显式允许未定义，不报。
fn check_undefined_in_expr(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let defined = collect_defined_names(lines);
    for line in lines {
        let code = line.code.trim();
        for (start, end) in bracket_spans(code) {
            for (offset, name) in percent_names(&code[start..end]) {
                if defined.contains(name) || crate::toolkit::precompile::checks::is_global_var(name)
                {
                    continue;
                }
                add(
                    out,
                    line,
                    "T3-018",
                    start + offset,
                    &format!(
                        "表达式里的 `%{}%` 未定义，会原样保留成字面量（算真值）参与运算；先赋值兜底或写 `%?{}%`",
                        name, name
                    ),
                );
            }
        }
    }
}

/// 从表达式里取出全部 `%名%`（跳过 `%?名%`），返回 (起始偏移, 名)。
fn percent_names(expr: &str) -> Vec<(usize, &str)> {
    let bytes = expr.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && bytes.get(i + 1) != Some(&b'?') {
            if let Some(rel) = expr[i + 1..].find('%') {
                let name = &expr[i + 1..i + 1 + rel];
                if crate::runtime::core::value::is_plain_render_name(name) {
                    out.push((i, name));
                }
                i += rel + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 函数调用实参个数少于本文件声明的参数个数：缺失参数按空值处理且不报错。
fn check_too_few_args(lines: &[Line<'_>], out: &mut Vec<Finding>) {
    let params = collect_func_params(lines);
    for line in lines {
        let code = line.code.trim();
        for (start, end) in call_spans(code) {
            let mut words = code[start..end].split_whitespace();
            let Some(name) = words.next() else { continue };
            let Some(&need) = params.get(name) else {
                continue;
            };
            let got = words.count();
            if got < need {
                add(
                    out,
                    line,
                    "T3-017",
                    start,
                    &format!(
                        "函数 `{}` 声明了 {} 个参数，这里只传了 {} 个；缺失参数会按空值处理且不报错",
                        name, need, got
                    ),
                );
            }
        }
    }
}

/// 方括号区间 `[ ... ]`（嵌套按深度配对），返回 (起始, 结尾) 字节下标。
fn bracket_spans(code: &str) -> Vec<(usize, usize)> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'[' {
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < b.len() && depth > 0 {
                match b[j] {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            if depth == 0 {
                out.push((i, j));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 全篇定义过的名字：赋值行左值、函数形参、`let` 声明、循环变量与判断初始化里的赋值。
fn collect_defined_names(lines: &[Line<'_>]) -> HashSet<String> {
    let mut set = HashSet::new();
    for line in lines {
        let code = line.code.trim();
        if code.is_empty() {
            continue;
        }
        // 赋值行左值：`名:…`（模块作用域变量可带前导点 `.名:…`）。
        if let Some(pos) = code.find(':') {
            let lhs = code[..pos].trim().trim_start_matches('.');
            if crate::runtime::core::value::is_plain_render_name(lhs) {
                set.insert(lhs.to_string());
            }
        }
        // 词法赋值（`名:…` / `let 名:…` / `目标,ok=类型:…`）：多值 / 逗号断言左值逐个计入。
        if let Some(a) = crate::lang::syntax::lex_assign(code) {
            for key in a.key.split(',') {
                let key = key.trim().trim_start_matches('*');
                if crate::runtime::core::value::is_plain_render_name(key) {
                    set.insert(key.to_string());
                }
            }
        }
        // 循环变量：`循环:i=…`、`遍历:键,值=…`。
        for prefix in ["条件循环:", "循环:", "遍历:"] {
            let Some(rest) = code.strip_prefix(prefix) else {
                continue;
            };
            if prefix == "条件循环:" {
                continue;
            }
            let Some((lhs, _)) = rest.split_once('=') else {
                continue;
            };
            for part in lhs.split(',') {
                let name = part.trim();
                if crate::runtime::core::value::is_plain_render_name(name) {
                    set.insert(name.to_string());
                }
            }
        }
        // 判断初始化 `如果:赋值;条件`：初始化里声明的变量也计入。
        if let Some(h) = crate::lang::parser::shared::parse_if_header(code) {
            if let Some(init) = h.init {
                if let Some(a) = crate::lang::syntax::lex_assign(init) {
                    for key in a.key.split(',') {
                        let key = key.trim().trim_start_matches('*');
                        if crate::runtime::core::value::is_plain_render_name(key) {
                            set.insert(key.to_string());
                        }
                    }
                }
            }
        }
        let mut words = code.split_whitespace();
        let Some(first) = words.next() else { continue };
        let rest: Vec<&str> = words.collect();
        // 函数头：`[函数]名 参数1 参数2`，名可带别名（`名|别名`）或泛型参数（`名<T>`）。
        let head = match first.rfind(']') {
            Some(pos) => &first[pos + 1..],
            None => first.trim_start_matches('['),
        };
        if is_name_like(head) || is_aliased_head(head) {
            for p in &rest {
                let p = p.split(['=', ':']).next().unwrap_or(p).trim();
                if crate::runtime::core::value::is_plain_render_name(p) {
                    set.insert(p.to_string());
                }
            }
        }
        // `let` 声明：只在紧跟关键字的位置生效。
        for pair in rest.windows(2) {
            if pair[0] == "let" {
                let name = pair[1].trim_end_matches(':');
                if crate::runtime::core::value::is_plain_render_name(name) {
                    set.insert(name.to_string());
                }
            }
        }
    }
    set
}

fn is_name_like(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 多名称函数头：`名|别名|别名`，可带 `<T>` 泛型后缀。
fn is_aliased_head(s: &str) -> bool {
    let base = s.split('<').next().unwrap_or(s);
    let mut parts = base.split('|');
    let Some(first) = parts.next() else {
        return false;
    };
    is_name_like(first) && parts.all(is_name_like)
}

/// 本文件声明的固定参数个数函数：函数名 → 参数个数。
fn collect_func_params<'a>(lines: &[Line<'a>]) -> HashMap<&'a str, usize> {
    const MARKERS: [&str; 5] = ["[公开函数]", "[函数]", "[内部]", "[系统]", "[私有函数]"];
    let mut map = HashMap::new();
    for line in lines {
        let code = line.code.trim();
        let Some(rest) = MARKERS.iter().find_map(|m| code.strip_prefix(m)) else {
            continue;
        };
        let rest = rest.trim();
        let (name, tail) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if !is_name_like(name) {
            continue;
        }
        let spec = crate::runtime::core::inputs::parse_param_spec(tail);
        let required = spec
            .names
            .iter()
            .filter(|p| {
                p.default.is_none()
                    && !p
                        .ty
                        .as_deref()
                        .and_then(|t| crate::lang::types::parse_type(t).ok())
                        .is_some_and(|t| t.allows_missing())
            })
            .count();
        map.insert(name, required);
    }
    map
}

/// 返回文本框开启定界符及其在行内的字节下标。
///
/// 定界符前允许 `变量:` / `变量名:` 这类前缀；行内出现多处时取第一处。
fn textbox_start(raw: &str) -> Option<(&'static str, usize)> {
    for delim in ["\"\"\"", "'''"] {
        let Some(pos) = raw.find(delim) else { continue };
        if pos == 0 {
            return Some((delim, 0));
        }
        let prefix = raw[..pos].trim_end_matches([':', '：']).trim();
        if !prefix.is_empty()
            && prefix
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        {
            return Some((delim, pos));
        }
    }
    None
}

/// 找字段分隔符在行内的位置：`::` / `:=` / `:` / `=` 中优先级从高到低。
fn field_separator_pos(code: &str) -> Option<usize> {
    ["::", ":=", ":", "="]
        .iter()
        .filter_map(|sep| code.find(sep))
        .min()
}

fn field_parts(code: &str, pos: usize) -> (&str, &str, &str) {
    let rest = &code[pos..];
    let sep = ["::", ":=", ":", "="]
        .iter()
        .find(|s| rest.starts_with(*s))
        .copied()
        .unwrap_or("=");
    (&code[..pos], sep, &rest[sep.len()..])
}

/// 字段键：中文 / 字母 / 数字 / 下划线 / 点路径，允许 `[]` 自动编号。
fn is_field_key(key: &str) -> bool {
    let k = key.trim();
    !k.is_empty()
        && !k.starts_with('$')
        && !k.contains('%')
        && k.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '[' || c == ']')
}

/// 返回行内所有 `$...$` 的 [start, end)（不含美元符）。
fn call_spans(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if let Some(rel) = line[i + 1..].find('$') {
                out.push((i + 1, i + 1 + rel));
                i += rel + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::lint_text_strict;

    fn codes(text: &str) -> Vec<&'static str> {
        lint_text_strict(text, false)
            .iter()
            .map(|f| f.code)
            .collect()
    }

    fn hits(text: &str, code: &str) -> usize {
        codes(text).iter().filter(|c| **c == code).count()
    }

    #[test]
    fn at_block_equals_field_is_flagged() {
        let text = "变量:@{\n名称=张三\n}\n";
        assert_eq!(hits(text, "T3-014"), 1);
    }

    #[test]
    fn at_block_colon_field_is_clean() {
        let text = "变量:@{\n名称:张三\n}\n";
        assert!(codes(text).is_empty(), "{:?}", codes(text));
    }

    #[test]
    fn json_struct_typed_field_is_left_to_compiler() {
        // `[JSON]` 结构体的字段声明由编译期报 error，lint 不重复报。
        let text = "[JSON]用户\n名=文本:张三\n年龄:18\n\n[函数]取\n返回\n";
        assert_eq!(hits(text, "T3-014"), 0);
    }

    #[test]
    fn long_prefix_unclosed_textbox_is_flagged() {
        // 前缀比定界符长时，同行闭合判定不能错位。
        let text = "很长的变量名:'''\n内容\n";
        assert_eq!(hits(text, "T3-016"), 1);
    }

    #[test]
    fn same_line_textbox_is_not_flagged() {
        let text = "变量:'''内容'''\nok\n";
        assert_eq!(hits(text, "T3-016"), 0);
    }

    /// 文本框正文里的 `@{}` / `键=值` 等不是代码，严格模式不报。
    #[test]
    fn text_box_content_is_not_strictly_checked() {
        for delim in ["'''", "\"\"\""] {
            let text = format!("变量:{delim}\n框:@{{\n名称=张三\n}}\n$拼接 a,b$\n{delim}\n");
            assert!(codes(&text).is_empty(), "{delim}: {:?}", codes(&text));
        }
    }

    #[test]
    fn glued_separator_in_args_is_flagged() {
        assert_eq!(hits("$拼接 a,b$\n", "T3-015"), 1);
        // 独立成实参的逗号是合法分隔符。
        assert_eq!(hits("$分割匹配 , 文本$\n", "T3-015"), 0);
        // JSON 字面量里的逗号是数据。
        assert_eq!(hits("$JSON解析 [1,2]$\n", "T3-015"), 0);
        // 引号内的逗号 / 分号是值的一部分。
        assert_eq!(hits("$拼接 前缀 \"data:image/png;base64,\"\n", "T3-015"), 0);
        assert_eq!(
            hits(
                "$设置头部 Content-Type \"application/json;charset=UTF-8\"$\n",
                "T3-015"
            ),
            0
        );
    }

    #[test]
    fn undefined_var_in_expr_is_flagged() {
        assert_eq!(hits("如果:[%未定义%==1]\n", "T3-018"), 1);
        // 显式允许未定义。
        assert_eq!(hits("如果:[%?未定义%==1]\n", "T3-018"), 0);
        // 赋值行左值算已定义。
        assert_eq!(hits("源:1\n如果:[%源%==1]\n", "T3-018"), 0);
        // 循环变量、模块作用域变量、系统注入变量都算已定义。
        assert_eq!(hits("循环:i=3\n如果:[%i%==1]\n", "T3-018"), 0);
        assert_eq!(hits("遍历:键,值=%表%\n如果:[%键%==1]\n", "T3-018"), 0);
        assert_eq!(hits(".开关:1\n如果:[%开关%==1]\n", "T3-018"), 0);
        assert_eq!(hits("如果:[%群号%==1]\n", "T3-018"), 0);
        // 多名称函数形参同样计入。
        assert_eq!(
            hits(
                "[公开函数]前进|forward 距离=数值\n如果:[%距离%==1]\n",
                "T3-018"
            ),
            0
        );
    }

    #[test]
    fn too_few_args_is_flagged() {
        let text = "[函数]加 甲 乙\n返回\n\n[函数]调用\n$加 1$\n";
        assert_eq!(hits(text, "T3-017"), 1);
        // 可选类型参数可缺省。
        let optional = "[函数]取 编号=文本?\n返回\n\n[函数]调用\n$取$\n";
        assert_eq!(hits(optional, "T3-017"), 0);
    }
}
