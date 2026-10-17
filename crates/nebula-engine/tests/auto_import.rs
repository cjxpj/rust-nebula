//! 自动引入库：引擎 / 插件**内嵌自带库**（`crates/nebula-engine/assets/lib/*.n`）在 `init()` 时
//! 注册为资源词库并自动引入，编译任何词库时其函数都自动并入，无需写 `$引入`。
//!
//! 用户自己的词库仍用显式 `$引入` 引入；本文件只覆盖「内置默认目录」这条链路。
//! 单独一个测试文件（进程级隔离），因为自动引入登记是进程全局状态。

use nebula_engine::imports::{auto_import_dirs, auto_import_funcs};
use nebula_engine::{dic_run, init, NebulaDic};

#[test]
fn builtin_lib_folder_is_auto_imported() {
    init();

    // 引擎自带库的函数进入清单（面板补全 / 积木也会看到）。
    let funcs = auto_import_funcs();
    assert!(
        funcs.iter().any(|(n, r)| n == "HTML编码" && r == "1"),
        "got {funcs:?}"
    );
    assert!(
        funcs.iter().any(|(n, r)| n == "复读" && r == "2"),
        "got {funcs:?}"
    );
    assert!(funcs.iter().any(|(n, _)| n == "MIME类型"), "got {funcs:?}");

    // 登记来源是内嵌资源词库（key 以 `@` 开头，如 `@lib/网页文本.n`）。
    let dirs = auto_import_dirs();
    assert!(dirs.iter().any(|d| d.starts_with("@lib/")), "got {dirs:?}");

    // 任何词库不写 `$引入` 也能直接调用自带库函数。
    let d = NebulaDic::from_text("t.n", "\nMain\n$HTML编码 a&b$|$复读 x 2$|$MIME类型 .png$\n");
    assert_eq!(dic_run(&d, "Main"), "a&amp;b|xx|image/png");
}

#[test]
fn dic_own_definition_wins_over_builtin_lib() {
    init();
    // 词库自身定义的同名函数优先于自动引入的自带库。
    let own = NebulaDic::from_text(
        "t.n",
        "\n[函数=1]HTML编码\n本地版 %参数1%\n\nMain\n$HTML编码 z$\n",
    );
    assert_eq!(dic_run(&own, "Main"), "本地版 z");
}

/// 自动引入库只导出 `[公开函数]`：`[函数]`（私有）既**不入公开清单**，也**不并入**任何词库。
#[test]
fn auto_import_hides_private_functions() {
    init();
    let dir = std::env::temp_dir().join(format!("nebula_autovis_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(
        dir.join("AutoVis.n"),
        "\n[公开函数=0]自动公开\n公开\n\n[函数=0]自动私有\n私有\n",
    )
    .unwrap();
    let n = nebula_engine::imports::add_auto_import_dir(&dir, "lib/AutoVis").unwrap_or(0);
    assert!(n >= 1, "应登记自动引入库");

    // 公开清单只含公开函数。
    let names: Vec<String> = auto_import_funcs().into_iter().map(|(n, _)| n).collect();
    assert!(names.iter().any(|n| n == "自动公开"), "got {names:?}");
    assert!(
        !names.iter().any(|n| n == "自动私有"),
        "私有函数不应入公开清单：{names:?}"
    );

    // 并入行为：公开可调用；私有不可（未并入 → 原样回显 `$...$`）。
    let d = NebulaDic::from_text("t.n", "\nMain\n$自动公开$|$自动私有$\n");
    assert_eq!(dic_run(&d, "Main"), "公开|$自动私有$");

    let _ = std::fs::remove_dir_all(&dir);
}
