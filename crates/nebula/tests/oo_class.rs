use nebula::{dic_run, NebulaDic};

const SRC: &str = "\n[函数:玩家]new 参数1\n玩家.名字:%参数1%\n玩家.生命:100\n玩家.密码:秘密\n\n[函数:玩家]介绍\n我是%玩家.名字%，生命%玩家.生命%\n\n[函数:玩家]读密码\n%玩家.密码%\n\n[函数:玩家]可选密码\n可选：%玩家?.密码%\n\n[函数:玩家]秘密方法\n私有：%玩家.名字%\n\n[函数:玩家]调用私有\n$玩家.秘密方法$\n\n[继承:勇者]玩家\n\n[函数:勇者]new 参数1\n勇者.名字:%参数1%\n勇者.生命:500\n\n[函数:勇者]介绍\n勇者%勇者.名字%（%勇者.生命%）\n\n[f]main\na:new $玩家 张三$\n$a.介绍$\nb:new $勇者 李四$\n$b.介绍$\n外读密码[%b.密码%]\n外读可选[%b?.密码%]\n$b.读密码$\n$a.可选密码$\n$a.调用私有$\n$!a.秘密方法$\n捕获=%报错%\n";

fn run() -> String {
    let d = NebulaDic::from_text("t.n", SRC);
    for x in d.data.warnings.clone() {
        eprintln!("WARN {}:{} {}", x.line, x.level, x.text);
    }
    dic_run(&d, "main")
}

#[test]
fn class_ctor_fields_inheritance() {
    let out = run();
    assert!(
        out.contains("我是张三，生命100"),
        "构造字段+构造参数: {out}"
    );
    assert!(out.contains("勇者李四（500）"), "继承+覆盖+构造: {out}");
    assert!(out.contains("外读密码[秘密]"), "字段外部可读: {out}");
    assert!(out.contains("外读可选[秘密]"), "可选链读取字段: {out}");
    assert!(out.contains("秘密"), "字段内部可读: {out}");
    assert!(out.contains("可选：秘密"), "可选链在类内部可读字段: {out}");
    assert!(out.contains("私有：张三"), "类方法内部可调: {out}");
    assert_eq!(
        out.matches("私有：张三").count(),
        2,
        "类方法不再区分私有，外部可直接调用: {out}"
    );
    assert!(
        !out.contains("私有方法不可外部调用"),
        "不应再出现私有方法拒绝: {out}"
    );
}

/// 类方法 / 构造实参语义与全局函数对齐：[算术] 与 %变量% 均被求值。
#[test]
fn class_method_args_are_evaluated() {
    let src = "\n[函数:演示]new 参数1\n演示.值:%参数1%\n\n[函数:演示]回显 参数1\nE=%参数1%\n\n[f]main\nn:5\nd:new $演示 %n%$\n值=[%d.值%]\n$d.回显 [1+2]$\n$d.回显 %n%$\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(out.contains("值=[5]"), "构造实参 %n% 应被求值: {out}");
    assert!(out.contains("E=3"), "类方法实参 [1+2] 应被求值: {out}");
    assert!(out.contains("E=5"), "类方法实参 %n% 应被求值: {out}");
}

/// `.成员:@名{ … }` / `.成员:@{ … }` / `.成员:@[ … ]` / `.成员:{ … }`：成员块与普通变量块等价。
#[test]
fn member_block_forms_behave_like_variable_blocks() {
    nebula::init();
    let src = "\n[JSON]上下文\n来源=文本:无\nrobot=文本:无\n\n[函数:演示]new 参数1 参数2\n演示.上下文:@上下文{\n    来源::%参数1%\n    robot::%参数2%\n}\n演示.补充:@{\n    数:7\n}\n演示.标签:@[\n    甲\n    乙\n]\n演示.内联:{\n    \"k\": \"v\"\n}\n\n[函数:演示]看\n源:$JSON解析 %演示.上下文% 来源$\n器:$JSON解析 %演示.上下文% robot$\n数:$JSON解析 %演示.补充% 数$\n%源%|%器%|%数%|$JSON长度 %演示.标签%$|%演示.标签%|%演示.内联%\n\n[f]main\np:new $演示 输入 机器人$\n$p.看$\n";
    let d = NebulaDic::from_text("t.n", src);
    assert!(
        d.data.warnings.iter().all(|w| w.level != "error"),
        "{:?}",
        d.data.warnings
    );
    let out = dic_run(&d, "main");
    assert!(
        out.contains("输入|机器人|7|2|"),
        "成员结构块 / 对象块应逐字段写入: {out}"
    );
    assert!(out.contains("甲") && out.contains("乙"), "成员数组块: {out}");
    assert!(out.contains("\"k\""), "成员内联 JSON 块应按 JSON 存: {out}");
}

