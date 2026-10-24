//! 词库语法前端：**统一的词法 / 语法入口**。
//!
//! 词库是「面向行」的语言：每一行先被词法分析为一个 [`LineForm`]，
//! 块结构由开启行 [`block_open`] 与闭合行 [`block_close`] 配对。
//! 原先散落在 `util` / `ast` / `parser` / `ir` / `format` 里的字符串前缀判断
//! 全部收敛到这里，作为语法的唯一实现；其它模块只做转发。
//!
//! 语法定义见 `docs/nebula.ebnf`，语义见 `docs/semantics.md`。

use crate::util::scan_key_prefix_dyn;

/// 框块类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Func,
    If,
    Match,
    For,
    ForEach,
    Json,
    NewJson,
    VarNewJson,
    ValChain,
    ValText,
    ValTextr,
    Try,
}

/// 赋值算子（`变量名<op>值`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    /// `-:` 数值自减。
    Dec,
    /// `+:` 追加 / 数值自增。
    Inc,
    /// `*:` 数值相乘（字符串为重复）。
    Mul,
    /// `/:` 数值相除。
    Div,
    /// `:$:` 值按执行段（`%变量%` / `$函数$` / `[...]`）求值后赋值。
    ExecFunc,
    /// `:%:` 值按文本插值（`%变量%`）后赋值。
    ExecVar,
    /// `::` 原样文本赋值。
    RawText,
    /// `:` 普通赋值。
    Value,
}

impl AssignOp {
    /// 兼容旧的 `vType` 编码（0 表示非赋值，见 [`crate::util::val_text_test`]）。
    pub fn v_type(self) -> i8 {
        match self {
            AssignOp::Dec => 1,
            AssignOp::Inc => 2,
            AssignOp::ExecFunc => 3,
            AssignOp::ExecVar => 4,
            AssignOp::RawText => 5,
            AssignOp::Value => 6,
            AssignOp::Mul => 7,
            AssignOp::Div => 8,
        }
    }

    /// 算子原文（用于诊断与文档）。
    pub fn text(self) -> &'static str {
        match self {
            AssignOp::Dec => "-:",
            AssignOp::Inc => "+:",
            AssignOp::Mul => "*:",
            AssignOp::Div => "/:",
            AssignOp::ExecFunc => ":$:",
            AssignOp::ExecVar => ":%:",
            AssignOp::RawText => "::",
            AssignOp::Value => ":",
        }
    }
}

/// 变量声明种类（JS 风格关键字）。
///
/// 声明关键字只能出现在赋值行行首（`let ` / `var ` / `const ` + 空格），
/// 与其后的算子组合使用：`let a:值` / `var a:值` / `const a:值`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decl {
    /// 隐式声明（`a:值`）：已定义则写最近定义处；未定义时函数内落本帧，
    /// 词库顶层 / 库内函数落库模块（或实例根）。
    #[default]
    None,
    /// `let a:值`：本帧局部变量（可重赋值，块级作用域）。
    Let,
    /// `var a:值`：函数作用域变量（声明在函数帧，不跨函数共享）。
    Var,
    /// `const a:值`：本帧局部变量并锁定，之后同名赋值不再生效（等价旧 `$锁变量$`）。
    Const,
}

/// 一条赋值语句的 token。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assign {
    /// 变量名（可以为空：`:` 开头的行按普通输出处理）。
    pub key: String,
    pub op: AssignOp,
    /// 算子右侧原文。
    pub value: String,
    /// 声明关键字（`let` / `var` / `const`）；无声明为 [`Decl::None`]。
    pub decl: Decl,
}

impl Assign {
    /// 兼容旧的 `vType` 编码。
    pub fn v_type(&self) -> i8 {
        self.op.v_type()
    }
}

/// 一行源码的词法形态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineForm {
    /// 空行（头部 / 词条的分隔符）。
    Blank,
    /// 注释行（`//`；`//@` 为预编译指令，仍归入本类）。
    Comment,
    /// 引入行：`$引入 目标$`、`变量:$引入 目标$`。
    Import,
    /// 整行调用：`$函数 参数$`。
    Call,
    /// 普通赋值。
    Assign(Assign),
    /// 框开启。
    BlockOpen(BlockKind),
    /// 框闭合。
    BlockClose(BlockKind),
    /// 原样运行块开启：`… #{`。
    RunBlockStart,
    /// 原样运行块闭合：`}#`。
    RunBlockEnd,
    /// 词条定义头：`[函数]名` / `[公开函数]名` / `[函数:类]名` 等。
    EntryHead(EntryHead),
    /// 其它正文文本。
    Text,
}

/// 词条定义头 token。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryHead {
    /// 类别（`函数` / `公开函数` / `内部` / `new` …）。
    pub category: String,
    /// 类名（无类名为空）。
    pub class: String,
    /// 参数规则（`[函数]名(L)` 的 `L`）。
    pub param: String,
    /// 去掉 `[]` 前缀后的触发词。
    pub name: String,
}

/// 词法分析一行源码。识别顺序与运行时一致：
/// 空行 → 注释 → 引入 → 整行调用 → 块闭合 → 块开启 → 运行块 → 赋值 → 词条头 → 文本。
pub fn lex_line(line: &str) -> LineForm {
    let t = line.trim();
    if t.is_empty() {
        return LineForm::Blank;
    }
    if t.starts_with("//") {
        return LineForm::Comment;
    }
    if parse_import_line(t).is_some() {
        return LineForm::Import;
    }
    if is_call_line(t) {
        return LineForm::Call;
    }
    if let Some(k) = block_close(t) {
        return LineForm::BlockClose(k);
    }
    if let Some(k) = block_open(t) {
        return LineForm::BlockOpen(k);
    }
    if t == "}#" {
        return LineForm::RunBlockEnd;
    }
    if t.ends_with("#{") {
        return LineForm::RunBlockStart;
    }
    if let Some(a) = lex_assign(t) {
        return LineForm::Assign(a);
    }
    if let Some(e) = parse_entry_head(t) {
        return LineForm::EntryHead(e);
    }
    LineForm::Text
}

/// 拆分行首的声明关键字：`let ` / `var ` / `const `（关键字后须跟一个空格）。
fn split_decl(text: &str) -> (Decl, &str) {
    for (kw, decl) in [
        ("let ", Decl::Let),
        ("var ", Decl::Var),
        ("const ", Decl::Const),
    ] {
        if let Some(rest) = text.strip_prefix(kw) {
            return (decl, rest);
        }
    }
    (Decl::None, text)
}

