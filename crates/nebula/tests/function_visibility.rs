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
        nebula::base::paths::set_app_dir(&dir.to_string_lossy());
        nebula::base::paths::set_program_dir(&dir.to_string_lossy());
        dir
    })
    .clone()
}

/// 在全局 pkg/<name>/main.n 写入一个库。
fn write_lib(name: &str, main: &str) {
    let _ = app_dir();
    let lib = nebula::base::paths::pkg_root().join(name);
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
        "\n[公开JSON]默认项\nid=文本:home\ntitle=文本:首页\n",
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
    write_lib("VisJsonNoCtor", "\n[公开JSON]默认项\nid=文本:home\n");
    let d = NebulaDic::from_text("t.n", "*:$引入 VisJsonNoCtor$\n\n[f]main\n$默认项$\n");
    assert_eq!(dic_run(&d, "main"), "$默认项$");
}

/// [JSON] 结构体仅本库可用，其他库 `$私有项$` 不命中。
#[test]
fn json_struct_is_private_across_libs() {
    write_lib("VisJsonPriv", "\n[JSON]私有项\nid=文本:home\n");
    let d = NebulaDic::from_text("t.n", "*:$引入 VisJsonPriv$\n\n[f]main\n$私有项$\n");
    assert_eq!(dic_run(&d, "main"), "$私有项$");
}

/// 私有 [JSON] 的字段元数据同样按库隔离：别的库引入后不合并，`@名 参数` 用不到别库字段。
#[test]
fn private_json_fields_stay_in_own_lib() {
    write_lib("VisFieldsA", "\n[JSON]私有数据\n甲=文本:x\n");
    write_lib("VisFieldsB", "*:$引入 VisFieldsA$\n\n[公开函数]调\n甲\n");
    let path = nebula::base::paths::pkg_root().join("VisFieldsB").join("main.n");
    let d = NebulaDic::from_file(&path.to_string_lossy()).expect("加载库失败");
    assert!(
        !d.data.json_fields.contains_key("私有数据"),
        "别库私有结构体字段不应进入本库：{:?}",
        d.data.json_fields.keys().collect::<Vec<_>>()
    );
}

/// 同库子包的结构体照旧合并字段元数据（库内不是跨库）。
#[test]
fn subpackage_json_fields_stay_in_own_lib() {
    write_lib("VisFieldsSub/数据结构", "\n[JSON]内部数据\n甲=文本:x\n");
    write_lib("VisFieldsSub", "$引入 @/数据结构$\n\n[公开函数]调\n甲\n");
    let path = nebula::base::paths::pkg_root()
        .join("VisFieldsSub")
        .join("main.n");
    let d = NebulaDic::from_file(&path.to_string_lossy()).expect("加载库失败");
    assert!(
        d.data.json_fields.contains_key("内部数据"),
        "同库子包结构体字段应合并：{:?}",
        d.data.json_fields.keys().collect::<Vec<_>>()
    );
}

/// 跨库只有 [公开JSON] 的字段元数据随正文一起合并。
#[test]
fn public_json_fields_merge_across_libs() {
    write_lib("VisFieldsPub", "\n[公开JSON]公开数据\n甲=文本:x\n");
    write_lib("VisFieldsUse", "*:$引入 VisFieldsPub$\n\n[公开函数]调\n甲\n");
    let path = nebula::base::paths::pkg_root().join("VisFieldsUse").join("main.n");
    let d = NebulaDic::from_file(&path.to_string_lossy()).expect("加载库失败");
    assert!(
        d.data.json_fields.contains_key("公开数据"),
        "公开结构体字段应跨库合并：{:?}",
        d.data.json_fields.keys().collect::<Vec<_>>()
    );
}

