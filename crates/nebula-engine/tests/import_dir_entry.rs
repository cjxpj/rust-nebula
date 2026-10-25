//! 库引入（库 = `<程序目录>/pkg/<库名>/`）：
//! **裸库名：目录优先 —— 先当前词库目录、再全局 `pkg/`** ——
//! `$引入 <库名>$`（纯名字：无 `@`、无 `/`、无 `.n`、无 `*`）在每个位置依次找
//! **同名库目录**（只认入口 `main.n`）→ **同名单文件** `<库名>.n`；都没有则报错。
//! `lib/` 是**自动引入**的原生函数 / 类对象（任何词库自动并入），**不参与**名字导入查找。
//! 仅命中 `pkg/<库名>/`（目录形式）才算「库」（登记菜单 / 路由 / 接口、跑 `[f]初始化`）。
//! 带 `.n` 的「指定词库文件」写法与带路径的引入仍按文件解析；`@/` 已移除。
//! 库入口里的相对引入照常生效（库内其余词库由入口引入）。
//!
//! 用例共用一份布局并**只切一次**应用数据目录，故合并为单个测试
//! （`layout::set_app_dir` 与引入解析都是进程全局状态，单独一个测试文件做隔离）。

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

#[test]
fn library_import_falls_back_to_package_dir() {
    let dir = temp_dir("importdir");
    nebula_engine::layout::set_app_dir(&dir.to_string_lossy());
    nebula_engine::layout::set_program_dir(&dir.to_string_lossy());
    init();
    let private = dir.join("private");
    // 全局库根固定在程序目录下：`<程序目录>/pkg/<库名>/`。
    let pkg = nebula_engine::layout::pkg_root();
    fs::create_dir_all(&pkg).unwrap();

    // ① 库（目录）以 `main.n` 为入口，入口里的相对引入照常生效（基准 = 入口词库所在目录）。
    let mylib = pkg.join("MyLib");
    fs::create_dir_all(mylib.join("lib")).unwrap();
    fs::write(
        mylib.join("main.n"),
        "$引入 lib/工具.n$\n\n[公开函数]问好\n来自 main\n",
    )
    .unwrap();
    fs::write(
        mylib.join("lib").join("工具.n"),
        "\n[公开函数]库函数\n来自 lib\n",
    )
    .unwrap();

    // 裸库名 `$引入 MyLib$` → 只认文件夹库，取入口 main.n + 库内多级引入。
    let d = NebulaDic::from_text("t.n", "$引入 MyLib$\n\n[f]main\n$问好$|$库函数$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 main|来自 lib",
        "裸名应取库目录，并以 main.n 为入口"
    );
    // 带 `.n` 是「指定词库文件」写法 → 按文件解析，不再当库名（此处无同名文件，故不引入）。
    let d = NebulaDic::from_text("t.n", "$引入 MyLib.n$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "$问好$",
        "`MyLib.n` 是文件写法，不应命中库 MyLib"
    );

    // ② **先当前执行词库所在目录**：同目录的同名文件 / 同名库目录优先于库根 `pkg/`。
    fs::create_dir_all(private.join("system")).unwrap();
    fs::write(
        private.join("system").join("MyLib.n"),
        "\n[公开函数]问好\n来自 同目录同名文件\n",
    )
    .unwrap();
    let d = NebulaDic::from_text("private/system/x.n", "$引入 MyLib$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 同目录同名文件",
        "同目录的同名文件应优先于库根 pkg/"
    );
    // ②b **目录优先**：同一位置内，同名库目录优先于同名单文件。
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
    let d = NebulaDic::from_text("private/system/x.n", "$引入 优先库$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 同目录库目录",
        "同目录内目录（库）应优先于单文件"
    );

    // ③ 没有 `main.n` 时**不再回退** `index.n`：直接报「缺少入口词库」。
    let only = pkg.join("OnlyIndex");
    fs::create_dir_all(&only).unwrap();
    fs::write(only.join("index.n"), "\n[公开函数]索引\n来自 index\n").unwrap();
    let ws = nebula_engine::runner::check_dic(
        "t.n",
        "$引入 OnlyIndex$\n\n[f]main\n$索引$\n",
    )
    .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("缺少入口词库")),
        "只有 index.n 应报缺少入口：{ws:?}"
    );

    // ③b `lib/` 是**自动引入**的原生函数 / 类对象，**不参与**名字导入查找：
    //     同名文件放 `lib/` 里，`$引入 <名>$` 也不命中（报「库不存在」）。
    let libdir = dir.join("lib");
    fs::create_dir_all(&libdir).unwrap();
    fs::write(
        libdir.join("工具模块.n"),
        "\n[公开函数]问好\n来自 lib 单文件\n",
    )
    .unwrap();
    let ws = nebula_engine::runner::check_dic("t.n", "$引入 工具模块$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "`lib/` 不应参与名字导入查找：{ws:?}"
    );

    // ③c 库根下的单文件模块（模块，不是「库」）按名可引入。
    fs::write(
        pkg.join("单文件库.n"),
        "\n[公开函数]问好\n来自 package 单文件\n",
    )
    .unwrap();
    let d = NebulaDic::from_text("t.n", "$引入 单文件库$\n\n[f]main\n$问好$\n");
    assert_eq!(dic_run(&d, "main"), "来自 package 单文件");

    // ③d 同一库名下：**目录（库）优先于单文件（模块）**。
    fs::create_dir_all(pkg.join("同名")).unwrap();
    fs::write(
        pkg.join("同名").join("main.n"),
        "\n[公开函数]问好\n来自 目录\n",
    )
    .unwrap();
    fs::write(pkg.join("同名.n"), "\n[公开函数]问好\n来自 单文件\n").unwrap();
    let d = NebulaDic::from_text("t.n", "$引入 同名$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "来自 目录",
        "目录（库）应优先于单文件（模块）"
    );

    // ④ 库里没有这个库 → 编译报错（裸名不再回退到同目录 / 私有目录的文件）。
    let ws = nebula_engine::runner::check_dic("t.n", "$引入 NoSuchLib$\n\n[f]main\n$问好$\n")
        .expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "应有「库不存在」诊断：{ws:?}"
    );
    let d = NebulaDic::from_text("t.n", "$引入 NoSuchLib$\n\n[f]main\n$问好$\n");
    assert_eq!(
        dic_run(&d, "main"),
        "$问好$",
        "未引入即空（不执行库里的东西）"
    );

    // ⑤ 库存在但没有入口词库 → 编译报错（不再静默无操作）。
    let bare = pkg.join("Bare");
    fs::create_dir_all(&bare).unwrap();
    fs::write(bare.join("x.n"), "\n[公开函数]x\nx\n").unwrap();
    let ws =
        nebula_engine::runner::check_dic("t.n", "$引入 Bare$\n\n[f]main\nok\n").expect("应能编译");
    assert!(
        ws.iter()
            .any(|w| w.level == "error" && w.text.contains("缺少入口词库")),
        "应有「缺少入口词库」诊断：{ws:?}"
    );

    // ⑥ 库入口的 `[f]初始化` 在**被引入时执行**（父词库首次执行时按引入顺序跑），
    //    并注入 `库名` / `库目录`（= 库目录绝对路径）；库自己的 `初始化` 不覆盖父的 `初始化`。
    let botx = pkg.join("BotX");
    fs::create_dir_all(&botx).unwrap();
    fs::write(
        botx.join("main.n"),
        "\n[f]初始化\n$写文件 %库目录%/库信息.txt %库名%|%库目录%$\n",
    )
    .unwrap();
    let d = NebulaDic::from_text(
        "private/system/y.n",
        &format!(
            "$引入 BotX$\n\n[f]初始化\n$写文件 {}/private/父初始化.txt 父=ok$\n\n[f]main\n引入完成\n",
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
        format!("BotX|{}", botx.to_string_lossy().replace('\\', "/")),
        "库初始化应注入 `库名` / 绝对的 `库目录`"
    );
    // 已引入的库会被登记（供加载器登记菜单 / 路由 / 接口）。
    assert!(
        nebula_engine::imports::imported_libs()
            .iter()
            .any(|(n, e)| n == "BotX" && e.replace('\\', "/").ends_with("/pkg/BotX/main.n")),
        "应记录已引入的库：{:?}",
        nebula_engine::imports::imported_libs()
    );

    let _ = fs::remove_dir_all(&dir);
}
