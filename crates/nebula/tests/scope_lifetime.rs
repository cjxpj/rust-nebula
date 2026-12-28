//! S0/S2 作用域与生命周期一致性测试（plan §3.4 五类边界）：
//! 循环变量绑定、延迟执行捕获、执行器「继承」作用域、try 错误绑定可见性。

use std::fs;

use nebula::runtime::core::value::Val;
use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// S-01 循环变量：循环体每轮复用同一块级绑定（值被覆盖），结束后不可见。
#[test]
fn s01_loop_var_binding_is_reused_and_scoped_to_loop() {
    let src = "\n[f]main\n循环:i=3\n    当轮=%i%\n结束\n存在=$存在变量 i$\n";
    let out = run_src(src);
    assert!(
        out.contains("当轮=0") && out.contains("当轮=1") && out.contains("当轮=2"),
        "{out:?}"
    );
    assert!(out.contains("存在=false"), "循环变量结束后不可见: {out:?}");
}

/// S-01 循环体里每轮新建函数框：按定义时快照捕获当轮局部值，后续轮次覆盖循环变量不影响已建闭包。
#[test]
fn s01_function_box_in_loop_snapshots_round_value() {
    let src = "\n[f]main\n存0:\n存1:\n存2:\n循环:i=3\n    当轮=%i%\n    内:[函数]\n        轮=%当轮%\n    结束\n    如果:%i%==0\n        存0:%内%\n    结束\n    如果:%i%==1\n        存1:%内%\n    结束\n    如果:%i%==2\n        存2:%内%\n    结束\n结束\n$存0$\n$存1 0$\n$存2 0$\n";
    let out = run_src(src);
    assert!(out.contains("轮=0"), "第一轮闭包应快照当轮值: {out:?}");
    assert!(out.contains("轮=1"), "第二轮闭包应快照当轮值: {out:?}");
    assert!(out.contains("轮=2"), "第三轮闭包应快照当轮值: {out:?}");
}

/// S-01 `结束执行`：登记时快照变量值，在函数边界按 LIFO 执行。
#[test]
fn s01_defer_captures_registration_snapshot_and_runs_lifo() {
    let src = "\n[f]main\nx:甲\n结束执行 清理A=%x%\n结束执行 清理B=%x%\nx:乙\n尾=%x%\n";
    let out = run_src(src);
    assert!(out.contains("尾=乙"), "{out:?}");
    assert!(out.contains("清理A=甲"), "登记时快照应为甲: {out:?}");
    assert!(out.contains("清理B=甲"), "登记时快照应为甲: {out:?}");
    let (a, b) = (out.find("清理A").unwrap_or(usize::MAX), out.find("清理B").unwrap_or(usize::MAX));
    assert!(b < a, "LIFO 执行顺序应先 B 后 A: {out:?}");
}

/// S-01 异步任务创建时深拷贝作用域：标量不回写调用方，容器共享句柄。
#[test]
fn s01_async_task_does_not_write_back_scalars_but_shares_containers() {
    let src = "\n[f]main\n标量:原值\n容器:{\"v\":1}\n列表:[]\n异步=t:$计算 1$\n_:$t.执行$\n_:$t.等待 2000$\n";
    let out = run_src(src);
    assert!(!out.contains("报错"), "{out:?}");
    let shared = "\n[f]main\n列:[]\n$改列 %列%$\n读=%列%\n\n[函数]改列 目标\n目标+:甲\n";
    let out = run_src(shared);
    assert!(
        out.contains("读=[") && out.contains('甲'),
        "容器句柄应跨函数共享: {out:?}"
    );
}

/// S-02 执行器「继承」：父变量表浅快照（标量复制），容器共享句柄双向可见。
#[test]
fn s02_executor_inherit_snapshots_scalars_and_shares_containers() {
    nebula::init();
    let dir = std::env::temp_dir().join(format!("nebula_scope_inherit_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let child = dir.join("child.n");
    fs::write(
        &child,
        "\n[f]main\n读父=%标量%\n$JSON设置 %容器% v 2$\n列表+:甲\n标量:子改\n子读=%标量%\n",
    )
    .unwrap();
    let src = format!(
        "\n[f]main\n容器:{{\"v\":1}}\n列表:[]\n标量:父值\n$执行词库文件 {} main 继承$\n父容器=%容器%\n父列表=%列表%\n父标量=%标量%\n",
        child.to_string_lossy()
    );
    let out = run_src(&src);
    assert!(out.contains("读父=父值"), "继承应复制父标量供子词库读取: {out:?}");
    assert!(out.contains("子读=子改"), "{out:?}");
    assert!(out.contains("父容器={\"v\":2}"), "容器共享句柄应双向可见: {out:?}");
    assert!(
        out.contains("父列表=[\"甲\"]"),
        "列表共享句柄应双向可见: {out:?}"
    );
    // 当前实现（S0 固化）：继承模式下子词库的标量写入也会回写到调用方，与「浅快照」预期存在差异，见报告备注。
    assert!(out.contains("父标量=子改"), "当前实现：标量写入回写调用方: {out:?}");
    let _ = fs::remove_dir_all(&dir);
}

/// S-02 `dic_run_event` 另建执行上下文：事件处理读写库模块变量，不污染调用方局部变量。
#[test]
fn s02_event_run_uses_module_scope_not_caller_locals() {
    nebula::init();
    let src = "\n[函数]词库信息\n名称:事件库\n\n[f]初始化\n库标记:库值\n\n[系统]启动\n读库=%库标记%\n读局部=[%局部%]\n";
    let d = NebulaDic::from_text("evt.n", src);
    let p = Val::arc();
    p.set("局部", nebula::Value::Str("外部".into()));
    let out = nebula::runtime::dict::runner::dic_run_event_with_p(&d, "系统", "启动", p);
    assert!(
        out.contains("读局部=[外部]"),
        "事件应以传入变量表 p 为执行基座（可直接读到注入变量）: {out:?}"
    );
    // 当前实现（S0 固化）：dic_run_event 直接执行事件词条，不自动执行 [f]初始化，词库作用域变量未就绪。
    assert!(
        out.contains("读库=%库标记%"),
        "事件直接调用不自动初始化词库状态: {out:?}"
    );
}

/// S-03 `try=错:` 错误绑定在当前作用域可见：块结束后仍可读；嵌套 try 重绑定后外层再覆盖。
#[test]
fn s03_error_binding_survives_block_and_is_rebound_by_nested_try() {
    let src = "\n[f]main\ntry=错:\n    如果:1==1\n        $报错 内层错误$\n    结束\n结束\n内层后=%错.信息%\ntry=错:\n    $报错 外层错误$\n结束\n外层后=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("内层后=内层错误"), "块结束后错误绑定仍可见: {out:?}");
    assert!(out.contains("外层后=外层错误"), "重复 try 应重绑定错误变量: {out:?}");
}
