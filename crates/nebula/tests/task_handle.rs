//! 任务对象（`异步=变量:语句`）：创建不执行，`执行` / `等待` / `取消` / `状态` 由对象方法触发。
use std::time::{Duration, Instant};

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn task_is_not_executed_until_method_call() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n状态1=$t.状态$\n_:$t.执行$\n值=$t.等待 2000$\n状态2=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("状态1=待执行"), "output was {out:?}");
    assert!(out.contains("值=2"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}

#[test]
fn execute_returns_task_object() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n返:$t.执行$\n状态:$返.状态$\n值:$返.等待 2000$\n状态=%状态% 值=%值%\n";
    let out = run_src(src);
    assert!(out.contains("状态=运行") || out.contains("状态=成功"), "output was {out:?}");
    assert!(out.contains("值=2"), "output was {out:?}");
    assert!(!out.contains("任务#"), "output was {out:?}");
}

#[test]
fn task_displays_placeholder_and_appends_to_array() {
    let src = "[f]main\n列:[]\n异步=t:$计算 3 + 4$\n显示=%t%\n列+:%t%\n遍历:序号,项=%列%\n    任务:%项%\n    _:$任务.执行$\n    值:$任务.等待 2000$\n    结果:%值%\n结束\n显示=%显示% 值=%结果%\n";
    let out = run_src(src);
    assert!(out.contains("显示=[任务]"), "output was {out:?}");
    assert!(out.contains("值=7"), "output was {out:?}");
    assert!(!out.contains("任务#"), "output was {out:?}");
}

#[test]
fn task_string_no_longer_resolves_handle() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n_:$t.执行$\n_:$t.等待 2000$\n文本:任务#1\ntry=错:\n    $文本.状态$\n结束\n错误=%错.信息%\n";
    let out = run_src(src);
    assert!(!out.contains("待执行") && !out.contains("成功"), "output was {out:?}");
    assert!(out.contains("任务") || out.contains("错误="), "output was {out:?}");
}

