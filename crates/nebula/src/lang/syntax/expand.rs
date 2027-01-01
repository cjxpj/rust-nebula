use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EndKind {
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

/// 识别需要 `结尾` 收尾的块头。
pub(super) fn end_block_header(t: &str) -> Option<EndKind> {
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
pub(super) fn match_open_text(t: &str) -> bool {
    t.len() > "匹配:".len() && t.starts_with("匹配:")
}

/// 匹配块的分支头：`如果是:值` / 裸 `如果是:` / `否则`。
pub(super) fn is_match_branch_head(t: &str) -> bool {
    t.starts_with(MATCH_CASE_HEAD) || python_else_header(t).is_some()
}

/// 闭合行判断，兼容展开阶段写出的 `// 如果尾` / `// 结尾` 注释形态。
pub(super) fn is_close_line(t: &str, keyword: &str) -> bool {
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
                if is_close_line(nt, "结尾") {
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
pub(super) fn end_is_if_branch(t: &str) -> bool {
    python_elif_header(t).is_some() || python_else_header(t).is_some()
}

/// 解析闭合行与折叠次数：`如果尾` / `结尾` 返回 1，`如果尾x4` / `结尾x3` 返回 4 / 3（兼容全角 `×`）。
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

/// 把 `结尾` 风格源码改写为等价的缩进源码（`结尾` / `如果尾` 变为同级注释，行数不变）。
/// `如果尾` 只闭合最近一个 `如果:` 块；判断块只认 `如果尾`，`结尾` 只闭合其它块。
/// 闭合行可折叠：`如果尾x4` 等于连写 4 个 `如果尾`，`结尾x3` 等于连写 3 个 `结尾`。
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

pub(super) struct ExpandedLines {
    pub(super) lines: Vec<String>,
    pub(super) line_nums: Vec<i64>,
    pub(super) current_line: i64,
}

impl ExpandedLines {
    pub(super) fn push(&mut self, line: String) {
        self.lines.push(line);
        self.line_nums.push(self.current_line);
    }
}

pub fn expand_end_blocks_full(lines: &[String], line_nums: &[i64]) -> EndBlockExpansion {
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
    // 多行匿名结构类型块折叠后跳过的行下标（`a=@{ … }` 的正文与闭合行）。
    let mut skip_to = 0usize;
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
        if skip_to > i {
            continue;
        }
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
            // 头部预编译指令（`//@资源` / `//@一次性资源` / `//@注册` 等）必须保留，
            // 否则文件里一旦出现块语法，指令就会被块展开丢掉。
            if t.starts_with("//@") {
                out.push(raw.clone());
            }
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
                if crate::lang::parser::shared::json_block_open(t) {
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
        // 多行匿名结构类型块：`a=@{ … }` / `a?=@{ … }`，折叠成单行 `a=@{键:类型, ...}`。
        if frames.is_empty() && arrays.is_empty() && json_buf.is_none() {
            // 旧写法 `a=?@{` / `a=？@{`：可空标记已移到变量名后（`a?=@{`）。
            if t.trim_end().ends_with("=?@{") || t.trim_end().ends_with("=？@{") {
                issues.push((
                    line_no(i),
                    "可空写法改为 `?=@{`（`?` / `？` 紧跟变量名，如 `a?=@{`）".to_string(),
                ));
                let parsed = crate::lang::syntax::parse_typed_struct_block(lines, i + 1);
                skip_to = parsed.close_idx.saturating_add(1).min(lines.len());
                continue;
            }
            if let Some(prefix) = crate::lang::syntax::return_type_block_head(t) {
                let parsed = crate::lang::syntax::parse_typed_struct_block(lines, i + 1);
                for (idx, msg) in parsed.errors {
                    let no = if idx < lines.len() {
                        line_no(idx)
                    } else {
                        line_no(i)
                    };
                    issues.push((no, msg));
                }
                if !parsed.suffix.is_empty() {
                    issues.push((line_no(i), "返回类型结构块闭合行后不能再写内容".to_string()));
                }
                out.push(format!(
                    "{}{} => @{{{}}}",
                    "    ".repeat(level),
                    prefix,
                    parsed.fields
                ));
                skip_to = parsed.close_idx.saturating_add(1).min(lines.len());
                continue;
            }
            if let Some(head) = crate::lang::syntax::typed_struct_block_head(t) {
                let parsed = crate::lang::syntax::parse_typed_struct_block(lines, i + 1);
                for (idx, msg) in parsed.errors {
                    let no = if idx < lines.len() {
                        line_no(idx)
                    } else {
                        line_no(i)
                    };
                    issues.push((no, msg));
                }
                let mut line = format!(
                    "{}{}=@{{{}}}{}{}",
                    "    ".repeat(level),
                    head.prefix,
                    parsed.fields,
                    if head.optional { "?" } else { "" },
                    parsed.suffix
                );
                if head.implicit_let && parsed.suffix.is_empty() {
                    line.push(':');
                }
                out.push(line);
                skip_to = parsed.close_idx.saturating_add(1).min(lines.len());
                continue;
            }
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
                out.push(format!(
                    "{}{}:{{{}}}",
                    "    ".repeat(lvl),
                    path,
                    buf.join("")
                ));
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
            let append = inc_target.map(str::to_string).or_else(|| {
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
            arrays.push((
                var,
                frames.len(),
                Some(ArrayClose::Append(target.to_string())),
            ));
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
        if let Some(count) = close_repeat(t, "结尾") {
            if count == 0 {
                issues.push((line_no(i), "折叠闭合次数必须 ≥ 1（`结尾x0`）".to_string()));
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
                                    "判断块只能用 `如果尾` 闭合（`结尾` 只闭合其它块）".to_string()
                                } else {
                                    format!(
                                        "`结尾x{count}` 碰到的最后一个块是判断块：判断块只能用 `如果尾` 闭合"
                                    )
                                },
                            ));
                        }
                        out.push(format!("{}// 结尾", "    ".repeat(level)));
                        closed += 1;
                    }
                    None => break,
                }
            }
            if closed < count {
                issues.push((
                    line_no(i),
                    if count == 1 {
                        "多余的 `结尾`（没有打开的块）".to_string()
                    } else {
                        format!("`结尾x{count}` 折叠次数过多：只找到 {closed} 个可闭合的块")
                    },
                ));
                if closed == 0 {
                    out.push("// 结尾".to_string());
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
    // 文件末尾仍开着的块按隐式收尾处理：块体到文件结束为止，不再要求补 `结尾` / `如果尾`。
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

/// 文件是否包含块语法（块头 / 分支 / `结尾` / `如果尾`）；不含块的文件保持原样，不参与展开。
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
        if close_repeat(t, "结尾").is_some()
            || close_repeat(t, "如果尾").is_some()
            || end_block_header(t).is_some()
            || end_is_if_branch(t)
            || struct_block_header(return_prefix(t).1).is_some()
            || member_block_head(return_prefix(t).1).is_some()
            || crate::lang::syntax::typed_struct_block_head(t).is_some()
            || crate::lang::syntax::return_type_block_head(t).is_some()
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
