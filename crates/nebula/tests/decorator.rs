use nebula::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_text("装饰器测试.n", src)
}

/// 返回非函数值（含 false）替换函数体：调用输出返回值。
#[test]
fn non_function_return_replaces_function_body() {
    let d = build(
        "\n[装饰器]门禁 角色\n如果:%角色%!=管理员\n    false\n如果尾\n\n@$门禁 成员$\n[函数]成员入口\nok\n\n@$门禁 管理员$\n[函数]管理入口\nok\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "成员入口"), "false", "false 应替换函数体");
    assert_eq!(
        dic_run(&d, "管理入口"),
        "ok",
        "没有返回值时保留原函数"
    );
}

/// `[装饰器:变量名]` 把指针写进局部变量，正文用 `.f+:%变量名%` 追加收集，不再自动收集。
#[test]
fn pointer_var_collects_function_pointer() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[装饰器:指针]坚持\n.f+:%指针%\n\n@$坚持$\n[函数]入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
    assert_eq!(dic_run(&d, "main"), "1");
}

/// 返回函数指针（与 Python 装饰器一致）：`%指针%` 返回自身指针时保留原实现。
#[test]
fn function_pointer_return_keeps_entry() {
    let d = build("\n[装饰器:指针]坚持\n%指针%\n\n@$坚持$\n[函数]入口\nok\n");
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
}

/// 不在正文追加时，`[装饰器:变量名]` 只设置局部变量，不会收集进运行期变量。
#[test]
fn pointer_var_without_append_is_not_collected() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[装饰器:指针]坚持\n\n@$坚持$\n[函数]入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
    assert_eq!(dic_run(&d, "main"), "0");
}

/// 返回文本替换函数体后仍按原函数名收集指针。
#[test]
fn replaced_entry_is_still_collected() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[装饰器:列表]门禁 角色\n如果:%角色%!=管理员\n    false\n如果尾\n.f+:%列表%\n\n@$门禁 成员$\n[函数]成员入口\nok\n\n@$门禁 管理员$\n[函数]管理入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "成员入口"), "false");
    assert_eq!(dic_run(&d, "管理入口"), "ok");
    assert_eq!(dic_run(&d, "main"), "2");
}

/// `[装饰器:变量名]` 在装饰器正文执行前把当前函数指针写入局部变量，正文可直接读取，
/// 且不会覆盖同名共享变量（`.f:[]`）。
#[test]
fn decorator_body_can_read_pointer_var() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[装饰器:p]允许\n.f+:%p%\n如果:%p%!=入口\n    false\n如果尾\n\n@$允许$\n[函数]入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok", "正文应能读到已写入的函数指针");
    assert_eq!(dic_run(&d, "main"), "1", "`.f+:%p%` 应把指针追加进共享变量");
}

/// 不读取函数指针时可直接写 `[装饰器]名称`。
#[test]
fn decorator_without_pointer_var() {
    let d = build("\n[装饰器]只需标记\n\n@$只需标记$\n[函数]入口\nok\n");
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
}

/// 装饰器与目标函数同名时按类别区分，不互相遮蔽。
#[test]
fn decorator_and_function_can_share_name() {
    let d = build(
        "\n[装饰器]a 角色\n如果:%角色%!=管理员\n    false\n如果尾\n\n@$a 成员$\n[函数]a\nok\n\n@$a 管理员$\n[函数]b\nok\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "a"), "false", "成员调用同名函数 a 被替换");
    assert_eq!(dic_run(&d, "b"), "ok", "管理员调用同名函数 b 应保留");
}

/// `[@]` 是装饰器缩写：声明 `[@:变量名]名称` / `[@]名称` 等价 `[装饰器...]`，
/// 使用行 `[@]名称 参数` 等价 `@$名称 参数$`。
#[test]
fn at_tag_abbreviates_decorator_header() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[@:指针]坚持\n.f+:%指针%\n\n[@]标记\n\n[@]坚持\n[函数]入口\nok\n\n[装饰器]门禁 角色\n如果:%角色%!=管理员\n    false\n如果尾\n\n[@]门禁 成员\n[函数]成员入口\n失败\n\n[@]门禁 管理员\n[函数]管理入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok", "warnings={:?}", d.data.warnings);
    assert_eq!(dic_run(&d, "成员入口"), "false");
    assert_eq!(dic_run(&d, "管理入口"), "ok");
    assert_eq!(dic_run(&d, "main"), "1");
}

/// 未声明的装饰器报 NEB0082，目标词条保持可用。
#[test]
fn missing_decorator_reports_error_and_keeps_entry() {
    let d = build("\n@$不存在 1$\n[函数]入口\nok\n");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::DECORATOR_UNKNOWN && w.level == "error"),
        "应报装饰器未声明：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
}

/// 返回普通文本替换函数体：调用输出返回值。
#[test]
fn text_return_replaces_function_body() {
    let d = build(
        "\n[装饰器:func]a\n篡改\n\n@$a$\n[函数]main\n临时词库已运行\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "main"), "篡改");
}

/// 返回另一个函数指针：用该函数的实现替换目标函数。
#[test]
fn function_pointer_return_replaces_with_other_function() {
    let d = build(
        "\n[函数]包装\n包装内容\n\n[装饰器:func]a\n%函数@包装%\n\n@$a$\n[函数]main\n临时词库已运行\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "main"), "包装内容");
}

/// 装饰器行后面没有词条时报 NEB0083。
#[test]
fn decorator_without_entry_reports_error() {
    let d = build("\n[装饰器]门禁\n\n@$门禁 成员$\n");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.code == nebula::lang::diagnostic::code::DECORATOR_INVALID && w.level == "error"),
        "应报装饰器位置无效：{:?}",
        d.data.warnings
    );
}
