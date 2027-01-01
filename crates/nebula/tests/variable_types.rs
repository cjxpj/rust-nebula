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
    let src = "\n[f]main\ntry=错:\n    let a=数值:abc\n结尾\n信息=%错.信息%\n存在=$存在变量 a$\n";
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
    let src = "\n[f]main\nlet a=@[数值]:[1, 2]\n数量=$JSON长度 %a%$\n";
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

/// 多行匿名结构类型块：`a=@{ 键=文本 ... }` 折叠成 `@{键:文本, ...}` 类型声明。
#[test]
fn typed_multiline_anon_struct_block_declares_type() {
    let src = "\n[f]main\na=@{\n键=文本\n键2=任意\n键3=@[文本]\n}\n存在=$存在变量 a$\n$是空文本 %a%$\na:{\"键\":\"甲\",\"键2\":1,\"键3\":[\"x\",\"y\"]}\n%a.键%|%a.键3%\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "output was {out:?}");
    assert!(out.contains("甲|[\"x\",\"y\"]"), "output was {out:?}");
}

/// 多行匿名结构类型块后续写入按字段类型校验：字段类型不符 / 缺字段 / 多余字段抛可捕获错误。
#[test]
fn typed_multiline_anon_struct_block_checks_writes() {
    let base = "\n[f]main\na=@{\n键=文本\n键2=任意\n键3=@[文本]\n}\n";
    let bad_field = format!(
        "{base}try=错:\n    a:{{\"键\":\"甲\",\"键2\":1,\"键3\":[\"x\",2]}}\n结尾\n%错.信息%\n"
    );
    let out = run_src(&bad_field);
    assert!(out.contains("字段「键3」[1]"), "output was {out:?}");
    assert!(out.contains("期望 文本"), "output was {out:?}");
    let missing = format!("{base}try=错:\n    a:{{\"键\":\"甲\"}}\n结尾\n%错.信息%\n");
    let out = run_src(&missing);
    assert!(out.contains("字段「键2」缺少"), "output was {out:?}");
    let extra = format!(
        "{base}try=错:\n    a:{{\"键\":\"甲\",\"键2\":1,\"键3\":[],\"多\":1}}\n结尾\n%错.信息%\n"
    );
    let out = run_src(&extra);
    assert!(out.contains("多余字段「多」"), "output was {out:?}");
}

/// `键?=` 可缺省字段：`[JSON]` 正文与多行匿名结构块都支持，缺字段通过、类型不符报错。
#[test]
fn optional_key_question_eq_decl() {
    let src = "\n[JSON]用户\n名?=文本\n年龄?=\n\n[f]main\nu:@用户\nu.名:甲\n%u%\ntry=错:\n    v:@用户\n    v.名:{\"x\":1}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(
        out.contains("{\"名\":\"甲\"}") || out.contains("{\"名\": \"甲\"}"),
        "缺可选字段应通过: {out:?}"
    );
    assert!(out.contains("字段「名」"), "类型不符应报错: {out:?}");
    let src2 = "\n[f]main\nlet a=@{\n名?=文本\n}\ntry=错:\n    a:{\"名\":1}\n结尾\n%错.信息%\n";
    let out = run_src(src2);
    assert!(
        out.contains("字段「名」"),
        "多行块 `键?=类型` 应校验: {out:?}"
    );
}

/// `键?` 简写：多行匿名结构块与单行 `@{}` 类型里的可缺省任意类型字段。
#[test]
fn optional_bare_question_in_struct_forms() {
    let src = "\n[f]main\nlet a=@{\n名?\n}\na:{\"名\":\"甲\"}\n%a.名%\nlet b=@{名?}:{\"名\":{\"x\":1}}\n%b.名.x%\n";
    let out = run_src(src);
    assert!(out.contains("甲"), "output was {out:?}");
    assert!(out.contains("1"), "output was {out:?}");
}

