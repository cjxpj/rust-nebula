//! $校验JSON$ / $JSON模式$ 的集成测试：覆盖有效、无效、中文别名与类型生成。
//!
//! 结构化 JSON 用双冒号赋值（::）书写，直接保存严格 JSON 文本；
//! 单冒号赋值会做插值，不能用来写带数组的 JSON。

use nebula::{dic_run, NebulaDic};

fn run_src(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

#[test]
fn validate_reports_valid_and_invalid_with_pointers() {
    let src = r#"
[f]main
v1::{"名":"甲","年龄":3}
v2::{"名":1,"年龄":"三"}
v3::{"名":"甲","年龄":30,"额外":1}
s::{"type":"object","required":["名"],"properties":{"名":{"type":"string"},"年龄":{"type":"integer"}},"additionalProperties":false}
r1:$校验JSON %v1% %s%$
r2:$校验JSON %v2% %s%$
r3:$校验JSON %v3% %s%$
%r1.有效%|%r1.截断%|$JSON长度 %r1.错误%$|%r2.有效%|$JSON长度 %r2.错误%$|%r2.错误.0.路径%|%r2.错误.0.规则%|%r2.错误.0.预期%|%r2.错误.1.路径%|%r2.错误.1.规则%|%r3.有效%|%r3.错误.0.路径%|%r3.错误.0.规则%
"#;
    let out = run_src(src);
    assert_eq!(
        out.trim(),
        "true|false|0|false|2|/名|类型|字符串|/年龄|类型|false|/额外|附加属性"
    );
}

#[test]
fn validate_hides_sensitive_values() {
    let src = r#"
[f]main
文本::{"密码":"hunter2","名":"甲"}
模式::{"type":"object","properties":{"密码":{"type":"integer"}}}
r:$校验JSON %文本% %模式%$
%r.有效%|$JSON长度 %r.错误%$|%r.错误.0.路径%|%r.错误.0.规则%|%r.错误.0.实际%
"#;
    let out = run_src(src);
    assert_eq!(out.trim(), "false|1|/密码|类型|已隐藏（敏感字段）");
    assert!(!out.contains("hunter2"), "output leaked secret: {out:?}");
}

#[test]
fn chinese_aliases_and_missing_required() {
    let src = r#"
[f]main
模式::{"type":"对象","required":["名"],"properties":{"名":{"type":"文本"},"年龄":{"type":"整数"}}}
好::{"名":"甲","年龄":3}
缺::{"年龄":3}
错::{"名":"甲","年龄":3.5}
r1:$校验JSON %好% %模式%$
r2:$校验JSON %缺% %模式%$
r3:$校验JSON %错% %模式%$
%r1.有效%|%r2.有效%|%r2.错误.0.路径%|%r2.错误.0.规则%|%r3.有效%|%r3.错误.0.路径%|%r3.错误.0.规则%
"#;
    let out = run_src(src);
    assert_eq!(out.trim(), "true|false|/名|必填|false|/年龄|类型");
}

#[test]
fn json_schema_from_type() {
    let src = r#"
[f]main
甲:$JSON模式 整数$
乙:$JSON模式 [文本]$
丙:$JSON模式 {名:文本,年龄:整数?}$
r:$校验JSON 5 %甲%$
%甲%|%乙%|%丙%|%r.有效%
"#;
    let out = run_src(src);
    assert_eq!(
        out.trim(),
        "{\"type\":\"integer\"}|{\"type\":\"array\",\"items\":{\"type\":\"string\"}}|{\"type\":\"object\",\"properties\":{\"名\":{\"type\":\"string\"},\"年龄\":{\"type\":\"integer\",\"nullable\":true}},\"required\":[\"名\"],\"additionalProperties\":false}|true"
    );
}

#[test]
fn illegal_schema_returns_engine_error() {
    let src = r#"
[f]main
值::{"名":"甲"}
坏::{"type":"火星"}
try 错1:
    $校验JSON %值% %坏%$
结束
坏2::{"type":"object","描述":"x"}
try 错2:
    $校验JSON %值% %坏2%$
结束
坏3::"不是对象"
try 错3:
    $校验JSON %值% %坏3%$
结束
%错1.信息%|%错2.信息%|%错3.信息%
"#;
    let out = run_src(src);
    assert!(out.contains("JSON Schema 无效"), "output was {out:?}");
    assert!(out.contains("未知类型"), "output was {out:?}");
    assert!(out.contains("未知关键字"), "output was {out:?}");
    assert!(
        out.contains("schema 必须是对象或布尔值"),
        "output was {out:?}"
    );
}

#[test]
fn schema_must_be_valid_json_text() {
    let src = r#"
[f]main
值:1
try 错:
    $校验JSON %值% "{不是 json"$
结束
消息=%错.信息%
%消息%
"#;
    let out = run_src(src);
    assert!(out.contains("schema 不是合法 JSON"), "output was {out:?}");
}

#[test]
fn json_mode_rejects_bad_type() {
    let src = r#"
[f]main
try 错:
    $JSON模式 不存在的类型$
结束
消息=%错.信息%
%消息%
"#;
    let out = run_src(src);
    assert!(out.contains("未知类型"), "output was {out:?}");
}
