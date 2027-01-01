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

[函数]加一 甲=数值 => 数值
[%甲%+1]

[函数]问候 => 文本
你好

[函数]真值 => 布尔
true

[函数]数字表 => @[数值]
[1,2,3]
";
    let out = run_src(src);
    assert_eq!(out, "42/你好/true/[1,2,3]", "合法返回值应通过: {out:?}");
}

#[test]
fn invalid_return_is_type_error_catchable_by_try() {
    let src = "\n[f]main\ntry=错:\n    $坏值$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]坏值 => 数值\n坏\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "应抛类型错误: {out:?}");
    assert!(out.contains("函数「坏值」"), "错误应含函数名: {out:?}");
    assert!(out.contains("期望 数值"), "错误应含期望类型: {out:?}");
    assert!(out.contains("实际值「坏」"), "错误应含实际值: {out:?}");
}

/// 裸内联结构 `{名:文本}` 与 `@{名:文本}` 同样可用于返回类型并按字段校验。
#[test]
fn inline_record_return_is_checked() {
    let src = "
[公开函数]取用户 编号=数值 => {名: 文本, 年龄:数值}
{\"名\":\"张三\",\"年龄\":18}

[f]main
$取用户 1$
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "内联结构返回不应再报未知类型: {warns:?}"
    );
    let out = run_src(src);
    assert!(
        out.contains("\"名\":\"张三\""),
        "内联结构返回应通过校验: {out:?}"
    );
}

#[test]
fn function_value_call_is_checked() {
    let src = "\n[f]main\nf:%函数@坏值%\ntry=错:\n    $f$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]坏值 => 数值\n坏\n";
    let out = run_src(src);
    assert!(
        out.contains("类型=类型"),
        "函数值调用应校验返回类型: {out:?}"
    );
    assert!(out.contains("函数「f」"), "错误应含被调值名: {out:?}");
}

#[test]
fn class_method_return_is_checked() {
    let src = "\n[f]main\nu:new $用户 张三$\n好=$u.读$\ntry=错:\n    $u.坏方法$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n\n[函数:用户]new 参数1\n用户.名:%参数1%\n\n[函数:用户]读 => 文本\n%用户.名%\n\n[函数:用户]坏方法 => 数值\n坏\n";
    let out = run_src(src);
    assert!(out.contains("好=张三"), "合法方法返回应通过: {out:?}");
    assert!(
        out.contains("类型=类型"),
        "方法返回不符应为类型错误: {out:?}"
    );
    assert!(out.contains("函数「坏方法」"), "错误应含方法名: {out:?}");
}

/// 多值返回：函数返回 JSON 数组，调用处 `a,b:$函数$` 按序解构。
#[test]
fn multi_value_return_destructures() {
    let src = "
[f]main
首,数值:$拆分 abc$
首=%首% 数值=%数值%

[函数]拆分 文本=文本 => @[数值]
[7,2]
";
    let out = run_src(src);
    assert_eq!(out, "首=7 数值=2", "多值返回应按序解构: {out:?}");
}

