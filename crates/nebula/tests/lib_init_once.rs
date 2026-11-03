use std::fs;

use nebula::{dic_run, init, NebulaDic};

#[test]
fn lib_init_runs_once_across_importers() {
    let app = std::env::temp_dir().join(format!("nebula_initonce_{}", std::process::id()));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg/ProbeLib")).unwrap();
    fs::write(
        app.join("pkg/ProbeLib/main.n"),
        "忽:$写文件 %库目录%/header_count 1$\n\n[函数]词库信息\n名称:Probe\n\n[f]初始化\n计数:0\n忽:$写文件 %库目录%/init_count 1$\n\n[公开函数]自增\n计数:$计算 %计数% + 1$\n%计数%\n\n[公开函数]追加\n计数+:1\n%计数%\n\n[公开函数]取值\n%计数%\n\n[公开函数]取库名\n%库名%\n\n[成员:Test]值\n\n[函数:Test]new\n计数:$计算 %计数% + 1$\n.值:%计数%\n",
    )
    .unwrap();
    fs::create_dir_all(app.join("pkg/DirectLib")).unwrap();
    fs::write(
        app.join("pkg/DirectLib/main.n"),
        "\n[函数]词库信息\n名称:Direct\n\n[f]初始化\n直计数:0\n\n[公开函数]取值\n%直计数%\n\n加\n直计数:$计算 %直计数% + 1$\n%直计数%\n\n[内部]事件\n直计数:$计算 %直计数% + 1$\n\n调\n忽:$回调 事件$\n$取值$\n\n一\n直计数:$计算 %直计数% + 1$\n$继续执行$\n\n一\n直计数:$计算 %直计数% + 1$\n$取值$\n",
    )
    .unwrap();
    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&app.to_string_lossy());
    init();

    let a = NebulaDic::from_text("a.n", "$引入 ProbeLib$\n\n[f]main\n$自增$\n");
    let b = NebulaDic::from_text("b.n", "$引入 ProbeLib$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&a, "main"), "1", "首次调用应读到模块初始值并自增");
    assert_eq!(dic_run(&b, "main"), "1", "另一个引入方应共享同一模块状态");
    let b_inc = NebulaDic::from_text("b2.n", "$引入 ProbeLib$\n\n[f]main\n$自增$\n");
    assert_eq!(
        dic_run(&b_inc, "main"),
        "2",
        "跨引入方的自增应累加到同一模块状态"
    );
    assert_eq!(dic_run(&a, "main"), "3", "原引入方应看到更新后的模块状态");
    let d = NebulaDic::from_text("d.n", "$引入 ProbeLib$\n\n[f]main\nT:$new Test$\n%T.值%\n");
    assert_eq!(dic_run(&d, "main"), "4", "库类构造函数应共享模块状态");
    let e = NebulaDic::from_text("e.n", "$引入 ProbeLib$\n\n[f]main\n$取库名$\n");
    assert_eq!(dic_run(&e, "main"), "ProbeLib", "模块级 `库名` 应全局共享");
    let count = fs::read_to_string(app.join("pkg/ProbeLib/init_count")).unwrap_or_default();
    assert_eq!(count.trim(), "1", "库初始化应只执行一次（全局共享）");
    let header = fs::read_to_string(app.join("pkg/ProbeLib/header_count")).unwrap_or_default();
    assert_eq!(header.trim(), "1", "库头部代码应与 `初始化` 各自只执行一次");

    let init_file = app.join("pkg/ProbeLib/init_count");
    let header_file = app.join("pkg/ProbeLib/header_count");
    let _ = fs::remove_file(&init_file);
    let _ = fs::remove_file(&header_file);
    nebula::runner::clear_lib_init_done();
    let c = NebulaDic::from_text("c.n", "$引入 ProbeLib$\n\n[f]main\nC\n");
    let _ = dic_run(&c, "main");
    assert!(init_file.is_file(), "清空记录后应可再次初始化");
    assert!(header_file.is_file(), "清空记录后头部代码也应再次执行");

    let direct_imp = NebulaDic::from_text("di.n", "$引入 DirectLib$\n\n[f]main\n$取值$\n");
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
        "$引入 SameA$\n$引入 SameB$\n\n[f]main\nA:$取A$\nB:$取B$\n%A%|%B%\n",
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
    let sub_init = NebulaDic::from_text("sub0.n", "$引入 SubLib$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&sub_init, "main"), "0");
    let sub_a = NebulaDic::from_text("sub_a.n", "$引入 SubLib/sub$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&sub_a, "main"), "1");
    let sub_b = NebulaDic::from_text("sub_b.n", "$引入 SubLib/sub$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&sub_b, "main"), "2", "子包引入方应共享库模块状态");

    let read = NebulaDic::from_text(
        "mod_read.n",
        "$引入 ProbeLib$\n\n[函数]读计数\n%计数%\n\n[f]main\n%计数%\n$读计数$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&read, "main"),
        "000",
        "引入方应能按裸名读取库初始化变量（含普通函数内）"
    );
    assert!(
        read.data.warnings.iter().all(|w| w.code != "NEB0015"),
        "已由引入库声明的模块变量不应再报未定义：{:?}",
        read.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let cond = NebulaDic::from_text(
        "mod_cond.n",
        "$引入 ProbeLib$\n\n[f]main\n如果:%计数%==0\n    零\n否则\n    非零\n结束\n",
    );
    assert_eq!(dic_run(&cond, "main"), "零", "条件表达式应能读到库模块变量");

    let write = NebulaDic::from_text(
        "mod_write.n",
        "$引入 ProbeLib$\n\n[f]main\n计数:5\n$取值$\n",
    );
    assert_eq!(dic_run(&write, "main"), "5", "引入方按裸名赋值应写回库模块");

    let shadow = NebulaDic::from_text(
        "mod_shadow.n",
        "$引入 ProbeLib$\n\n[f]main\nlet 计数:9\n%计数%|$取值$\n",
    );
    assert_eq!(
        dic_run(&shadow, "main"),
        "9|5",
        "本地 let 应遮蔽库模块变量，不应改写模块"
    );

    let other = NebulaDic::from_text("mod_other.n", "$引入 ProbeLib$\n\n[f]main\n$取值$\n");
    assert_eq!(
        dic_run(&other, "main"),
        "5",
        "另一个引入方应看到同一份模块状态"
    );

    let ptr = NebulaDic::from_text(
        "mod_ptr.n",
        "$引入 ProbeLib$\n\n[f]main\np:%&计数%\n*p:7\n$取值$\n",
    );
    assert_eq!(dic_run(&ptr, "main"), "7", "指向模块变量的指针应写入库模块");

    let in_func = NebulaDic::from_text(
        "mod_func.n",
        "$引入 ProbeLib$\n\n[函数]加一\n计数+:1\n%计数%\n\n[f]main\n$加一$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&in_func, "main"),
        "88",
        "引入方函数内的隐式赋值也应写回库模块"
    );

    let named = NebulaDic::from_text(
        "mod_named.n",
        "L:$引入 ProbeLib$\n\n[f]main\n%计数%\n计数:6\n$L.取值$\n",
    );
    assert_eq!(
        dic_run(&named, "main"),
        "86",
        "变量:$引入 的库实例与裸名读写共享同一份模块状态"
    );

    let in_lib = NebulaDic::from_text(
        "mod_lib_func.n",
        "$引入 ProbeLib$\n\n[f]main\n$追加$\n$取值$\n",
    );
    assert_eq!(
        dic_run(&in_lib, "main"),
        "77",
        "库内函数用复合赋值应写回模块变量"
    );

    let _ = fs::remove_dir_all(&app);
}
