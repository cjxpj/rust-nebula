use nebula::runner::{dic_run, NebulaDic};

#[test]
fn go_style_var_pointer_read_write() {
    nebula::init();
    let src = "指针测试\na:你好\np:%&a%\nq:%p%\n读1:%*p%\n*q:世界\n读2:%a%\npp:%&p%\n**pp:最终\n读3:%a%\n%读1%/%读2%/%读3%\n";
    let dic = NebulaDic::from_text("ptr_vars.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("你好/世界/最终"), "指针读写输出异常：{out}");
}

#[test]
fn go_style_var_pointer_to_global() {
    nebula::init();
    let src = "指针测试\nvar g:旧\ngp:%&g%\n*gp:新\n%g%\n";
    let dic = NebulaDic::from_text("ptr_global.n", src);
    let out = dic_run(&dic, "指针测试");
    assert!(out.contains("新"), "全局变量指针写入异常：{out}");
}

#[test]
fn pointer_caches_until_file_changes() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_ptr_cache_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("target.n");
    std::fs::write(&file, "\n[函数]处理\n旧\n").unwrap();
    let ptr = nebula::value::PtrRef::Func {
        file: file.to_string_lossy().to_string(),
        trigger: "处理".to_string(),
        cache: std::sync::Arc::new(std::sync::Mutex::new(None)),
    };
    let out1 = nebula::runner::ptr_run(&ptr, "");
    assert!(out1.contains("旧"), "首次指针调用异常：{out1}");

    std::fs::write(&file, "\n[函数]处理\n新版本内容\n").unwrap();
    let out2 = nebula::runner::ptr_run(&ptr, "");
    assert!(
        out2.contains("新版本内容"),
        "指针缓存未随文件变化失效：{out2}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pointer_writes_exact_slot_not_shadowed_name() {
    nebula::init();
    // 块内 let 同名变量只是新槽位，指针必须改写取地址时的真实槽位。
    let src = "指针槽位\nx:1\np:%&x%\n如果:1\n    let x:2\n    *p:9\n    块内=%x%\n如果尾\n外层=%x%\n";
    let dic = NebulaDic::from_text("ptr_slot.n", src);
    let out = dic_run(&dic, "指针槽位");
    assert!(out.contains("块内=2"), "块内同名变量被指针误改：{out}");
    assert!(out.contains("外层=9"), "指针未写入取地址时的槽位：{out}");
}

#[test]
fn pointer_in_condition_and_loops() {
    nebula::init();
    let src = "指针流程\na:10\np:%&a%\n如果:%*p%>=10\n    *p:0\n否则\n    *p:20\n结束\n条件读1=%a%\n计数:0\ncp:%&计数%\n循环:i=3\n    *cp+:1\n结束\n循环读=%计数%\nn:0\nnp:%&n%\n条件循环:%*np%<3\n    *np+:1\n结束\nwhile读=%n%\nx:1\ny:2\nq:%&x%\n如果:%x%==1\n    q:%&y%\n结束\n切换=%*q%\n";
    let dic = NebulaDic::from_text("ptr_flow.n", src);
    let out = dic_run(&dic, "指针流程");
    assert!(out.contains("条件读1=0"), "条件判断指针输出异常：{out}");
    assert!(out.contains("循环读=3"), "循环指针累加异常：{out}");
    assert!(out.contains("while读=3"), "while 指针条件异常：{out}");
    assert!(out.contains("切换=2"), "指针切换目标异常：{out}");
}

#[test]
fn pointer_in_elseif_range_loop_and_break() {
    nebula::init();
    let src = "指针流程2\n分数:75\nsp:%&分数%\n如果:%*sp%>=90\n    等级:优秀\n否则如果:%*sp%>=60\n    等级:及格\n否则\n    等级:不及格\n结束\n等级结果=%等级%\n和:0\nsum:%&和%\n循环:i=1~6\n    *sum+:%i%\n结束\n求和=%和%\nn:0\nnp:%&n%\n条件循环:\n    *np+:1\n    如果:%*np%>=3\n        >终止循环\n    结束\n结束\n计数=%n%\n";
    let dic = NebulaDic::from_text("ptr_flow2.n", src);
    let out = dic_run(&dic, "指针流程2");
    assert!(out.contains("等级结果=及格"), "否则如果指针条件异常：{out}");
    assert!(out.contains("求和=15"), "范围循环指针累加异常：{out}");
    assert!(out.contains("计数=3"), "条件循环:+ 指针终止异常：{out}");
}
