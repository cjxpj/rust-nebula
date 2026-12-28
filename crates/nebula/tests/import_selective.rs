//! 选择性引入（`甲,乙:$引入 库名$`）：只把点名的公开符号暴露给引入方。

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
        "nebula_import_selective_{}_{}_{}",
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

fn setup(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    let pkg = dir.join("pkg").join("工具");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("nebula.ini"),
        "名称 = 工具\n版本 = 1.0.0\n",
    )
    .unwrap();
    fs::write(
        pkg.join("main.n"),
        "\n[公开函数]问候\n$辅助$\n\n[公开函数]再见\n来自再见\n\n[公开函数]辅助\n来自辅助\n\n[函数]私有\n来自私有\n",
    )
    .unwrap();
    fs::create_dir_all(dir.join("private")).unwrap();
    dir
}

fn run_main(dir: &Path, src: &str) -> String {
    let main = dir.join("private").join("main.n");
    fs::write(&main, src).unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).expect("编译应成功");
    dic_run(&d, "main")
}

/// 只列出两个公开符号：点名的可裸名调用，未点名的公开符号不可见；库内互调仍正常。
#[test]
fn selective_import_exposes_only_listed_symbols() {
    let _g = serial();
    let dir = setup("select");
    let out = run_main(
        &dir,
        "问候,再见:$引入 工具$\n\n[f]main\n甲:$问候$\n乙:$再见$\n丙:$辅助$\n%甲%|%乙%|%丙%\n",
    );
    assert_eq!(out, "来自辅助|来自再见|$辅助$");
    let _ = fs::remove_dir_all(&dir);
}

/// 不含逗号仍是别名语义：`别名:$引入 库名$` 只绑定模块名。
#[test]
fn alias_without_comma_keeps_module_semantics() {
    let _g = serial();
    let dir = setup("alias");
    let out = run_main(
        &dir,
        "工具:$引入 工具$\n\n[f]main\n甲:$工具.再见$\n乙:$再见$\n%甲%|%乙%\n",
    );
    assert_eq!(out, "来自再见|$再见$");
    let _ = fs::remove_dir_all(&dir);
}

/// `*:` 平铺全部公开符号的已有语义不受影响。
#[test]
fn star_import_still_flattens_all() {
    let _g = serial();
    let dir = setup("star");
    let out = run_main(
        &dir,
        "*:$引入 工具$\n\n[f]main\n甲:$再见$\n乙:$问候$\n%甲%|%乙%\n",
    );
    assert_eq!(out, "来自再见|来自辅助");
    let _ = fs::remove_dir_all(&dir);
}

/// 符号列表里有库中不存在的公开符号：给出警告但不阻断其它符号。
#[test]
fn selective_import_warns_missing_symbol() {
    let _g = serial();
    let dir = setup("missing");
    let main = dir.join("private").join("main.n");
    let src = "再见,不存在:$引入 工具$\n\n[f]main\n$再见$\n";
    fs::write(&main, src).unwrap();
    let ws = check_dic(main.to_str().unwrap(), src).expect("编译应成功");
    let warn = ws
        .iter()
        .find(|w| w.text.contains("找不到公开符号"))
        .unwrap_or_else(|| panic!("应有缺失符号警告：{ws:?}"));
    assert_eq!(warn.level, "warning");
    assert!(warn.text.contains("不存在"), "{}", warn.text);
    let d = NebulaDic::from_file(main.to_str().unwrap()).expect("编译应成功");
    assert_eq!(dic_run(&d, "main"), "来自再见");
    let _ = fs::remove_dir_all(&dir);
}
