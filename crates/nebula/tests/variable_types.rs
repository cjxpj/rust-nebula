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
    let src = "\n[f]main\nlet a:整数:1\nlet b:文本:你好\n%a%|%b%|[%a%+1]\n";
    assert_eq!(run_src(src), "1|你好|2");
}

#[test]
fn typed_var_and_const() {
    let src = "\n[f]main\nvar a:整数:2\nconst b:整数:3\n%a%|%b%\n";
    assert_eq!(run_src(src), "2|3");
}

#[test]
fn typed_mismatch_is_catchable_and_not_written() {
    let src =
        "\n[f]main\ntry 错:\n    let a:整数:abc\n结束\n信息=%错.信息%\n存在=$存在变量 a$\n";
    let out = run_src(src);
    assert!(
        out.contains("信息=变量「a」期望 整数，实际 文本"),
        "output was {out:?}"
    );
    assert!(out.contains("存在=false"), "output was {out:?}");
}

#[test]
fn typed_declaration_without_value_is_allowed() {
    let src = "\n[f]main\nlet a:整数:\n存在=$存在变量 a$\n$是空文本 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "output was {out:?}");
    assert!(out.contains("true"), "output was {out:?}");
}

#[test]
fn typed_compound_value_accepts_json_text() {
    let src = "\n[f]main\nlet a:[整数]:[1, 2]\n数量=$JSON长度 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("数量=2"), "output was {out:?}");
}

#[test]
fn member_default_value_is_checked() {
    let src =
        "\n[成员:玩家]生命:整数\n很多\n\n[f]main\ntry 错:\n    p:$new 玩家$\n结束\n信息=%错.信息%\n尾部\n";
    let out = run_src(src);
    assert!(
        out.contains("成员「生命」默认值期望 整数，实际 文本"),
        "output was {out:?}"
    );
    assert!(out.contains("尾部"), "output was {out:?}");
}

#[test]
fn member_constructor_write_is_checked() {
    let src = "\n[成员:玩家]生命:整数\n100\n\n[函数:玩家]new 值\n.生命:%参数1%\n\n[f]main\np:$new 玩家 20$\n值=%p.生命%\ntry 错:\n    q:$new 玩家 很多$\n结束\n信息=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("值=20"), "output was {out:?}");
    assert!(
        out.contains("信息=成员「生命」期望 整数，实际 文本"),
        "output was {out:?}"
    );
}

#[test]
fn method_write_is_checked() {
    let src = "\n[成员:玩家]生命:整数\n100\n\n[函数:玩家]设为 值\n.生命:%参数1%\n\n[f]main\np:$new 玩家$\n$p.设为 20$\n值=%p.生命%\ntry 错:\n    $p.设为 很多$\n结束\n信息=%错.信息%\n后=%p.生命%\n";
    let out = run_src(src);
    assert!(out.contains("值=20"), "output was {out:?}");
    assert!(
        out.contains("信息=成员「生命」期望 整数，实际 文本"),
        "output was {out:?}"
    );
    assert!(out.contains("后=20"), "output was {out:?}");
}

#[test]
fn typed_decl_with_equals_reports_diagnostic() {
    let w = warnings(&["[f]main", "let a:整数=1", "%a%"]);
    assert!(
        w.iter().any(|t| t.contains("类型标注应写成")),
        "warnings were {w:?}"
    );
}

#[test]
fn unknown_member_type_reports_diagnostic() {
    let w = warnings(&["", "[成员:玩家]生命:不存在", "100", "", "[f]main", "%生命%"]);
    assert!(
        w.iter().any(|t| t.contains("未知类型")),
        "warnings were {w:?}"
    );
}
