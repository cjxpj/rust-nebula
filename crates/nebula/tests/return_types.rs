use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn int_text_bool_and_json_returns_pass() {
    let src = "
[f]main
a:$加一 41$
b:$问候$
c:$真值$
d:$数字表$
%a%/%b%/%c%/%d%

[函数]加一 甲:整数 => 整数
[%甲%+1]

[函数]问候 => 文本
你好

[函数]真值 => 布尔
true

[函数]数字表 => [整数]
[1,2,3]
";
    let out = run_src(src);
    assert_eq!(out, "42/你好/true/[1,2,3]", "合法返回值应通过: {out:?}");
}

#[test]
fn invalid_return_is_type_error_catchable_by_try() {
    let src = "\n[f]main\ntry=错:\n    $坏值$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]坏值 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "应抛类型错误: {out:?}");
    assert!(out.contains("函数「坏值」"), "错误应含函数名: {out:?}");
    assert!(out.contains("期望 整数"), "错误应含期望类型: {out:?}");
    assert!(out.contains("实际值「坏」"), "错误应含实际值: {out:?}");
}

#[test]
fn inline_record_return_is_rejected() {
    let src = "
[公开函数]取用户 编号:整数 => {名: 文本, 年龄: 整数}
{\"名\":\"张三\",\"年龄\":18}
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("返回类型")),
        "内联结构返回应被拒绝: {warns:?}"
    );
    assert!(
        warns.iter().any(|w| w.text.contains("=> JSON")),
        "错误信息应提示 => JSON / 结构体名: {warns:?}"
    );
}

#[test]
fn function_value_call_is_checked() {
    let src = "\n[f]main\nf:$引用 坏值$\ntry=错:\n    $%f%$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]坏值 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "函数值调用应校验返回类型: {out:?}");
    assert!(out.contains("函数「f」"), "错误应含被调值名: {out:?}");
}

#[test]
fn class_method_return_is_checked() {
    let src = "\n[f]main\nu:new $用户 张三$\n好=$u.读$\ntry=错:\n    $u.坏方法$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[成员:用户]名\n无名\n\n[函数:用户]new 参数1\n.名:%参数1%\n\n[函数:用户]读 => 文本\n%自己.名%\n\n[函数:用户]坏方法 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("好=张三"), "合法方法返回应通过: {out:?}");
    assert!(out.contains("类型=类型"), "方法返回不符应为类型错误: {out:?}");
    assert!(out.contains("函数「坏方法」"), "错误应含方法名: {out:?}");
}

/// 多值返回：函数返回 JSON 数组，调用处 `a,b:$函数$` 按序解构。
#[test]
fn multi_value_return_destructures() {
    let src = "
[f]main
首,数值:$拆分 abc$
首=%首% 数值=%数值%

[函数]拆分 文本:文本 => [整数]
[7,2]
";
    let out = run_src(src);
    assert_eq!(out, "首=7 数值=2", "多值返回应按序解构: {out:?}");
}

/// 返回类型不符时不写入任何解构变量。
#[test]
fn invalid_return_does_not_write_multi_values() {
    let src = "\n[f]main\n首:初始\n值:初始\ntry=错:\n    首,值:$拆分坏 abc$\n结束\n类型=%错.类型%\n首=[%首%] 值=[%值%]\n\n[函数]拆分坏 文本:文本 => [整数]\n[\"坏\"]\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "应抛类型错误: {out:?}");
    assert!(
        out.contains("首=[初始]") && out.contains("值=[初始]"),
        "返回类型不符时不应写解构变量: {out:?}"
    );
}

/// `[函数]a` 不写 `=>` 也能多值解构：返回类型标注是可选的。
#[test]
fn multi_value_return_without_annotation() {
    let src = "
[f]main
x,y:$a$
%x%|%y%

[函数]a
[1,2]
";
    let out = run_src(src);
    assert_eq!(out, "1|2", "不写 => 也应支持多值解构: {out:?}");
}

/// `=> 文本, 整数`：返回类型用逗号声明多值，按 JSON 数组逐项校验。
#[test]
fn multi_return_type_annotation_is_checked() {
    let src = "\n[f]main\n首,数值:$拆分 abc$\n首=%首% 数值=%数值%\ntry=错:\n    $拆分坏 abc$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]拆分 文本:文本 => 文本, 整数\n[\"首\",2]\n\n[函数]拆分坏 文本:文本 => 文本, 整数\n[\"首\",\"坏\"]\n";
    let out = run_src(src);
    assert!(out.contains("首=首 数值=2"), "多值返回应通过类型校验: {out:?}");
    assert!(out.contains("类型=类型"), "第 2 项类型不符应报类型错误: {out:?}");
    assert!(out.contains("[1]"), "错误应带出错项下标: {out:?}");
}

