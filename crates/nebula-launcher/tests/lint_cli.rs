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
    env!("CARGO_BIN_EXE_nebula-launcher")
}

fn run(args: &[&str]) -> std::process::Output {
    run_in(None, args)
}

fn run_in(cwd: Option<&Path>, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin());
    cmd.arg("lint");
    for a in args {
        cmd.arg(a);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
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
    let items = value.as_array().unwrap();
    assert!(
        items.iter().all(|v| v["code"] != "T3-001"),
        "lint-disable-line 应隐藏该规则: {value}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_errors_are_reported() {
    let dir = temp_dir("compile");
    let path = dir.join("a.n");
    write(&path, "[f]main\n$x\n");
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "编译期错误应阻断");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let items = value.as_array().unwrap();
    let hit = items
        .iter()
        .find(|v| v["code"] == "NEB0004")
        .unwrap_or_else(|| panic!("应报告编译错误: {items:?}"));
    assert_eq!(hit["severity"], "error");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compile_warnings_are_reported_as_warnings() {
    let dir = temp_dir("quiet");
    let path = dir.join("a.n");
    write(&path, "[f]main\nx:%未定义变量%\n");
    let out = run(&["--json", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "警告不阻断");
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let items = value.as_array().unwrap();
    assert!(
        items.iter().any(|v| v["code"] == "NEB0015" && v["severity"] == "warning"),
        "预检应报告 NEB0015 警告: {value}"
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

#[test]
fn default_scans_startup_dependency_tree() {
    let dir = temp_dir("tree");
    std::fs::create_dir_all(dir.join("start")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("demo")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("unused")).unwrap();
    write(
        &dir.join("pkg").join("demo").join("nebula.ini"),
        "名称 = demo\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("pkg").join("unused").join("nebula.ini"),
        "名称 = unused\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("start").join("main.n"),
        "$引入 demo$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("demo").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("unused").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );

    let out = run_in(Some(&dir), &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let files: Vec<&str> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(files.iter().any(|f| f.ends_with("demo\\main.n") || f.ends_with("demo/main.n")), "{files:?}");
    assert!(
        !files.iter().any(|f| f.contains("unused")),
        "未被引入的库不应参与预检：{files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 云端库（`cloud-pkg/`）与 `pkg/` 同为库根：预检必须能沿 `$引入` 解析到它的源码，
/// 否则运行时装得上的库在预检里会变成「库不存在」。
#[test]
fn cloud_pkg_library_resolves() {
    let dir = temp_dir("cloudpkg");
    std::fs::create_dir_all(dir.join("start")).unwrap();
    std::fs::create_dir_all(dir.join("cloud-pkg").join("demo")).unwrap();
    write(
        &dir.join("cloud-pkg").join("demo").join("nebula.ini"),
        "名称 = demo\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("start").join("main.n"),
        "$引入 demo$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("cloud-pkg").join("demo").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );

    let out = run_in(Some(&dir), &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let files: Vec<&str> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(
        files
            .iter()
            .any(|f| f.contains("cloud-pkg") && f.ends_with("main.n")),
        "cloud-pkg 下的库应参与预检：{files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn library_requires_manifest() {
    let dir = temp_dir("manifest");
    std::fs::create_dir_all(dir.join("start")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("reallib")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("plain")).unwrap();
    write(
        &dir.join("start").join("main.n"),
        "$引入 reallib$\n$引入 plain$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("reallib").join("nebula.ini"),
        "名称 = reallib\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("pkg").join("reallib").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    // 普通目录（没有 nebula.ini）即使有 main.n 也不算库。
    write(
        &dir.join("pkg").join("plain").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );

    let out = run_in(Some(&dir), &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let files: Vec<&str> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(
        files.iter().any(|f| f.contains("reallib")),
        "带 nebula.ini 的库应参与预检：{files:?}"
    );
    assert!(
        !files.iter().any(|f| f.contains("plain")),
        "没有 nebula.ini 的普通目录不应被当成库：{files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_file_skips_imported_library() {
    let dir = temp_dir("single");
    std::fs::create_dir_all(dir.join("pkg").join("demo")).unwrap();
    write(
        &dir.join("pkg").join("demo").join("nebula.ini"),
        "名称 = demo\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("pkg").join("demo").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    let file = dir.join("a.n");
    write(
        &file,
        "$引入 ./pkg/demo$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );

    let out = run(&["--json", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let files: Vec<&str> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(
        files.iter().all(|f| f.ends_with("a.n")),
        "单文件预检不应带出被引入库的诊断：{files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_file_import_does_not_pull_siblings() {
    let dir = temp_dir("siblings");
    std::fs::create_dir_all(dir.join("start")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("demo")).unwrap();
    write(
        &dir.join("start").join("main.n"),
        "$引入 ../pkg/demo/util.n$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("demo").join("util.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("demo").join("sibling.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );

    let out = run_in(Some(&dir), &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let files: Vec<&str> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(
        files.iter().any(|f| f.ends_with("util.n")),
        "单文件引入应包含该文件：{files:?}"
    );
    assert!(
        !files.iter().any(|f| f.ends_with("sibling.n")),
        "单文件引入不应展开父目录的兄弟词库：{files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn n_and_wn_filter_extension() {
    let dir = temp_dir("filter");
    std::fs::create_dir_all(dir.join("start")).unwrap();
    std::fs::create_dir_all(dir.join("pkg").join("demo")).unwrap();
    write(
        &dir.join("pkg").join("demo").join("nebula.ini"),
        "名称 = demo\n版本 = 1.0.0\n",
    );
    write(
        &dir.join("start").join("main.n"),
        "$引入 demo$\n\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("demo").join("main.n"),
        "\n[f]main\n$创建Shell终端 echo hi$\n",
    );
    write(
        &dir.join("pkg").join("demo").join("page.wn"),
        "<html>\n  <body>\n    <div>hi</div>\n  </body>\n</html>\n",
    );

    // --n 只保留 .n。
    let n_out = run_in(Some(&dir), &["--n", "--json"]);
    assert_eq!(n_out.status.code(), Some(0));
    let n_value: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&n_out.stdout)).unwrap();
    let n_files: Vec<&str> = n_value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["file"].as_str().unwrap())
        .collect();
    assert!(n_files.iter().all(|f| f.ends_with(".n")), "{n_files:?}");
    assert!(n_files.iter().any(|f| f.ends_with("demo\\main.n") || f.ends_with("demo/main.n")), "{n_files:?}");

    // --wn 只检查网页词库，宽松 HTML 不产生诊断。
    let wn_out = run_in(Some(&dir), &["--wn"]);
    assert_eq!(wn_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&wn_out.stdout);
    assert!(stdout.contains("1 个文件"), "{stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_startup_dictionary_is_usage_error() {
    let dir = temp_dir("nostart");
    let out = run_in(Some(&dir), &[]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("没有找到启动词库"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
