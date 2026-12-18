use crate::util::scan_key_prefix_dyn;

// ── 内部规范化标记 ───────────────────────────────────────────────────────────
// 块头在归一化阶段会被改写成 `标记 + 头部`，闭合行改写成 `标记`。这些形态只在
// 引擎内部流转，用户源码里不出现；统一用 `\u{1}`（SOH）开头，与用户语法彻底隔离。
//
// 这些标记早期直接沿用旧语法的 `xxx>` / `<xxx` 写法（旧语法早已删除，标记却留了下来），
// 读代码时极易被误认为待清理的遗留代码；现已全部改成下面这套常量，与用户语法彻底隔离。

/// 匹配块：`匹配:表达式` → `MATCH_OPEN + 表达式`。
pub(crate) const MATCH_OPEN: &str = "\u{1}匹配";
/// 匹配块闭合。
pub(crate) const MATCH_CLOSE: &str = "\u{1}/匹配";
/// 匹配块的分支头前缀：`如果是:值`（裸 `如果是:` 为无条件 / 贯穿分支）。
pub(crate) const MATCH_CASE_HEAD: &str = "如果是:";
/// 变量名恰好叫 `匹配` 的赋值（`匹配:值`）：展开阶段已判定它不是匹配块，
/// 用它包住避免归一化阶段再次误判，归一化时还原成普通赋值行。
const MATCH_ASSIGN_OPEN: &str = "\u{1}匹配:";

/// `匹配:值` 同名赋值行（内部标记形态）的右侧文本；不是这种行时返回 None。
pub(crate) fn match_assign_rest(line: &str) -> Option<&str> {
    line.trim().strip_prefix(MATCH_ASSIGN_OPEN)
}

/// 循环框：`循环:头` → `LOOP_OPEN + 头`。
pub(crate) const LOOP_OPEN: &str = "\u{1}循环";
/// 循环框闭合（`条件循环` 也用它）。
pub(crate) const LOOP_CLOSE: &str = "\u{1}/循环";
/// 条件循环框头。
pub(crate) const FOREVER_OPEN: &str = "\u{1}条件循环";
/// 遍历框头。
pub(crate) const EACH_OPEN: &str = "\u{1}遍历";
/// 遍历框闭合。
pub(crate) const EACH_CLOSE: &str = "\u{1}/遍历";
/// 函数框头（`变量:[函数]`）。
pub(crate) const FUNC_OPEN: &str = "\u{1}函数";
/// 函数框闭合。
pub(crate) const FUNC_CLOSE: &str = "\u{1}/函数";
/// 报错捕获框头（`try=变量:`）。
pub(crate) const TRY_OPEN: &str = "\u{1}测试";
/// 报错捕获框闭合。
pub(crate) const TRY_CLOSE: &str = "\u{1}/测试";
/// 事务框头。
pub(crate) const TX_OPEN: &str = "\u{1}事务";
/// 事务框闭合。
pub(crate) const TX_CLOSE: &str = "\u{1}/事务";
/// `提交:` 块闭合。
pub(crate) const TX_COMMIT_CLOSE: &str = "\u{1}/提交";
/// `回滚 变量:` 块头。
pub(crate) const TX_ROLLBACK_OPEN: &str = "\u{1}回滚";
/// `回滚 变量:` 块闭合。
pub(crate) const TX_ROLLBACK_CLOSE: &str = "\u{1}/回滚";
/// `finally:` 块闭合。
pub(crate) const FINALLY_CLOSE: &str = "\u{1}/finally";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Func,
    Match,
    For,
    ForEach,
    VarNewJson,
    ValChain,
    ValText,
    ValTextr,
    Try,
    Finally,
    /// `事务: 连接表达式` 块。
    Tx,
    /// `提交:` 块（`事务:` 的同级兄弟块）。
    TxCommit,
    /// `回滚 变量:` 块（`事务:` 的同级兄弟块）。
    TxRollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Dec,
    Inc,
    /// `+::`：追加时值一律按纯文本存（不解析成 JSON 结构）。
    IncRawText,
    Mul,
    Div,
    RawText,
    Value,
    /// `:new $类名 参数...$`：实例化并赋给变量。
    New,
}

impl AssignOp {
    /// 内部操作码（`Instr` 序列化与 VM 快速路径使用；非源码语法）。
    pub fn v_type(self) -> i8 {
        match self {
            AssignOp::Dec => 1,
            AssignOp::Inc => 2,
            AssignOp::IncRawText => 9,
            AssignOp::RawText => 5,
            AssignOp::Value => 6,
            AssignOp::Mul => 7,
            AssignOp::Div => 8,
            AssignOp::New => 10,
        }
    }

