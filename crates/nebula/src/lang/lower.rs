use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::runtime::render::template::{compile_segments, Seg};
use crate::base::util::{unescape_brackets, unescape_text};

#[derive(Default)]
pub struct FoldEnv {
    pub funcs: HashSet<String>,
    pub class_methods: HashMap<String, HashSet<String>>,
    pub no_func_fold: bool,
}

#[derive(Debug)]
pub(crate) struct SingleSlotCache {
    pub(crate) slot: u32,
    pub(crate) value: crate::runtime::core::value::Value,
    pub(crate) text: String,
}

#[derive(Debug)]
pub struct LowerPlan {
    pub segs: Vec<Seg>,
    /// 单槽输出最近一次的值与渲染结果（只缓存标量，容器/字节保持原路径）。
    pub(crate) single_cache: std::sync::Mutex<Option<SingleSlotCache>>,
}

impl Clone for LowerPlan {
    fn clone(&self) -> Self {
        Self {
            segs: self.segs.clone(),
            single_cache: std::sync::Mutex::new(None),
        }
    }
}

/// 为一条输出语句正文尝试生成 lowering 计划。
pub fn lower_leaf(text: &str) -> Option<Arc<LowerPlan>> {
    if !text.contains('%') || text.contains('$') || text.contains('[') {
        return None;
    }
    let un = unescape_brackets(&unescape_text(text));
    let segs = compile_segments(&un)
        .into_iter()
        .map(|s| match s {
            Seg::Var(name) if crate::runtime::core::value::is_plain_render_name(&name) => {
                Seg::Slot(crate::runtime::core::value::intern(&name))
            }
            other => other,
        })
        .collect();
    Some(Arc::new(LowerPlan {
        segs,
        single_cache: std::sync::Mutex::new(None),
    }))
}

/// [算术] 常量折叠：把文本中「内容不含 %/$、含运算符、且能被 [crate::runtime::num::count::count] 求值」的 [...] 段替换为其结果。仅用于会被 count_text 求值的上下文（条件、循环表达式、
pub fn fold_const_arith(text: &str) -> Option<String> {
    fold_const_arith_impl(text, true)
}

