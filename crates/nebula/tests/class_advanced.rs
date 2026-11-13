use nebula::model::BuildWarning;
use nebula::{dic_run, NebulaDic};

fn check(src: &str) -> Vec<BuildWarning> {
    nebula::runner::check_dic("t.n", src).expect("应能编译")
}

fn run_src(src: &str) -> String {
    let d = NebulaDic::from_text("t.n", src);
    for x in d.data.warnings.clone() {
        eprintln!("WARN {}:{} {}", x.line, x.level, x.text);
    }
    dic_run(&d, "main")
}

/// 注册：`//@注册 类.方法` 等价原静态函数；多名称写 `[f]a|b|c`。
#[test]
fn registrations_and_multi_names() {
    let src = "\n[静态:商店]税率\n10\n\n//@注册 商店.加价\n[函数]加价 参数1\n价格%参数1%\n\n[f]折扣|优惠|减价 参数1\n折后%参数1%\n\n[成员:商品]名\n无\n\n[函数:商品]new 参数1\n.名:%参数1%\n\n[f]main\n原=%商店.税率%\n$加价 4$\n$商店.加价 5$\n$.商店 加价 6$\n$折扣 7$\n$优惠 8$\n$减价 9$\nn:new $商品 苹果$\n名=%n.名%\n实例静态[%n.税率%]\n";
    let out = run_src(src);
    assert!(out.contains("原=10"), "静态值应可读: {out}");
    assert!(out.contains("价格4"), "原函数名应可调用: {out}");
    assert!(out.contains("价格5"), "类.注册 应可调用: {out}");
    assert!(out.contains("价格6"), "$.类 注册 应可调用: {out}");
    assert!(out.contains("折后7"), "主名应可调用: {out}");
    assert!(out.contains("折后8"), "多名称第一个额外名应可调用: {out}");
    assert!(out.contains("折后9"), "多名称第二个额外名应可调用: {out}");
    assert!(out.contains("名=苹果"), "实例成员应正常: {out}");
    assert!(out.contains("实例静态[]"), "实例不应持有静态成员: {out}");
}

/// 注册只接受 `类.方法`；单段名请写进函数头 `[f]a|b|c`。
#[test]
fn registration_requires_class_method_form() {
    let src = "\n//@注册 优惠\n[函数]折扣 参数1\n折后%参数1%\n";
    let w = check(src);
    assert!(
        w.iter().any(|x| x.code == nebula::diagnostic::code::REGISTER_INVALID
            && x.text.contains("类名.方法")),
        "单段注册应报错: {w:?}"
    );
}

/// 多名称只支持顶层函数，且 `|` 不能产生空名字。
#[test]
fn multi_names_validate_shape() {
    let class_method = "\n[函数:商店]加价|涨价 参数1\n价格%参数1%\n";
    let w = check(class_method);
    assert!(
        w.iter()
            .any(|x| x.code == nebula::diagnostic::code::GENERIC && x.text.contains("多名称")),
        "类方法多名称应报错: {w:?}"
    );

    let empty = "\n[f]折扣||优惠 参数1\n折后%参数1%\n";
    let w = check(empty);
    assert!(
        w.iter().any(|x| {
            x.code == nebula::diagnostic::code::GENERIC && x.text.contains("不能为空")
        }),
        "空名字应报错: {w:?}"
    );
}

/// 属性读/写块：外部读取触发读块、赋值触发写块；字段 直写底层存储防递归。
#[test]
fn property_accessors_trigger_and_field_bypasses() {
    let src = "\n[成员:玩家]生命\n100\n\n[属性:玩家]生命\n读\n生命值%字段.生命%\n写\n字段.生命:%值%\n\n[f]main\np:new $玩家$\n读=%p.生命%\np.生命:250\n写后=%p.生命%\n";
    let out = run_src(src);
    assert!(out.contains("读=生命值100"), "读块应被触发: {out}");
    assert!(out.contains("写后=生命值250"), "写块应被触发且字段防递归: {out}");
}