    /// 算子原文（用于诊断与文档）。
    pub fn text(self) -> &'static str {
        match self {
            AssignOp::Dec => "-:",
            AssignOp::Inc => "+:",
            AssignOp::IncRawText => "+::",
            AssignOp::Mul => "*:",
            AssignOp::Div => "/:",
            AssignOp::RawText => "::",
            AssignOp::Value => ":",
            AssignOp::New => ":new",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decl {
    #[default]
    None,
    Let,
    Var,
    Const,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assign {
    pub key: String,
    pub op: AssignOp,
    pub value: String,
    pub decl: Decl,
    /// 声明式类型标注：`let 名=类型:值` 里的 `类型`；None 表示未标注。
    pub ty: Option<String>,
}

impl Assign {
    /// 兼容旧的 vType 编码。
    pub fn v_type(&self) -> i8 {
        self.op.v_type()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineForm {
    Blank,
    Comment,
    Import,
    Call,
    Assign(Assign),
    BlockOpen(BlockKind),
    BlockClose(BlockKind),
    EntryHead(EntryHead),
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryHead {
    pub category: String,
    pub class: String,
    pub param: String,
    pub name: String,
}

/// 词法分析一行源码。识别顺序与运行时一致： 空行 → 注释 → 引入 → 整行调用 → 块闭合 → 块开启 → 赋值 → 词条头 → 文本。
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
    if let Some(a) = lex_assign(t) {
        return LineForm::Assign(a);
    }
    if let Some(e) = parse_entry_head(t) {
        return LineForm::EntryHead(e);
    }
    LineForm::Text
}

/// 拆分行首的声明关键字：let / var / const （关键字后须跟一个空格）。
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

/// JSON 点路径成员赋值 `变量.字段:值` / `变量.字段::值`：返回变量名、字段路径、值起始下标与是否按字符串存。
///
/// 字段名只接受字母 / 数字 / 下划线，避免把普通文本里的点号误当成赋值。
/// `::` 对应 `$JSON设置文本`（值照常求值，只按字符串写入），`:` 对应 `$JSON设置`。
pub fn json_member_write_path(text: &str) -> Option<(&str, Vec<&str>, usize, bool)> {
    let colon = text.find(':')?;
    if colon <= 1 {
        return None;
    }
    let lhs = text[..colon].trim();
    let dot = lhs.find('.')?;
    let base = lhs[..dot].trim();
    if base.is_empty() {
        return None;
    }
    let mut path = Vec::new();
    for seg in lhs[dot + 1..].split('.') {
        let seg = seg.trim();
        if seg.is_empty() || !seg.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        path.push(seg);
    }
    if path.is_empty() {
        return None;
    }
    let str_ = text[colon..].starts_with("::");
    let value_at = if str_ { colon + 2 } else { colon + 1 };
    Some((base, path, value_at, str_))
}

/// JSON 点路径成员追加 `变量.字段+:值` / `变量.字段+::值`：
/// 返回变量名、字段路径、值起始下标与是否按字符串存。
///
/// `+:` 把值追加进字段数组（字段不存在时新建数组），`+::` 强制按文本追加。
pub fn json_member_append_path(text: &str) -> Option<(&str, Vec<&str>, usize, bool)> {
    let inc = text.find("+:")?;
    let lhs = text[..inc].trim();
    let dot = lhs.find('.')?;
    let base = lhs[..dot].trim();
    if base.is_empty() {
        return None;
    }
    let mut path = Vec::new();
    for seg in lhs[dot + 1..].split('.') {
        let seg = seg.trim();
        if seg.is_empty() || !seg.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        path.push(seg);
    }
    if path.is_empty() {
        return None;
    }
    let str_ = text[inc..].starts_with("+::");
    let value_at = if str_ { inc + 3 } else { inc + 2 };
    Some((base, path, value_at, str_))
}

/// 赋值行词法：变量名:值 / +:值 / +::值 / -:值 / *:值 / /:值 / ::值，以及声明式 let / var / const 前缀。
pub fn lex_assign(text: &str) -> Option<Assign> {
    if text.is_empty() {
        return None;
    }
    let (decl, body) = split_decl(text);
    // 声明式类型标注 `let 名=类型:值`：变量名在前，`=` 后是类型。
    if let Some(a) = split_typed_decl(decl, body) {
        return Some(a);
    }
    let mut i = scan_key_prefix_dyn(body, decl != Decl::None);
    // 多值赋值 `a,b,c:…`：逗号后紧跟纯变量名时并入键名，其余情况保持原扫描结果。
    if body.as_bytes().get(i) == Some(&b',') {
        let mut j = i;
        while body.as_bytes().get(j) == Some(&b',') {
            let k = scan_key_prefix_dyn(&body[j + 1..], false);
            if k == 0 {
                j = i;
                break;
            }
            j += 1 + k;
        }
        if j > i {
            i = j;
        }
    }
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
    } else if let Some(v) = rest.strip_prefix("+::") {
        (AssignOp::IncRawText, v)
    } else if let Some(v) = rest.strip_prefix("+:") {
        (AssignOp::Inc, v)
    } else if let Some(v) = rest.strip_prefix("*:") {
        (AssignOp::Mul, v)
    } else if let Some(v) = rest.strip_prefix("/:") {
        (AssignOp::Div, v)
    } else if let Some(v) = rest.strip_prefix("::") {
        (AssignOp::RawText, v)
    } else if let Some(v) = rest.strip_prefix(':') {
        (AssignOp::Value, v)
    } else {
        return None;
    };
    // `变量:new $类名 参数...$`：实例化并赋给变量。
    let (op, value) = match parse_new_assign_value(op, value) {
        Some(v) => (AssignOp::New, v),
        None => (op, value.to_string()),
    };
    // 多值赋值键必须是逗号分隔的纯变量名：右值整段 `$调用$` 时按 JSON 数组解构
    // （`a,b,c:$函数$`），其余右值同值多赋（`a,b,c:0`）。
    if key.contains(',') {
        let keys_ok = key.split(',').all(|k| {
            let k = k.trim();
            !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if op != AssignOp::Value || !keys_ok {
            return None;
        }
    }
    // 类型标注只作用于声明式的普通赋值；隐式赋值 `a:..."` 保持原语义。
    Some(Assign {
        key,
        op,
        value,
        decl,
        ty: None,
    })
}

/// `.变量:值` 形式的库作用域赋值：剥掉前导点后按普通赋值解析（只认隐式赋值，不含成员路径）。
pub fn lex_dot_assign(text: &str) -> Option<Assign> {
    let body = text.strip_prefix('.')?;
    let a = lex_assign(body)?;
    if a.decl != Decl::None || a.ty.is_some() || !crate::value::is_static_var_name(&a.key) {
        return None;
    }
    Some(a)
}

/// 识别 `new $类名 参数...$` 右值：返回整段 `$...$`（运行期按普通调用切分参数）。
fn parse_new_assign_value(op: AssignOp, value: &str) -> Option<String> {
    if op != AssignOp::Value {
        return None;
    }
    let rest = value.trim_start().strip_prefix("new")?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let call = rest.trim();
    if call.len() < 3 || !call.starts_with('$') {
        return None;
    }
    // 必须恰好是一整段调用：实参不支持嵌套 `$...$`，闭合 `$` 必须在末尾。
    if crate::interp::find_call_close(call, 0) != Some(call.len() - 1) {
        return None;
    }
    Some(call.to_string())
}

/// `open` 处的 `$` 是否是 `key:new $类名 参数...$` 的构造段开头。
pub fn is_new_ctor_open(text: &str, open: usize) -> bool {
    if text.as_bytes().get(open) != Some(&b'$') {
        return false;
    }
    let before = &text[..open];
    if !before.ends_with(' ') && !before.ends_with('\t') {
        return false;
    }
    let Some(head) = before.trim_end().strip_suffix("new") else {
        return false;
    };
    head.trim_end().ends_with(':')
}

/// `key:new $类名 参数...$` 里构造段开头 `$` 的字节下标；静态扫描用于跳过构造段。
pub fn new_ctor_open(text: &str) -> Option<usize> {
    let mut from = 0usize;
    while let Some(rel) = text[from..].find('$') {
        let pos = from + rel;
        if is_new_ctor_open(text, pos) {
            return Some(pos);
        }
        from = pos + 1;
    }
    None
}

/// 原始字面量：整段必须恰好是一个 `r"..."` / `r'...'`。
///
/// 内容不做 `%变量%` / `$函数$` / `[...]` 求值，也不参与三目拆分。
/// 只还原 `\<定界符>` 与 `\\`，其它反斜杠原样保留（正则 `\d` 不需要改写）。
pub fn parse_raw_literal(text: &str) -> Option<String> {
    let t = text.trim();
    let (content, end) = parse_raw_literal_at(t, 0)?;
    (end == t.len()).then_some(content)
}

/// 从 `start`（指向 `r`）解析原始字面量，返回（内容，结束后的字节下标）。
pub fn parse_raw_literal_at(s: &str, start: usize) -> Option<(String, usize)> {
    if s.as_bytes().get(start) != Some(&b'r') {
        return None;
    }
    let quote = s[start + 1..].chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut i = start + 1 + quote.len_utf8();
    let mut out = String::new();
    while i < s.len() {
        let ch = s[i..].chars().next()?;
        if ch == '\\' {
            if let Some(next) = s[i + 1..].chars().next() {
                if next == quote || next == '\\' {
                    out.push(next);
                    i += 1 + next.len_utf8();
                    continue;
                }
            }
            out.push('\\');
            i += 1;
            continue;
        }
        if ch == quote {
            return Some((out, i + ch.len_utf8()));
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

/// 拆分声明式类型标注赋值：`文本`=`名称:内容` → 变量 `名称`、类型 `文本`、值 `内容`。
///
/// 只认第一个顶层 `=`：变量名在前，`=` 后是类型与值（用第一个顶层 `:` 分隔）。
/// 省略声明关键字（`名=类型:值`）等价 `let 名=类型:值`；`=` 前不是纯变量名、
/// 或 `=` 后解析不出类型（含 `@结构体` 引用）时返回 None，交回普通赋值解析。
fn split_typed_decl(decl: Decl, body: &str) -> Option<Assign> {
    let (key, rest) = crate::inputs::split_once_top_level(body, '=')?;
    let key = key.trim();
    if key.is_empty() || scan_key_prefix_dyn(key, true) != key.len() {
        return None;
    }
    let (ty, value) = match crate::inputs::split_once_top_level(rest, ':') {
        Some((ty, value)) => (ty.trim(), value),
        // 省略关键字时只认带值的 `名=类型:值`，避免把 `名=类型` 这类文本行吞成赋值。
        None if decl == Decl::None => return None,
        None => (rest.trim(), ""),
    };
    if ty.is_empty() || !crate::types::is_type_expr(ty) {
        return None;
    }
    // 动态键名（`let AT%n%=整数:值`）不做类型检查。
    let ty = crate::value::is_static_var_name(key).then(|| ty.to_string());
    Some(Assign {
        key: key.to_string(),
        op: AssignOp::Value,
        value: value.to_string(),
        decl: if decl == Decl::None { Decl::Let } else { decl },
        ty,
    })
}

/// 判断整行是否为一个 $函数 … $ 调用（形如 $执行词库 xxx main$）。
pub fn is_call_line(line: &str) -> bool {
    line.len() > 2 && line.starts_with('$') && line.ends_with('$')
}

/// 解析触发词行首的 [] 前缀。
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
        "@" => category = "装饰器".to_string(),
        _ => {}
    }
    let (name, param) = if matches!(
        category.as_str(),
        "函数"
            | "公开函数"
            // 显式私有函数已移除；保留拆分只为让旧写法被识别并报一条「已移除」错误。
            | "私有函数"
            | "广播函数"
            | "装饰器"
            // `[变量]名`：读取 `%名%` 时执行正文的惰性变量。
            | "变量"
            | "公开变量"
            // `[静态函数]` 已移除；保留拆分只为让旧写法被识别并报一条「已移除」错误。
            | "静态函数"
            | "类型函数"
            | "公开类型函数"
            | "测试"
            | "JSON"
            | "公开JSON"
    ) {
        split_param_suffix(rest)
    } else {
        (rest.to_string(), String::new())
    };
    (category, class, param, name)
}

/// 找到函数头尾部 `=> 类型` 标注里 `=>` 的字节区间。
///
/// 只认顶层（引号、圆括号、方括号、花括号之外）的 `=>`：参数默认值里的
/// `=>`、`>=` 与单个 `=` 都不会被当成返回类型标注。
fn find_return_annotation(s: &str) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if let Some(q) = quote {
            if c == '\\' {
                it.next();
                continue;
            }
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' | '（' | '【' | '｛' => depth += 1,
            ')' | ']' | '}' | '）' | '】' | '｝' => depth -= 1,
            '=' if depth == 0 => {
                if let Some((_, '>')) = it.peek() {
                    return Some((i, i + 2));
                }
            }
            _ => {}
        }
    }
    None
}

/// 拆分函数头尾部的返回类型标注 `=> 类型`。
///
/// 返回（去掉标注的函数头, 类型原文）。没有标注时类型为 `None`；
/// `=>` 后为空时返回 `Some("")`，由调用方报「缺少返回类型」。
pub fn split_return_annotation(line: &str) -> (String, Option<String>) {
    let trimmed = line.trim_end();
    match find_return_annotation(trimmed) {
        Some((i, j)) => {
            let head = trimmed[..i].trim_end();
            let ty = trimmed[j..].trim();
            (head.to_string(), Some(ty.to_string()))
        }
        None => (trimmed.to_string(), None),
    }
}

/// 拆分函数名尾部的泛型声明：`取首<T, U>` → (`取首`, [`T`, `U`])。
///
/// 只有完整闭合、每项都是合法类型变量时才拆；否则原样返回，保持旧名称语义。
pub fn split_type_params(name: &str) -> (String, Vec<String>) {
    let t = name.trim_end();
    let Some(head) = t.strip_suffix('>') else {
        return (name.to_string(), Vec::new());
    };
    let Some(open) = head.rfind('<') else {
        return (name.to_string(), Vec::new());
    };
    let base = head[..open].trim_end();
    if base.is_empty() {
        return (name.to_string(), Vec::new());
    }
    let mut vars: Vec<String> = Vec::new();
    for part in head[open + 1..].split(',') {
        let p = part.trim();
        if !crate::types::valid_type_var(p) {
            return (name.to_string(), Vec::new());
        }
        if !vars.iter().any(|v| v == p) {
            vars.push(p.to_string());
        }
    }
    if vars.is_empty() {
        return (name.to_string(), Vec::new());
    }
    (base.to_string(), vars)
}

/// 拆出函数头里的名称与参数：名称是第一个词，其余空格分隔的词是参数。
///
/// 参数列表不用括号；`名称(参数)` 会被当成名称的一部分。
pub(crate) fn split_param_suffix(rest: &str) -> (String, String) {
    let (rest_clean, _) = split_return_annotation(rest);
    let body = rest_clean.trim_start();
    // 泛型声明可以带空格：`名称<T, U> 参数`。只在 `<` 属于名称时整体并入名称。
    if let Some(open) = body.find('<') {
        if !body[..open].contains(char::is_whitespace) {
            if let Some(close) = body[open + 1..].find('>') {
                let end = open + 1 + close + 1;
                return (
                    body[..end].trim_end().to_string(),
                    body[end..].trim().to_string(),
                );
            }
        }
    }
    let mut parts = body.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("").trim_end();
    let param = parts.next().unwrap_or("").trim();
    (name.to_string(), param.to_string())
}

/// 判断一行是否为词条定义行（[函数]名 参数1 参数2 / [内部]名 / [函数:类]名 等）。
pub fn parse_entry_head(line: &str) -> Option<EntryHead> {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return None;
    }
    let (category, class, param, name) = parse_trigger_prefix(t);
    // `[装饰器:变量名]名称` 的冒号段是函数指针变量名，不是类名。
    let class = if category == "装饰器" {
        String::new()
    } else {
        class
    };
    if category == "函数"
        || category == "公开函数"
        || category == "内部"
        || category == "测试"
        || category == "广播函数"
        || category == "装饰器"
        || category == "变量"
        || category == "公开变量"
        || category == "JSON"
        || category == "公开JSON"
        // 机器人事件词条：`[系统]启动` / `[群事件]…` / `[按钮事件]…` / `[菜单事件]…`。
        || category == "系统"
        || category == "群事件"
        || category == "按钮事件"
        || category == "菜单事件"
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

/// 是否为词条定义行（[parse_entry_head] 的布尔形态）。
pub fn is_entry_definition_line(line: &str) -> bool {
    parse_entry_head(line).is_some()
}

/// 词条的可调用名称：顶层 `[函数]` / `[公开函数]` 支持 `主名|别名…`，其余类别只用原名。
pub fn entry_names(head: &EntryHead) -> Vec<&str> {
    if head.class.is_empty() && matches!(head.category.as_str(), "函数" | "公开函数") {
        let names: Vec<&str> = head
            .name
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !names.is_empty() {
            return names;
        }
    }
    vec![head.name.as_str()]
}

/// 任意 `[类别]名称` 形式的词条头（不做类别白名单）。
///
/// 只用于「文件第一行就是词条头」这类位置提示：`parse_entry_head` 只认内置类别，
/// 自定义类别（如 `[我的事件]上线`）在语法层不算词条头，但同样会被并入头部脚本。
/// `[1,2]` / `[注]` 这种没有名称的行不算。
pub fn is_any_entry_head_line(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return false;
    }
    let Some(end) = t.find(']') else {
        return false;
    };
    if end <= 1 {
        return false;
    }
    let tag = &t[1..end];
    if tag
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ',' | ' ' | '-' | '~'))
    {
        return false;
    }
    !t[end + 1..].trim().is_empty()
}

/// 该行是否会被语法层识别为块头 / 词条头。
///
/// 覆盖缩进块、文本框、`如果:` 系列分支、匹配分支与 `[...]` 词条头，供语法清单
/// （`grammar::spec`）与实现做一致性校验，也便于工具链判断一行是否为头部。
pub fn recognizes_head(line: &str) -> bool {
    let line = line.trim();
    block_open(line).is_some()
        || parse_entry_head(line).is_some()
        || python_if_header(line).is_some()
        || is_bare_if(line)
        || python_elif_header(line).is_some()
        || python_else_header(line).is_some()
        || is_match_branch_head(line)
}

/// 解析引入行：变量:$引入 目标$ / $引入 目标$。
/// 返回（实例变量名, 目标）；变量名为空表示不写值的引入。
pub fn parse_import_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let parse_target = |rest: &str| -> Option<String> {
        let inner = rest.strip_prefix("$引入 ")?.strip_suffix('$')?.trim();
        if inner.is_empty() {
            return None;
        }
        Some(inner.to_string())
    };
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let name = line[..idx].trim();
            let rest = line[idx + 1..].trim();
            if valid_import_alias(name) && rest.starts_with("$引入 ") && rest.ends_with('$') {
                if let Some(target) = parse_target(rest) {
                    return Some((name.to_string(), target));
                }
            }
        }
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        if let Some(target) = parse_target(line) {
            return Some((String::new(), target));
        }
    }
    None
}

/// 自动模块名必须能作为变量/类名使用：非空，不含空白与语法结构字符。
pub fn valid_import_alias(alias: &str) -> bool {
    !alias.is_empty()
        && !alias.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '$' | '%' | ':' | '#' | '/' | '\\' | '.' | '[' | ']' | '{' | '}' | '"' | '\''
                )
        })
}

/// 文本块开启行的修饰符解析结果。
pub struct TextBlockModifiers {
    /// 开启行含 `!`：按公共缩进前缀去掉正文缩进。
    pub dedent: bool,
    /// 开启行含 `r`：强制原文（不插值）。
    pub raw: bool,
    /// 去掉修饰符后的开启行（运行时据此解析变量名 / 行间分隔符）。
    pub clean: String,
}

/// 解析文本块开启行中紧跟定界符的修饰符：`!` 去缩进、`r` 强制原文。
///
/// 修饰符可连写、顺序任意；`\!` / `\r` 用于让行间分隔符以这两个字符开头
/// （反斜杠被吃掉，不作为分隔符内容）。
pub fn text_block_modifiers(line: &str, delim: &str) -> Option<TextBlockModifiers> {
    let pos = line.find(delim)?;
    let rest = &line[pos + delim.len()..];
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    let mut dedent = false;
    let mut raw = false;
    while i < bytes.len() {
        match bytes[i] {
            b'!' => {
                dedent = true;
                i += 1;
            }
            b'r' => {
                raw = true;
                i += 1;
            }
            b'\\' if i + 1 < bytes.len() && matches!(bytes[i + 1], b'!' | b'r') => {
                i += 1;
                break;
            }
            _ => break,
        }
    }
    Some(TextBlockModifiers {
        dedent,
        raw,
        clean: format!("{}{}{}", &line[..pos], delim, &rest[i..]),
    })
}

