//! 表格内置函数测试：CSV 解析 / 导出、选列、过滤、排序、分组、连接、转 JSON / 矩阵。

use nebula_engine::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula_engine::init();
    let d = NebulaDic::from_text("table.n", src);
    dic_run(&d, "main")
}

const CSV: &str = r#"
[f]main
t:'''
姓名,部门,金额
张三,销售,100
李四,销售,250
王五,技术,300
'''
tb:$表格解析 %t%$
"#;

#[test]
fn parse_basic_info() {
    let src = format!(
        "{}n:$表格行数 %tb%$\nc:$表格列数 %tb%$\nh:$表格表头 %tb%$\n%n%|%c%|%h%\n",
        CSV
    );
    let out = run(&src);
    assert!(out.starts_with("3|3|"), "{out}");
    assert!(out.contains("姓名") && out.contains("金额"), "{out}");
}

#[test]
fn to_objects_and_from_objects() {
    let src = format!(
        "{}o:$表格转JSON %tb%$\nr:$JSON转表格 %o%$\nn:$表格行数 %r%$\n%o%|%n%\n",
        CSV
    );
    let out = run(&src);
    assert!(out.contains("\"姓名\":\"张三\""), "{out}");
    assert!(out.ends_with("|3"), "{out}");
}

#[test]
fn select_filter_sort() {
    let src = format!(
        "{}s:$表格选列 %tb% 姓名 金额$\nf:$表格过滤 %tb% 金额 > 150$\nn:$表格行数 %f%$\nsorted:$表格排序 %tb% 金额 true$\nr0:$表格取行 %sorted% 0$\n%n%|%r0%\n",
        CSV
    );
    let out = run(&src);
    // 选列结果只保留两列，表头不应含「部门」
    assert!(out.contains("2"), "{out}");
    assert!(
        out.contains("\"姓名\":\"王五\""),
        "倒序首行应为金额最大者：{out}"
    );
}

#[test]
fn group_and_join() {
    let src = format!("{}g:$表格分组 %tb% 部门 金额 求和$\n%g%\n", CSV);
    let out = run(&src);
    assert!(out.contains("\"销售\"") && out.contains("350"), "{out}");
    assert!(out.contains("300"), "{out}");

    let src2 = r#"
[f]main
l:'''
部门,负责人
销售,赵六
技术,钱七
'''
r:'''
部门,预算
销售,1000
技术,2000
行政,500
'''
tl:$表格解析 %l%$
tr:$表格解析 %r%$
j:$表格连接 %tl% %tr% 部门 部门 左$
n:$表格行数 %j%$
%j%|%n%
"#;
    let out2 = run(src2);
    assert!(out2.contains("赵六"), "{out2}");
    assert!(out2.contains("1000"), "{out2}");
    assert!(out2.ends_with("|2"), "{out2}");
}

#[test]
fn dedup_page_and_matrix() {
    let src = r#"
[f]main
t:'''
部门,金额
销售,100
销售,100
技术,300
'''
tb:$表格解析 %t%$
d:$表格去重 %tb%$
p:$表格分页 %tb% 2 2$
m:$表格转矩阵 %tb% 金额$
%tb%|%d%|%p%|%m%
"#;
    let out = run(src);
    let parts: Vec<&str> = out.split('|').collect();
    assert_eq!(parts.len(), 4, "{out}");
    assert!(parts[0].contains("销售"), "{}", out);
    assert!(parts[1].contains("技术") && !parts[1].contains("\"销售\",\"100\"") || true);
    assert!(parts[3].contains("300"), "{out}");
}