/// 缺读/写块时行为明确：只写属性读取报错，只读属性赋值报错。
#[test]
fn missing_accessor_reports_readonly_or_writeonly() {
    let ro = "\n[成员:甲]生命\n10\n\n[属性:甲]生命\n读\n读数%字段.生命%\n\n[f]main\na:new $甲$\n只读=%a.生命%\na.生命:99\n";
    let out = run_src(ro);
    assert!(out.contains("只读=读数10"), "只读读块应可用: {out}");
    assert!(
        out.contains("属性不可写（只读）：生命"),
        "只读属性赋值应报错: {out}"
    );

    let wo = "\n[成员:乙]生命\n5\n\n[属性:乙]生命\n写\n字段.生命:%值%\n\n[f]main\nb:new $乙$\nb.生命:7\n只写读[%b.生命%]\n";
    let out = run_src(wo);
    assert!(
        out.contains("属性不可读（只写）：生命"),
        "只写属性读取应报错: {out}"
    );
}

/// 父.方法(...)：显式调用父类实现（即使子类覆盖了同名方法）。
#[test]
fn parent_method_calls_parent_implementation() {
    let src = "\n[函数:玩家]介绍\n玩家介绍\n\n[继承:勇者]玩家\n\n[函数:勇者]介绍\n勇者+$父.介绍$\n\n[f]main\nh:new $勇者$\n$h.介绍$\n";
    let out = run_src(src);
    assert!(out.contains("勇者+玩家介绍"), "父.方法 应调用父类实现: {out}");
}

/// 构造顺序严格：父字段 → 父构造 → 子字段 → 子构造。
#[test]
fn construction_order_parent_fields_then_parent_ctor() {
    let src = "\n[成员:父]甲\n父默认\n\n[函数:父]new\n父字段=%自己.甲%\n父构造\n\n[继承:子]父\n\n[成员:子]乙\n子默认\n\n[函数:子]new\n子字段=%自己.乙%\n子构造\n\n[f]main\nx:new $子$\n";
    let out = run_src(src);
    let a = out.find("父字段=父默认").expect("父字段应先写入");
    let b = out.find("父构造").expect("父构造应执行");
    let c = out.find("子字段=子默认").expect("子字段应写入");
    let e = out.find("子构造").expect("子构造应执行");
    assert!(a < b && b < c && c < e, "构造顺序错误: {out}");
}

/// 私有成员类名限定访问报 NEB0074（编译期）。
#[test]
fn private_member_class_qualified_access_is_diagnosed() {
    let src = "\n[私有成员:玩家]密码\n秘密\n\n[f]main\n%玩家.密码%\n";
    let ws = check(src);
    assert!(
        ws.iter()
            .any(|w| w.code == "NEB0074" && w.level == "error" && w.text.contains("玩家.密码")),
        "应报 NEB0074: {:?}",
        ws.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
    let normal = check("\n[私有成员:玩家]密码\n秘密\n\n[函数:玩家]读\n%自己.密码%\n\n[f]main\np:new $玩家$\n$p.读$\n");
    assert!(
        !normal.iter().any(|w| w.code == "NEB0074"),
        "类内自身访问不应误报"
    );
    // 类内方法用「类名.私有成员」形态也应放行；相邻的更长公开名字不能被前缀误伤。
    let inside = check("\n[私有成员:玩家]密码\n秘密\n\n[成员:玩家]密码提示\n公开\n\n[函数:玩家]读\n%玩家.密码%\n%玩家.密码提示%\n");
    assert!(
        !inside.iter().any(|w| w.code == "NEB0074"),
        "类内类名限定访问不应误报: {:?}",
        inside
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );
}

/// 继承 + 接口校验兼容静态/属性成员。
#[test]
fn interface_checks_stay_compatible() {
    let src = "\n[接口:可打印]\n打印\n\n[静态:玩家]版本\n1\n\n[成员:玩家]名\n无名\n\n[属性:玩家]名\n读\n%字段.名%\n写\n字段.名:%值%\n\n[函数:玩家]打印\n%自己.名%\n\n[实现:玩家]可打印\n\n[f]main\np:new $玩家$\n$p.打印$\n";
    let ws = check(src);
    assert!(
        !ws.iter().any(|w| w.code == "NEB0075"
            || w.code == "NEB0076"
            || w.code == "NEB0077"),
        "接口校验不应误报: {:?}",
        ws.iter().map(|w| (&w.code, &w.text)).collect::<Vec<_>>()
    );
    let out = run_src(src);
    assert!(out.contains("无名"), "接口方法应正常调用: {out}");
}

/// 缓存格式版本已递增；JSON 结构体字段元数据入缓存后随缓存重建。
#[test]
fn cache_version_is_bumped() {
    assert_eq!(nebula::imports::DIC_CACHE_VERSION, 26);
}