/// 对 $...$ 函数参数做常量算术折叠：仅替换「必然解析到函数/方法」的 $...$ 段内、 且内容不含空格的 [...]。
pub fn fold_const_arith_in_funcs(text: &str, env: &FoldEnv) -> Option<String> {
    if !text.contains('$') {
        return None;
    }
    let spans = crate::runtime::exec::interp::func_spans(text);
    if spans.is_empty() {
        return None;
    }
    let mut out = text.to_string();
    let mut changed = false;
    for (start, end) in spans.into_iter().rev() {
        let folded = {
            let inner = &out[start..end];
            if !span_is_foldable(inner, env) {
                None
            } else {
                fold_const_arith_impl(inner, false)
            }
        };
        if let Some(f) = folded {
            out.replace_range(start..end, &f);
            changed = true;
        }
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// 一个 $...$ 段的函数名是否「必然解析」（其参数随之必然被 count 求值）。
fn span_is_foldable(inner: &str, env: &FoldEnv) -> bool {
    if env.no_func_fold {
        return false;
    }
    let mut it = inner.split_whitespace();
    let Some(raw) = it.next() else {
        return false;
    };
    if let Some(cls) = raw.strip_prefix('.') {
        if cls.is_empty() || cls.contains('.') {
            return false;
        }
        let Some(method) = it.next() else {
            return false;
        };
        return env
            .class_methods
            .get(cls)
            .map_or(false, |s| s.contains(method));
    }
    if raw.contains('.') || raw.starts_with('%') {
        return false;
    }
    let name = raw.strip_prefix('!').unwrap_or(raw);
    !name.is_empty() && (crate::builtins::has_func(name) || env.funcs.contains(name))
}

fn fold_const_arith_impl(text: &str, allow_space: bool) -> Option<String> {
    if !text.contains('[') {
        return None;
    }
    // 原始字面量里的 [0-9] 不是算术：含原始字面量时放弃折叠，交给运行期按原文处理。
    if text.contains("r\"") || text.contains("r'") {
        return None;
    }
    let mut result = String::with_capacity(text.len());
    let mut start = 0usize;
    let mut changed = false;
    while start < text.len() {
        let Some(open_rel) = text[start..].find('[') else {
            break;
        };
        let open = start + open_rel;
        let Some(close_rel) = text[open + 1..].find(']') else {
            break;
        };
        let close = open + 1 + close_rel;
        result.push_str(&text[start..open]);
        let content = &text[open + 1..close];
        match fold_one(content, allow_space) {
            Some(v) => {
                result.push_str(&v);
                changed = true;
            }
            None => {
                result.push('[');
                result.push_str(content);
                result.push(']');
            }
        }
        start = close + 1;
    }
    result.push_str(&text[start..]);
    if changed {
        Some(result)
    } else {
        None
    }
}

/// 单个 [...] 内容的常量折叠；不可安全折叠时返回 None。
fn fold_one(content: &str, allow_space: bool) -> Option<String> {
    if content.contains('%') || content.contains('$') {
        return None;
    }
    if !allow_space && content.contains(' ') {
        return None;
    }
    if !content.contains(['+', '-', '*', '/', '^', '<', '>', '(', ')']) {
        return None;
    }
    match crate::runtime::num::count::count(content) {
        Ok(v) => Some(crate::runtime::core::value::convert::any_to_string(&v)),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_basic_constant_arith() {
        assert_eq!(fold_const_arith("[1+2*3]==7").as_deref(), Some("7==7"));
        assert_eq!(fold_const_arith("%a%<[10-1]").as_deref(), Some("%a%<9"));
    }

    #[test]
    fn fold_skips_non_constant_and_operatorless() {
        assert_eq!(fold_const_arith("[%a%+1]>0"), None);
        assert_eq!(fold_const_arith("[abc]"), None);
        assert_eq!(fold_const_arith("[1+]$"), None);
        assert_eq!(fold_const_arith("%a%>1"), None);
    }

    #[test]
    fn fold_leaves_unclosed_bracket_intact() {
        assert_eq!(fold_const_arith("x[1+2]").as_deref(), Some("x3"));
        assert_eq!(fold_const_arith("[1+2"), None);
        assert_eq!(fold_const_arith("尾[未闭合"), None);
    }

    #[test]
    fn lower_plan_only_for_plain_templates() {
        assert!(lower_leaf("你好 %名字%").is_some());
        assert!(lower_leaf("$函数 %a%$").is_none());
        assert!(lower_leaf("[1+2]%a%").is_none());
        assert!(lower_leaf("纯文本").is_none());
    }

    #[test]
    fn fold_in_funcs_only_inside_dollar() {
        crate::init();
        let empty = FoldEnv::default();
        assert_eq!(
            fold_const_arith_in_funcs("$计算 [1+2] 加 1$", &empty).as_deref(),
            Some("$计算 3 加 1$")
        );
        assert_eq!(
            fold_const_arith_in_funcs("$计算 [1+1]$ 中间 $计算 [2+2]$", &empty).as_deref(),
            Some("$计算 2$ 中间 $计算 4$")
        );
        assert_eq!(
            fold_const_arith_in_funcs("$!计算 [1+2] 加 1$", &empty).as_deref(),
            Some("$!计算 3 加 1$")
        );
        let env = FoldEnv {
            funcs: ["打招呼".to_string()].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(
            fold_const_arith_in_funcs("$打招呼 [1+2]$", &env).as_deref(),
            Some("$打招呼 3$")
        );
        assert_eq!(fold_const_arith_in_funcs("$未注册 [1+2]$", &env), None);

        let mut class_methods = HashMap::new();
        class_methods.insert(
            "玩家".to_string(),
            ["回显".to_string()].into_iter().collect::<HashSet<_>>(),
        );
        let cenv = FoldEnv {
            class_methods,
            ..Default::default()
        };
        assert_eq!(
            fold_const_arith_in_funcs("$.玩家 回显 [1+2]$", &cenv).as_deref(),
            Some("$.玩家 回显 3$")
        );
        assert_eq!(fold_const_arith_in_funcs("$.玩家 未知 [1+2]$", &cenv), None);
        assert_eq!(fold_const_arith_in_funcs("$a.回显 [1+2]$", &cenv), None);
        assert_eq!(fold_const_arith_in_funcs("a:new $玩家 [1+2]$", &cenv), None);

        assert_eq!(fold_const_arith_in_funcs("[1+2] $计算$", &empty), None);
        assert_eq!(fold_const_arith_in_funcs("$计算 [1 + 2]$", &empty), None);
        assert_eq!(fold_const_arith_in_funcs("\\$ [1+2]", &empty), None);
    }
}
