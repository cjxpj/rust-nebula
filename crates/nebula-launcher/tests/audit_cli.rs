//! `nebula-cli audit verify`：正常链退出 0，篡改后退出 1，`--json` 输出字段。

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::audit;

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
        "nebula_audit_cli_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn verifies_chain_and_rejects_tampering() {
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
