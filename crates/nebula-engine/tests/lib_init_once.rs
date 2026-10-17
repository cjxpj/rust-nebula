//! 库入口 `[f]_初始化` 的进程级「只执行一次」语义：
//! 不同词库先后 `$引入 <库名>$` 时，库初始化只跑一次，之后全局共享。
//! 单独一个测试文件（进程级隔离）：本文件固定应用数据目录。

use std::fs;

use nebula_engine::{dic_run, init, NebulaDic};

#[test]
fn lib_init_runs_once_across_importers() {
    init();
    let app = std::env::temp_dir().join(format!("nebula_initonce_{}", std::process::id()));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("package/ProbeLib")).unwrap();
    fs::write(
        app.join("package/ProbeLib/main.n"),
        "头:$进程变量 头次数$\n如果>%头%==\n    头:0\n<如果\n头:$计算 %头% + 1$\n忽:$进程变量 头次数 %头%$\n忽:$写文件 %库目录%/header_count %头%$\n\n[函数]词库信息\n名称:Probe\n\n[f]_初始化\n计数:0\n数:$进程变量 初始化次数$\n如果>%数%==\n    数:0\n<如果\n数:$计算 %数% + 1$\n忽:$进程变量 初始化次数 %数%$\n忽:$写文件 %库目录%/init_count %数%$\n\n[公开函数=0]自增\n计数:$计算 %计数% + 1$\n%计数%\n\n[公开函数=0]取值\n%计数%\n\n[公开函数=0]取库名\n%库名%\n\n[成员:Test]值\n\n[函数:Test]new\n计数:$计算 %计数% + 1$\n.值:%计数%\n",
    )
    .unwrap();
    // 直接执行库目录内词库时的模块写回 / 回调 / 级联执行。
    fs::create_dir_all(app.join("package/DirectLib")).unwrap();
    fs::write(
        app.join("package/DirectLib/main.n"),
        "\n[函数]词库信息\n名称:Direct\n\n[f]_初始化\n计数:0\n\n[公开函数=0]取值\n%计数%\n\n加\n计数:$计算 %计数% + 1$\n%计数%\n\n[内部]事件\n计数:$计算 %计数% + 1$\n\n调\n忽:$回调 事件$\n$取值$\n\n一\n计数:$计算 %计数% + 1$\n$继续执行$\n\n一\n计数:$计算 %计数% + 1$\n$取值$\n",
    )
    .unwrap();
    nebula_engine::layout::set_app_dir(&app.to_string_lossy());

    // 两个不同词库先后引入同一个库：库初始化只在第一个词库执行一次。
    let a = NebulaDic::from_text("a.n", "$引入 ProbeLib$\n\nMain\n$自增$\n");
    let b = NebulaDic::from_text("b.n", "$引入 ProbeLib$\n\nMain\n$取值$\n");
    assert_eq!(dic_run(&a, "Main"), "1", "首次调用应读到模块初始值并自增");
    assert_eq!(dic_run(&b, "Main"), "1", "另一个引入方应共享同一模块状态");
    let b_inc = NebulaDic::from_text("b2.n", "$引入 ProbeLib$\n\nMain\n$自增$\n");
    assert_eq!(
        dic_run(&b_inc, "Main"),
        "2",
        "跨引入方的自增应累加到同一模块状态"
    );
    assert_eq!(dic_run(&a, "Main"), "3", "原引入方应看到更新后的模块状态");
    // 构造方法也应在模块作用域里执行（读到并写回模块级 `计数`）。
    let d = NebulaDic::from_text("d.n", "$引入 ProbeLib$\n\nMain\nT:$new Test$\n%T.值%\n");
    assert_eq!(dic_run(&d, "Main"), "4", "库类构造函数应共享模块状态");
    // 第二个引入方没有执行库初始化，仍应能读到模块级的 `库名`。
    let e = NebulaDic::from_text("e.n", "$引入 ProbeLib$\n\nMain\n$取库名$\n");
    assert_eq!(dic_run(&e, "Main"), "ProbeLib", "模块级 `库名` 应全局共享");
    let count = fs::read_to_string(app.join("package/ProbeLib/init_count")).unwrap_or_default();
    assert_eq!(count.trim(), "1", "库初始化应只执行一次（全局共享）");
    let header = fs::read_to_string(app.join("package/ProbeLib/header_count")).unwrap_or_default();
    assert_eq!(
        header.trim(),
        "1",
        "库头部代码应与 `_初始化` 各自只执行一次"
    );

    // 显式清空记录后，新的引入方才会再次执行库初始化。
    nebula_engine::runner::clear_lib_init_done();
    let c = NebulaDic::from_text("c.n", "$引入 ProbeLib$\n\nMain\nC\n");
    let _ = dic_run(&c, "Main");
    let count = fs::read_to_string(app.join("package/ProbeLib/init_count")).unwrap_or_default();
    assert_eq!(count.trim(), "2", "清空记录后应可再次初始化");
    let header = fs::read_to_string(app.join("package/ProbeLib/header_count")).unwrap_or_default();
    assert_eq!(header.trim(), "2", "清空记录后头部代码也应再次执行");

    // 直接执行库目录内词库：正文 / 回调 / 级联执行的赋值都应写回模块作用域。
    let direct_imp = NebulaDic::from_text("di.n", "$引入 DirectLib$\n\nMain\n$取值$\n");
    assert_eq!(dic_run(&direct_imp, "Main"), "0");
    let direct_path = app.join("package/DirectLib/main.n");
    let direct = NebulaDic::from_file(direct_path.to_string_lossy().as_ref()).unwrap();
    assert_eq!(dic_run(&direct, "加"), "1");
    assert_eq!(
        dic_run(&direct_imp, "Main"),
        "1",
        "直接执行库文件的赋值应写回模块作用域"
    );
    assert_eq!(dic_run(&direct, "调"), "2", "回调里的赋值应写回模块作用域");
    assert_eq!(
        dic_run(&direct, "一"),
        "4",
        "级联执行里的赋值应写回模块作用域"
    );
    assert_eq!(dic_run(&direct_imp, "Main"), "4");

    let _ = fs::remove_dir_all(&app);
}
