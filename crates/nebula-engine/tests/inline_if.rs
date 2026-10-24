//! 行内判断（`如果:` / `否则如果:` / `否则` / `如果尾`）字节码编译行为基准。
//!
//! 用例为 `golden` 基准，覆盖行内判断的编译语义。

use nebula_engine::{dic_run, NebulaDic};

/// 把正文行拼成词库并执行 `main`（行内判断属旧语法，需 `//@Nebula`）。
fn run_body(body: &[&str]) -> String {
    let mut src = String::from("//@Nebula\n\n[f]main\n");
    for line in body {
        src.push_str(line);
        src.push('\n');
    }
    let d = NebulaDic::from_text("t.n", &src);
    dic_run(&d, "main")
}

/// 以完整词库源码（含头部指令）执行 `main`。
fn run_src(src: &str) -> String {
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn golden_inline_if_cases() {
    // (名称, 正文行, 期望输出)
    let cases: &[(&str, &[&str], &str)] = &[
        // —— 命中 / 未命中 + 如果尾 ——
        (
            "行内判断真",
            &["x:1", "如果:%x%==1", "是", "如果尾", "后"],
            "是后",
        ),
        (
            "行内判断假",
            &["x:2", "如果:%x%==1", "是", "如果尾", "后"],
            "后",
        ),
        // —— 否则（无 如果尾）：else 正文延续到块末尾 ——
        (
            "行内判断否则",
            &["x:2", "如果:%x%==1", "是", "否则", "否"],
            "否",
        ),
        (
            "行内判断否则真",
            &["x:1", "如果:%x%==1", "是", "否则", "否"],
            "是",
        ),
        // —— 否则如果 链（无 如果尾）——
        (
            "行内判断elif否则",
            &[
                "x:2",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
            ],
            "二",
        ),
        (
            "行内判断elif否则无命中",
            &[
                "x:3",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
            ],
            "三",
        ),
        // —— 否则如果 链 + 如果尾 ——
        (
            "行内判断elif尾后首分支",
            &[
                "x:1",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "如果尾",
                "后",
            ],
            "一后",
        ),
        (
            "行内判断elif尾后末分支",
            &[
                "x:2",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "如果尾",
                "后",
            ],
            "二后",
        ),
        (
            "行内判断elif尾后无命中",
            &[
                "x:3",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "如果尾",
                "后",
            ],
            "后",
        ),
        // —— 否则 + 如果尾 ——
        (
            "行内判断否则尾后真",
            &["x:1", "如果:%x%==1", "是", "否则", "否", "如果尾", "后"],
            "是后",
        ),
        (
            "行内判断否则尾后假",
            &["x:2", "如果:%x%==1", "是", "否则", "否", "如果尾", "后"],
            "否后",
        ),
        // —— 否则如果 + 否则 + 如果尾 ——
        (
            "行内判断elif否则尾后首",
            &[
                "x:1",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
                "如果尾",
                "后",
            ],
            "一后",
        ),
        (
            "行内判断elif否则尾后中",
            &[
                "x:2",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
                "如果尾",
                "后",
            ],
            "二后",
        ),
        (
            "行内判断elif否则尾后末",
            &[
                "x:3",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
                "如果尾",
                "后",
            ],
            "三后",
        ),
        // —— 英文缩写 if:/elif:/else ——
        (
            "行内判断英文",
            &["x:3", "if:%x%==1", "是", "elif:%x%==2", "二", "else", "三"],
            "三",
        ),
        // —— 返回 + 如果尾 ——
        (
            "行内判断返回尾",
            &["x:1", "如果:%x%==1", "是", "返回", "如果尾", "后"],
            "是",
        ),
        (
            "行内判断返回尾假",
            &["x:2", "如果:%x%==1", "是", "返回", "如果尾", "后"],
            "后",
        ),
        // —— 嵌套在循环体内 ——
        (
            "行内判断在循环",
            &["循环>i=4", "如果:%i%==2", "命中", "如果尾", "%i%", "<循环"],
            "1命中234",
        ),
        (
            "行内判断elif在循环",
            &[
                "循环>i=4",
                "如果:%i%==2",
                "二",
                "否则如果:%i%==3",
                "三",
                "否则",
                "其他",
                "%i%",
                "<循环",
            ],
            "其他1二三其他4",
        ),
        // —— 嵌套在判断框分支内 ——
        (
            "行内判断在判断框",
            &[
                "x:1",
                "如果>%x%==1",
                "如果:%x%==1",
                "内命中",
                "如果尾",
                "外",
                "<如果",
            ],
            "内命中外",
        ),
        (
            "行内判断elif在判断框",
            &[
                "x:1",
                "如果>%x%==1",
                "如果:%x%==1",
                "一",
                "否则如果:%x%==2",
                "二",
                "否则",
                "三",
                "<如果",
                "后",
            ],
            "一后",
        ),
    ];

    for (name, body, want) in cases {
        let got = run_body(body);
        assert_eq!(&got, want, "用例 {name}: 实际={got:?}");
    }
}

/// 回归：`如果尾` 是闭合标记，绝不能作为普通文本输出。
#[test]
fn endif_is_not_emitted_as_text() {
    let got = run_body(&["如果:1==1", "命中", "如果尾", "尾部"]);
    assert_eq!(got, "命中尾部", "got {got:?}");
}

/// 嵌套 `如果:`（位于 `否则` 正文内）：扫描 else 正文时需跳过内层
/// `如果:` … `如果尾`，避免把内层闭合误当外层闭合。
#[test]
fn nested_inline_if_inside_else() {
    let body = [
        "如果:%x%==9",
        "A",
        "否则",
        "如果:%x%==1",
        "B",
        "如果尾",
        "C",
        "如果尾",
        "D",
    ];
    let mut with1 = vec!["x:1"];
    with1.extend_from_slice(&body);
    assert_eq!(run_body(&with1), "BCD", "else 内层命中");

    let mut with9 = vec!["x:9"];
    with9.extend_from_slice(&body);
    assert_eq!(run_body(&with9), "AD", "外层命中并跳到 如果尾 之后继续");
}

/// 头部 `//@Nebula2`：`如果:` 用缩进表示块，无需 `如果尾`。
#[test]
fn indent_if_mode_basic() {
    let src = "\
//@Nebula2

[f]main
x:2
如果:%x%==1
    一
否则如果:%x%==2
    二
否则
    三
尾部
";
    assert_eq!(run_src(src), "二尾部");
}

/// Nebula2：`try:变量` 用缩进划分块，反缩进自动结束（无需 `<测试`）。
#[test]
fn indent_if_mode_try_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
try:错
    $报错 出错了$
    不应输出
尾部
捕获=%错%|尾
";
    assert_eq!(run_src(src), "尾部捕获=出错了|尾");
}

