//! 结构块 `@结构体名{ 键:值 }`：复制 `[JSON]` 常量得到实例，块内逐行覆盖字段。
//!
//! 三种形态：
//! - `变量:@名称{ … }` 写入变量，块后由 `%变量%` 取用；
//! - `@名称{ … }` 匿名，块结束时直接输出实例（等价于函数返回该结构体）；
//! - `返回 变量:@名称{ … }` / `返回 @名称{ … }`，块执行完把实例作为返回值带出。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// 赋值形式：结构体默认值被块内字段覆盖，未写的字段保持默认。
#[test]
fn struct_block_overrides_fields() {
    let src = "
[JSON]配置
名=文本:默认
开:false
备注=文本:

[f]main
假:false
回:@配置{
名::自定义
开:%假%
}
名=%回.名%
开=%回.开%
备注=[%回.备注%]
";
    let out = run_src(src);
    assert!(out.contains("名=自定义"), "字段应被覆盖: {out:?}");
    assert!(out.contains("开=false"), "布尔字段应保持布尔: {out:?}");
    assert!(out.contains("备注=[]"), "未写字段应保留默认空串: {out:?}");
}

/// 空数组字段在复制与覆盖后仍是数组，不能被写成字符串 `\"[]\"`。
#[test]
fn struct_block_keeps_array_field() {
    let src = "
[JSON]配置
名=文本:默认
列表:[]

[f]main
回:@配置{
名::改过
}
%回%
";
    let out = run_src(src);
    assert!(out.contains("\"列表\":[]"), "数组字段应保持数组: {out:?}");
    assert!(!out.contains("\"列表\":\"[]\""), "数组字段不能退化成字符串: {out:?}");
}

/// 匿名形式：块结束后直接输出实例。
#[test]
fn struct_block_anonymous_prints_instance() {
    let src = "
[JSON]配置
名=文本:默认
数量:1

[f]main
@配置{
名::匿名
数量:2
}
";
    let out = run_src(src);
    assert!(out.contains("\"名\":\"匿名\""), "匿名字段应被覆盖: {out:?}");
    assert!(out.contains("\"数量\":2"), "数值字段应写成数字: {out:?}");
}

/// 单冒号插值 + 类型推断：`%变量%` 为 true 时写成布尔而不是字符串。
#[test]
fn struct_block_single_colon_infers_type() {
    let src = "
[JSON]配置
开关:false

[f]main
真:true
回:@配置{
开关:%真%
}
%回%
";
    let out = run_src(src);
    assert!(out.contains("\"开关\":true"), "应写成布尔 true: {out:?}");
    assert!(!out.contains("\"开关\":\"true\""), "不能写成字符串: {out:?}");
}

/// 匿名对象 `@{ … }` 可嵌套，块结束处直接输出。
#[test]
fn struct_block_nested_anonymous_object() {
    let src = "
[f]main
@{
a:a
b:@{
c:ok
}
}
";
    let out = run_src(src);
    assert!(out.contains("\"a\":\"a\""), "普通字段应写入: {out:?}");
    assert!(out.contains("\"b\":{\"c\":\"ok\"}"), "嵌套对象应写入: {out:?}");
}

/// 字段里嵌套命名结构块：`键:@结构体名{ … }` 应复制结构写入字段，而不是存成字面量文本。
#[test]
fn struct_block_nested_named_struct_field() {
    let src = "
[JSON]错误
status=文本:error
error?=

[JSON]响应
id?=
data?=

[f]main
@响应{
id:null
data:@错误{
error:测试
}
}
";
    let out = run_src(src);
    assert!(out.contains("\"id\":null"), "id 应写成 null: {out:?}");
    assert!(out.contains("\"error\":\"测试\""), "嵌套结构字段应写入: {out:?}");
    assert!(!out.contains("@错误"), "字段不能退化成结构体名字面量: {out:?}");
}

/// 块内可写多行 JSON：`键:{ … }` 把块内行拼成一段 JSON 文本。
#[test]
fn struct_block_inline_json_body() {
    let src = "
[f]main
@{
原始:{
\"k\":\"v\",
\"n\":3
}
}
";
    let out = run_src(src);
    assert!(out.contains("\"k\":\"v\""), "JSON 字段应保留: {out:?}");
    assert!(out.contains("\"n\":3"), "JSON 数字应保持数字: {out:?}");
}

