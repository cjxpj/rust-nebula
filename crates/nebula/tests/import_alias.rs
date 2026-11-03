use std::path::PathBuf;
use std::sync::Mutex;

use nebula::{dic_run, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula_alias_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn alias_calls_library_function_as_member() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("member");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir_all(private.join("lib")).unwrap();
    std::fs::write(private.join("lib").join("main.n"), "\n[公开函数]问候\n来自别名\n").unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "工具:$引入 lib$\n\n[f]main\n$工具.问候$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "来自别名");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn alias_passes_arguments() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("args");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir_all(private.join("lib")).unwrap();
    std::fs::write(
        private.join("lib").join("main.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "工具:$引入 lib$\n\n[f]main\n$工具.加法 2 3$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "5");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 不写值的 `$引入 目标$`：函数照常并入，同时用目标末段绑定模块名。
#[test]
fn plain_import_binds_library_name() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("auto_member");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir_all(private.join("工具")).unwrap();
    std::fs::write(
        private.join("工具").join("main.n"),
        "\n[公开函数]问候\n来自自动模块\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(
        &main,
        "$引入 工具$\n\n[f]main\n甲:$工具.问候$\n乙:$问候$\n%甲%|%乙%\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "来自自动模块|来自自动模块");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子包目录同样按末段绑定：`$引入 作者/库/配置$` 后可直接 `$配置.函数$`。
#[test]
fn plain_import_binds_subpackage_name() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("auto_sub");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(private.join("配置")).unwrap();
    std::fs::write(
        private.join("配置").join("main.n"),
        "\n[公开函数]根\nprivate/demo\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "$引入 配置$\n\n[f]main\n$配置.根$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "private/demo");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn removed_alias_syntax_reports_diagnostic_before_import() {
    let warns = nebula::runner::check_dic("t.n", "$引入 missing 为 工具$\n\n[f]main\nx\n").unwrap();
    assert!(
        warns.iter().any(|w| {
            w.code == nebula::diagnostic::code::MODULE_ALIAS && w.text.contains("已移除")
        }),
        "warnings were {warns:?}"
    );
}

/// 散落的 `.n` 不再作为库，单文件引入被拒绝。
#[test]
fn single_file_import_without_suffix_is_rejected() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("no_suffix_wild");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(
        private.join("lib.n"),
        "\n[公开函数]问候\n来自单文件\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "$引入 lib$\n\n[f]main\n$问候$\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "warnings were {:?}",
        d.data.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 散落 `.n` 不能赋予值；`为 别名` 语法已移除。
#[test]
fn single_file_import_without_suffix_rejects_value_forms() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("no_suffix_value");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("lib.n"), "\n[公开函数]问候\n来自单文件\n").unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "工具:$引入 lib$\n\n[f]main\nx\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "warnings were {:?}",
        d.data.warnings
    );
    std::fs::write(&main, "$引入 lib 为 工具$\n\n[f]main\nx\n").unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert!(
        d.data.warnings.iter().any(|w| {
            w.code == nebula::diagnostic::code::MODULE_ALIAS && w.text.contains("已移除")
        }),
        "warnings were {:?}",
        d.data.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 多个库引入：各自的 `[f]初始化` 都并入同一块，按顺序一起执行。
#[test]
fn single_file_inits_share_one_block() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("init_block");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(private.join("甲")).unwrap();
    std::fs::create_dir_all(private.join("乙")).unwrap();
    std::fs::write(
        private.join("甲").join("main.n"),
        "\n[f]初始化\n甲值:一号\n\n[公开函数]说甲\n%甲值%\n",
    )
    .unwrap();
    std::fs::write(
        private.join("乙").join("main.n"),
        "\n[f]初始化\n乙值:二号\n\n[公开函数]说乙\n%乙值%\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(
        &main,
        "$引入 甲$\n$引入 乙$\n\n[f]main\n$说甲$|$说乙$\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert!(d.data.warnings.is_empty(), "{:?}", d.data.warnings);
    assert_eq!(dic_run(&d, "main"), "一号|二号");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 单文件引入已移除；`为 别名` 语法已移除。
#[test]
fn single_file_import_is_rejected() {
    let warns = nebula::runner::check_dic("t.n", "工具:$引入 lib.n$\n\n[f]main\nx\n").unwrap();
    assert!(
        warns.iter().any(|w| {
            w.level == "error" && w.text.contains("不再支持单文件")
        }),
        "warnings were {warns:?}"
    );
    let warns = nebula::runner::check_dic("t.n", "$引入 lib.n 为 工具$\n\n[f]main\nx\n").unwrap();
    assert!(
        warns.iter().any(|w| {
            w.code == nebula::diagnostic::code::MODULE_ALIAS && w.text.contains("已移除")
        }),
        "warnings were {warns:?}"
    );
}

/// `$引用 模块.函数$` 取到的函数值可以继续调用。
#[test]
fn dot_reference_works_with_alias() {
    let _guard = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = temp_dir("ns_ref");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let private = dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir_all(private.join("lib")).unwrap();
    std::fs::write(
        private.join("lib").join("main.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(
        &main,
        "工具:$引入 lib$\n\n[f]main\n回调:$引用 工具.加法$\n$%回调% 4 5$\n",
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "9");
    let _ = std::fs::remove_dir_all(&dir);
}
