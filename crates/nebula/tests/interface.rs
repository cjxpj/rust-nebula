use nebula::model::BuildWarning;
use nebula::{dic_run, NebulaDic};

fn check(src: &str) -> Vec<BuildWarning> {
    nebula::runner::check_dic("t.n", src).expect("应能编译")
}

/// 只筛接口三码，避免其它提示干扰断言。
fn interface_warnings(src: &str) -> Vec<(String, String)> {
    check(src)
        .into_iter()
        .filter(|w| w.code == "NEB0075" || w.code == "NEB0076" || w.code == "NEB0077")
        .map(|w| (w.code, w.text))
        .collect()
}

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn satisfied_interface_passes() {
    let src = "
[接口:可打印]
打印
序列化 用户 => 文本
存入 => 整数

[成员:玩家]名

[函数:玩家]new 参数1
.名:%参数1%

[函数:玩家]打印
%自己.名%

[函数:玩家]序列化 用户 => 文本
%用户.名%

[函数:玩家]存入 => 整数
1

[实现:玩家]可打印

[f]main
u:new $玩家 张三$
$u.打印$
";
    let ws = interface_warnings(src);
    assert!(ws.is_empty(), "满足接口不应报错: {ws:?}");
    assert_eq!(run_src(src), "张三", "接口声明不应影响类方法运行");
}

#[test]
fn missing_method_reports_neb0075() {
    let src = "
[接口:可打印]
打印

[实现:玩家]可打印

[成员:玩家]名

[函数:玩家]new
.名=无
";
    let ws = interface_warnings(src);
    assert!(
        ws.iter().any(|(c, t)| c == "NEB0075" && t.contains("玩家") && t.contains("可打印") && t.contains("打印")),
        "缺少方法应报 NEB0075: {ws:?}"
    );
}

#[test]
fn param_count_mismatch_reports_neb0076() {
    let src = "
[接口:序列化]
序列化 用户 编号

[实现:玩家]序列化

[成员:玩家]名

[函数:玩家]new
.名=无

[函数:玩家]序列化 用户
%用户%
";
    let ws = interface_warnings(src);
    assert!(
        ws.iter().any(|(c, t)| c == "NEB0076" && t.contains("参数") && t.contains("期望 2") && t.contains("实际 1")),
        "参数个数不符应报 NEB0076: {ws:?}"
    );
}

#[test]
fn return_type_mismatch_reports_neb0076() {
    let src = "
[接口:读取]
读取 => 文本

[实现:玩家]读取

[成员:玩家]名

[函数:玩家]new
.名=无

[函数:玩家]读取 => 整数
1
";
    let ws = interface_warnings(src);
    assert!(
        ws.iter().any(|(c, t)| c == "NEB0076" && t.contains("返回类型") && t.contains("文本") && t.contains("整数")),
        "返回类型不符应报 NEB0076: {ws:?}"
    );
}

#[test]
fn parent_method_satisfies_interface() {
    let src = "
[接口:可打印]
打印

[实现:子]可打印

[继承:子]父

[成员:父]名

[函数:父]new
.名=无

[函数:父]打印
父类打印

[成员:子]名

[函数:子]new
.名=无
";
    let ws = interface_warnings(src);
    assert!(ws.is_empty(), "父类方法应满足接口: {ws:?}");
}

#[test]
fn unknown_interface_reports_neb0077() {
    let src = "
[实现:玩家]不存在

[成员:玩家]名

[函数:玩家]new
.名=无
";
    let ws = interface_warnings(src);
    assert!(
        ws.iter().any(|(c, t)| c == "NEB0077" && t.contains("玩家") && t.contains("不存在")),
        "未知接口应报 NEB0077: {ws:?}"
    );
}

#[test]
fn class_as_interface_reports_neb0077() {
    let src = "
[成员:用户]名

[函数:用户]new
.名=无

[实现:玩家]用户

[成员:玩家]名

[函数:玩家]new
.名=无
";
    let ws = interface_warnings(src);
    assert!(
        ws.iter().any(|(c, t)| c == "NEB0077" && t.contains("用户") && t.contains("类而不是接口")),
        "把类当接口应报 NEB0077: {ws:?}"
    );
}

#[test]
fn interface_cannot_be_instantiated() {
    let src = "\n[f]main\ntry=错:\n    _:new $可打印$\n结束\n信息=%错.信息%\n\n[接口:可打印]\n打印\n";
    let out = run_src(src);
    assert!(out.contains("非Class"), "接口不应可实例化: {out:?}");
    assert!(out.contains("可打印"), "错误应含接口名: {out:?}");
}

#[test]
fn class_without_interface_is_unchanged() {
    let src = "
[成员:玩家]名

[函数:玩家]new 参数1
.名:%参数1%

[f]main
u:new $玩家 张三$
%u.名%
";
    assert!(interface_warnings(src).is_empty(), "未声明接口不应有接口警告");
    assert_eq!(run_src(src), "张三");
}
