//! `$MD转HTML$` 原生 HTML 白名单声明：机器可读的唯一事实源。
//!
//! - `builtins/system/ext.rs::sanitize_markdown_html` 按这里的常量**显式全量**构建
//!   ammonia 白名单（不依赖 ammonia 默认值，升级依赖也不会静默改变放行范围）；
//! - `toolkit/precompile/doccheck.rs::check_md_allowlist` 校验函数文档
//!   （`解析与转换.md` 的 Markdown 节）里声明的标签 / 属性清单是这里的子集，
//!   防止文档宣传了代码没放行的能力；
//! - 纯常量、零依赖，不挂特性门：`doc --check` 在不带 `markdown` 特性的构建里同样可校验。
//!
//! 改动放行范围时：先改这里的常量与 `解析与转换.md` 的全集清单，再跑 `nebula doc --check`。

/// 放行的标签全集（ammonia 默认集 + 任务清单 `input`）。
pub const TAGS: &[&str] = &[
    "a", "abbr", "acronym", "area", "article", "aside", "b", "bdi", "bdo", "blockquote", "br",
    "caption", "center", "cite", "code", "col", "colgroup", "data", "dd", "del", "details", "dfn",
    "div", "dl", "dt", "em", "figcaption", "figure", "footer", "h1", "h2", "h3", "h4", "h5", "h6",
    "header", "hgroup", "hr", "i", "img", "input", "ins", "kbd", "li", "map", "mark", "nav", "ol",
    "p", "pre", "q", "rp", "rt", "rtc", "ruby", "s", "samp", "small", "span", "strike", "strong",
    "sub", "summary", "sup", "table", "tbody", "td", "tfoot", "th", "thead", "time", "tr", "tt", "u",
    "ul", "var", "wbr",
];

/// 连内容一起删除的标签（GitHub 同款：脚本与样式整体移除）。
pub const CLEAN_CONTENT_TAGS: &[&str] = &["script", "style"];

/// 全局放行属性。`class` 由 `attribute_filter` 进一步只保留 `language-*` 代码语言标记。
pub const GENERIC_ATTRS: &[&str] =
    &["align", "alt", "class", "dir", "height", "lang", "title", "width"];

/// 按标签放行的属性（ammonia 默认表 + `<details open>` 与任务清单 `input`）。
pub const TAG_ATTRS: &[(&str, &[&str])] = &[
    ("a", &["href", "hreflang"]),
    ("bdo", &["dir"]),
    ("blockquote", &["cite"]),
    ("col", &["align", "char", "charoff", "span"]),
    ("colgroup", &["align", "char", "charoff", "span"]),
    ("del", &["cite", "datetime"]),
    ("details", &["open"]),
    ("hr", &["align", "size", "width"]),
    ("img", &["align", "alt", "height", "src", "width"]),
    ("input", &["type", "checked", "disabled"]),
    ("ins", &["cite", "datetime"]),
    ("ol", &["start"]),
    ("q", &["cite"]),
    ("table", &["align", "char", "charoff", "summary"]),
    ("tbody", &["align", "char", "charoff"]),
    ("td", &["align", "char", "charoff", "colspan", "headers", "rowspan"]),
    ("tfoot", &["align", "char", "charoff"]),
    (
        "th",
        &["align", "char", "charoff", "colspan", "headers", "rowspan", "scope"],
    ),
    ("thead", &["align", "char", "charoff"]),
    ("tr", &["align", "char", "charoff"]),
];

/// 链接 / 图片 URL 协议白名单；相对地址（文档互链、`#锚点`、站内图片）始终放行。
pub const URL_SCHEMES: &[&str] = &["http", "https", "mailto"];

#[cfg(test)]
mod tests {
    use super::*;

    /// 属性全集（全局 ∪ 各标签）。
    fn all_attrs() -> std::collections::BTreeSet<&'static str> {
        let mut set: std::collections::BTreeSet<&'static str> =
            GENERIC_ATTRS.iter().copied().collect();
        for (_tag, attrs) in TAG_ATTRS {
            set.extend(attrs.iter().copied());
        }
        set
    }

    #[test]
    fn allowlist_lists_have_no_duplicates() {
        let sorted_tags = {
            let mut v = TAGS.to_vec();
            v.sort_unstable();
            v.dedup();
            v
        };
        assert_eq!(sorted_tags.as_slice(), TAGS, "TAGS 应按字典序排列且无重复");
        let sorted_generic = {
            let mut v = GENERIC_ATTRS.to_vec();
            v.sort_unstable();
            v.dedup();
            v
        };
        assert_eq!(
            sorted_generic.as_slice(),
            GENERIC_ATTRS,
            "GENERIC_ATTRS 应按字典序排列且无重复"
        );
        let mut seen_tags = std::collections::BTreeSet::new();
        for (tag, attrs) in TAG_ATTRS {
            assert!(seen_tags.insert(*tag), "TAG_ATTRS 标签重复：{tag}");
            let unique: std::collections::BTreeSet<&str> = attrs.iter().copied().collect();
            assert_eq!(unique.len(), attrs.len(), "TAG_ATTRS.{tag} 有重复属性");
        }
        for (tag, _) in TAG_ATTRS {
            assert!(
                TAGS.contains(tag),
                "TAG_ATTRS 里的标签 {tag} 未列入 TAGS"
            );
        }
        assert!(!all_attrs().is_empty());
    }
}
