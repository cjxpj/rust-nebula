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
        "没有返回值时保留词条"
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

/// 返回函数指针（与 Python 装饰器一致）：`%指针%` 返回值保留目标词条。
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

/// 被装饰器移除的词条不进入收集列表。
#[test]
fn removed_entry_is_not_collected() {
    let d = build(
        "\n[f]初始化\n.f:[]\n\n[装饰器:列表]门禁 角色\n如果:%角色%!=管理员\n    false\n如果尾\n.f+:%列表%\n\n@$门禁 成员$\n[函数]成员入口\nok\n\n@$门禁 管理员$\n[函数]管理入口\nok\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert!(
        !d.data.warnings.iter().any(|w| w.level == "error"),
        "不应产生错误诊断：{:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "成员入口"), "");
    assert_eq!(dic_run(&d, "管理入口"), "ok");
    assert_eq!(dic_run(&d, "main"), "1");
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
