use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// 函数框在函数帧里定义，返回后仍能读到定义时的局部变量。
#[test]
fn closure_keeps_definition_scope() {
    let src = "全局存:\n\n[f]main\n$工厂 10$\n一:$全局存 5$\n一=%一%\n\n[函数]工厂 基数\n内:[函数]\n    [%基数%+%参数1%]\n结束\n全局存:%内%\n";
    let out = run_src(src);
    assert!(out.contains("一=15"), "output was {out:?}");
}

/// 值捕获：调用方同名变量不会覆盖闭包定义时的值。
#[test]
fn closure_ignores_caller_same_name() {
    let src = "全局存:\n\n[f]main\n$工厂$\n基数:999\n一:$全局存$\n一=%一%\n\n[函数]工厂\n基数:1\n内:[函数]\n    %基数%\n结束\n全局存:%内%\n";
    let out = run_src(src);
    assert!(out.contains("一=1"), "output was {out:?}");
}

/// 闭包自引用：定义时变量名在调用帧中补一份，递归可用。
#[test]
fn closure_self_recursion_works() {
    let src = "全局存:\n\n[f]main\n$工厂$\n一:$全局存 0$\n一=%一%\n\n[函数]工厂\n阶:[函数]\n    如果:%参数1% >= 3\n        返回 到达%参数1%\n    结束\n    $阶 [%参数1%+1]$\n结束\n全局存:%阶%\n";
    let out = run_src(src);
    assert!(out.contains("一=到达3"), "output was {out:?}");
}

/// 无参数调用闭包。
#[test]
fn zero_arg_closure_call() {
    let src = "全局存:\n\n[f]main\n$工厂$\n一:$全局存$\n一=%一%\n\n[函数]工厂\n内:[函数]\n    成功\n结束\n全局存:%内%\n";
    let out = run_src(src);
    assert!(out.contains("一=成功"), "output was {out:?}");
}

/// 顶层函数框自递归仍受调用层级限制。
#[test]
fn top_level_box_self_recursion_is_bounded() {
    let src = "\n[f]main\n自身:[函数]\n    $自身$\n结束\n$自身$\n";
    let out = run_src(src);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::host::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "output was {out:?}");
}

/// 函数值体内报错向调用方传播。
#[test]
fn function_value_error_propagates() {
    let src = "\n[f]main\ntry=错:\n    f:%函数@炸%\n    $f$\n结束\n信息=%错.信息%\n\n[函数]炸\n$报错 回调失败$\n";
    let out = run_src(src);
    assert!(out.contains("信息=回调失败"), "output was {out:?}");
}

#[test]
fn map_applies_callback() {
    let src = "\n[f]main\n回调:%函数@加一%\n结果:$数组映射 [1,2,3] %回调%$\n结果=%结果%\n\n[函数]加一\n[%参数1%+1]\n";
    let out = run_src(src);
    assert!(out.contains("结果=[2,3,4]"), "output was {out:?}");
}

#[test]
fn filter_keeps_truthy_items() {
    let src = "\n[f]main\n回调:%函数@大于一%\n结果:$数组过滤 [1,2,3] %回调%$\n结果=%结果%\n\n[函数]大于一\n[%参数1% > 1]\n";
    let out = run_src(src);
    assert!(out.contains("结果=[2,3]"), "output was {out:?}");
}

#[test]
fn reduce_accumulates_acc_and_item() {
    let src = "\n[f]main\n回调:%函数@相加%\n结果:$数组归约 [1,2,3] 0 %回调%$\n结果=%结果%\n\n[函数]相加\n[%参数1%+%参数2%]\n";
    let out = run_src(src);
    assert!(out.contains("结果=6"), "output was {out:?}");
}

#[test]
fn sort_by_uses_callback_key() {
    let src = "\n[f]main\n回调:%函数@取键%\n结果:$数组排序By [3,1,2] %回调%$\n结果=%结果%\n\n[函数]取键\n%参数1%\n";
    let out = run_src(src);
    assert!(out.contains("结果=[1,2,3]"), "output was {out:?}");
}

#[test]
fn sort_by_descending_keeps_equal_order() {
    let src = "\n[f]main\n回调:%函数@取键%\n结果:$数组排序By [3,1,3,2] %回调% true$\n结果=%结果%\n\n[函数]取键\n%参数1%\n";
    let out = run_src(src);
    assert!(out.contains("结果=[3,3,2,1]"), "output was {out:?}");
}

/// 高阶函数内部回调报错时，错误从内置函数边界上抛。
#[test]
fn map_callback_error_propagates() {
    let src = "\n[f]main\n回调:%函数@炸%\ntry=错:\n    $数组映射 [1] %回调%$\n结束\n信息=%错.信息%\n\n[函数]炸\n$报错 回调失败$\n";
    let out = run_src(src);
    assert!(out.contains("信息=回调失败"), "output was {out:?}");
}

/// 回调不是函数值时给出可读错误。
#[test]
fn map_rejects_non_function() {
    let src = "\n[f]main\ntry=错:\n    $数组映射 [1] 文本$\n结束\n信息=%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("需要函数值"), "output was {out:?}");
}
