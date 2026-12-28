//! E 线 must-handle lint：丢弃结果值与 `?` 位置检查。
use nebula::toolkit::precompile::lint::lint_text;

fn findings(src: &str) -> Vec<(String, String)> {
    nebula::init();
    lint_text(src, false)
        .into_iter()
        .map(|f| (f.code.to_string(), f.message))
        .collect()
}

#[test]
fn discarding_result_returning_function_is_reported() {
    let src = "\n[f]main\n_:$读取配置$\n\n[函数]读取配置 => 结果\n返回 $失败 业务 配置缺失$\n";
    let list = findings(src);
    assert!(
        list.iter().any(|(code, msg)| code == "NEB0124" && msg.contains("读取配置")),
        "findings: {list:?}"
    );
}

#[test]
fn using_result_value_is_not_reported() {
    let src = "\n[f]main\nr:$读取配置$\n如果:%r.成功%\n    用=%r.值%\n如果尾\n\n[函数]读取配置 => 结果\n返回 $成功 ok$\n";
    let list = findings(src);
    assert!(
        !list.iter().any(|(code, _)| code == "NEB0124"),
        "findings: {list:?}"
    );
}

#[test]
fn question_mark_in_non_result_function_is_reported() {
    let src = "\n[f]main\n$外层$\n\n[函数]外层 => 文本\n$?读取配置$\n\n[函数]读取配置 => 结果\n返回 $成功 ok$\n";
    let list = findings(src);
    assert!(
        list.iter()
            .any(|(code, msg)| code == "NEB0125" && msg.contains("外层")),
        "findings: {list:?}"
    );
}

#[test]
fn question_mark_in_result_or_unannotated_function_is_allowed() {
    let src = "\n[f]main\n$甲$\n$乙$\n\n[函数]甲 => 结果\n$?读取配置$\n返回 $成功 ok$\n\n[函数]乙\n$?读取配置$\n返回 $成功 ok$\n\n[函数]读取配置 => 结果\n返回 $成功 ok$\n";
    let list = findings(src);
    assert!(
        !list.iter().any(|(code, _)| code == "NEB0125"),
        "findings: {list:?}"
    );
}

#[test]
fn question_mark_at_top_level_entry_is_reported() {
    let src = "\n[f]main\n$?读取配置$\n\n[函数]读取配置 => 结果\n返回 $成功 ok$\n";
    let list = findings(src);
    assert!(
        list.iter().any(|(code, _)| code == "NEB0125"),
        "findings: {list:?}"
    );
}

#[test]
fn question_mark_in_function_box_is_allowed() {
    let src = "\n[f]main\nf:[函数]\n    $?读取配置$\n结束\n\n[函数]读取配置 => 结果\n返回 $成功 ok$\n";
    let list = findings(src);
    assert!(
        !list.iter().any(|(code, _)| code == "NEB0125"),
        "findings: {list:?}"
    );
}
