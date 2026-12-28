use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn typed_let_stores_and_checks() {
    let src = "\n[f]main\nlet a=数值:1\nlet b=文本:你好\n%a%|%b%|[%a%+1]\n";
    assert_eq!(run_src(src), "1|你好|2");
}

#[test]
fn typed_assign_and_const() {
    let src = "\n[f]main\na=数值:2\nconst b=数值:3\n%a%|%b%\n";
    assert_eq!(run_src(src), "2|3");
}

#[test]
fn typed_mismatch_is_catchable_and_not_written() {
    let src =
        "\n[f]main\ntry=错:\n    let a=数值:abc\n结束\n信息=%错.信息%\n存在=$存在变量 a$\n";
    let out = run_src(src);
    assert!(
        out.contains("信息=变量「a」期望 数值，实际 文本"),
        "output was {out:?}"
    );
    assert!(out.contains("存在=false"), "output was {out:?}");
}

#[test]
fn typed_declaration_without_value_is_allowed() {
    let src = "\n[f]main\nlet a=数值:\n存在=$存在变量 a$\n$是空文本 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "output was {out:?}");
    assert!(out.contains("true"), "output was {out:?}");
}

#[test]
fn typed_compound_value_accepts_json_text() {
    let src = "\n[f]main\nlet a=[数值]:[1, 2]\n数量=$JSON长度 %a%$\n";
    let out = run_src(src);
    assert!(out.contains("数量=2"), "output was {out:?}");
}

/// 单行 JSON 字面量直接存真实结构；单元素 `["文本"]` / `[1]` 仍是原表达式语义。
#[test]
fn single_line_json_literal_is_real_structure() {
    let src = "\n[f]main\na:[]\nb:{}\nc:[1,2]\nd:{\"x\":1}\ne:[\"x\"]\nf:[1]\ng:{\n}\nh:{\n\"x\":1\n}\n%TYPE@a%|%TYPE@b%|%TYPE@c%|%TYPE@d%|%e%|%f%|%TYPE@g%|%TYPE@h%\n";
    assert_eq!(
        run_src(src),
        "[]interface {}|map[string]interface {}|[]interface {}|map[string]interface {}|x|1|map[string]interface {}|map[string]interface {}"
    );
}

/// 单行 JSON 字面量字符串内嵌 `%变量%` 按变量文本替换，找不到变量时保留原样。
#[test]
fn json_string_placeholder_interpolates_embedded() {
    let src = "\n[f]main\na:cxk\nn:5\nb:{\"a\":\"ok %a%\",\"n\":\"%n%\",\"raw\":\"100%\"}\n%b.a%|%b.n%|%b.raw%\n";
    assert_eq!(run_src(src), "ok cxk|5|100%");
}

/// 单行 `[]` 可直接作为真实列表追加并参与拼接。
#[test]
fn single_line_empty_list_supports_append_and_join() {
    let src = "\n[f]main\nlet 行们:[]\n行们+:甲\n行们+:乙\n\x24字符拼接 , %行们%\x24\n";
    assert_eq!(run_src(src), "甲,乙");
}

/// 类型标注写在变量名之后：`let 名=类型:值`。
#[test]
fn typed_decl_puts_type_after_name() {
    let src = "\n[f]main\nlet a=数值:1\n%a%\n";
    assert_eq!(run_src(src).trim(), "1");
}

/// 省略声明关键字：`名=类型:值` 等价 `let 名=类型:值`。
#[test]
fn typed_decl_without_keyword_is_let() {
    let src = "\n[f]main\na=数值:1\n[%a%+1]\nb=文本:内容\n%b%\n";
    assert_eq!(run_src(src), "2内容");
}

/// 结构体数组类型 `@结构体名[]` 可直接声明，右值按字段类型逐项校验。
#[test]
fn typed_decl_struct_array_from_json() {
    let src = "\n[JSON]a\na=文本\n\n[f]main\na=@a[]:[{\"a\":\"ok\"}]\n%a%\n";
    assert_eq!(run_src(src).trim(), "[{\"a\":\"ok\"}]");
}

/// `@[]结构体名` 与 `@结构体名[]` 两种数组写法等价。
#[test]
fn typed_decl_struct_array_accepts_both_orders() {
    let src = "\n[JSON]a\na=文本\n\n[f]main\nlet 列=@[]a:[{\"a\":\"ok\"}]\n%列%\n";
    assert_eq!(run_src(src).trim(), "[{\"a\":\"ok\"}]");
}

/// 结构体数组元素类型不符时抛可捕获的类型错误，变量不写入。
#[test]
fn typed_decl_struct_array_rejects_bad_item() {
    let src = "\n[JSON]a\na=文本\n\n[f]main\ntry=错:\n    列=@a[]:[{\"a\":1}]\n结束\n信息=%错.信息%\n存在=$存在变量 列$\n";
    let out = run_src(src);
    assert!(out.contains("变量「列」"), "output was {out:?}");
    assert!(out.contains("存在=false"), "output was {out:?}");
}
