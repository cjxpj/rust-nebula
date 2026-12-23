use nebula::{dic_run, NebulaDic};

fn run_main(src: &str) -> String {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(nebula::builtins::register_all);
    dic_run(&NebulaDic::from_text("call_fast.n", src), "main")
}

/// 参数与保留变量：参数0.. / 括号0 / 触发 / 触发词 语义不变。
#[test]
fn args_and_reserved_vars() {
    let src = "\n[函数]加 参数1 参数2\n%参数0%|%参数1%|%参数2%|%括号0%|%触发%|%触发词%\n\n[f]main\n$加 3 4$";
    assert_eq!(run_main(src), "加|3|4|加 3 4|加|加 3 4");
}

/// 引号包裹的实参保留空格；整串按空格切分产生的额外 参数k 仍按旧行为存在。
#[test]
fn quoted_arg_keeps_spaces_and_extra_params() {
    let src = "\n[函数]f 参数1 参数2\n[%参数1%][%参数2%][%参数3%]\n\n[f]main\n$f \"a b\" c$";
    assert_eq!(run_main(src), "[a b][c][c]");
}

/// 函数体只读 触发词 时不读其它保留变量，也不影响输出。
#[test]
fn only_trigger_word_is_needed() {
    let src = "\n[函数]f 参数1\n%触发词%\n\n[f]main\n$f 甲$";
    assert_eq!(run_main(src), "f 甲");
}

/// 嵌套调用：内层帧与实参求值互不干扰。
#[test]
fn nested_calls_pass_arguments() {
    let src = "\n[函数]外 参数1\na:$内 %参数1%$\n%a%\n\n[函数]内 参数1\nb:[%参数1%+1]\n%b%\n\n[f]main\nx:$外 7$\n%x%";
    assert_eq!(run_main(src), "8");
}

/// 复用的函数帧必须清除 const 锁定状态：每次调用重新生效。
#[test]
fn pooled_frame_resets_const_locks() {
    let src = "\n[函数]锁 参数1\nconst c:%参数1%\nc:2\n%c%\n\n[f]main\na:$锁 1$\nb:$锁 5$\n%a%%b%";
    assert_eq!(run_main(src), "15");
}

/// &变量 生成的弱引用指针不能让旧帧被复用复活：函数返回后解引用为空。
#[test]
fn leaked_pointer_prevents_frame_reuse() {
    let src = concat!(
        "\n[函数]甲\n",
        "let a:111\n",
        "var p:%&a%\n",
        "%a%\n\n",
        "[函数]乙\n",
        "let a:222\n",
        "%a%\n\n",
        "[f]main\n",
        "x:$甲$\n",
        "y:$乙$\n",
        "z:$乙$\n",
        "$存在变量 *p$"
    );
    assert_eq!(run_main(src), "false");
}

/// a:%b% 整体复制：字符串、未定义字面量、类实例原样保留。
#[test]
fn assign_var_copies_values() {
    assert_eq!(run_main("\n[f]main\na:5\nb:%a%\n%b%"), "5");
    assert_eq!(run_main("\n[f]main\nb:%无此变量%\n%b%"), "%无此变量%");
    #[cfg(feature = "image")]
    {
        assert_eq!(
            run_main("\n[f]main\nc:$创建画布 2 2$\nd:%c%\n$d.尺寸$|$d.取像素 0 0$"),
            "2,2|#000000"
        );
    }
}

/// 整段调用里「实参就是一个 %变量%」时按槽直读，未定义仍保留字面量。
#[test]
fn single_variable_argument_paths() {
    let src = "\n[函数]f 参数1 参数2\n%参数1%|%参数2%\n\n[f]main\na:甲\n$f %a% %无此变量%$";
    assert_eq!(run_main(src), "甲|%无此变量%");
}

/// 纯输出行快路径：已定义变量渲染、未定义变量保留字面量。
#[test]
fn output_lower_renders_variables() {
    assert_eq!(run_main("\n[f]main\na:甲\n%a%-%无此变量%"), "甲-%无此变量%");
}

/// ! 捕获错误：错误文案写入 报错，调用方继续执行。
#[test]
fn error_capture_continues() {
    let src = "\n[函数]炸\n$报错 炸了$\n\n[f]main\na:$!炸$\n%报错%";
    let out = run_main(src);
    assert!(out.contains("炸了"), "出错文案应写入 报错：{out}");
}

/// 普通函数与外部 call_func 调用的实参同时提供 %参数N% 与 %括号N%。
#[test]
fn function_and_call_args_fill_bracket_params() {
    let src = "\n[函数]加 参数1 参数2\n%括号1%|%括号2%\n\n[f]main\n$加 3 4$";
    assert_eq!(run_main(src), "3|4");

    let d = NebulaDic::from_text(
        "call_args.n",
        "\n[函数]消息 参数1\n%参数0%|%参数1%|%括号0%|%括号1%|%触发词%\n",
    );
    let out = nebula::runtime::dict::runner::call_func(&d, "消息", &["原文".to_string()]);
    assert_eq!(out, "消息|原文|原文|原文|消息 原文");
}

/// 群事件触发词同样生成 %参数N% / %括号0% / %触发词%。
#[test]
fn event_trigger_fills_trigger_params() {
    let d = NebulaDic::from_text(
        "event_args.n",
        "\n[群事件]成员禁言 \\d+\n%参数1%|%括号0%|%触发词%\n",
    );
    let out = nebula::runtime::dict::runner::dic_run_event(&d, "群事件", "成员禁言 60");
    assert_eq!(out, "60|成员禁言 60|成员禁言 60");
}

/// `$回调` 命中正则内部触发词时生成捕获组与空格参数变量。
#[test]
fn callback_fills_trigger_params() {
    let src = "\n[内部]计算 (\\d+) (\\d+)\n%括号1%+%括号2%=%参数1%\n\n[f]main\n$回调 计算 2 3$";
    assert_eq!(run_main(src), "2+3=2");
}
