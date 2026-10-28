//! 正则安全边界：有界编译缓存、模式/输入/输出大小限制与替换上限。
//!
//! 内置正则函数都经过这里编译与执行，避免用户提供的模式或输入把进程拖进
//! 长时间编译、超大分配或无上限替换。缓存只是加速，不改变匹配语义。

use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

/// 单个正则模式的最大字节数（UTF-8）。
pub const MAX_PATTERN_BYTES: usize = 8 * 1024;
/// 单次匹配/替换输入文本的最大字节数（UTF-8）。
pub const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// 替换结果的最大字节数。
pub const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
/// 一次正则替换允许的最大替换次数。
pub const DEFAULT_MAX_REPLACEMENTS: usize = 10_000;
/// NEBULA_REGEX_MAX_REPLACEMENTS 允许配置的上限，防止把保护关掉。
pub const MAX_REPLACEMENTS_LIMIT: usize = 1_000_000;
/// 带次数替换的累计扫描字节上限，避免 10000 次 × 大文本的平方级拷贝。
pub const MAX_REPLACE_WORK_BYTES: usize = 64 * 1024 * 1024;
/// 替换模板的最大字节数。模板会在每个匹配上重新解析，必须有上限。
pub const MAX_REPLACEMENT_BYTES: usize = 64 * 1024;

const MAX_CACHE_ENTRIES: usize = 64;
const REGEX_SIZE_LIMIT: usize = 2 * 1024 * 1024;

struct Cache {
    map: HashMap<String, Arc<Regex>>,
    fifo: VecDeque<String>,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| {
        Mutex::new(Cache {
            map: HashMap::new(),
            fifo: VecDeque::new(),
        })
    })
}

fn lock_cache() -> Option<std::sync::MutexGuard<'static, Cache>> {
    match cache().lock() {
        Ok(g) => Some(g),
        // 缓存锁被毒化时退化为不缓存，仍然继续编译，不能因此拒绝服务。
        Err(_) => None,
    }
}

/// 检查模式长度；语法错误由 compile 返回。
pub fn check_pattern(pattern: &str) -> Result<(), String> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(format!(
            "正则表达式过长：{} 字节，上限 {} 字节",
            pattern.len(),
            MAX_PATTERN_BYTES
        ));
    }
    Ok(())
}

/// 检查输入文本长度。
pub fn check_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(format!(
            "正则输入过长：{} 字节，上限 {} 字节",
            text.len(),
            MAX_TEXT_BYTES
        ));
    }
    Ok(())
}

/// 检查替换模板长度。模板会参与每个匹配的展开，避免超长模板造成 CPU/内存压力。
pub fn check_replacement(replacement: &str) -> Result<(), String> {
    if replacement.len() > MAX_REPLACEMENT_BYTES {
        return Err(format!(
            "正则替换模板过长：{} 字节，上限 {} 字节",
            replacement.len(),
            MAX_REPLACEMENT_BYTES
        ));
    }
    Ok(())
}

/// 编译正则，命中缓存时直接复用。语法错误原样返回 regex 的错误文本。
pub fn compile(pattern: &str) -> Result<Arc<Regex>, String> {
    check_pattern(pattern)?;
    if let Some(guard) = lock_cache() {
        if let Some(re) = guard.map.get(pattern) {
            return Ok(re.clone());
        }
    }

    let re = RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| e.to_string())?;
    let re = Arc::new(re);

    if let Some(mut guard) = lock_cache() {
        // 另一个线程可能已经编译了同一模式。
        if let Some(existing) = guard.map.get(pattern) {
            return Ok(existing.clone());
        }
        while guard.fifo.len() >= MAX_CACHE_ENTRIES {
            let Some(old) = guard.fifo.pop_front() else {
                break;
            };
            guard.map.remove(&old);
        }
        guard.fifo.push_back(pattern.to_string());
        guard.map.insert(pattern.to_string(), re.clone());
    }
    Ok(re)
}

/// 当前进程允许的替换次数。环境变量非法、为 0 或过大时回退到安全默认值。
pub fn replacement_limit() -> usize {
    std::env::var("NEBULA_REGEX_MAX_REPLACEMENTS")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .map(|n| n.min(MAX_REPLACEMENTS_LIMIT))
        .unwrap_or(DEFAULT_MAX_REPLACEMENTS)
}

