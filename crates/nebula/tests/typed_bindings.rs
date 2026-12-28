//! T-G2 绑定级类型持久化 / T-G3 类实例字段契约 的一致性测试。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// T-G2：`let x=数值:1` 后隐式写入 `x:文本` 按声明类型校验，不符抛 `类型` 错误且保持原值。
#[test]
fn tg2_implicit_write_is_checked_against_declared_type() {
    let src = "\n[f]main\nlet x=数值:1\ntry=错:\n    x:abc\n结束\n信息=%错.信息%\n值=%x%\n";
    let out = run_src(src);
    assert!(out.contains("信息=变量「x」期望 数值，实际 文本"), "{out:?}");
    assert!(out.contains("值=1"), "失败写入必须保持原值: {out:?}");
}

/// T-G2：省略关键字的 `名=类型:值` 与 `const` 同样记录绑定类型。
#[test]
fn tg2_keywordless_and_const_bindings_persist_type() {
    let src = "\n[f]main\nx=数值:1\ntry=错:\n    x:很多\n结束\n值=%x%\n类型=%错.类型%\nconst y=数值:3\ntry=错2:\n    y:很多\n结束\n常量=%y%\n类型2=%错2.类型%\n";
    let out = run_src(src);
    assert!(out.contains("值=1"), "{out:?}");
    assert!(out.contains("类型=类型"), "{out:?}");
    assert!(out.contains("常量=3"), "{out:?}");
    assert!(out.contains("类型2=类型"), "{out:?}");
}

/// T-G2：复合赋值 `x+:值` 的结果同样按绑定类型校验（数值绑定追加文本会失败并保留旧值）。
#[test]
fn tg2_compound_assign_checks_binding_type() {
    let src = "\n[f]main\nlet x=数值:1\ntry=错:\n    x+:abc\n结束\n值=%x%\n类型=%错.类型%\n";
    let out = run_src(src);
    assert!(out.contains("值=1") && out.contains("类型=类型"), "{out:?}");
}

/// T-G2：块内隐式写入命中外层带类型绑定，同样校验。
#[test]
fn tg2_block_implicit_write_is_checked() {
    let src = "\n[f]main\nlet x=数值:1\ntry=错:\n    如果:1==1\n        x:文本值\n    结束\n结束\n值=%x%\n类型=%错.类型%\n";
    let out = run_src(src);
    assert!(out.contains("值=1") && out.contains("类型=类型"), "{out:?}");
}

/// T-G2：新 `let x=文本:…` 建立新绑定替换类型；`let x=任意:…` 显式解除约束。
#[test]
fn tg2_shadow_and_any_escape_replace_constraint() {
    let src = "\n[f]main\nlet x=数值:1\nlet x=文本:abc\n覆盖=%x%\nlet y=数值:1\nlet y=任意:abc\ny:任意值\n自由=%y%\n";
    let out = run_src(src);
    assert!(out.contains("覆盖=abc"), "新标注应替换类型: {out:?}");
    assert!(out.contains("自由=任意值"), "任意标注应解除约束: {out:?}");
}

/// T-G2：`let x=数值:` 只声明不校验；首次赋值起按声明类型校验。
#[test]
fn tg2_declare_only_then_first_write_checked() {
    let src = "\n[f]main\nlet x=数值:\ntry=错:\n    x:文本值\n结束\n存在=$存在变量 x$\n类型=%错.类型%\ntry=错2:\n    x:5\n结束\n值=%x%\n";
    let out = run_src(src);
    assert!(
        out.contains("存在=true") && out.contains("类型=类型") && out.contains("值=5"),
        "声明后首次写入应按数值校验: {out:?}"
    );
}

/// T-G2：指针写入 `*p:值` 按目标绑定的声明类型校验。
#[test]
fn tg2_pointer_write_checks_target_binding_type() {
    let src = "\n[f]main\nlet a=数值:1\np:%&a%\ntry=错:\n    *p:abc\n结束\n值=%a%\n类型=%错.类型%\n";
    let out = run_src(src);
    assert!(out.contains("值=1") && out.contains("类型=类型"), "{out:?}");
}

/// T-G3：类实例首次带类型写入挂接字段 schema，后续写入按字段类型校验并保持原值。
#[test]
fn tg3_instance_field_schema_checks_later_writes() {
    let src = "\n[函数:玩家]new\n玩家.生命=数值:100\n\n[函数:玩家]受伤 参数1\n玩家.生命:%参数1%\n\n[f]main\np:new $玩家$\ntry=错:\n    $p.受伤 很多$\n结束\n信息=%错.信息%\n生命=%p.生命%\n";
    let out = run_src(src);
    assert!(out.contains("生命=100"), "失败写入必须保持原值: {out:?}");
    assert!(out.contains("信息=字段「生命」期望 数值，实际 文本"), "{out:?}");
}

/// T-G3：挂接 schema 后写入未知字段被拒绝并保持原值。
#[test]
fn tg3_instance_unknown_field_is_rejected() {
    let src = "\n[函数:玩家]new\n玩家.生命=数值:100\n\n[函数:玩家]乱写\n玩家.不存在:1\n生命=%玩家.生命%\n\n[f]main\np:new $玩家$\ntry=错:\n    $p.乱写$\n结束\n信息=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("没有字段「不存在」"), "{out:?}");
}

/// T-G3：合法写入通过并更新字段值；普通类（无类型写入）行为不变。
#[test]
fn tg3_instance_valid_write_and_plain_class_unchanged() {
    let src = "\n[函数:玩家]new\n玩家.生命=数值:100\n\n[函数:玩家]受伤 参数1\n玩家.生命:%参数1%\n\n[函数:普通]new\n普通.值:旧值\n\n[f]main\np:new $玩家$\n$p.受伤 30$\n生命=%p.生命%\nq:new $普通$\n普通值=%q.值%\n";
    let out = run_src(src);
    assert!(out.contains("生命=30"), "合法写入应更新字段: {out:?}");
    assert!(out.contains("普通值=旧值"), "{out:?}");
}
