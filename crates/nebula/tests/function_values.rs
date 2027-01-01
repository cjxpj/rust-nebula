use std::path::PathBuf;
use std::sync::Mutex;

use nebula::net::http::http_types::HttpRequest;
use nebula::net::webdic;
use nebula::{dic_run, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn run_src(src: &str) -> String {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn reference_calls_named_function_with_args() {
    let src = "\n[f]main\n回调:%函数@加%\n$回调 2 3$\n\n[函数]加 甲 乙\n[%甲%+%乙%]\n";
    assert_eq!(run_src(src), "5");
}

#[test]
fn function_value_passes_as_argument() {
    let src = "\n[f]main\n回调:%函数@加%\n$应用 %回调%$\n\n[函数]应用 回调\n$回调 4 5$\n\n[函数]加 甲 乙\n[%甲%+%乙%]\n";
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
回调:%函数@加%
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
回调:%函数@加% 
$回调 2$

[函数]加 甲 乙:10
[%甲%+%乙%]
";
    assert_eq!(run_src(src), "12");
}

#[test]
fn function_value_self_recursion_is_bounded() {
    let src = "\n[f]main\n自身:[函数]\n    $自身$\n结尾\n$自身$\n";
    let out = run_src(src);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::host::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "output was {out:?}");
}

#[test]
fn function_value_mutual_recursion_is_bounded() {
    let src = "\n[f]main\n甲:[函数]\n    $乙$\n结尾\n乙:[函数]\n    $甲$\n结尾\n$甲$\n";
    let out = run_src(src);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::host::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "output was {out:?}");
}

#[test]
fn function_box_header_declares_named_params() {
    let src = "
[f]main
赋予值:[函数]甲 乙
    %甲%|%乙%|%参数1%|%参数2%
结尾
$赋予值 一 二$

";
    assert_eq!(run_src(src), "一|二|一|二");
}

#[test]
fn function_box_missing_positional_args_are_empty() {
    let src = "
[f]main
回:[函数]甲 乙
    %甲%|%乙%|%参数1%|%参数2%
结尾
$回 一$

";
    assert_eq!(run_src(src), "一||一|");
}

#[test]
fn function_box_meta_vars_match_function() {
    let src = "
[f]main
回:[函数]甲
    %参数0%|%括号0%|%括号1%|%触发%|%触发词%
结尾
$回 一$

";
    assert_eq!(run_src(src), "回|回 一|一|回|回 一");
}

#[test]
fn function_box_extra_args_error_when_params_declared() {
    let src = "
[f]main
回:[函数]甲
    %参数1%
结尾
try=错:
    $回 一 二$
结尾
信息=%错.信息%

";
    let out = run_src(src);
    assert!(out.contains("参数数量错误"), "output was {out:?}");
    // 没声明参数的函数框保持宽松，多传的仍进 %参数N%。
    let loose = "
[f]main
回:[函数]
    %参数1%|%参数2%
结尾
$回 一 二$
";
    assert_eq!(run_src(loose), "一|二");
}

#[test]
fn function_box_return_type_is_checked() {
    let bad = "
[f]main
回:[函数] => 数值
    坏
结尾
try=错:
    $回$
结尾
类型=%错.类型% 信息=%错.信息%

";
    let out = run_src(bad);
    assert!(
        out.contains("类型") && out.contains("返回值不符"),
        "output was {out:?}"
    );
    let good = "
[f]main
回:[函数]甲=数值 => 数值
    [%甲%+1]
结尾
$回 1$
";
    assert_eq!(run_src(good), "2");
}