/// Nebula2：try 块结束后继续写 `如果:`，两者互不干扰。
#[test]
fn indent_if_mode_try_then_if_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
try:错
    $报错 内层$
后续
如果:1==1
    命中
尾部
捕获=%错%|尾
";
    assert_eq!(run_src(src), "后续命中尾部捕获=内层|尾");
}

/// Nebula2：格式化保留 `try:` 缩进块且不破坏语义（幂等）。
#[test]
fn indent_if_mode_formatter_keeps_try_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
try:错
    语句
尾部
";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    语句"), "formatted: {formatted:?}");
    assert_eq!(run_src(&formatted), "语句尾部");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

/// Nebula2：`循环:循环头` 用缩进划分块，反缩进自动结束（无需 `<循环`）。
#[test]
fn indent_if_mode_loop_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
结果:
循环:i=3
    结果:%结果%%i%
尾部
%结果%
";
    assert_eq!(run_src(src), "尾部123");
}

/// Nebula2：嵌套 `循环:` 按缩进配对，反缩进由内向外闭合。
#[test]
fn indent_if_mode_nested_loop_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
结果:
循环:外=1~2
    循环:内=1~2
        结果:%结果%%外%%内%
尾部
%结果%
";
    assert_eq!(run_src(src), "尾部11122122");
}

/// Nebula2：格式化保留 `循环:` 缩进块且不破坏语义（幂等）。
#[test]
fn indent_if_mode_formatter_keeps_loop_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
结果:
循环:i=2
    结果:%结果%%i%
尾部
%结果%
";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(
        formatted.contains("    结果:%结果%%i%"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "尾部12");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

