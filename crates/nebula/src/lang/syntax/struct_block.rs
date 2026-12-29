use super::*;

/// 结构块头：`@名称{` / `@{` / `变量:@名称{` / `变量:@{` / `键:{`（闭合行都是单独的 `}`）。
pub enum StructHead<'a> {
    /// 复制 `[JSON]` 常量得到实例。
    Struct { target: &'a str, name: &'a str },
    /// 新建空对象（匿名的 `@{` / `变量:@{`）。
    Object { target: &'a str },
    /// 内联 JSON 块：块内行原样拼成一段 JSON 文本写入该键。
    Json { target: &'a str },
}

pub(super) fn plain_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// 结构块目标：单段标识符，或 `a.b.c` 点路径（每段都是标识符）。
pub(super) fn plain_ident_path(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(|seg| plain_ident(seg.trim()))
}

/// `@%变量%`：从变量里的对象复制，与 `@结构体名` 同形。
pub(super) fn var_ref(s: &str) -> bool {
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
pub(super) fn inc_struct_target(t: &str) -> Option<(&str, &str)> {
    let (target, rest) = t.split_once("+:")?;
    let target = target.trim();
    if !plain_ident_path(target) {
        return None;
    }
    let rest = rest.trim_start();
    (rest.starts_with('@') && rest.ends_with('{')).then_some((target, rest))
}

/// `对象.字段+:@[` 的成员追加数组块头：返回追加目标路径（单段变量走 `变量+:@[` 原有分支）。
pub(super) fn inc_array_member_target(t: &str) -> Option<&str> {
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
pub(super) fn member_block_head(t: &str) -> Option<(&str, &str)> {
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
pub(super) fn return_prefix(t: &str) -> (bool, &str) {
    for kw in ["返回", "return"] {
        if let Some(rest) = t.strip_prefix(kw) {
            if rest.chars().next().is_some_and(char::is_whitespace) {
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

/// `[JSON]` 正文里的内联结构声明块头：`键=@{` / `键?=@{`（闭合行 `}`）。
///
/// 块内是字段声明（`键=类型` / `键?=类型` …），只描述结构、不产生值，与运行时对象块区分开。
pub fn inline_json_shape_header(t: &str) -> bool {
    let t = t.trim();
    let Some(head) = t.strip_suffix('{') else {
        return false;
    };
    let Some((lhs, rhs)) = crate::runtime::core::inputs::split_once_top_level(head, '=') else {
        return false;
    };
    if lhs.trim().is_empty() {
        return false;
    }
    rhs.trim() == "@"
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
    // 多行匿名结构类型块 `a=@{ … }`：块内是字段类型声明，闭合行 `}`。
    if super::type_block::typed_struct_block_head(head).is_some() {
        return Some(StructBlockKind::Object);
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
pub(super) enum StructClose {
    /// 普通变量 / 字段路径：块内行已逐条写入，闭合处不再补语句。
    None,
    /// 数组元素：闭合处 `数组+:%对象%` 追加。
    Append(String),
    /// 类成员（`.成员`）：闭合处 `.成员:%对象%` 一次赋给成员。
    Member(String),
}

/// 结构体数组块 `变量:@[` / `@[` / `返回 @[` 的闭合动作。
#[derive(Clone)]
pub(super) enum ArrayClose {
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
pub(super) fn is_json_entry_head(t: &str) -> bool {
    if !t.starts_with('[') {
        return false;
    }
    let (category, class, param, _) = parse_trigger_prefix(t);
    matches!(category.as_str(), "JSON" | "公开JSON") && class.is_empty() && param.is_empty()
}

/// 结构块里子节点的完整写入路径：`父路径.键`（父路径为空时就是键本身）。
pub(super) fn child_path(parent: Option<&str>, target: &str, gen: impl FnOnce() -> String) -> String {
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
