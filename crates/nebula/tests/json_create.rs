//! `$创建JSON 结构体名 原数据$` 的集成测试：按 `[JSON]结构体` 字段类型校验原数据，通过后返回结构体。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// 原数据通过校验：返回结构体，字段可读。
#[test]
fn create_json_returns_validated_struct() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:$创建JSON 用户 {"名":"李四","年龄":20}$
名=%u.名%
年龄=%u.年龄%
"#;
    let out = run_src(src);
    assert!(out.contains("名=李四"), "字段名应可读: {out:?}");
    assert!(out.contains("年龄=20"), "字段年龄应可读: {out:?}");
}

/// 原数据来自变量（JSON 文本 / 已解析对象都可用）。
#[test]
fn create_json_reads_raw_from_variable() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
原::{"名":"李四","年龄":20}
u:$创建JSON 用户 %原%$
%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("李四"), "变量原数据应可用: {out:?}");
}

/// 缺字段：报可捕获的类型错误。
#[test]
fn create_json_missing_field_is_catchable_type_error() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
try=错:
    $创建JSON 用户 {"名":"李四"}$
结束
类型=%错.类型%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "缺字段应报类型错误: {out:?}");
}

/// 字段类型不符：报可捕获的类型错误。
#[test]
fn create_json_type_mismatch_is_catchable() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
try=错:
    $创建JSON 用户 {"名":"李四","年龄":"十八"}$
结束
类型=%错.类型%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "类型不符应报类型错误: {out:?}");
}

/// 原数据不是合法 JSON：报运行时错误。
#[test]
fn create_json_rejects_invalid_json() {
    let src = r#"
[JSON]用户
名=文本:张三

[f]main
try=错:
    $创建JSON 用户 不是JSON$
结束
信息=%错.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("不是合法 JSON"), "非法 JSON 应报错: {out:?}");
}

/// 未知结构体名：报运行时错误。
#[test]
fn create_json_unknown_struct_is_error() {
    let src = r#"
[f]main
try=错:
    $创建JSON 不存在 {"a":1}$
结束
信息=%错.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("未知的 JSON 结构体"), "未知结构体应报错: {out:?}");
}

/// 嵌套结构体：内联的嵌套对象按字段递归校验。
#[test]
fn create_json_validates_nested_struct() {
    let src = r#"
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址:%地址%

[f]main
u:$创建JSON 用户 {"名":"李四","地址":{"城市":"上海"}}$
城市=%u.地址.城市%
"#;
    let out = run_src(src);
    assert!(out.contains("城市=上海"), "嵌套字段应可读: {out:?}");
}

/// 嵌套结构体字段缺失：报可捕获的类型错误。
#[test]
fn create_json_nested_missing_field_is_catchable() {
    let src = r#"
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址:%地址%

[f]main
try=错:
    $创建JSON 用户 {"名":"李四","地址":{}}$
结束
类型=%错.类型%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "嵌套缺字段应报类型错误: {out:?}");
}

/// `键:=?` 可缺省：原数据缺少该键时仍通过校验。
#[test]
fn create_json_allows_missing_optional_field() {
    let src = r#"
[JSON]用户
名=文本:张三
备注=?

[f]main
u:$创建JSON 用户 {"名":"李四"}$
%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("李四"), "可缺省字段缺失应通过: {out:?}");
}

/// `键:?@{}`：键可缺省，出现时必须是对象。
#[test]
fn create_json_inline_object_shape() {
    let src = r#"
[JSON]上下文
私聊用户=?@{}

[f]main
u:$创建JSON 上下文 {"私聊用户":{"QQ":"1"}}$
QQ=%u.私聊用户.QQ%
"#;
    let out = run_src(src);
    assert!(out.contains("QQ=1"), "出现时应按对象读取: {out:?}");
}

/// `键:?@{}`：键缺省时通过校验。
#[test]
fn create_json_inline_object_shape_may_be_missing() {
    let src = r#"
[JSON]上下文
私聊用户=?@{}

[f]main
u:$创建JSON 上下文 {}$
%u%
"#;
    assert_eq!(run_src(src).trim(), "{}");
}

/// `键:?@{}`：出现但不是对象时报可捕获的类型错误。
#[test]
fn create_json_inline_object_shape_rejects_non_object() {
    let src = r#"
[JSON]上下文
私聊用户=?@{}

[f]main
try=错:
    $创建JSON 上下文 {"私聊用户":"文本"}$
结束
类型=%错.类型%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "非对象应报类型错误: {out:?}");
}

/// `键:?@[]`：元素必须是对象，`[1]` 报类型错误。
#[test]
fn create_json_inline_object_array_shape() {
    let src = r#"
[JSON]上下文
成员=?@[]

[f]main
u:$创建JSON 上下文 {"成员":[{"QQ":"1"}]}$
QQ=%u.成员.0.QQ%
"#;
    let out = run_src(src);
    assert!(out.contains("QQ=1"), "对象数组应通过: {out:?}");

    let bad = r#"
[JSON]上下文
成员=?@[]

[f]main
try=错:
    $创建JSON 上下文 {"成员":[1]}$
结束
类型=%错.类型%
"#;
    let out = run_src(bad);
    assert!(out.contains("类型=类型"), "非对象元素应报类型错误: {out:?}");
}

/// 嵌套内联结构声明：块内字段按声明类型逐项校验。
#[test]
fn create_json_inline_nested_shape_validates_fields() {
    let src = r#"
[JSON]上下文
群=?@{
    群号=?
    成员=?@[]
}

[f]main
u:$创建JSON 上下文 {"群":{"群号":"123","成员":[{"QQ":"1"}]}}$
群号=%u.群.群号%
"#;
    let out = run_src(src);
    assert!(out.contains("群号=123"), "嵌套结构应通过: {out:?}");

    let bad = r#"
[JSON]上下文
群=?@{
    群号=?
    成员=?@[]
}

[f]main
try=错:
    $创建JSON 上下文 {"群":{"群号":"123","成员":[1]}}$
结束
类型=%错.类型%
"#;
    let out = run_src(bad);
    assert!(out.contains("类型=类型"), "嵌套字段不符应报类型错误: {out:?}");
}

/// 内联结构允许出现未声明的多余键。
#[test]
fn create_json_inline_shape_allows_extra_keys() {
    let src = r#"
[JSON]上下文
私聊用户=?@{
    QQ=?
}

[f]main
u:$创建JSON 上下文 {"私聊用户":{"QQ":"1","额外":2}}$
额外=%u.私聊用户.额外%
"#;
    let out = run_src(src);
    assert!(out.contains("额外=2"), "多余键应被保留: {out:?}");
}

/// 额外字段被忽略（与 `=> 结构体名` 返回类型校验一致）。
#[test]
fn create_json_ignores_extra_fields() {
    let src = r#"
[JSON]用户
名=文本:张三

[f]main
u:$创建JSON 用户 {"名":"李四","额外":1}$
%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("李四"), "额外字段应被忽略: {out:?}");
}
