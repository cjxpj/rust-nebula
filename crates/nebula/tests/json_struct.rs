use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// [JSON] 结构体深度相等：对象字段顺序无关、数值按数值比较（Go 的 struct == 语义）。
#[test]
fn json_struct_deep_equal_order_insensitive() {
    let src = "
[JSON]甲
名=张三
年龄:=18

[JSON]乙
年龄:=18
名=张三

[f]main
如果:%甲% == %乙%
    相等
否则
    不等
结束
";
    assert_eq!(run_src(src).trim(), "相等");
}

/// 值不同的结构体判为不等。
#[test]
fn json_struct_deep_equal_differs() {
    let src = "
[JSON]甲
名=张三
年龄:=18

[JSON]丙
名=李四
年龄:=18

[f]main
如果:%甲% == %丙%
    相等
否则
    不等
结束
";
    assert_eq!(run_src(src).trim(), "不等");
}

/// `$判断` 同样走 JSON 深度相等。
#[test]
fn json_struct_judge_deep_equal() {
    let src = "
[JSON]甲
名=张三
年龄:=18

[JSON]乙
年龄:=18
名=张三

[f]main
$判断 %甲% == %乙%$
";
    assert_eq!(run_src(src).trim(), "true");
}

/// `$断言 相等` 按 JSON 深度相等比较。
#[test]
fn json_struct_assert_deep_equal() {
    let src = "
[JSON]甲
名=张三
年龄:=18

[JSON]乙
年龄:=18
名=张三

[f]main
$断言 相等 %甲% %乙%$
通过
";
    assert_eq!(run_src(src).trim(), "通过");
}

/// `键:=@结构体` 只声明字段类型，不产生值：常量里不出现该键。
#[test]
fn json_struct_nested_reference_declares_type_only() {
    let src = "
[JSON]地址
城市=北京

[JSON]用户
名=张三
地址:=@地址
列表:=@[]地址

[f]main
%用户%
";
    let out = run_src(src);
    assert!(out.contains("{\"名\":\"张三\"}"), "{out:?}");
    assert!(!out.contains("地址"), "类型声明不应产生字段值: {out:?}");
}

/// `键:=%结构体%`（值语义）仍把另一个结构体内联为嵌套对象。
#[test]
fn json_struct_value_reference_inlines() {
    let src = "
[JSON]地址
城市=北京

[JSON]用户
名=张三
地址:=%地址%

[f]main
%用户%
";
    let out = run_src(src);
    assert!(
        out.contains("{\"名\":\"张三\",\"地址\":{\"城市\":\"北京\"}}"),
        "{out:?}"
    );
}

/// `键:=?` 是可缺省字段：`@结构体` 复制出的实例只带已赋值 / 有默认值的键。
#[test]
fn json_optional_field_and_struct_copy() {
    let src = "
[JSON]a
a:=?
b=默认值

[f]main
a:@a
a.b:内容
%a%
";
    assert_eq!(run_src(src).trim(), "{\"b\":\"内容\"}");
}

/// 可缺省字段赋值后出现，未赋值的默认字段保留。
#[test]
fn json_optional_field_set_later() {
    let src = "
[JSON]用户
名:=?
年龄:=18

[f]main
u:@用户
u.名:张三
%u%
";
    assert_eq!(run_src(src).trim(), "{\"年龄\":18,\"名\":\"张三\"}");
}

/// `@结构体` 是复制：改动实例不影响结构体常量。
#[test]
fn json_struct_copy_does_not_mutate_constant() {
    let src = "
[JSON]用户
名:=?

[f]main
u:@用户
u.名:张三
%用户%
";
    assert_eq!(run_src(src).trim(), "{}");
}

/// `@结构体` 在函数里也能取到本库常量。
#[test]
fn json_struct_copy_inside_function() {
    let src = "
[JSON]用户
名:=?

[f]main
$建 张三$

[函数]建 名
u:@用户
u.名:%名%
%u%
";
    assert_eq!(run_src(src).trim(), "{\"名\":\"张三\"}");
}

/// 普通文本值（`键=值`）仍按原样存储。
#[test]
fn json_struct_plain_text_value_unchanged() {
    let src = "
[JSON]用户
名=张三

[f]main
%用户%
";
    assert!(
        run_src(src).contains("{\"名\":\"张三\"}"),
        "普通文本值不应被改写"
    );
}

/// `键=结构体名` 用 `=`（文本模式）时，即使名字命中结构体也按普通文本存储，不再内联。
#[test]
fn json_struct_equals_ref_is_plain_text() {
    let src = "
[JSON]地址
城市=北京

[JSON]用户
名=张三
地址=地址

[f]main
%用户%
";
    assert!(
        run_src(src).contains("{\"名\":\"张三\",\"地址\":\"地址\"}"),
        "`=` 引用结构体名应退化为文本"
    );
}
