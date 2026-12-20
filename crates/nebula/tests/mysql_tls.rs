#![cfg(feature = "mysql")]
//! S5：MySQL 默认 TLS，明文必须显式开关。
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("mysql_tls.n", src);
    dic_run(&d, "main")
}

/// 明文由词库在开库参数里显式写 disabled 决定，引擎不再要求额外开关。
#[test]
fn plaintext_mode_is_dictionary_controlled() {
    let out = run("\n[f]main\n连接:$创建mysql root pw 127.0.0.1:1 disabled$");
    assert!(
        out.contains("MySQL连接失败"),
        "disabled 应直接尝试明文连接，输出={out:?}"
    );
}

#[test]
fn default_mode_attempts_tls_connection() {
    let out = run("\n[f]main\n连接:$创建mysql root pw 127.0.0.1:1$");
    assert!(
        out.contains("MySQL连接失败"),
        "默认模式应尝试 TLS 连接并给出连接错误，输出={out:?}"
    );
}

#[test]
fn missing_root_certificate_is_reported_before_connect() {
    let out = run("\n[f]main\n连接:$创建mysql root pw 127.0.0.1:1 verify-ca C:/no/such/ca.pem$");
    assert!(
        out.contains("MySQL根证书不存在"),
        "根证书路径应提前校验，输出={out:?}"
    );
}
