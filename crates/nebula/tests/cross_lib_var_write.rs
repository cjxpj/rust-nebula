use std::fs;

use nebula::{dic_run, init, NebulaDic};

/// 引入方可直接写目标库公开的库作用域变量：`库名.变量:值`（含复合 / 纯文本），
/// 读仍用 `%库名.变量%`；私有变量拒绝写入且不改值，锁定常量写入忽略。
#[test]
fn cross_library_public_var_write() {
    let app = std::env::temp_dir().join(format!("nebula_crosslib_{}", std::process::id()));
    let _ = fs::remove_dir_all(&app);
    fs::create_dir_all(app.join("pkg/VarLib")).unwrap();
    fs::write(
        app.join("pkg/VarLib/main.n"),
        "\n[f]初始化\npub .变量:初始\n.私有:私\npub const .锁定:锁\n\n[公开函数]读私有\n%私有%|%锁定%\n",
    )
    .unwrap();
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&app.to_string_lossy());
    init();
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();

    let src = concat!(
        "*:$引入 VarLib$\n\n[f]main\n",
        "VarLib.变量:内容\n甲=%VarLib.变量%\n",
        "VarLib.变量+:尾巴\n乙=%VarLib.变量%\n",
        "VarLib.变量::纯文本\n丙=%VarLib.变量%\n",
        "VarLib.锁定:改不了\n读=%VarLib.私有%|$读私有$\n",
    );
    let d = NebulaDic::from_text("main.n", src);
    let out = dic_run(&d, "main");
    println!("OUT=[{out}]");
    assert!(out.contains("甲=内容"), "直接写库变量失败：{out}");
    assert!(out.contains("乙=内容尾巴"), "复合写库变量失败：{out}");
    assert!(out.contains("丙=纯文本"), "纯文本写库变量失败：{out}");
    assert!(out.contains("读=|私|锁"), "私有/锁定变量不应被改写：{out}");

    let src2 = "*:$引入 VarLib$\n\n[f]main\nVarLib.私有:改不了\n";
    let d2 = NebulaDic::from_text("main2.n", src2);
    let out2 = dic_run(&d2, "main");
    println!("OUT2=[{out2}]");
    assert!(out2.contains("私有的"), "跨库写私有变量应报错：{out2}");
    let check = NebulaDic::from_text("check.n", "*:$引入 VarLib$\n\n[f]main\n$读私有$\n");
    assert!(dic_run(&check, "main").contains("私|锁"), "私有变量被错误改写");

    let _ = fs::remove_dir_all(&app);
    nebula::runtime::dict::runner::clear_lib_init_done();
    nebula::runtime::dict::imports::clear_imported_libs();
}
