use super::*;

#[test]
fn scan_bracket_nested() {
    let s = "前[加括号 中]后";
    assert_eq!(find_bracket_end(s, 3), Some(s.len() - 3));
    let d = "[外层 [内层 参数]]";
    assert_eq!(find_bracket_end(d, 0), Some(d.len()));
    assert!(!should_eval_bracket("$加括号 内层$"));
    assert!(should_eval_bracket("1+2"));
    assert!(should_eval_bracket("0-9"));
    assert!(!should_eval_bracket("1,2"));
    assert!(!should_eval_bracket("加括号 内层"));
    // `%` 既可作取模，也可构成 `%变量%` 插值。
    assert!(should_eval_bracket("5%2"));
    assert!(should_eval_bracket("%a%+1"));
    assert!(should_eval_bracket("5 异或 3"));
    assert!(should_eval_bracket("按位取反 0"));
    // 逻辑判断与嵌套 `[]` 分组。
    assert!(should_eval_bracket("%a%>1&&%b%<2"));
    assert!(should_eval_bracket("!%a%"));
    assert!(should_eval_bracket("[1+2]*3"));
}