/// 多值返回标错类型数时必须先声明结构体（与单值规则一致）。
#[test]
fn multi_return_struct_type_requires_prior_declaration() {
    let src = "
[函数]取用户 => 用户, 整数
[{\"名\":\"李四\",\"年龄\":20},2]

[JSON]用户
名=张三
年龄:=18
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("必须先声明")),
        "多值里的结构体也应先声明: {warns:?}"
    );
}

/// 多值解构要求返回 JSON 数组，否则抛出可 try 捕获的类型错误。
#[test]
fn multi_value_return_requires_json_array() {
    let src = "\n[f]main\ntry=错:\n    a,b:$单值$\n结束\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]单值\n你好\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "非数组返回应为类型错误: {out:?}");
    assert!(out.contains("JSON 数组"), "错误应提示需要 JSON 数组: {out:?}");
}

/// 返回值少于变量个数时，缺项写空文本。
#[test]
fn multi_value_return_pads_missing() {
    let src = "
[f]main
a,b,c:$两值$
%a%|%b%|%c%

[函数]两值
[1,2]
";
    let out = run_src(src);
    assert_eq!(out, "1|2|", "缺项应写空文本: {out:?}");
}

/// 旧语法 `[函数]名->传出` 已移除，编译期报 NEB0032。
#[test]
fn out_param_syntax_is_rejected() {
    let src = "
[函数]拆分->首 文本:文本 => 整数
2
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0032" && w.text.contains("->")),
        "旧传出变量语法应报错: {warns:?}"
    );
}

#[test]
fn empty_text_passes_text_but_fails_int() {
    let src = "\n[f]main\na:$空文本$\n空=[%a%]\ntry=错:\n    $空整数$\n结束\n类型=%错.类型%\n\n[函数]空文本 名:文本? => 文本\n%名%\n\n[函数]空整数 名:文本? => 整数\n%名%\n";
    let out = run_src(src);
    assert!(out.contains("空=[]"), "空文本应通过文本类型: {out:?}");
    assert!(out.contains("类型=类型"), "空文本不应通过整数类型: {out:?}");
}

#[test]
fn short_public_function_annotation_is_checked() {
    let src = "\n[f]main\n$小写$\ntry=错:\n    $坏小写$\n结束\n信息=%错.信息%\n\n[g]小写 => 整数\n5\n\n[g]坏小写 => 整数\n坏\n";
    let out = run_src(src);
    assert!(out.contains("5"), "短写 [g] 公开函数应可用: {out:?}");
    assert!(out.contains("返回值不符"), "短写函数也应校验返回: {out:?}");
}

#[test]
fn unknown_return_type_reports_neb0052() {
    let src = "
[函数]加 甲:整数 => 未知
%甲%
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("返回类型标注")),
        "warnings were {warns:?}"
    );
}

#[test]
fn missing_return_type_reports_neb0056() {
    let src = "
[函数]加 =>
%甲%
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns.iter().any(|w| w.code == "NEB0056"),
        "warnings were {warns:?}"
    );
}

#[test]
fn unannotated_return_behavior_unchanged() {
    let src = "
[f]main
a:$随便$
%a%

[函数]随便
42
";
    let out = run_src(src);
    assert!(out.contains("42"), "无标注不应校验: {out:?}");
}
/// [JSON]名称 用 JSON 框定义结构体常量；字段带默认值，用 %名称.字段% 读取。
#[test]
fn json_struct_definition_is_readable() {
    let src = "
[JSON]用户
名=张三
年龄:=18

[f]main
名=%用户.名%
年龄=%用户.年龄%
%用户%
";
    let out = run_src(src);
    assert!(out.contains("名=张三"), "结构体字段应可读: {out:?}");
    assert!(out.contains("年龄=18"), "结构体字段应可读: {out:?}");
    assert!(
        out.contains("{\"名\":\"张三\",\"年龄\":18}"),
        "整行输出应为 JSON 文本: {out:?}"
    );
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0015"),
        "结构体名不应被当成未声明变量: {warns:?}"
    );
}

/// 结构体定义正文不能为空。
#[test]
fn json_struct_definition_rejects_empty_body() {
    let empty = "
[JSON]空

[f]main
x
";
    let warns = nebula::runner::check_dic("t.n", empty).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("正文不能为空")),
        "warnings were {warns:?}"
    );
}

/// `[JSON]` 不再支持参数：带参数的声明报错，改用 `@结构体` 复制后逐字段赋值。
#[test]
fn json_struct_with_params_is_rejected() {
    let src = "
[JSON]用户 名=默认 年龄=0
姓名=%名%
年龄:=%年龄%
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.text.contains("不再支持参数")),
        "带参数的 JSON 结构体应报错: {warns:?}"
    );
}

