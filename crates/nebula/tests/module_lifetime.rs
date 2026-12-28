//! S0/S2 模块与生命周期一致性测试（plan §3.4 边界 2）：
//! 库模块进程级单例、`clear_lib_init_done()` 重置边界、`$全局变量` 不随库重载清空。

use std::fs;
use std::sync::{Mutex, MutexGuard};

use nebula::runtime::dict::runner::clear_lib_init_done;
use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 搭建临时 app/pkg 布局并写一个带模块计数的库，返回 app 目录。
fn setup_lib(tag: &str, lib: &str) -> std::path::PathBuf {
    let app = std::env::temp_dir().join(format!(
        "nebula_modlife_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg").join(lib)).unwrap();
    fs::write(
        app.join("pkg").join(lib).join("main.n"),
        "\n[函数]词库信息\n名称:状态库\n\n[f]初始化\npub .计数:0\n\n[公开函数]自增\n.计数:$计算 %计数% + 1$\n%计数%\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&app.to_string_lossy());
    app
}

/// S-05 库模块是进程级单例：多个 NebulaDic 实例共享同一模块状态，`[f]初始化` 只跑一次。
#[test]
fn s05_library_module_is_process_singleton_across_dics() {
    let _g = serial();
    init();
    let lib = format!("状态库_{}", std::process::id());
    let app = setup_lib("shared", &lib);
    let inc = format!("*:$引入 {lib}$\n\n[f]main\n$自增$\n");
    let a = NebulaDic::from_text("a.n", &inc);
    let b = NebulaDic::from_text("b.n", &inc);
    assert_eq!(dic_run(&a, "main"), "1", "首次调用应初始化模块并自增");
    assert_eq!(dic_run(&b, "main"), "2", "另一个词库实例应看到同一模块状态");
    assert_eq!(dic_run(&a, "main"), "3");
    let _ = fs::remove_dir_all(&app);
}

/// S-05 `clear_lib_init_done()` 清空全部库模块与初始化门禁：旧词库句柄下次执行重新初始化模块。
#[test]
fn s05_clear_lib_init_done_resets_module_and_gate() {
    let _g = serial();
    init();
    let lib = format!("重置库_{}", std::process::id());
    let app = setup_lib("reset", &lib);
    let inc = format!("*:$引入 {lib}$\n\n[f]main\n$自增$\n");
    let a = NebulaDic::from_text("a.n", &inc);
    assert_eq!(dic_run(&a, "main"), "1");
    assert_eq!(dic_run(&a, "main"), "2");
    clear_lib_init_done();
    let fresh = NebulaDic::from_text("c.n", &inc);
    assert_eq!(
        dic_run(&fresh, "main"),
        "1",
        "清空后应重建模块并重新执行 [f]初始化"
    );
    // 旧词库句柄同样走新模块（模块以库名为键重建）。
    assert_eq!(dic_run(&a, "main"), "2");
    let _ = fs::remove_dir_all(&app);
}

/// S-05 `$全局变量` 进程级共享，不随 `clear_lib_init_done()` 清空。
#[test]
fn s05_global_vars_survive_lib_reset() {
    let _g = serial();
    init();
    let key = format!("生命周期探针_{}", std::process::id());
    let set = format!("\n[f]main\n$全局变量 {key} 初值$\n读=%{key}%\n");
    let out = dic_run(&NebulaDic::from_text("g1.n", &set), "main");
    assert!(out.contains("读=初值"), "全局变量应可直读: {out:?}");
    clear_lib_init_done();
    let read = format!("\n[f]main\n读=%{key}%\n");
    let after = dic_run(&NebulaDic::from_text("g2.n", &read), "main");
    assert!(
        after.contains("读=初值"),
        "全局变量不随库重载清空: {after:?}"
    );
}