/// Nebula2：`遍历:遍历头` 用缩进划分块，无需 `<遍历`。
#[test]
fn indent_if_mode_foreach_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
数据::[\"a\",\"b\"]
遍历:k,v=%数据%
    %v%
尾部
";
    assert_eq!(run_src(src), "ab尾部");
}

/// Nebula2：`死循环:条件` 按 while 语义执行（`判断循环` 已并入 `死循环`）。
#[test]
fn indent_if_mode_while_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
i:0
结果:
死循环:%i%<3
    i:$计算 %i% + 1$
    结果:%结果%%i%
尾部
%结果%
";
    assert_eq!(run_src(src), "尾部123");
}

/// Nebula2：`死循环:` 用缩进划分块，靠 `>终止循环` 退出。
#[test]
fn indent_if_mode_dead_loop_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
i:0
结果:
死循环:
    i:$计算 %i% + 1$
    结果:%结果%%i%
    如果:%i%>=3
        >终止循环
尾部
%结果%
";
    assert_eq!(run_src(src), "尾部123");
}

/// Nebula2：`JSON:变量={}` 用缩进划分块，无需 `<JSON`。
#[test]
fn indent_if_mode_json_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
JSON:obj={}
    x:=1
    y:=2
尾部
%obj%
";
    assert_eq!(run_src(src), "尾部{\"x\":1,\"y\":2}");
}

/// Nebula2：`变量:[函数=参数]` 定义后用 `$变量$` 调用，无需 `<函数` / `执行函数:`。
#[test]
fn indent_if_mode_func_block() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
问候:[函数=1]
    你好%触发词%
$问候 世界$
";
    assert_eq!(run_src(src), "你好世界");
}

/// Nebula2：`#:$变量$` 异步调用函数框，不阻塞、不写入当前输出。
#[test]
fn indent_if_mode_async_func_call() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
问候:[函数=1]
    你好
#:$问候$
尾部
";
    assert_eq!(run_src(src), "尾部");
}

/// Nebula2：格式化保留 JSON / 函数缩进块且不破坏语义（幂等）。
#[test]
fn indent_if_mode_formatter_keeps_json_and_func_blocks() {
    nebula_engine::init();
    let src = "\
//@Nebula2

[f]main
JSON:obj={}
    x:=1
结果:[函数=0]
    甲
%obj%|$结果$
";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    x:=1"), "formatted: {formatted:?}");
    assert!(
        formatted.contains("    甲"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "{\"x\":1}|甲");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

/// Nebula2：条件为假时整体跳过，后续同层内容照常输出。
#[test]
fn indent_if_mode_false_skips_block() {
    let src = "\
//@Nebula2

[f]main
x:2
如果:%x%==1
    甲
    乙
尾部
";
    assert_eq!(run_src(src), "尾部");
}

/// Nebula2：嵌套 `如果:` 按缩进配对，`否则` 归属最近一层。
#[test]
fn indent_if_mode_nested() {
    let src = "\
//@Nebula2

[f]main
a:1
如果:%a%==1
    外真
    如果:1==1
        内真
    否则
        内否
    尾内
否则
    外否
尾外
";
    assert_eq!(run_src(src), "外真内真尾内尾外");
}

/// Nebula2：分支内缩进的注释行仍是注释，不会被当成正文输出。
#[test]
fn indent_if_mode_ignores_indented_comments() {
    let src = "\
//@Nebula2

[f]main
如果:1==1
    // 注释
    命中
尾部
";
    assert_eq!(run_src(src), "命中尾部");
}

/// Nebula2：格式化按 `如果:` 缩进重排，且不破坏语义（幂等）。
#[test]
fn indent_if_mode_formatter_keeps_semantics() {
    let src = "\
//@Nebula2

[f]main
如果:1==1
    命中
否则
    否
尾部
";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    命中"), "formatted: {formatted:?}");
    assert!(formatted.contains("\n否则\n"), "formatted: {formatted:?}");
    assert_eq!(run_src(&formatted), "命中尾部");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}

/// Nebula2 模式下显式 `如果>` / `<如果` 框仍兼容。
#[test]
fn indent_if_mode_allows_explicit_if_block() {
    let src = "\
//@Nebula2

[f]main
x:1
如果>%x%==1
    甲
<如果
尾部
";
    assert_eq!(run_src(src), "甲尾部");
}

