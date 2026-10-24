//! 面向对象能力端到端测试：成员声明与默认值、构造参数、继承与覆盖、私有成员/方法。

use nebula_engine::{dic_run, NebulaDic};

const SRC: &str = "\n\
[成员:玩家]名字\n无名\n\n\
[成员:玩家]生命\n100\n\n\
[私有成员:玩家]密码\n秘密\n\n\
[函数:玩家]new(参数1)\n.名字:%参数1%\n\n\
[函数:玩家]介绍\n我是%自己.名字%，生命%自己.生命%\n\n\
[函数:玩家]读密码\n%自己.密码%\n\n\
[私有函数:玩家]秘密方法\n私有：%自己.名字%\n\n\
[函数:玩家]调用私有\n$自己.秘密方法$\n\n\
[继承:勇者]玩家\n\n\
[函数:勇者]new(参数1)\n.名字:%参数1%\n.生命:500\n\n\
[函数:勇者]介绍\n勇者%自己.名字%（%自己.生命%）\n\n\
[f]main\n\
a:$new 玩家 张三$\n\
$a.介绍$\n\
b:$new 勇者 李四$\n\
$b.介绍$\n\
外读密码[%b.密码%]\n\
$b.读密码$\n\
$a.调用私有$\n\
$!a.秘密方法$\n\
捕获=%报错%\n";

fn run() -> String {
    let d = NebulaDic::from_text("t.n", SRC);
    for x in d.data.warnings.clone() {
        eprintln!("WARN {}:{} {}", x.line, x.level, x.text);
    }
    dic_run(&d, "main")
}

#[test]
fn oo_members_ctor_inheritance_privacy() {
    let out = run();
    // 成员默认值 + 构造参数
    assert!(
        out.contains("我是张三，生命100"),
        "成员默认值+构造参数: {out}"
    );
    // 继承 + 方法覆盖 + 子类构造
    assert!(out.contains("勇者李四（500）"), "继承+覆盖+构造: {out}");
    // 私有成员：外部不可读、内部可读（含继承）
    assert!(out.contains("外读密码[]"), "私有成员外部不可读: {out}");
    assert!(out.contains("秘密"), "私有成员内部可读: {out}");
    // 私有方法：内部可调、外部被拒
    assert!(out.contains("私有：张三"), "私有方法内部可调: {out}");
    assert!(
        out.contains("捕获=私有方法不可外部调用"),
        "私有方法外部被拒: {out}"
    );
}

/// 类方法 / 构造实参语义与全局函数对齐：`[算术]` 与 `%变量%` 均被求值。
#[test]
fn class_method_args_are_evaluated() {
    let src = "\n\
[成员:演示]值\n空\n\n\
[函数:演示]new(参数1)\n.值:%参数1%\n\n\
[函数:演示]回显(参数1)\nE=%参数1%\n\n\
[f]main\n\
n:5\n\
d:$new 演示 %n%$\n\
值=[%d.值%]\n\
$d.回显 [1+2]$\n\
$d.回显 %n%$\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(out.contains("值=[5]"), "构造实参 %n% 应被求值: {out}");
    assert!(out.contains("E=3"), "类方法实参 [1+2] 应被求值: {out}");
    assert!(out.contains("E=5"), "类方法实参 %n% 应被求值: {out}");
}

/// 实例方法解析缓存：重复调用 / 继承链 / 未命中（含 `!` 捕获错误）语义不变。
#[test]
fn method_resolution_cache_keeps_semantics() {
    let src = "\n\
[成员:玩家]名字\n无名\n\n\
[函数:玩家]new(参数1)\n.名字:%参数1%\n\n\
[函数:玩家]介绍\n我是%自己.名字%\n\n\
[继承:勇者]玩家\n\n\
[函数:勇者]介绍\n勇者%自己.名字%\n\n\
[f]main\n\
p:$new 玩家 甲$\n\
循环>i=3\n\
$p.介绍$\n\
<循环\n\
h:$new 勇者 乙$\n\
$h.介绍$\n\
$!p.不存在$\n\
错误=%报错%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out.matches("我是甲").count(), 3, "重复调用应一致: {out}");
    assert!(out.contains("勇者乙"), "继承链解析应一致: {out}");
    assert!(
        out.contains("错误=面对象不存在方法：不存在"),
        "未命中结论应被正确缓存: {out}"
    );
}