/// 识别「框开启」行，返回框类型。
pub fn block_open(line: &str) -> Option<BlockKind> {
    // Nebula2 canonical 头（缩进归一化之前也能被语法检查识别）。
    if line.starts_with("匹配:") {
        return Some(BlockKind::Match);
    }
    if let Some((canonical, _)) = indent_loop_header(line) {
        return Some(if canonical.starts_with(EACH_OPEN) {
            BlockKind::ForEach
        } else {
            BlockKind::For
        });
    }
    if python_block_header(line).is_some() {
        return Some(BlockKind::Try);
    }
    if line == "finally:" {
        return Some(BlockKind::Finally);
    }
    if is_tx_header(line) {
        return Some(BlockKind::Tx);
    }
    if line == "提交:" {
        return Some(BlockKind::TxCommit);
    }
    if line.starts_with(TX_ROLLBACK_OPEN) || tx_rollback_var(line).is_some() {
        return Some(BlockKind::TxRollback);
    }
    if let Some(pos) = line.find(":[函数]") {
        // `变量:[函数]` 开框；`]` 后面是命名参数（`变量:[函数]甲 乙`）。
        if pos > 0 {
            return Some(BlockKind::Func);
        }
    }
    if let Some(pos) = line.find(":[函数") {
        if pos > 0 && line.trim_end().ends_with(']') {
            return Some(BlockKind::Func);
        }
    }
    if line.len() > MATCH_OPEN.len() && line.starts_with(MATCH_OPEN) {
        return Some(BlockKind::Match);
    }
    // 归一化后的内部循环头（编译 / IR 阶段使用）。
    if line.starts_with(FOREVER_OPEN) || line.starts_with(LOOP_OPEN) {
        return Some(BlockKind::For);
    }
    if line.starts_with(EACH_OPEN) {
        return Some(BlockKind::ForEach);
    }
    if line.starts_with("\"\"\"") {
        return Some(BlockKind::ValText);
    }
    if line.starts_with("'''") {
        return Some(BlockKind::ValTextr);
    }
    if line == "#:>>>" {
        return Some(BlockKind::ValChain);
    }

    let assign = lex_assign(line)?;
    if assign.op != AssignOp::Value {
        return None;
    }
    if !assign.key.is_empty() {
        if assign.value.starts_with(FUNC_OPEN) {
            return Some(BlockKind::Func);
        }
        if assign.value.starts_with(TRY_OPEN) {
            return Some(BlockKind::Try);
        }
    }
    match assign.value.as_str() {
        "{" | "[" => {
            if !assign.key.contains('.') {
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
    if line == MATCH_CLOSE {
        return Some(BlockKind::Match);
    }
    if line == FUNC_CLOSE {
        return Some(BlockKind::Func);
    }
    if line == LOOP_CLOSE {
        return Some(BlockKind::For);
    }
    if line == EACH_CLOSE {
        return Some(BlockKind::ForEach);
    }
    if line == TRY_CLOSE {
        return Some(BlockKind::Try);
    }
    if line == FINALLY_CLOSE {
        return Some(BlockKind::Finally);
    }
    if line == TX_CLOSE {
        return Some(BlockKind::Tx);
    }
    if line == TX_COMMIT_CLOSE {
        return Some(BlockKind::TxCommit);
    }
    if line == TX_ROLLBACK_CLOSE {
        return Some(BlockKind::TxRollback);
    }
    None
}

/// 判断一行是否为事务块头：`事务: 连接表达式`（归一化后也可能是 `事务>表达式`）。
fn is_tx_header(line: &str) -> bool {
    line.starts_with("事务:") || (line.starts_with(TX_OPEN) && line.len() > TX_OPEN.len())
}

/// 取 `回滚 变量:` / `回滚>变量` 里的错误变量名；缺少变量名时返回 None。
///
/// 归一化后的块头是 `\u{1}回滚变量`（没有空格和冒号），源码原文则是
/// `回滚 变量:` / `回滚>变量`，两种形式都要能取到变量名；原文仍要求冒号，
/// 避免把以「回滚 」开头的普通输出行误判成块头。
pub(crate) fn tx_rollback_var(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(TX_ROLLBACK_OPEN) {
        let name = rest.trim();
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return None;
        }
        return Some(name);
    }
    let rest = line.strip_prefix("回滚")?;
    let name = if let Some(r) = rest.strip_prefix('>') {
        r.trim()
    } else {
        rest.strip_prefix(' ')?.trim().strip_suffix(':')?
    };
    let name = name.trim_end_matches(':').trim();
    if name.is_empty() || name.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(name)
}

/// 取一行行首缩进宽度（空格计 1，制表符计 4）。
fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// 取行首连续空格 / 制表符。
fn leading_ws(line: &str) -> &str {
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    &line[..n]
}

/// 两个行首空白串的公共字节前缀长度（空格 / 制表符按字面比较）。
fn common_ws_len(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// 文本块去缩进量：所有非空正文行行首空白的公共前缀；
/// 结束定界符有缩进时也参与（顶格的结束定界符不约束正文）。
fn text_block_dedent_len(lines: &[(i64, String)], close_indent: &str) -> usize {
    let mut base: Option<&str> = None;
    for (_, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        let ws = leading_ws(line);
        base = Some(match base {
            Some(b) => &b[..common_ws_len(b, ws)],
            None => ws,
        });
        if base == Some("") {
            return 0;
        }
    }
    if !close_indent.is_empty() {
        base = Some(match base {
            Some(b) => &b[..common_ws_len(b, close_indent)],
            None => close_indent,
        });
    }
    base.map(str::len).unwrap_or(0)
}

/// 去掉一行开头的 len 字节公共缩进；空白行统一为空、其余行去尾部空白。
fn dedent_text_line(line: &str, len: usize) -> String {
    if line.trim().is_empty() {
        return String::new();
    }
    let rest = if len <= line.len() {
        &line[len..]
    } else {
        line
    };
    rest.trim_end().to_string()
}

#[derive(Debug, Clone)]
pub struct IndentIssue {
    pub line: i64,
    pub text: String,
}

/// 归一化后的 try 框头 `try:变量` 取出变量名（错误信息写入该变量）。
pub(crate) fn indent_try_key(line: &str) -> Option<String> {
    let key = line.strip_prefix("try:")?.trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// 判断块头：只接受 `如果:条件`（条件后不再写结尾冒号）。
pub(crate) fn python_if_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("如果:")?;
    let cond = rest.trim();
    if cond.is_empty() || cond.ends_with(':') {
        return None;
    }
    Some(format!("如果:{cond}"))
}

/// 无条件判断块头：裸 `如果:`（空条件恒真）。
pub(crate) fn is_bare_if(line: &str) -> bool {
    line == "如果:"
}

/// 分支头：只接受 `否则如果:条件`（条件后不再写结尾冒号）。
pub(crate) fn python_elif_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("否则如果:")?;
    let cond = rest.trim();
    if cond.is_empty() || cond.ends_with(':') {
        return None;
    }
    Some(format!("否则如果:{cond}"))
}

/// 默认分支头：只认 `否则`（`否则:` 已移除）。
pub(crate) fn python_else_header(line: &str) -> Option<&'static str> {
    (line == "否则").then_some("否则")
}

/// 块头归一化：`try=变量:` → `try:变量`。
pub(crate) fn python_block_header(line: &str) -> Option<String> {
    let rest = line.strip_prefix("try=")?;
    let head = rest.strip_suffix(':')?.trim();
    (!head.is_empty()).then(|| format!("try:{head}"))
}

/// 剥掉循环框头的作用域声明前缀，返回（是否 var 模式, 去掉前缀后的行）。
fn split_loop_decl(line: &str) -> (bool, &str) {
    if let Some(rest) = line.strip_prefix("var ") {
        (true, rest)
    } else if let Some(rest) = line.strip_prefix("let ") {
        (false, rest)
    } else {
        (false, line)
    }
}

/// 循环类框头的归一化形式：`循环:头` / `遍历:头` / `条件循环:条件`；
/// `var ` 前缀写成 `LOOP_OPEN + var 头`（变量回写外层作用域），`let ` 与默认一致。
/// 头后不再写结尾冒号（`循环:3:` 返回 None）。
/// `条件循环:` 只留裸头（无限循环）与条件（while）；`条件循环:标识符` 的计数写法已移除。
pub(crate) fn indent_loop_header(line: &str) -> Option<(String, &'static str)> {
    let (var_mode, line) = split_loop_decl(line);
    let mark = if var_mode { "var " } else { "" };
    if let Some(head) = line.strip_prefix("循环:") {
        let head = head.trim();
        if !head.is_empty() && !head.ends_with(':') {
            return Some((format!("{LOOP_OPEN}{mark}{head}"), LOOP_CLOSE));
        }
    }
    if let Some(head) = line.strip_prefix("遍历:") {
        let head = head.trim();
        if !head.is_empty() && !head.ends_with(':') {
            return Some((format!("{EACH_OPEN}{mark}{head}"), EACH_CLOSE));
        }
    }
    if let Some(head) = line.strip_prefix("条件循环:") {
        let head = head.trim();
        if !head.ends_with(':') {
            return Some((format!("{FOREVER_OPEN}{mark}{head}"), LOOP_CLOSE));
        }
    }
    None
}

/// 可控异步 + 函数框块：`异步=变量:[函数]` … `结束`。
///
/// 返回（任务变量名, `[函数]` 后面的参数文本）；不是该写法时返回 None。
/// 与单行 `异步=变量:语句` 不同，这里按块收正文，创建的是「函数框任务」。
pub fn async_func_header(line: &str) -> Option<(String, String)> {
    let rest = line.trim().strip_prefix("异步=")?;
    let (name, body) = rest.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let params = body.trim().strip_prefix("[函数]")?.trim();
    Some((name.to_string(), params.to_string()))
}

/// 丢弃句柄的匿名任务块：`_#:[函数]` … `结束`；返回 `[函数]` 后面的参数文本。
/// 任务创建后立即执行、不保留句柄，任务体不打印结果。
pub fn discard_async_func_header(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("_#:")?.trim();
    let params = rest
        .strip_prefix("[函数]")
        .or_else(|| rest.strip_prefix(FUNC_OPEN))?;
    Some(params.trim().to_string())
}

/// 可控异步：`异步=变量:语句` / `异步=变量:函数名` 把任务对象存进变量，执行由对象方法触发。
/// `=` 前只认类型关键字 `异步`；任务体直接写语句，不再带 `#:` 前缀。
pub(crate) fn indent_async_assign(line: &str) -> Option<String> {
    // `异步=变量:[函数] … 结束` 是块头，不能按单行任务体展开。
    if async_func_header(line).is_some() {
        return None;
    }
    let rest = line.strip_prefix("异步=")?;
    let (name, body) = rest.split_once(':')?;
    let name = name.trim();
    let body = body.trim();
    if body.is_empty() || body.starts_with("#:") {
        return None;
    }
    // 裸函数名按调用处理，其余内容原样作为任务体。
    let body = if is_bare_name(body) {
        format!("${body}$")
    } else {
        body.to_string()
    };
    if !is_bare_name(name) {
        return None;
    }
    Some(format!("{name}:#: {body}"))
}

/// 裸标识符：字母 / 数字 / 下划线 / 中文，且不以数字开头。
fn is_bare_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// 函数框头 `[函数]` 之后的内容：泛型声明、命名参数、`=> 返回类型`。
pub struct FuncBoxHeader {
    pub type_params: Vec<String>,
    pub params: String,
    pub ret: Option<String>,
}

/// 解析函数框头 `[函数]<T> 甲 乙=默认值 => 类型` 的后半段（不含 `[函数]` 本身）。
///
/// `ret` 为 `Some("")` 表示写了 `=>` 但缺少类型，由调用方报错。
pub fn parse_func_box_header(rest: &str) -> FuncBoxHeader {
    let (head, ret) = split_return_annotation(rest.trim());
    let mut head = head.trim().to_string();
    let mut type_params: Vec<String> = Vec::new();
    if let Some(after) = head.strip_prefix('<') {
        if let Some(close) = after.find('>') {
            let mut vars: Vec<String> = Vec::new();
            let mut ok = true;
            for part in after[..close].split(',') {
                let p = part.trim();
                if p.is_empty() || !crate::types::valid_type_var(p) {
                    ok = false;
                    break;
                }
                if !vars.iter().any(|v| v == p) {
                    vars.push(p.to_string());
                }
            }
            if ok && !vars.is_empty() {
                type_params = vars;
                head = after[close + 1..].trim().to_string();
            }
        }
    }
    FuncBoxHeader {
        type_params,
        params: head.trim().to_string(),
        ret,
    }
}

/// Nebula2 下的函数框头：变量:[函数] → 变量:FUNC_OPEN。
///
/// `[函数]` 后面直接写的名字都是命名参数（`变量:[函数]甲 乙=默认值`），
/// 与函数头的参数规则一致，保留在内部标记后面供解释器解析。
pub(crate) fn indent_func_header(line: &str) -> Option<String> {
    if let Some(a) = lex_assign(line) {
        if a.op != AssignOp::Value || a.key.is_empty() {
            return None;
        }
        let rest = a.value.trim().strip_prefix("[函数]")?.trim();
        if rest.is_empty() {
            return Some(format!("{}:{FUNC_OPEN}", a.key));
        }
        return Some(format!("{}:{FUNC_OPEN} {rest}", a.key));
    }
    None
}

/// 按缩进关闭帧：缩进不小于 floor 的块由内向外关闭。判断帧插入 如果尾， 其余帧插入其开启时记录的闭合行（`MATCH_CLOSE` / `TRY_CLOSE` / `LOOP_CLOSE` / `EACH_CLOSE` / `FUNC_CLOSE`）。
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

/// `结束` 风格块语法的叶子复制状态（文本框 / 原样 JSON / 值链）。
enum LeafCopy {
    Text(&'static str),
    Json(i32),
    Chain,
}

impl LeafCopy {
    fn closed(&mut self, t: &str) -> bool {
        match self {
            LeafCopy::Text(delim) => t == *delim,
            LeafCopy::Json(depth) => {
                if t.ends_with('{') || t.ends_with('[') {
                    *depth += 1;
                }
                if matches!(t, "}" | "]" | "}," | "],") {
                    *depth -= 1;
                }
                *depth <= 0 && (t == "}" || t == "]")
            }
            LeafCopy::Chain => t == "<<<",
        }
    }
}

/// 识别叶子块的开启行（文本框 / 原样 JSON / 值链）。
fn leaf_open(t: &str) -> Option<LeafCopy> {
    if t.starts_with("\"\"\"") {
        return Some(LeafCopy::Text("\"\"\""));
    }
    if t.starts_with("'''") {
        return Some(LeafCopy::Text("'''"));
    }
    if t == "#:>>>" {
        return Some(LeafCopy::Chain);
    }
    let a = lex_assign(t)?;
    if a.op != AssignOp::Value || a.key.contains('.') {
        return None;
    }
    if a.value.starts_with("\"\"\"") {
        return Some(LeafCopy::Text("\"\"\""));
    }
    if a.value.starts_with("'''") {
        return Some(LeafCopy::Text("'''"));
    }
    if a.value == ">>>" {
        return Some(LeafCopy::Chain);
    }
    if a.value == "{" || a.value == "[" {
        return Some(LeafCopy::Json(1));
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndKind {
    If,
    Match,
    Loop,
    ForEach,
    Try,
    Finally,
    Func,
    Tx,
    TxCommit,
    TxRollback,
}

/// 识别需要 `结束` 收尾的块头。
fn end_block_header(t: &str) -> Option<EndKind> {
    if python_if_header(t).is_some() || is_bare_if(t) {
        return Some(EndKind::If);
    }
    if t.starts_with("匹配:") {
        return Some(EndKind::Match);
    }
    if let Some((canonical, _)) = indent_loop_header(t) {
        return Some(if canonical.starts_with(EACH_OPEN) {
            EndKind::ForEach
        } else {
            EndKind::Loop
        });
    }
    if python_block_header(t).is_some() {
        return Some(EndKind::Try);
    }
    if t == "finally:" {
        return Some(EndKind::Finally);
    }
    if indent_func_header(t).is_some()
        || async_func_header(t).is_some()
        || discard_async_func_header(t).is_some()
    {
        return Some(EndKind::Func);
    }
    if is_tx_header(t) {
        return Some(EndKind::Tx);
    }
    if t == "提交:" {
        return Some(EndKind::TxCommit);
    }
    if tx_rollback_var(t).is_some() || (t.starts_with("回滚 ") && t.trim_end().ends_with(':')) {
        return Some(EndKind::TxRollback);
    }
    None
}

/// 供 `.wn` 静态检查：块头是否为判断块（不是块头时返回 None）。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn end_block_is_if(line: &str) -> Option<bool> {
    end_block_header(line).map(|kind| kind == EndKind::If)
}

/// `匹配:` 后面带表达式的行（排除裸 `匹配:` 与内部标记）。
fn match_open_text(t: &str) -> bool {
    t.len() > "匹配:".len() && t.starts_with("匹配:")
}

/// 匹配块的分支头：`如果是:值` / 裸 `如果是:` / `否则`。
fn is_match_branch_head(t: &str) -> bool {
    t.starts_with(MATCH_CASE_HEAD) || python_else_header(t).is_some()
}

/// 闭合行判断，兼容展开阶段写出的 `// 如果尾` / `// 结束` 注释形态。
fn is_close_line(t: &str, keyword: &str) -> bool {
    close_repeat(t, keyword).is_some()
        || t.strip_prefix("//")
            .is_some_and(|rest| close_repeat(rest.trim(), keyword).is_some())
}

/// `匹配:表达式` 是匹配块头，还是变量名恰好叫 `匹配` 的普通赋值。
///
/// 匹配块的第一条有效行必须是分支头；且该分支头不能被同缩进的 `如果尾` 闭合——
/// 同缩进的 `如果尾` 说明它是普通判断块，`匹配:` 行只是赋值（例如 `匹配:$正则 ...$`）。
pub(crate) fn is_match_block_header(lines: &[String], idx: usize) -> bool {
    let Some(raw) = lines.get(idx) else {
        return false;
    };
    let t = raw.trim();
    if !match_open_text(t) {
        return false;
    }
    let header_indent = indent_width(raw);
    let mut branch_indent: Option<usize> = None;
    for (j, line) in lines.iter().enumerate().skip(idx + 1) {
        let nt = line.trim();
        if nt.is_empty() {
            // 空行后（允许夹注释）紧跟词条头时，当前词条与未闭合的匹配块在这里隐式收尾；
            // 不能继续向后扫描，否则会把下一个函数里的同缩进 `如果尾` 误当成这里的分支闭合。
            if next_code_line(lines, j + 1).is_some_and(is_any_entry_head_line) {
                return branch_indent.is_some();
            }
            continue;
        }
        let ind = indent_width(line);
        match branch_indent {
            None => {
                if nt.starts_with("//") {
                    continue;
                }
                if ind < header_indent || !is_match_branch_head(nt) {
                    return false;
                }
                branch_indent = Some(ind);
            }
            Some(base) => {
                if is_close_line(nt, "如果尾") {
                    if ind == base {
                        return false;
                    }
                    continue;
                }
                if is_close_line(nt, "结束") {
                    if ind <= base {
                        return true;
                    }
                    continue;
                }
                if nt.starts_with("//") {
                    continue;
                }
                if ind < base {
                    return true;
                }
            }
        }
    }
    branch_indent.is_some()
}

/// 判断分支行是否属于当前 `如果:` 块（`否则如果:` / `否则`）。
/// 匹配块与同名赋值的消歧见 [is_match_block_header]。
fn end_is_if_branch(t: &str) -> bool {
    python_elif_header(t).is_some() || python_else_header(t).is_some()
}

/// 解析闭合行与折叠次数：`如果尾` / `结束` 返回 1，`如果尾x4` / `结束x3` 返回 4 / 3（兼容全角 `×`）。
/// 关键字后不是合法次数时返回 None，该行按普通正文处理。
pub(crate) fn close_repeat(line: &str, keyword: &str) -> Option<usize> {
    let rest = line.strip_prefix(keyword)?.trim();
    if rest.is_empty() {
        return Some(1);
    }
    let digits = rest
        .strip_prefix('x')
        .or_else(|| rest.strip_prefix('×'))?
        .trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(digits.parse::<usize>().unwrap_or(usize::MAX))
}

/// 把 `结束` 风格源码改写为等价的缩进源码（`结束` / `如果尾` 变为同级注释，行数不变）。
/// `如果尾` 只闭合最近一个 `如果:` 块；判断块只认 `如果尾`，`结束` 只闭合其它块。
/// 闭合行可折叠：`如果尾x4` 等于连写 4 个 `如果尾`，`结束x3` 等于连写 3 个 `结束`。
/// 返回值中的问题使用源行号。
pub fn expand_end_blocks(lines: &[String], line_nums: &[i64]) -> (Vec<String>, Vec<(i64, String)>) {
    let full = expand_end_blocks_full(lines, line_nums);
    (full.lines, full.issues)
}

/// [expand_end_blocks] 的完整结果。
pub struct EndBlockExpansion {
    pub lines: Vec<String>,
    /// 与 `lines` 一一对应：每行展开结果来自哪一条原始源码行（1 基行号）。
    pub line_nums: Vec<i64>,
    pub issues: Vec<(i64, String)>,
    /// 落到未闭合块里的词条头：（词条头行号, 块头行号），按块头去重。
    ///
    /// 块没有闭合就遇到 `[f]` / `[函数]` / `[测试]` 等词条头时，词条头与它的正文
    /// 会被整段并进块里（运行期表现为这些词条不存在），这里把它留给调用方报诊断。
    pub entries_in_block: Vec<(i64, i64)>,
}

/// 结构块头：`@名称{` / `@{` / `变量:@名称{` / `变量:@{` / `键:{`（闭合行都是单独的 `}`）。
pub enum StructHead<'a> {
    /// 复制 `[JSON]` 常量得到实例。
    Struct { target: &'a str, name: &'a str },
    /// 新建空对象（匿名的 `@{` / `变量:@{`）。
    Object { target: &'a str },
    /// 内联 JSON 块：块内行原样拼成一段 JSON 文本写入该键。
    Json { target: &'a str },
}

fn plain_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 结构块目标：单段标识符，或 `a.b.c` 点路径（每段都是标识符）。
fn plain_ident_path(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(|seg| plain_ident(seg.trim()))
}

/// `@%变量%`：从变量里的对象复制，与 `@结构体名` 同形。
fn var_ref(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('%').and_then(|t| t.strip_suffix('%')) else {
        return false;
    };
    !inner.is_empty()
        && !inner.chars().any(|c| {
            c.is_whitespace() || matches!(c, '%' | '{' | '}' | '[' | ']' | '(' | ')' | '"')
        })
}

/// 解析结构块头。`target` 为空表示匿名（展开时由引擎生成临时变量）。
pub fn struct_block_header(t: &str) -> Option<StructHead<'_>> {
    let body = t.strip_suffix('{')?.trim_end();
    if body.contains('}') {
        return None;
    }
    let (target, rest) = match body.find(':') {
        Some(i) => (body[..i].trim(), body[i + 1..].trim()),
        None => ("", body.trim()),
    };
    if !target.is_empty() && !plain_ident_path(target) {
        return None;
    }
    if rest.is_empty() {
        // `键:{`：内联 JSON，必须写在某个键上。
        if target.is_empty() {
            return None;
        }
        return Some(StructHead::Json { target });
    }
    let name = rest.strip_prefix('@')?.trim();
    if name.is_empty() {
        return Some(StructHead::Object { target });
    }
    if !plain_ident(name) && !var_ref(name) {
        return None;
    }
    Some(StructHead::Struct { target, name })
}

/// `变量+:@…{` 的追加块头：剥出（追加目标, 剩下的块头文本）。
///
/// `+:` 只做数组追加，块内建好的对象在闭合处写成 `变量+:%临时%`，
/// 所以这里把 `变量` 交给 frames 的 `append`，剩下的 `@…{` 仍按普通结构块头解析。
/// 追加目标也可以是成员路径（`对象.字段+:@名{`），闭合处同样按成员追加。
/// 只认多行块头（行尾 `{`）：单行 `变量+:@{"k":v}` 由运行时追加分支处理，
/// `+::`（强制文本）不参与——`split_once("+:")` 后剩下的是 `:@…`，不以 `@` 开头。
fn inc_struct_target(t: &str) -> Option<(&str, &str)> {
    let (target, rest) = t.split_once("+:")?;
    let target = target.trim();
    if !plain_ident_path(target) {
        return None;
    }
    let rest = rest.trim_start();
    (rest.starts_with('@') && rest.ends_with('{')).then_some((target, rest))
}

/// `对象.字段+:@[` 的成员追加数组块头：返回追加目标路径（单段变量走 `变量+:@[` 原有分支）。
fn inc_array_member_target(t: &str) -> Option<&str> {
    let (target, rest) = t.split_once("+:")?;
    let target = target.trim();
    if !target.contains('.') || !plain_ident_path(target) {
        return None;
    }
    (rest.trim_start() == "@[").then_some(target)
}

/// 成员块头：`.成员:@名{` / `.成员:@{` / `.成员:@[` / `.成员:{`，返回（成员名, `:` 后面的块头）。
///
/// `.成员:` 是类成员赋值简写，键不能以 `.` 开头（`lex_assign` 不认），块头要单独识别：
/// 展开时先建临时对象 / 数组，闭合处再用 `.成员:%临时%` 一次赋给成员。
fn member_block_head(t: &str) -> Option<(&str, &str)> {
    let (member, rest) = t.strip_prefix('.')?.split_once(':')?;
    let member = member.trim();
    if member.is_empty() || !member.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let rest = rest.trim_start();
    (rest.starts_with('@') || rest == "{").then_some((member, rest))
}

/// 剥掉行首的 `返回 ` / `return ` 前缀：返回（是否带前缀, 前缀后的文本）。
/// 只认整词（关键字后必须跟空白），`返回值:…` 这类变量名不受影响。
fn return_prefix(t: &str) -> (bool, &str) {
    for kw in ["返回", "return"] {
        if let Some(rest) = t.strip_prefix(kw) {
            if rest.chars().next().map_or(false, char::is_whitespace) {
                return (true, rest.trim_start());
            }
        }
    }
    (false, t)
}

/// 结构块的块类型（只用于「多行写法」的块头识别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructBlockKind {
    /// `@{` / `@名称{` / `变量:@{` / `变量:@名称{` / `变量+:@…{`：闭合行 `}`。
    Object,
    /// `@[` / `变量:@[` / `变量+:@[`：闭合行 `]`。
    Array,
    /// `键:{`：块内行原样拼成一段 JSON 文本，闭合行 `}`。
    InlineJson,
}

impl StructBlockKind {
    /// 该块类型的闭合行（单独一行的单字符）。
    pub fn closer(self) -> char {
        match self {
            StructBlockKind::Object | StructBlockKind::InlineJson => '}',
            StructBlockKind::Array => ']',
        }
    }
}

/// `[JSON]` 正文里的内联结构声明块头：`键=@{` / `键=?@{`（闭合行 `}`）。
///
/// 块内是字段声明（`键=类型` / `键=?` …），只描述结构、不产生值，与运行时对象块区分开。
pub fn inline_json_shape_header(t: &str) -> bool {
    let t = t.trim();
    let Some(head) = t.strip_suffix('{') else {
        return false;
    };
    let Some((lhs, rhs)) = crate::inputs::split_once_top_level(head, '=') else {
        return false;
    };
    if lhs.trim().is_empty() {
        return false;
    }
    let value = rhs.trim();
    let value = value.strip_prefix('?').map(str::trim_start).unwrap_or(value);
    value == "@"
}

/// 识别结构块头（多行写法），返回块类型。
///
/// 与 [expand_end_blocks_full] 共用同一套规则：`@名称{` / `@{` / `变量:@名称{` /
/// `变量:@{` / `变量+:@…{` / `键:{` / `键=@{` / `变量:@[` / `变量+:@[` / `@[`，前面可带 `返回`。
/// 单行写法（`变量:@{"k":v}` / `变量+:@["a"]` / `变量:@{}`）不算块头。
///
/// 判断顺序与展开器一致：先 `@[` 数组块，再剥 `返回` / `变量+:` 前缀看对象块。
pub fn struct_block_open(line: &str) -> Option<StructBlockKind> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    let (_, head) = return_prefix(t);
    if head == "@[" {
        return Some(StructBlockKind::Array);
    }
    // `[JSON]` 正文的内联结构声明块：块内是字段声明，闭合行 `}`。
    if inline_json_shape_header(head) {
        return Some(StructBlockKind::Object);
    }
    // 成员块：`.成员:@[` / `.成员:@{` / `.成员:@名{` / `.成员:{`。
    if let Some((_, rest)) = member_block_head(head) {
        if rest == "@[" {
            return Some(StructBlockKind::Array);
        }
        if rest == "{" {
            return Some(StructBlockKind::InlineJson);
        }
        let probe = format!("_:{rest}");
        return struct_block_header(&probe).map(|h| match h {
            StructHead::Json { .. } => StructBlockKind::InlineJson,
            _ => StructBlockKind::Object,
        });
    }
    if let Some(a) = lex_assign(head) {
        if !a.key.is_empty()
            && a.value == "@["
            && matches!(a.op, AssignOp::Value | AssignOp::Inc)
        {
            return Some(StructBlockKind::Array);
        }
    }
    // `类名.成员:@[`：点路径目标（类成员 / JSON 字段）同样开数组块。
    if let Some(lhs) = head.strip_suffix(":@[").map(str::trim) {
        if lhs.contains('.') && plain_ident_path(lhs) {
            return Some(StructBlockKind::Array);
        }
    }
    let head = match inc_struct_target(head) {
        Some((_, rest)) => rest,
        None => head,
    };
    struct_block_header(head).map(|h| match h {
        StructHead::Json { .. } => StructBlockKind::InlineJson,
        _ => StructBlockKind::Object,
    })
}

/// 结构块闭合后的落点。
#[derive(Clone)]
enum StructClose {
    /// 普通变量 / 字段路径：块内行已逐条写入，闭合处不再补语句。
    None,
    /// 数组元素：闭合处 `数组+:%对象%` 追加。
    Append(String),
    /// 类成员（`.成员`）：闭合处 `.成员:%对象%` 一次赋给成员。
    Member(String),
}

/// 结构体数组块 `变量:@[` / `@[` / `返回 @[` 的闭合动作。
#[derive(Clone)]
enum ArrayClose {
    /// 顶层裸数组：闭合处直接把数组作为值输出。
    Value,
    /// 外层数组的元素：闭合处追加到外层数组变量。
    Append(String),
    /// 结构块字段：闭合处写回字段路径。
    Field(String),
    /// `返回 @[`：闭合处把数组作为返回值带出。
    Return,
    /// 类成员（`.成员:@[`）：闭合处 `.成员:%数组%` 一次赋给成员。
    Member(String),
}

/// 词条头是否为 `[JSON]` / `[公开JSON]` 结构体声明。
fn is_json_entry_head(t: &str) -> bool {
    if !t.starts_with('[') {
        return false;
    }
    let (category, class, param, _) = parse_trigger_prefix(t);
    matches!(category.as_str(), "JSON" | "公开JSON") && class.is_empty() && param.is_empty()
}

/// 结构块里子节点的完整写入路径：`父路径.键`（父路径为空时就是键本身）。
fn child_path(parent: Option<&str>, target: &str, gen: impl FnOnce() -> String) -> String {
    let key = if target.is_empty() {
        gen()
    } else {
        target.to_string()
    };
    match parent {
        Some(p) if !p.is_empty() => format!("{p}.{key}"),
        _ => key,
    }
}

struct ExpandedLines {
    lines: Vec<String>,
    line_nums: Vec<i64>,
    current_line: i64,
}

impl ExpandedLines {
    fn push(&mut self, line: String) {
        self.lines.push(line);
        self.line_nums.push(self.current_line);
    }
}

pub fn expand_end_blocks_full(
    lines: &[String],
    line_nums: &[i64],
) -> EndBlockExpansion {
    let mut out = ExpandedLines {
        lines: Vec::with_capacity(lines.len()),
        line_nums: Vec::with_capacity(lines.len()),
        current_line: 0,
    };
    let mut issues: Vec<(i64, String)> = Vec::new();
    let mut entries_in_block: Vec<(i64, i64)> = Vec::new();
    // (块类型, 块头层级, 行号, 匹配框分支缩进)
    let mut stack: Vec<(EndKind, usize, i64, Option<usize>)> = Vec::new();
    // 结构块 `@名称{ … }`：(块头层级, 变量路径, 是否匿名, 块头行号, 是否 `返回` 块, 闭合落点)
    let mut frames: Vec<(usize, String, bool, i64, bool, StructClose)> = Vec::new();
    // 结构体数组块 `变量:@[` / `@[` / `返回 @[`：(数组变量, 打开时的结构块层数, 闭合动作)
    let mut arrays: Vec<(String, usize, Option<ArrayClose>)> = Vec::new();
    // 内联 JSON 块 `键:{ … }`：(层级, 写入路径, 已收集行, 是否 `返回` 块)
    let mut json_buf: Option<(usize, String, Vec<String>, bool)> = None;
    let mut struct_seq = 0usize;
    let mut array_seq = 0usize;
    let mut level = 0usize;
    let mut leaf: Option<LeafCopy> = None;
    // `[JSON]` / `[公开JSON]` 正文是按字段的声明语言（含 `键:?@{ … }` 内联结构声明块），
    // 不参与运行时块展开：值为内联结构块层数，Some 表示正在正文里。
    let mut json_entry: Option<usize> = None;
    // 块内注释：展开会给块内行加前缀（`变量+:` / `路径.`），改写后就不再是注释行，
    // 所以这里直接整段跳过 `//` 与 `/* … */`（后续去注释阶段本就会丢掉它们）。
    let mut in_comment = false;
    let line_no = |i: usize| -> i64 {
        line_nums
            .get(i)
            .copied()
            .filter(|n| *n > 0)
            .unwrap_or((i + 1) as i64)
    };
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        out.current_line = line_no(i);
        if let Some(l) = &mut leaf {
            out.push(raw.clone());
            if l.closed(t) {
                leaf = None;
            }
            continue;
        }
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            continue;
        }
        if t.starts_with("//") {
            continue;
        }
        // `[JSON]` 正文：原样保留声明行，避免内联结构声明块被当成运行时对象块改写。
        if let Some(depth) = json_entry {
            if t.is_empty() {
                // 声明块内的空行直接丢掉，保持正文连续；块外空行结束正文。
                if depth == 0 {
                    json_entry = None;
                    out.push(String::new());
                }
            } else {
                if crate::parser::shared::json_block_open(t) {
                    json_entry = Some(depth + 1);
                } else if t == "}" || t == "]" {
                    json_entry = Some(depth.saturating_sub(1));
                }
                out.push(raw.clone());
            }
            continue;
        }
        if frames.is_empty() && arrays.is_empty() && json_buf.is_none() && is_json_entry_head(t) {
            json_entry = Some(0);
            out.push(raw.clone());
            continue;
        }
        if t.is_empty() {
            // 空行后紧跟词条头：当前词条到此结束，未闭合的块按隐式收尾处理。
            if !stack.is_empty()
                && frames.is_empty()
                && arrays.is_empty()
                && json_buf.is_none()
                && next_code_line(lines, i + 1).is_some_and(is_any_entry_head_line)
            {
                stack.clear();
                level = 0;
            }
            // 结构块内的空行会切断词条，跳过不输出。
            if frames.is_empty() && arrays.is_empty() && json_buf.is_none() {
                out.push(String::new());
            }
            continue;
        }
        // 内联 JSON 块：块内行原样拼成一段 JSON 文本。
        if json_buf.is_some() {
            let (lvl, path, mut buf, ret) = json_buf.take().unwrap();
            if t == "}" {
                out.push(format!("{}{}:{{{}}}", "    ".repeat(lvl), path, buf.join("")));
                if ret {
                    out.push(format!("{}返回 %{}%", "    ".repeat(lvl), path));
                }
            } else {
                buf.push(t.to_string());
                json_buf = Some((lvl, path, buf, ret));
            }
            continue;
        }
        // 结构体数组块闭合：单独一行的 `]`；嵌套数组闭合后把临时数组追加到外层数组。
        if t == "]" {
            if let Some((var, _, close)) = arrays.pop() {
                match close {
                    Some(ArrayClose::Value) => {
                        out.push(format!("{}%{}%", "    ".repeat(level), var))
                    }
                    Some(ArrayClose::Append(parent)) => {
                        out.push(format!("{}{}+:%{}%", "    ".repeat(level), parent, var))
                    }
                    Some(ArrayClose::Field(path)) => {
                        out.push(format!("{}{}:%{}%", "    ".repeat(level), path, var))
                    }
                    Some(ArrayClose::Return) => {
                        out.push(format!("{}返回 %{}%", "    ".repeat(level), var))
                    }
                    Some(ArrayClose::Member(member)) => {
                        out.push(format!("{}{}:%{}%", "    ".repeat(level), member, var))
                    }
                    None => {}
                }
                continue;
            }
        }
        // 结构块闭合：单独一行的 `}`（`回:{"a":1}` 这类行不受影响）。
        if t == "}" {
            if let Some((lvl, path, anonymous, _, ret, close)) = frames.pop() {
                match close {
                    // 数组元素：对象建好后追加到数组，不单独输出。
                    StructClose::Append(arr) => {
                        out.push(format!("{}{}+:%{}%", "    ".repeat(lvl), arr, path));
                    }
                    // 类成员：对象建好后一次赋给成员（`.成员:%对象%`）。
                    StructClose::Member(member) => {
                        out.push(format!("{}{}:%{}%", "    ".repeat(lvl), member, path));
                    }
                    StructClose::None => {
                        if ret {
                            // `返回 变量:@{}` / `返回 @{}`：块执行完后把实例作为返回值带出。
                            out.push(format!("{}返回 %{}%", "    ".repeat(lvl), path));
                        } else if anonymous {
                            out.push(format!("{}%{}%", "    ".repeat(lvl), path));
                        }
                    }
                }
                level = lvl;
                continue;
            }
        }
        // 结构块头：`@名称{` / `@{` / `变量:@名称{` / `变量:@{` / `变量+:@名称{` / `变量+:@{` / `键:{`；
        // 前面可带 `返回`。
        let (ret, head_text) = return_prefix(t);
        let (head_text, inc_target) = match inc_struct_target(head_text) {
            Some((target, rest)) => (rest, Some(target)),
            None => (head_text, None),
        };
        if let Some(head) = struct_block_header(head_text) {
            let parent = frames.last().map(|(_, p, _, _, _, _)| p.clone());
            // 数组元素的直接子结构块：闭合后追加到数组，不单独输出。
            // `变量+:@…{` 显式指定了追加目标，优先于外层数组块。
            let append = inc_target
                .map(str::to_string)
                .or_else(|| {
                    arrays
                        .last()
                        .filter(|(_, flen, _)| *flen == frames.len())
                        .map(|(v, _, _)| v.clone())
                });
            let close = match append.as_deref() {
                Some(arr) => StructClose::Append(arr.to_string()),
                None => StructClose::None,
            };
            // 数组元素：实例只活在临时变量里，闭合处再追加进数组。
            // 不能拼上父路径——`对象.键:@[…]` 的字段数组里，`对象._对象1` 会顺带在
            // 父对象里落一个 `_对象1` 字段（`对象._对象1:@名` 也不是结构体复制的合法写法）。
            match head {
                StructHead::Struct { target, name } => {
                    let detached = append.is_some() && target.is_empty();
                    let path = if detached {
                        struct_seq += 1;
                        format!("_结构{struct_seq}")
                    } else {
                        child_path(parent.as_deref(), target, || {
                            struct_seq += 1;
                            format!("_结构{struct_seq}")
                        })
                    };
                    out.push(format!("{}{}:@{name}", "    ".repeat(level), path));
                    frames.push((level, path, target.is_empty(), line_no(i), ret, close));
                    level += 1;
                }
                StructHead::Object { target } => {
                    let detached = append.is_some() && target.is_empty();
                    let path = if detached {
                        struct_seq += 1;
                        format!("_对象{struct_seq}")
                    } else {
                        child_path(parent.as_deref(), target, || {
                            struct_seq += 1;
                            format!("_对象{struct_seq}")
                        })
                    };
                    out.push(format!("{}{}:{{}}", "    ".repeat(level), path));
                    frames.push((level, path, target.is_empty(), line_no(i), ret, close));
                    level += 1;
                }
                StructHead::Json { target } => {
                    let path = child_path(parent.as_deref(), target, String::new);
                    json_buf = Some((level, path, Vec::new(), ret));
                }
            }
            continue;
        }
        // 成员块：`.成员:@名{` / `.成员:@{` / `.成员:@[` / `.成员:{`。
        // 先建临时对象 / 数组，闭合处 `.成员:%临时%` 一次赋给成员——右值语义与普通赋值一致。
        if let Some((member, rest)) = member_block_head(head_text) {
            let assign = format!(".{member}");
            if rest == "@[" {
                array_seq += 1;
                let var = format!("_数组{array_seq}");
                out.push(format!("{}{}:[]", "    ".repeat(level), var));
                arrays.push((var, frames.len(), Some(ArrayClose::Member(assign))));
                continue;
            }
            if rest == "{" {
                json_buf = Some((level, assign, Vec::new(), ret));
                continue;
            }
            let probe = format!("_:{rest}");
            if let Some(head) = struct_block_header(&probe) {
                let var = match head {
                    StructHead::Struct { name, .. } => {
                        struct_seq += 1;
                        let var = format!("_结构{struct_seq}");
                        out.push(format!("{}{}:@{name}", "    ".repeat(level), var));
                        var
                    }
                    StructHead::Object { .. } => {
                        struct_seq += 1;
                        let var = format!("_对象{struct_seq}");
                        out.push(format!("{}{}:{{}}", "    ".repeat(level), var));
                        var
                    }
                    StructHead::Json { .. } => {
                        json_buf = Some((level, assign, Vec::new(), ret));
                        continue;
                    }
                };
                frames.push((
                    level,
                    var,
                    false,
                    line_no(i),
                    ret,
                    StructClose::Member(assign),
                ));
                level += 1;
                continue;
            }
        }
        // `对象.字段+:@[`：建临时数组收集，闭合时把整个数组追加进成员数组。
        if let Some(target) = inc_array_member_target(t) {
            array_seq += 1;
            let var = format!("_数组{array_seq}");
            out.push(format!("{}{}:[]", "    ".repeat(level), var));
            arrays.push((var, frames.len(), Some(ArrayClose::Append(target.to_string()))));
            continue;
        }
        // `变量+:@[`：建临时数组收集，闭合时 `变量+:%临时%` 追加进外层数组。
        if let Some(a) = lex_assign(t) {
            if a.op == AssignOp::Inc && a.value == "@[" && !a.key.is_empty() {
                array_seq += 1;
                let var = format!("_数组{array_seq}");
                out.push(format!("{}{}:[]", "    ".repeat(level), var));
                arrays.push((var, frames.len(), Some(ArrayClose::Append(a.key.clone()))));
                continue;
            }
        }
        // 结构体数组块头：`变量:@[`（可为结构块字段）、`@[`（外层数组的元素）或 `返回 @[`。
        let array_key = if head_text == "@[" {
            Some(None)
        } else {
            lex_assign(head_text)
                .and_then(|a| {
                    (a.op == AssignOp::Value && a.value == "@[" && !a.key.is_empty())
                        .then_some(Some(a.key))
                })
                .or_else(|| {
                    // `类名.成员:@[`：点路径目标（类成员 / JSON 字段）也要能开数组块。
                    let lhs = head_text.strip_suffix(":@[")?.trim();
                    (lhs.contains('.') && plain_ident_path(lhs)).then(|| Some(lhs.to_string()))
                })
        };
        if let Some(key) = array_key {
            let (var, close) = match key {
                Some(k) => match frames.last() {
                    Some((hlevel, path, _, _, _, _)) if *hlevel + 1 == level => {
                        // 结构块字段数组：用临时数组收集，闭合时写回字段。
                        array_seq += 1;
                        let var = format!("_数组{array_seq}");
                        (var, Some(ArrayClose::Field(format!("{path}.{k}"))))
                    }
                    _ => (k, None),
                },
                None => {
                    array_seq += 1;
                    let var = format!("_数组{array_seq}");
                    // `返回 @[`：闭合时把数组作为返回值；外层数组里的匿名元素：闭合时追加；
                    // 顶层裸数组：闭合时直接输出值。
                    let close = if ret {
                        Some(ArrayClose::Return)
                    } else {
                        match arrays.last() {
                            Some((v, _, _)) => Some(ArrayClose::Append(v.clone())),
                            None => Some(ArrayClose::Value),
                        }
                    };
                    (var, close)
                }
            };
            out.push(format!("{}{}:[]", "    ".repeat(level), var));
            arrays.push((var, frames.len(), close));
            continue;
        }
        // 结构体数组的标量元素：每行按值追加到当前数组（对象 / 数组元素走上面的分支）。
        // `@` 前缀让运行时按 JSON 值推断元素（`1` → 数字、`true` → 布尔、`[3,4]` → 数组），
        // 推断不出（`ok` / `%文本%`）仍存文本。
        if let Some((var, flen, _)) = arrays.last() {
            if *flen == frames.len() {
                out.push(format!("{}{}+:@{}", "    ".repeat(level), var, t));
                continue;
            }
        }
        // 结构块直接子行：`键:值` / `键::值` → `路径.键:值`。
        if let Some((hlevel, path, _, _, _, _)) = frames.last().cloned() {
            if hlevel + 1 == level {
                out.push(format!("{}{}.{}", "    ".repeat(level), path, t));
                continue;
            }
        }
        if let Some(count) = close_repeat(t, "如果尾") {
            if count == 0 {
                issues.push((line_no(i), "折叠闭合次数必须 ≥ 1（`如果尾x0`）".to_string()));
                continue;
            }
            let mut closed = 0usize;
            while closed < count {
                match stack
                    .iter()
                    .rposition(|(kind, _, _, _)| *kind == EndKind::If)
                {
                    Some(pos) => {
                        // 旧写法允许内层块省略闭合：一起收到 `如果:` 为止。
                        while stack.len() > pos {
                            let (_, lvl, _, _) = stack.pop().unwrap();
                            level = lvl;
                        }
                        out.push(format!("{}// 如果尾", "    ".repeat(level)));
                        closed += 1;
                    }
                    None => break,
                }
            }
            if closed < count {
                issues.push((
                    line_no(i),
                    if count == 1 {
                        "多余的 `如果尾`（没有打开的 `如果:` 块）".to_string()
                    } else {
                        format!(
                            "`如果尾x{count}` 折叠次数过多：只找到 {closed} 个可闭合的 `如果:` 块"
                        )
                    },
                ));
            }
            continue;
        }
        if let Some(count) = close_repeat(t, "结束") {
            if count == 0 {
                issues.push((line_no(i), "折叠闭合次数必须 ≥ 1（`结束x0`）".to_string()));
                continue;
            }
            let mut closed = 0usize;
            while closed < count {
                match stack.pop() {
                    Some((kind, lvl, _, _)) => {
                        level = lvl;
                        if kind == EndKind::If {
                            issues.push((
                                line_no(i),
                                if count == 1 {
                                    "判断块只能用 `如果尾` 闭合（`结束` 只闭合其它块）".to_string()
                                } else {
                                    format!(
                                        "`结束x{count}` 碰到的最后一个块是判断块：判断块只能用 `如果尾` 闭合"
                                    )
                                },
                            ));
                        }
                        out.push(format!("{}// 结束", "    ".repeat(level)));
                        closed += 1;
                    }
                    None => break,
                }
            }
            if closed < count {
                issues.push((
                    line_no(i),
                    if count == 1 {
                        "多余的 `结束`（没有打开的块）".to_string()
                    } else {
                        format!("`结束x{count}` 折叠次数过多：只找到 {closed} 个可闭合的块")
                    },
                ));
                if closed == 0 {
                    out.push("// 结束".to_string());
                }
            }
            continue;
        }
        // `匹配:` 里 `如果是:` / `否则` 可能是分支，也可能是分支体里更深缩进的嵌套块：
        // 首个分支的缩进作为基准，缩进更深的一律按嵌套块处理。
        let ind = indent_width(raw);
        let is_branch = match stack.last_mut() {
            Some((EndKind::Match, _, _, branch_indent)) => {
                if t.starts_with(MATCH_CASE_HEAD) || python_else_header(t).is_some() {
                    match *branch_indent {
                        None => {
                            *branch_indent = Some(ind);
                            true
                        }
                        Some(base) => ind <= base,
                    }
                } else {
                    false
                }
            }
            Some((EndKind::If, _, _, _)) => end_is_if_branch(t),
            _ => false,
        };
        if is_branch {
            let (kind, hlevel, _, _) = *stack.last().unwrap();
            let branch_level = if kind == EndKind::Match {
                hlevel + 1
            } else {
                hlevel
            };
            out.push(format!("{}{}", "    ".repeat(branch_level), t));
            level = branch_level + 1;
            continue;
        }
        let header = if match_open_text(t) {
            // `匹配:` 也可能是给同名变量赋值：只有下一行是真正的匹配分支才算块头。
            is_match_block_header(lines, i).then_some(EndKind::Match)
        } else {
            end_block_header(t)
        };
        if let Some(kind) = header {
            out.push(format!("{}{}", "    ".repeat(level), t));
            stack.push((kind, level, line_no(i), None));
            level += 1;
            continue;
        }
        if match_open_text(t) {
            // 已判定为同名赋值：打内部标记，避免归一化阶段再把它当匹配块。
            out.push(format!(
                "{}{MATCH_ASSIGN_OPEN}{}",
                "    ".repeat(level),
                &t["匹配:".len()..]
            ));
            continue;
        }
        if let Some(l) = leaf_open(t) {
            out.push(format!("{}{}", "    ".repeat(level), t));
            leaf = Some(l);
            continue;
        }
        // 块内的词条头会被整段并进块里：每个未闭合块只记第一处，交给调用方报诊断。
        if !stack.is_empty() && is_entry_definition_line(t) {
            let (_, _, header_no, _) = *stack.last().unwrap();
            if !entries_in_block.iter().any(|(_, h)| *h == header_no) {
                entries_in_block.push((line_no(i), header_no));
            }
        }
        out.push(format!("{}{}", "    ".repeat(level), t));
    }
    // 文件末尾仍开着的块按隐式收尾处理：块体到文件结束为止，不再要求补 `结束` / `如果尾`。
    for (_, _, _, no, _, _) in frames {
        issues.push((no, "结构块缺少 `}` 闭合行".to_string()));
    }
    for (_, _, _) in arrays {
        issues.push((0, "结构体数组块缺少 `]` 闭合行".to_string()));
    }
    if let Some((_, _, _, _)) = json_buf {
        issues.push((0, "内联 JSON 块缺少 `}` 闭合行".to_string()));
    }
    // 末尾补一个空行：保证最后一个词条在文件结束时被正常冲刷。
    out.current_line = lines.len() as i64;
    out.push(String::new());
    EndBlockExpansion {
        lines: out.lines,
        line_nums: out.line_nums,
        issues,
        entries_in_block,
    }
}

