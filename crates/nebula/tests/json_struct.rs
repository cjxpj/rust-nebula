use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// [JSON] 结构体深度相等：对象字段顺序无关、数值按数值比较。
#[test]
fn json_struct_deep_equal_order_insensitive() {
    let src = "
[JSON]甲
名=文本:张三
年龄:18

[JSON]乙
年龄:18
名=文本:张三

[f]main
如果:%甲% == %乙%
    相等
否则
    不等
结尾
";
    assert_eq!(run_src(src).trim(), "相等");
}

/// 值不同的结构体判为不等。
#[test]
fn json_struct_deep_equal_differs() {
    let src = "
[JSON]甲
名=文本:张三
年龄:18

[JSON]丙
名=文本:李四
年龄:18

[f]main
如果:%甲% == %丙%
    相等
否则
    不等
结尾
";
    assert_eq!(run_src(src).trim(), "不等");
}

/// `$判断` 同样走 JSON 深度相等。
#[test]
fn json_struct_judge_deep_equal() {
    let src = "
[JSON]甲
名=文本:张三
年龄:18

[JSON]乙
年龄:18
名=文本:张三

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
名=文本:张三
年龄:18

[JSON]乙
年龄:18
名=文本:张三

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
城市=文本:北京

[JSON]用户
名=文本:张三
地址=@地址
列表=@[]地址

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
城市=文本:北京

[JSON]用户
名=文本:张三
地址:%地址%

[f]main
%用户%
";
    let out = run_src(src);
    assert!(
        out.contains("{\"名\":\"张三\",\"地址\":{\"城市\":\"北京\"}}"),
        "{out:?}"
    );
}

/// `键?=` 是可缺省字段：`@结构体` 复制出的实例只带已赋值 / 有默认值的键。
#[test]
fn json_optional_field_and_struct_copy() {
    let src = "
[JSON]a
a?=
b=文本:默认值

[f]main
a:@a
a.b:内容
%a%
";
    assert_eq!(run_src(src).trim(), "{\"b\":\"内容\"}");
}

