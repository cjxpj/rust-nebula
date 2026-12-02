use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use nebula::{dic_run, init, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!("nebula_{}_{}_{}", tag, std::process::id(), uniq));
    let _ = fs::create_dir_all(&p);
    p
}

/// 进程级共享应用数据目录（set_app_dir 只生效一次，故所有用例共用）。
fn app_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        init();
        let dir = temp_dir("funcvis");
        nebula::layout::set_app_dir(&dir.to_string_lossy());
        nebula::layout::set_program_dir(&dir.to_string_lossy());
        dir
    })
    .clone()
}

/// 在全局 pkg/<name>/main.n 写入一个库。
fn write_lib(name: &str, main: &str) {
    let _ = app_dir();
    let lib = nebula::layout::pkg_root().join(name);
    fs::create_dir_all(&lib).unwrap();
    fs::write(lib.join("main.n"), main).unwrap();
}

/// 显式 $引入：库整体并入（保证库内部调用不断链），但私有全局函数由运行时 owner 过滤， 引入方直接调用不命中。
#[test]
fn import_isolates_private_functions() {
    write_lib(
        "VisLib",
        "\n[函数]私有工具\n来自私有\n\n[公开函数]公开入口\n$私有工具$\n",
    );

    let d = NebulaDic::from_text("t.n", "*:$引入 VisLib$\n\n[f]main\n$公开入口$\n");
    assert_eq!(dic_run(&d, "main"), "来自私有");

    let d2 = NebulaDic::from_text("t.n", "*:$引入 VisLib$\n\n[f]main\n$私有工具$\n");
    assert_eq!(dic_run(&d2, "main"), "$私有工具$");

    assert!(
        d.data
            .warnings
            .iter()
            .all(|w| !w.text.contains("同名定义冲突")),
        "unexpected warnings: {:?}",
        d.data.warnings
    );
}

/// 库的类方法 → 调本库私有全局函数（类方法条目带 owner）。
#[test]
fn import_lib_class_method_calls_private() {
    write_lib(
        "VisClass",
        "\n[函数]私有工具\n来自私有\n\n[函数:工具类]调用\n$私有工具$\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 VisClass$\n\n[f]main\n$.工具类 调用$\n");
    assert_eq!(dic_run(&d, "main"), "来自私有");
}

/// 库的 [f]初始化（库初始化）→ 调本库私有全局函数（初始化词条带 owner）。
#[test]
fn import_lib_init_calls_private() {
    write_lib(
        "VisInit",
        "\n[函数]私有工具\n来自私有\n\n[f]初始化\n初始化$私有工具$\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 VisInit$\n\n[f]main\n正文\n");
    let out = dic_run(&d, "main");
    assert!(out.contains("初始化来自私有"), "got {out:?}");
    assert!(out.contains("正文"), "got {out:?}");
}

/// 两个不同的库各自定义同名私有函数 → 互不干扰（各自库内调用得到各自结果）。
#[test]
fn import_two_libs_same_private_name_isolated() {
    write_lib("LibA", "\n[函数]同名\nA私有\n\n[公开函数]入口A\n$同名$\n");
    write_lib("LibB", "\n[函数]同名\nB私有\n\n[公开函数]入口B\n$同名$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 LibA$\n*:$引入 LibB$\n\n[f]main\n$入口A$-$入口B$\n",
    );
    assert_eq!(dic_run(&d, "main"), "A私有-B私有");
}

/// E：库的私有函数与引入方自身同名 → 产生 1 条 warning（且 $同名$ 命中引入方自身定义）。
#[test]
fn import_warns_on_private_name_conflict() {
    write_lib("VisWarn", "\n[函数]私有工具\n来自库私有\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisWarn$\n\n[函数]私有工具\n来自自身\n\n[f]main\n$私有工具$\n",
    );
    assert_eq!(dic_run(&d, "main"), "来自自身");
    let n = d
        .data
        .warnings
        .iter()
        .filter(|w| w.text.contains("同名定义冲突"))
        .count();
    assert_eq!(n, 1, "warnings: {:?}", d.data.warnings);
}

/// [公开JSON] 结构体常量跨库可用：`$引入` 后其他库用 `@名称` 复制常量。
#[test]
fn public_json_struct_is_copyable_across_libs() {
    write_lib(
        "VisJsonPub",
        "\n[公开JSON]默认项\nid::home\ntitle::首页\n",
    );
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisJsonPub$\n\n[f]main\n体:@默认项\n%体%\n",
    );
    assert_eq!(
        dic_run(&d, "main"),
        "{\"id\":\"home\",\"title\":\"首页\"}"
    );
}