/// 文件是否包含块语法（块头 / 分支 / `结束` / `如果尾`）；不含块的文件保持原样，不参与展开。
pub fn has_block_syntax(lines: &[String]) -> bool {
    let mut leaf: Option<LeafCopy> = None;
    for raw in lines {
        let t = raw.trim();
        if let Some(l) = &mut leaf {
            if l.closed(t) {
                leaf = None;
            }
            continue;
        }
        if close_repeat(t, "结束").is_some()
            || close_repeat(t, "如果尾").is_some()
            || end_block_header(t).is_some()
            || end_is_if_branch(t)
            || struct_block_header(return_prefix(t).1).is_some()
            || member_block_head(return_prefix(t).1).is_some()
            || inc_struct_target(return_prefix(t).1).is_some()
            || inc_array_member_target(return_prefix(t).1).is_some()
            || t == "}"
            || t == "@["
            || return_prefix(t).1 == "@["
            || return_prefix(t)
                .1
                .strip_suffix(":@[")
                .map(str::trim)
                .is_some_and(|lhs| lhs.contains('.') && plain_ident_path(lhs))
            || lex_assign(t).is_some_and(|a| {
                (a.op == AssignOp::Value || a.op == AssignOp::Inc) && a.value == "@["
            })
        {
            return true;
        }
        if let Some(l) = leaf_open(t) {
            leaf = Some(l);
        }
    }
    false
}

