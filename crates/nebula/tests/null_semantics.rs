//! L4：空值（Null）、?? 合并、?: 三元与可选链。
use nebula::{dic_run, init, NebulaDic};

fn run_src(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("null_semantics.n", src);
    dic_run(&d, "main")
}

#[test]
fn null_and_empty_text_are_distinct() {
    let src = "\n[f]main\na:null\ng:null\nh:[空]\nb:空\nc=$是空文本 %a%$\nd=$是空文本 %b%$\ne=$是空 %a%$\nf=$是空 %b%$\nz=$是空 %g%$\ni=$是空 %h%$\nj=$是空文本 %h%$\nr=$文本长度 %h%$\nx=a=%a%\ny=b=%b%\n";
    let out = run_src(src);
    assert!(out.contains("x=a="), "Null 应输出为空文本：{out:?}");
    assert!(out.contains("y=b=空"), "文本「空」不应变成 Null：{out:?}");
    assert!(out.contains("c=true"), "$是空文本 对 Null 应为真：{out:?}");
    assert!(
        out.contains("d=false"),
        "$是空文本 对文本「空」应为假：{out:?}"
    );
    assert!(out.contains("e=true"), "$是空 对 Null 应为真：{out:?}");
    assert!(out.contains("f=false"), "$是空 对文本「空」应为假：{out:?}");
    assert!(out.contains("z=true"), "null 应存成 Null：{out:?}");
    assert!(out.contains("i=false"), "[空] 不应是 Null：{out:?}");
    assert!(
        out.contains("j=false"),
        "[空] 不应是空文本：{out:?}"
    );
    assert!(
        out.contains("r=3"),
        "[空] 应按普通文本原样保留：{out:?}"
    );
}

#[test]
fn bare_null_literal_assigns_null() {
    let src = "\n[f]main\na:null\nlet c:null\np,q:null\n甲=$是空 %a%$\n丙=$是空 %c%$\n丁=$是空 %p%$\n戊=$是空 %q%$\nx=a=%a%\nz=[null==null]\n";
    let out = run_src(src);
    for key in ["甲=true", "丙=true", "丁=true", "戊=true"] {
        assert!(out.contains(key), "null 赋值应为 Null：{key} 缺失，输出 {out:?}");
    }
    assert!(out.contains("x=a="), "Null 应输出为空文本：{out:?}");
    assert!(out.contains("z=1"), "[null==null] 应为真：{out:?}");
}

#[test]
fn bracket_null_is_not_null_literal() {
    let src = "\n[f]main\nb:[null]\n是=$是空 %b%$\n值:%b%\n";
    let out = run_src(src);
    assert!(!out.contains("是=true"), "[null] 不应再是 Null：{out:?}");
}

#[test]
fn null_literal_append_keeps_null() {
    let src = "\n[f]main\n列:[]\n列+:null\n对象:{\"列\":[]}\n对象.列+:null\n长=$JSON长度 %列%$\n列值:$JSON解析 %列% 0$\n对象值:$JSON解析 %对象.列% 0$\n甲=$是空 %列值%$\n乙=$是空 %对象值%$\n";
    let out = run_src(src);
    assert!(out.contains("长=1"), "null 追加应生成一个元素：{out:?}");
    assert!(out.contains("甲=true"), "列表追加 null 应保持 Null：{out:?}");
    assert!(out.contains("乙=true"), "对象字段追加 null 应保持 Null：{out:?}");
}

#[test]
fn coalesce_falls_back_only_for_null() {
    let src = "\n[f]main\nu:{\"昵称\":null}\nv:{\"昵称\":\"小明\"}\ne:\na=[ %u?.昵称% ?? \"匿名\" ]\nb=[ %v?.昵称% ?? \"匿名\" ]\nc=[ %e% ?? \"匿名\" ]\nd=[ %u.昵称% ?? \"匿名\" ]\n";
    let out = run_src(src);
    assert_eq!(
        out, "a=匿名b=小明c=d=匿名",
        "?? 只应在 Null 时回退，JSON null 走普通路径也要识别"
    );
}

#[test]
fn ternary_supports_design_form() {
    let src = "\n[f]main\nage:20\nr=[ %age% >= 18 ?: \"成年\" : \"未成年\" ]\nage:12\ns=[ %age% >= 18 ?: \"成年\" : \"未成年\" ]\n";
    let out = run_src(src);
    assert_eq!(out, "r=成年s=未成年", "?: 三元分支错误");
}

#[test]
fn elvis_falls_back_when_left_is_empty() {
    // 只写一支的 `?:`：左值非空取左值，空 / 缺失取回退值。
    // 空变量在文本层会丢掉左操作数，引擎要补空串才能还原成 elvis。
    let src = "\n[f]main\nu:{\"c\":8192}\nv:{\"c\":\"\"}\nw:{}\na=[%u.c%?:128000]\nb=[%v.c%?:128000]\nc=[%w.c%?:128000]\n";
    let out = run_src(src);
    assert_eq!(
        out, "a=8192b=128000c=128000",
        "elvis 应在空文本 / 缺失键时回退：{out:?}"
    );
}

#[test]
fn elvis_uses_php_style_truthiness() {
    // PHP `?:`：只有假值才回退（`0` / `0.0` / 空文本 / 文本 `"0"`）。
    // 文本不 trim、也不认 `"false"` / `"否"` 为假；左侧变量**不用套引号**，右侧可写裸文本。
    let src = "\n[f]main\n零:{\"c\":\"0\"}\n空串:{\"c\":\"\"}\n假值:{\"c\":\"false\"}\n否值:{\"c\":\"否\"}\n小数:{\"c\":\"0.0\"}\n空白:{\"c\":\" \"}\n名字:{\"c\":\"张三\"}\na=[%零.c%?:128000]\nb=[%空串.c%?:128000]\nc=[%假值.c%?:128000]\nd=[%否值.c%?:128000]\ne=[%小数.c%?:128000]\nf=[%空白.c%?:128000]\ng=[%名字.c%?:128000]\nh=[%空串.c%?:默认名字]\n";
    let out = run_src(src);
    assert_eq!(
        out, "a=128000b=128000c=falsed=否e=0.0f= g=张三h=默认名字",
        "elvis 真值应对齐 PHP，且两侧都不需要引号：{out:?}"
    );
}

#[test]
fn ternary_still_needs_colon_without_design_form() {
    // `cond ? 值` 少写冒号仍算语法错误，不能被静默当成回退。
    let src = "\n[f]main\na:1\nr=[%a%?5]\n";
    let out = run_src(src);
    assert!(out.contains("算术错误"), "少写冒号应报错：{out:?}");
    assert!(!out.contains("r=5"), "不能静默求值成 5：{out:?}");
}

#[test]
fn null_comparison_is_strict() {
    let src = "\n[f]main\na=[ null == null ]\nb=[ null == \"\" ]\nc=[ null != \"\" ]\n";
    let out = run_src(src);
    assert_eq!(out, "a=1b=0c=1", "Null 与空文本必须可区分");
}

#[test]
fn json_null_is_not_the_text_null() {
    let src = "\n[f]main\nu:{ \"昵称\": null }\nn=[%u.昵称%]\nm=[%u?.缺失%]\n";
    let out = run_src(src);
    assert_eq!(out, "n=[]m=[]", "JSON null 与缺失键都应显示为空");
}
