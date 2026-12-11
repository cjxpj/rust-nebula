use nebula::{dic_run, NebulaDic};

fn build(src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_text("装饰器测试.n", src)
}

/// 返回非函数值（含 false）等于把函数替换掉：目标词条移除。
#[test]
fn non_function_return_removes_entry() {
    let d = build(
        "\n[装饰器]门禁 角色\n如果:%角色%!=管理员\n    false\n如果尾\n\n@$门禁 成员$\n[函数]成员入口\nok\n\n@$门禁 管理员$\n[函数]管理入口\nok\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "成员入口"), "", "false 应移除词条");
    assert_eq!(
        dic_run(&d, "管理入口"),
        "ok",
        "没有返回值即自动返回函数指针，应保留词条"
    );
}

/// 返回函数指针（`%函数指针%`）保留目标词条。
#[test]
fn function_pointer_return_keeps_entry() {
    let d = build("\n[装饰器]坚持\n%函数指针%\n\n@$坚持$\n[函数]入口\nok\n");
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
    assert_eq!(dic_run(&d, "a"), "", "成员调用同名函数 a 应被移除");
    assert_eq!(dic_run(&d, "b"), "ok", "管理员调用同名函数 b 应保留");
}

/// 未声明的装饰器报 NEB0082，目标词条保持可用。
#[test]
fn missing_decorator_reports_error_and_keeps_entry() {
    let d = build("\n@$不存在 1$\n[函数]入口\nok\n");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.code == nebula::diagnostic::code::DECORATOR_UNKNOWN && w.level == "error"),
        "应报装饰器未声明：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "ok");
}

/// 返回普通文本（不是函数指针）同样按替换处理：词条移除，不再报错。
#[test]
fn text_return_removes_entry() {
    let d = build("\n[装饰器]原样\nhello\n\n@$原样$\n[函数]入口\nok\n");
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "入口"), "");
}

/// 装饰器行后面没有词条时报 NEB0083。
#[test]
fn decorator_without_entry_reports_error() {
    let d = build("\n[装饰器]门禁\n\n@$门禁 成员$\n");
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.code == nebula::diagnostic::code::DECORATOR_INVALID && w.level == "error"),
        "应报装饰器位置无效：{:?}",
        d.data.warnings
    );
}
