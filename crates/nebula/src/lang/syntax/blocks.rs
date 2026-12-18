use super::*;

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
pub(super) const MATCH_ASSIGN_OPEN: &str = "\u{1}匹配:";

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
pub(super) fn is_tx_header(line: &str) -> bool {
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
