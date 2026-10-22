//! 叶子语句的编译期 lowering（原型 / 验证用）。
//!
//! 现状：`Op::Line` 的正文每执行一次，都要在运行期做「字符串扫描 + 全局分段缓存查找」
//! 才能完成 `%变量%` 插值（`template::compile_segments_cached` 每次都要锁 `Mutex` 并按
//! 整串做一次 `HashMap` 查找）。本模块在**编译期**把 `%..%` 分段一次性算好并挂在指令上，
//! 运行期直接按分段渲染（[`crate::template::render_segments`]），省去缓存查找与字符串重扫。
//!
//! 另提供 `[算术]` 的**编译期常量折叠**：条件 / 循环表达式里「纯常量算术」在编译期算成
//! 字面量，运行期不再需要 lex + parse + `BigInt` 求值。
//!
//! 两者都只做「可证明等价」的改写，无法安全 lower 时返回 `None`，运行期回退原路径。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::template::{compile_segments, Seg};
use crate::util::unescape_text;

/// 编译期「可安全折叠」的环境。
///
/// `$名 参数$` 只有在其**必然解析到函数/方法**时，参数的 `[算术]` 才会被引擎求值，
/// 折叠才与运行期等价（未命中会原样回显 `$...$`）。
#[derive(Default)]
pub struct FoldEnv {
    /// 可调用函数名（本地函数 + 注入原生函数）。内置函数另行用 `crate::funcs::has_func` 判定。
    pub funcs: HashSet<String>,
    /// 类对象调用（`$.类名 方法 …$`）可解析的「类名 -> 方法名集合」
    /// （含继承链的脚本方法 + 原生 `fn_map` 方法）。实例变量形态无法在此表达。
    pub class_methods: HashMap<String, HashSet<String>>,
    /// 禁用 `$...$` 参数的常量折叠（含内置函数）。
    ///
    /// 预编译产物用此开关编译：产物可能在其他进程执行，届时可调用名字集合可能不同，
    /// 折叠结果必须与运行期无关。
    pub no_func_fold: bool,
}

/// `Op::Line` 正文的 lowering 计划。
#[derive(Clone, Debug)]
pub struct LowerPlan {
    /// 已按 `%..%` 切分好的分段（由**消转义后**的文本编译，运行期无需再 `unescape_text`）。
    pub segs: Vec<Seg>,
}

/// 为一条输出语句正文尝试生成 lowering 计划。
///
/// 仅处理不含 `$`（函数调用）与 `[`（算术，输出行不参与其求值）的正文；其余情形返回
/// `None`，运行期回退原路径，语义不变。
///
/// 等价性依据：正文不含 `$` 时 `runs(text)` 退化为 `val_text(unescape_text(text))`，
/// 而 `render_segments` 正是对 `unescape_text(text)` 的分段渲染。
pub fn lower_leaf(text: &str) -> Option<Arc<LowerPlan>> {
    if !text.contains('%') || text.contains('$') || text.contains('[') {
        return None;
    }
    let un = unescape_text(text);
    let segs = compile_segments(&un)
        .into_iter()
        .map(|s| match s {
            Seg::Var(name) if crate::value::is_plain_render_name(&name) => {
                Seg::Slot(crate::value::intern(&name))
            }
            other => other,
        })
        .collect();
    Some(Arc::new(LowerPlan { segs }))
}

/// `[算术]` 常量折叠：把文本中「内容不含 `%`/`$`、含运算符、且能被 [`crate::count::count`]
/// 求值」的 `[...]` 段替换为其结果。仅用于**会被 `count_text` 求值**的上下文（条件、循环表达式、
/// `$跳行` 表达式）。
///
/// 与 [`crate::count::run_count_text`] 的语义保持一致：内容无运算符或求值失败时**不替换**
/// （运行期会原样保留 `[...]`）。未发生任何替换时返回 `None`。
pub fn fold_const_arith(text: &str) -> Option<String> {
    fold_const_arith_impl(text, true)
}