/// 库内函数里的 `@结构体` 复制要能拿到本库常量（跨库调用时也一样）。
#[test]
fn json_struct_copy_works_inside_imported_lib() {
    write_lib(
        "VisCopy",
        "\n[JSON]数据\n值:1\n甲=?\n\n[公开函数]包 甲\n体:@数据\n体.甲:%甲%\n%体%\n",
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
        "\n[JSON]数据\n值=?\n分组=?\n\n[函数]数据 分组\n体:@数据\n体.分组:%分组%\n%体%\n\n[公开函数]取\na:[]\n$数据 %a%$\n",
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
        "\n[公开函数]包 甲\n体:@数据\n体.甲:%甲%\n%体%\n\n[JSON]数据\n值=?\n甲=?\n",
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
        "\n[JSON]数据\n值=?\n甲=?\n\n[公开函数]包 甲\n体:@数据\n体:$JSON设置 %体% 甲 %甲%$\n%体%\n",
    );
    write_lib("VisStoreUse", "\n*:$引入 VisStore$\n\n[公开函数]取\n$包 乙$\n");
    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisStore$\n*:$引入 VisStoreUse$\n\n[f]main\n$取$\n",
    );
    assert_eq!(dic_run(&d, "main"), "{\"甲\":\"乙\"}");
}

/// `%函数@名%` 与 `$名$` 同一套可见性：引入方拿不到库的私有函数指针。
#[test]
fn function_pointer_respects_private_visibility() {
    write_lib(
        "VisPtr",
        "\n[函数]私有工具 值\n来自私有%值%\n\n[公开函数]取\n回:%函数@私有工具%\n$回 9$\n",
    );

    // 库内：公开函数取私有函数指针并调用，正常。
    let d = NebulaDic::from_text("t.n", "*:$引入 VisPtr$\n\n[f]main\n$取$\n");
    assert_eq!(dic_run(&d, "main"), "来自私有9");

    // 引入方：同名的私有函数指针取不到，调用保持原样。
    let d2 = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisPtr$\n\n[f]main\n回:%函数@私有工具%\n$回 9$\n",
    );
    assert_eq!(dic_run(&d2, "main"), "$回 9$");
}

/// 库内 `%函数@名%` 与匿名函数框交给高阶函数 / 回调执行时仍保留所属库，
/// 能继续调用同库私有函数（WS 函数值回调走的也是这条路径）。
#[test]
fn function_value_callback_keeps_library_owner() {
    write_lib(
        "VisCb",
        "\n[函数]私有工具 值\n来自私有%值%\n\n[公开函数]取\n回:%函数@私有工具%\n甲:$数组映射 [9] %回%$\n框:[函数]\n    $私有工具 %参数1%$\n结束\n乙:$数组映射 [9] %框%$\n%甲%|%乙%\n",
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 VisCb$\n\n[f]main\n$取$\n");
    let out = dic_run(&d, "main");
    assert!(
        out.contains("来自私有9") && !out.contains("$私有工具") && out.contains('|'),
        "库内函数值回调应能调用同库私有函数，实际输出：{out:?}"
    );
}

/// `//@注册 类.方法` 保持原函数可见性：`[函数]` 注册来的方法不被引入方调用。
#[test]
fn registered_static_keeps_private_visibility() {
    write_lib(
        "VisStatic",
        "\n[函数:商店]new\n商店.名:默认\n\n//@注册 商店.加价\n[函数]加价 值\n价格%值%\n\n[公开函数]取\n$商店.加价 5$\n",
    );

    let d = NebulaDic::from_text("t.n", "*:$引入 VisStatic$\n\n[f]main\n$取$\n");
    assert_eq!(dic_run(&d, "main"), "价格5");

    let d2 = NebulaDic::from_text(
        "t.n",
        "*:$引入 VisStatic$\n\n[f]main\n$商店.加价 5$\n",
    );
    assert_eq!(dic_run(&d2, "main"), "$商店.加价 5$");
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

/// 引入方函数值被库回调时，仍能访问引入方的根作用域（模块对象与初始化变量）。
#[test]
fn library_callback_keeps_importer_root_scope() {
    write_lib(
        "VisCbRoot",
        "\n[公开函数]取值\n库值\n\n[公开函数]调用 处理值\n$处理值$\n",
    );
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 VisCbRoot$\n\n[f]初始化\n计数:7\n\n[f]main\n$VisCbRoot.调用 %函数@回调%$\n\n[函数]回调\n值:$VisCbRoot.取值$\n回调%计数%:%值%\n",
    );
    let out = dic_run(&d, "main");
    assert!(out.contains("回调7:库值"), "回调应保留调用方根作用域：{out:?}");
}