/// 从变量里的对象起手：`键:@%变量%{ … }` 先复制变量对象，块内字段继续写入。
#[test]
fn struct_block_starts_from_variable_object() {
    let src = "
[f]main
a:{\"a\":\"b\"}
b:@%a%{
c:d
}
%b%
";
    assert_eq!(run_src(src).trim(), "{\"a\":\"b\",\"c\":\"d\"}");
}

/// `@%变量%{ … }` 是复制：块内写入不影响原变量。
#[test]
fn struct_block_from_variable_does_not_mutate_source() {
    let src = "
[f]main
a:{\"a\":\"b\"}
b:@%a%{
c:d
}
%a%
";
    assert_eq!(run_src(src).trim(), "{\"a\":\"b\"}");
}

/// 结构体实例里可以再套匿名对象，路径按层级拼接。
#[test]
fn struct_block_struct_with_nested_object() {
    let src = "
[JSON]配置
名=文本:默认
内=JSON:{}

[f]main
回:@配置{
名::外层
内:@{
x:1
y:@{
z:2
}
}
}
%回%
";
    let out = run_src(src);
    assert!(out.contains("\"名\":\"外层\""), "结构体字段应被覆盖: {out:?}");
    assert!(out.contains("\"y\":{\"z\":2}"), "二级嵌套应写入: {out:?}");
}

/// `返回 变量:@{ … }`：先按结构块执行，再把实例作为返回值带出。
#[test]
fn return_named_block_builds_and_returns() {
    let src = "
[f]main
得:$甲$
状态=%得.status%
轮数=%得.rounds%

[函数]甲
如果:1==1
    返回 空出:@{
        status:ok
        rounds:0
    }
如果尾
";
    let out = run_src(src);
    assert!(out.contains("状态=ok"), "应返回结构块实例: {out:?}");
    assert!(out.contains("轮数=0"), "块内字段应写入: {out:?}");
}

/// `返回 @{ … }`：匿名结构块同样在块执行完后作为返回值带出。
#[test]
fn return_anonymous_block_returns_instance() {
    let src = "
[f]main
得:$乙$
状态=%得.status%

[函数]乙
返回 @{
status:ok
}
";
    let out = run_src(src);
    assert!(out.contains("状态=ok"), "匿名块应作为返回值: {out:?}");
}

/// `返回 变量:{ … }`：内联 JSON 块先写入变量，再作为返回值带出。
#[test]
fn return_inline_json_block_returns_value() {
    let src = "
[f]main
得:$丙$
值=%得.a%

[函数]丙
返回 出:{
\"a\":1
}
";
    let out = run_src(src);
    assert!(out.contains("值=1"), "内联 JSON 应作为返回值: {out:?}");
}

/// `变量:@[ … ]`：结构体数组块，块内每个 `@{ … }` 建成对象后按顺序追加进数组。
#[test]
fn var_at_array_block_builds_list() {
    let src = "
[f]main
工具:@[
@{
type::function
n:2
}
@{
type::other
}
]
数:$JSON长度 %工具%$
数目=%数%
首:$JSON解析 %工具% 0$
类型=%首.type%
次:$JSON解析 %工具% 1$
次类=%次.type%
";
    let out = run_src(src);
    assert!(out.contains("数目=2"), "应得到 2 个元素的数组: {out:?}");
    assert!(out.contains("类型=function"), "元素应能按下标读取: {out:?}");
    assert!(out.contains("次类=other"), "第二个元素应按顺序追加: {out:?}");
}

/// 数组元素内可嵌套 `@{ … }` 对象与 `键:值` 赋值；内联 JSON 值按类型写入。
#[test]
fn var_at_array_block_accepts_nested_object_element() {
    let src = "
[f]main
工具:@[
@{
type::function
function:@{
name::读取文件
parameters:@{
type::object
properties:@{
path:@{
type::string
}
}
required:@[
path
]
}
}
}
]
首:$JSON解析 %工具% 0$
名称=%首.function.name%
必有=%首.function.parameters.required.0%
";
    let out = run_src(src);
    assert!(out.contains("名称=读取文件"), "嵌套对象应能读取: {out:?}");
    assert!(out.contains("必有=path"), "内联 JSON 数组应保留结构: {out:?}");
}

/// 取最后一行输出并按 JSON 解析：追加类是结构比较，不能用文本 contains。
fn last_json(out: &str) -> serde_json::Value {
    let last = out.trim().lines().last().unwrap_or_default();
    serde_json::from_str(last).unwrap_or_else(|e| panic!("最后一行不是 JSON（{e}）: {out:?}"))
}

/// `变量+:@{ … }`：块内建对象，闭合后追加进已有数组（不是覆盖）。
#[test]
fn inc_struct_block_appends_object() {
    let src = "
[f]main
a:[]
a+:@{ 
a:ok
}
%a%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!([{"a":"ok"}]));
}

/// `变量+:@{"k":v}` 单行：显式对象字面量按结构追加，不能退化成文本。
#[test]
fn inc_inline_object_appends_object() {
    let src = "
[f]main
a:[]
a+:@{\"x\":1}
%a%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!([{"x":1}]));
}

/// 单行空对象：追加的是空结构，不是字面文本 `@{}`。
#[test]
fn inc_inline_empty_object_appends_empty_map() {
    let src = "
[f]main
a:[]
a+:@{}
%a%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!([{}]));
}

