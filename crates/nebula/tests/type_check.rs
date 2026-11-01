// L10 返回类型补齐：构造器、函数值回调（owner=调用点）与合法回归。
// 原生 fn_map 没有返回类型元数据，不在这里断言，见 docs/0-词库语法/05-函数与类.md。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn constructor_return_is_checked() {
    let src = "\n[f]main\ntry 错:\n    $new 用户 张三$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[成员:用户]名\n无名\n\n[函数:用户]new 参数1 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "构造器返回不符应为类型错误: {out:?}");
    assert!(out.contains("期望 整数"), "错误应含期望类型: {out:?}");
    assert!(out.contains("实际值「坏」"), "错误应含实际值: {out:?}");
}

#[test]
fn constructor_valid_return_passes() {
    let src = "
[f]main
u:$new 用户 张三$
好=%u.名%

[成员:用户]名
无名

[函数:用户]new 参数1 => 文本
.名:%参数1%
好的
";
    let out = run_src(src);
    assert!(out.contains("好=张三"), "合法构造器返回应通过: {out:?}");
}

#[test]
fn callback_return_is_checked_at_call_site() {
    let src = "\n[f]main\nf:$引用 坏值$\ntry 错:\n    $运行 %f%$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]运行 回调\n$%回调%$\n\n[函数]坏值 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "回调返回不符应为类型错误: {out:?}");
    assert!(out.contains("期望 整数"), "错误应含期望类型: {out:?}");
}

#[test]
fn callback_valid_return_passes() {
    let src = "
[f]main
f:$引用 好值$
结果:$运行 %f%$
结果=%结果%

[函数]运行 回调
$%回调%$

[函数]好值 => 整数
7
";
    let out = run_src(src);
    assert!(out.contains("结果=7"), "合法回调应通过: {out:?}");
}
