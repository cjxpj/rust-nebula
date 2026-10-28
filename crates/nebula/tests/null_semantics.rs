//! L4：空值（Null）、?? 合并、?: 三元与可选链。
use nebula::{dic_run, init, NebulaDic};

fn run_src(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("null_semantics.n", src);
    dic_run(&d, "main")
}

#[test]
fn null_and_empty_text_are_distinct() {
    let src = "\n[f]main\na:[空]\ng:[ 空 ]\nb:空\nc=$是空文本 %a%$\nd=$是空文本 %b%$\ne=$是空 %a%$\nf=$是空 %b%$\nz=$是空 %g%$\nx=a=%a%\ny=b=%b%\n";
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
    assert!(
        out.contains("z=true"),
        "带空白的 [ 空 ] 也应存成 Null：{out:?}"
    );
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
fn null_comparison_is_strict() {
    let src = "\n[f]main\na=[ 空 == 空 ]\nb=[ 空 == \"\" ]\nc=[ 空 != \"\" ]\n";
    let out = run_src(src);
    assert_eq!(out, "a=1b=0c=1", "Null 与空文本必须可区分");
}

#[test]
fn json_null_is_not_the_text_null() {
    let src = "\n[f]main\nu:{ \"昵称\": null }\nn=[%u.昵称%]\nm=[%u?.缺失%]\n";
    let out = run_src(src);
    assert_eq!(out, "n=[]m=[]", "JSON null 与缺失键都应显示为空");
}
