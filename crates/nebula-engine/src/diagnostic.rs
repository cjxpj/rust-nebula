//! 结构化诊断：稳定的错误码 + 文件 / 行 / 列定位。
//!
//! 所有编译期诊断（`BuildWarning`）都带 `code` 与 `column`：
//! - `code`：`NEBnnnn` 形式的稳定标识，供文档、面板与测试引用；
//! - `line` / `column`：1 起算；`column` 按 **Unicode 字符** 计数（不是字节）。

/// 诊断错误码表。
pub mod code {
    /// 未分类的通用诊断（历史调用点）。
    pub const GENERIC: &str = "NEB0000";
    /// 词条定义写在头部（会被并入头部中间件）。
    pub const HEADER_ENTRY_DEF: &str = "NEB0001";
    /// 文本框内容是合法 JSON（建议改用 JSON 框）。
    pub const TEXTBOX_JSON: &str = "NEB0002";
    /// `循环>` 缺少 `=` 次数。
    pub const LOOP_COUNT_REQUIRED: &str = "NEB0003";
    /// `$...$` 未闭合。
    pub const UNCLOSED_DOLLAR: &str = "NEB0004";
    /// 资源加载失败。
    pub const RESOURCE_LOAD_FAILED: &str = "NEB0005";
    /// 引入失败。
    pub const IMPORT_FAILED: &str = "NEB0006";
    /// 库私有函数与本词库同名定义冲突。
    pub const LIB_PRIVATE_CONFLICT: &str = "NEB0008";
    /// 引入链警告（路径 / 数量 / 循环引入等）。
    pub const IMPORT_WARNING: &str = "NEB0009";
    /// 引入链错误（越界 / 非法目标 / 读取失败等）。
    pub const IMPORT_ERROR: &str = "NEB0010";
    /// Nebula2 缩进块的缩进不符合 Python 式规则。
    pub const INDENT_IF_INDENT: &str = "NEB0011";
    /// `#引入=` 旧写法已移除。
    pub const LEGACY_IMPORT_REMOVED: &str = "NEB0012";
    /// `>终止` 不接受文案（应改用 `>返回 文案`）。
    pub const STOP_WITH_TEXT: &str = "NEB0013";
    /// 旧语法（`//@Nebula`）下把 Nebula2 冒号块头 / 函数框头当作赋值。
    pub const RESERVED_BLOCK_KEY: &str = "NEB0014";
    /// 读取了本词库内从未声明 / 赋值的变量（运行期会原样输出 `%名%`）。
    pub const UNDEFINED_VAR: &str = "NEB0015";
    /// 调用了本词库内不存在、也不是内置函数的函数名（运行期会原样输出 `$名$`）。
    pub const UNDEFINED_FUNC: &str = "NEB0016";
    /// 函数头旧写法 `[函数=规则]名称` 已移除。
    pub const LEGACY_FUNC_PARAM: &str = "NEB0017";
    /// 函数头括号内只允许命名参数（不接受数字规则）。
    pub const INVALID_FUNC_PARAM: &str = "NEB0018";
    /// 赋值后从未被引用的变量（疑似死代码）。
    pub const UNUSED_VAR: &str = "NEB0019";
    /// `[...]` 看起来是正则字符类，但会被当作算术求值（如 `[0-9]` → `-9`）。
    pub const REGEX_CHAR_CLASS: &str = "NEB0020";
    /// 调用实参个数超过函数声明允许的上限（运行期会报参数数量错误）。
    pub const TOO_MANY_ARGS: &str = "NEB0021";
}

/// 把字节下标换算为 1 起算的字符列号（UTF-8 安全）。
pub fn column_at(line: &str, byte_idx: usize) -> i64 {
    let idx = byte_idx.min(line.len());
    // 防御：落在多字节字符中间时向前退到字符边界。
    let mut idx = idx;
    while idx > 0 && !line.is_char_boundary(idx) {
        idx -= 1;
    }
    line[..idx].chars().count() as i64 + 1
}

/// 行首空白（空格 / 制表符）之后的 1 起算列号。
pub fn indent_column(line: &str) -> i64 {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent = line.len() - trimmed.len();
    column_at(line, indent)
}

/// 在候选名中找与 `target` 最接近的一个，用于拼写纠错提示。
///
/// 只在编辑距离足够小的时候返回：`target` ≤ 3 个字符时阈值 1，否则 2；
/// 距离相同取先遍历到的候选。`target` 为空时返回 `None`。
pub fn nearest_name<T, I>(target: &str, candidates: I) -> Option<String>
where
    T: AsRef<str>,
    I: IntoIterator<Item = T>,
{
    let t: Vec<char> = target.chars().collect();
    if t.is_empty() {
        return None;
    }
    let limit = if t.len() <= 3 { 1 } else { 2 };
    let mut best: Option<(usize, String)> = None;
    for c in candidates {
        let c = c.as_ref();
        if c.is_empty() || c == target {
            continue;
        }
        let cs: Vec<char> = c.chars().collect();
        if cs.len().abs_diff(t.len()) > limit {
            continue;
        }
        let d = levenshtein(&t, &cs);
        if d <= limit && best.as_ref().map_or(true, |(bd, _)| d < *bd) {
            best = Some((d, c.to_string()));
        }
    }
    best.map(|(_, s)| s)
}

/// 按字符计算的编辑距离（词库名多为中文 / 混合标识符，按字节算会放大距离）。
fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_name_finds_close_typo() {
        let names = ["计算", "名字", "设置系统变量"];
        assert_eq!(nearest_name("记算", names).as_deref(), Some("计算"));
        assert_eq!(nearest_name("名子", names).as_deref(), Some("名字"));
        // 差距过大：不提示。
        assert_eq!(nearest_name("完全无关", names), None);
    }

    #[test]
    fn nearest_name_skips_long_distance() {
        // 3 字符阈值 1：长度差 2 不提示，距离 1 提示。
        assert_eq!(nearest_name("abc", ["abcde"]), None);
        assert_eq!(nearest_name("abc", ["abd"]).as_deref(), Some("abd"));
        assert_eq!(nearest_name("abcd", ["abce"]).as_deref(), Some("abce"));
    }
}
