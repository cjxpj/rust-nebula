use nebula::{dic_list_tests, dic_run, dic_run_test, NebulaDic};

fn with_tests_at(path: &str, src: &str) -> NebulaDic {
    nebula::init();
    NebulaDic::from_text_with_tests(path, src)
}

#[test]
fn test_entry_head_is_a_definition_line() {
    assert!(nebula::lang::syntax::parse_entry_head("[测试]冒烟").is_some());
    assert!(nebula::lang::syntax::is_entry_definition_line("[测试]冒烟"));
}

#[test]
fn test_entry_runs_and_passes() {
    let d = with_tests_at(
        "test_pass.n",
        "\n[测试]加法\n结果:$计算 1 + 1$\n如果:%结果%!=2\n    $报错 期望「2」，实际「%结果%」$\n如果尾\n",
    );
    assert_eq!(dic_list_tests(&d), vec!["加法".to_string()]);
    let r = dic_run_test(&d, "加法").expect("应找到测试");
    assert!(r.passed, "error={:?} output={:?}", r.error, r.output);
}

#[test]
fn test_entry_can_call_dictionary_function() {
    let d = with_tests_at(
        "test_call.n",
        "\n[函数]加 甲 乙\n[%甲%+%乙%]\n\n[测试]加法\n结果:$加 2 3$\n如果:%结果%!=5\n    $报错 期望「5」，实际「%结果%」$\n如果尾\n",
    );
    let r = dic_run_test(&d, "加法").expect("应找到测试");
    assert!(r.passed, "error={:?} output={:?}", r.error, r.output);
}

#[test]
fn failed_check_is_reported() {
    let d = with_tests_at(
        "test_fail.n",
        "\n[测试]失败\n结果:$计算 1 + 1$\n如果:%结果%!=3\n    $报错 期望「3」，实际「%结果%」$\n如果尾\n",
    );
    let r = dic_run_test(&d, "失败").expect("应找到测试");
    assert!(!r.passed, "output={:?} error={:?}", r.output, r.error);
    assert!(r.error.contains("期望"), "error={:?}", r.error);
}

#[test]
fn production_build_strips_test_entries() {
    nebula::init();
    let src = "\n[测试]加法\n结果:$计算 1 + 1$\n";
    let d = NebulaDic::from_text("t.n", src);
    assert!(dic_list_tests(&d).is_empty());
    assert!(!d.data.dic_funcs.contains_key("测试"));
    assert!(dic_run_test(&d, "加法").is_none());
    // 测试词条也不会被当成普通函数 / 触发词执行。
    assert_eq!(dic_run(&d, "加法"), "");
}
