use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_fmt_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nebula-cli")
}

fn run(args: &[&Path]) -> std::process::Output {
    let mut cmd = Command::new(bin());
    cmd.arg("fmt");
    for a in args {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text.as_bytes()).unwrap();
}

#[test]
fn check_then_write_is_idempotent() {
    let dir = temp_dir("roundtrip");
    let path = dir.join("a.n");
    let src = "a:1\n如果:%a%\n  b:2\n否则:\n c:3";
    write(&path, src);

    let check = run(&[Path::new("--check"), &path]);
    assert_eq!(check.status.code(), Some(1), "应该有文件需要格式化");
    assert!(String::from_utf8_lossy(&check.stdout).contains("需要格式化"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        src,
        "--check 不应写回"
    );

    let fmt = run(&[&path]);
    assert_eq!(fmt.status.code(), Some(0));
    let formatted = std::fs::read_to_string(&path).unwrap();
    assert_eq!(formatted, nebula::format::format_dic(src));

    let check2 = run(&[Path::new("--check"), &path]);
    assert_eq!(check2.status.code(), Some(0));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_dic_uses_web_formatter() {
    let dir = temp_dir("web");
    let path = dir.join("page.wn");
    let src = "<div><span>x</span></div>";
    write(&path, src);
    let fmt = run(&[&path]);
    assert_eq!(fmt.status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        nebula::format::format_web_dic(src)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn directory_walk_skips_vendor() {
    let dir = temp_dir("walk");
    let app = dir.join("app");
    let vendor = dir.join("vendor");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&vendor).unwrap();
    let app_file = app.join("a.n");
    let vendor_file = vendor.join("b.n");
    let bad = "a:1\n如果:%a%\n  b:2\n否则:\n c:3";
    write(&app_file, bad);
    write(&vendor_file, bad);

    let fmt = run(&[&dir]);
    assert_eq!(fmt.status.code(), Some(0));
    assert_ne!(std::fs::read_to_string(&app_file).unwrap(), bad);
    assert_eq!(std::fs::read_to_string(&vendor_file).unwrap(), bad);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_target_reports_error() {
    let dir = temp_dir("missing");
    let missing = dir.join("nope.n");
    let out = run(&[&missing]);
    assert_eq!(out.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}
