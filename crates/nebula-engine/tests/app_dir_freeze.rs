//! 数据目录冻结（方案 1）：`$设置工作目录$` 把「应用数据目录」冻结为切换后的**绝对目录**，
//! 之后即使再切换工作目录，`$引入` / 库 / 编译缓存等以数据目录为基准的路径也保持不变
//! （宿主已下发数据目录时以其为准，[`layout::set_app_dir`] 只允许生效一次）。
//!
//! 单独一个测试文件做进程级隔离：本用例会 `chdir` 并写入进程级全局状态。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula_engine::{dic_run, init, NebulaDic};

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_engine_test_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::create_dir_all(&d);
    d
}

/// 路径比较（Windows 大小写不敏感；统一成 `/` 分隔）。
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_string();
    let (a, b) = (norm(a), norm(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// 执行 `$设置工作目录 <目录>$`（内置函数：切 cwd + 冻结数据目录）。
fn set_working_dir(dir: &PathBuf) {
    let src = format!(
        "\nMain\n$设置工作目录 {}$\n",
        dir.to_string_lossy().replace('\\', "/")
    );
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "Main");
}

#[test]
fn set_working_dir_freezes_data_dir() {
    init();
    // 宿主下发（环境变量）会优先于 `$设置工作目录$` 的冻结：本用例测「未下发」这条链路，先清掉。
    std::env::remove_var("NEBULA_APP_DIR");
    let base = temp_dir("appdirfreeze");
    let data = base.join("data");
    // 库：`<数据目录>/package/MyLib/main.n`。
    // 库对外暴露的函数须写 `[公开函数]`（`[函数]` 为本词库私有，`$引入` 不外泄）。
    let lib = data.join("package").join("MyLib");
    fs::create_dir_all(&lib).unwrap();
    fs::write(lib.join("main.n"), "\n[公开函数=0]问好\n来自 数据目录\n").unwrap();

    // ① 尚未确定时，数据目录跟随进程当前工作目录。
    let before = nebula_engine::layout::app_dir();
    assert!(!before.is_empty());

    // ② `$设置工作目录 <数据目录>$` → 数据目录冻结为切换后的绝对路径。
    set_working_dir(&data);
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &data.to_string_lossy()),
        "设置工作目录后数据目录应冻结为该绝对路径：{}",
        nebula_engine::layout::app_dir()
    );

    // ③ 再切到别处：数据目录不变，`$引入 <库名>$` 仍命中冻结数据目录下的库。
    let other = base.join("other");
    fs::create_dir_all(&other).unwrap();
    set_working_dir(&other);
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &data.to_string_lossy()),
        "数据目录不应随工作目录漂移：{}",
        nebula_engine::layout::app_dir()
    );
    let d = NebulaDic::from_text("private/x.n", "$引入 MyLib$\n\nMain\n$问好$\n");
    assert_eq!(
        dic_run(&d, "Main"),
        "来自 数据目录",
        "引入应仍以冻结的数据目录为基准（库目录 package/）"
    );

    // ④ 冻结后 `set_app_dir` 不再生效（宿主应在启动时下发一次）。
    nebula_engine::layout::set_app_dir(&other.to_string_lossy());
    assert!(
        same_path(&nebula_engine::layout::app_dir(), &data.to_string_lossy()),
        "set_app_dir 只允许生效一次：{}",
        nebula_engine::layout::app_dir()
    );

    let _ = fs::remove_dir_all(&base);
}
