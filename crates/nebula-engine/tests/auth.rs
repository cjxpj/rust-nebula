//! 认证内置函数测试：JWT、TOTP、PBKDF2 密码哈希、随机令牌。

use nebula_engine::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula_engine::init();
    let d = NebulaDic::from_text("auth.n", src);
    dic_run(&d, "main")
}

#[test]
fn jwt_sign_verify_and_reject() {
    let src = r#"
[f]main
t:$令牌签发 {"sub":"u1","role":"admin"} secret 3600$
p:$令牌校验 %t% secret$
e:$!令牌校验 %t% wrong$
err:%报错%
q:$令牌载荷 %t%$
%p%|%err%|%q%
"#;
    let out = run(src);
    assert!(out.contains("\"role\":\"admin\""), "载荷应包含 role：{out}");
    assert!(out.contains("签名无效"), "错误密钥应被拒绝：{out}");
}

#[test]
fn totp_rfc6238_vector() {
    let src = r#"
[f]main
$动态口令 GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ 59 30 8$
"#;
    assert_eq!(run(src), "94287082");
}

#[test]
fn totp_verify_current() {
    let src = r#"
[f]main
c:$动态口令 JBSWY3DPEHPK3PXP$
ok:$动态口令校验 JBSWY3DPEHPK3PXP %c%$
bad:$动态口令校验 JBSWY3DPEHPK3PXP 000000$
%ok%
%bad%
"#;
    assert_eq!(run(src), "truefalse");
}

#[test]
fn password_hash_verify() {
    let src = r#"
[f]main
h:$密码哈希 正确密码 1000$
ok:$密码校验 正确密码 %h%$
bad:$密码校验 错误密码 %h%$
%ok%
%bad%
"#;
    assert_eq!(run(src), "truefalse");
}

#[test]
fn random_token_length() {
    let src = r#"
[f]main
t:$随机令牌 16$
$文本长度 %t%$
"#;
    assert_eq!(run(src), "22");
}
