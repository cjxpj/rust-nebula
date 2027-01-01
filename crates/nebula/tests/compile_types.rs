use nebula::runtime::dict::runner::{check_dic, check_dic_strict};

fn warnings(src: &str) -> Vec<nebula::runtime::core::model::BuildWarning> {
    nebula::init();
    check_dic("t.n", src).expect("词库应能编译")
}

fn has(warns: &[nebula::runtime::core::model::BuildWarning], code: &str, text: &str) -> bool {
    warns
        .iter()
        .any(|w| w.code == code && w.text.contains(text))
}

#[test]
fn typed_decl_literal_mismatch_is_warned() {
    let warns = warnings("\n[f]main\nlet 数量=数值:很多\n");
    assert!(
        has(&warns, "NEB0051", "变量「数量」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn call_literal_arg_mismatch_is_warned() {
    let warns =
        warnings("\n[f]main\n$加 2 你好$\n\n[函数]加 甲=数值 乙=数值 => 数值\n[%甲%+%乙%]\n");
    assert!(has(&warns, "NEB0051", "参数「乙」"), "warnings: {warns:?}");
}

#[test]
fn missing_typed_arg_is_warned() {
    let warns = warnings("\n[f]main\n$加 1$\n\n[函数]加 甲=数值 乙=数值 => 数值\n[%甲%+%乙%]\n");
    assert!(
        has(&warns, "NEB0051", "缺少参数「乙」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn return_literal_mismatch_is_warned() {
    let warns = warnings("\n[函数]坏值 => 数值\n坏\n");
    assert!(
        has(&warns, "NEB0051", "返回类型不符"),
        "warnings: {warns:?}"
    );
}

#[test]
fn extra_record_field_is_warned() {
    let warns = warnings(
        "\n[f]main\n$显示 {\"名\":\"甲\",\"年龄\":2}$\n\n[函数]显示 用户={名:文本}\n%用户.名%\n",
    );
    assert!(
        has(&warns, "NEB0054", "多余字段「年龄」"),
        "warnings: {warns:?}"
    );
}

#[test]
fn constructor_typed_arg_mismatch_is_warned() {
    let warns = warnings(
        "\n[f]main\n_:new $用户 很多$\n\n[函数:用户]new 年龄=数值\n用户.名:%年龄%\n",
    );
    assert!(has(&warns, "NEB0051", "new 用户"), "warnings: {warns:?}");
}

#[test]
fn typed_call_return_incompatible_is_warned() {
    let warns = warnings("\n[f]main\nlet 列表=@[文本]:$取$\n\n[函数]取 => 数值\n7\n");
    assert!(has(&warns, "NEB0051", "返回 数值"), "warnings: {warns:?}");
}

#[test]
fn valid_typed_code_has_no_type_warnings() {
    let warns = warnings(
        "\n[f]main\nlet 数量=数值:42\n$加 1 2$\n$显示 {\"名\":\"甲\"}$\n\n[函数]加 甲=数值 乙=数值 => 数值\n[%甲%+%乙%]\n\n[函数]显示 用户={名:文本}\n%用户.名%\n",
    );
    assert!(
        !warns
            .iter()
            .any(|w| matches!(w.code.as_str(), "NEB0051" | "NEB0053" | "NEB0054")),
        "合法代码不应有类型告警: {warns:?}"
    );
}

#[test]
fn strict_check_promotes_type_warnings() {
    nebula::init();
    let src = "\n[f]main\nlet 数量=数值:很多\n";
    let normal = check_dic("t.n", src).expect("compile");
    assert!(
        normal
            .iter()
            .any(|w| w.code == "NEB0051" && w.level == "warning"),
        "普通检测应为 warning: {normal:?}"
    );
    let strict = check_dic_strict("t.n", src).expect("compile");
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0051" && w.level == "error"),
        "严格检测应提升为 error: {strict:?}"
    );
}

/// 内置函数 `=> 返回类型` 参与静态推断：推断类型用于变量写入与参数传递校验。
#[test]
fn builtin_return_types_participate_in_inference() {
    // `字符切片` 声明 `=> JSON`：传给文本形参应告警。
    let json_param = warnings(
        "\n[函数]收 值=文本\n%值%\n\n[函数]主\n列:$字符切片 你好$\n$收 %列%$\n",
    );
    assert!(
        has(&json_param, "NEB0051", "参数「值」") && has(&json_param, "NEB0051", "变量「列」"),
        "内置返回 JSON 传给文本参数应告警: {json_param:?}"
    );
    // `文本长度` 声明 `=> 数值`：推断为数值后再写文本字面量应告警。
    let number_write = warnings("\n[函数]主\nn:$文本长度 你好$\nn:纯文本\n");
    assert!(
        has(&number_write, "NEB0051", "变量「n」"),
        "数值推断后写入文本应告警: {number_write:?}"
    );
}

/// 函数头 `<T>` 声明的类型变量可用于参数 / 返回值，不报未知类型。
#[test]
fn generic_type_params_are_accepted() {
    let warns = warnings(
        "\n[f]main\n$换 1 2$\n$对 1 你好$\n\n[函数]换<T> 甲=T 乙=T => T\n%乙%\n\n[函数]对<T, U> 甲=T 乙=U => T\n%甲%\n",
    );
    assert!(
        !has(&warns, "NEB0052", "未知类型"),
        "泛型类型变量应被识别: {warns:?}"
    );
    assert!(
        !has(&warns, "NEB0051", "参数"),
        "同类型字面量实参不应告警: {warns:?}"
    );
}

/// 泛型列表参数 `@[T]` 在编译期可用。
#[test]
fn generic_list_param_compiles() {
    let warns = warnings(
        "\n[函数]取首<T> 值=@[T] => T\n%值%\n\n[f]main\n$取首 [\"a\",\"b\"]$\n",
    );
    assert!(
        !has(&warns, "NEB0052", "未知类型"),
        "列表里的类型变量应被识别: {warns:?}"
    );
}

/// 结构体实例写不存在的字段：预编译报 NEB0054 并指出字段名。
#[test]
fn struct_unknown_field_write_is_warned() {
    let warns = warnings(
        "\n[JSON]用户\n名=文本:张三\n年龄:18\n\n[f]main\nu:@用户\nu.不存在:1\n",
    );
    assert!(
        has(&warns, "NEB0054", "没有字段「不存在」"),
        "warnings: {warns:?}"
    );
}

/// 结构体字段写入类型不符：预编译报 NEB0051 并指出字段名。
#[test]
fn struct_field_write_type_mismatch_is_warned() {
    let warns = warnings(
        "\n[JSON]用户\n名=文本:张三\n年龄:18\n\n[f]main\nu:@用户\nu.年龄:十八\n",
    );
    assert!(
        has(&warns, "NEB0051", "字段「年龄」类型不符"),
        "warnings: {warns:?}"
    );
}

/// 结构体字段写入合法值：文本字段写数字 / `::` 写文本都不误报类型告警。
#[test]
fn struct_valid_field_writes_have_no_type_warnings() {
    let warns = warnings(
        "\n[JSON]用户\n名=文本:张三\n年龄:18\n\n[f]main\nu:@用户\nu.年龄:20\nu.名:123\nu.名::李四\n",
    );
    assert!(
        !warns
            .iter()
            .any(|w| matches!(w.code.as_str(), "NEB0051" | "NEB0053" | "NEB0054")
                && (w.text.contains("字段") || w.text.contains("结构体"))),
        "合法字段写入不应有类型告警: {warns:?}"
    );
}

/// 嵌套结构体字段：深层未知键同样在预编译报错。
#[test]
fn struct_nested_unknown_field_write_is_warned() {
    let warns = warnings(
        "\n[JSON]地址\n城市=文本:北京\n\n[JSON]用户\n名=文本:张三\n地址:@地址\n\n[f]main\nu:$创建JSON 用户 {\"名\":\"李四\",\"地址\":{\"城市\":\"上海\"}}$\nu.地址.不存在::1\n",
    );
    assert!(
        has(&warns, "NEB0054", "没有字段「不存在」"),
        "warnings: {warns:?}"
    );
}

/// 结构体字段追加：未知键、非数组字段、元素类型不符分别报错。
#[test]
fn struct_append_field_checks_are_warned() {
    let warns = warnings(
        "\n[JSON]用户\n名=文本:张三\n年龄:18\n标签=@[数值]:[]\n\n[f]main\nu:@用户\nu.不存在+:1\nu.年龄+:1\nu.标签+:abc\n",
    );
    assert!(
        has(&warns, "NEB0054", "没有字段「不存在」"),
        "warnings: {warns:?}"
    );
    assert!(
        has(&warns, "NEB0051", "字段「年龄」不是数组"),
        "warnings: {warns:?}"
    );
    assert!(
        has(&warns, "NEB0051", "字段「标签」类型不符"),
        "warnings: {warns:?}"
    );
}

/// `$JSON设置` / `$JSON删` 操作结构体：未知键、类型不符、删除字段同样在预编译报错。
#[test]
fn struct_json_builtin_checks_are_warned() {
    let warns = warnings(
        "\n[JSON]用户\n名=文本:张三\n年龄:18\n\n[f]main\nu:@用户\n$JSON设置 %u% 不存在 1$\n$JSON设置 %u% 年龄 不是数值$\n$JSON删 %u% 名$\n",
    );
    assert!(
        has(&warns, "NEB0054", "没有字段「不存在」"),
        "warnings: {warns:?}"
    );
    assert!(
        has(&warns, "NEB0051", "字段「年龄」类型不符"),
        "warnings: {warns:?}"
    );
    assert!(
        has(&warns, "NEB0051", "字段「名」不能删除"),
        "warnings: {warns:?}"
    );
}

/// 字段写入 `@结构体` 副本（运行期按结构复制）：不做静态值类型误报。
#[test]
fn struct_field_write_struct_ref_has_no_type_warning() {
    let warns = warnings(
        "\n[JSON]地址\n城市=文本:北京\n\n[JSON]用户\n名=文本:张三\n地址:@地址\n\n[f]main\nu:@用户\nu.地址:@地址\n",
    );
    assert!(
        !has(&warns, "NEB0051", "字段「地址」类型不符"),
        "结构体副本写入不应误报: {warns:?}"
    );
}

/// 分支里可能赋成不同结构体类型：类型不确定时不误报字段错误。
#[test]
fn struct_ambiguous_branch_types_are_not_warned() {
    let warns = warnings(
        "\n[JSON]甲\na=文本:1\n\n[JSON]乙\nb=文本:2\n\n[f]main\n如果:1==1\n    u:@甲\n如果尾\n如果:2==2\n    u:@乙\n如果尾\nu.b:1\n",
    );
    assert!(
        !has(&warns, "NEB0054", "没有字段"),
        "类型不确定时不应误报: {warns:?}"
    );
}