/// [公开JSON] 不生成同名构造函数：其他库 `$默认项$` 不命中。
#[test]
fn public_json_struct_has_no_ctor() {
    write_lib("VisJsonNoCtor", "\n[公开JSON]默认项\nid::home\n");
    let d = NebulaDic::from_text("t.n", "*:$引入 VisJsonNoCtor$\n\n[f]main\n$默认项$\n");
    assert_eq!(dic_run(&d, "main"), "$默认项$");
}

/// [JSON] 结构体仅本库可用，其他库 `$私有项$` 不命中。
#[test]
fn json_struct_is_private_across_libs() {
    write_lib("VisJsonPriv", "\n[JSON]私有项\nid::home\n");
    let d = NebulaDic::from_text("t.n", "*:$引入 VisJsonPriv$\n\n[f]main\n$私有项$\n");
    assert_eq!(dic_run(&d, "main"), "$私有项$");
}

/// 库内函数里的 `@结构体` 复制要能拿到本库常量（跨库调用时也一样）。
#[test]
fn json_struct_copy_works_inside_imported_lib() {
    write_lib(
        "VisCopy",
        "\n[JSON]数据\n值:1\n\n[公开函数]包 甲\n体:@数据\n体.甲:%甲%\n%体%\n",
    );
    write_lib("VisCopyUse", "\n*:$引入 VisCopy$\n\n[公开函数]取\n$包 乙$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisCopy$\n*:$引入 VisCopyUse$\n\n[f]main\n$取$\n",
    );
    assert_eq!(dic_run(&d, "main"), "{\"值\":1,\"甲\":\"乙\"}");
}

/// 常量正文只剩 `:=?` 时（常量是空对象）库内 `@结构体` 复制仍然可用。
#[test]
fn json_struct_copy_empty_constant_inside_lib() {
    write_lib(
        "VisEmpty",
        "\n[JSON]数据\n值:?\n\n[函数]数据 分组\n体:@数据\n体.分组:%分组%\n%体%\n\n[公开函数]取\na:[]\n$数据 %a%$\n",
    );
    write_lib("VisEmptyUse", "\n*:$引入 VisEmpty$\n\n[公开函数]调\n$取$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisEmpty$\n*:$引入 VisEmptyUse$\n\n[f]main\n$调$\n",
    );
    assert_eq!(dic_run(&d, "main"), "{\"分组\":[]}");
}

/// 先写函数、后写 `[JSON]` 常量时，函数里的 `@结构体` 也能拿到常量。
#[test]
fn json_struct_copy_declared_after_function() {
    write_lib(
        "VisAfter",
        "\n[公开函数]包 甲\n体:@数据\n体.甲:%甲%\n%体%\n\n[JSON]数据\n值:?\n",
    );
    write_lib("VisAfterUse", "\n*:$引入 VisAfter$\n\n[公开函数]取\n$包 乙$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisAfter$\n*:$引入 VisAfterUse$\n\n[f]main\n$取$\n",
    );
    assert_eq!(dic_run(&d, "main"), "{\"甲\":\"乙\"}");
}

/// `@结构体` 复制后用 `$JSON设置` 逐字段写入。
#[test]
fn json_struct_copy_then_json_store() {
    write_lib(
        "VisStore",
        "\n[JSON]数据\n值:?\n\n[公开函数]包 甲\n体:@数据\n体:$JSON设置 %体% 甲 %甲%$\n%体%\n",
    );
    write_lib("VisStoreUse", "\n*:$引入 VisStore$\n\n[公开函数]取\n$包 乙$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisStore$\n*:$引入 VisStoreUse$\n\n[f]main\n$取$\n",
    );
    assert_eq!(dic_run(&d, "main"), "{\"甲\":\"乙\"}");
}

/// `[公开函数]主名|额外名` 的额外名字仍是公开函数，可被引入方调用。
#[test]
fn multi_name_public_function_stays_public() {
    write_lib(
        "VisMulti",
        "\n[公开函数]公开入口|公开别名\n来自公开\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 VisMulti$\n\n[f]main\n$公开别名$\n");
    assert_eq!(dic_run(&d, "main"), "来自公开");
}

/// `[函数]主名|额外名` 的额外名字仍带库 owner：库内可用，引入方直接调用不命中。
#[test]
fn multi_name_private_function_stays_owned() {
    write_lib(
        "VisMultiPriv",
        "\n[函数]私有主名|私有别名\n来自私有\n\n[公开函数]取\n$私有别名$\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 VisMultiPriv$\n\n[f]main\n$取$\n");
    assert_eq!(dic_run(&d, "main"), "来自私有");

    let d2 = NebulaDic::from_text("t.n", "*:$引入 VisMultiPriv$\n\n[f]main\n$私有别名$\n");
    assert_eq!(dic_run(&d2, "main"), "$私有别名$");
}
