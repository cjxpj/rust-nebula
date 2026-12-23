use nebula::lang::grammar;

/// 每个块头字面量都必须出现在形式语法里（开启行 + 关闭行）。
#[test]
fn block_heads_are_documented_in_ebnf() {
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

/// 每个块头 / 词条头都附带一行能被语法层识别的样例。
///
/// 这条用例把「语法清单」和「解析器实现」绑在一起：新增块头必须同时
/// 给出可被 `syntax` 识别的样例，否则测试失败。
#[test]
fn every_block_head_is_recognized_by_parser() {
    for h in grammar::spec().block_heads {
        if h.open.starts_with('[') {
            // 词条头必须被 parse_entry_head 识别（而不是被当成普通块）。
            assert!(
                nebula::lang::syntax::parse_entry_head(h.sample).is_some(),
                "词条头 `{}` 的样例 `{}` 未被词条解析识别",
                h.open,
                h.sample
            );
        } else {
            // 块头必须被语法层识别，且不能误判成词条头。
            assert!(
                nebula::lang::syntax::recognizes_head(h.sample),
                "块头 `{}` 的样例 `{}` 未被语法层识别",
                h.open,
                h.sample
            );
            assert!(
                !nebula::lang::syntax::is_entry_definition_line(h.sample),
                "块头 `{}` 的样例 `{}` 被误判成词条头",
                h.open,
                h.sample
            );
        }
    }
}

/// 每个诊断码都必须在语义文档里有一条说明，且语法清单与注册表级别一致。
#[test]
fn diagnostics_are_documented() {
    let doc = include_str!("../docs/semantics.md");
    let spec = grammar::spec();
    assert_eq!(
        spec.diagnostics.len(),
        nebula::lang::diagnostic::CODES.len(),
        "语法清单诊断项必须覆盖全部注册诊断码"
    );
    for d in spec.diagnostics {
        assert!(
            doc.contains(d.code),
            "诊断码 `{}`（{}）未写入 docs/semantics.md",
            d.code,
            d.desc
        );
        let registered = nebula::lang::diagnostic::info(d.code)
            .unwrap_or_else(|| panic!("诊断码 `{}` 未登记到 CODES", d.code));
        assert_eq!(
            d.level,
            registered.severity.as_str(),
            "诊断码 `{}` 的语法清单级别与 CODES 不一致",
            d.code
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

/// JSON 输出可被前端直接解析。
#[test]
fn spec_json_is_valid() {
    let json = grammar::spec_json();
    let v: serde_json::Value = serde_json::from_str(&json).expect("grammar spec 必须是合法 JSON");
    assert!(v["block_heads"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(v["diagnostics"].as_array().is_some_and(|a| !a.is_empty()));
}