/// 赋值行词法：`变量名:值` / `+:值` / `-:值` / `*:值` / `/:值` /
/// `:$:值` / `:%:值` / `::值`，以及声明式 `let` / `var` / `const` 前缀。
///
/// 与旧实现完全一致：变量名不超过 32 字节；变量名可为空（此时按普通输出处理）。
/// 声明式（`let` / `var` / `const`）的变量名额外允许内嵌 `%变量%` 动态段。
pub fn lex_assign(text: &str) -> Option<Assign> {
    if text.is_empty() {
        return None;
    }
    let (decl, body) = split_decl(text);
    let i = scan_key_prefix_dyn(body, decl != Decl::None);
    if i >= body.len() {
        return None;
    }
    if i > 32 {
        return None;
    }
    let key = body[..i].to_string();
    let rest = &body[i..];
    let (op, value) = if let Some(v) = rest.strip_prefix("-:") {
        (AssignOp::Dec, v)
    } else if let Some(v) = rest.strip_prefix("+:") {
        (AssignOp::Inc, v)
    } else if let Some(v) = rest.strip_prefix("*:") {
        (AssignOp::Mul, v)
    } else if let Some(v) = rest.strip_prefix("/:") {
        (AssignOp::Div, v)
    } else if let Some(v) = rest.strip_prefix(":$:") {
        (AssignOp::ExecFunc, v)
    } else if let Some(v) = rest.strip_prefix(":%:") {
        (AssignOp::ExecVar, v)
    } else if let Some(v) = rest.strip_prefix("::") {
        (AssignOp::RawText, v)
    } else if let Some(v) = rest.strip_prefix(':') {
        (AssignOp::Value, v)
    } else {
        return None;
    };
    Some(Assign {
        key,
        op,
        value: value.to_string(),
        decl,
    })
}

/// 判断整行是否为一个 `$函数 …$` 调用（形如 `$执行词库 xxx main$`）。
pub fn is_call_line(line: &str) -> bool {
    line.len() > 2 && line.starts_with('$') && line.ends_with('$')
}

/// 解析触发词行首的 `[]` 前缀。
/// 返回（类别、类名、参数规则、去掉前缀后的触发词）。
///
/// 函数族的参数规则写在名称后的括号里：`[函数]名称(甲,乙=默认)` /
/// `[函数:类]方法(甲)`。旧的 `[函数=规则]名称` 已移除（由编译期诊断报错）。
pub fn parse_trigger_prefix(line: &str) -> (String, String, String, String) {
    if !line.starts_with('[') {
        return (
            String::new(),
            String::new(),
            String::new(),
            line.to_string(),
        );
    }
    let end = match line.find(']') {
        Some(e) => e,
        None => {
            return (
                String::new(),
                String::new(),
                String::new(),
                line.to_string(),
            )
        }
    };
    if end <= 1 {
        return (
            String::new(),
            String::new(),
            String::new(),
            line.to_string(),
        );
    }
    let tag = &line[1..end];
    let rest = &line[end + 1..];

    let (mut category, class) = match tag.split_once(':') {
        Some((b, a)) => (b.to_string(), a.to_string()),
        None => (tag.to_string(), String::new()),
    };
    match category.as_str() {
        "F" | "f" => category = "函数".to_string(),
        "G" | "g" => category = "公开函数".to_string(),
        "L" | "l" => category = "内部".to_string(),
        _ => {}
    }
    let (name, param) = if matches!(category.as_str(), "函数" | "公开函数" | "私有函数") {
        split_param_suffix(rest)
    } else {
        (rest.to_string(), String::new())
    };
    (category, class, param, name)
}

/// 拆出 `名称(参数)` 里的参数部分；不是该形态时原样返回名称、参数为空。
///
/// 兼容尾部 ` #{`（整段运行）与 `->传出变量`：参数括号必须位于名称之后、
/// 这两个后缀之前。括号内不允许再嵌套括号。
fn split_param_suffix(rest: &str) -> (String, String) {
    let (body, tail) = match rest.strip_suffix(" #{") {
        Some(b) => (b.trim_end(), " #{"),
        None => (rest, ""),
    };
    let (head, outs) = match body.find("->") {
        Some(i) => (&body[..i], &body[i..]),
        None => (body, ""),
    };
    let head_trimmed = head.trim_end();
    if !head_trimmed.ends_with(')') {
        return (rest.to_string(), String::new());
    }
    let open = match head_trimmed[..head_trimmed.len() - 1].rfind('(') {
        Some(i) => i,
        None => return (rest.to_string(), String::new()),
    };
    if open == 0 || head_trimmed[..open].trim().is_empty() {
        return (rest.to_string(), String::new());
    }
    let inner = &head_trimmed[open + 1..head_trimmed.len() - 1];
    if inner.contains('(') || inner.contains(')') {
        return (rest.to_string(), String::new());
    }
    let name = format!("{}{}{}", &head_trimmed[..open], outs, tail);
    (name, inner.to_string())
}

/// 判断一行是否为词条定义行（`[函数]名(参数)` / `[内部]名` / `[函数:类]名` 等）。
/// 用于提示「定义被头部中间件吞并」。普通触发词名（含 `[名字]` 之类）不计为定义。
pub fn parse_entry_head(line: &str) -> Option<EntryHead> {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return None;
    }
    let (category, class, param, name) = parse_trigger_prefix(t);
    if category == "函数"
        || category == "公开函数"
        || category == "内部"
        || !class.is_empty()
        || (!category.is_empty() && !param.is_empty())
    {
        Some(EntryHead {
            category,
            class,
            param,
            name,
        })
    } else {
        None
    }
}

/// 是否为词条定义行（[`parse_entry_head`] 的布尔形态）。
pub fn is_entry_definition_line(line: &str) -> bool {
    parse_entry_head(line).is_some()
}

/// 旧写法 `[函数=规则]名称` 已移除；命中时返回类别名，供编译期报错。
pub fn legacy_param_rule(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return None;
    }
    let end = t.find(']')?;
    if end <= 1 {
        return None;
    }
    let tag = &t[1..end];
    if !tag.contains('=') {
        return None;
    }
    let category = tag.split([':', '=']).next().unwrap_or(tag);
    match category {
        "函数" | "公开函数" | "私有函数" | "F" | "f" | "G" | "g" => Some(category),
        _ => None,
    }
}

/// 解析引入行：`变量:$引入 目标$` / `$引入 目标$`。
/// 返回（赋予值的变量名，空串表示非赋予值形式；目标）。
pub fn parse_import_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    // 变量:$引入 目标$
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let name = line[..idx].trim();
            let rest = line[idx + 1..].trim();
            if !name.is_empty() && rest.starts_with("$引入 ") && rest.ends_with('$') {
                let target = rest["$引入 ".len()..rest.len() - 1].trim();
                if !target.is_empty() {
                    return Some((name.to_string(), target.to_string()));
                }
            }
        }
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        let target = line["$引入 ".len()..line.len() - 1].trim();
        if !target.is_empty() {
            return Some((String::new(), target.to_string()));
        }
    }
    None
}

