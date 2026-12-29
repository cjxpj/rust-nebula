//! NEB0093：`$JSON设置` / `$JSON设置文本` 的键是固定名时提示改用点路径赋值。
//! NEB0103：`$JSON解析` 的结果只读取一次时提示把读取处改成 `%源.键%`。

use nebula::runtime::dict::runner::check_dic;

fn codes(src: &str) -> Vec<String> {
    check_dic("t.n", src)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.code == "NEB0093")
        .map(|w| w.text)
        .collect()
}

fn read_codes(src: &str) -> Vec<String> {
    check_dic("t.n", src)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.code == "NEB0103")
        .map(|w| w.text)
        .collect()
}

/// 对象键固定：`$JSON设置文本 %体% 键 值$` 提示 `体.键::值`。
#[test]
fn json_set_with_fixed_key_is_warned() {
    let msgs = codes(
        "
[f]m
体:{}
体:$JSON设置文本 %体% Group Group$
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("体.Group::Group"), "建议应带点路径: {msgs:?}");
}

/// 数组元素加键：`$JSON设置文本 %体% 0 键 值$` 提示 `体.0.键::值`。
#[test]
fn json_set_array_element_with_fixed_key_is_warned() {
    let msgs = codes(
        "
[f]m
体:[]
体:$JSON设置文本 %体% 0 GroupId %a%$
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("体.0.GroupId::"), "建议应带下标: {msgs:?}");
}

/// `$JSON设置`（不带字）对应单冒号。
#[test]
fn json_set_typed_uses_single_colon() {
    let msgs = codes(
        "
[f]m
体:{}
体:$JSON设置 %体% open true$
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("体.open:true"), "应建议单冒号: {msgs:?}");
}

/// 键来自变量时不提示（改写成点路径会把动态键变成字面量）。
#[test]
fn dynamic_key_is_not_warned() {
    let msgs = codes(
        "
[f]m
体:{}
键:Group
体:$JSON设置文本 %体% %键% x$
",
    );
    assert!(msgs.is_empty(), "动态键不应报: {msgs:?}");
}

/// 首个实参不是同名变量时不提示（如 `{}` / `[]` 初始值写法）。
#[test]
fn initializer_head_is_not_warned() {
    let msgs = codes(
        "
[f]m
体:$JSON设置文本 {} cmd SendOicqMsg$
体:$JSON设置文本 [] 0 Account %账%$
",
    );
    assert!(msgs.is_empty(), "初始化写法不应报: {msgs:?}");
}

/// 值带双引号时建议里去掉引号：`::` 是原样文本，留着引号会多出一对引号。
#[test]
fn quoted_value_suggestion_drops_quotes() {
    let msgs = codes(
        "
[f]m
体:{}
体:$JSON设置文本 %体% cmd \"发送消息\"$
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(
        msgs[0].contains("体.cmd::发送消息"),
        "建议不应带引号: {msgs:?}"
    );
}

/// 结构块折叠行后，提示行号要指回原始源码行。
#[test]
fn line_number_points_at_source_line_across_struct_block() {
    let src = "
[f]m
体:@{
    a:1
    b:2
}
体:$JSON设置文本 %体% cmd Send$
";
    let ws = check_dic("t.n", src).unwrap_or_default();
    let w = ws
        .iter()
        .find(|w| w.code == "NEB0093")
        .expect("应报一条 NEB0093");
    assert_eq!(w.line, 7, "行号应指回原始源码: {w:?}");
}

/// 结果只读取一次：提示把读取处改成 `%源.键%`。
#[test]
fn json_read_used_once_is_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
用:%路%
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("%体.path%"), "建议应带点路径: {msgs:?}");
}

/// 多层固定键同样提示。
#[test]
fn json_read_multi_level_key_is_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
值:$JSON解析 %体% a b$
用:%值%
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("%体.a.b%"), "建议应带完整路径: {msgs:?}");
}

/// 结果被读取多次：内联会重复取值，不提示。
#[test]
fn json_read_used_many_times_is_not_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
甲:%路%
乙:%路%
",
    );
    assert!(msgs.is_empty(), "多次读取不应报: {msgs:?}");
}

/// 动态键 / 非标识符键不提示（内联后键名会被当成字面量或拆错路径）。
#[test]
fn json_read_dynamic_or_unsafe_key_is_not_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
键:path
路:$JSON解析 %体% %键%$
用:%路%
",
    );
    assert!(msgs.is_empty(), "动态键不应报: {msgs:?}");
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% a-b$
用:%路%
",
    );
    assert!(msgs.is_empty(), "非标识符键不应报: {msgs:?}");
}

/// 结果变量之后还有复合赋值 / 字段写入时不提示。
#[test]
fn json_read_with_later_writes_is_not_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
路+:x
用:%路%
",
    );
    assert!(msgs.is_empty(), "复合赋值不应报: {msgs:?}");
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
路.x:1
用:%路%
",
    );
    assert!(msgs.is_empty(), "字段写入不应报: {msgs:?}");
}

/// 源变量在读取前被重新赋值：内联会取到新值，不提示。
#[test]
fn json_read_after_source_reassign_is_not_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
体:{}
用:%路%
",
    );
    assert!(msgs.is_empty(), "源变量改写后不应报: {msgs:?}");
}