/// 伪造 `Class` 变量不能绕过私有（内部判定用脚本不可写的 `self_class`）。
const FORGE_PREFIX: &str = "\n\
[成员:玩家]名字\n无名\n\n\
[私有成员:玩家]密码\n秘密\n\n\
[私有函数:玩家]秘密方法\n私有：%自己.名字%\n\n";

fn run_forge(tail: &str) -> String {
    let src = format!("{FORGE_PREFIX}[f]main\na:$new 玩家 张三$\nClass:%a%\n{tail}");
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

#[test]
fn forged_class_var_cannot_read_private_member() {
    let out = run_forge("伪装读[%自己.密码%]\n");
    assert!(
        out.contains("伪装读[]"),
        "伪造 Class 仍不应读到私有成员: {out}"
    );
}

#[test]
fn forged_class_var_cannot_call_private_method() {
    let out = run_forge("$自己.秘密方法$\n");
    assert!(
        out.contains("私有方法不可外部调用"),
        "伪造 Class 仍不应调用私有方法: {out}"
    );
}

/// 旧写法 `$.自己 方法$` 已移除（不保留兼容）：应报错并提示改用 `$自己.方法$`。
#[test]
fn old_self_call_syntax_is_rejected() {
    let out = run_forge("$.自己 秘密方法$\n");
    assert!(
        out.contains("写法已移除"),
        "旧写法应被拒绝并给出迁移提示: {out}"
    );
}

/// 文档示例（「类内调用自己的方法」）：`$自己.方法 参数$` 带参会作用于**当前实例**，
/// 类内 `变量:$自己.方法$` 也能接住方法输出。
#[test]
fn self_method_call_with_args_hits_current_instance() {
    let src = "\n\
[成员:玩家]生命\n100\n\n\
[函数:玩家]设为(参数1)\n.生命:%参数1%\n\n\
[函数:玩家]当前\n血量%自己.生命%\n\n\
[函数:玩家]回满\n$自己.设为 100$\n当前:$自己.当前$\n%当前%\n\n\
[f]main\n\
a:$new 玩家$\n\
$a.设为 30$\n\
A%a.生命%A\n\
$a.回满$\n\
B%a.生命%B\n";
    let d = NebulaDic::from_text("t.n", &src);
    let out = dic_run(&d, "main");
    assert!(out.contains("A30A"), "外部调用后成员应为 30: {out}");
    assert!(
        out.contains("B100B"),
        "类内 `$自己.设为 100$` 应作用于当前实例: {out}"
    );
    assert!(
        out.contains("血量100"),
        "类内 `当前:$自己.当前$` 应接住方法输出: {out}"
    );
}

/// 类元信息（类名 / 私有成员名单）用引擎内部字段承载，不进入变量表 `get_all`；
/// 且子类实例显式携带自身类名（继承链查找不靠 `dic_funcs` 的 Arc 反查）。
#[test]
fn instance_get_all_has_no_internal_keys() {
    let (_, p, g) = nebula_engine::runner::dic_run_snapshot(SRC, "main").expect("snapshot");
    // 默认声明（`a:$new ...$`）落实例级表 G：这里取 P 与 G 合并后的视图。
    let mut vars = p;
    for (k, v) in g {
        vars.entry(k).or_insert(v);
    }
    let a = vars.get("a").cloned().expect("应存在变量 a");
    match a {
        nebula_engine::Value::Class(c) => {
            for k in c.local_value.get_all().keys() {
                assert!(!k.starts_with("内建:"), "实例 get_all 不应含内部键: {k}");
            }
            assert_eq!(
                c.local_value.class_name().as_deref(),
                Some("玩家"),
                "实例类名应显式携带"
            );
        }
        other => panic!("a 应为类实例，实际 {:?}", other),
    }
    let b = vars.get("b").cloned().expect("应存在变量 b");
    if let nebula_engine::Value::Class(c) = b {
        assert_eq!(
            c.local_value.class_name().as_deref(),
            Some("勇者"),
            "子类实例应携带子类名"
        );
    } else {
        panic!("b 应为类实例");
    }
}