/// 追加进去的是副本：之后改源对象不影响已入数组的元素。
#[test]
fn inc_appends_copy_not_reference() {
    let src = "
[f]main
a:[]
t:@{
v:1
}
a+:%t%
t.v:2
a+:%t%
%a%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!([{"v":1},{"v":2}])
    );
}

/// `变量+:@[ … ]`：建临时数组，闭合时整体追加进外层数组；裸元素按 JSON 值推断。
#[test]
fn inc_at_array_block_appends_array() {
    let src = "
[f]main
a:[]
a+:@[
1
2
]
%a%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!([[1, 2]]));
}

/// `变量:@[ … ]` 裸元素：能解析成 JSON 值（数字 / 布尔 / null / 数组）就按值存，其余仍是文本。
#[test]
fn at_array_block_infers_json_scalar_elements() {
    let src = "
[f]main
n:5
列:@[
1
2.5
true
false
null
[3,4]
%n%
文本
]
%列%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!([1, 2.5, true, false, null, [3, 4], 5, "文本"])
    );
}

/// `返回 @[ … ]`：闭合时把数组作为返回值带出，与 `返回 @{ … }` 对称。
#[test]
fn return_at_array_block_returns_list() {
    let src = "
[函数]取列
返回 @[
甲
乙
]

[f]main
r:$取列$
%r%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!(["甲", "乙"]));
}

/// `返回 @[ … ]` 直接作顶层返回值（不经变量）。
#[test]
fn return_at_array_block_with_nested_array() {
    let src = "
[函数]取表 => @[文本]
返回 @[
甲
乙
]

[f]main
r:$取表$
数:$JSON长度 %r%$
%数%
";
    assert_eq!(last_json(&run_src(src)), serde_json::json!(2));
}

/// 单行显式字面量 `变量:@[…]` / `变量:@{…}`：剥掉 `@` 后按 JSON 求值，不能原样存成文本。
#[test]
fn single_line_at_literal_assigns_structure() {
    let src = "
[f]main
表:@[1,2]
空表:@[]
对象:@{\"k\":1}
%表%|%空表%|%对象%
";
    let out = run_src(src);
    assert_eq!(out.trim(), "[1,2]|[]|{\"k\":1}", "单行 `@` 字面量: {out:?}");
}

/// 块内注释行整段跳过：`@[` 里不成为元素，`@{}` 里不漏成 `变量.// …` 输出行。
#[test]
fn comments_inside_blocks_are_skipped() {
    let src = "
[f]main
列:@[
// 单行注释
甲
/* 多行
注释 */
乙
]
体:@{
a:1
// 注释
b:2
}
%列%|%体%
";
    let out = run_src(src);
    assert_eq!(
        out.trim(),
        "[\"甲\",\"乙\"]|{\"a\":1,\"b\":2}",
        "块内注释应整段跳过: {out:?}"
    );
}

/// `+::` 仍是强制文本：`@` 原样保留，不进结构。
#[test]
fn inc_raw_text_keeps_at_literal() {
    let src = "
[f]main
a:[]
a+::@{\"x\":1}
%a%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!(["@{\"x\":1}"])
    );
}

/// `变量+:@结构体名{ … }`：复制 `[JSON]` 常量后追加，两次追加各是独立副本。
#[test]
fn inc_named_struct_block_appends_copy() {
    let src = "
[JSON]工具
名=文本:默认

[f]main
a:[]
a+:@工具{
名::读取
}
a+:@工具{
名::写入
}
%a%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!([{"名":"读取"},{"名":"写入"}])
    );
}

/// 结构块字段里的数组：`@{ … }` 元素只追加进字段数组，不能在父对象里留下临时键。
#[test]
fn field_array_of_objects_in_struct_block_has_no_temp_key() {
    let src = "
[f]main
o:@{
子:@[
@{
名::孙七
}
]
}
%o%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!({"子":[{"名":"孙七"}]})
    );
}

/// 字段数组里的具名结构体元素：按 `@名称` 复制后追加，不留临时键、不退化成文本。
#[test]
fn field_array_of_named_struct_in_struct_block() {
    let src = "
[JSON]用户
名=文本:张三

[f]main
o:@{
子:@[
@用户{
名::李四
}
]
}
%o%
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!({"子":[{"名":"李四"}]})
    );
}

/// 模板不在作用域（按需执行的入口文件不跑库头部）：结构块按空对象起步，
/// 仍然建出 JSON，而不是退化成 `_结构N.键::值@名` 文本。
#[test]
fn struct_block_without_template_still_builds_object() {
    let src = "
[f]main
返回 @配置页{
page::legacy-panel
title::老库
}
";
    assert_eq!(
        last_json(&run_src(src)),
        serde_json::json!({"page":"legacy-panel","title":"老库"})
    );

    // 匿名结构块：块结束时把实例当输出。
    let anon = "
[f]main
@配置页响应{
page::adapter-qq
}
";
    assert_eq!(last_json(&run_src(anon)), serde_json::json!({"page":"adapter-qq"}));
}