/// 下一行直接输出时交给 NEB0092，不重复提示。
#[test]
fn json_read_before_plain_output_defers_to_neb0092() {
    let ws = check_dic(
        "t.n",
        "
[f]m
体:{}
路:$JSON解析 %体% path$
%路%
",
    )
    .unwrap_or_default();
    assert!(
        ws.iter().all(|w| w.code != "NEB0103"),
        "相邻输出应交给 NEB0092: {ws:?}"
    );
}

/// 赋值在循环外、读取在循环内：缩进不同，会变成多次执行，不提示。
#[test]
fn json_read_inside_loop_after_outer_assign_is_not_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
循环:i=2
    用:%路%
结尾
",
    );
    assert!(msgs.is_empty(), "跨缩进的循环读取不应报: {msgs:?}");
}

/// 条件里的读取也算读取：`如果:%x%==` + 之后再用一次，共两次，不提示。
#[test]
fn json_read_in_condition_counts_as_read() {
    let msgs = read_codes(
        "
[f]m
体:{}
时:$JSON解析 %体% timeout$
如果:%时%==
    时:0
如果尾
用:%时%
",
    );
    assert!(msgs.is_empty(), "条件读取应计入次数: {msgs:?}");
}

/// 赋值与读取在同一层（同一次运行）时照常提示。
#[test]
fn json_read_same_indent_inside_loop_is_warned() {
    let msgs = read_codes(
        "
[f]m
体:{}
循环:i=2
    路:$JSON解析 %体% path$
    用:%路%
结尾
",
    );
    assert_eq!(msgs.len(), 1, "同层循环内应报一条: {msgs:?}");
}

/// 相邻多行解析同一个源变量视为成批解构，整组不提示。
#[test]
fn adjacent_json_reads_from_same_source_are_grouped() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
触:$JSON解析 %体% trigger$
时:$JSON解析 %体% timeout$
用:%路%-%触%-%时%
",
    );
    assert!(msgs.is_empty(), "成批解构不应逐行提示: {msgs:?}");
}

/// 中间夹了别的代码行就不再算同一组，单次读取照常提示。
#[test]
fn separated_json_reads_are_not_grouped() {
    let msgs = read_codes(
        "
[f]m
体:{}
路:$JSON解析 %体% path$
甲:中间
触:$JSON解析 %体% trigger$
用:%触%
",
    );
    assert_eq!(msgs.len(), 1, "只应提示未成组的单次读取: {msgs:?}");
    assert!(msgs[0].contains("%触%"), "应提示 `触`: {msgs:?}");
}

/// 相邻但源变量不同，不属于同一组，仍按单次读取提示。
#[test]
fn adjacent_json_reads_from_different_sources_are_not_grouped() {
    let msgs = read_codes(
        "
[f]m
甲:{}
乙:{}
路:$JSON解析 %甲% path$
触:$JSON解析 %乙% trigger$
用:%路%-%触%
",
    );
    assert_eq!(msgs.len(), 2, "不同源应各自提示: {msgs:?}");
}

fn exists_in_codes(src: &str) -> Vec<String> {
    check_dic("t.n", src)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.code == "NEB0126")
        .map(|w| w.text)
        .collect()
}

/// 条件里直接判断顶层键：`如果:$JSON存在 %体% open$` 提示 `如果:open in %体%`。
#[test]
fn json_exists_in_condition_is_warned() {
    let msgs = exists_in_codes(
        "
[f]m
体:{\"open\":true}
如果:$JSON存在 %体% open$
    用
如果尾
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("如果:open in %体%"), "应建议 in: {msgs:?}");
}

/// 取反写法：`==false` 提示 `!(键 in 对象)`。
#[test]
fn json_exists_negated_condition_is_warned() {
    let msgs = exists_in_codes(
        "
[f]m
体:{\"open\":true}
如果:$JSON存在 %体% open$==false
    用
如果尾
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("如果:!(open in %体%)"), "应建议取反 in: {msgs:?}");
}

/// 中间变量写法：`有:$JSON存在 %体% open$` + `如果:%有%==true` 提示合并成 `如果:open in %体%`。
#[test]
fn json_exists_via_variable_is_warned() {
    let msgs = exists_in_codes(
        "
[f]m
体:{\"open\":true}
有:$JSON存在 %体% open$
如果:%有%==true
    用
如果尾
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("如果:open in %体%"), "应建议 in: {msgs:?}");
}

/// 已经是 `in` 写法、路径键、动态键或变量后面还会复用时都不提示。
#[test]
fn json_exists_in_skips_other_forms() {
    for src in [
        "
[f]m
体:{\"open\":true}
如果:open in %体%
    用
如果尾
",
        "
[f]m
体:{}
如果:$JSON存在 %体% a.b$
    用
如果尾
",
        "
[f]m
体:{}
键:open
如果:$JSON存在 %体% %键%$
    用
如果尾
",
        "
[f]m
体:{}
有:$JSON存在 %体% open$
如果:%有%==true
    用
如果尾
%有%
",
    ] {
        let msgs = exists_in_codes(src);
        assert!(msgs.is_empty(), "不应提示: {msgs:?} / {src}");
    }
}
