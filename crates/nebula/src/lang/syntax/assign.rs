use super::*;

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
    /// `pub .变量:值`：显式声明库作用域公开变量（写入库模块并标记公开）。
    Pub,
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
    /// `pub .变量:值` / `pub const .变量:值`：显式写入库模块并标记为公开（跨库可读）。
    pub lib_scope: bool,
}

/// 拆分行首的声明关键字：let / const （关键字后须跟一个空格）。
pub(super) fn split_decl(text: &str) -> (Decl, &str) {
    for (kw, decl) in [("let ", Decl::Let), ("const ", Decl::Const)] {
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

/// 单个赋值变量名的最大 UTF-8 字节数。
pub const MAX_ASSIGN_KEY_BYTES: usize = 64;

/// 赋值行词法：变量名:值 / +:值 / +::值 / -:值 / *:值 / /:值 / ::值，以及声明式 let / const 前缀。
pub fn lex_assign(text: &str) -> Option<Assign> {
    if text.is_empty() {
        return None;
    }
    // `pub .变量:值`（公开库变量）/ `pub const .变量:值`（公开锁定库常量）。
    let pub_decl = if let Some(rest) = text.strip_prefix("pub const ") {
        let rest = rest.trim_start();
        rest.strip_prefix('.')
            .filter(|r| !r.is_empty() && !r.starts_with('.'))
            .map(|r| (Decl::Const, r))
    } else if let Some(rest) = text.strip_prefix("pub ") {
        let rest = rest.trim_start();
        rest.strip_prefix('.')
            .filter(|r| !r.is_empty() && !r.starts_with('.'))
            .map(|r| (Decl::Pub, r))
    } else {
        None
    };
    let (decl, body, lib_scope) = match pub_decl {
        Some((decl, body)) => (decl, body, true),
        None => {
            let (decl, body) = split_decl(text);
            (decl, body, false)
        }
    };
    // 公开库作用域多值声明 `pub .甲,.乙:值`：后续键可带前导点，剥掉后按普通多值赋值解析。
    let normalized_dot;
    let body = if lib_scope && body.contains(',') {
        normalized_dot = normalize_dot_multi_keys(body)?;
        normalized_dot.as_str()
    } else {
        body
    };
    // `pub .变量=JSON{函数}` 交给 lex_func_list_decl 处理，不当作类型标注。
    if lib_scope
        && body
            .split_once('=')
            .is_some_and(|(_, rhs)| crate::lang::types::is_func_list_type(rhs))
    {
        return None;
    }
    // 声明式类型标注 `let 名=类型:值`：变量名在前，`=` 后是类型。
    if let Some(mut a) = split_typed_decl(decl, body) {
        a.lib_scope = lib_scope;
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
    let key = body[..i].to_string();
    // 变量名 ≤ 64 字节：单键按整键算，多值赋值按每个变量名分别算（合计可超过 64）。
    if !key.contains(',') && i > MAX_ASSIGN_KEY_BYTES {
        return None;
    }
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
    } else {
        (AssignOp::Value, rest.strip_prefix(':')?)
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
            !k.is_empty()
                && k.len() <= MAX_ASSIGN_KEY_BYTES
                && k.chars().all(|c| c.is_alphanumeric() || c == '_')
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
        lib_scope,
    })
}

/// `.变量=JSON{函数}`（私有）/ `pub .变量=JSON{函数}`（公开）：声明库作用域函数列表变量，返回变量名与是否公开。
pub fn lex_func_list_decl(text: &str) -> Option<(String, bool)> {
    let t = text.trim();
    let (body, public) = if let Some(rest) = t.strip_prefix("pub ") {
        match rest.trim_start().strip_prefix('.') {
            Some(r) if !r.is_empty() && !r.starts_with('.') => (r, true),
            _ => return None,
        }
    } else {
        match t.strip_prefix('.') {
            Some(r) if !r.is_empty() && !r.starts_with('.') => (r, false),
            _ => return None,
        }
    };
    let (name, rhs) = body.split_once('=')?;
    let name = name.trim();
    if name.is_empty()
        || name.len() > MAX_ASSIGN_KEY_BYTES
        || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
        || !crate::runtime::core::value::is_static_var_name(name)
    {
        return None;
    }
    crate::lang::types::is_func_list_type(rhs).then(|| (name.to_string(), public))
}

/// 剥掉多值库作用域声明里后续键的前导点：`甲,.乙,.丙:值` → `甲,乙,丙:值`。
/// 首个键的前导点已由调用方剥掉；后续每个键允许带一个点。
fn normalize_dot_multi_keys(body: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut i = 0usize;
    let mut out = String::with_capacity(body.len());
    let mut index = 0usize;
    loop {
        if index > 0 && bytes.get(i) == Some(&b'.') {
            i += 1;
        }
        let k = scan_key_prefix_dyn(&body[i..], false);
        if k == 0 {
            return None;
        }
        out.push_str(&body[i..i + k]);
        i += k;
        index += 1;
        match bytes.get(i) {
            Some(b',') => {
                out.push(',');
                i += 1;
            }
            Some(b':') | Some(b'+') | Some(b'-') | Some(b'*') | Some(b'/') | None => {
                out.push_str(&body[i..]);
                return Some(out);
            }
            _ => return None,
        }
    }
}

/// `.变量:值` 形式的库作用域赋值：剥掉前导点后按普通赋值解析（只认隐式赋值，不含成员路径）；
/// 支持多值赋值 `.甲,.乙:值`（每个键都必须写前导点）。
pub fn lex_dot_assign(text: &str) -> Option<Assign> {
    let body = text.strip_prefix('.')?;
    let normalized = if body.contains(',') {
        normalize_dot_multi_keys(body)?
    } else {
        body.to_string()
    };
    let a = lex_assign(&normalized)?;
    if a.decl != Decl::None || a.ty.is_some() {
        return None;
    }
    let keys_ok = a
        .key
        .split(',')
        .all(|k| crate::runtime::core::value::is_static_var_name(k.trim()));
    keys_ok.then_some(a)
}

/// 识别 `new $类名 参数...$` 右值：返回整段 `$...$`（运行期按普通调用切分参数）。
pub(super) fn parse_new_assign_value(op: AssignOp, value: &str) -> Option<String> {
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
    if crate::runtime::exec::interp::find_call_close(call, 0) != Some(call.len() - 1) {
        return None;
    }
    Some(call.to_string())
}

/// 成员带类型赋值 `基.成员=类型:值`：返回（基, 成员, 类型文本, 值原文）。
///
/// 只接受纯标识符的 `基.成员` 与可解析的类型表达式；值可以是空串（只声明字段类型）。
pub fn member_typed_assign(text: &str) -> Option<(&str, &str, &str, &str)> {
    let (lhs, rest) = crate::runtime::core::inputs::split_once_top_level(text, '=')?;
    let lhs = lhs.trim();
    let (base, member) = lhs.split_once('.')?;
    let base = base.trim();
    let member = member.trim();
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !plain(base) || !plain(member) {
        return None;
    }
    let (ty, value) = crate::runtime::core::inputs::split_once_top_level(rest, ':')?;
    let ty = ty.trim();
    if ty.is_empty() || !crate::lang::types::is_type_expr(ty) {
        return None;
    }
    Some((base, member, ty, value))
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

/// 拆分声明式类型标注赋值：`文本`=`名称:内容` → 变量 `名称`、类型 `文本`、值 `内容`。
///
/// 只认第一个顶层 `=`：变量名在前，`=` 后是类型与值（用第一个顶层 `:` 分隔）。
/// 省略声明关键字（`名=类型:值`）等价 `let 名=类型:值`；`=` 前不是纯变量名、
/// 或 `=` 后解析不出类型（含 `@结构体` 引用）时返回 None，交回普通赋值解析。
pub(super) fn split_typed_decl(decl: Decl, body: &str) -> Option<Assign> {
    let (key, rest) = crate::runtime::core::inputs::split_once_top_level(body, '=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    // `目标,ok=类型:值`（逗号断言）：逗号两侧都必须是纯变量名，且只允许两个名字。
    let comma_ok = if key.contains(',') {
        let names: Vec<&str> = key.split(',').collect();
        if names.len() != 2
            || names.iter().any(|n| {
                n.is_empty()
                    || n.trim() != *n
                    || n.len() > MAX_ASSIGN_KEY_BYTES
                    || scan_key_prefix_dyn(n, true) != n.len()
            })
        {
            return None;
        }
        true
    } else {
        if key.len() > MAX_ASSIGN_KEY_BYTES || scan_key_prefix_dyn(key, true) != key.len() {
            return None;
        }
        false
    };
    let (ty, value) = match crate::runtime::core::inputs::split_once_top_level(rest, ':') {
        Some((ty, value)) => (ty.trim(), value),
        // 省略关键字时只认带值的 `名=类型:值`，避免把 `名=类型` 这类文本行吞成赋值。
        None if decl == Decl::None => return None,
        None => (rest.trim(), ""),
    };
    if ty.is_empty() || !crate::lang::types::is_type_expr(ty) {
        return None;
    }
    // 动态键名（`let AT%n%=数值:值`）不做类型检查；逗号断言的类型要保留给运行期判断。
    let ty = (comma_ok || crate::runtime::core::value::is_static_var_name(key))
        .then(|| ty.to_string());
    Some(Assign {
        key: key.to_string(),
        op: AssignOp::Value,
        value: value.to_string(),
        decl: if decl == Decl::None { Decl::Let } else { decl },
        ty,
        lib_scope: false,
    })
}

/// 拆分 `如果:` 头部的初始化语句与条件：`赋值;条件` → `Some((赋值, 条件))`。
///
/// 左侧必须是可识别的赋值语句；`;` 只在 `$...$` 调用与引号之外生效，条件为空时不拆分。
pub fn split_if_init(cond: &str) -> Option<(&str, &str)> {
    let bytes = cond.as_bytes();
    let mut i = 0usize;
    let mut in_dollar = false;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut semi = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if in_dollar {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'$' {
                in_dollar = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'$' => in_dollar = true,
            b'"' | b'\'' => quote = Some(c),
            b';' => {
                semi = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let idx = semi?;
    let init = cond[..idx].trim();
    let rest = cond[idx + 1..].trim();
    if init.is_empty() || rest.is_empty() {
        return None;
    }
    lex_assign(init)?;
    Some((init, rest))
}

/// 拆分赋值行；非赋值行算子为 `None`。
pub fn val_text_test(text: &str) -> (Option<crate::lang::syntax::AssignOp>, String, String) {
    match crate::lang::syntax::lex_assign(text) {
        Some(a) => (Some(a.op), a.key, a.value),
        None => (None, String::new(), String::new()),
    }
}