/// 旧写法 `键=?` / `键=?类型` 报迁移提示；`a=?@{` 旧头提示改 `?=@{`。
#[test]
fn removed_optional_forms_report_hint() {
    nebula::init();
    let src = "\n[JSON]用户\n名=?文本\n\n[f]main\n%1%\n";
    let warns = nebula::runtime::dict::runner::check_dic("t.n", src).expect("词库应能编译");
    assert!(
        warns.iter().any(|w| w.text.contains("?=类型")),
        "应提示迁移到 `键?=类型`: {warns:?}"
    );
    let src2 = "\n[f]main\na=?@{\n键=文本\n}\n";
    let warns2 = nebula::runtime::dict::runner::check_dic("t2.n", src2).expect("词库应能编译");
    assert!(
        warns2.iter().any(|w| w.text.contains("?=@{")),
        "应提示迁移到 `?=@{{`: {warns2:?}"
    );
}

/// 变量级可空头 `a?=@{`：null 值放行，非空值按字段校验。
#[test]
fn optional_variable_multiline_head() {
    let src = "\n[f]main\na?=@{\n名=文本\n}\na:null\n存在=$存在变量 a$\ntry=错:\n    a:{\"名\":1}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "null 应放行: {out:?}");
    assert!(out.contains("字段「名」"), "非空值应按字段校验: {out:?}");
}

/// 闭合行 `}:值` 的值按声明类型逐字段校验：空对象缺必填字段报错，可空字段放行。
#[test]
fn typed_multiline_block_close_value_is_checked() {
    let missing = "\n[f]main\ntry=错:\n    a=@{\n    a=文本\n    }:{}\n结尾\n信息=%错.信息%\n";
    let out = run_src(missing);
    assert!(
        out.contains("信息=变量「a」字段「a」缺少，期望 文本"),
        "output was {out:?}"
    );
    let optional = "\n[f]main\na=@{\na?=文本\n}:{}\n存在=$存在变量 a$\n";
    let out = run_src(optional);
    assert!(out.contains("存在=true"), "output was {out:?}");
    let filled = "\n[f]main\na=@{\na=文本\n}:{\"a\":\"甲\"}\n%a.a%\n";
    let out = run_src(filled);
    assert!(out.contains("甲"), "output was {out:?}");
}

/// 多行匿名结构类型块支持 `let` / `const`、闭合行带值、嵌套匿名结构块与可空写法。
#[test]
fn typed_multiline_anon_struct_block_forms() {
    let src = "\n[f]main\nlet a=@{\n    键=文本\n    标签=@[文本]\n}:{\"键\":\"甲\",\"标签\":[\"x\"]}\nconst b=@{\n    信息=@{\n        名=文本\n    }\n    可选?=文本\n}:{\"信息\":{\"名\":\"乙\"}}\n%b.信息.名%|%a.键%|\n";
    let out = run_src(src);
    assert!(out.contains("乙|甲|"), "output was {out:?}");
}

/// `[JSON]` 内联结构声明块里的 `@[文本]` 字段类型按列表逐项校验。
#[test]
fn json_inline_shape_array_field_is_checked() {
    let src = "\n[JSON]项\nn=@[文本]\n\n[f]main\nx=@项:{\"n\":[\"a\"]}\n好=%x.n%\ntry=错:\n    y=@项:{\"n\":[\"a\",1]}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("好=[\"a\"]"), "output was {out:?}");
    assert!(out.contains("期望 文本"), "output was {out:?}");
}

/// `[JSON]` 内联结构声明块 `a=@{ 键=文本 ... }` 支持 `任意` 与 `@[文本]` 字段类型。
#[test]
fn json_inline_nested_shape_block_accepts_new_types() {
    let src = "\n[JSON]数据\na=@{\n键=文本\n键2=任意\n键3=@[文本]\n}\n\n[f]main\n%数据%\nx=@数据:{\"a\":{\"键\":\"甲\",\"键2\":1,\"键3\":[\"x\"]}}\n%x.a.键3%\ntry=错:\n    y=@数据:{\"a\":{\"键\":1,\"键2\":1,\"键3\":[]}}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("{}"), "output was {out:?}");
    assert!(out.contains("[\"x\"]"), "output was {out:?}");
    assert!(out.contains("字段「a」字段「键」"), "output was {out:?}");
}

