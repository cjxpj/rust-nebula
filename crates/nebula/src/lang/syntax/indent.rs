use super::*;

/// 取一行行首缩进宽度（空格计 1，制表符计 4）。
pub(super) fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// 取行首连续空格 / 制表符。
pub(super) fn leading_ws(line: &str) -> &str {
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    &line[..n]
}

/// 两个行首空白串的公共字节前缀长度（空格 / 制表符按字面比较）。
pub(super) fn common_ws_len(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// 文本块去缩进量：所有非空正文行行首空白的公共前缀；
/// 结束定界符有缩进时也参与（顶格的结束定界符不约束正文）。
pub(super) fn text_block_dedent_len(lines: &[(i64, String)], close_indent: &str) -> usize {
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
pub(super) fn dedent_text_line(line: &str, len: usize) -> String {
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
pub(super) fn split_loop_decl(line: &str) -> (bool, &str) {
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
pub(super) fn is_bare_name(s: &str) -> bool {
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
                if p.is_empty() || !crate::lang::types::valid_type_var(p) {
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
pub(super) fn close_indent_frames(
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
pub(super) enum LeafCopy {
    Text(&'static str),
    Json(i32),
    Chain,
}

impl LeafCopy {
    pub(super) fn closed(&mut self, t: &str) -> bool {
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
pub(super) fn leaf_open(t: &str) -> Option<LeafCopy> {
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
