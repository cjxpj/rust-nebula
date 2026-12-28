//! T-G5 编译期绑定类型表 / T-G4 跨库公开签名 / T1e 接口返回类型 / T2 严格档迁移审计。

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::runtime::core::model::BuildWarning;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn warnings(src: &str) -> Vec<BuildWarning> {
    nebula::init();
    nebula::runtime::dict::runner::check_dic("t.n", src).expect("词库应能编译")
}

fn has(warns: &[BuildWarning], code: &str, text: &str) -> bool {
    warns
        .iter()
        .any(|w| w.code == code && w.text.contains(text))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_contract_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// T-G5：带类型绑定的后续字面量写入按声明类型检查（NEB0051）。
#[test]
fn binding_reassignment_literal_mismatch_is_warned() {
    let warns = warnings("\n[f]main\nlet x=数值:1\nx:很多\n");
    assert!(
        has(&warns, "NEB0051", "变量「x」") && has(&warns, "NEB0051", "实际值「很多」"),
        "warnings: {warns:?}"
    );
    let ok = warnings("\n[f]main\nlet x=数值:1\nx:2\n");
    assert!(!has(&ok, "NEB0051", "变量「x」"), "合法数值写入不应告警: {ok:?}");
    // 动态右值无法证明时不误报。
    let dynamic = warnings("\n[f]main\ny:abc\nlet x=数值:1\nx:%y%\n");
    assert!(
        !has(&dynamic, "NEB0051", "变量「x」"),
        "动态右值不应误报: {dynamic:?}"
    );
}

/// T-G5：新 `let` 声明是阴影新绑定：替换类型后按新类型检查，`任意` 解除约束。
#[test]
fn binding_shadow_and_any_clear_type_table() {
    let shadow = warnings("\n[f]main\nlet x=数值:1\nlet x=文本:abc\nx:很多\n");
    assert!(!has(&shadow, "NEB0051", "变量「x」"), "新绑定应按文本接受: {shadow:?}");
    let escape = warnings("\n[f]main\nlet x=数值:1\nlet x=任意:abc\nx:很多\n");
    assert!(!has(&escape, "NEB0051", "变量「x」"), "任意标注应解除约束: {escape:?}");
}

/// T-G5：返回已知类型变量与返回标注可证明不兼容时报告 NEB0051。
#[test]
fn return_known_variable_incompatible_is_warned() {
    let warns = warnings("\n[函数]取 => [文本]\nlet x=数值:1\n返回 %x%\n");
    assert!(
        has(&warns, "NEB0051", "返回类型不符") && has(&warns, "NEB0051", "变量「x」"),
        "warnings: {warns:?}"
    );
}

/// T-G5：实参是已知类型变量且与形参声明可证明不兼容时报告 NEB0051；文本可转数值不误报。
#[test]
fn call_arg_known_variable_incompatible_is_warned() {
    let warns = warnings("\n[函数]看 列:[文本]\n%列%\n\n[f]main\nlet x=数值:1\n$看 %x%$\n");
    assert!(
        has(&warns, "NEB0051", "参数「列」") && has(&warns, "NEB0051", "变量「x」"),
        "warnings: {warns:?}"
    );
    let ok = warnings("\n[函数]加 甲:数值\n%甲%\n\n[f]main\nlet x=文本:5\n$加 %x%$\n");
    assert!(
        !has(&ok, "NEB0051", "参数「甲」"),
        "文本可能可解析为数值，不应误报: {ok:?}"
    );
}

/// T-G4：跨库 `$别名.函数$` 调用按依赖库公开签名检查实参。
#[test]
fn cross_library_alias_call_is_checked() {
    let _g = serial();
    nebula::init();
    let base = temp_dir("cross");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("计算库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[公开函数]加 甲:数值 乙:数值 => 数值\n[%甲%+%乙%]\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let bad = "别名:$引入 计算库$\n\n[f]main\n$别名.加 1 很多$\n";
    let warns = nebula::runtime::dict::runner::check_dic("app.n", bad).expect("编译");
    assert!(
        has(&warns, "NEB0051", "别名.加") && has(&warns, "NEB0051", "参数「乙」"),
        "跨库调用实参应做静态检查: {warns:?}"
    );
    let good = "别名:$引入 计算库$\n\n[f]main\n$别名.加 1 2$\n";
    let ok = nebula::runtime::dict::runner::check_dic("app.n", good).expect("编译");
    assert!(
        !has(&ok, "NEB0051", "别名.加"),
        "合法跨库调用不应告警: {ok:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

/// T-G4：结构化接口签名导出（函数参数 / 返回 / 类方法与构造器 / 结构体 / 接口）。
#[test]
fn library_signatures_are_exported() {
    nebula::init();
    let src = "\n[公开函数]加<T> 甲:T 乙:T => T\n%乙%\n\n[函数:玩家]new 名:文本\n玩家.名:%名%\n\n[函数:玩家]介绍 => 文本\n%玩家.名%\n\n[JSON]用户\n名=文本:无名\n\n[接口:可打印]\n打印(1) => 文本\n";
    let sig = nebula::toolkit::precompile::signatures::signatures_from_text("lib.n", src);
    let add = sig.find_function("加").expect("应导出公开函数");
    assert!(add.public, "公开函数应标记 public");
    assert_eq!(add.type_params, vec!["T".to_string()]);
    assert_eq!(add.params.len(), 2);
    assert_eq!(add.ret.as_deref(), Some("T"));
    assert!(sig.find_function("加").unwrap().summary().contains("=> T"));
    let player = sig.classes.iter().find(|c| c.name == "玩家").expect("应导出类");
    assert!(player.constructors.iter().any(|c| c.name == "new"));
    assert!(player.methods.iter().any(|m| m.name == "介绍"));
    assert!(sig.structs.iter().any(|s| s.name == "用户"));
    assert!(sig.interfaces.iter().any(|i| i.name == "可打印"));
    let json = sig.to_json();
    assert!(json["functions"].as_array().is_some_and(|a| !a.is_empty()));
}

/// T1e：接口返回类型允许收窄（`整数 → 数值`），不兼容类型仍报 NEB0076。
#[test]
fn interface_return_type_checked_with_refinement() {
    let ok = warnings(
        "\n[接口:可打印]\n打印 => 数值\n\n[函数:甲]new\n甲.值:1\n\n[函数:甲]打印 => 整数\n1\n\n[实现:甲]可打印\n",
    );
    assert!(
        !ok.iter().any(|w| w.code == "NEB0076"),
        "整数返回应满足数值接口: {ok:?}"
    );
    let bad = warnings(
        "\n[接口:可打印]\n打印 => 数值\n\n[函数:乙]new\n乙.值:1\n\n[函数:乙]打印 => 文本\n一\n\n[实现:乙]可打印\n",
    );
    assert!(
        bad.iter().any(|w| w.code == "NEB0076"),
        "文本返回不满足数值接口: {bad:?}"
    );
}

/// T2 迁移审计：只报告严格档下会失败的隐式转换点，宽松档默认行为不变。
#[test]
fn strict_audit_reports_implicit_conversion_sites() {
    nebula::init();
    let lit = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nlet x=数值:42\n",
    );
    assert!(
        lit.iter().any(|w| w.code == "NEB0051" && w.text.contains("变量「x」")),
        "字面量文本转数值应列入审计: {lit:?}"
    );
    let real = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nj:{\"n\":4}\nlet x=数值:$JSON解析 %j% n$\n",
    );
    assert!(
        !real.iter().any(|w| w.code == "NEB0051" && w.text.contains("变量「x」")),
        "真实数值来源不应列入审计: {real:?}"
    );
    let untyped = nebula::toolkit::precompile::typecheck::audit_strict_text(
        "t.n",
        "\n[f]main\nx:1\n%x%\n",
    );
    assert!(untyped.is_empty(), "未标注代码无严格档诊断: {untyped:?}");
}
