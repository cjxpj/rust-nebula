use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_lint_{}_{}_{}",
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

fn run(args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin());
    cmd.arg("lint");
    for a in args {
        cmd.arg(a);
    }
    cmd.output().unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text.as_bytes()).unwrap();
}

#[test]
fn warnings_exit_zero_and_json_is_parseable() {
    let dir = temp_dir("json");
    let path = dir.join("a.n");
    write(
        &path,
        "$创建Shell终端 echo hi$\nSQL:select * from t where id = %id%\n",
    );
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "默认警告不阻断");
    let text = String::from_utf8_lossy(&out.stdout);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let items = value.as_array().unwrap();
    assert!(items.iter().any(|v| v["code"] == "T3-001"));
    assert!(items.iter().any(|v| v["code"] == "T3-002"));
    assert!(items.iter().all(|v| v["severity"] == "warning"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deny_promotes_a_rule_to_error() {
    let dir = temp_dir("deny");
    let path = dir.join("a.n");
    write(&path, "SQL:select * from t where id = %id%\n");
    let out = run(&["--deny", "T3-002", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("1 个错误"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn max_warnings_limits_exit_code() {
    let dir = temp_dir("max");
    let path = dir.join("a.n");
    write(&path, "$创建Shell终端 echo hi$\n");
    let zero = run(&["--max-warnings", "0", path.to_str().unwrap()]);
    assert_eq!(zero.status.code(), Some(1));
    let relaxed = run(&["--max-warnings", "5", path.to_str().unwrap()]);
    assert_eq!(relaxed.status.code(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn line_suppression_hides_finding() {
    let dir = temp_dir("suppress");
    let path = dir.join("a.n");
    write(
        &path,
        "$创建Shell终端 echo hi$ // lint-disable-line T3-001 测试用\n",
    );
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert!(value.as_array().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_errors_are_reported() {
    let dir = temp_dir("compile");
    let path = dir.join("a.n");
    write(&path, "[f]main\na::{\"y\":1}\na->y:2\n");
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "编译期错误应阻断");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let items = value.as_array().unwrap();
    let hit = items
        .iter()
        .find(|v| v["code"] == "NEB0032")
        .unwrap_or_else(|| panic!("应报告旧语法: {items:?}"));
    assert_eq!(hit["severity"], "error");
    assert!(
        hit["message"].as_str().unwrap_or("").contains("a.b:值"),
        "应提示迁移到点路径: {hit:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_warnings_do_not_flood_lint() {
    let dir = temp_dir("quiet");
    let path = dir.join("a.n");
    write(&path, "[f]main\nx:%未定义变量%\n");
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "风格告警不应阻断");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert!(
        value.as_array().unwrap().is_empty(),
        "NEB0015/NEB0019 不并入 lint: {value}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_dic_skips_compile_diagnostics() {
    let dir = temp_dir("web");
    let path = dir.join("a.wn");
    write(
        &path,
        "<html>\n  <body>\n    <div>hi</div>\n  </body>\n</html>\n",
    );
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "网页词库不跑 .n 编译诊断");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert!(
        value.as_array().unwrap().is_empty(),
        "HTML 缩进不应误报 NEB0011: {value}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_library_is_not_a_lint_error() {
    let dir = temp_dir("nolib");
    let path = dir.join("a.n");
    write(&path, "[f]main\n$引入 根本不存在的库$\nx:1\n");
    let out = run(&[path.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "库根不在时的引入失败不应由 lint 判错"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_target_is_usage_error() {
    let dir = temp_dir("missing");
    let missing = dir.join("nope.n");
    let out = run(&[missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}