/// 多行匿名结构类型块嵌套字段在校验时按嵌套结构逐项检查。
#[test]
fn typed_multiline_anon_struct_nested_checks() {
    let src = "\n[f]main\na=@{\n信息=@{\n名=文本\n}\n标签=@[文本]\n}\ntry=错:\n    a:{\"信息\":{\"名\":1},\"标签\":[]}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("字段「信息」字段「名」"), "output was {out:?}");
}

/// 多行匿名结构类型块带值时挂接 schema：后续字段写入按声明校验并拒绝未知字段。
#[test]
fn typed_multiline_anon_struct_block_field_writes_are_checked() {
    let src = "\n[f]main\nlet a=@{\n    键=文本\n    键3=@[文本]\n}:{\"键\":\"甲\",\"键3\":[\"x\"]}\na.键:乙\na.键3+:y\n%a.键%|%a.键3%\ntry=错:\n    a.不存在:1\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("乙|[\"x\",\"y\"]"), "output was {out:?}");
    assert!(out.contains("没有字段「不存在」"), "output was {out:?}");
}

/// 结构体数组元素类型不符时抛可捕获的类型错误，变量不写入。
#[test]
fn typed_decl_struct_array_rejects_bad_item() {
    let src = "\n[JSON]a\na=文本\n\n[f]main\ntry=错:\n    列=@a[]:[{\"a\":1}]\n结尾\n信息=%错.信息%\n存在=$存在变量 列$\n";
    let out = run_src(src);
    assert!(out.contains("变量「列」"), "output was {out:?}");
    assert!(out.contains("存在=false"), "output was {out:?}");
}

/// 中文全角 `？` 与半角 `?` 等价：变量标注、`[JSON]` 字段、函数参数 / 返回类型都按可空或可缺省处理。
#[test]
fn fullwidth_question_mark_marks_optional_types() {
    let src = "\n[JSON]地址\n城市=文本\n\n[JSON]用户\n名？=文本\n年龄=数值？\n地址=@地址？\n备注？\n\n[JSON]配置\n地址？=@{\n    城市？=文本\n}\n\n[函数]问候 名字=文本？ => 文本？\n你好，%名字%\n\n[f]main\nlet 可选=数值？:3\n%可选%\nu:$创建JSON 用户 {\"年龄\":18,\"备注\":\"有\"}$\n%u%\n$问候 张三$\nev:$创建JSON 配置 {}$\n%ev%\ntry=错:\n    let 坏=数值？:abc\n结尾\n%错.信息%\ntry=错2:\n    v:$创建JSON 用户 {\"地址\":{\"城市\":1}}$\n结尾\n%错2.信息%\n";
    let out = run_src(src);
    assert!(out.contains("3"), "变量全角可选类型应通过: {out:?}");
    assert!(
        out.contains("\"年龄\":18"),
        "可缺省字段赋值后应保留: {out:?}"
    );
    assert!(
        out.contains("你好，张三"),
        "函数参数 / 返回类型应接受全角可选: {out:?}"
    );
    assert!(out.contains("{}"), "可选嵌套结构缺省应通过: {out:?}");
    assert!(
        out.contains("变量「坏」"),
        "变量全角可选类型仍应校验: {out:?}"
    );
    assert!(
        out.contains("字段「地址」字段「城市」"),
        "可选结构体字段类型仍应校验: {out:?}"
    );
}

/// 全角 `？` 在多行匿名结构类型块头、字段可缺省与字段类型后缀中同样生效。
#[test]
fn fullwidth_question_mark_in_multiline_type_blocks() {
    let src = "\n[f]main\na？=@{\n    名？=文本\n    年龄=数值？\n    标签？\n}:{}\n存在=$存在变量 a$\n%存在%\na:null\n通过\ntry=错:\n    b？=@{\n        名？=文本\n    }\n    b:{\"名\":1}\n结尾\n%错.信息%\n";
    let out = run_src(src);
    assert!(out.contains("存在=true"), "全角可空块头应识别: {out:?}");
    assert!(out.contains("通过"), "可空字段缺省与 null 应通过: {out:?}");
    assert!(
        out.contains("字段「名」"),
        "字段后缀全角可选仍应校验: {out:?}"
    );
}
