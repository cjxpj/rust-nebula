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
名=默认
开:=false
备注=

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
名=默认
列表:=[]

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
名=默认
数量:=1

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
开关:=false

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
名=默认
内=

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