/// 识别「框开启」行，返回框类型。
pub fn block_open(line: &str) -> Option<BlockKind> {
    if line.len() > 7 && line.starts_with("如果>") {
        return Some(BlockKind::If);
    }
    if line.len() > 7 && line.starts_with("匹配>") {
        return Some(BlockKind::Match);
    }
    if line.starts_with("判断循环>") && line.len() > "判断循环>".len() {
        return Some(BlockKind::For);
    }
    if line.starts_with("循环>") {
        return Some(BlockKind::For);
    }
    // 死循环框：`死循环>` / `死循环>变量` … `<循环`，永不自动退出（靠 >中断 / >终止循环 退出）。
    if line.starts_with("死循环>") {
        return Some(BlockKind::For);
    }
    if line.starts_with("遍历>") {
        return Some(BlockKind::ForEach);
    }
    // 文本框：`"""`（内容插值 `%变量%`）；纯文本框：`'''`（内容原样）。
    // 开启行可带变量名前缀（`变量名:"""`）与行间分隔符后缀（`"""分隔符`）。
    if line.starts_with("\"\"\"") {
        return Some(BlockKind::ValText);
    }
    if line.starts_with("'''") {
        return Some(BlockKind::ValTextr);
    }
    if line == "JSON>[" || line == "JSON>{" {
        return Some(BlockKind::NewJson);
    }
    if line.starts_with("JSON>") {
        return Some(BlockKind::Json);
    }
    if line == "#:>>>" {
        return Some(BlockKind::ValChain);
    }
    if line.starts_with("#:执行函数>") || line.starts_with("执行函数>") {
        return Some(BlockKind::Func);
    }

    let assign = lex_assign(line)?;
    if assign.op != AssignOp::Value {
        return None;
    }
    if !assign.key.is_empty() {
        if assign.value.starts_with("执行函数>") {
            return Some(BlockKind::Func);
        }
        if assign.value.starts_with("函数>") {
            return Some(BlockKind::Func);
        }
        if assign.value.starts_with("测试>") {
            return Some(BlockKind::Try);
        }
    }
    match assign.value.as_str() {
        "{" | "[" => {
            if !assign.key.contains("->") {
                return Some(BlockKind::VarNewJson);
            }
        }
        ">>>" => return Some(BlockKind::ValChain),
        _ => {}
    }
    if assign.value.starts_with("\"\"\"") {
        return Some(BlockKind::ValText);
    }
    if assign.value.starts_with("'''") {
        return Some(BlockKind::ValTextr);
    }
    None
}

/// 识别「框关闭」标记行。
pub fn block_close(line: &str) -> Option<BlockKind> {
    match line {
        "<函数" => Some(BlockKind::Func),
        "<如果" => Some(BlockKind::If),
        "<匹配" => Some(BlockKind::Match),
        "<循环" => Some(BlockKind::For),
        "<遍历" => Some(BlockKind::ForEach),
        "<JSON" => Some(BlockKind::Json),
        "<测试" => Some(BlockKind::Try),
        _ => None,
    }
}

/// 旧语法头部指令：显式 `如果>` 框 / 行内 `如果:` + `如果尾`。
/// Nebula2 缩进语法是默认语法；只有需要在文件里继续使用旧写法时才写本指令。
pub const LEGACY_SYNTAX_DIRECTIVE: &str = "//@Nebula";

/// 显式声明 Nebula2（现为默认语法，写不写等价；保留用于兼容旧文件）。
pub const INDENT_IF_DIRECTIVE: &str = "//@Nebula2";

/// 判断一行是否为「旧语法」头部指令。
pub fn is_legacy_syntax_directive(line: &str) -> bool {
    line.trim() == LEGACY_SYNTAX_DIRECTIVE
}

/// 判断一行是否为「Nebula2」头部指令（兼容旧文件，非必需）。
pub fn is_indent_if_directive(line: &str) -> bool {
    line.trim() == INDENT_IF_DIRECTIVE
}

/// 取一行行首缩进宽度（空格计 1，制表符计 4）。
fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Nebula2的缩进诊断（1 起算行号 + 说明）。
#[derive(Debug, Clone)]
pub struct IndentIssue {
    pub line: i64,
    pub text: String,
}

/// Nebula2 下的 try 框头：`try:变量`。返回变量名（错误信息写入该变量）。
pub(crate) fn indent_try_key(line: &str) -> Option<String> {
    let key = line.strip_prefix("try:")?.trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// 新版 Python 风格判断头：`如果 条件:` / `if 条件:` → `如果:条件` / `if:条件`。
pub(crate) fn python_if_header(line: &str) -> Option<String> {
    for (prefix, canonical) in [("如果 ", "如果:"), ("if ", "if:")] {
        if let Some(cond) = python_header_cond(line, prefix) {
            return Some(format!("{canonical}{cond}"));
        }
    }
    None
}

/// 新版 Python 风格分支头：`否则如果 条件:` / `elif 条件:` → `否则如果:条件` / `elif:条件`。
pub(crate) fn python_elif_header(line: &str) -> Option<String> {
    for (prefix, canonical) in [("否则如果 ", "否则如果:"), ("elif ", "elif:")] {
        if let Some(cond) = python_header_cond(line, prefix) {
            return Some(format!("{canonical}{cond}"));
        }
    }
    None
}

/// 新版 Python 风格 else 头：`否则:` / `else:` → `否则` / `else`。
pub(crate) fn python_else_header(line: &str) -> Option<&'static str> {
    match line {
        "否则:" => Some("否则"),
        "else:" => Some("else"),
        _ => None,
    }
}

/// 取 `关键字 条件:` 里的条件（条件非空且以 `:` 结尾）。
fn python_header_cond<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let cond = line.strip_prefix(prefix)?.strip_suffix(':')?.trim();
    (!cond.is_empty()).then_some(cond)
}

/// 新版 Python 风格块头：`循环 头:` / `遍历 头:` / `死循环 条件:` / `try 变量:`
/// → 对应的冒号前缀写法（`循环:头` 等）；其余行返回 `None`。
/// 匹配框不在此列：统一写 `匹配:表达式`。
pub(crate) fn python_block_header(line: &str) -> Option<String> {
    for (prefix, canonical) in [
        ("循环 ", "循环:"),
        ("遍历 ", "遍历:"),
        ("死循环 ", "死循环:"),
        ("try ", "try:"),
    ] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let head = rest.strip_suffix(':')?.trim();
            if !head.is_empty() {
                return Some(format!("{canonical}{head}"));
            }
        }
    }
    None
}