/// `键?` 是 `键?=` 省略空类型的简写：可缺省、任意类型，缺字段通过、出现时按任意值接受。
#[test]
fn json_optional_bare_question_shorthand() {
    let src = "
[JSON]用户
名?
年龄?

[f]main
u:@用户
u.名:张三
%u%
v:$创建JSON 用户 {\"年龄\":18}$
%v%
try=错:
    w:$创建JSON 用户 {\"多余\":1}$
结尾
%错.信息%
";
    let out = run_src(src);
    assert!(out.contains("{\"名\":\"张三\"}"), "output was {out:?}");
    assert!(out.contains("{\"年龄\":18}"), "output was {out:?}");
    assert!(out.contains("多余"), "output was {out:?}");
}

/// 可缺省字段赋值后出现，未赋值的默认字段保留。
#[test]
fn json_optional_field_set_later() {
    let src = "
[JSON]用户
名?=
年龄:18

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
名?=

[f]main
u:@用户
u.名:张三
%用户%
";
    assert_eq!(run_src(src).trim(), "{}");
}

/// `%@a%` 不带字段路径时直接取 a 本身的结构，输出与 `%a%` 一致。
#[test]
fn json_struct_at_prefix_reads_whole_struct() {
    let src = "
[JSON]甲
名=文本:张三
年龄:18

[f]main
%@甲%
---
%甲%
";
    assert_eq!(run_src(src).trim(), "{\"名\":\"张三\",\"年龄\":18}---{\"名\":\"张三\",\"年龄\":18}");
}

/// `%@a%` 对 JSON 文本变量按结构取值，不输出字面量。
#[test]
fn json_struct_at_prefix_parses_json_text() {
    let src = r#"
[f]main
c::{}
c:$JSON设置文本 %c% x 1$
%@c%
---
d:%@c%
%d.x%
"#;
    assert_eq!(run_src(src).trim(), "{\"x\":\"1\"}---1");
}


/// `@结构体` 在函数里也能取到本库常量。
#[test]
fn json_struct_copy_inside_function() {
    let src = "
[JSON]用户
名?=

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
名=文本:张三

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
城市=文本:北京

[JSON]用户
名=文本:张三
地址=文本:地址

[f]main
%用户%
";
    assert!(
        run_src(src).contains("{\"名\":\"张三\",\"地址\":\"地址\"}"),
        "`=` 引用结构体名应退化为文本"
    );
}

/// `键:?@{}` / `键:?@[]` 内联结构声明只声明类型，不产生值。
#[test]
fn json_inline_shape_declarations_are_type_only() {
    let src = "
[JSON]上下文
私聊用户?=@{}
群成员?=@[]

[f]main
%上下文%
";
    assert_eq!(run_src(src).trim(), "{}");
}

/// 嵌套内联结构声明 `键:?@{ … }` 连同块内声明一起只声明类型，不产生值。
#[test]
fn json_inline_nested_shape_declaration_is_type_only() {
    let src = "
[JSON]上下文
群?=@{
    群号?=
    成员?=@{}
}

[f]main
%上下文%
";
    assert_eq!(run_src(src).trim(), "{}");
}

/// 内联结构声明不参与常量正文：带默认值的字段仍照常产生值。
#[test]
fn json_inline_shape_keeps_default_fields() {
    let src = "
[JSON]上下文
来源=文本:测试
私聊用户?=@{
    QQ?=
}

[f]main
%上下文%
";
    assert_eq!(run_src(src).trim(), "{\"来源\":\"测试\"}");
}

/// `@结构体名 参数...` 按字段声明顺序填值。
#[test]
fn json_struct_copy_with_positional_args() {
    let src = "
[JSON]用户
名?=
年龄?=

[f]main
u:@用户 张三 18
%u%
";
    assert_eq!(run_src(src).trim(), "{\"名\":\"张三\",\"年龄\":18}");
}

/// 参数少于字段时，未传入的可选字段不出现，默认字段保留。
#[test]
fn json_struct_copy_args_keep_defaults() {
    let src = "
[JSON]用户
名?=
年龄:18

[f]main
u:@用户 张三
%u%
";
    assert_eq!(run_src(src).trim(), "{\"年龄\":18,\"名\":\"张三\"}");
}

/// `=` 文本字段按文本写入，`:=` 字段按 JSON 值写入。
#[test]
fn json_struct_copy_args_respect_field_types() {
    let src = "
[JSON]配置
名称=文本:默认
数量:1

[f]main
c:@配置 123 2
%c%
";
    assert_eq!(run_src(src).trim(), "{\"名称\":\"123\",\"数量\":2}");
}

/// 直接加载 数据结构 文件时也应收集到结构体字段元数据。
#[test]
fn struct_file_has_json_fields() {
    nebula::init();
    let assets = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../nebula-launcher/assets");
    let path = assets.join("pkg").join("管理面板").join("数据结构").join("入口.n");
    let d = NebulaDic::from_file(&path.to_string_lossy()).expect("加载 数据结构 失败");
    assert!(d.data.json_fields.contains_key("导航菜单数据"));
}

/// 子包引入的 JSON 结构体也带字段元数据，可用 `@结构体名 参数...`。
#[test]
fn imported_subpackage_struct_with_args() {
    nebula::init();
    let assets = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../nebula-launcher/assets");
    nebula::base::paths::set_program_dir(&assets.to_string_lossy());
    let src = "*:$引入 管理面板/数据结构$\n\n[f]main\nu:@导航菜单数据 1 2\n%u%\n";
    assert_eq!(run_src(src).trim(), "{\"groups\":1,\"items\":2}");
}

/// `let` 构造后立即输出并 `返回`，返回内容不应丢失。
#[test]
fn json_struct_let_then_return_keeps_output() {
    let src = "
[JSON]甲
x?=

[函数]测
如果:true
    let 体:@甲 \"x\"
    %体%
    返回
如果尾

[f]main
$测$
";
    assert_eq!(run_src(src).trim(), "{\"x\":\"x\"}");
}

/// `let` 局部变量也能用 `@结构体名 参数...` 构造。
#[test]
fn json_struct_let_with_args() {
    let src = "
[JSON]甲
x?=

[f]main
let 体:@甲 1
%体%
";
    assert_eq!(run_src(src).trim(), "{\"x\":1}");
}

/// 带双引号的参数强制按文本写入，不带引号的 `键?=` 字段按 JSON 值解析。
#[test]
fn json_struct_copy_args_quoted_force_text() {
    let src = "
[JSON]用户
名?=
年龄?=

[f]main
u:@用户 \"18\" 18
%u%
";
    assert_eq!(run_src(src).trim(), "{\"名\":\"18\",\"年龄\":18}");
}

/// 参数多于字段时报可捕获的类型错误，不产生实例。
#[test]
fn json_struct_copy_rejects_extra_args() {
    let src = "
[JSON]用户
名?=

[f]main
try=错:
    u:@用户 张三 多余
结尾
信息=%错.信息%
%错.类型%
";
    let out = run_src(src);
    assert!(out.contains("只有 1 个字段"), "多余参数应报错: {out:?}");
    assert!(out.contains("类型"), "应报类型错误: {out:?}");
}

/// 类型 + 默认值结构块：`键=@结构体:@结构体{ … }` 复制结构体后覆盖块内字段。
#[test]
fn json_struct_typed_default_block() {
    let src = "
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址=@地址:@地址{
    城市:上海
}

[f]main
%用户.地址.城市%
";
    assert_eq!(run_src(src).trim(), "上海");
}

/// 联合类型：`键=文本|数字:默认值` 在不写引号时按 JSON 值解析。
#[test]
fn json_struct_union_type_default() {
    let src = "
[JSON]值
项=文本|数字:42

[f]main
%值.项%
";
    assert_eq!(run_src(src).trim(), "42");
}

/// `键:?` 按默认值推断：字段值就是 `?` 字符。
#[test]
fn json_struct_colon_question_is_default_value() {
    let src = "
[JSON]用户
名:?

[f]main
%用户.名%
";
    assert_eq!(run_src(src).trim(), "?");
}

/// 字段行尾的 `//` 注释不影响类型声明与默认值。
#[test]
fn json_struct_type_decl_with_trailing_comment() {
    let src = "
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三   // 姓名
地址=@地址      // 只声明类型
年龄:18         // 数字

[f]main
%用户.名%|%用户.年龄%
";
    assert_eq!(run_src(src).trim(), "张三|18");
}

/// `键:@结构体` 是默认值：复制该结构体常量，不是类型声明。
#[test]
fn json_struct_colon_ref_copies_struct_default() {
    let src = "
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址:@地址

[f]main
%用户.地址.城市%
";
    assert_eq!(run_src(src).trim(), "北京");
}

/// 默认值引用的结构体可以后声明：常量按依赖顺序生成，不会退化成字面量 `@名称`。
#[test]
fn json_struct_colon_ref_forward_declared_struct() {
    let src = "
[JSON]a
a:@b
b?=

[JSON]b
a:a

[f]main
%a%
";
    assert_eq!(run_src(src).trim(), "{\"a\":{\"a\":\"a\"}}");
}

/// `@结构体{}` 与 `@结构体` 等价；实例块里仍可覆盖默认值。
#[test]
fn json_struct_colon_ref_empty_braces_and_override() {
    let src = "
[JSON]a
a:@b{}
b?=

[JSON]b
a:a

[f]main
空:@a
%空%
改:@a{
    a:@b{
        a:改
    }
}
%改%
";
    assert_eq!(
        run_src(src).trim(),
        "{\"a\":{\"a\":\"a\"}}{\"a\":{\"a\":\"改\"}}"
    );
}

/// 前向引用的结构体类型：`键=@结构体` 可引用后声明的结构体，仍只声明类型。
#[test]
fn json_struct_forward_type_reference() {
    let src = "
[JSON]用户
地址=@地址

[JSON]地址
城市=文本:北京

[f]main
%用户%
";
    assert_eq!(run_src(src).trim(), "{}");
}

/// 类型 + 默认值结构块也可以引用后声明的结构体：不应误报未知结构体 / 多余的 `}`。
#[test]
fn json_struct_typed_default_block_forward_struct() {
    let src = "
[JSON]a
a=@b:@b{
    a:ok
}
b?=

[JSON]b
a:a

[函数]main
@a
";
    assert_eq!(run_src(src).trim(), "{\"a\":{\"a\":\"ok\"}}");
}

/// `@结构体[]` 字段可直接 `字段+:@结构体{}` 追加：字段不存在时新建数组。
#[test]
fn json_struct_array_field_member_append() {
    let src = "
[JSON]a
a=@b[]
b?=

[JSON]b
a:a

[函数]main
a:@a
a.a+:@b{}
%a%
";
    assert_eq!(run_src(src).trim(), "{\"a\":[{\"a\":\"a\"}]}");
}

/// 成员追加支持多行结构块覆盖、纯文本 `+::` 与嵌套数组块。
#[test]
fn json_struct_array_field_member_append_forms() {
    let src = "
[JSON]a
a=JSON[]

[JSON]b
a:a

[函数]main
a:@a
a.a+:@b{
    a:一
}
a.a+:@b{
    a:二
}
a.a+:@[]
a.a+:@[
1
2
]
a.a+::文本
%a%
";
    assert_eq!(
        run_src(src).trim(),
        "{\"a\":[{\"a\":\"一\"},{\"a\":\"二\"},[],[1,2],\"文本\"]}"
    );
}
