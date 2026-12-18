use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockFrame {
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
pub(super) enum IndentFrameKind {
    If,
    Match,
    Try,
    Loop,
    Func,
    /// `事务:` 缩进块（`提交:` / `回滚 变量:` 视为其同级分支）。
    Tx,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct IndentFrame {
    pub(super) width: usize,
    pub(super) kind: IndentFrameKind,
}

/// 判断一行是否为 Nebula2 缩进块的分支行（否则如果 条件: / 否则 / elif 条件: / else:）。
pub(super) fn is_indent_branch(line: &str) -> bool {
    python_elif_header(line).is_some()
        || python_else_header(line).is_some()
        || line == "提交:"
        || tx_rollback_var(line).is_some()
        || (line.starts_with("回滚 ") && line.trim_end().ends_with(':'))
}

/// 判断一行是否为 Nebula2 缩进块头。
pub(super) fn indent_frame_kind(line: &str, in_match: bool, is_match_header: bool) -> Option<IndentFrameKind> {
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
    pub(super) stack: Vec<BlockFrame>,
    pub(super) indent: Vec<IndentFrame>,
    /// 结构块（`@…{` / `@…[`）的闭合符栈：块内空行同样不切断词条。
    ///
    /// `键:{` 交给 `BlockFrame::Json`（旧写法已有处理），这里只收 `@` 开头的块头。
    pub(super) structs: Vec<char>,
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
pub(super) fn closes(kind: BlockKind, line: &str) -> bool {
    match kind {
        BlockKind::ValChain => line == "<<<",
        BlockKind::ValText => line == "\"\"\"",
        BlockKind::ValTextr => line == "'''",
        _ => block_close(line) == Some(kind),
    }
}