/// Nebula2 下的循环类框头：`循环:` / `遍历:` / `死循环:`。
/// `死循环:条件` 等价于 while（归一化为 `判断循环>条件`），`死循环:` 为无限循环；
/// `死循环:标识符` 是「带循环变量的无限循环」（归一化为 `死循环>标识符`，变量每轮 +1）。
/// 返回（归一化后的框头行，关闭标记）。
pub(crate) fn indent_loop_header(line: &str) -> Option<(String, &'static str)> {
    for (prefix, canonical, closer) in [
        ("循环:", "循环>", "<循环"),
        ("遍历:", "遍历>", "<遍历"),
    ] {
        if let Some(head) = line.strip_prefix(prefix).map(str::trim) {
            if !head.is_empty() {
                return Some((format!("{canonical}{head}"), closer));
            }
        }
    }
    if let Some(head) = line.strip_prefix("死循环:") {
        let head = head.trim();
        if head.is_empty() {
            return Some(("死循环>".to_string(), "<循环"));
        }
        // 纯标识符 = 循环变量（`死循环:i`）；含运算符 / `%变量%` 等按 while 条件。
        if head.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Some((format!("死循环>{head}"), "<循环"));
        }
        return Some((format!("判断循环>{head}"), "<循环"));
    }
    None
}

/// Nebula2 下的函数框头：`变量:[函数=默认参数]` → `变量:函数>[默认参数]`。
/// 调用用 `$变量$`，异步调用用 `#:$变量$`（无需 `执行函数:` 框头）。
pub(crate) fn indent_func_header(line: &str) -> Option<String> {
    if let Some(a) = lex_assign(line) {
        if a.op == AssignOp::Value && !a.key.is_empty() {
            let v = a.value.trim();
            if let Some(inner) = v.strip_prefix("[函数").and_then(|r| r.strip_suffix(']')) {
                let default = if inner.is_empty() {
                    ""
                } else {
                    inner.strip_prefix('=')?.trim()
                };
                return Some(format!("{}:函数>{default}", a.key));
            }
        }
    }
    None
}

/// Nebula2 下的 JSON 框头：`JSON:变量={}` / `JSON:变量=[]`。
pub(crate) fn indent_json_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("JSON:")?.trim();
    if rest.ends_with("={}") || rest.ends_with("=[]") {
        let name = &rest[..rest.len() - 3];
        if !name.is_empty() {
            return Some(format!("JSON>{rest}"));
        }
    }
    None
}