fn too_many_replacements(limit: usize) -> String {
    format!("正则替换次数过多：上限 {} 次", limit)
}

fn output_too_large() -> String {
    format!("正则替换结果过大：上限 {} 字节", MAX_OUTPUT_BYTES)
}

fn work_too_large() -> String {
    format!("正则替换工作量过大：上限 {} 字节", MAX_REPLACE_WORK_BYTES)
}

/// 向输出追加一段文本，超过总输出上限时返回错误，不先分配再检查。
fn push_capped(out: &mut String, text: &str) -> Result<(), String> {
    let new_len = out
        .len()
        .checked_add(text.len())
        .ok_or_else(output_too_large)?;
    if new_len > MAX_OUTPUT_BYTES {
        return Err(output_too_large());
    }
    out.push_str(text);
    Ok(())
}

/// 按 regex crate 的替换模板语法展开捕获组，但每一步都检查输出上限。
///
/// 这里不直接调用 Captures::expand：它会把整个展开结果写进 String，像
/// “$0$0…$0” 这样的模板可能在检查之前就分配出数 GB 内存。解析规则与
/// regex-automata 保持一致：${name}、$name、$1、$$，未知引用展开为空。
fn expand_capped(
    caps: &regex::Captures<'_>,
    replacement: &str,
    out: &mut String,
) -> Result<(), String> {
    let bytes = replacement.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(off) = bytes[i..].iter().position(|&b| b == b'$') else {
            return push_capped(out, &replacement[i..]);
        };
        let dollar = i + off;
        push_capped(out, &replacement[i..dollar])?;

        // 末尾的孤立 $ 按字面量输出。
        if dollar + 1 >= bytes.len() {
            push_capped(out, "$")?;
            i = dollar + 1;
            continue;
        }
        // $$ 是转义的字面 $。
        if bytes[dollar + 1] == b'$' {
            push_capped(out, "$")?;
            i = dollar + 2;
            continue;
        }

        let (name_start, name_end, next) = if bytes[dollar + 1] == b'{' {
            let start = dollar + 2;
            let Some(close) = bytes[start..].iter().position(|&b| b == b'}') else {
                // 没有闭合花括号：只把当前 $ 当字面量，后面的 { 继续按普通文本处理。
                push_capped(out, "$")?;
                i = dollar + 1;
                continue;
            };
            let end = start + close;
            (start, end, end + 1)
        } else {
            let start = dollar + 1;
            let mut end = start;
            while end < bytes.len()
                && matches!(bytes[end], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_')
            {
                end += 1;
            }
            if end == start {
                // $ 后面不是合法引用字符：按字面量输出。
                push_capped(out, "$")?;
                i = dollar + 1;
                continue;
            }
            (start, end, end)
        };

        let name = &replacement[name_start..name_end];
        if let Ok(index) = name.parse::<usize>() {
            if let Some(m) = caps.get(index) {
                push_capped(out, m.as_str())?;
            }
        } else if let Some(m) = caps.name(name) {
            push_capped(out, m.as_str())?;
        }
        i = next;
    }
    Ok(())
}

/// 无次数参数的替换：按原文逐次匹配，输出与 replace_all 一致，但限制
/// 替换次数、输出大小，并用单遍扫描避免反复拼接。
pub fn replace_all_bounded(
    re: &Regex,
    src: &str,
    replacement: &str,
    limit: usize,
) -> Result<String, String> {
    check_replacement(replacement)?;
    let mut out = String::with_capacity(src.len().min(MAX_OUTPUT_BYTES));
    let mut last = 0usize;
    let mut count = 0usize;

    for caps in re.captures_iter(src) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        count += 1;
        if count > limit {
            return Err(too_many_replacements(limit));
        }
        push_capped(&mut out, &src[last..m.start()])?;
        expand_capped(&caps, replacement, &mut out)?;
        last = m.end();
    }

    push_capped(&mut out, &src[last..])?;
    Ok(out)
}

