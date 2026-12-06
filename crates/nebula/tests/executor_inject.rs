use nebula::{dic_run, init, NebulaDic};

/// 创建执行 支持把词库函数注入子词库：$执行器.注入函数 <词库文件> <函数名> [别名]$。
#[test]
fn executor_injects_dic_functions() {
    init();
    let dir = std::env::temp_dir().join(format!("nebula_exec_inject_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let lib = dir.join("lib.n");
    std::fs::write(&lib, "\n[函数]打招呼 参数1\n你好，%参数1%\n").unwrap();

    let child = dir.join("child.n");
    std::fs::write(&child, "\n[f]main\n%名字%:$打招呼 世界$\n").unwrap();
    let child_alias = dir.join("child_alias.n");
    std::fs::write(&child_alias, "\n[f]main\n$问好 世界$\n").unwrap();
    let child_var = dir.join("child_var.n");
    std::fs::write(&child_var, "\n[f]main\n%名字%\n").unwrap();

    let lib_s = lib.to_string_lossy().replace('\\', "/");
    let child_s = child.to_string_lossy().replace('\\', "/");
    let child_alias_s = child_alias.to_string_lossy().replace('\\', "/");
    let child_var_s = child_var.to_string_lossy().replace('\\', "/");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_var_s
    );
    let d = NebulaDic::from_text("main0.n", &src);
    assert_eq!(dic_run(&d, "main"), "张三");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.变量 名字$\n",
        child_var_s
    );
    let d = NebulaDic::from_text("main0v.n", &src);
    assert_eq!(dic_run(&d, "main"), "张三");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置变量 名字 张三$\n$s.注入函数 {} 打招呼$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        lib_s, child_s
    );
    let d = NebulaDic::from_text("main.n", &src);
    assert_eq!(dic_run(&d, "main"), "张三:你好，世界");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.注入函数 {} 打招呼 问好$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        lib_s, child_alias_s
    );
    let d = NebulaDic::from_text("main2.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好，世界");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.注入函数 {} 打招呼 问好$\n$s.删除注入函数 问好$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        lib_s, child_alias_s
    );
    let d = NebulaDic::from_text("main3.n", &src);
    assert_ne!(
        dic_run(&d, "main"),
        "你好，世界",
        "删除后不应再调用注入函数"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 执行器注入的变量在子词库 `[变量]` 正文里同样可读（独立 / 继承）。
#[test]
fn executor_injected_vars_visible_in_lazy_variables() {
    init();
    let dir = std::env::temp_dir().join(format!("nebula_exec_lazy_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let child = dir.join("child.n");
    std::fs::write(&child, "\n[变量]问候\n你好%名字%\n\n[f]main\n%问候%\n").unwrap();
    let child_s = child.to_string_lossy().replace('\\', "/");

    let src = format!(
        "\n[f]main\ns:$创建执行$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_s
    );
    let d = NebulaDic::from_text("lazy_indep.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好张三");

    // 继承：调用方变量随运行帧带进 `[变量]` 正文，注入值优先。
    let src = format!(
        "名字:李四\n\n[f]main\ns:$创建执行 继承$\n$s.设置变量 名字 张三$\nr:$s.执行文件 {} main$\n$r.结果$\n",
        child_s
    );
    let d = NebulaDic::from_text("lazy_inherit.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好张三");

    let _ = std::fs::remove_dir_all(&dir);
}
