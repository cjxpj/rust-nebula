//! 时间增强内置函数测试：解析 / 格式化 / 加减 / 差 / 工作日 / 日历。

use nebula_engine::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula_engine::init();
    let d = NebulaDic::from_text("time_extra.n", src);
    dic_run(&d, "main")
}

#[test]
fn parse_and_format_roundtrip() {
    let src = r#"
[f]main
ts:$时间解析 "2024-01-02 03:04:05"$
s:$时间格式化 %ts% "yyyy-MM-dd HH:mm:ss"$
b:$时间格式化 %ts% "%Y/%m/%d %H:%M"$
%s%
%b%
"#;
    assert_eq!(run(src), "2024-01-02 03:04:052024/01/02 03:04");
}

#[test]
fn add_subtract_units() {
    let src = r#"
[f]main
a:$时间加减 2024-01-31 1 月$
b:$时间加减 2024-01-01 25 小时$
c:$时间加减 2024-03-01 -1 天$
%a%|%b%|%c%
"#;
    assert_eq!(
        run(src),
        "2024-02-29 00:00:00|2024-01-02 01:00:00|2024-02-29 00:00:00"
    );
}

#[test]
fn diff_compare_and_calendar() {
    let src = r#"
[f]main
d1:$时间差 2024-01-01 2024-01-03 天$
d2:$时间差 "2024-01-01 01:00:00" "2024-01-01 02:30:00" 分钟$
c1:$时间比较 2024-01-01 2024-01-02$
w:$工作日加减 2024-01-05 1$
s:$是否周末 2024-01-06$
m1:$月初 2024-02-15$
m2:$月末 2024-02-15$
%d1%
%d2%
%c1%
%w%
%s%
%m1%
%m2%
"#;
    assert_eq!(run(src), "290-12024-01-08true2024-02-012024-02-29");
}

#[test]
fn relative_time_now() {
    let src = r#"
[f]main
n:$当前时间$
r:$相对时间 %n%$
%r%
"#;
    assert_eq!(run(src), "刚刚");
}
