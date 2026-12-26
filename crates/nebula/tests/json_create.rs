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

/// 内联结构出现未声明的多余键：报可捕获的类型错误。
#[test]
fn create_json_inline_shape_rejects_extra_keys() {
    let src = r#"
[JSON]上下文
私聊用户=?@{
    QQ=?
}

[f]main
try=错:
    $创建JSON 上下文 {"私聊用户":{"QQ":"1","额外":2}}$
结束
类型=%错.类型%
信息=%错.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "多余键应报类型错误: {out:?}");
    assert!(out.contains("多余字段「额外」"), "应指出多余字段: {out:?}");
}

/// 顶层多余字段：报可捕获的类型错误（与 Go 结构体一致）。
#[test]
fn create_json_rejects_extra_fields() {
    let src = r#"
[JSON]用户
名=文本:张三

[f]main
try=错:
    $创建JSON 用户 {"名":"李四","额外":1}$
结束
类型=%错.类型%
信息=%错.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "额外字段应报类型错误: {out:?}");
    assert!(out.contains("多余字段「额外」"), "应指出多余字段: {out:?}");
}

/// 创建出的结构体带类型：写已声明字段按类型校验，写未知键报错且不改原值。
#[test]
fn created_struct_rejects_unknown_key_write() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:$创建JSON 用户 {"名":"李四","年龄":20}$
try=错:
    u.额外::1
结束
类型=%错.类型%
信息=%错.信息%
%u%
"#;
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "未知键应报类型错误: {out:?}");
    assert!(out.contains("没有字段「额外」"), "应指出未知字段: {out:?}");
    assert!(
        out.trim().ends_with(r#"{"名":"李四","年龄":20}"#),
        "失败后原值应保持不变: {out:?}"
    );
}

/// 结构体字段写入类型不符：报可捕获的类型错误，字段保持原值。
#[test]
fn struct_field_write_type_mismatch_is_catchable() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:$创建JSON 用户 {"名":"李四","年龄":20}$
try=错:
    u.年龄:十八
结束
信息=%错.信息%
年龄=%u.年龄%
"#;
    let out = run_src(src);
    assert!(out.contains("年龄=20"), "类型不符不应改写字段: {out:?}");
    assert!(out.contains("字段「年龄」"), "应指出字段: {out:?}");
    assert!(out.contains("期望 数值"), "应说明期望类型: {out:?}");
}

/// 结构体字段写入合法值：数字 / 文本均可写入；文本字段写数字按文本保存。
#[test]
fn struct_field_write_valid_updates() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:@用户 张三 18
u.年龄:20
u.名:123
年龄=%u.年龄%
名=%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("年龄=20"), "数值字段应更新: {out:?}");
    assert!(out.contains("名=123"), "文本字段写数字应按文本保存: {out:?}");
}

/// `@结构体名 参数...` 多出参数：报可捕获的类型错误，不产生实例。
#[test]
fn struct_positional_extra_arg_is_error() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
try=错:
    u:@用户 张三 18 多出来
结束
信息=%错.信息%
存在=$存在变量 u$
"#;
    let out = run_src(src);
    assert!(out.contains("只有 2 个字段"), "多出参数应报错: {out:?}");
    assert!(out.contains("存在=false"), "失败不应写入变量: {out:?}");
}

/// `@结构体名 参数...` 参数类型不符：报可捕获的类型错误。
#[test]
fn struct_positional_arg_type_mismatch_is_error() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
try=错:
    u:@用户 张三 不是数值
结束
信息=%错.信息%
存在=$存在变量 u$
"#;
    let out = run_src(src);
    assert!(out.contains("字段「年龄」"), "应指出出错字段: {out:?}");
    assert!(out.contains("期望 数值"), "应说明期望类型: {out:?}");
    assert!(out.contains("存在=false"), "失败不应写入变量: {out:?}");
}

/// 结构块写未知字段：报可捕获的类型错误。
#[test]
fn struct_block_rejects_unknown_field() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
try=错:
    u:@用户{
        名::李四
        不存在::1
    }
结束
信息=%错.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「不存在」"), "结构块未知字段应报错: {out:?}");
}

/// `$JSON设置` 写结构体未知键 / 类型不符：抛错且不改原值。
#[test]
fn json_set_on_struct_validates_fields() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:@用户 张三 18
try=错:
    $JSON设置 %u% 不存在 1$
结束
信息=%错.信息%
try=错2:
    $JSON设置 %u% 年龄 不是数值$
结束
年龄=%u.年龄%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「不存在」"), "未知键应报错: {out:?}");
    assert!(out.contains("年龄=18"), "类型不符不应改写字段: {out:?}");
}

/// 结构体数组字段追加：未知字段 / 元素类型不符报错，合法元素按类型追加。
#[test]
fn struct_append_validates_field_and_element() {
    let src = r#"
[JSON]用户
名=文本:张三
标签=[数值]:[]

[f]main
u:@用户 张三 []
try=错:
    u.不存在+:1
结束
信息1=%错.信息%
try=错2:
    u.标签+:abc
结束
信息2=%错2.信息%
u.标签+:1
%u.标签%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「不存在」"), "追加未知字段应报错: {out:?}");
    assert!(out.contains("字段「标签」"), "元素类型不符应报错: {out:?}");
    assert!(out.trim().ends_with("[1]"), "合法元素应追加成功: {out:?}");
}

/// 结构体字段不能被 `$JSON删` 删除。
#[test]
fn struct_field_cannot_be_deleted() {
    let src = r#"
[JSON]用户
名=文本:张三

[f]main
u:@用户 张三
try=错:
    $JSON删 %u% 名$
结束
信息=%错.信息%
%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("不能删除"), "结构体字段不可删除: {out:?}");
    assert!(out.contains("张三"), "字段应保留: {out:?}");
}

/// 类型标注 `@结构体` 的变量写入后同样按字段校验。
#[test]
fn typed_var_struct_enforces_fields() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[f]main
let u=@用户:{"名":"李四","年龄":20}
try=错:
    u.额外::1
结束
信息=%错.信息%
%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「额外」"), "类型标注变量应校验未知键: {out:?}");
    assert!(out.contains("李四"), "原字段仍应可读: {out:?}");
}

/// 函数声明 `=> 结构体名` 返回：返回值同样是带类型的结构体，调用方写未知键报错。
#[test]
fn struct_return_type_binds_real_struct() {
    let src = r#"
[JSON]用户
名=文本:张三
年龄:18

[函数]取用户 => 用户
{"名":"李四","年龄":20}

[f]main
u:$取用户$
try=错:
    u.额外::1
结束
信息=%错.信息%
名=%u.名%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「额外」"), "返回的结构体应校验未知键: {out:?}");
    assert!(out.contains("名=李四"), "字段应可读: {out:?}");
}

/// 嵌套结构字段：写未知子键 / 错误类型报错。
#[test]
fn nested_struct_write_validates() {
    let src = r#"
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址:@地址

[f]main
u:$创建JSON 用户 {"名":"李四","地址":{"城市":"上海"}}$
try=错:
    u.地址.不存在::1
结束
信息1=%错.信息%
try=错2:
    u.地址.城市:null
结束
信息2=%错2.信息%
城市=%u.地址.城市%
"#;
    let out = run_src(src);
    assert!(out.contains("没有字段「不存在」"), "嵌套未知键应报错: {out:?}");
    assert!(out.contains("字段「城市」"), "嵌套类型不符应报错: {out:?}");
    assert!(out.contains("城市=上海"), "失败不应改写嵌套字段: {out:?}");
}