/// 返回类型不符时不写入任何解构变量。
#[test]
fn invalid_return_does_not_write_multi_values() {
    let src = "\n[f]main\n首:初始\n值:初始\ntry=错:\n    首,值:$拆分坏 abc$\n结尾\n类型=%错.类型%\n首=[%首%] 值=[%值%]\n\n[函数]拆分坏 文本=文本 => @[数值]\n[\"坏\"]\n";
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

/// `=> 文本, 数值`：返回类型用逗号声明多值，按 JSON 数组逐项校验。
#[test]
fn multi_return_type_annotation_is_checked() {
    let src = "\n[f]main\n首,数值:$拆分 abc$\n首=%首% 数值=%数值%\ntry=错:\n    $拆分坏 abc$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]拆分 文本=文本 => 文本, 数值\n[\"首\",2]\n\n[函数]拆分坏 文本=文本 => 文本, 数值\n[\"首\",\"坏\"]\n";
    let out = run_src(src);
    assert!(
        out.contains("首=首 数值=2"),
        "多值返回应通过类型校验: {out:?}"
    );
    assert!(
        out.contains("类型=类型"),
        "第 2 项类型不符应报类型错误: {out:?}"
    );
    assert!(out.contains("[1]"), "错误应带出错项下标: {out:?}");
}

/// 多值返回标错类型数时必须先声明结构体（与单值规则一致）。
#[test]
fn multi_return_struct_type_requires_prior_declaration() {
    let src = "
[函数]取用户 => 用户, 数值
[{\"名\":\"李四\",\"年龄\":20},2]

[JSON]用户
名=文本:张三
年龄:18
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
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
    let src = "\n[f]main\ntry=错:\n    a,b:$单值$\n结尾\n类型=%错.类型%\n信息=%错.信息%\n\n[函数]单值\n你好\n";
    let out = run_src(src);
    assert!(out.contains("类型=类型"), "非数组返回应为类型错误: {out:?}");
    assert!(
        out.contains("JSON 数组"),
        "错误应提示需要 JSON 数组: {out:?}"
    );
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

#[test]
fn empty_text_passes_text_but_fails_int() {
    let src = "\n[f]main\na:$空文本$\n空=[%a%]\ntry=错:\n    $空整数$\n结尾\n类型=%错.类型%\n\n[函数]空文本 名=文本? => 文本\n%名%\n\n[函数]空整数 名=文本? => 数值\n%名%\n";
    let out = run_src(src);
    assert!(out.contains("空=[]"), "空文本应通过文本类型: {out:?}");
    assert!(out.contains("类型=类型"), "空文本不应通过整数类型: {out:?}");
}

#[test]
fn short_public_function_annotation_is_checked() {
    let src = "\n[f]main\n$小写$\ntry=错:\n    $坏小写$\n结尾\n信息=%错.信息%\n\n[g]小写 => 数值\n5\n\n[g]坏小写 => 数值\n坏\n";
    let out = run_src(src);
    assert!(out.contains("5"), "短写 [g] 公开函数应可用: {out:?}");
    assert!(out.contains("返回值不符"), "短写函数也应校验返回: {out:?}");
}

/// 匿名结构返回类型：`=> @{名:文本, 年龄:数值}` 按字段校验；可嵌套。
#[test]
fn anonymous_struct_return_type_is_checked() {
    let src = "\n[f]main\n$取$\ntry=错:\n    $取坏$\n结尾\n信息=%错.信息%\n\n[函数]取 => @{名:文本, 年龄:数值, 详情:@{城市:文本}}\n@{\n名:甲\n年龄:18\n详情:@{\n城市:北京\n}\n}\n\n[函数]取坏 => @{名:文本, 年龄:数值}\n@{\n名:甲\n年龄:文本值\n}\n";
    let out = run_src(src);
    assert!(
        out.contains("\"年龄\":18"),
        "合法匿名结构返回值应通过: {out:?}"
    );
    assert!(out.contains("字段「年龄」"), "字段类型不符应报错: {out:?}");
    assert!(out.contains("期望 数值"), "错误应带字段路径: {out:?}");
}

/// 多行匿名结构返回类型块 `=> @{ 键=类型 … }` 折叠成单行返回类型并校验。
#[test]
fn multiline_return_type_block_is_checked() {
    let src = "\n[f]main\n$取$\n\n[函数]取 => @{\n    名=文本\n    标签=@[文本]\n}\n{\"名\":\"甲\",\"标签\":[\"x\"]}\n";
    let out = run_src(src);
    assert!(
        out.contains("{\"名\":\"甲\""),
        "多行返回类型块应可用: {out:?}"
    );
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "多行返回类型块不应报未知类型: {warns:?}"
    );
}

/// 返回匿名结构类型的函数结果可用于编译期字段写入校验。
#[test]
fn anonymous_struct_return_field_writes_are_checked() {
    let src = "\n[函数]取 => @{名:文本}\n{\"名\":\"甲\"}\n\n[函数]主\nu:$取$\nu.不存在:1\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0054" && w.text.contains("没有字段「不存在」")),
        "匿名结构返回值字段写入应校验: {warns:?}"
    );
}

#[test]
fn unknown_return_type_reports_neb0052() {
    let src = "
[函数]加 甲=数值 => 未知
%甲%
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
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
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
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
/// [JSON]名称 用结构块定义结构体常量；字段带默认值，用 %名称.字段% 读取。
#[test]
fn json_struct_definition_is_readable() {
    let src = "
[JSON]用户
名=文本:张三
年龄:18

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
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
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
    let warns = nebula::runtime::dict::runner::check_dic("t.n", empty).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("正文不能为空")),
        "warnings were {warns:?}"
    );
}

/// 结构体正文写成原样 JSON 框（`{` … `}`）无法解析，报 NEB0000。
#[test]
fn json_struct_raw_object_body_is_rejected() {
    let src = "
[JSON]用户
{
    \"名\": \"%名%\",
    \"年龄\": %年龄%
}
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("无法解析的字段行")),
        "原样 JSON 框正文应被拒绝: {warns:?}"
    );
}