/// 结构体正文写成原样 JSON 框（`{` … `}`）已移除，报 NEB0000。
#[test]
fn json_struct_raw_object_body_is_rejected() {
    let src = "
[JSON]用户
{
    \"名\": \"%名%\",
    \"年龄\": %年龄%
}
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("已移除")),
        "原样 JSON 框正文应被拒绝: {warns:?}"
    );
}

/// 复制结构体后逐字段赋值构建；常量结构体用 `%名称%` 读取。
#[test]
fn json_struct_copy_and_assign_builds_value() {
    let src = "
[JSON]用户
名:=?
年龄:=0

[JSON]常量
值:=1

[f]main
a:@用户
a.名:默认
b:@用户
b.名:张三
b.年龄:20
c:%常量%
%a%|%b%|%c%
";
    let out = run_src(src);
    assert!(out.contains("{\"年龄\":0,\"名\":\"默认\"}"), "{out:?}");
    assert!(out.contains("{\"年龄\":20,\"名\":\"张三\"}"), "{out:?}");
    assert!(out.contains("{\"值\":1}"), "{out:?}");
}

/// 无参数结构体正文写成原样 JSON 数组（`[` … `]`）也已移除，报 NEB0000。
#[test]
fn json_struct_const_raw_array_body_is_rejected() {
    let src = "
[JSON]列表
[
    {\"a\": 1},
    {\"a\": 2}
]
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("已移除")),
        "原样 JSON 数组正文应被拒绝: {warns:?}"
    );
}

/// 用户给出的写法：`[JSON]a` + 键值行定义结构体。
#[test]
fn json_struct_definition_key_lines() {
    let src = "
[JSON]a
a=b
c:=a

[f]main
a=%a.a% c=%a.c%
";
    let out = run_src(src);
    assert!(out.contains("a=b c=a"), "键值行写法应可用: {out:?}");
}

/// `=> JSON`：返回值必须是合法 JSON。
#[test]
fn json_return_type_requires_valid_json() {
    let src = "\n[f]main\na:$对象$\nb:$列表$\n对象=%a%\n列表=%b%\ntry=错:\n    $文本$\n结束\n类型=%错.类型%\n\n[函数]对象 => JSON\n{\"a\":1}\n\n[函数]列表 => JSON\n[1,2,3]\n\n[函数]文本 => JSON\n你好\n";
    let out = run_src(src);
    assert!(out.contains("对象={\"a\":1}"), "对象应通过 JSON 返回类型: {out:?}");
    assert!(out.contains("列表=[1,2,3]"), "数组应通过 JSON 返回类型: {out:?}");
    assert!(out.contains("类型=类型"), "非 JSON 文本应报类型错误: {out:?}");
}

/// `=> 结构体名`：按 `[JSON]名称` 的字段默认值推断类型并校验返回。
#[test]
fn named_struct_return_type_is_checked() {
    let src = "\n[JSON]用户\n名=张三\n年龄:=18\n\n[f]main\nu:$取用户$\n名=%u.名%\ntry=错:\n    $坏用户$\n结束\n类型=%错.类型%\n\n[函数]取用户 => 用户\n{\"名\":\"李四\",\"年龄\":20}\n\n[函数]坏用户 => 用户\n{\"名\":\"李四\"}\n";
    let out = run_src(src);
    assert!(out.contains("名=李四"), "结构体返回应通过校验: {out:?}");
    assert!(out.contains("类型=类型"), "缺字段应报类型错误: {out:?}");
}

/// `键:=@结构体` / `键:=@[]结构体` 声明字段类型：返回校验按嵌套结构体 / 结构体数组逐项检查。
#[test]
fn struct_type_decl_checks_nested_fields() {
    let src = "
[JSON]地址
城市=北京

[JSON]用户
名=张三
地址:=@地址
列表:=@[]地址

[f]main
u:$取用户$
城市=%u.地址.城市%
try=错:
    $坏地址$
结束
类型=%错.类型%

[函数]取用户 => 用户
{\"名\":\"李四\",\"地址\":{\"城市\":\"上海\"},\"列表\":[{\"城市\":\"北京\"}]}

[函数]坏地址 => 用户
{\"名\":\"李四\",\"地址\":{\"城市\":1},\"列表\":[]}
";
    let out = run_src(src);
    assert!(out.contains("城市=上海"), "嵌套结构体应通过校验: {out:?}");
    assert!(out.contains("类型=类型"), "嵌套字段类型不符应报错: {out:?}");
}

/// 结构体必须先声明：使用在 `[JSON]` 定义之前的返回类型报 NEB0052。
#[test]
fn struct_return_type_requires_prior_declaration() {
    let src = "
[函数]取用户 => 用户
{\"名\":\"李四\",\"年龄\":20}

[JSON]用户
名=张三
年龄:=18
";
    let warns = nebula::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("必须先声明")),
        "后声明的结构体应报错: {warns:?}"
    );
}