/// `.成员:右值` 与普通赋值的右值语义一致：`@名` 复制、`@[…]`、`[…]` 算式、`$函数$`、`::` 原样。
#[test]
fn member_assign_uses_plain_assign_value_semantics() {
    nebula::init();
    let src = "\n[JSON]上下文\n来源=文本:无\nrobot=文本:无\n\n[函数:演示]填 参数1\n演示.甲:@上下文\n演示.乙:@[1,2,3]\n演示.丙:[%参数1%+1]\n演示.丁:$计算 2 + 3$\n演示.戊::固定文本\n演示.己:@[]\n演示.庚:@{\"x\":1}\n\n[函数:演示]看\n源:$JSON解析 %演示.甲% 来源$\n长:$JSON长度 %演示.乙%$\n%源%|%长%|%演示.丙%|%演示.丁%|%演示.戊%|$JSON长度 %演示.己%$|$JSON解析 %演示.庚% x$\n\n[f]main\np:new $演示$\n$p.填 41$\n$p.看$\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(
        out.contains("无|3|42|5|固定文本|0|1"),
        "成员赋值应与普通赋值同语义: {out}"
    );
}

/// `.成员::右值` 按原样文本存，不做 `@名` 复制 / JSON 解析。
#[test]
fn member_raw_text_assign_keeps_literal() {
    let src = "\n[函数:演示]填\n演示.甲::@上下文\n\n[函数:演示]看\n文=%演示.甲%\n\n[f]main\np:new $演示$\n$p.填$\n$p.看$\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert!(out.contains("文=@上下文"), "`::` 应原样存文本: {out}");
}

/// 实例方法解析缓存：重复调用 / 继承链 / 未命中（含 ! 捕获错误）语义不变。
#[test]
fn method_resolution_cache_keeps_semantics() {
    let src = "\n[函数:玩家]new 参数1\n玩家.名字:%参数1%\n\n[函数:玩家]介绍\n我是%玩家.名字%\n\n[继承:勇者]玩家\n\n[函数:勇者]介绍\n勇者%勇者.名字%\n\n[f]main\np:new $玩家 甲$\n循环:i=3\n    $p.介绍$\n结束\nh:new $勇者 乙$\n$h.介绍$\n$!p.不存在$\n错误=%报错%\n";
    let d = NebulaDic::from_text("t.n", src);
    let out = dic_run(&d, "main");
    assert_eq!(out.matches("我是甲").count(), 3, "重复调用应一致: {out}");
    assert!(out.contains("勇者乙"), "继承链解析应一致: {out}");
    assert!(
        out.contains("错误=面对象不存在方法：不存在"),
        "未命中结论应被正确缓存: {out}"
    );
}

/// 文档示例（「类内调用自己的方法」）：$类名.方法 参数$ 带参会作用于当前实例， 类内 变量:$类名.方法$ 也能接住方法输出。
#[test]
fn self_method_call_with_args_hits_current_instance() {
    let src = "\n[函数:玩家]new\n玩家.生命:100\n\n[函数:玩家]设为 参数1\n玩家.生命:%参数1%\n\n[函数:玩家]当前\n血量%玩家.生命%\n\n[函数:玩家]回满\n$玩家.设为 100$\n当前:$玩家.当前$\n%当前%\n\n[f]main\na:new $玩家$\n$a.设为 30$\nA%a.生命%A\n$a.回满$\nB%a.生命%B\n";
    let d = NebulaDic::from_text("t.n", &src);
    let out = dic_run(&d, "main");
    assert!(out.contains("A30A"), "外部调用后成员应为 30: {out}");
    assert!(
        out.contains("B100B"),
        "类内 `$玩家.设为 100$` 应作用于当前实例: {out}"
    );
    assert!(
        out.contains("血量100"),
        "类内 `当前:$玩家.当前$` 应接住方法输出: {out}"
    );
}

/// 类元信息（类名 / 私有成员名单）用引擎内部字段承载，不进入变量表 get_all； 且子类实例显式携带自身类名（继承链查找不靠 dic_funcs 的 Arc 反查）。
#[test]
fn instance_get_all_has_no_internal_keys() {
    let (_, p, g) = nebula::runtime::dict::runner::dic_run_snapshot(SRC, "main").expect("snapshot");
    let mut vars = p;
    for (k, v) in g {
        vars.entry(k).or_insert(v);
    }
    let a = vars.get("a").cloned().expect("应存在变量 a");
    match a {
        nebula::Value::Class(c) => {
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
    if let nebula::Value::Class(c) = b {
        assert_eq!(
            c.local_value.class_name().as_deref(),
            Some("勇者"),
            "子类实例应携带子类名"
        );
    } else {
        panic!("b 应为类实例");
    }
}
