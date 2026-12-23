use std::fs;

use nebula::{dic_run, init, NebulaDic};

#[test]
fn lib_init_runs_once_across_importers() {
    let app = std::env::temp_dir().join(format!("nebula_initonce_{}", std::process::id()));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg/ProbeLib")).unwrap();
    fs::write(
        app.join("pkg/ProbeLib/main.n"),
        "忽:$写文件 %库目录%/header_count 1$\n\n[函数]词库信息\n名称:Probe\n\n[f]初始化\npub .计数:0\n忽:$写文件 %库目录%/init_count 1$\n\n[公开函数]自增\n计数:$计算 %计数% + 1$\n%计数%\n\n[公开函数]追加\n计数+:1\n%计数%\n\n[公开函数]取值\n%计数%\n\n[公开函数]取目录\n%库目录%\n\n[函数:Test]new\n计数:$计算 %计数% + 1$\nTest.值:%计数%\n",
    )
    .unwrap();
    fs::create_dir_all(app.join("pkg/DirectLib")).unwrap();
    fs::write(
        app.join("pkg/DirectLib/main.n"),
        "\n[函数]词库信息\n名称:Direct\n\n[f]初始化\n直计数:0\n\n[公开函数]取值\n%直计数%\n\n加\n直计数:$计算 %直计数% + 1$\n%直计数%\n\n[内部]事件\n直计数:$计算 %直计数% + 1$\n\n调\n忽:$回调 事件$\n$取值$\n\n一\n直计数:$计算 %直计数% + 1$\n$继续执行$\n\n一\n直计数:$计算 %直计数% + 1$\n$取值$\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&app.to_string_lossy());
    init();

    let a = NebulaDic::from_text("a.n", "*:$引入 ProbeLib$\n\n[f]main\n$自增$\n");
    let b = NebulaDic::from_text("b.n", "*:$引入 ProbeLib$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&a, "main"), "1", "首次调用应读到模块初始值并自增");
    assert_eq!(dic_run(&b, "main"), "1", "另一个引入方应共享同一模块状态");
    let b_inc = NebulaDic::from_text("b2.n", "*:$引入 ProbeLib$\n\n[f]main\n$自增$\n");
    assert_eq!(
        dic_run(&b_inc, "main"),
        "2",
        "跨引入方的自增应累加到同一模块状态"
    );
    assert_eq!(dic_run(&a, "main"), "3", "原引入方应看到更新后的模块状态");
    let d = NebulaDic::from_text("d.n", "*:$引入 ProbeLib$\n\n[f]main\nT:new $Test$\n%T.值%\n");
    assert_eq!(dic_run(&d, "main"), "4", "库类构造函数应共享模块状态");
    let e = NebulaDic::from_text("e.n", "*:$引入 ProbeLib$\n\n[f]main\n$取目录$\n");
    assert!(
        dic_run(&e, "main").ends_with(&format!("pkg{}ProbeLib", std::path::MAIN_SEPARATOR)),
        "库内应能读取 `库目录`"
    );
    let count = fs::read_to_string(app.join("pkg/ProbeLib/init_count")).unwrap_or_default();
    assert_eq!(count.trim(), "1", "库初始化应只执行一次（全局共享）");
    let header = fs::read_to_string(app.join("pkg/ProbeLib/header_count")).unwrap_or_default();
    assert_eq!(header.trim(), "1", "库头部代码应与 `初始化` 各自只执行一次");

    let init_file = app.join("pkg/ProbeLib/init_count");
    let header_file = app.join("pkg/ProbeLib/header_count");
    let _ = fs::remove_file(&init_file);
    let _ = fs::remove_file(&header_file);
    nebula::runtime::dict::runner::clear_lib_init_done();
    let c = NebulaDic::from_text("c.n", "*:$引入 ProbeLib$\n\n[f]main\nC\n");
    let _ = dic_run(&c, "main");
    assert!(init_file.is_file(), "清空记录后应可再次初始化");
    assert!(header_file.is_file(), "清空记录后头部代码也应再次执行");

    // 直接执行平铺库入口（机器人重载 / 沙箱回调）时，[f]初始化 与库首次引入是同一份，不应再跑。
    let _ = fs::remove_file(&init_file);
    let probe_entry = NebulaDic::from_file(
        app.join("pkg/ProbeLib/main.n").to_string_lossy().as_ref(),
    )
    .unwrap();
    let _ = dic_run(&probe_entry, "取值");
    assert!(
        !init_file.is_file(),
        "直接执行库入口不应重复执行 [f]初始化"
    );

    let direct_imp = NebulaDic::from_text("di.n", "*:$引入 DirectLib$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&direct_imp, "main"), "0");
    let direct_path = app.join("pkg/DirectLib/main.n");
    let direct = NebulaDic::from_file(direct_path.to_string_lossy().as_ref()).unwrap();
    assert_eq!(dic_run(&direct, "加"), "1");
    assert_eq!(
        dic_run(&direct_imp, "main"),
        "1",
        "直接执行库文件的赋值应写回模块作用域"
    );
    assert_eq!(dic_run(&direct, "调"), "2", "回调里的赋值应写回模块作用域");
    assert_eq!(
        dic_run(&direct, "一"),
        "4",
        "级联执行里的赋值应写回模块作用域"
    );
    assert_eq!(dic_run(&direct_imp, "main"), "4");

    let same_a = app.join("pkg/SameA");
    fs::create_dir_all(&same_a).unwrap();
    fs::write(
        same_a.join("main.n"),
        "\n[函数]词库信息\n名称:SameA\n\n[f]初始化\n开:甲\n\n[公开函数]取A\n%开%\n",
    )
    .unwrap();
    let same_b = app.join("pkg/SameB");
    fs::create_dir_all(&same_b).unwrap();
    fs::write(
        same_b.join("main.n"),
        "\n[函数]词库信息\n名称:SameB\n\n[f]初始化\n开:乙\n\n[公开函数]取B\n%开%\n",
    )
    .unwrap();
    let same_imp = NebulaDic::from_text(
        "same.n",
        "*:$引入 SameA$\n*:$引入 SameB$\n\n[f]main\nA:$取A$\nB:$取B$\n%A%|%B%\n",
    );
    assert_eq!(
        dic_run(&same_imp, "main"),
        "甲|乙",
        "库初始化变量应各自留在模块作用域，同名互不覆盖"
    );

    let sub = app.join("pkg/SubLib");
    fs::create_dir_all(sub.join("sub")).unwrap();
    fs::write(
        sub.join("main.n"),
        "\n[函数]词库信息\n名称:Sub\n\n[f]初始化\n子计数:0\n\n[公开函数]取值\n%子计数%\n",
    )
    .unwrap();
    fs::write(
        sub.join("sub/main.n"),
        "\n[公开函数]子自增\n子计数:$计算 %子计数% + 1$\n%子计数%\n",
    )
    .unwrap();
    let sub_init = NebulaDic::from_text("sub0.n", "*:$引入 SubLib$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&sub_init, "main"), "0");
    let sub_a = NebulaDic::from_text("sub_a.n", "*:$引入 SubLib/sub$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&sub_a, "main"), "1");
    let sub_b = NebulaDic::from_text("sub_b.n", "*:$引入 SubLib/sub$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&sub_b, "main"), "2", "子包引入方应共享库模块状态");

    // 模块变量只在库内可见：引入方裸名读取不回退到库模块，赋值只写本地。
    let base = dic_run(
        &NebulaDic::from_text("mod_base.n", "*:$引入 ProbeLib$\n\n[f]main\n$取值$\n"),
        "main",
    );
    let read = NebulaDic::from_text(
        "mod_read.n",
        "*:$引入 ProbeLib$\n\n[函数]读计数\n%计数%\n\n[f]main\n%计数%\n$读计数$\n",
    );
    assert_eq!(
        dic_run(&read, "main"),
        "%计数%%计数%",
        "引入方裸名读取不应回退到库模块变量"
    );
    assert!(
        read.data.warnings.iter().any(|w| w.code == "NEB0015"),
        "引入方读取库模块变量应报未定义：{:?}",
        read.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let qualified = NebulaDic::from_text(
        "mod_qualified.n",
        "*:$引入 ProbeLib$\n\n[f]main\n%ProbeLib.计数%\n如果:%ProbeLib.计数%!=\n    有\n如果尾\n",
    );
    assert_eq!(
        dic_run(&qualified, "main"),
        format!("{base}有"),
        "引入方应按 `%库名.变量%` 显式读取库模块变量"
    );
    assert!(
        qualified
            .data
            .warnings
            .iter()
            .all(|w| w.code != "NEB0015"),
        "库名限定读取不应报未定义：{:?}",
        qualified
            .data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let write = NebulaDic::from_text(
        "mod_write.n",
        "*:$引入 ProbeLib$\n\n[f]main\n计数:5\n%计数%|$取值$\n",
    );
    assert_eq!(
        dic_run(&write, "main"),
        format!("5|{base}"),
        "引入方裸名赋值应写本地变量，不改库模块"
    );

    let ptr = NebulaDic::from_text(
        "mod_ptr.n",
        "*:$引入 ProbeLib$\n\n[f]main\np:%&计数%\n*p:7\n%计数%|$取值$\n",
    );
    assert_eq!(
        dic_run(&ptr, "main"),
        format!("7|{base}"),
        "指向本地变量的指针不应写入库模块"
    );

    let in_func = NebulaDic::from_text(
        "mod_func.n",
        "*:$引入 ProbeLib$\n\n[函数]写本地\n计数:5\n\n[f]main\n$写本地$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&in_func, "main"),
        base,
        "引入方函数内的隐式赋值也不应写回库模块"
    );

    let next = base.parse::<i64>().unwrap_or(0) + 1;
    let in_lib = NebulaDic::from_text(
        "mod_lib_func.n",
        "*:$引入 ProbeLib$\n\n[f]main\n$追加$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&in_lib, "main"),
        format!("{next}{next}"),
        "库内函数用复合赋值应写回模块变量"
    );

    // `.变量:值`：函数里显式写库模块变量（跳过本帧与块级作用域）。
    let dot_lib = app.join("pkg/DotLib");
    fs::create_dir_all(&dot_lib).unwrap();
    fs::write(
        dot_lib.join("main.n"),
        "\n[函数]词库信息\n名称:Dot\n\n[f]初始化\n计数:0\n\n[公开函数]取值\n%计数%\n\n[公开函数]置值 值\n.计数:%值%\n\n[公开函数]自增\n.计数+:1\n%计数%\n",
    )
    .unwrap();
    let dot_imp = NebulaDic::from_text(
        "dot.n",
        "*:$引入 DotLib$\n\n[f]main\n$置值 7$\n$自增$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&dot_imp, "main"),
        "88",
        "`.变量` 应显式写库模块作用域（复合赋值先读当前值）"
    );
    let dot_plain = NebulaDic::from_text(
        "dot_plain.n",
        "\n[函数]改\n.值:5\n\n[f]main\n值:1\n$改$\n%值%\n",
    );
    assert_eq!(
        dic_run(&dot_plain, "main"),
        "5",
        "普通词库 `.变量` 应写实例根"
    );

    let _ = fs::remove_dir_all(&app);
}