/// 带次数参数的替换：保持旧语义——每次都在“当前结果”里找第一个匹配并替换。
/// 额外限制次数、累计工作量和输出大小，防止 a → aa 这类指数增长。
pub fn replace_n_bounded(
    re: &Regex,
    src: &str,
    replacement: &str,
    n: usize,
    limit: usize,
) -> Result<String, String> {
    check_replacement(replacement)?;
    if n > limit {
        return Err(too_many_replacements(limit));
    }
    let mut res = src.to_string();
    let mut work = 0usize;
    for _ in 0..n {
        let Some(m) = re.find(&res) else {
            break;
        };
        let (s0, s1) = (m.start(), m.end());
        work = work.saturating_add(res.len());
        if work > MAX_REPLACE_WORK_BYTES {
            return Err(work_too_large());
        }
        let hay = &res[s0..s1];
        let Some(caps) = re.captures(hay) else {
            break;
        };
        let mut next = String::new();
        push_capped(&mut next, &res[..s0])?;
        expand_capped(&caps, replacement, &mut next)?;
        push_capped(&mut next, &res[s1..])?;
        res = next;
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_pattern_and_text() {
        let long_pattern = "a".repeat(MAX_PATTERN_BYTES + 1);
        assert!(compile(&long_pattern).unwrap_err().contains("过长"));

        let long_text = "a".repeat(MAX_TEXT_BYTES + 1);
        assert!(check_text(&long_text).unwrap_err().contains("输入过长"));
    }

    #[test]
    fn cache_reuses_compiled_regex() {
        let a = compile("(缓存)测试").unwrap();
        let b = compile("(缓存)测试").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn bounded_replace_all_stops_at_count_limit() {
        let re = compile("a").unwrap();
        let err = replace_all_bounded(&re, "aaaa", "b", 2).unwrap_err();
        assert!(err.contains("次数过多"), "{err}");
    }

    #[test]
    fn bounded_replace_all_rejects_oversized_output() {
        // 用捕获组展开把 8 MiB 输入放大到 16 MiB + 1 字节；展开过程本身
        // 也必须逐段检查上限，不能先分配再把错误报出来。
        let re = compile("a+").unwrap();
        let src = "a".repeat(MAX_TEXT_BYTES);
        // ${0} 必须用花括号，否则 $0x 会被解析成名为 0x 的捕获组。
        let err = replace_all_bounded(&re, &src, "${0}${0}x", 1).unwrap_err();
        assert!(err.contains("结果过大"), "{err}");
    }

    #[test]
    fn oversized_replacement_template_is_rejected() {
        let re = compile("a").unwrap();
        let replacement = "b".repeat(MAX_REPLACEMENT_BYTES + 1);
        let err = replace_all_bounded(&re, "a", &replacement, 1).unwrap_err();
        assert!(err.contains("模板过长"), "{err}");
    }

    #[test]
    fn bounded_replace_n_stops_on_exponential_growth() {
        let re = compile(".*").unwrap();
        let err = replace_n_bounded(&re, "a", "$0$0", 100, 100).unwrap_err();
        assert!(err.contains("结果过大"), "{err}");
    }

    #[test]
    fn bounded_replace_n_enforces_requested_count() {
        let re = compile("a").unwrap();
        let err = replace_n_bounded(&re, "a", "b", 11, 10).unwrap_err();
        assert!(err.contains("次数过多"), "{err}");
    }

    #[test]
    fn bounded_replace_all_matches_regex_replace_all() {
        for (pattern, src, replacement) in [
            ("(a)(b)?", "ab a", "$1-$2"),
            ("a*", "baaac", "<$0>"),
            ("(\\w+)@(\\w+)", "x@y z@w", "$2:$1"),
            ("(a)(b)?", "ab a", "$$-${1}-$2-$9-$"),
            ("(a)(b)?", "ab a", "$1a ${2} ${1}"),
            ("(a)(b)?", "ab a", "${no_close"),
        ] {
            let re = compile(pattern).unwrap();
            let expected = re.replace_all(src, replacement).to_string();
            let got = replace_all_bounded(&re, src, replacement, 100).unwrap();
            assert_eq!(got, expected, "pattern={pattern} src={src}");
        }
    }
}