/// 按缩进关闭帧：缩进不小于 `floor` 的块由内向外关闭。判断帧插入 `如果尾`，
/// 其余帧插入其开启时记录的闭合行（`<匹配` / `<测试` / `<循环` / `<遍历` / `<函数` / `<JSON`）。
/// 插入行的行号统一用 `line_no`。
fn close_indent_frames(
    out: &mut Vec<String>,
    nums: &mut Vec<i64>,
    line_no: i64,
    if_stack: &mut Vec<usize>,
    frames: &mut Vec<(usize, &'static str)>,
    floor: usize,
) {
    loop {
        let if_top = if_stack
            .last()
            .copied()
            .filter(|d| *d >= floor)
            .map(|d| (d, 0u8));
        let frame_top = frames
            .last()
            .copied()
            .filter(|(d, _)| *d >= floor)
            .map(|(d, _)| (d, 1u8));
        // 取缩进最深的一层先关闭；同层时后开启的普通帧先关。
        match (frame_top, if_top) {
            (Some((fd, _)), Some((id, _))) => {
                if fd >= id {
                    if let Some((_, closer)) = frames.pop() {
                        out.push(closer.to_string());
                    }
                } else {
                    if_stack.pop();
                    out.push("如果尾".to_string());
                }
            }
            (Some(_), None) => {
                if let Some((_, closer)) = frames.pop() {
                    out.push(closer.to_string());
                }
            }
            (None, Some(_)) => {
                if_stack.pop();
                out.push("如果尾".to_string());
            }
            (None, None) => break,
        }
        nums.push(line_no);
    }
}

/// 「Nebula2」归一化：把 `如果:` / `否则如果:` / `否则` 的缩进块改写为
/// 等价的显式 `如果:` … `如果尾` 行内判断序列（编译层只需认识后者）；
/// 把 `匹配:表达式` 改写为显式 `匹配>表达式` … `<匹配`（分支仍写 `如果:值` / `否则`）；
/// 把 `循环:循环头` / `遍历:遍历头` / `死循环:[条件]` 改写为对应的显式循环框；
/// 把 `try:变量` 改写为 `变量:测试>`，并在反缩进处插入 `<测试`。
///
/// 缩进规则与 Python 一致：
///   - 顶层语句不能有前导缩进；
///   - 只有 `如果:` / `否则如果:` / `否则` / `匹配:` / `循环:` / `遍历:` / `死循环:` / `try:变量` 的正文才能增加缩进，
///     且同一块内缩进必须一致；
///   - 反缩进必须精确回到某个外层缩进层级；
///   - `否则如果:` / `否则` 必须与其所属 `如果:` 同缩进；
///   - 缩进不能混用空格与制表符；
///   - 显式写出的 `如果尾` 仍按「关闭最近一层缩进块」处理；
///   - 文本框（`"""` / `'''`）内容原样保留，不参与判断归一化与缩进校验。
///
/// 返回（归一化后的行，逐行对应行号，缩进诊断）。插入的 `如果尾` 沿用触发当前缩进
/// 变化的那一行的行号。
pub fn normalize_indent_if(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut nums: Vec<i64> = Vec::with_capacity(lines.len());
    let mut issues: Vec<IndentIssue> = Vec::new();
    // 已开启的 Nebula2：记录其 `如果:` 行的缩进宽度。
    let mut stack: Vec<usize> = Vec::new();
    // 其余缩进式块：记录（行首缩进，闭合行），按开启顺序入栈、后进先出。
    let mut frames: Vec<(usize, &'static str)> = Vec::new();
    // 当前有效的缩进层级（Python 式缩进栈）：首行建立基准，分支正文压栈，反缩进弹栈。
    let mut levels: Vec<usize> = Vec::new();
    // 上一行是分支头，下一非空行必须缩进更深。
    let mut expect_indented = false;
    // 上一行开启了某个块（判断分支 / 循环 / 遍历 / 匹配 / 函数框 / 测试框），
    // 下一行允许增加缩进（显式块仍按闭合标记收尾，不强制正文缩进）。
    let mut allow_indent = false;
    let mut header_line = 0i64;
    // 字面内容块（文本框 / JSON / 值链）：内部缩进无语法含义，跳过缩进校验。
    enum LeafMode {
        Text(&'static str),
        Json,
        NewJson(i32),
        ValChain,
    }
    let mut leaf: Option<LeafMode> = None;
    // `匹配>` 块深度：块内 `如果:` / `否则` 是分支标记，不按行内判断归一化。
    let mut match_depth = 0usize;

    let line_no_at = |i: usize| -> i64 {
        line_nums
            .get(i)
            .copied()
            .filter(|n| *n > 0)
            .unwrap_or(fallback_line)
    };
    let last_line_no = || {
        line_nums
            .iter()
            .rev()
            .copied()
            .find(|n| *n > 0)
            .unwrap_or(fallback_line)
    };
    let mut issue = |line: i64, text: &str| {
        issues.push(IndentIssue {
            line,
            text: text.to_string(),
        });
    };

    for (i, raw) in lines.iter().enumerate() {
        let line_no = line_no_at(i);
        let t_raw = raw.trim();
        // 新版 Python 风格块头（`循环 头:` / `遍历 头:` / `死循环 条件:` / `try 变量:`）
        // 先归一为冒号前缀写法，后续块头判定与输出共用。
        let py_block = python_block_header(t_raw);
        let t = py_block.as_deref().unwrap_or(t_raw);

        // 字面内容块内部原样保留，不参与缩进校验。
        if let Some(mode) = &mut leaf {
            let closed = match mode {
                LeafMode::Text(delim) => t == *delim,
                LeafMode::Json => t == "<JSON",
                LeafMode::ValChain => t == "<<<",
                LeafMode::NewJson(depth) => {
                    if t.ends_with('{') || t.ends_with('[') {
                        *depth += 1;
                    }
                    if matches!(t, "}" | "]" | "}," | "],") {
                        *depth -= 1;
                    }
                    *depth <= 0 && (t == "}" || t == "]")
                }
            };
            out.push(t_raw.to_string());
            nums.push(line_no);
            if closed {
                leaf = None;
            }
            continue;
        }
        if t.is_empty() {
            out.push(String::new());
            nums.push(line_no);
            continue;
        }

        let indent = indent_width(raw);
        // 仍位于缩进式匹配块内：存在比当前行更浅的 `匹配:` 帧。
        let in_match = match_depth > 0
            || frames
                .iter()
                .any(|(d, closer)| *closer == "<匹配" && *d < indent);
        let is_endif = t == "如果尾" || t == "end";
        // 新版 Python 风格：`如果 条件:` / `否则如果 条件:` / `否则:`（匹配块内不适用，
        // 匹配分支统一写 `如果:值` / `否则`）。
        let py_if = if in_match { None } else { python_if_header(t) };
        let py_elif = if in_match {
            None
        } else {
            python_elif_header(t)
        };
        let py_else = if in_match {
            None
        } else {
            python_else_header(t)
        };
        let is_branch = !in_match
            && (py_elif.is_some()
                || py_else.is_some()
                || t.starts_with("否则如果:")
                || t.starts_with("elif:")
                || t == "否则"
                || t == "else");
        let is_if = !in_match && (py_if.is_some() || t.starts_with("如果:") || t.starts_with("if:"));
        // 缩进式匹配框头：`匹配:表达式`（表达式不能为空）。
        let is_match = t.len() > "匹配:".len() && t.starts_with("匹配:");
        let try_key = indent_try_key(t);
        // 缩进式循环类框头：`循环:次数` / `遍历:变量=数据` / `死循环:[条件]`。
        let loop_header = indent_loop_header(t);
        // 缩进式函数框头：`变量:[函数=默认参数]`。
        let func_header = indent_func_header(t);
        // 缩进式 JSON 框头：`JSON:变量={}` / `JSON:变量=[]`。
        let json_header = indent_json_header(t);

        // 缩进不能混用空格与制表符。
        let prefix_len = raw.len() - raw.trim_start_matches([' ', '\t']).len();
        let prefix = &raw[..prefix_len];
        if prefix.contains(' ') && prefix.contains('\t') {
            issue(line_no, "Nebula2：缩进不能混用空格和制表符");
        }

        // Python 式缩进层级校验。
        if let Some(&cur) = levels.last() {
            if expect_indented && indent <= cur {
                issue(
                    header_line,
                    "Nebula2：`如果:` / `否则如果:` / `否则` / `匹配:` / `循环:` / `遍历:` / `死循环:` / `try:` 后面需要缩进的正文",
                );
            }
            if indent > cur {
                if !allow_indent {
                    issue(line_no, "Nebula2：意外的缩进（只有块头之后才能增加缩进）");
                }
                levels.push(indent);
            } else if indent < cur {
                while levels.last().is_some_and(|l| *l > indent) {
                    levels.pop();
                }
                if levels.last() != Some(&indent) {
                    issue(line_no, "Nebula2：反缩进没有匹配任何外层缩进层级");
                    // 恢复：把当前缩进当作新层级，避免同一错误连续刷屏。
                    levels.push(indent);
                }
            }
        } else if indent == 0 {
            levels.push(0);
        } else {
            issue(line_no, "Nebula2：顶层语句不能有前导缩进");
            levels.push(indent);
        }
        expect_indented = false;
        allow_indent = false;

        // 显式 `如果尾`：关闭最近一层缩进块（不重复输出）。
        if is_endif {
            if let Some(&if_indent) = stack.last() {
                // 该判断块内更深层的块先关闭。
                close_indent_frames(
                    &mut out,
                    &mut nums,
                    line_no,
                    &mut stack,
                    &mut frames,
                    if_indent + 1,
                );
                stack.pop();
                out.push("如果尾".to_string());
            } else {
                out.push(t.to_string());
            }
            nums.push(line_no);
            continue;
        }

        if is_branch {
            // 先关闭比它更深的块；剩余栈顶必须与它同缩进。
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            match stack.last() {
                Some(&si) if si == indent => {}
                Some(_) => issue(
                    line_no,
                    "Nebula2：`否则如果:` / `否则` 必须与其 `如果:` 同缩进",
                ),
                None => issue(line_no, "Nebula2：`否则如果:` / `否则` 没有匹配的 `如果:`"),
            }
            out.push(match (&py_elif, py_else) {
                (Some(line), _) => line.clone(),
                (None, Some(line)) => line.to_string(),
                (None, None) => t.to_string(),
            });
            nums.push(line_no);
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
            continue;
        }

        // 普通行：缩进不大于栈顶块 → 该块结束。
        close_indent_frames(
            &mut out,
            &mut nums,
            line_no,
            &mut stack,
            &mut frames,
            indent,
        );
        if is_match {
            out.push(format!("匹配>{}", &t["匹配:".len()..]));
        } else if let Some(key) = &try_key {
            out.push(format!("{key}:测试>"));
        } else if let Some((canonical, _)) = &loop_header {
            out.push(canonical.clone());
        } else if let Some(canonical) = &func_header {
            out.push(canonical.clone());
        } else if let Some(canonical) = &json_header {
            out.push(canonical.clone());
        } else if let Some(line) = &py_if {
            out.push(line.clone());
        } else {
            out.push(t.to_string());
        }
        nums.push(line_no);
        if is_match {
            frames.push((indent, "<匹配"));
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else if try_key.is_some() {
            frames.push((indent, "<测试"));
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else if let Some((_, closer)) = loop_header {
            frames.push((indent, closer));
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else if func_header.is_some() {
            frames.push((indent, "<函数"));
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else if json_header.is_some() {
            frames.push((indent, "<JSON"));
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else if is_if {
            stack.push(indent);
            expect_indented = true;
            allow_indent = true;
            header_line = line_no;
        } else {
            let open = block_open(t);
            // 显式代码块与匹配分支允许正文缩进；字面内容块内部缩进自由跳过。
            allow_indent = matches!(
                open,
                Some(BlockKind::If)
                    | Some(BlockKind::Match)
                    | Some(BlockKind::For)
                    | Some(BlockKind::ForEach)
                    | Some(BlockKind::Func)
                    | Some(BlockKind::Try)
            ) || (in_match && (t.starts_with("如果:") || t == "否则"));
            if open == Some(BlockKind::Match) {
                match_depth += 1;
            }
            leaf = match open {
                Some(BlockKind::ValText) => Some(LeafMode::Text("\"\"\"")),
                Some(BlockKind::ValTextr) => Some(LeafMode::Text("'''")),
                Some(BlockKind::Json) => Some(LeafMode::Json),
                Some(BlockKind::NewJson) | Some(BlockKind::VarNewJson) => {
                    Some(LeafMode::NewJson(1))
                }
                Some(BlockKind::ValChain) => Some(LeafMode::ValChain),
                _ => None,
            };
        }
        if t == "<匹配" {
            match_depth = match_depth.saturating_sub(1);
        }
    }

    if expect_indented {
        issue(
            header_line,
            "Nebula2：`如果:` / `否则如果:` / `否则` / `匹配:` / `循环:` / `遍历:` / `死循环:` / `try:` 后面需要缩进的正文",
        );
    }

    let tail = last_line_no();
    close_indent_frames(
        &mut out,
        &mut nums,
        tail,
        &mut stack,
        &mut frames,
        0,
    );
    (out, nums, issues)
}

/// 判断一行是否为头部内容：预编译指令（`//@`）、引入行、赋值行或整行调用。
pub fn is_head_line(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    if line.starts_with("//@") {
        return true;
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        return true;
    }
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let rest = line[idx + 1..].trim();
            if rest.starts_with("$引入 ") && rest.ends_with('$') {
                return true;
            }
        }
    }
    if is_call_line(line) {
        return true;
    }
    lex_assign(line).map(|a| !a.key.is_empty()).unwrap_or(false)
}

/// 判断「全文无空行」的文件是否应按头部初始化脚本解析。
pub fn first_head_like_line(lines: &[String]) -> bool {
    for raw in lines {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("/*")
            || (line.starts_with("//") && !line.starts_with("//@"))
        {
            continue;
        }
        if is_head_line(line) {
            return true;
        }
        return block_open(line).is_some();
    }
    false
}

/// 返回第一个**不在未闭合块内**的空行下标。
///
/// 布局规则由此判定头部 / 词条的边界：块内允许空行，空行不再强制结束
/// 头部或词条；只有块栈为空时的空行才是分隔符。
pub fn first_blank_outside_block(lines: &[String]) -> Option<usize> {
    let mut tracker = BlockTracker::new();
    let mut in_block_comment = false;
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if in_block_comment {
            if line.contains("*/") {
                in_block_comment = false;
            }
            continue;
        }
        if line.starts_with("/*") {
            if !line.contains("*/") {
                in_block_comment = true;
            }
            continue;
        }
        if line.starts_with("//") {
            continue;
        }
        if line.is_empty() {
            // 缩进块内的空行属于块内容：只有后续有效行不再位于块内时才是边界。
            if !tracker.is_open_at_blank(next_code_line(lines, i + 1)) {
                return Some(i);
            }
            continue;
        }
        tracker.feed(raw);
    }
    None
}

/// 块栈帧：普通框、JSON 花括号框、文本定界框。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockFrame {
    /// 普通框（如果 / 循环 / JSON / 函数 / 测试 …），按闭合行配对。
    Plain(BlockKind),
    /// 新建 JSON / 变量 JSON 框：按 `{` / `[` 的平衡深度配对。
    Json { depth: i32 },
    /// 文本框 / 纯文本框：等待同定界符。
    Text { delim: &'static str },
}

/// Nebula2 缩进块帧类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndentFrameKind {
    /// `如果:` / `if:`：分支行（`否则如果:` / `否则`）与块头同缩进。
    If,
    /// `匹配:`：块内 `如果:` / `否则` 是分支标记。
    Match,
    /// 循环 / 遍历 / 死循环 / try / 函数 / JSON。
    Other,
}

/// Nebula2 缩进块帧：记录块头行首缩进宽度，反缩进即收块。
#[derive(Debug, Clone, Copy)]
struct IndentFrame {
    width: usize,
    kind: IndentFrameKind,
}

/// 判断一行是否为 Nebula2 缩进块的分支行（`否则如果:` / `否则` / `否则如果 条件:` / `否则:`）。
fn is_indent_branch(line: &str) -> bool {
    line.starts_with("否则如果:")
        || line.starts_with("elif:")
        || line == "否则"
        || line == "else"
        || python_elif_header(line).is_some()
        || python_else_header(line).is_some()
}

/// 判断一行是否为 Nebula2 缩进块头。
/// `in_match` 为真时 `如果:` 是匹配分支标记，不再单独开帧。
fn indent_frame_kind(line: &str, in_match: bool) -> Option<IndentFrameKind> {
    // 新版 Python 风格块头先归一为冒号前缀写法。
    let canonical = python_block_header(line);
    let line = canonical.as_deref().unwrap_or(line);
    if is_indent_branch(line) {
        return None;
    }
    if python_if_header(line).is_some() || line.starts_with("如果:") || line.starts_with("if:") {
        return if in_match {
            None
        } else {
            Some(IndentFrameKind::If)
        };
    }
    if line.len() > "匹配:".len() && line.starts_with("匹配:") {
        return Some(IndentFrameKind::Match);
    }
    if indent_try_key(line).is_some()
        || indent_loop_header(line).is_some()
        || indent_func_header(line).is_some()
        || indent_json_header(line).is_some()
    {
        return Some(IndentFrameKind::Other);
    }
    None
}

/// 返回 `start` 起第一个非空、非行注释的行（用于判定块内空行是否延续块）。
pub fn next_code_line(lines: &[String], start: usize) -> Option<&str> {
    lines.iter().skip(start).map(|s| s.as_str()).find(|s| {
        let t = s.trim();
        !t.is_empty() && !t.starts_with("//")
    })
}

/// 布局层的**块深度跟踪器**。
///
/// 只回答一个问题：当前行是否位于一个尚未闭合的框内。
/// 解析器据此决定空行是「块内换行」还是「词条 / 头部结束」。
/// 识别口径与 [`crate::ast::parse_body`] 保持一致。
#[derive(Debug, Clone, Default)]
pub struct BlockTracker {
    stack: Vec<BlockFrame>,
    /// Nebula2 缩进块栈（块头缩进宽度 + 类型）。
    indent: Vec<IndentFrame>,
}

impl BlockTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前是否位于未闭合的框内。
    pub fn is_open(&self) -> bool {
        !self.stack.is_empty() || !self.indent.is_empty()
    }

    /// 空行是否仍位于未闭合块内。
    ///
    /// 显式框（`如果>` / `"""` / `JSON>` …）只看是否已闭合；Nebula2 缩进块需要
    /// 向后看第一个有效行：只有它仍缩进更深（或与 `如果:` 同缩进的 `否则` 分支），
    /// 该空行才属于块内容，否则空行仍是词条分隔符。
    pub fn is_open_at_blank(&self, next_code: Option<&str>) -> bool {
        if !self.stack.is_empty() {
            return true;
        }
        let Some(next) = next_code else {
            return false;
        };
        let line = next.trim();
        let indent = indent_width(next);
        let branch = is_indent_branch(line);
        let mut frames = self.indent.clone();
        while let Some(top) = frames.last() {
            if indent > top.width {
                break;
            }
            if indent == top.width && top.kind == IndentFrameKind::If && branch {
                break;
            }
            frames.pop();
        }
        !frames.is_empty()
    }

    /// 喂入一行（自动 `trim`）。空行不改变状态。
    pub fn feed(&mut self, raw: &str) {
        let line = raw.trim();
        if line.is_empty() {
            return;
        }
        let indent = indent_width(raw);

        // 栈顶是叶子框时，只识别它自己的闭合标记。
        if let Some(top) = self.stack.last_mut() {
            match top {
                BlockFrame::Json { depth } => {
                    if line.ends_with('{') || line.ends_with('[') {
                        *depth += 1;
                    }
                    if line == "}" || line == "]" || line == "}," || line == "]," {
                        *depth -= 1;
                        if *depth <= 0 {
                            self.stack.pop();
                        }
                    }
                    return;
                }
                BlockFrame::Text { delim } => {
                    if line == *delim {
                        self.stack.pop();
                    }
                    return;
                }
                BlockFrame::Plain(kind) => {
                    if closes(*kind, line) {
                        self.stack.pop();
                        return;
                    }
                }
            }
        }

        // Nebula2 缩进块：反缩进到块头同层或更浅即收块；
        // `否则如果:` / `否则` 与所属 `如果:` 同缩进时保持该块开启。
        let branch = is_indent_branch(line);
        while let Some(top) = self.indent.last() {
            if indent > top.width {
                break;
            }
            if indent == top.width && top.kind == IndentFrameKind::If && branch {
                break;
            }
            self.indent.pop();
        }

        let Some(kind) = block_open(line) else {
            let in_match = self
                .indent
                .iter()
                .any(|f| f.kind == IndentFrameKind::Match && f.width < indent);
            if let Some(k) = indent_frame_kind(line, in_match) {
                self.indent.push(IndentFrame {
                    width: indent,
                    kind: k,
                });
            }
            return;
        };
        match kind {
            BlockKind::NewJson | BlockKind::VarNewJson => {
                self.stack.push(BlockFrame::Json { depth: 1 })
            }
            BlockKind::ValText => self.stack.push(BlockFrame::Text { delim: "\"\"\"" }),
            BlockKind::ValTextr => self.stack.push(BlockFrame::Text { delim: "'''" }),
            _ => self.stack.push(BlockFrame::Plain(kind)),
        }
    }
}

/// 判断闭合行是否配对指定框类型。
fn closes(kind: BlockKind, line: &str) -> bool {
    match kind {
        BlockKind::ValChain => line == "<<<",
        BlockKind::ValText => line == "\"\"\"",
        BlockKind::ValTextr => line == "'''",
        BlockKind::Json => line == "<JSON",
        _ => block_close(line) == Some(kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lex_assign_all_operators() {
        let cases = [
            ("a-:1", AssignOp::Dec, "a", "1"),
            ("a+:1", AssignOp::Inc, "a", "1"),
            ("a*:2", AssignOp::Mul, "a", "2"),
            ("a/:2", AssignOp::Div, "a", "2"),
            ("a:$:$函数$", AssignOp::ExecFunc, "a", "$函数$"),
            ("a:%:%b%", AssignOp::ExecVar, "a", "%b%"),
            ("a::%b%", AssignOp::RawText, "a", "%b%"),
            ("a:%b%", AssignOp::Value, "a", "%b%"),
        ];
        for (src, op, key, value) in cases {
            let t = lex_assign(src).unwrap_or_else(|| panic!("未识别：{}", src));
            assert_eq!(t.op, op, "{}", src);
            assert_eq!(t.key, key, "{}", src);
            assert_eq!(t.value, value, "{}", src);
        }
    }

    #[test]
    fn lex_assign_declarations() {
        // 隐式声明与 `let` 等价，`var` / `const` 记录声明种类。
        assert_eq!(lex_assign("a:1").unwrap().decl, Decl::None);
        assert_eq!(lex_assign("let a:1").unwrap().decl, Decl::Let);
        assert_eq!(lex_assign("var a:1").unwrap().decl, Decl::Var);
        assert_eq!(lex_assign("const a:1").unwrap().decl, Decl::Const);
        // 键名不含关键字前缀。
        let a = lex_assign("var 名字:%值%").unwrap();
        assert_eq!(a.key, "名字");
        assert_eq!(a.value, "%值%");
        // 声明式键允许内嵌 `%变量%` 动态段。
        let d = lex_assign("var AT%n%:%号%").unwrap();
        assert_eq!(d.key, "AT%n%");
        assert_eq!(d.value, "%号%");
        assert_eq!(d.decl, Decl::Var);
        // 非声明式键仍不接受 `%`。
        assert!(lex_assign("AT%n%:1").is_none());
        // 关键字后必须跟空格：`let:1` 是名为 `let` 的普通变量。
        let l = lex_assign("let:1").unwrap();
        assert_eq!(l.decl, Decl::None);
        assert_eq!(l.key, "let");
    }

    #[test]
    fn lex_assign_rejects_non_assignment() {
        assert!(lex_assign("普通文本").is_none());
        assert!(lex_assign("$调用 参数$").is_none());
        assert!(lex_assign("").is_none());
        // 变量名上限 32 字节。
        let long = "a".repeat(33);
        assert!(lex_assign(&format!("{}:值", long)).is_none());
        let ok = "a".repeat(32);
        assert!(lex_assign(&format!("{}:值", ok)).is_some());
    }

    #[test]
    fn trigger_prefix_parses_paren_params() {
        let (cat, class, param, name) = parse_trigger_prefix("[函数]演示(甲,乙=默认乙)");
        assert_eq!(cat, "函数");
        assert_eq!(class, "");
        assert_eq!(param, "甲,乙=默认乙");
        assert_eq!(name, "演示");

        // 参数括号位于传出变量与 ` #{` 之前。
        let (cat, class, param, name) = parse_trigger_prefix("[函数:玩家]设为(生命)->回执 #{");
        assert_eq!(cat, "函数");
        assert_eq!(class, "玩家");
        assert_eq!(param, "生命");
        assert_eq!(name, "设为->回执 #{");

        // 非函数类别不解析括号。
        let (cat, _, param, name) = parse_trigger_prefix("[内部]事件(测试)");
        assert_eq!(cat, "内部");
        assert_eq!(param, "");
        assert_eq!(name, "事件(测试)");

        // 旧写法已被识别为待报错，不再产出参数。
        let (_, _, param, _) = parse_trigger_prefix("[函数=2]名");
        assert_eq!(param, "");
        assert!(legacy_param_rule("[函数=2]名").is_some());
    }

    #[test]
    fn line_forms_are_classified() {
        assert_eq!(lex_line(""), LineForm::Blank);
        assert_eq!(lex_line("  // 注释"), LineForm::Comment);
        assert_eq!(lex_line("$引入 工具$"), LineForm::Import);
        assert_eq!(lex_line("$函数 参数$"), LineForm::Call);
        assert_eq!(lex_line("如果>%a%==1"), LineForm::BlockOpen(BlockKind::If));
        assert_eq!(lex_line("<如果"), LineForm::BlockClose(BlockKind::If));
        assert_eq!(
            lex_line("a:1"),
            LineForm::Assign(lex_assign("a:1").unwrap())
        );
        assert!(matches!(lex_line("[函数]名"), LineForm::EntryHead(_)));
    }

    #[test]
    fn head_line_covers_directives_imports_assignments_and_calls() {
        assert!(is_head_line("//@资源"));
        assert!(is_head_line("$引入 a$"));
        assert!(is_head_line("变量:$引入 a$"));
        assert!(!is_head_line("#引入=a"));
        assert!(is_head_line("a:1"));
        assert!(is_head_line("$执行词库 a$"));
        assert!(!is_head_line("// 普通注释"));
        assert!(!is_head_line("普通触发词"));
    }

    #[test]
    fn first_line_decides_head_mode_for_blank_free_files() {
        assert!(first_head_like_line(&["$引入 a$".to_string()]));
        assert!(first_head_like_line(&["a:1".to_string()]));
        assert!(first_head_like_line(&["循环>i=3".to_string()]));
        assert!(!first_head_like_line(&["触发词".to_string()]));
    }

    #[test]
    fn tracker_keeps_blank_inside_plain_blocks() {
        let mut t = BlockTracker::new();
        t.feed("如果>1==1");
        assert!(t.is_open());
        t.feed("甲");
        assert!(t.is_open());
        t.feed("<如果");
        assert!(!t.is_open());
    }

    #[test]
    fn tracker_handles_leaf_blocks() {
        // 文本框：只认同定界符。
        let mut t = BlockTracker::new();
        t.feed("a:\"\"\"");
        assert!(t.is_open());
        t.feed("正文");
        assert!(t.is_open());
        t.feed("\"\"\"");
        assert!(!t.is_open());

        // JSON 框：按花括号 / 方括号平衡。
        let mut t = BlockTracker::new();
        t.feed("a:{");
        assert!(t.is_open());
        t.feed("\"nested\": {");
        assert!(t.is_open());
        t.feed("}");
        assert!(t.is_open());
        t.feed("}");
        assert!(!t.is_open());
    }

    #[test]
    fn tracker_covers_all_block_kinds() {
        let cases = [
            ("如果>1==1", "<如果"),
            ("匹配>1", "<匹配"),
            ("循环>i=2", "<循环"),
            ("判断循环>1==1", "<循环"),
            ("死循环>", "<循环"),
            ("遍历>v=%a%", "<遍历"),
            ("JSON>a={}", "<JSON"),
            ("JSON>{", "}"),
            ("a:{", "}"),
            ("a:[", "]"),
            ("a:>>>", "<<<"),
            ("#:>>>", "<<<"),
            ("a:\"\"\"", "\"\"\""),
            ("a:'''", "'''"),
            ("执行函数>触发", "<函数"),
            ("a:测试>触发", "<测试"),
        ];
        for (open, close) in cases {
            let mut t = BlockTracker::new();
            t.feed(open);
            assert!(t.is_open(), "未开启：{}", open);
            t.feed("内容");
            assert!(t.is_open(), "内容不应关闭：{}", open);
            t.feed(close);
            assert!(!t.is_open(), "未关闭：{} / {}", open, close);
        }
    }

    #[test]
    fn blank_boundary_skips_block_internal_blanks() {
        let lines: Vec<String> = ["如果>1==1", "", "甲", "<如果", "", "[f]main"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(first_blank_outside_block(&lines), Some(4));
    }

    #[test]
    fn blank_boundary_ignores_block_comments() {
        let lines: Vec<String> = ["/*", "", "*/", "", "[f]main"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(first_blank_outside_block(&lines), Some(3));
    }
}
