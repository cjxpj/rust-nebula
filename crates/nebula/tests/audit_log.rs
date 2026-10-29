//! R6 审计日志：哈希链、脱敏与内置函数挂钩。

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::sandbox::{self, Sandbox};
use nebula::{audit, dic_run, init, NebulaDic};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "nebula_audit_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn records_are_chained_and_sensitive_fields_are_redacted() {
    let _g = lock();
    let dir = temp_dir("chain");
    let path = dir.join("audit.log");
    audit::set_file(&path, 1 << 20, 3).unwrap();
    audit::record(
        "test.login",
        "success",
        "tester",
        &[("password", "hunter2"), ("path", "/tmp/a")],
    )
    .unwrap();
    audit::record("test.action", "denied", "tester", &[("token", "abc")]).unwrap();
    audit::close_file();

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"event\":\"test.login\""), "{text}");
    assert!(text.contains("\"password\":\"***\""), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!text.contains("\"token\":\"abc\""), "{text}");
    assert!(text.contains("\"token\":\"***\""), "{text}");
    let report = audit::verify(&path).unwrap();
    assert_eq!(report.records, 2);
    assert_eq!(report.files, 1);
    assert_eq!(report.first_seq, 1);
    assert!(!report.truncated);
    assert!(report.first_ts.is_some());
    assert!(report.last_ts.is_some());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn cli_verifies_chain_and_rejects_tampering() {
    let _g = lock();
    let dir = temp_dir("cli");
    let path = dir.join("audit.log");
    audit::set_file(&path, 1 << 20, 3).unwrap();
    audit::record("test.cli", "success", "tester", &[("path", "/tmp/a")]).unwrap();
    audit::close_file();

    let bin = env!("CARGO_BIN_EXE_nebula-cli");
    let ok = Command::new(bin)
        .args(["audit", "verify", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(ok.status.code(), Some(0), "{:?}", ok);
    assert!(
        String::from_utf8_lossy(&ok.stdout).contains("审计链有效"),
        "{:?}",
        ok
    );

    let json = Command::new(bin)
        .args(["audit", "verify", path.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(0), "{:?}", json);
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["valid"], true);
    assert_eq!(value["records"], 1);
    assert_eq!(value["first_seq"], 1);
    assert_eq!(value["truncated"], false);

    let mut text = fs::read_to_string(&path).unwrap();
    text = text.replacen("\"success\"", "\"failure\"", 1);
    fs::write(&path, text).unwrap();
    let bad = Command::new(bin)
        .args(["audit", "verify", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1), "{:?}", bad);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn sandbox_denial_is_audited() {
    let _g = lock();
    let dir = temp_dir("sandbox");
    let path = dir.join("audit.log");
    audit::set_file(&path, 1 << 20, 3).unwrap();
    let allowed = dir.join("allowed");
    let denied = dir.join("elsewhere").join("secret.txt");
    sandbox::set_sandbox(Sandbox {
        enabled: true,
        allow_paths: vec![allowed.display().to_string()],
        ..Sandbox::default()
    });
    assert!(!sandbox::check_path(&denied));
    sandbox::disable();
    audit::close_file();

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"event\":\"sandbox.denied\""), "{text}");
    assert!(text.contains("\"capability\":\"path\""), "{text}");
    assert!(text.contains("secret.txt"), "{text}");
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn password_verification_is_audited_without_secrets() {
    let _g = lock();
    let dir = temp_dir("hook");
    let path = dir.join("audit.log");
    audit::set_file(&path, 1 << 20, 3).unwrap();
    init();
    let d = NebulaDic::from_text(
        "audit_hook.n",
        "[f]main\n$密码校验 secret-value pbkdf2_sha256:1000:c2FsdA==:$",
    );
    let out = dic_run(&d, "main");
    audit::close_file();
    assert_eq!(out.trim(), "false", "输出={out:?}");

    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"event\":\"auth.password\""), "{text}");
    assert!(text.contains("\"outcome\":\"failure\""), "{text}");
    assert!(text.contains("\"scheme\":\"pbkdf2_sha256\""), "{text}");
    assert!(!text.contains("secret-value"), "{text}");
    fs::remove_dir_all(&dir).ok();
}
