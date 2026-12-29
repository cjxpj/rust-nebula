//! 目录按词库包整体编译：目录下全部顶层 .n 共享命名空间（目录即包，无固定入口文件）；
//! `.` / `_` 开头的文件保持独立执行入口。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_package_dir_{}_{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn setup(base: &Path) {
    std::fs::create_dir_all(base.join("data")).unwrap();
    nebula::base::paths::set_app_dir(&base.join("data").to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    init();
}

#[test]
fn subpackage_merges_sibling_dics() {
    let _g = serial();
    let base = temp_dir("sub");
    setup(&base);
    let lib = base.join("pkg").join("演示库");
    std::fs::create_dir_all(lib.join("子包")).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 演示库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "*:$引入 @/子包$\n\n[公开函数]入口\n$甲$|$乙$\n",
    )
    .unwrap();
    std::fs::write(lib.join("子包").join("main.n"), "\n[公开函数]甲\n来自 main\n").unwrap();
    // 兄弟文件的头部也是包头部：值应跨文件可见（全部头部按包语义执行）。
    std::fs::write(
        lib.join("子包").join("乙.n"),
        "值:兄弟头\n\n[公开函数]乙\n来自 兄弟 %值%\n",
    )
    .unwrap();
    std::fs::write(lib.join("子包").join("_数据.n"), "\n[公开函数]丙\n不该加载\n").unwrap();
    // 独立入口目录不参与包合并：可以放路由 / 面板等单独执行的词库。
    std::fs::create_dir_all(lib.join("子包").join("入口")).unwrap();
    std::fs::write(
        lib.join("子包").join("入口").join("面板.n"),
        "\n[公开函数]丁\n独立入口\n",
    )
    .unwrap();

    let d = NebulaDic::from_text("t.n", "*:$引入 演示库$\n\n[f]main\n$入口$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 main|来自 兄弟 兄弟头",
        "子包目录应并入同目录全部顶层 .n 并执行各自头部"
    );

    // 直接执行子包目录（WS / 路由词库路径）时同样按目录整体编译。
    let entry = NebulaDic::from_file(lib.join("子包").to_string_lossy().as_ref())
        .expect("子包目录应能加载");
    assert_eq!(dic_run(&entry, "甲"), "来自 main");
    assert_eq!(dic_run(&entry, "乙"), "来自 兄弟 兄弟头");
    let out = dic_run(&entry, "丙");
    assert!(out.is_empty(), "`_` 开头的文件应跳过合并，实际：{out}");
    let out = dic_run(&entry, "丁");
    assert!(out.is_empty(), "`入口/` 子目录不参与包合并，实际：{out}");
}

#[test]
fn package_merges_class_methods_across_files() {
    let _g = serial();
    let base = temp_dir("class");
    setup(&base);
    let lib = base.join("pkg").join("类库");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 类库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[函数:甲]new\n甲.值:主\n\n[函数:甲]读取\n%甲.值%\n",
    )
    .unwrap();
    // 同目录兄弟文件的类方法应并入同一个类。
    std::fs::write(lib.join("扩展.n"), "\n[函数:甲]扩展\n兄弟\n").unwrap();

    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 类库$\n\n[f]main\n对:new $甲$\n$对.读取$|$对.扩展$\n",
    );
    assert_eq!(
        dic_run(&d, "main"),
        "主|兄弟",
        "同目录文件的同名类方法应合并"
    );
}

/// 目录即包：库与子包都不要求 main.n，全部顶层成员 .n 按文件名排序合并。
#[test]
fn library_without_main_n_merges_members_in_name_order() {
    let _g = serial();
    let base = temp_dir("nomain");
    setup(&base);
    let lib = base.join("pkg").join("无入口库");
    let sub = lib.join("子包");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 无入口库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(lib.join("b.n"), "\n[公开函数]乙\n乙来自 %靠前%\n").unwrap();
    std::fs::write(
        lib.join("a.n"),
        "\n[f]初始化\n.靠前:甲\n\n[公开函数]甲\n甲\n",
    )
    .unwrap();
    std::fs::write(sub.join("b.n"), "\n[公开函数]子乙\n后\n").unwrap();
    std::fs::write(sub.join("a.n"), "\n[公开函数]子甲\n先\n").unwrap();
    assert!(
        nebula::runtime::dict::imports::is_package_dir(&lib.to_string_lossy()),
        "无 main.n 的目录也应识别为库"
    );

    let d = NebulaDic::from_text(
        "t.n",
        "*:$引入 无入口库$\n子:$引入 无入口库/子包$\n\n[f]main\n$甲$|$乙$|$子.子甲$|$子.子乙$\n",
    );
    assert_eq!(
        dic_run(&d, "main"),
        "甲|乙来自 甲|先|后",
        "库根与无 main.n 的子包都应按文件名顺序合并成员"
    );

    // 机器人回调 / 重载等按路径执行库时直接传包目录。
    let direct = NebulaDic::from_file(lib.to_string_lossy().as_ref()).expect("库目录应能直接执行");
    assert_eq!(dic_run(&direct, "甲"), "甲");
    assert_eq!(dic_run(&direct, "乙"), "乙来自 甲");
    let direct_sub =
        NebulaDic::from_file(sub.to_string_lossy().as_ref()).expect("子包目录应能直接执行");
    assert_eq!(dic_run(&direct_sub, "子甲"), "先");
    assert_eq!(dic_run(&direct_sub, "子乙"), "后");
}

#[test]
fn library_root_merges_siblings_and_skips_entry_files() {
    let _g = serial();
    let base = temp_dir("lib");
    setup(&base);
    let lib = base.join("pkg").join("入口库");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = 入口库\n版本 = 1.0.0\n").unwrap();
    std::fs::write(lib.join("main.n"), "\n[公开函数]库入口\n来自 main\n").unwrap();
    std::fs::write(lib.join("回调.n"), "\n[公开函数]库回调\n来自 独立入口\n").unwrap();
    std::fs::write(lib.join("_私密.n"), "\n[公开函数]库私密\n不该加载\n").unwrap();

    let d = NebulaDic::from_text("t.n", "*:$引入 入口库$\n\n[f]main\n$库入口$|$库回调$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 main|来自 独立入口",
        "库根应并入同目录全部顶层 .n"
    );

    let entry = NebulaDic::from_file(lib.to_string_lossy().as_ref())
        .expect("库目录应能加载");
    assert_eq!(dic_run(&entry, "库入口"), "来自 main");
    assert_eq!(dic_run(&entry, "库回调"), "来自 独立入口");
    let out = dic_run(&entry, "库私密");
    assert!(out.is_empty(), "`_` 开头的文件应跳过合并，实际：{out}");
}