/// 复制结构体后逐字段赋值构建；常量结构体用 `%名称%` 读取。
#[test]
fn json_struct_copy_and_assign_builds_value() {
    let src = "
[JSON]用户
名?=
年龄:0

[JSON]常量
值:1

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

/// 无参数结构体正文写成原样 JSON 数组（`[` … `]`）无法解析，报 NEB0000。
#[test]
fn json_struct_const_raw_array_body_is_rejected() {
    let src = "
[JSON]列表
[
    {\"a\": 1},
    {\"a\": 2}
]
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0000" && w.text.contains("无法解析的字段行")),
        "原样 JSON 数组正文应被拒绝: {warns:?}"
    );
}

/// 用户给出的写法：`[JSON]a` + 键值行定义结构体。
#[test]
fn json_struct_definition_key_lines() {
    let src = "
[JSON]a
a=文本:b
c:a

[f]main
a=%a.a% c=%a.c%
";
    let out = run_src(src);
    assert!(out.contains("a=b c=a"), "键值行写法应可用: {out:?}");
}

/// `=> JSON`：返回值必须是合法 JSON。
#[test]
fn json_return_type_requires_valid_json() {
    let src = "\n[f]main\na:$对象$\nb:$列表$\n对象=%a%\n列表=%b%\ntry=错:\n    $文本$\n结尾\n类型=%错.类型%\n\n[函数]对象 => JSON\n{\"a\":1}\n\n[函数]列表 => JSON\n[1,2,3]\n\n[函数]文本 => JSON\n你好\n";
    let out = run_src(src);
    assert!(
        out.contains("对象={\"a\":1}"),
        "对象应通过 JSON 返回类型: {out:?}"
    );
    assert!(
        out.contains("列表=[1,2,3]"),
        "数组应通过 JSON 返回类型: {out:?}"
    );
    assert!(
        out.contains("类型=类型"),
        "非 JSON 文本应报类型错误: {out:?}"
    );
}

/// `=> 结构体名`：按 `[JSON]名称` 的字段默认值推断类型并校验返回。
#[test]
fn named_struct_return_type_is_checked() {
    let src = "\n[JSON]用户\n名=文本:张三\n年龄:18\n\n[f]main\nu:$取用户$\n名=%u.名%\ntry=错:\n    $坏用户$\n结尾\n类型=%错.类型%\n\n[函数]取用户 => 用户\n{\"名\":\"李四\",\"年龄\":20}\n\n[函数]坏用户 => 用户\n{\"名\":\"李四\"}\n";
    let out = run_src(src);
    assert!(out.contains("名=李四"), "结构体返回应通过校验: {out:?}");
    assert!(out.contains("类型=类型"), "缺字段应报类型错误: {out:?}");
}

/// `键:=@结构体` / `键:=@[]结构体` 声明字段类型：返回校验按嵌套结构体 / 结构体数组逐项检查。
#[test]
fn struct_type_decl_checks_nested_fields() {
    let src = "
[JSON]地址
城市=文本:北京

[JSON]用户
名=文本:张三
地址=@地址
列表=@[]地址

[f]main
u:$取用户$
城市=%u.地址.城市%
try=错:
    $坏地址$
结尾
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
名=文本:张三
年龄:18
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        warns
            .iter()
            .any(|w| w.code == "NEB0052" && w.text.contains("必须先声明")),
        "后声明的结构体应报错: {warns:?}"
    );
}

/// `=> *文本`：函数末尾指针按原值返回，调用方可继续读写目标；`*` 接受任意指针。
#[test]
fn pointer_return_type_keeps_pointer_and_checks_target() {
    let src = "
[f]main
p:$取指针$
初始=%p%
*p:改后
改后=%p%
q:$取指针返回$
返回指针=%q%
try=错A:
    let 指一=*文本:%&p%
    是文本结果:true
结尾
如果:%错A%!=
    是文本结果:false
如果尾
try=错B:
    let 指二=*文本:%p%
    解引用结果:true
结尾
如果:%错B%!=
    解引用结果:false
如果尾
try=错C:
    let 指三=*:%&p%
    任意结果:true
结尾
如果:%错C%!=
    任意结果:false
如果尾
是文本结果=%是文本结果%
解引用结果=%解引用结果%
任意结果=%任意结果%
try=错:
    $取坏指针$
结尾
类型=%错.类型%
信息=%错.信息%
try=错2:
    $取文本$
结尾
类型2=%错2.类型%
信息2=%错2.信息%

[函数]取指针 => *文本
*局部:初值
%&局部%

[函数]取指针返回 => *文本
*局部:返回初值
返回 %&局部%

[函数]取坏指针 => *文本
*局部:null
%&局部%

[函数]取文本 => *文本
你好
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "`=> *文本` 不应报未知类型: {warns:?}"
    );
    let out = run_src(src);
    assert!(out.contains("初始=初值"), "返回的指针应指向原目标: {out:?}");
    assert!(out.contains("改后=改后"), "返回的指针应可写回目标: {out:?}");
    assert!(
        out.contains("返回指针=返回初值"),
        "`返回 %&变量%` 也应返回指针原值: {out:?}"
    );
    assert!(
        out.contains("是文本结果=true"),
        "指针类型检查应通过: {out:?}"
    );
    assert!(
        out.contains("解引用结果=false"),
        "普通文本不应通过指针类型检查: {out:?}"
    );
    assert!(out.contains("任意结果=true"), "`*` 应接受任意指针: {out:?}");
    assert!(
        out.contains("类型=类型"),
        "指向值类型不符应报类型错误: {out:?}"
    );
    assert!(
        out.contains("信息=") && out.contains("指向的值期望 文本"),
        "错误应说明指向值类型不符: {out:?}"
    );
    assert!(
        out.contains("类型2=类型"),
        "返回非指针应报类型错误: {out:?}"
    );
    assert!(
        out.contains("期望 *文本"),
        "错误应说明期望指针类型: {out:?}"
    );
}

