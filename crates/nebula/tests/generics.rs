//! 泛型函数：函数头声明 `<T>`，参数与返回值共用同一个类型标注。

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let text = format!("\n{}\n", src);
    let d = NebulaDic::from_text("t.n", &text);
    dic_run(&d, "main")
}

/// 单类型变量：调用正常执行，参数按声明顺序注入。
#[test]
fn generic_function_runs() {
    assert_eq!(
        run(r#"[函数]取首<T> 值=T => T
%值%

[f]main
$取首 你好$
"#),
        "你好"
    );
}

/// 多个类型变量（泛型列表里有空格）也能解析并正常调用。
#[test]
fn generic_function_with_two_vars_runs() {
    assert_eq!(
        run(r#"[函数]对<T, U> 甲=T 乙=U => T
%甲%

[f]main
$对 文本 你好$
"#),
        "文本"
    );
}

/// 泛型参数与函数列表缩写同名（`f` / `F`）时，`JSON{f}` 仍按值类型映射解析。
#[test]
fn generic_param_named_like_abbreviation_runs() {
    assert_eq!(
        run(r#"[函数]取值<f> 表=JSON{f} => f
%表.a%

[f]main
表:{"a":1}
$取值 %表%$
"#),
        "1"
    );
}