/// 新版 Python 风格判断：`如果 条件:` / `否则如果 条件:` / `否则:`。
#[test]
fn indent_if_mode_python_style_headers() {
    let src = "\
[f]main
x:2
如果 %x% == 1:
    一
否则如果 %x% == 2:
    二

    二点五
否则:
    三
尾部
";
    assert_eq!(run_src(src), "二二点五尾部");
    // 格式化后语义不变。
    let formatted = nebula_engine::format::format_dic(src);
    assert_eq!(run_src(&formatted), "二二点五尾部");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);

    // 原有 `如果:条件` 写法继续兼容。
    let src = "\
[f]main
x:1
如果:%x%==1
    命中
否则
    未命中
尾部
";
    assert_eq!(run_src(src), "命中尾部");

    // 嵌套 Python 风格判断。
    let src = "\
[f]main
如果 1 == 1:
    如果 2 == 2:
        内
    外
尾部
";
    assert_eq!(run_src(src), "内外尾部");
}

/// 新版 Python 风格循环 / 遍历 / while 块头：`循环 头:`、`遍历 头:`、`死循环 条件:`。
#[test]
fn indent_if_mode_python_style_block_headers() {
    let src = "\
[f]main
结果:
循环 i=3:
    结果:%结果%%i%
数据::[\"a\",\"b\"]
遍历 k,v=%数据%:
    结果:%结果%%v%
n:0
死循环 %n% < 2:
    n:$计算 %n% + 1$
    结果:%结果%%n%
匹配:%n%
    如果:2|二
        结果:%结果%末
    否则
        结果:%结果%他
尾部
%结果%
";
    assert_eq!(run_src(src), "尾部123ab12末");

    // `try 变量:` + 原有冒号写法继续兼容。
    let src = "\
[f]main
try 错:
    $报错 出错了$
    不应输出
尾部
捕获=%错%|尾
";
    assert_eq!(run_src(src), "尾部捕获=出错了|尾");
}

/// 死循环带循环变量：`死循环 i:` / `死循环:i` 都是「无限循环 + 计数变量」（每轮 +1）；
/// 纯 `%变量%` 条件仍按 while 处理。
#[test]
fn indent_if_mode_dead_loop_with_counter() {
    let src = "\
[f]main
i:0
死循环 i:
    第%i%轮
    如果 %i% >= 3:
        >终止循环
";
    assert_eq!(run_src(src), "第1轮第2轮第3轮");

    let src = "\
[f]main
i:0
死循环:i
    第%i%轮
    如果 %i% >= 3:
        >终止循环
";
    assert_eq!(run_src(src), "第1轮第2轮第3轮");

    let src = "\
[f]main
开关:false
死循环 %开关%:
    不应输出
";
    assert_eq!(run_src(src), "");
}

/// Nebula2 模式下的缩进诊断（`NEB0011`）。
fn indent_issues(lines: &[&str]) -> Vec<String> {
    let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    let bv = nebula_engine::parser::build_dic("t.n", &owned);
    bv.warnings
        .iter()
        .filter(|w| w.code == "NEB0011")
        .map(|w| w.text.clone())
        .collect()
}

#[test]
fn indent_if_mode_rejects_unexpected_indent() {
    let w = indent_issues(&[
        "//@Nebula2",
        "",
        "[f]main",
        "如果:1==1",
        "    甲",
        "        乙",
    ]);
    assert!(w.iter().any(|t| t.contains("意外的缩进")), "实际：{:?}", w);
}

#[test]
fn indent_if_mode_rejects_bad_dedent() {
    let w = indent_issues(&["//@Nebula2", "", "[f]main", "如果:1==1", "    甲", "  乙"]);
    assert!(
        w.iter()
            .any(|t| t.contains("反缩进没有匹配任何外层缩进层级")),
        "实际：{:?}",
        w
    );
}

#[test]
fn indent_if_mode_requires_indented_body() {
    let w = indent_issues(&["//@Nebula2", "", "[f]main", "如果:1==1", "尾部"]);
    assert!(
        w.iter().any(|t| t.contains("后面需要缩进的正文")),
        "实际：{:?}",
        w
    );
}

#[test]
fn indent_if_mode_rejects_misaligned_else() {
    let w = indent_issues(&[
        "//@Nebula2",
        "",
        "[f]main",
        "如果:1==1",
        "    甲",
        "  否则",
        "    乙",
    ]);
    assert!(
        w.iter().any(|t| t.contains("必须与其 `如果:` 同缩进")),
        "实际：{:?}",
        w
    );
}

#[test]
fn indent_if_mode_rejects_top_level_indent_and_mixed_ws() {
    let w = indent_issues(&["//@Nebula2", "", "[f]main", "    甲", " \t乙"]);
    assert!(
        w.iter().any(|t| t.contains("顶层语句不能有前导缩进")),
        "实际：{:?}",
        w
    );
    assert!(
        w.iter().any(|t| t.contains("不能混用空格和制表符")),
        "实际：{:?}",
        w
    );
}

#[test]
fn indent_if_mode_valid_code_has_no_indent_issues() {
    let w = indent_issues(&[
        "//@Nebula2",
        "",
        "[f]main",
        "如果:1==1",
        "    甲",
        "    如果:1==1",
        "        乙",
        "    否则",
        "        丙",
        "尾部",
    ]);
    assert!(w.is_empty(), "有效缩进不应报错，实际：{:?}", w);
}

#[test]
fn indent_if_mode_ignores_leaf_block_indent() {
    let w = indent_issues(&[
        "//@Nebula2",
        "",
        "[f]main",
        "如果:1==1",
        "    a:{",
        "        \"k\": 1",
        "    }",
        "    b:\"\"\"",
        "        任意缩进",
        "    \"\"\"",
        "    乙",
        "尾部",
    ]);
    assert!(w.is_empty(), "字面内容块的缩进不应报错，实际：{:?}", w);
}

#[test]
fn indent_if_mode_allows_explicit_block_indent() {
    let w = indent_issues(&[
        "//@Nebula2",
        "",
        "[f]main",
        "循环>i=2",
        "    如果:%i%==1",
        "        甲",
        "    <如果",
        "<循环",
        "判断循环>0==0",
        "    >终止循环",
        "<循环",
        "遍历>v=[1]",
        "    %v%",
        "<遍历",
    ]);
    assert!(w.is_empty(), "显式块正文缩进不应报错，实际：{:?}", w);
}

/// Nebula2：显式 `如果尾` 仍可关闭最近一层。
#[test]
fn indent_if_mode_allows_explicit_endif() {
    let src = "\
//@Nebula2

[f]main
如果:1==1
    命中
如果尾
尾部
";
    assert_eq!(run_src(src), "命中尾部");
}

/// Nebula2：`匹配:` 用缩进表示分支，无需 `匹配>` / `<匹配`。
#[test]
fn indent_match_mode_basic() {
    let src = "\
//@Nebula2

[f]main
x:b
匹配:%x%
    如果:a
        甲
    如果:b
        乙
    否则
        丙
尾部
";
    assert_eq!(run_src(src), "乙尾部");
}

/// Nebula2：`匹配:` 未命中时走 `否则`；无 `否则` 时输出空。
#[test]
fn indent_match_mode_default_and_miss() {
    let with_default = "\
//@Nebula2

[f]main
x:z
匹配:%x%
    如果:a
        甲
    否则
        其他
尾部
";
    assert_eq!(run_src(with_default), "其他尾部");

    let without_default = "\
//@Nebula2

[f]main
x:z
匹配:%x%
    如果:a
        甲
尾部
";
    assert_eq!(run_src(without_default), "尾部");
}

/// Nebula2：`匹配:` 嵌套在 `如果:` 中，格式化后语义不变且幂等。
#[test]
fn indent_match_mode_nested_in_if_and_formatter() {
    let src = "\
//@Nebula2

[f]main
x:b
如果:1==1
    匹配:%x%
        如果:b
            乙
    尾内
尾部
";
    let formatted = nebula_engine::format::format_dic(src);
    assert!(formatted.contains("    匹配:%x%"), "formatted: {formatted:?}");
    assert!(
        formatted.contains("        如果:b"),
        "formatted: {formatted:?}"
    );
    assert_eq!(run_src(&formatted), "乙尾内尾部");
    assert_eq!(nebula_engine::format::format_dic(&formatted), formatted);
}