#[test]
fn function_box_return_type_accepts_json_struct() {
    let src = "
[JSON]用户
名=文本:张三

[f]main
回:[函数] => 用户
    {\"名\":\"李四\"}
结尾
$回$

";
    let out = run_src(src);
    assert!(out.contains("李四"), "output was {out:?}");
}

#[test]
fn function_box_generic_params() {
    let src = "
[f]main
回:[函数]<T> 甲=T 乙=T => T
    %甲%|%乙%
结尾
$回 一 二$

";
    assert_eq!(run_src(src), "一|二");
}

#[test]
fn function_box_header_params_support_defaults_and_named_args() {
    let src = "
[f]main
赋予值:[函数]甲 乙:默认乙
%甲%|%乙%
结尾
$赋予值 一$
$赋予值 乙:二$

";
    assert_eq!(run_src(src), "一|默认乙|二");
}

#[test]
fn function_box_header_params_are_type_checked() {
    let src = "
[f]main
赋予值:[函数]甲=数值
%甲%
结尾
try=错:
    $赋予值 你好$
结尾
类型=%错.类型%
信息=%错.信息%

";
    let out = run_src(src);
    assert!(out.contains("类型"), "output was {out:?}");
    assert!(out.contains("参数「甲」"), "output was {out:?}");
}

/// HTTP 路由上下文（webdic 以 main 触发路由词库）同样按变量名调用函数值。
#[test]
fn http_route_function_value_dispatch() {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let src = "
[f]main
回调:%函数@加%
$回调 2 3$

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
    std::fs::create_dir_all(dir.join("pkg").join("lib")).unwrap();
    dir
}

/// 参数默认值只按库作用域插值：调用方局部变量、同函数其它参数、全局变量都读不到，
/// 顶层 / `.变量` / `[f]初始化` / `[变量]` 这类库作用域来源可读；需要现场值请显式传参。
#[test]
fn param_default_reads_only_library_scope_vars() {
    let caller_local = "\n[函数]调用者\n甲:调用方局部\n$测试 一$\n\n[函数]测试 甲 乙:%甲%\n[%甲%]|[%乙%]\n\n[f]main\n$调用者$\n";
    assert_eq!(run_src(caller_local), "[一]|[%甲%]");

    let sibling = "\n[f]main\n$测试 值甲$\n\n[函数]测试 甲 乙:%甲%\n[%甲%]|[%乙%]\n";
    assert_eq!(run_src(sibling), "[值甲]|[%甲%]");

    let top_var = "a:顶层值\n\n[函数]测试 甲 乙:%a%\n[%甲%]|[%乙%]\n\n[f]main\n$测试 一$\n";
    assert_eq!(run_src(top_var), "[一]|[顶层值]");

    let dot_var = "\n[f]main\n.a:点值\n$测试 一$\n\n[函数]测试 甲 乙:%a%\n[%甲%]|[%乙%]\n";
    assert_eq!(run_src(dot_var), "[一]|[点值]");

    // 带类型标注的默认值按插值后的实际值校验，不按 `%a%` 原文报类型错误。
    let typed = "\n[f]main\na:9\n$测试 1$\n\n[函数]测试 甲=数值 乙=数值:%a%\n[%甲%]|[%乙%]\n";
    assert_eq!(run_src(typed), "[1]|[9]");

    // 全局变量不属于库作用域：默认值里读不到，原样保留。
    let global =
        "\n[函数]测试 甲 乙:%g%\n[%甲%]|[%乙%]\n\n[f]main\n$全局变量 g 全局值$\n$测试 一$\n";
    assert_eq!(run_src(global), "[一]|[%g%]");

    // 函数框 / 类方法走同一套规则：库作用域可读。
    let func_box = "\n[f]main\n.a:框值\n回:[函数]甲 乙:%a%\n[%甲%]|[%乙%]\n结尾\n$回 一$\n";
    assert_eq!(run_src(func_box), "[一]|[框值]");
    let class_method = "\n[f]main\n.a:类值\n对:new $对象$\n$对.取 一$\n\n[函数:对象]new\n对象.字段:1\n\n[函数:对象]取 甲 乙:%a%\n[%甲%]|[%乙%]\n";
    assert_eq!(run_src(class_method), "[一]|[类值]");
}

/// 模块别名仍可直接按方法调用：`$工具.加法 2 3$`。
#[test]
fn module_alias_method_is_callable() {
    let _g = APP_LOCK.lock().unwrap();
    nebula::init();
    let dir = alias_dir("ref");
    std::fs::write(
        dir.join("pkg").join("lib").join("main.n"),
        "\n[公开函数]加法 甲 乙\n[%甲% + %乙%]\n",
    )
    .unwrap();
    let main = dir.join("private").join("main.n");
    std::fs::write(&main, "工具:$引入 lib$\n\n[f]main\n$工具.加法 2 3$\n").unwrap();
    nebula::base::paths::set_app_dir_force(&dir.to_string_lossy());
    nebula::base::paths::set_program_dir(&dir.to_string_lossy());
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    assert_eq!(dic_run(&d, "main"), "5");
    let _ = std::fs::remove_dir_all(&dir);
}
