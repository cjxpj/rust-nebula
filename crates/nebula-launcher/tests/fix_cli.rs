use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_fix_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nebula-launcher")
}

fn run(args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin());
    cmd.arg("fix");
    for a in args {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text.as_bytes()).unwrap();
}

const SRC: &str = "\n[f]m\n体:{}\n体:$JSON设置文本 %体% cmd \"发送\"$\n";

#[test]
fn fixes_json_shortcut_in_place() {
    let dir = temp_dir("write");
    let path = dir.join("a.n");
    write(&path, SRC);
    let out = run(&[path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("体.cmd::发送"), "修正后：{text:?}");
    assert!(!text.contains("$JSON设置文本"), "旧写法应已替换：{text:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_reports_without_writing() {
    let dir = temp_dir("check");
    let path = dir.join("a.n");
    write(&path, SRC);
    let out = run(&["--check", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "有可修正项时应返回 1：{out:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SRC);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn json_lists_applied_fixes() {
    let dir = temp_dir("json");
    let path = dir.join("a.n");
    write(&path, SRC);
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let items = value.as_array().unwrap();
    assert_eq!(items.len(), 1, "应有一条修正：{items:?}");
    assert_eq!(items[0]["code"], "NEB0093");
    assert_eq!(items[0]["new"], "体.cmd::发送");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cascading_warnings_fix_in_one_run() {
    let dir = temp_dir("cascade");
    let path = dir.join("a.n");
    write(&path, "\n[f]m\n如果:[$检查$==true]\n结束\n");
    let out = run(&[path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("如果:$检查$"), "两轮修正应一次完成：{text:?}");
    assert!(!text.contains("==true"), "多余比较应已去掉：{text:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
