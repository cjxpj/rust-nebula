pub mod code {
    pub const GENERIC: &str = "NEB0000";
    pub const HEADER_ENTRY_DEF: &str = "NEB0001";
    pub const TEXTBOX_JSON: &str = "NEB0002";
    pub const LOOP_COUNT_REQUIRED: &str = "NEB0003";
    pub const UNCLOSED_DOLLAR: &str = "NEB0004";
    pub const RESOURCE_LOAD_FAILED: &str = "NEB0005";
    pub const IMPORT_FAILED: &str = "NEB0006";
    pub const LIB_PRIVATE_CONFLICT: &str = "NEB0008";
    pub const IMPORT_WARNING: &str = "NEB0009";
    pub const IMPORT_ERROR: &str = "NEB0010";
    pub const INDENT_IF_INDENT: &str = "NEB0011";
    pub const UNDEFINED_VAR: &str = "NEB0015";
    pub const UNDEFINED_FUNC: &str = "NEB0016";
    pub const INVALID_FUNC_PARAM: &str = "NEB0018";
    pub const UNUSED_VAR: &str = "NEB0019";
    pub const REGEX_CHAR_CLASS: &str = "NEB0020";
    pub const TOO_MANY_ARGS: &str = "NEB0021";
    pub const EXT_LOAD_FAILED: &str = "NEB0022";
    pub const DEP_MISMATCH: &str = "NEB0023";
    pub const IMPORT_AT_REMOVED: &str = "NEB0024";
    pub const NESTED_CALL: &str = "NEB0030";
    pub const UNCLOSED_CALL: &str = "NEB0031";
    pub const LEGACY_SYNTAX: &str = "NEB0032";
}

/// 把字节下标换算为 1 起算的字符列号（UTF-8 安全）。
pub fn column_at(line: &str, byte_idx: usize) -> i64 {
    let idx = byte_idx.min(line.len());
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

/// 在候选名中找与 target 最接近的一个，用于拼写纠错提示。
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
        assert_eq!(nearest_name("完全无关", names), None);
    }

    #[test]
    fn nearest_name_skips_long_distance() {
        assert_eq!(nearest_name("abc", ["abcde"]), None);
        assert_eq!(nearest_name("abc", ["abd"]).as_deref(), Some("abd"));
        assert_eq!(nearest_name("abcd", ["abce"]).as_deref(), Some("abce"));
    }
}
