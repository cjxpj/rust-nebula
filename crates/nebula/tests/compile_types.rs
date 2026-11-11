use nebula::runner::{check_dic, check_dic_strict};

fn warnings(src: &str) -> Vec<nebula::model::BuildWarning> {
    nebula::init();
    check_dic("t.n", src).expect("词库应能编译")
}

fn has(warns: &[nebula::model::BuildWarning], code: &str, text: &str) -> bool {
    warns
        .iter()
        .any(|w| w.code == code && w.text.contains(text))
}

#[test]
fn typed_decl_literal_mismatch_is_warned() {
    let warns = warnings("\n[f]main\nlet 整数=数量:很多\n");
    assert!(
        has(&warns, "NEB0051", "变量「数量」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn call_literal_arg_mismatch_is_warned() {
    let warns =
        warnings("\n[f]main\n$加 2 你好$\n\n[函数]加 甲:整数 乙:整数 => 整数\n[%甲%+%乙%]\n");
    assert!(has(&warns, "NEB0051", "参数「乙」"), "warnings: {warns:?}");
}

#[test]
fn missing_typed_arg_is_warned() {
    let warns = warnings("\n[f]main\n$加 1$\n\n[函数]加 甲:整数 乙:整数 => 整数\n[%甲%+%乙%]\n");
    assert!(
        has(&warns, "NEB0051", "缺少参数「乙」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn return_literal_mismatch_is_warned() {
    let warns = warnings("\n[函数]坏值 => 整数\n坏\n");
    assert!(
        has(&warns, "NEB0051", "返回类型不符"),
        "warnings: {warns:?}"
    );
}

#[test]
fn member_default_mismatch_is_warned() {
    let warns = warnings("\n[成员:玩家]生命:整数\n很多\n");
    assert!(
        has(&warns, "NEB0051", "成员「玩家.生命」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn extra_record_field_is_warned() {
    let warns = warnings(
        "\n[f]main\n$显示 {\"名\":\"甲\",\"年龄\":2}$\n\n[函数]显示 用户:{名:文本}\n%用户.名%\n",
    );
    assert!(
        has(&warns, "NEB0054", "多余字段「年龄」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn constructor_typed_arg_mismatch_is_warned() {
    let warns = warnings(
        "\n[f]main\n_:new $用户 很多$\n\n[成员:用户]名\n无名\n\n[函数:用户]new 年龄:整数\n.名:%年龄%\n",
    );
    assert!(has(&warns, "NEB0051", "new 用户"), "warnings: {warns:?}");
}

#[test]
fn member_assignment_literal_mismatch_is_warned() {
    let warns = warnings(
        "\n[f]main\n玩家:new $玩家$\n\n[成员:玩家]生命:整数\n100\n\n[函数:玩家]初始化\n.生命:很多\n",
    );
    assert!(
        has(&warns, "NEB0051", "成员「玩家.生命」赋值"),
        "warnings: {warns:?}"
    );
}

#[test]
fn typed_call_return_incompatible_is_warned() {
    let warns = warnings("\n[f]main\nlet [文本]=列表:$取$\n\n[函数]取 => 整数\n7\n");
    assert!(has(&warns, "NEB0051", "返回 整数"), "warnings: {warns:?}");
}

#[test]
fn valid_typed_code_has_no_type_warnings() {
    let warns = warnings(
        "\n[f]main\nlet 整数=数量:42\n$加 1 2$\n$显示 {\"名\":\"甲\"}$\n\n[函数]加 甲:整数 乙:整数 => 整数\n[%甲%+%乙%]\n\n[函数]显示 用户:{名:文本}\n%用户.名%\n",
    );
    assert!(
        !warns
            .iter()
            .any(|w| matches!(w.code.as_str(), "NEB0051" | "NEB0053" | "NEB0054")),
        "合法代码不应有类型告警: {warns:?}"
    );
}

#[test]
fn strict_check_promotes_type_warnings() {
    nebula::init();
    let src = "\n[f]main\nlet 整数=数量:很多\n";
    let normal = check_dic("t.n", src).expect("compile");
    assert!(
        normal
            .iter()
            .any(|w| w.code == "NEB0051" && w.level == "warning"),
        "普通检测应为 warning: {normal:?}"
    );
    let strict = check_dic_strict("t.n", src).expect("compile");
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0051" && w.level == "error"),
        "严格检测应提升为 error: {strict:?}"
    );
}

/// 函数头 `<T>` 声明的类型变量可用于参数 / 返回值，不报未知类型。
#[test]
fn generic_type_params_are_accepted() {
    let warns = warnings(
        "\n[f]main\n$换 1 2$\n$对 1 你好$\n\n[函数]换<T> 甲:T 乙:T => T\n%乙%\n\n[函数]对<T, U> 甲:T 乙:U => T\n%甲%\n",
    );
    assert!(
        !has(&warns, "NEB0052", "未知类型"),
        "泛型类型变量应被识别: {warns:?}"
    );
    assert!(
        !has(&warns, "NEB0051", "参数"),
        "同类型字面量实参不应告警: {warns:?}"
    );
}

/// 泛型列表参数 `[T]` 在编译期可用。
#[test]
fn generic_list_param_compiles() {
    let warns = warnings(
        "\n[函数]取首<T> 值:[T] => T\n%值%\n\n[f]main\n$取首 [\"a\",\"b\"]$\n",
    );
    assert!(
        !has(&warns, "NEB0052", "未知类型"),
        "列表里的类型变量应被识别: {warns:?}"
    );
}