/// 对 `$...$` **函数参数**做常量算术折叠：仅替换「必然解析到函数/方法」的 `$...$` 段内、
/// 且内容**不含空格**的 `[...]`。
///
/// 「必然解析」由 [`FoldEnv`] 判定：
/// - 内置函数 `crate::funcs::has_func`（`!` 捕获错误前缀不影响参数求值，按去前缀后判定）；
/// - 本地函数 / 注入原生函数（`env.funcs`）；
/// - 类对象调用 `$.类名 方法 …$`（`env.class_methods`）。
///
/// 以下一律**不折叠**（无法在编译期确定会解析）：
/// - 实例变量方法 `$变量.方法 …$`（接收者的类不可知）；
/// - `%类名%` 形态与 `new` 构造。
pub fn fold_const_arith_in_funcs(text: &str, env: &FoldEnv) -> Option<String> {
    if !text.contains('$') {
        return None;
    }
    let spans = crate::interp::func_spans(text);
    if spans.is_empty() {
        return None;
    }
    // 自后向前替换，避免前面的段下标因后面段长度变化而漂移。
    let mut out = text.to_string();
    let mut changed = false;
    for (start, end) in spans.into_iter().rev() {
        let folded = {
            let inner = &out[start..end];
            if !span_is_foldable(inner, env) {
                None
            } else {
                // `allow_space = false`：`$...$` 内的参数按空格切分，内容含空格的 `[...]`
                // 会被切到多个参数上，折叠它会改变参数个数 ⇒ 不折叠（保守）。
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

/// 一个 `$...$` 段的函数名是否「必然解析」（其参数随之必然被 `count` 求值）。
fn span_is_foldable(inner: &str, env: &FoldEnv) -> bool {
    if env.no_func_fold {
        return false;
    }
    let mut it = inner.split_whitespace();
    let Some(raw) = it.next() else {
        return false;
    };
    // 类对象形态 `$.类名 方法 …`：类与方法都能在编译期确定才折叠。
    // 注意 `!` 前缀对类形态无效（引擎按原始首 token 判 `!`，会跳过类分支）。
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
    // 实例变量 `$a.方法$` / `%类名%` 形态：接收者或方法不可知，不折叠。
    if raw.contains('.') || raw.starts_with('%') {
        return false;
    }
    // 普通函数：去掉 `!`（捕获错误）前缀后判定。
    let name = raw.strip_prefix('!').unwrap_or(raw);
    !name.is_empty() && name != "new" && (crate::funcs::has_func(name) || env.funcs.contains(name))
}

fn fold_const_arith_impl(text: &str, allow_space: bool) -> Option<String> {
    if !text.contains('[') {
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

/// 单个 `[...]` 内容的常量折叠；不可安全折叠时返回 `None`。
fn fold_one(content: &str, allow_space: bool) -> Option<String> {
    if content.contains('%') || content.contains('$') {
        return None;
    }
    // 函数参数场景：`[...]` 内含空格会被参数切分跨段，折叠它会改变参数个数，故跳过。
    if !allow_space && content.contains(' ') {
        return None;
    }
    // 与 `run_count_text` 一致：内容不含任一运算符时原样保留 `[...]`。
    if !content.contains(['+', '-', '*', '/', '^', '<', '>', '(', ')']) {
        return None;
    }
    match crate::count::count(content) {
        Ok(v) => Some(crate::util::any_to_string(&v)),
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
        // 含变量：不折叠。
        assert_eq!(fold_const_arith("[%a%+1]>0"), None);
        // 无运算符：运行期原样保留，不折叠。
        assert_eq!(fold_const_arith("[abc]"), None);
        // 非法算术：运行期同样保留，不折叠。
        assert_eq!(fold_const_arith("[1+]$"), None);
        // 无 `[`：不折叠。
        assert_eq!(fold_const_arith("%a%>1"), None);
    }

    #[test]
    fn fold_leaves_unclosed_bracket_intact() {
        assert_eq!(fold_const_arith("x[1+2]").as_deref(), Some("x3"));
        // 未闭合 `[`：无 `]` 可配对，不折叠且原样保留（无变化 -> None）。
        assert_eq!(fold_const_arith("[1+2"), None);
        assert_eq!(fold_const_arith("尾[未闭合"), None);
    }

    #[test]
    fn lower_plan_only_for_plain_templates() {
        assert!(lower_leaf("你好 %名字%").is_some());
        // 含函数调用 / 算术：不 lower。
        assert!(lower_leaf("$函数 %a%$").is_none());
        assert!(lower_leaf("[1+2]%a%").is_none());
        // 无 `%`：不 lower（运行期本就近乎零成本）。
        assert!(lower_leaf("纯文本").is_none());
    }

    #[test]
    fn fold_in_funcs_only_inside_dollar() {
        crate::init();
        let empty = FoldEnv::default();
        // `$...$` 内、函数名为内置函数：常量算术被折叠。
        assert_eq!(
            fold_const_arith_in_funcs("$计算 [1+2] 加 1$", &empty).as_deref(),
            Some("$计算 3 加 1$")
        );
        // 多个 `$...$` 段分别折叠。
        assert_eq!(
            fold_const_arith_in_funcs("$计算 [1+1]$ 中间 $计算 [2+2]$", &empty).as_deref(),
            Some("$计算 2$ 中间 $计算 4$")
        );
        // `!` 捕获错误前缀：参数求值不受影响，仍折叠。
        assert_eq!(
            fold_const_arith_in_funcs("$!计算 [1+2] 加 1$", &empty).as_deref(),
            Some("$!计算 3 加 1$")
        );
        // 本地函数（`env.funcs`）：折叠。
        let env = FoldEnv {
            funcs: ["打招呼".to_string()].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(
            fold_const_arith_in_funcs("$打招呼 [1+2]$", &env).as_deref(),
            Some("$打招呼 3$")
        );
        // 非内置 / 未知函数：不折叠（未知函数会原样回显 `$...$`，折叠会改变回显）。
        assert_eq!(fold_const_arith_in_funcs("$未注册 [1+2]$", &env), None);

        // 类对象形态 `$.类名 方法 …$`：类 + 方法都可解析才折叠。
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
        // 方法不存在 / 实例形态 / `%` 形态 / `new`：均不折叠。
        assert_eq!(fold_const_arith_in_funcs("$.玩家 未知 [1+2]$", &cenv), None);
        assert_eq!(fold_const_arith_in_funcs("$a.回显 [1+2]$", &cenv), None);
        assert_eq!(
            fold_const_arith_in_funcs("$%玩家% 回显 [1+2]$", &cenv),
            None
        );
        assert_eq!(fold_const_arith_in_funcs("$new 玩家 [1+2]$", &cenv), None);

        // `$...$` 之外的字面 `[...]` 不折叠（输出行不参与算术求值）。
        assert_eq!(fold_const_arith_in_funcs("[1+2] $计算$", &empty), None);
        // 内容含空格：保守跳过（避免改变参数个数）。
        assert_eq!(fold_const_arith_in_funcs("$计算 [1 + 2]$", &empty), None);
        // 转义 `\$` 不算分隔符。
        assert_eq!(fold_const_arith_in_funcs("\\$ [1+2]", &empty), None);
    }
}
