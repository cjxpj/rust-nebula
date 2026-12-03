use nebula::parser::build_dic;
use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

fn warnings(src: &[&str]) -> Vec<String> {
    let owned: Vec<String> = src.iter().map(|s| s.to_string()).collect();
    let bv = build_dic("t.n", &owned);
    bv.warnings.iter().map(|w| w.text.clone()).collect()
}

#[test]
fn typed_let_stores_and_checks() {
    let src = "\n[f]main\nlet 整数=a:1\nlet 文本=b:你好\n%a%|%b%|[%a%+1]\n";
    assert_eq!(run_src(src), "1|你好|2");
}

#[test]
fn typed_var_and_const() {
    let src = "\n[f]main\nvar 整数=a:2\nconst 整数=b:3\n%a%|%b%\n";
    assert_eq!(run_src(src), "2|3");
}

#[test]
fn typed_mismatch_is_catchable_and_not_written() {
    let src =
        "\n[f]main\ntry=错:\n    let 整数=a:abc\n结束\n信息=%错.信息%\n存在=$存在变量 a$\n";
    let out = run_src(src);
    assert!(
        out.contains("信息=变量「a」期望 整数，实际 文本"),
        "output was {out:?}"
    );
    assert!(out.contains("存在=false"), "output was {out:?}");
}

#[test]
fn typed_declaration_without_value_is_allowed() {
    let src = "\n[f]main\nlet 整数=a:\n存在=$存在变量 a$\n$是空文本 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "output was {out:?}");
    assert!(out.contains("true"), "output was {out:?}");
}

#[test]
fn typed_compound_value_accepts_json_text() {
    let src = "\n[f]main\nlet [整数]=a:[1, 2]\n数量=$JSON长度 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("数量=2"), "output was {out:?}");
}

#[test]
fn old_typed_decl_form_reports_diagnostic() {
    let w = warnings(&["[f]main", "let a:整数:1", "%a%"]);
    assert!(
        w.iter().any(|t| t.contains("类型标注应写成")),
        "warnings were {w:?}"
    );
}
