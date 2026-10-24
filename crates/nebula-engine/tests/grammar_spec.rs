//! 语法清单（`grammar.rs`）与形式语法 / 前端补全表的一致性校验。
//!
//! 工具链的补全、格式化与文档生成都消费同一份机器可读清单；
//! 这里防止 `grammar.rs`、`docs/nebula.ebnf`、`monacoNebula.js` 三者各自漂移。

use nebula_engine::grammar;

/// 每个块头字面量都必须出现在形式语法里（开启行 + 关闭行）。
#[test]
fn block_heads_are_documented_in_ebnf() {
    // ebnf 里的双引号写成 `\"`（语法自身的引号），比较前还原成源码字面量。
    let ebnf = include_str!("../docs/nebula.ebnf").replace("\\\"", "\"");
    for h in grammar::spec().block_heads {
        assert!(
            ebnf.contains(h.open),
            "块头 `{}`（{}）未写入 docs/nebula.ebnf",
            h.open,
            h.desc
        );
        if !h.close.is_empty() {
            assert!(
                ebnf.contains(h.close),
                "关闭行 `{}`（{}）未写入 docs/nebula.ebnf",
                h.close,
                h.desc
            );
        }
    }
}

/// 每个诊断码都必须在语义文档里有一条说明。
#[test]
fn diagnostics_are_documented() {
    let doc = include_str!("../docs/semantics.md");
    for d in grammar::spec().diagnostics {
        assert!(
            doc.contains(d.code),
            "诊断码 `{}`（{}）未写入 docs/semantics.md",
            d.code,
            d.desc
        );
    }
}

/// 需要补全的块头必须出现在前端补全表里。
#[test]
fn completion_heads_exist_in_editor() {
    let js = include_str!("../../../frontend/src/monacoNebula.js");
    for h in grammar::spec().block_heads.iter().filter(|h| h.completion) {
        assert!(
            js.contains(h.open),
            "补全项 `{}`（{}）缺失于 frontend/src/monacoNebula.js",
            h.open,
            h.desc
        );
    }
}

/// 语法手册 `nebula-grammar.html` 与规范同源：内嵌 EBNF 必须是最新全文，诊断码必须齐全。
#[test]
fn grammar_manual_matches_spec() {
    let html = include_str!("../../../nebula-grammar/nebula-grammar.html")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let ebnf = include_str!("../docs/nebula.ebnf").replace("\r\n", "\n");
    assert!(
        html.contains(ebnf.trim()),
        "nebula-grammar.html 内嵌的 EBNF 已过期：请从 docs/nebula.ebnf 重新同步"
    );
    for d in grammar::spec().diagnostics {
        assert!(
            html.contains(d.code),
            "诊断码 `{}`（{}）未写入 nebula-grammar.html",
            d.code,
            d.desc
        );
    }
}

/// JSON 输出可被前端直接解析。
#[test]
fn spec_json_is_valid() {
    let json = grammar::spec_json();
    let v: serde_json::Value = serde_json::from_str(&json).expect("grammar spec 必须是合法 JSON");
    assert!(v["block_heads"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(v["diagnostics"].as_array().is_some_and(|a| !a.is_empty()));
}
