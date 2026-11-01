//! 包安装审计 CLI 集成测试：`np audit status` 与 `np audit verify`。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn np() -> Command {
    Command::new(env!("CARGO_BIN_EXE_np"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_pkg_cli_audit_{}_{}_{}",
        tag,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_chain(path: &Path) {
    nebula_pkg::audit::close_file();
    nebula_pkg::audit::set_file(path, 1_000_000, 5).unwrap();
    let mut audit = nebula_pkg::audit::PackageAudit::new("install");
    audit.package = "alice/Greet".to_string();
    audit.version = "1.0.0".to_string();
    audit.source = "https://example.com/greet.zip".to_string();
    audit.content_hash = "sha256:abc".to_string();
    audit.signed = Some(false);
    audit.record("success");
    nebula_pkg::audit::close_file();
}

#[test]
fn audit_status_reports_configuration() {
    let out = np().args(["audit", "status", "--json"]).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["actor"], "np");
    assert!(value["enabled"].is_boolean());
}

#[test]
fn audit_verify_accepts_a_real_chain() {
    let _g = serial();
    let dir = temp_dir("verify_ok");
    let log = dir.join("audit.jsonl");
    write_chain(&log);
    let out = np()
        .args(["audit", "verify"])
        .arg(&log)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["valid"], true);
    assert_eq!(value["records"], 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn audit_verify_rejects_tampering() {
    let _g = serial();
    let dir = temp_dir("verify_bad");
    let log = dir.join("audit.jsonl");
    write_chain(&log);
    let text = fs::read_to_string(&log).unwrap();
    fs::write(
        &log,
        text.replacen("\"outcome\":\"success\"", "\"outcome\":\"failure\"", 1),
    )
    .unwrap();
    let out = np()
        .args(["audit", "verify"])
        .arg(&log)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("审计链校验失败"), "stderr={stderr}");
    let _ = fs::remove_dir_all(&dir);
}
