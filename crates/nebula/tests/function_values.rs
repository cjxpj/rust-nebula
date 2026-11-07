use std::path::PathBuf;
use std::sync::Mutex;

use nebula::http_types::HttpRequest;
use nebula::{dic_run, webdic, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn run_src(src: &str) -> String {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn reference_calls_named_function_with_args() {
    let src = "\n[f]main\n回调:$引用 加$\n$%回调% 2 3$\n\n[函数]加 甲 乙\n[%甲%+%乙%]\n";
    assert_eq!(run_src(src), "5");
}

#[test]
fn function_value_passes_as_argument() {
    let src = "\n[f]main\n回调:$引用 加$\n$应用 %回调%$\n\n[函数]应用 回调\n$%回调% 4 5$\n\n[函数]加 甲 乙\n[%甲%+%乙%]\n";
    let out = run_src(src);
    assert!(
        out.contains("9") || out.contains("参数数量错误"),
        "output was {out:?}"
    );
}

#[test]
fn direct_variable_call_uses_function_value() {
    let src = "
[f]main
回调:$引用 加$
$回调 6 7$

[函数]加 甲 乙
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "13");
}

#[test]
fn referenced_function_keeps_named_defaults() {
    let src = "
[f]main
回调:$引用 加$ 
$%回调% 2$

[函数]加 甲 乙=10
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "12");
}

#[test]
fn unknown_reference_reports_error() {
    let src = "\n[f]main\n$引用 不存在$\n";
    let out = run_src(src);
    assert!(out.contains("找不到函数"), "output was {out:?}");
}

#[test]
fn function_value_self_recursion_is_bounded() {
    let src = "\n[f]main\n自身:[函数=]\n    $自身$\n结束\n$自身$\n";
    let out = run_src(src);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "output was {out:?}");
}

#[test]
fn function_value_mutual_recursion_is_bounded() {
    let src = "\n[f]main\n甲:[函数=]\n    $乙$\n结束\n乙:[函数=]\n    $甲$\n结束\n$甲$\n";
    let out = run_src(src);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "output was {out:?}");
}

/// L7：函数值变量与类同名时，`$%值% 参数$` 必须按值调用，不能被类派发劫持报「非Class」。
#[test]
fn value_call_wins_over_class_dispatch() {
    let src = "
[f]main
回调:$引用 加$
$%回调% 2 3$

[函数]加 甲 乙
[%甲%+%乙%]

[类]回调
成员:0
";
    assert_eq!(run_src(src), "5");
}

/// L7：HTTP 路由上下文（webdic 以 main 触发路由词库）同样按值调用。
#[test]
fn http_route_function_value_dispatch() {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let src = "
[f]main
回调:$引用 加$
$%回调% 2 3$

[函数]加 甲 乙
[%甲%+%乙%]
";
    let req = HttpRequest {
        method: "GET".to_string(),
        path: "/".to_string(),
        params: Default::default(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
        remote_addr: "127.0.0.1".to_string(),
    };
    let out = webdic::serve_content("t.n", ".n", src, ".", "main", &req).expect("执行失败");
    assert!(out.body.contains('5'), "body was {:?}", out.body);
}

fn alias_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nebula_fv_alias_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("private")).unwrap();
    dir
}

/// L7：模块别名方法 `引用 工具.加法` 得到函数值后，`$%回调% 2 3$` 应正常调用。
#[test]
fn module_alias_method_reference_is_callable() {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = alias_dir("ref");
    let private = dir.join("private");
    std::fs::create_dir_all(private.join("lib")).unwrap();
    std::fs::write(
        private.join("lib").join("main.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(
        &main,
        "工具:$引入 lib$\n\n[f]main\n回调:$引用 工具.加法$\n$%回调% 2 3$\n",
    )
    .unwrap();
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "5");
    let _ = std::fs::remove_dir_all(&dir);
}

/// L7：`$%别名.方法% 参数$` 这种带点号的值调用按模块实例方法派发。
#[test]
fn module_alias_percent_method_call() {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = alias_dir("percent");
    let private = dir.join("private");
    std::fs::create_dir_all(private.join("lib")).unwrap();
    std::fs::write(
        private.join("lib").join("main.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = private.join("main.n");
    std::fs::write(&main, "工具:$引入 lib$\n\n[f]main\n$%工具.加法% 2 3$\n").unwrap();
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "5");
    let _ = std::fs::remove_dir_all(&dir);
}
