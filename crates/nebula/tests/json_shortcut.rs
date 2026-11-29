//! NEB0093：`$JSON设置` / `$JSON设置值` 的键是固定名时提示改用点路径赋值。

use nebula::runner::check_dic;

fn codes(src: &str) -> Vec<String> {
    check_dic("t.n", src)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.code == "NEB0093")
        .map(|w| w.text)
        .collect()
}

/// 对象键固定：`$JSON设置值 %体% 键 值$` 提示 `体.键::值`。
#[test]
fn json_set_with_fixed_key_is_warned() {
    let msgs = codes(
        "
[f]m
体:{}
体:$JSON设置值 %体% Group Group$
",
    );
    assert_eq!(msgs.len(), 1, "应报一条: {msgs:?}");
    assert!(msgs[0].contains("体.Group::Group"), "建议应带点路径: {msgs:?}");
}

/// 数组元素加键：`$JSON设置值 %体% 0 键 值$` 提示 `体.0.键::值`。
#[test]
fn json_set_array_element_with_fixed_key_is_warned() {
    let msgs = codes(
        "
[f]m
体:[]
体:$JSON设置值 %体% 0 GroupId %a%$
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
体:$JSON设置值 %体% %键% x$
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
体:$JSON设置值 {} cmd SendOicqMsg$
体:$JSON设置值 [] 0 Account %账%$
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
体:$JSON设置值 %体% cmd \"发送消息\"$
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
体:$JSON设置值 %体% cmd Send$
";
    let ws = check_dic("t.n", src).unwrap_or_default();
    let w = ws
        .iter()
        .find(|w| w.code == "NEB0093")
        .expect("应报一条 NEB0093");
    assert_eq!(w.line, 7, "行号应指回原始源码: {w:?}");
}
