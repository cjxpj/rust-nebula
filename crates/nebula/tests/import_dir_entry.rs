use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 生成唯一临时目录，避免与其它测试互相干扰。
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "nebula_test_{}_{}_{}",
        tag,
        std::process::id(),
        n
    ));
    let _ = fs::create_dir_all(&d);
    d
}

#[test]
fn library_import_falls_back_to_package_dir() {
    let _g = serial();
    let dir = temp_dir("importdir");
    nebula::base::paths::set_app_dir(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    let private = dir.join("private");
    let pkg = nebula::base::paths::pkg_root();
    fs::create_dir_all(&pkg).unwrap();

    let mylib = pkg.join("MyLib");
    fs::create_dir_all(&mylib).unwrap();
    fs::write(
        mylib.join("main.n"),
        "*:$引入 @/工具$\n\n[公开函数]问好\n来自 main\n",
    )
    .unwrap();
    fs::create_dir_all(mylib.join("工具")).unwrap();
    fs::write(
        mylib.join("工具").join("main.n"),
        "\n[公开函数]库函数\n来自 lib\n",
    )
    .unwrap();

    let d = NebulaDic::from_text("t.n", "*:$引入 MyLib$\n\n[f]main\n$问好$|$库函数$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 main|来自 lib",
        "裸名应取库目录（目录即包，无固定入口文件）"
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 MyLib.n$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "$问好$",
        "单文件引入已移除，不应命中库 MyLib"
    );

    fs::create_dir_all(private.join("system")).unwrap();
    fs::write(
        private.join("system").join("MyLib.n"),
        "\n[公开函数]问好\n来自 同目录同名文件\n",
    )
    .unwrap();
    let ws = nebula::runtime::dict::runner::check_dic("private/system/x.n", "*:$引入 MyLib$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter().all(|w| w.level != "error"),
        "同目录散落 .n 不参与解析，应回落到 pkg/MyLib：{ws:?}"
    );
    fs::create_dir_all(private.join("system").join("优先库")).unwrap();
    fs::write(
        private.join("system").join("优先库").join("main.n"),
        "\n[公开函数]问好\n来自 同目录库目录\n",
    )
    .unwrap();
    fs::write(
        private.join("system").join("优先库.n"),
        "\n[公开函数]问好\n来自 同目录单文件\n",
    )
    .unwrap();
    let ws = nebula::runtime::dict::runner::check_dic("private/system/x.n", "*:$引入 优先库$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "普通引入只在 pkg/ 下解析，当前目录的库目录不应再命中：{ws:?}"
    );

    let only = pkg.join("OnlyIndex");
    fs::create_dir_all(&only).unwrap();
    fs::write(only.join("index.n"), "\n[公开函数]索引\n来自 index\n").unwrap();
    let ws = nebula::runtime::dict::runner::check_dic("t.n", "*:$引入 OnlyIndex$\n\n[f]main\n$索引$\n")
        .expect("应能编译");
    assert!(
        ws.iter().all(|w| w.level != "error"),
        "没有 main.n 的目录也是库：{ws:?}"
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 OnlyIndex$\n\n[f]main\n$索引$\n");
    assert_eq!(dic_run(&d, "main"), "来自 index", "任意名称的 .n 都是包成员");

    let libdir = dir.join("lib");
    fs::create_dir_all(&libdir).unwrap();
    fs::write(
        libdir.join("工具模块.n"),
        "\n[公开函数]问好\n来自 lib 单文件\n",
    )
    .unwrap();
    let ws =
        nebula::runtime::dict::runner::check_dic("t.n", "*:$引入 工具模块$\n\n[f]main\n$问好$\n").expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "`lib/` 不应参与名字导入查找：{ws:?}"
    );

    // pkg/ 下散落的 .n 不再作为单文件库。
    fs::write(
        pkg.join("单文件库.n"),
        "\n[公开函数]问好\n来自 package 单文件\n",
    )
    .unwrap();
    let ws = nebula::runtime::dict::runner::check_dic("t.n", "*:$引入 单文件库$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "pkg 下散落 .n 应被忽略：{ws:?}"
    );

    fs::create_dir_all(pkg.join("同名")).unwrap();
    fs::write(
        pkg.join("同名").join("main.n"),
        "\n[公开函数]问好\n来自 目录\n",
    )
    .unwrap();
    fs::write(pkg.join("同名.n"), "\n[公开函数]问好\n来自 单文件\n").unwrap();
    let d = NebulaDic::from_text("t.n", "*:$引入 同名$\n\n[f]main\n$问好$\n");
    assert_eq!(dic_run(&d, "main"), "来自 目录", "目录库应优先，散落 .n 被忽略");

    let ws = nebula::runtime::dict::runner::check_dic("t.n", "*:$引入 NoSuchLib$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "应有「库不存在」诊断：{ws:?}"
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 NoSuchLib$\n\n[f]main\n$问好$\n");
    assert_eq!(dic_run(&d, "main"), "$问好$", "未引入即空（不执行库里的东西）");

    let bare = pkg.join("Bare");
    fs::create_dir_all(&bare).unwrap();
    fs::write(bare.join("x.n"), "\n[公开函数]x\n来自 bare\n").unwrap();
    let ws = nebula::runtime::dict::runner::check_dic("t.n", "*:$引入 Bare$\n\n[f]main\nok\n").expect("应能编译");
    assert!(
        ws.iter().all(|w| w.level != "error"),
        "无 main.n 的目录库应正常加载：{ws:?}"
    );
    let d = NebulaDic::from_text("t.n", "*:$引入 Bare$\n\n[f]main\n$x$\n");
    assert_eq!(dic_run(&d, "main"), "来自 bare");

    let botx = pkg.join("BotX");
    fs::create_dir_all(&botx).unwrap();
    fs::write(
        botx.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/库信息.txt %库目录%$\n",
    )
    .unwrap();
    let d = NebulaDic::from_text(
        "private/system/y.n",
        &format!(
            "*:$引入 BotX$\n\n[f]初始化\n$写文件 {}/private/父初始化.txt 父=ok$\n\n[f]main\n引入完成\n",
            dir.to_string_lossy().replace('\\', "/")
        ),
    );
    assert_eq!(dic_run(&d, "main"), "引入完成");
    assert_eq!(
        fs::read_to_string(private.join("父初始化.txt")).unwrap_or_default(),
        "父=ok",
        "父词库自己的 `初始化` 应照常执行（不被库的同名词条覆盖）"
    );
    assert_eq!(
        fs::read_to_string(botx.join("库信息.txt"))
            .unwrap_or_default()
            .replace('\\', "/"),
        botx.to_string_lossy().replace('\\', "/"),
        "库初始化应注入绝对的 `库目录`"
    );
    assert!(
        nebula::runtime::dict::imports::imported_libs()
            .iter()
            .any(|(n, e)| n == "BotX" && e.replace('\\', "/").ends_with("/pkg/BotX")),
        "应记录已引入的库（包目录）：{:?}",
        nebula::runtime::dict::imports::imported_libs()
    );

    let _ = fs::remove_dir_all(&dir);
}

/// 库内任意词库（非入口）通过事件执行时也直接注入 `库目录`，不再只靠入口模块继承。
#[test]
fn library_sub_dictionary_reads_lib_dir() {
    let _g = serial();
    let dir = temp_dir("libdirvar");
    nebula::base::paths::set_app_dir(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    init();
    let lib = nebula::base::paths::pkg_root().join("事件库");
    fs::create_dir_all(&lib).unwrap();
    fs::write(lib.join("main.n"), "\n[公开函数]入口\n入口\n").unwrap();
    fs::write(lib.join("事件.n"), "\n[事件]钩子\n%库目录%\n").unwrap();

    let d = NebulaDic::from_file(lib.join("事件.n").to_string_lossy().as_ref()).unwrap();
    let out = nebula::runtime::dict::runner::dic_run_event(&d, "事件", "钩子");
    assert_eq!(
        out.trim(),
        lib.to_string_lossy(),
        "库内非入口词库应直接读到 `库目录`"
    );

    let _ = fs::remove_dir_all(&dir);
}
