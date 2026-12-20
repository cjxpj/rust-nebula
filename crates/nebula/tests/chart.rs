#![cfg(feature = "image")]
mod common;

use base64::Engine as _;
use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("chart_test.n", src);
    dic_run(&d, "main")
}

#[test]
fn line_chart() {
    let src = r#"
[f]main
d:{
"标题":"月度销量","类别":["一月","二月","三月"],"系列":[{"名称":"A","数据":[12,20,15]},{"名称":"B","数据":[8,14,18]}]
}
o:{
"宽":640,"高":400
}
$折线图 %d% %o%$
"#;
    common::assert_png(&run(src), 640, 400);
}

#[test]
fn bar_chart() {
    let src = r#"
[f]main
d:{
"标题":"对比","类别":["甲","乙","丙"],"系列":[{"名称":"A","数据":[5,7,3]},{"名称":"B","数据":[4,6,8]}]
}
$柱状图 %d%$
"#;
    common::assert_png(&run(src), 800, 450);
}

#[test]
fn pie_chart() {
    let src = r#"
[f]main
d:{
"标题":"占比","类别":["苹果","香蕉","橙子"],"系列":[{"名称":"销量","数据":[30,50,20]}]
}
$饼图 %d%$
"#;
    common::assert_png(&run(src), 600, 420);
}

#[test]
fn scatter_chart() {
    let src = r#"
[f]main
d:{
"标题":"分布","系列":[{"名称":"样本","数据":[[1,2],[2,4],[3,3],[4,6]]}]
}
$散点图 %d%$
"#;
    common::assert_png(&run(src), 800, 450);
}

/// 图表结果可以先赋值到变量，再在别处输出。
#[test]
fn assign_chart_to_variable() {
    let src = r#"
[f]main
d:{
"标题":"输出测试","类别":["A","B"],"系列":[{"名称":"值","数据":[1,2]}]
}
图:$柱状图 %d%$
%图%
"#;
    common::assert_png(&run(src), 800, 450);
}

/// 空系列 / 数值全相同也应当能出图（不除零）。
#[test]
fn empty_and_constant_series() {
    for data in [
        r#"{"类别":["A","B"],"系列":[]}"#,
        r#"{"类别":["A","B"],"系列":[{"名称":"常量","数据":[5,5]}]}"#,
    ] {
        let src = format!("\n[f]main\nd:{}\n$折线图 %d%$\n", data);
        common::assert_png(&run(&src), 800, 450);
    }
}

/// 图表函数返回 PNG 原始字节；输出时才由引擎转成 ±img=…± 标记。
#[test]
fn chart_returns_raw_png_bytes() {
    let src = r#"
[f]main
d:{
"标题":"原始字节","类别":["A","B"],"系列":[{"名称":"值","数据":[1,2]}]
}
图:$柱状图 %d%$
$B64编码 %图%$
"#;
    let out = run(src);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(out.trim())
        .expect("base64 解码失败");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "图表函数应返回 PNG 原始字节，实际输出：{out:.120}"
    );
}

/// 文档示例：表格 → 矩阵 → 转置取列 → 图表数据。
#[test]
fn table_to_chart() {
    let src = r#"
[f]main
csv:'''
月份,线上,线下
一月,120,80
二月,150,90
三月,180,110
'''
表:$表格解析 %csv%$
m:$表格转矩阵 %表% 线上 线下$
t:$数组转置 %m%$
线上:$数组取 %t% 0$
线下:$数组取 %t% 1$
d:{
"标题":"月度销售",
"类别":["一月","二月","三月"],
"系列":[
    {"名称":"线上","数据":"%线上%"},
    {"名称":"线下","数据":"%线下%"}
]
}
$柱状图 %d%$
"#;
    common::assert_png(&run(src), 800, 450);
}
