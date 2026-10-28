//! np 签名命令与安装校验的端到端用例。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_np")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula-np-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_pkg(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("nebula.ini"),
        "名称 = 演示\n作者 = alice\n版本 = 1.0.0\n入口 = main.n\n",
    )
    .unwrap();
    fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
}

fn run(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn np")
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn stderr(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn keygen_sign_trust_verify_roundtrip() {
    let base = temp_dir("roundtrip");
    let pkg = base.join("pkg-lib");
    make_pkg(&pkg);
    let root = base.join("root");
    fs::create_dir_all(&root).unwrap();

    let key = base.join("alice.json");
    let out = run(
        &[
            "keygen",
            "--out",
            key.to_str().unwrap(),
            "--publisher",
            "alice",
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["publisher"], "alice");
    assert!(key.is_file());
    assert!(base.join("alice.json.pub").is_file());

    let out = run(
        &[
            "sign",
            pkg.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(pkg.join("nebula.sig").is_file());

    let out = run(
        &[
            "verify",
            pkg.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(!out.status.success(), "未信任密钥必须失败");
    assert!(stderr(&out).contains("未知发布者密钥"), "{}", stderr(&out));

    let out = run(
        &[
            "trust",
            base.join("alice.json.pub").to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(root.join("trusted-keys.json").is_file());

    let out = run(
        &[
            "verify",
            pkg.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["signed"], true);
    assert_eq!(info["publisher"], "alice");

    fs::write(pkg.join("main.n"), "被篡改").unwrap();
    let out = run(
        &[
            "verify",
            pkg.to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
        ],
        &base,
    );
    assert!(!out.status.success(), "篡改必须失败");
    assert!(stderr(&out).contains("内容校验失败"), "{}", stderr(&out));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn trusted_signed_install_succeeds() {
    let base = temp_dir("signed-install");
    let pkg = base.join("pkg-lib");
    make_pkg(&pkg);
    let root = base.join("root");
    fs::create_dir_all(&root).unwrap();
    let key = base.join("alice.json");
    let out = run(
        &[
            "keygen",
            "--out",
            key.to_str().unwrap(),
            "--publisher",
            "alice",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = run(
        &[
            "sign",
            pkg.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));

    // 一次性 --trust-key：不写入可信库。
    let out = run(
        &[
            "--root",
            root.to_str().unwrap(),
            "install",
            pkg.to_str().unwrap(),
            "--trust-key",
            base.join("alice.json.pub").to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["signed"], true);
    assert_eq!(info["publisher"], "alice");
    assert!(!root.join("trusted-keys.json").exists());
    let lock = fs::read_to_string(root.join("nebula.lock")).unwrap();
    assert!(lock.contains("|alice|"), "{lock}");

    // 持久可信库：再装一个同发布者包不需要 --trust-key。
    let pkg2 = base.join("pkg-lib2");
    make_pkg(&pkg2);
    let out = run(
        &[
            "trust",
            base.join("alice.json.pub").to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = run(
        &[
            "sign",
            pkg2.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = run(
        &[
            "--root",
            root.to_str().unwrap(),
            "install",
            pkg2.to_str().unwrap(),
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn install_requires_signature_unless_allowed() {
    let base = temp_dir("install");
    let pkg = base.join("pkg-lib");
    make_pkg(&pkg);
    let root = base.join("root");

    let out = run(
        &[
            "--root",
            root.to_str().unwrap(),
            "install",
            pkg.to_str().unwrap(),
        ],
        &base,
    );
    assert!(!out.status.success(), "未签名默认必须失败");
    assert!(stderr(&out).contains("包未签名"), "{}", stderr(&out));

    let out = run(
        &[
            "--root",
            root.to_str().unwrap(),
            "--allow-unsigned",
            "install",
            pkg.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["signed"], false);
    assert!(root.join("alice/pkg-lib/main.n").is_file());
    let _ = fs::remove_dir_all(&base);
}
