use argon2::{password_hash::PasswordHasher, Algorithm, Argon2, Params, Version};
use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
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
fn argon2id_is_default_and_verifies() {
    let stored = run("[f]main\nh:$密码哈希 正确密码$\n%h%\n");
    assert!(
        stored.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"),
        "默认应输出 Argon2id PHC：{stored}"
    );
    let ok = run("[f]main\nh:$密码哈希 正确密码$\n$密码校验 正确密码 %h%$\n");
    assert_eq!(ok, "true");
    let bad = run("[f]main\nh:$密码哈希 正确密码$\n$密码校验 错误密码 %h%$\n");
    assert_eq!(bad, "false");
}

#[test]
fn weak_argon2_parameters_are_rejected() {
    let weak = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(8, 1, 1, None).expect("weak params"),
    );
    let salt = [7u8; 16];
    let stored = weak
        .hash_password_with_salt(b"pw", &salt)
        .expect("hash")
        .to_string();
    let src = format!("\n[f]main\nh:[\"{}\"]\nr:$密码校验 pw %h%$\n%r%\n", stored);
    assert_eq!(run(&src), "false");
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