/// `=> *结构体名` 与函数框 `=> *文本` 同样按指针返回并校验指向值。
#[test]
fn pointer_return_supports_named_struct_and_func_box() {
    let src = "
[JSON]用户
名=文本:张三
年龄:18

[f]main
u:$取用户指针$
名=%u.名%
f:[函数] => *文本
    *局部:框内容
    %&局部%
结尾
p:$f$
框值=%p%
try=错D:
    let 框指=*文本:%&p%
    框检查结果:true
结尾
如果:%错D%!=
    框检查结果:false
如果尾
框检查结果=%框检查结果%

[函数]取用户指针 => *用户
*局部:@用户
%&局部%
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "`=> *用户` 不应报未知类型: {warns:?}"
    );
    let out = run_src(src);
    assert!(
        out.contains("名=张三"),
        "指向结构体的指针应可读取字段: {out:?}"
    );
    assert!(out.contains("框值=框内容"), "函数框应能返回指针: {out:?}");
    assert!(
        out.contains("框检查结果=true"),
        "函数框返回的指针应通过类型检查: {out:?}"
    );
}

/// `=> 类型?` / `=> 类型？` 声明可空返回：空返回通过，非空值仍按内部类型校验；
/// 结构体名与指针类型同样支持，`*文本?` 表示可空指针。
#[test]
fn optional_return_type_supports_half_and_fullwidth_question_marks() {
    let src = "
[JSON]用户
名=文本:张三

[f]main
a:$空文本$
b:$空文本全角$
c:$空用户$
d:$空用户全角$
e:$空指针$
f:$空结构指针$
状态=%a%|%b%|%c%|%d%|%e%|%f%
try=错:
    $空数值必$
结尾
必填信息=%错.信息%
try=错2:
    $坏数值空$
结尾
可选校验=%错2.信息%

[函数]空文本 => 文本?
// 空返回

[函数]空文本全角 => 文本？
// 空返回

[函数]空用户 => 用户?
// 空返回

[函数]空用户全角 => 用户？
// 空返回

[函数]空指针 => *文本?
// 空返回

[函数]空结构指针 => *用户？
// 空返回

[函数]空数值必 => 数值
// 空返回

[函数]坏数值空 => 数值?
abc
";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("应能编译");
    assert!(
        !warns.iter().any(|w| w.code == "NEB0052"),
        "可空返回类型（含结构体名 / 指针）不应报未知类型: {warns:?}"
    );
    let out = run_src(src);
    assert!(out.contains("状态=|||||"), "可空返回应接受空结果: {out:?}");
    assert!(
        out.contains("函数「空数值必」返回值不符"),
        "必填返回类型不应放行空结果: {out:?}"
    );
    assert!(
        out.contains("函数「坏数值空」返回值不符") && out.contains("期望 数值"),
        "可空返回的非空值仍应按内部类型校验: {out:?}"
    );
}