/// 「Nebula2」归一化：源码用 `如果尾` / `结束` 闭合块——先展开闭合行，再把缩进块改写为内部行内框标记。
/// 判断块只认 `如果尾`，其它块只认 `结束`。文件末尾仍开着的块按隐式收尾处理。
pub fn normalize_indent_if(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    if !has_block_syntax(lines) {
        return normalize_indent_if_core(lines, line_nums, fallback_line);
    }
    let (expanded, expand_issues) = expand_end_blocks(lines, line_nums);
    normalize_expanded_if(&expanded, line_nums, fallback_line, expand_issues)
}

/// 已展开过 `结束` 的源码归一化（调用方已自行调用 `expand_end_blocks`，避免重复展开）。
pub(crate) fn normalize_expanded_if(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
    expand_issues: Vec<(i64, String)>,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    let (out, nums, core) = normalize_indent_if_core(lines, line_nums, fallback_line);
    let mut all: Vec<IndentIssue> = expand_issues
        .into_iter()
        .map(|(line, text)| IndentIssue { line, text })
        .collect();
    all.extend(core);
    (out, nums, all)
}

fn normalize_indent_if_core(
    lines: &[String],
    line_nums: &[i64],
    fallback_line: i64,
) -> (Vec<String>, Vec<i64>, Vec<IndentIssue>) {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut nums: Vec<i64> = Vec::with_capacity(lines.len());
    let mut issues: Vec<IndentIssue> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    // 旧版非缩进 `如果:` 块：记录（块头缩进, 行号），由 `如果尾` 显式闭合。
    let mut explicit: Vec<(usize, i64)> = Vec::new();
    // 旧版非缩进循环块：记录（块头缩进, 行号, 闭合行 `LOOP_CLOSE` / `EACH_CLOSE`）。
    let mut explicit_loops: Vec<(usize, i64, &'static str)> = Vec::new();
    let mut frames: Vec<(usize, &'static str)> = Vec::new();
    let mut levels: Vec<usize> = Vec::new();
    enum LeafMode {
        Text {
            delim: &'static str,
            dedent: bool,
            /// 去缩进模式先缓存原始正文行（含行号），闭合时按公共前缀统一处理。
            pending: Vec<(i64, String)>,
        },
        NewJson(i32),
        ValChain,
    }
    let mut leaf: Option<LeafMode> = None;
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
        let py_block = python_block_header(t_raw).or_else(|| {
            let n = t_raw;
            indent_loop_header(n).is_some().then(|| n.to_string())
        });
        let t = py_block.as_deref().unwrap_or(t_raw);

        if let Some(mode) = &mut leaf {
            let closed = match mode {
                LeafMode::Text { delim, .. } => t == *delim,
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
            match mode {
                LeafMode::Text {
                    dedent, pending, ..
                } if *dedent => {
                    if closed {
                        let prefix_len = text_block_dedent_len(pending, leading_ws(raw));
                        for (n, line) in std::mem::take(pending) {
                            out.push(dedent_text_line(&line, prefix_len));
                            nums.push(n);
                        }
                        out.push(t_raw.to_string());
                        nums.push(line_no);
                    } else {
                        pending.push((line_no, raw.clone()));
                    }
                }
                _ => {
                    out.push(t_raw.to_string());
                    nums.push(line_no);
                }
            }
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
        let in_match = match_depth > 0
            || frames
                .iter()
                .any(|(d, closer)| *closer == MATCH_CLOSE && *d < indent);
        let is_endif = t == "如果尾";
        let is_finally = t == "finally:";
        let tx_head = is_tx_header(t);
        let tx_bad_rollback = tx_rollback_var(t).is_none()
            && (t == "回滚:" || (t.starts_with("回滚 ") && t.trim_end().ends_with(':')));
        let tx_branch = t == "提交:" || tx_rollback_var(t).is_some() || tx_bad_rollback;
        let py_if = python_if_header(t);
        let py_elif = python_elif_header(t);
        // 匹配体里的 `否则` 可能是匹配兜底分支，也可能是分支体内嵌套 `如果:` 的 else：
        // 同缩进已经有打开的 `如果:` 时归 if，否则才按匹配兜底处理。
        let open_if_here = stack.last().copied() == Some(indent);
        let py_else = if in_match && !open_if_here {
            None
        } else {
            python_else_header(t)
        };
        let is_branch = py_elif.is_some() || py_else.is_some();
        let is_if = py_if.is_some() || is_bare_if(t);
        let is_match = is_match_block_header(lines, i);
        let try_key = py_block.as_deref().and_then(indent_try_key);
        let loop_header = py_block.as_deref().and_then(indent_loop_header);
        let func_header = indent_func_header(t);
        let async_func = crate::syntax::async_func_header(t);
        let discard_func = crate::syntax::discard_async_func_header(t);

        if let Some(&cur) = levels.last() {
            if indent > cur {
                levels.push(indent);
            } else if indent < cur {
                while levels.last().is_some_and(|l| *l > indent) {
                    levels.pop();
                }
                if levels.last() != Some(&indent) {
                    levels.push(indent);
                }
            }
        } else if indent == 0 {
            levels.push(0);
        } else {
            levels.push(indent);
        }

        // 展开阶段已判定为同名赋值（`匹配:值`）：还原成普通赋值行。
        if let Some(rest) = t.strip_prefix(MATCH_ASSIGN_OPEN) {
            close_indent_frames(&mut out, &mut nums, line_no, &mut stack, &mut frames, indent);
            out.push(format!("匹配:{rest}"));
            nums.push(line_no);
            continue;
        }

        if t == LOOP_CLOSE || t == EACH_CLOSE {
            let closer: &'static str = if t == LOOP_CLOSE { LOOP_CLOSE } else { EACH_CLOSE };
            if let Some((depth, _, c)) = explicit_loops.last().copied() {
                if c == closer {
                    close_indent_frames(
                        &mut out,
                        &mut nums,
                        line_no,
                        &mut stack,
                        &mut frames,
                        depth,
                    );
                    explicit_loops.pop();
                    out.push(closer.to_string());
                    nums.push(line_no);
                    continue;
                }
            }
            if let Some(pos) = frames.iter().rposition(|(_, c)| *c == closer) {
                let depth = frames[pos].0;
                close_indent_frames(&mut out, &mut nums, line_no, &mut stack, &mut frames, depth);
                continue;
            }
            out.push(closer.to_string());
            nums.push(line_no);
            continue;
        }

        if is_finally {
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            if let Some((fd, closer)) = frames.last().copied() {
                if closer == TRY_CLOSE && fd == indent {
                    frames.pop();
                    out.push(TRY_CLOSE.to_string());
                    nums.push(line_no);
                }
            }
            out.push("finally:".to_string());
            nums.push(line_no);
            frames.push((indent, FINALLY_CLOSE));
            continue;
        }

        if tx_head {
            // 事务块正文：帧注册为 TX_CLOSE，供 提交:/回滚 兄弟块配对。
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            out.push(t.to_string());
            nums.push(line_no);
            frames.push((indent, TX_CLOSE));
            continue;
        }

        if tx_branch {
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                indent + 1,
            );
            if let Some((fd, closer)) = frames.last().copied() {
                if closer == TX_CLOSE && fd == indent {
                    frames.pop();
                    out.push(TX_CLOSE.to_string());
                    nums.push(line_no);
                }
            }
            if t == "提交:" {
                out.push("提交:".to_string());
                nums.push(line_no);
                frames.push((indent, TX_COMMIT_CLOSE));
            } else {
                if tx_bad_rollback {
                    issue(
                        line_no,
                        "Nebula2：`回滚` 块缺少错误变量名（写成 `回滚 错误:`）",
                    );
                }
                let name = tx_rollback_var(t).unwrap_or("");
                out.push(format!("{TX_ROLLBACK_OPEN}{name}"));
                nums.push(line_no);
                frames.push((indent, TX_ROLLBACK_CLOSE));
            }
            continue;
        }

        if is_endif {
            if let Some((if_indent, _)) = explicit.last().copied() {
                // 非缩进块：先收掉块内同层 / 更深的块，再用 `如果尾` 闭合。
                close_indent_frames(
                    &mut out,
                    &mut nums,
                    line_no,
                    &mut stack,
                    &mut frames,
                    if_indent,
                );
                explicit.pop();
                out.push("如果尾".to_string());
            } else if let Some(&if_indent) = stack.last() {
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
            let explicit_if = explicit.last().copied().filter(|(d, _)| *d == indent);
            close_indent_frames(
                &mut out,
                &mut nums,
                line_no,
                &mut stack,
                &mut frames,
                if explicit_if.is_some() {
                    indent
                } else {
                    indent + 1
                },
            );
            if explicit_if.is_none() && stack.is_empty() {
                issue(line_no, "Nebula2：`否则如果:` / `否则` 没有匹配的 `如果:`");
            }
            out.push(match (&py_elif, py_else) {
                (Some(line), _) => line.clone(),
                (None, Some(line)) => line.to_string(),
                (None, None) => t.to_string(),
            });
            nums.push(line_no);
            continue;
        }

        close_indent_frames(
            &mut out,
            &mut nums,
            line_no,
            &mut stack,
            &mut frames,
            indent,
        );
        if is_match {
            out.push(format!("{MATCH_OPEN}{}", &t["匹配:".len()..]));
        } else if let Some(key) = &try_key {
            out.push(format!("{key}:{TRY_OPEN}"));
        } else if let Some((canonical, _)) = &loop_header {
            out.push(canonical.clone());
        } else if let Some(canonical) = &func_header {
            out.push(canonical.clone());
        } else if async_func.is_some() || discard_func.is_some() {
            // 保留 `异步=变量:[函数]` / `_#:[函数]` 原文，交给运行期按函数框任务处理。
            out.push(t.to_string());
        } else if tx_head {
            out.push(t.to_string());
        } else if let Some(line) = &py_if {
            out.push(line.clone());
        } else if let Some(line) = indent_async_assign(t) {
            out.push(line);
        } else {
            out.push(t.to_string());
        }
        nums.push(line_no);
        if is_match {
            frames.push((indent, MATCH_CLOSE));
        } else if try_key.is_some() {
            frames.push((indent, TRY_CLOSE));
        } else if let Some((_, closer)) = loop_header {
            if body_is_explicit(lines, i, indent) {
                // 旧版写法：正文不缩进，靠 `LOOP_CLOSE` / `EACH_CLOSE` 闭合。
                explicit_loops.push((indent, line_no, closer));
            } else {
                frames.push((indent, closer));
            }
        } else if func_header.is_some() || async_func.is_some() || discard_func.is_some() {
            frames.push((indent, FUNC_CLOSE));
        } else if tx_head {
            frames.push((indent, TX_CLOSE));
        } else if is_if {
            if body_is_explicit(lines, i, indent) {
                // 旧版写法：正文不缩进，靠 `如果尾` 闭合。
                explicit.push((indent, line_no));
            } else {
                stack.push(indent);
            }
        } else {
            // `匹配:` 已判定为普通赋值时不能再按匹配块开启处理。
            let open = if t.starts_with("匹配:") && !is_match {
                None
            } else {
                block_open(t)
            };
            if open == Some(BlockKind::Match) {
                match_depth += 1;
            }
            leaf = match open {
                Some(BlockKind::ValText) => Some(LeafMode::Text {
                    delim: "\"\"\"",
                    dedent: text_block_modifiers(t, "\"\"\"").is_some_and(|m| m.dedent),
                    pending: Vec::new(),
                }),
                Some(BlockKind::ValTextr) => Some(LeafMode::Text {
                    delim: "'''",
                    dedent: text_block_modifiers(t, "'''").is_some_and(|m| m.dedent),
                    pending: Vec::new(),
                }),
                Some(BlockKind::VarNewJson) => {
                    Some(LeafMode::NewJson(1))
                }
                Some(BlockKind::ValChain) => Some(LeafMode::ValChain),
                _ => None,
            };
        }
        if t == MATCH_CLOSE {
            match_depth = match_depth.saturating_sub(1);
        }
    }

    // 未闭合的去缩进文本块（后续会报错）：按已有正文行做一次收尾，避免丢内容。
    if let Some(LeafMode::Text {
        dedent: true,
        pending,
        ..
    }) = &mut leaf
    {
        if !pending.is_empty() {
            let prefix_len = text_block_dedent_len(pending, "");
            for (n, line) in std::mem::take(pending) {
                out.push(dedent_text_line(&line, prefix_len));
                nums.push(n);
            }
        }
    }

    let tail = last_line_no();
    close_indent_frames(&mut out, &mut nums, tail, &mut stack, &mut frames, 0);
    // 文件末尾仍开着的块按隐式收尾处理，不再补报「缺少闭合行」。
    (out, nums, issues)
}

/// 返回 start 起第一个非空行（不跳过注释）。
pub fn next_nonblank_line(lines: &[String], start: usize) -> Option<&str> {
    lines
        .iter()
        .skip(start)
        .map(|s| s.as_str())
        .find(|s| !s.trim().is_empty())
}

/// 判断 `如果:` / 循环框是否按旧版非缩进块处理：块头之后第一条非空行不再缩进时，用闭合行结束。
fn body_is_explicit(lines: &[String], i: usize, indent: usize) -> bool {
    match next_nonblank_line(lines, i + 1) {
        Some(next) => indent_width(next) <= indent,
        None => true,
    }
}

/// 判断一行是否为头部内容：预编译指令（//@）、引入行、赋值行或整行调用。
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

/// 判断一行是否为「创建对象赋值」：`:new $类 参数$`，或右值是调用 `创建*` 的赋值。
///
/// 这类赋值把新对象存进变量，之后缩进书写使用该对象的调用（格式化按对象层次缩进）。
pub fn is_object_create_assign(line: &str) -> bool {
    let Some(a) = lex_assign(line.trim()) else {
        return false;
    };
    if a.key.is_empty() || a.key.contains(',') {
        return false;
    }
    match a.op {
        AssignOp::New => true,
        AssignOp::Value => {
            let v = a.value.trim();
            let Some(call) = v.strip_prefix('$').and_then(|s| s.strip_suffix('$')) else {
                return false;
            };
            let target = call.split_whitespace().next().unwrap_or("");
            let name = target.rsplit('.').next().unwrap_or(target);
            name.starts_with("创建")
        }
        _ => false,
    }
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

/// 返回第一个不在未闭合块内的空行下标。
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
            // 结尾空行不算头部 / 词条分隔符。
            if next_code_line(lines, i + 1).is_none() {
                continue;
            }
            if !tracker.is_open_at_blank(next_code_line(lines, i + 1)) {
                return Some(i);
            }
            continue;
        }
        tracker.feed_with_next(raw, next_nonblank_line(lines, i + 1));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockFrame {
    Plain(BlockKind),
    Json {
        depth: i32,
    },
    Text {
        delim: &'static str,
    },
    /// 旧版非缩进 `如果:` 块，由 `如果尾` 闭合。
    ExplicitIf,
    /// 旧版非缩进循环块，由 `LOOP_CLOSE` / `EACH_CLOSE` 闭合。
    ExplicitLoop(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndentFrameKind {
    If,
    Match,
    Try,
    Loop,
    Func,
    /// `事务:` 缩进块（`提交:` / `回滚 变量:` 视为其同级分支）。
    Tx,
}

#[derive(Debug, Clone, Copy)]
struct IndentFrame {
    width: usize,
    kind: IndentFrameKind,
}

/// 判断一行是否为 Nebula2 缩进块的分支行（否则如果 条件: / 否则 / elif 条件: / else:）。
fn is_indent_branch(line: &str) -> bool {
    python_elif_header(line).is_some()
        || python_else_header(line).is_some()
        || line == "提交:"
        || tx_rollback_var(line).is_some()
        || (line.starts_with("回滚 ") && line.trim_end().ends_with(':'))
}

/// 判断一行是否为 Nebula2 缩进块头。
fn indent_frame_kind(line: &str, in_match: bool, is_match_header: bool) -> Option<IndentFrameKind> {
    if is_indent_branch(line) {
        return None;
    }
    if python_if_header(line).is_some() || is_bare_if(line) {
        return if in_match {
            None
        } else {
            Some(IndentFrameKind::If)
        };
    }
    if is_match_header {
        return Some(IndentFrameKind::Match);
    }
    if is_tx_header(line) {
        return Some(IndentFrameKind::Tx);
    }
    let py_block = python_block_header(line);
    let normalized = py_block.as_deref().unwrap_or(line);
    if indent_try_key(normalized).is_some() {
        return Some(IndentFrameKind::Try);
    }
    if indent_loop_header(normalized).is_some() {
        return Some(IndentFrameKind::Loop);
    }
    if indent_func_header(line).is_some()
        || async_func_header(line).is_some()
        || discard_async_func_header(line).is_some()
    {
        return Some(IndentFrameKind::Func);
    }
    None
}

/// 返回 start 起第一个非空、非行注释的行（用于判定块内空行是否延续块）。
pub fn next_code_line(lines: &[String], start: usize) -> Option<&str> {
    lines.iter().skip(start).map(|s| s.as_str()).find(|s| {
        let t = s.trim();
        !t.is_empty() && !t.starts_with("//")
    })
}

#[derive(Debug, Clone, Default)]
pub struct BlockTracker {
    stack: Vec<BlockFrame>,
    indent: Vec<IndentFrame>,
    /// 结构块（`@…{` / `@…[`）的闭合符栈：块内空行同样不切断词条。
    ///
    /// `键:{` 交给 `BlockFrame::Json`（旧写法已有处理），这里只收 `@` 开头的块头。
    structs: Vec<char>,
}

impl BlockTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前是否位于未闭合的框内。
    pub fn is_open(&self) -> bool {
        !self.stack.is_empty() || !self.indent.is_empty() || !self.structs.is_empty()
    }

    /// 当前是否只处于判断 / 匹配 / try 分支内：这些块走到末尾后可以直接落到函数结尾，
    /// 末尾 `返回` 可改成普通输出或删除；循环、事务、函数框、结构块内不成立。
    pub fn tail_return_safe(&self) -> bool {
        if !self.structs.is_empty() {
            return false;
        }
        let stack_ok = self.stack.iter().all(|f| match f {
            BlockFrame::ExplicitIf => true,
            BlockFrame::Plain(k) => matches!(k, BlockKind::Match | BlockKind::Try),
            _ => false,
        });
        if !stack_ok {
            return false;
        }
        self.indent.iter().all(|f| {
            matches!(
                f.kind,
                IndentFrameKind::If | IndentFrameKind::Match | IndentFrameKind::Try
            )
        })
    }

    /// 空行是否仍位于未闭合块内。空行后紧跟词条头时按词条结束处理（块隐式收尾）。
    pub fn is_open_at_blank(&self, next_code: Option<&str>) -> bool {
        if self.structs.is_empty()
            && next_code.is_some_and(is_any_entry_head_line)
        {
            return false;
        }
        if !self.stack.is_empty() || !self.structs.is_empty() {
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
            if indent == top.width
                && (top.kind == IndentFrameKind::If || top.kind == IndentFrameKind::Tx)
                && branch
            {
                break;
            }
            frames.pop();
        }
        !frames.is_empty()
    }

    /// 喂入一行（自动 trim）。空行不改变状态。
    pub fn feed(&mut self, raw: &str) {
        self.feed_with_next(raw, None);
    }

    /// 喂入一行，并给出其后的第一条非空行；用于区分 `如果:` 的缩进块与旧版非缩进块。
    pub fn feed_with_next(&mut self, raw: &str, next_nonblank: Option<&str>) {
        let line = raw.trim();
        if line.is_empty() {
            return;
        }
        // 结构块内：只认自己的闭合行与嵌套块头，其余一律当块内正文。
        // 展开器同样只按 `}` / `]` 精确匹配闭合，不看缩进也不解析缩进块。
        if let Some(&closer) = self.structs.last() {
            if line.len() == 1 && line.starts_with(closer) {
                self.structs.pop();
                return;
            }
            if let Some(k) = struct_block_open(line) {
                if k != StructBlockKind::InlineJson {
                    self.structs.push(k.closer());
                }
            }
            return;
        }
        let indent = indent_width(raw);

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
                BlockFrame::ExplicitIf => {
                    if line == "如果尾" {
                        self.stack.pop();
                        return;
                    }
                }
                BlockFrame::ExplicitLoop(closer) => {
                    if line == *closer {
                        self.stack.pop();
                        return;
                    }
                }
            }
        }

        // 折叠闭合行与连写 N 次单行闭合等价：先收显式帧，缩进帧仍交给下面的缩进逻辑。
        if let Some(count) = close_repeat(line, "如果尾") {
            for _ in 0..count {
                let pos = self
                    .stack
                    .iter()
                    .rposition(|f| matches!(f, BlockFrame::ExplicitIf));
                match pos {
                    Some(pos) => {
                        self.stack.truncate(pos);
                    }
                    None => break,
                }
            }
        }
        if let Some(count) = close_repeat(line, "结束") {
            for _ in 0..count {
                match self.stack.last() {
                    Some(BlockFrame::ExplicitLoop(_)) => {
                        self.stack.pop();
                    }
                    _ => break,
                }
            }
        }

        let branch = is_indent_branch(line);
        while let Some(top) = self.indent.last() {
            if indent > top.width {
                break;
            }
            if indent == top.width
                && (top.kind == IndentFrameKind::If || top.kind == IndentFrameKind::Tx)
                && branch
            {
                break;
            }
            self.indent.pop();
        }

        let in_match = self
            .indent
            .iter()
            .any(|f| f.kind == IndentFrameKind::Match && f.width < indent);

        // `匹配:` 也可能是给同名变量赋值：下一行不是分支头时按普通行处理。
        let is_match_header = match_open_text(line)
            && match next_nonblank {
                Some(next) => {
                    let nt = next.trim();
                    nt.starts_with("//")
                        || (indent_width(next) >= indent && is_match_branch_head(nt))
                }
                None => true,
            };

        // `如果:` 两种写法：正文缩进时按缩进块；正文不缩进时按旧版显式块，由 `如果尾` 闭合。
        if !in_match && (python_if_header(line).is_some() || is_bare_if(line)) {
            let explicit = match next_nonblank {
                Some(next) => indent_width(next) <= indent,
                None => false,
            };
            if explicit {
                self.stack.push(BlockFrame::ExplicitIf);
            } else {
                self.indent.push(IndentFrame {
                    width: indent,
                    kind: IndentFrameKind::If,
                });
            }
            return;
        }
        if line == "如果尾" {
            return;
        }

        // 循环框：正文缩进时按缩进块；正文不缩进时按旧版显式块，由 `LOOP_CLOSE` / `EACH_CLOSE` 闭合。
        if let Some((_, closer)) = indent_loop_header(line) {
            let explicit = match next_nonblank {
                Some(next) => indent_width(next) <= indent,
                None => false,
            };
            if explicit {
                self.stack.push(BlockFrame::ExplicitLoop(closer));
            } else {
                self.indent.push(IndentFrame {
                    width: indent,
                    kind: IndentFrameKind::Loop,
                });
            }
            return;
        }
        if line == LOOP_CLOSE || line == EACH_CLOSE {
            return;
        }

        // canonical 缩进块头交给 indent 栈；旧 `>` / `<` 标记交给 stack。
        if let Some(k) = indent_frame_kind(line, in_match, is_match_header) {
            self.indent.push(IndentFrame {
                width: indent,
                kind: k,
            });
            return;
        }

        // 事务的兄弟分支行（提交: / 回滚 变量:）只延续 TX_CLOSE 缩进帧，本身不再压栈。
        if line == "提交:" || tx_rollback_var(line).is_some() {
            return;
        }
        if match_open_text(line) && !is_match_header {
            return;
        }
        // 新写法结构块 `@…{` / `@…[`：压入自己的栈，块内空行不切断词条。
        if let Some(k) = struct_block_open(line) {
            if k != StructBlockKind::InlineJson {
                self.structs.push(k.closer());
                return;
            }
        }
        let Some(kind) = block_open(line) else {
            return;
        };
        match kind {
            BlockKind::VarNewJson => {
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
            ("a+::1", AssignOp::IncRawText, "a", "1"),
            ("a*:2", AssignOp::Mul, "a", "2"),
            ("a/:2", AssignOp::Div, "a", "2"),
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
        assert_eq!(lex_assign("a:1").unwrap().decl, Decl::None);
        assert_eq!(lex_assign("let a:1").unwrap().decl, Decl::Let);
        assert_eq!(lex_assign("var a:1").unwrap().decl, Decl::Var);
        assert_eq!(lex_assign("const a:1").unwrap().decl, Decl::Const);
        let a = lex_assign("var 名字:%值%").unwrap();
        assert_eq!(a.key, "名字");
        assert_eq!(a.value, "%值%");
        let d = lex_assign("var AT%n%:%号%").unwrap();
        assert_eq!(d.key, "AT%n%");
        assert_eq!(d.value, "%号%");
        assert_eq!(d.decl, Decl::Var);
        assert!(lex_assign("AT%n%:1").is_none());
        let l = lex_assign("let:1").unwrap();
        assert_eq!(l.decl, Decl::None);
        assert_eq!(l.key, "let");
    }

    #[test]
    fn lex_assign_new_instance() {
        let a = lex_assign("a:new $玩家 张三$").unwrap();
        assert_eq!(a.op, AssignOp::New);
        assert_eq!(a.key, "a");
        assert_eq!(a.value, "$玩家 张三$");
        assert_eq!(new_ctor_open("a:new $玩家 张三$"), Some("a:new ".len()));
        let d = lex_assign("let 玩家对象:new $玩家$").unwrap();
        assert_eq!(d.op, AssignOp::New);
        assert_eq!(d.decl, Decl::Let);
        // 不是整段 `$...$` 时仍是普通赋值；`$new` 不再是构造语法。
        assert_eq!(lex_assign("a:new 玩家").unwrap().op, AssignOp::Value);
        assert_eq!(lex_assign("a:$new 玩家$").unwrap().op, AssignOp::Value);
        assert_eq!(new_ctor_open("a:$new 玩家$"), None);
    }

    #[test]
    fn lex_assign_multi_value() {
        let a = lex_assign("a,b,c:$函数$").unwrap();
        assert_eq!(a.op, AssignOp::Value);
        assert_eq!(a.key, "a,b,c");
        assert_eq!(a.value, "$函数$");
        let d = lex_assign("let 甲,乙:$函数$").unwrap();
        assert_eq!(d.decl, Decl::Let);
        assert_eq!(d.key, "甲,乙");
        // 同值多赋：右值不是整段 $...$ 时每个变量都赋同一个值。
        let s = lex_assign("横,纵,宽,高:0").unwrap();
        assert_eq!(s.op, AssignOp::Value);
        assert_eq!(s.key, "横,纵,宽,高");
        assert_eq!(s.value, "0");
        assert_eq!(lex_assign("a,b:").unwrap().value, "");
        // 逗号后不是纯变量名的不算多值赋值，整行按普通文本处理。
        assert!(lex_assign("a, b:$函数$").is_none());
        assert!(lex_assign("a,b,$函数$").is_none());
        // 复合赋值不支持多值。
        assert!(lex_assign("a,b+:1").is_none());
        assert!(lex_assign("a,b::文本").is_none());
    }

    #[test]
    fn lex_assign_rejects_non_assignment() {
        assert!(lex_assign("普通文本").is_none());
        assert!(lex_assign("$调用 参数$").is_none());
        assert!(lex_assign("").is_none());
        let long = "a".repeat(33);
        assert!(lex_assign(&format!("{}:值", long)).is_none());
        let ok = "a".repeat(32);
        assert!(lex_assign(&format!("{}:值", ok)).is_some());
    }

    #[test]
    fn trigger_prefix_parses_space_params() {
        let (cat, class, param, name) = parse_trigger_prefix("[函数]演示 甲 乙=默认乙");
        assert_eq!(cat, "函数");
        assert_eq!(class, "");
        assert_eq!(param, "甲 乙=默认乙");
        assert_eq!(name, "演示");

        let (cat, _, param, name) = parse_trigger_prefix("[内部]事件(测试)");
        assert_eq!(cat, "内部");
        assert_eq!(param, "");
        assert_eq!(name, "事件(测试)");
    }

    #[test]
    fn line_forms_are_classified() {
        assert_eq!(lex_line(""), LineForm::Blank);
        assert_eq!(lex_line("  // 注释"), LineForm::Comment);
        assert_eq!(lex_line("$引入 工具$"), LineForm::Import);
        assert_eq!(lex_line("$函数 参数$"), LineForm::Call);
        assert_eq!(
            lex_line(&format!("{MATCH_OPEN}1")),
            LineForm::BlockOpen(BlockKind::Match)
        );
        assert_eq!(lex_line(MATCH_CLOSE), LineForm::BlockClose(BlockKind::Match));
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
        assert!(first_head_like_line(&[format!("{LOOP_OPEN}i=3")]));
        assert!(!first_head_like_line(&["触发词".to_string()]));
    }

    #[test]
    fn tracker_keeps_blank_inside_plain_blocks() {
        let mut t = BlockTracker::new();
        t.feed(&format!("{MATCH_OPEN}1"));
        assert!(t.is_open());
        t.feed("甲");
        assert!(t.is_open());
        t.feed(MATCH_CLOSE);
        assert!(!t.is_open());
    }

    #[test]
    fn tracker_handles_leaf_blocks() {
        let mut t = BlockTracker::new();
        t.feed("a:\"\"\"");
        assert!(t.is_open());
        t.feed("正文");
        assert!(t.is_open());
        t.feed("\"\"\"");
        assert!(!t.is_open());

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
        // 匹配块用内部标记，单独测（其它仍是旧式 `xxx>` 管线标记）。
        {
            let mut t = BlockTracker::new();
            let open = format!("{MATCH_OPEN}1");
            t.feed(&open);
            assert!(t.is_open(), "未开启：{open:?}");
            t.feed("内容");
            assert!(t.is_open(), "内容不应关闭：{open:?}");
            t.feed(MATCH_CLOSE);
            assert!(!t.is_open(), "未关闭：{open:?}");
        }
        let cases: Vec<(String, &str)> = vec![
            ("a:{".to_string(), "}"),
            ("a:[".to_string(), "]"),
            ("a:>>>".to_string(), "<<<"),
            ("#:>>>".to_string(), "<<<"),
            ("a:\"\"\"".to_string(), "\"\"\""),
            ("a:'''".to_string(), "'''"),
            (format!("a:{FUNC_OPEN}触发"), FUNC_CLOSE),
            (format!("a:{TRY_OPEN}触发"), TRY_CLOSE),
        ];
        for (open, close) in cases {
            let mut t = BlockTracker::new();
            t.feed(&open);
            assert!(t.is_open(), "未开启：{}", open);
            t.feed("内容");
            assert!(t.is_open(), "内容不应关闭：{}", open);
            t.feed(close);
            assert!(!t.is_open(), "未关闭：{} / {}", open, close);
        }
        // 循环框默认按旧版显式块处理（正文不缩进，由闭合行结束）。
        for (open, close) in [
            (format!("{LOOP_OPEN}i=2"), LOOP_CLOSE),
            (format!("{FOREVER_OPEN}1==1"), LOOP_CLOSE),
            (format!("{EACH_OPEN}v=%a%"), EACH_CLOSE),
        ] {
            let mut t = BlockTracker::new();
            t.feed_with_next(&open, Some("内容"));
            assert!(t.is_open(), "未开启：{}", open);
            t.feed("内容");
            assert!(t.is_open(), "内容不应关闭：{}", open);
            t.feed_with_next(close, None);
            assert!(!t.is_open(), "未关闭：{} / {}", open, close);
        }
    }

    #[test]
    fn blank_boundary_skips_block_internal_blanks() {
        let lines: Vec<String> = vec![
            format!("{MATCH_OPEN}1"),
            String::new(),
            "甲".to_string(),
            MATCH_CLOSE.to_string(),
            String::new(),
            "[f]main".to_string(),
        ];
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
