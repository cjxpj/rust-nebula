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

/// 字段值用 `:=` 裸名引用另一个 [JSON] 结构体，内联为嵌套对象。
#[test]
fn json_struct_nested_reference() {
    let src = "
[JSON]地址
城市=北京

[JSON]用户
名=张三
地址:=地址

[f]main
%用户%
";
    let out = run_src(src);
    assert!(
        out.contains("{\"名\":\"张三\",\"地址\":{\"城市\":\"北京\"}}"),
        "{out:?}"
    );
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
