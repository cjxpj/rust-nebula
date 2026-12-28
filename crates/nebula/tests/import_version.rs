//! 版本约束引入（`$引入 库名@^1.2$`）：离线只读 `nebula.lock` 校验，不联网。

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
        "nebula_import_version_{}_{}_{}",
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

fn setup(tag: &str, lib_version: &str) -> PathBuf {
    let dir = temp_dir(tag);
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    let pkg = dir.join("pkg").join("工具");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("nebula.ini"),
        format!(
            "名称 = 工具\n版本 = {lib_version}\n地址 = github.com/acme/tools/工具\n"
        ),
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

fn write_lock(dir: &Path, version: &str) {
    fs::write(
        dir.join("nebula.lock"),
        format!(
            "version = 1\nengine_adapter = 7\n\n[packages.\"工具\"]\nversion = \"{version}\"\nsource = \"git\"\naddress = \"github.com/acme/tools/工具\"\nchecksum = \"sha256:demo\"\ndependencies = []\npath = \"pkg/工具\"\n"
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

fn errors(dir: &Path, src: &str) -> Vec<(String, String)> {
    let main = dir.join("private").join("main.n");
    fs::write(&main, src).unwrap();
    check_dic(main.to_str().unwrap(), src)
        .expect("编译应成功")
        .into_iter()
        .filter(|w| w.level == "error")
        .map(|w| (w.code, w.text))
        .collect()
}

/// 满足约束：`工具@^1.2` 读锁校验通过并按模块绑定。
#[test]
fn constrained_import_matches_lock() {
    let _g = serial();
    let dir = setup("ok", "1.2.0");
    write_project(&dir, "\"工具\" = \"^1.2\"\n");
    write_lock(&dir, "1.2.0");
    let out = run_main(
        &dir,
        "$引入 工具@^1.2$\n\n[f]main\n$工具.问候$\n",
    );
    assert_eq!(out, "来自工具");
    // 显式别名同样生效。
    let out = run_main(
        &dir,
        "别:$引入 工具@1.2.0$\n\n[f]main\n$别.问候$\n",
    );
    assert_eq!(out, "来自工具");
    let _ = fs::remove_dir_all(&dir);
}

/// 锁中版本不满足约束：报错并提示 `np install`，不联网。
#[test]
fn constrained_import_unsatisfied_reports_hint() {
    let _g = serial();
    let dir = setup("unsat", "1.2.0");
    write_project(&dir, "\"工具\" = \"^2.0\"\n");
    write_lock(&dir, "1.2.0");
    let ws = errors(&dir, "$引入 工具@^2.0$\n\n[f]main\n1\n");
    assert!(
        ws.iter().any(|(_, t)| t.contains("不满足版本约束") && t.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 缺少锁文件：版本约束引入报错并提示 `np install`。
#[test]
fn constrained_import_missing_lock_reports_hint() {
    let _g = serial();
    let dir = setup("nolock", "1.2.0");
    write_project(&dir, "\"工具\" = \"^1.2\"\n");
    let ws = errors(&dir, "$引入 工具@^1.2$\n\n[f]main\n1\n");
    assert!(
        ws.iter().any(|(_, t)| t.contains("nebula.lock") && t.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 锁里没有该库记录：报错并提示 `np install`。
#[test]
fn constrained_import_missing_lock_entry_reports_hint() {
    let _g = serial();
    let dir = setup("noentry", "1.2.0");
    write_project(&dir, "\"工具\" = \"^1.2\"\n");
    fs::write(dir.join("nebula.lock"), "version = 1\n").unwrap();
    let ws = errors(&dir, "$引入 工具@^1.2$\n\n[f]main\n1\n");
    assert!(
        ws.iter()
            .any(|(_, t)| t.contains("没有库「工具」的版本记录") && t.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 本地库版本与锁不一致：报错提示重新安装。
#[test]
fn constrained_import_local_version_diverges_from_lock() {
    let _g = serial();
    let dir = setup("diverge", "1.3.0");
    write_project(&dir, "\"工具\" = \"^1.2\"\n");
    write_lock(&dir, "1.2.0");
    let ws = errors(&dir, "$引入 工具@^1.2$\n\n[f]main\n1\n");
    assert!(
        ws.iter().any(|(_, t)| t.contains("与 nebula.lock 锁定版本") && t.contains("np install")),
        "{ws:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 无版本约束的旧写法不受锁缺失影响（纯本地库放行）。
#[test]
fn plain_import_without_lock_stays_lenient() {
    let _g = serial();
    let dir = setup("legacy", "1.2.0");
    let out = run_main(&dir, "$引入 工具$\n\n[f]main\n$工具.问候$\n");
    assert_eq!(out, "来自工具");
    let _ = fs::remove_dir_all(&dir);
}