#[test]
fn wait_before_execute_reports_clear_error() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\ntry=错:\n    $t.等待 100$\n结束\n错误=%错.信息%\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(
        out.contains("错误=任务尚未执行：先调用 $任务.执行$"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=待执行"), "output was {out:?}");
}

#[test]
fn status_while_running_and_after_success() {
    let src = "[f]main\n异步=t:$延迟 300$>>>任务体\n_:$t.执行$\n状态1=$t.状态$\n尾1=完\n值=$t.等待 2000$\n状态2=$t.状态$\n尾2=完\n";
    let out = run_src(src);
    assert!(out.contains("状态1=运行"), "output was {out:?}");
    assert!(out.contains("值=任务体"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}

#[test]
fn wait_timeout_is_catchable_and_task_keeps_running() {
    let src = "[f]main\n异步=t:$延迟 300$\n_:$t.执行$\ntry=错:\n    $t.等待 10$\n结束\n超时=%错.信息%\n值=$t.等待 2000$\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(
        out.contains("超时=超时：任务等待超过 10 ms"),
        "output was {out:?}"
    );
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn cancel_ends_the_wait_quickly() {
    let src = "[f]main\n异步=t:$延迟 5000$\n_:$t.执行$\n取消=$t.取消$\ntry=错:\n    $t.等待 2000$\n结束\n状态=$t.状态$\n尾=完\n";
    let started = Instant::now();
    let out = run_src(src);
    let elapsed = started.elapsed();
    assert!(out.contains("取消=true"), "output was {out:?}");
    assert!(out.contains("状态=取消"), "output was {out:?}");
    assert!(out.contains("尾=完"), "output was {out:?}");
    assert!(
        elapsed < Duration::from_millis(1500),
        "取消后等待没有及时返回，耗时 {elapsed:?}"
    );
}

#[test]
fn repeated_wait_reuses_cached_output() {
    let src = "[f]main\n异步=t:$计算 7 - 3$\n_:$t.执行$\n值1=$t.等待 2000$\n值2=$t.等待 2000$\n状态=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("值1=4"), "output was {out:?}");
    assert!(out.contains("值2=4"), "output was {out:?}");
    assert!(out.contains("状态=成功"), "output was {out:?}");
}

#[test]
fn execute_twice_is_rejected() {
    let src = "[f]main\n异步=t:$计算 1 + 1$\n_:$t.执行$\ntry=错:\n    $t.执行$\n结束\n错误=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("错误=任务已执行"), "output was {out:?}");
    assert_eq!(out.matches("任务已执行").count(), 1, "output was {out:?}");
}

#[test]
fn legacy_hash_line_still_runs() {
    let src = "[f]main\n值=1\n#: $计算 2 + 2$\n结果=结束\n";
    let out = run_src(src);
    assert!(out.contains("结果=结束"), "output was {out:?}");
    assert!(!out.contains("任务#"), "output was {out:?}");
}

#[test]
fn async_function_frame_block_runs_as_task() {
    // `异步=t:[函数] … 结束`：块体享受函数框的闭包与完整块语法，执行仍由任务对象触发。
    let src = "[f]main\n编号:7\n异步=t:[函数]\n    如果:%编号%>0\n        [%编号%+1]\n    如果尾\n结束\n状态1=$t.状态$\n_:$t.执行$\n值=$t.等待 2000$\n状态2=$t.状态$\n";
    let out = run_src(src);
    assert!(out.contains("状态1=待执行"), "output was {out:?}");
    assert!(out.contains("值=8"), "output was {out:?}");
    assert!(out.contains("状态2=成功"), "output was {out:?}");
}

#[test]
fn discard_async_line_runs_immediately() {
    // `_#:`：创建任务后立即执行、丢弃句柄；任务体照常运行，结果不回到调用方。
    let src = "[f]main\n键:丢弃异步测试\n_#:$全局变量 %键% 已完成$\n值:\n循环:40\n    值=$全局变量 %键%$\n    如果:%值%==已完成\n        break\n    如果尾\n    $延迟 50$\n结束\n值%值%\n";
    let out = run_src(src);
    assert!(out.contains("值=已完成"), "output was {out:?}");
}

#[test]
fn discard_async_block_runs_immediately() {
    // `_#:[函数] … 结束`：块体任务立即执行、丢弃句柄，任务体不打印结果。
    let src = "[f]main\n键:丢弃异步块测试\n_#:[函数]\n    $全局变量 %键% 已完成$\n结束\n值:\n循环:40\n    值=$全局变量 %键%$\n    如果:%值%==已完成\n        break\n    如果尾\n    $延迟 50$\n结束\n值%值%\n";
    let out = run_src(src);
    assert!(out.contains("值=已完成"), "output was {out:?}");
}

#[test]
fn discard_async_block_keeps_later_entries() {
    // 块后的空行仍是词条边界：后续 `[函数]` 不能被并进 `_#:[函数]` 所在的词条。
    let src = "[f]main\n$后置$\n\n[函数]触发\n_#:[函数]\n    $延迟 10$\n结束\n\n[函数]后置\n后置函数在\n";
    let out = run_src(src);
    assert!(out.contains("后置函数在"), "后续词条被并进异步块: {out:?}");
}

#[test]
fn task_inherits_session_scope() {
    // 会话作用域（WS 注入的 ws / 访问数据）是线程局部的：任务线程要按创建时的快照读到。
    let mut vars = std::collections::HashMap::new();
    vars.insert(
        "会话值".to_string(),
        nebula::runtime::core::value::Value::Str("来自连接".to_string()),
    );
    nebula::runtime::core::value::set_session_scope(vars);
    let src = "[f]main\n异步=t:$延迟 100$>>>%会话值%\n_:$t.执行$\n结果=$t.等待 2000$\n";
    let out = run_src(src);
    nebula::runtime::core::value::clear_session_scope();
    assert!(out.contains("结果=来自连接"), "output was {out:?}");
}
