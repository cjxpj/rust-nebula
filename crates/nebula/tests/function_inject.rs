use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn setup(tag: &str) -> PathBuf {
    init();
    let base = std::env::temp_dir().join(format!(
        "nebula_func_inject_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("data")).unwrap();
    nebula::base::paths::set_app_dir_force(&base.join("data").to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    base
}

fn write_lib(base: &Path, name: &str, main: &str) {
    let root = base.join("pkg").join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("nebula.ini"), format!("名称 = {name}\n版本 = 1.0.0\n")).unwrap();
    fs::write(root.join("main.n"), main).unwrap();
}

/// 库内 `.a=JSON{函数}` + `//@注册 a 别名 第二`：函数按索引写入库作用域函数列表，库内 `$a.第二$` 调用。
#[test]
fn inject_into_local_library_func_list() {
    let _g = serial();
    let base = setup("local");
    write_lib(
        &base,
        "InjLocal",
        "\n[f]初始化\n.a=JSON{函数}\n\n//@注册 a 别名 第二\n[f]a\nok\n\n[公开函数]b\n$a.第二$\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 InjLocal$\n\n[f]main\n$b$\n");
    assert!(
        d.data.warnings.iter().all(|w| w.level != "error"),
        "unexpected errors: {:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "main"), "ok");
}

/// `//@注册 C 别名 name` / `//@注入 C`（等价）：A 的函数挂到 C 的公开命名空间，B 只引入 C 即可调用。
#[test]
fn inject_into_library_public_namespace() {
    let _g = serial();
    let base = setup("lib");
    write_lib(&base, "InjC1", "\n[f]初始化\n.A=JSON{函数}\n");
    write_lib(
        &base,
        "InjA1",
        "$引入 InjC1$\n\n[函数]内部\n来自A\n\n//@注册 InjC1 别名 say\n//@注入 InjC1\n[f]a\n$内部$\n",
    );
    write_lib(
        &base,
        "InjB1",
        "$引入 InjC1$\n\n[公开函数]测\n一:$InjC1.say$\n二:$InjC1.a$\n%一%|%二%\n",
    );
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 InjA1$\n$引入 InjB1$\n\n[f]main\n$InjB1.测$\n",
    );
    assert!(
        d.data.warnings.iter().all(|w| w.level != "error"),
        "unexpected errors: {:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "main"), "来自A|来自A");
}

/// `//注入 C.A`：函数注入目标库 C 的库作用域函数列表变量 `.A`，B 用 `$C.A.a$` 调用。
#[test]
fn inject_into_target_library_func_list() {
    let _g = serial();
    let base = setup("list");
    write_lib(&base, "InjC2", "\n[f]初始化\npub .A=JSON{函数}\n");
    write_lib(&base, "InjA2", "$引入 InjC2$\n\n//注入 InjC2.A\n[f]a\nok\n");
    write_lib(
        &base,
        "InjB2",
        "$引入 InjC2$\n\n[公开函数]测\n一:$InjC2.A.a$\n%一%\n",
    );
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 InjA2$\n$引入 InjB2$\n\n[f]main\n$InjB2.测$\n",
    );
    assert!(
        d.data.warnings.iter().all(|w| w.level != "error"),
        "unexpected errors: {:?}",
        d.data.warnings
    );
    assert_eq!(dic_run(&d, "main"), "ok");
}

/// 注入函数仍使用提供库 A 的库作用域变量；使用方 B 与目标库 C 的同名变量不受影响。
#[test]
fn injected_function_uses_provider_library_scope() {
    let _g = serial();
    let base = setup("scope");
    write_lib(
        &base,
        "InjScopeC",
        "\n[f]初始化\npub .A=JSON{函数}\npub .计数:100\n\n[公开函数]C计数\n%计数%\n",
    );
    write_lib(
        &base,
        "InjScopeA",
        "$引入 InjScopeC$\n\n[f]初始化\n.计数:0\n\n[公开函数]A计数\n%计数%\n\n//注入 InjScopeC.A\n[f]加\n.计数+:1\nA计数%计数%\n",
    );
    write_lib(
        &base,
        "InjScopeB",
        "$引入 InjScopeC$\n\n[f]初始化\n.计数:50\n\n[公开函数]测\n$InjScopeC.A.加$\n$InjScopeC.A.加$\nB计数%计数%\n",
    );
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 InjScopeA$\n$引入 InjScopeB$\n$引入 InjScopeC$\n\n[f]main\n$InjScopeB.测$\n$InjScopeA.A计数$\n%InjScopeC.计数%\n",
    );
    assert!(
        d.data.warnings.iter().all(|w| w.level != "error"),
        "unexpected errors: {:?}",
        d.data.warnings
    );
    let out = dic_run(&d, "main");
    println!("=== scope out: {out:?}");
    assert!(out.contains("A计数1"), "out: {out:?}");
    assert!(out.contains("A计数2"), "out: {out:?}");
    assert!(out.contains("B计数50"), "out: {out:?}");
    assert!(out.ends_with("2100"), "A 计数应为 2、B/C 计数应分别保持 50/100：{out:?}");
}

/// 注入目标不是库作用域函数列表时编译期报错。
#[test]
fn inject_target_must_be_func_list_var() {
    let _g = serial();
    let base = setup("bad");
    write_lib(
        &base,
        "InjBad",
        "\n[f]初始化\n.a:[]\n\n//@注入 a\n[f]a\nok\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 InjBad$\n\n[f]main\nok\n");
    let hit = d
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("JSON{函数}"));
    assert!(hit.is_some(), "expected func-list error, got: {:?}", d.data.warnings);
}

/// 注入记录随编译产物序列化 / 反序列化保留。
#[test]
fn injection_metadata_survives_serialization() {
    let _g = serial();
    let base = setup("ser");
    write_lib(
        &base,
        "InjSer",
        "\n[f]初始化\n.a=JSON{函数}\n\n//@注入 a\n[f]a\nok\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 InjSer$\n\n[f]main\nok\n");
    assert_eq!(d.data.injections.len(), 1);
    let bytes = nebula::runtime::dict::imports::marshal_build_value(&d.data).expect("序列化失败");
    let back = nebula::runtime::dict::imports::unmarshal_build_value(&bytes).expect("反序列化失败");
    assert_eq!(back.injections.len(), 1);
    assert!(matches!(
        &back.injections[0].target,
        nebula::runtime::core::model::InjectionTarget::Local { var, index } if var == "a" && index == "a"
    ));
    assert_eq!(back.injections[0].entry.trigger, "a");
}

/// 非库作用域无法用 `//@注入 变量名`。
#[test]
fn inject_local_target_requires_library_scope() {
    let d = NebulaDic::from_text(
        "t.n",
        "\n.a=JSON{函数}\n\n//@注入 a\n[f]a\nok\n\n[f]main\n$a.a$\n",
    );
    let hit = d
        .data
        .warnings
        .iter()
        .find(|w| w.level == "error" && w.text.contains("库作用域函数列表"));
    assert!(hit.is_some(), "expected library-scope error, got: {:?}", d.data.warnings);
}
