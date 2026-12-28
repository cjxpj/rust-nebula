//! 锁映射（完整地址 / 项目依赖）、未声明依赖诊断与 URL 拒绝：全程离线、不联网。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use nebula::runtime::dict::runner::check_dic;
use nebula::{dic_run, init, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    APP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_import_lock_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const ADDRESS: &str = "github.com/acme/tools/工具";

fn setup(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    let pkg = dir.join("pkg").join("工具");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("nebula.ini"),
        format!("名称 = 工具\n版本 = 1.2.0\n地址 = {ADDRESS}\n"),
    )
    .unwrap();
    fs::write(pkg.join("main.n"), "\n[公开函数]问候\n来自工具\n").unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();
    dir
}

fn write_project(dir: &Path, deps: &str) {
    fs::write(
        dir.join("nebula.toml"),
        format!(
            "[package]\nname = \"演示项目\"\nversion = \"0.1.0\"\nkind = \"app\"\n\n[dependencies]\n{deps}"
        ),
    )
    .unwrap();
}

fn write_lock(dir: &Path, address: &str) {
    fs::write(
        dir.join("nebula.lock"),
        format!(
            "version = 1\nengine_adapter = 7\n\n[packages.\"工具\"]\nversion = \"1.2.0\"\nsource = \"git\"\naddress = \"{address}\"\nchecksum = \"sha256:demo\"\ndependencies = []\npath = \"pkg/工具\"\n"
        ),
    )
    .unwrap();
}

fn run_main(dir: &Path, src: &str) -> String {
    let main = dir.join("private").join("main.n");
    fs::write(&main, src).unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).expect("编译应成功");
    dic_run(&d, "main")
}

fn diagnostics(dir: &Path, src: &str) -> Vec<nebula::runtime::core::model::BuildWarning> {
    let main = dir.join("private").join("main.n");
    fs::write(&main, src).unwrap();
    check_dic(main.to_str().unwrap(), src).expect("编译应成功")
}

/// 完整地址经锁映射到本地库（仅锁、无清单也可解析）。
#[test]
fn full_address_import_resolves_via_lock() {
    let _g = serial();
    let dir = setup("address_ok");
    write_lock(&dir, ADDRESS);
    let out = run_main(
        &dir,
        &format!("$引入 {ADDRESS}$\n\n[f]main\n$工具.问候$\n"),
    );
    assert_eq!(out, "来自工具");
    let _ = fs::remove_dir_all(&dir);
}

/// 完整地址引入缺少锁文件：明确报错并提示 `np install`。
#[test]
fn full_address_import_requires_lock() {
    let _g = serial();
    let dir = setup("address_nolock");
    let ws = diagnostics(
        &dir,
        &format!("$引入 {ADDRESS}$\n\n[f]main\n1\n"),
    );
    assert!(
        ws.iter().any(|w| w.level == "error"
            && w.text.contains("nebula.lock")
            && w.text.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 锁存在但没有该地址的映射：明确报错。
#[test]
fn full_address_import_without_mapping_reports_error() {
    let _g = serial();
    let dir = setup("address_nomap");
    fs::write(dir.join("nebula.lock"), "version = 1\n").unwrap();
    let ws = diagnostics(
        &dir,
        &format!("$引入 {ADDRESS}$\n\n[f]main\n1\n"),
    );
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("没有地址") && w.text.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 项目清单的 `path` 依赖映射到本地库，并按依赖别名绑定模块。
#[test]
fn project_path_dependency_maps_to_local_lib() {
    let _g = serial();
    let dir = setup("path_dep");
    write_project(&dir, "\"本地模块\" = { path = \"pkg/工具\", version = \"*\" }\n");
    let out = run_main(
        &dir,
        "$引入 本地模块$\n\n[f]main\n$本地模块.问候$\n",
    );
    assert_eq!(out, "来自工具");
    let _ = fs::remove_dir_all(&dir);
}

/// 清单已声明依赖：不报未声明告警。
#[test]
fn declared_dependency_has_no_warning() {
    let _g = serial();
    let dir = setup("declared");
    write_project(&dir, "\"工具\" = \"^1.0\"\n");
    let ws = diagnostics(&dir, "$引入 工具$\n\n[f]main\n1\n");
    assert!(
        !ws.iter().any(|w| w.text.contains("未在清单声明")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 清单存在但未声明本地依赖：警告并放行（开发模式宽限本地 `pkg/` 库）。
#[test]
fn undeclared_local_dependency_warns_but_works() {
    let _g = serial();
    let dir = setup("undeclared_local");
    write_project(&dir, "");
    let ws = diagnostics(&dir, "$引入 工具$\n\n[f]main\n1\n");
    let warn = ws
        .iter()
        .find(|w| w.text.contains("未在清单声明"))
        .unwrap_or_else(|| panic!("应有未声明依赖警告：{ws:?}"));
    assert_eq!(warn.level, "warning");
    assert!(warn.text.contains("np add 工具"), "{}", warn.text);
    let out = run_main(&dir, "$引入 工具$\n\n[f]main\n$工具.问候$\n");
    assert_eq!(out, "来自工具");
    let _ = fs::remove_dir_all(&dir);
}

/// 未声明的远程地址依赖：硬错误（阻止隐式依赖传递），并提示 `np add`。
#[test]
fn undeclared_remote_dependency_is_error() {
    let _g = serial();
    let dir = setup("undeclared_remote");
    write_project(&dir, "");
    write_lock(&dir, ADDRESS);
    let ws = diagnostics(
        &dir,
        &format!("$引入 {ADDRESS}$\n\n[f]main\n1\n"),
    );
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("未声明的远程依赖") && w.text.contains("np add")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 旧 `nebula.ini` 清单保持宽松：不做未声明依赖诊断。
#[test]
fn legacy_ini_project_stays_lenient() {
    let _g = serial();
    let dir = setup("legacy_ini");
    fs::write(dir.join("nebula.ini"), "名称 = 旧项目\n版本 = 1.0.0\n").unwrap();
    let ws = diagnostics(&dir, "$引入 工具$\n\n[f]main\n1\n");
    assert!(
        !ws.iter()
            .any(|w| w.text.contains("未在清单声明") || w.text.contains("未声明的远程依赖")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// `https://` 仍报「不支持 URL 引入」，且提示 np 修复。
#[test]
fn https_import_still_rejected() {
    let _g = serial();
    let dir = setup("https");
    let ws = diagnostics(&dir, "$引入 https://example.com/x.zip$\n\n[f]main\n1\n");
    assert!(
        ws.iter().any(|w| w.level == "error" && w.text.contains("不支持 URL 引入")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}
