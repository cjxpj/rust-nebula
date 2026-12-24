use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("xml_toml.n", src);
    dic_run(&dic, "main")
}

#[test]
fn xml_parse_and_generate_roundtrip() {
    let out = run(r#"[f]main
文:<根 版本="1"><项>甲</项><项>乙</项><空/></根>
果:$XML解析 %文%$
版:$JSON解析 %果% 根 @版本$
项:$JSON解析 %果% 根 项$
一:$JSON解析 %项% 0$
二:$JSON解析 %项% 1$
反:$XML生成 %果%$
含:$查找字 %反% <项>甲</项>$
版%版% 一%一% 二%二% 含%含%
"#);
    assert!(out.contains("版1 一甲 二乙"), "{out}");
    assert!(out.contains("含16"), "{out}");
}

#[test]
fn xml_parse_reports_broken_tags() {
    let out = run(r#"[f]main
try=错:
    $XML解析 <根><项></根>$
结束
%错.信息%
"#);
    assert!(out.contains("XML 解析失败"), "{out}");
}

#[test]
fn toml_parse_and_generate_roundtrip() {
    let out = run(r#"[f]main
文:'''
标题 = "示例"
[数据库]
端口 = 5432
标签 = ["a", "b"]
'''
果:$TOML解析 %文%$
标:$JSON解析 %果% 标题$
端:$JSON解析 %果% 数据库 端口$
反:$TOML生成 %果%$
含:$查找字 %反% 端口$
标%标% 端%端% 含%含%
"#);
    assert!(out.contains("标示例 端5432"), "{out}");
    assert!(!out.contains("含-1"), "{out}");
}

#[test]
fn toml_generate_rejects_null() {
    let out = run(r#"[f]main
try=错:
    $TOML生成 {"a":null}$
结束
%错.信息%
"#);
    assert!(out.contains("null"), "{out}");
}
