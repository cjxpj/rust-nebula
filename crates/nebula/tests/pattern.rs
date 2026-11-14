//! L11 模式匹配最小闭环：对象子集、列表剩余、范围、正则、守卫、旧多值语法与 NEB0040。

use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

fn warning_codes(src: &str) -> Vec<String> {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    d.data.warnings.iter().map(|w| w.code.clone()).collect()
}

#[test]
fn object_subset_binds_field() {
    let src = "\n[f]main\nJSON:数据={}\n    状态:=200\n    数据=abc\n    多余:=1\n结束\n匹配:%数据%\n    如果是:{\"状态\":200,\"数据\":%数据%}\n        命中%数据%\n    否则\n        落空\n结束\n";
    assert_eq!(run(src), "命中abc");
}

#[test]
fn object_subset_rejects_wrong_field() {
    let src = "\n[f]main\nJSON:数据={}\n    状态:=404\n结束\n匹配:%数据%\n    如果是:{\"状态\":200}\n        命中\n    否则\n        落空\n结束\n";
    assert_eq!(run(src), "落空");
}

#[test]
fn list_rest_binds_tail() {
    let src = "\n[f]main\nJSON:列表=[]\n    []:=1\n    []:=2\n    []:=3\n结束\n匹配:%列表%\n    如果是:[%首%, ..%其余%]\n        %首%|%其余%\n结束\n";
    assert_eq!(run(src), "1|[2,3]");
}

#[test]
fn number_range_matches_and_falls_through() {
    let src = "\n[f]main\n小:5\n匹配:%小%\n    如果是:1~9\n        命中\n    否则\n        落空\n结束\n大:12\n匹配:%大%\n    如果是:1~9\n        命中\n    否则\n        落空\n结束\n";
    assert_eq!(run(src), "命中落空");
}

#[test]
fn regex_matches_text() {
    let src = "\n[f]main\n文本:abc123\n匹配:%文本%\n    如果是:~=^[a-z]+\\d+$\n        正则命中\n    否则\n        未命中\n结束\n";
    assert_eq!(run(src), "正则命中");
}

#[test]
fn guard_falls_through_to_next_branch() {
    let src = "\n[f]main\n数字:5\n匹配:%数字%\n    如果是:1~9 且 %数字% > 10\n        守卫通过\n    如果是:1~9\n        第二分支\n    否则\n        落空\n结束\n";
    assert_eq!(run(src), "第二分支");
}

#[test]
fn legacy_multi_value_still_works() {
    let src = "\n[f]main\nx:2\n匹配:%x%\n    如果是:1|2\n        命中\n    否则\n        落空\n结束\n";
    assert_eq!(run(src), "命中");
}

#[test]
fn duplicate_pattern_emits_neb0040() {
    let src = "\n[f]main\nx:1\n匹配:%x%\n    如果是:1\n        甲\n    如果是:1\n        乙\n结束\n";
    let codes = warning_codes(src);
    assert!(codes.iter().any(|c| c == "NEB0040"), "codes={codes:?}");
}

#[test]
fn bindings_do_not_leak_outside_branch() {
    let src = "\n[f]main\nv:外\nJSON:列表=[]\n    []:=1\n    []:=2\n结束\n匹配:%列表%\n    如果是:[%v%,2]\n        分支%v%\n结束\n尾部%v%\n";
    assert_eq!(run(src), "分支1尾部外");
}

/// 新语法下 `否则` 之后再写分支，报 NEB0040。
#[test]
fn branch_after_default_is_unreachable() {
    let src = "\n[f]main\nx:1\n匹配:%x%\n    如果是:1\n        甲\n    否则\n        乙\n    如果是:2\n        丙\n结束\n";
    assert!(warning_codes(src).iter().any(|c| c == "NEB0040"));
}

/// 新语法下 `_` 之后再写分支，报 NEB0040。
#[test]
fn branch_after_wildcard_is_unreachable() {
    let src = "\n[f]main\nx:1\n匹配:%x%\n    如果是:_\n        甲\n    如果是:2\n        乙\n结束\n";
    assert!(warning_codes(src).iter().any(|c| c == "NEB0040"));
}

/// 新语法下重复写 `否则`，第二个不可达。
#[test]
fn duplicate_default_is_unreachable() {
    let src = "\n[f]main\nx:1\n匹配:%x%\n    如果是:1\n        甲\n    否则\n        乙\n    否则\n        丙\n结束\n";
    assert!(warning_codes(src).iter().any(|c| c == "NEB0040"));
}

/// 带守卫的重复模式不算不可达（守卫可能失败）。
#[test]
fn guarded_duplicate_is_not_unreachable() {
    let src = "\n[f]main\nx:5\n匹配:%x%\n    如果是:1~9 且 %x% > 10\n        甲\n    如果是:1~9\n        乙\n结束\n";
    assert!(!warning_codes(src).iter().any(|c| c == "NEB0040"));
}
