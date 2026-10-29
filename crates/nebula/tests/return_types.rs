use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn int_text_bool_and_json_returns_pass() {
    let src = "
[f]main
a:$加一 41$
b:$问候$
c:$真值$
d:$数字表$
%a%/%b%/%c%/%d%

[函数]加一(甲: 整数) => 整数
[%甲%+1]

[函数]问候() => 文本
你好

[函数]真值() => 布尔
true

[函数]数字表() => [整数]
[1,2,3]
";
    let out = run_src(src);
    assert_eq!(out, "42/你好/true/[1,2,3]", "合法返回值应通过: {out:?}");
}

#[test]
fn invalid_return_is_type_error_catchable_by_try() {
    let src = "
[f]main
try 错:
    $坏值$
类型=%错.类型%
信息=%错.信息%

[函数]坏值() => 整数
坏
";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "应抛类型错误: {out:?}");
    assert!(out.contains("函数「坏值」"), "错误应含函数名: {out:?}");
    assert!(out.contains("期望 整数"), "错误应含期望类型: {out:?}");
    assert!(out.contains("实际值「坏」"), "错误应含实际值: {out:?}");
}

#[test]
fn record_return_matches_json_text() {
    let src = "
[f]main
$取用户 1$

[公开函数]取用户(编号: 整数) => {名: 文本, 年龄: 整数}
{\"名\":\"张三\",\"年龄\":18}
";
    let out = run_src(src);
    assert!(out.contains("张三"), "JSON 文本应匹配结构类型: {out:?}");
    assert!(out.contains("18"), "JSON 文本应匹配结构类型: {out:?}");
}

#[test]
fn function_value_call_is_checked() {
    let src = "
[f]main
f:$引用 坏值$
try 错:
    $%f%$
类型=%错.类型%
信息=%错.信息%

[函数]坏值() => 整数
坏
";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "函数值调用应校验返回类型: {out:?}");
    assert!(out.contains("函数「f」"), "错误应含被调值名: {out:?}");
}

#[test]
fn class_method_return_is_checked() {
    let src = "
[f]main
u:$new 用户 张三$
好=$u.读$
try 错:
    $u.坏方法$
类型=%错.类型%
信息=%错.信息%

[成员:用户]名
无名

[函数:用户]new(参数1)
.名:%参数1%

[函数:用户]读 => 文本
%自己.名%

[函数:用户]坏方法 => 整数
坏
";
    let out = run_src(src);
    assert!(out.contains("好=张三"), "合法方法返回应通过: {out:?}");
    assert!(out.contains("类型=类型"), "方法返回不符应为类型错误: {out:?}");
    assert!(out.contains("函数「坏方法」"), "错误应含方法名: {out:?}");
}

#[test]
fn outs_and_return_type_combined() {
    let src = "
[f]main
$拆分 abc$
首=%首%

[函数]拆分(文本: 文本)->首 => 整数
首=7
2
";
    let out = run_src(src);
    assert!(out.contains("首=7"), "传出变量应写入: {out:?}");
    assert!(out.contains("2"), "返回值应输出: {out:?}");
}

#[test]
fn invalid_return_does_not_write_outs() {
    let src = "
[f]main
首:初始
try 错:
    $拆分坏 abc$
类型=%错.类型%
首=[%首%]

[函数]拆分坏(文本: 文本)->首 => 整数
首=9
坏
";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "应抛类型错误: {out:?}");
    assert!(
        out.contains("首=[初始]"),
        "返回类型不符时不应写传出变量: {out:?}"
    );
}

#[test]
fn empty_text_passes_text_but_fails_int() {
    let src = "
[f]main
a:$空文本$
空=[%a%]
try 错:
    $空整数$
类型=%错.类型%

[函数]空文本(名: 文本?) => 文本
%名%

[函数]空整数(名: 文本?) => 整数
%名%
";
    let out = run_src(src);
    assert!(out.contains("空=[]"), "空文本应通过文本类型: {out:?}");
    assert!(out.contains("类型=类型"), "空文本不应通过整数类型: {out:?}");
}

#[test]
fn short_public_function_annotation_is_checked() {
    let src = "
[f]main
$小写$
try 错:
    $坏小写$
信息=%错.信息%

[g]小写() => 整数
5

[g]坏小写() => 整数
坏
";
    let out = run_src(src);
    assert!(out.contains("5"), "短写 [g] 公开函数应可用: {out:?}");
    assert!(out.contains("返回值不符"), "短写函数也应校验返回: {out:?}");
}

#[test]
fn unknown_return_type_reports_neb0052() {
    let src = "
[函数]加(甲: 整数) => 未知
%甲%
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("返回类型标注")),
        "warnings were {warns:?}"
    );
}

#[test]
fn missing_return_type_reports_neb0056() {
    let src = "
[函数]加() =>
%甲%
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns.iter().any(|w| w.code == "NEB0056"),
        "warnings were {warns:?}"
    );
}

#[test]
fn unannotated_return_behavior_unchanged() {
    let src = "
[f]main
a:$随便$
%a%

[函数]随便()
42
";
    let out = run_src(src);
    assert!(out.contains("42"), "无标注不应校验: {out:?}");
}
