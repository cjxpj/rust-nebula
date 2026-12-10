use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_doc_{}_{}_{}",
        tag,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

fn repo_docs() -> PathBuf {
    workspace_root()
        .join("pkg")
        .join("管理面板")
        .join("文档")
        .join("函数")
}

/// 移动端专属函数不在桌面注册，只有把它们也纳入扫描才会进「平台」白名单。
fn repo_mobile_docs() -> PathBuf {
    workspace_root()
        .join("pkg")
        .join("管理面板")
        .join("文档")
        .join("手机端专属")
}

fn run(args: &[&str]) -> Output {
    run_in(None, args)
}

fn run_in(cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nebula-launcher"));
    cmd.arg("doc");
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

fn json(out: &Output) -> serde_json::Value {
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("JSON 解析失败：{e}\n{text}"))
}

fn names(items: &serde_json::Value) -> Vec<String> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap().to_string())
        .collect()
}

fn find<'a>(items: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    items.as_array().unwrap().iter().find(|v| v["name"] == name)
}

#[test]
fn default_path_check_passes() {
    let out = run_in(Some(&workspace_root()), &["--check"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("结果：通过"), "{text}");
    assert!(text.contains("个文件"), "{text}");
    assert!(text.contains("注册函数 "), "{text}");
    assert!(text.contains("文档记录 "), "{text}");
}

#[test]
fn repo_json_separates_categories_and_has_no_drift() {
    let out = run(&[
        "--check",
        "--json",
        repo_docs().to_str().unwrap(),
        repo_mobile_docs().to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
    let value = json(&out);
    assert_eq!(value["ok"], true);
    assert!(value["functions"].as_u64().unwrap() >= 500);
    assert!(value["files"].as_array().unwrap().len() >= 29);
    assert!(names(&value["missing"]).is_empty());
    assert!(names(&value["extra"]).is_empty());

    let abs = find(&value["aliases"], "abs").expect("abs 应作为别名报告");
    assert_eq!(abs["kind"], "alias");
    assert_eq!(abs["alias_of"], "绝对值");

    // `断言` 已经有正式文档（文档/函数/引擎/测试断言.md），这里换一个仍未文档化的内部函数。
    let assertion = find(&value["internal"], "抛出").expect("抛出 应作为内部函数报告");
    assert_eq!(assertion["kind"], "internal");

    let zip = find(&value["allowlisted"], "ZIP压缩").expect("ZIP压缩 应作为库函数白名单");
    assert_eq!(zip["kind"], "lib");
    let notify = find(&value["allowlisted"], "发送通知").expect("发送通知 应作为平台白名单");
    assert_eq!(notify["kind"], "platform");
}

#[test]
fn missing_doc_exits_one_and_is_distinct_from_alias() {
    let dir = temp_dir("missing");
    let path = dir.join("a.md");
    write(
        &path,
        "# 测试文档\n\n| 函数 | 说明 |\n| --- | --- |\n| `$大写字母 文本$` | 转大写 |\n",
    );
    let out = run(&["--check", "--json", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let value = json(&out);
    assert_eq!(value["ok"], false);

    let sin = find(&value["missing"], "正弦").expect("正弦 应作为缺失文档报告");
    assert_eq!(sin["kind"], "missing");
    assert!(find(&value["missing"], "abs").is_none(), "别名不应计入缺失");
    let abs = find(&value["aliases"], "abs").expect("abs 应作为别名报告");
    assert_eq!(abs["alias_of"], "绝对值");
    assert!(find(&value["aliases"], "大写字母").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extra_doc_exits_one() {
    let dir = temp_dir("extra");
    let path = dir.join("a.md");
    write(
        &path,
        "# 测试文档\n\n| 函数 | 说明 |\n| --- | --- |\n| `$大写字母 文本$` | 转大写 |\n| `$__文档检查_多余 参数$` | 不存在 |\n",
    );
    let out = run(&["--check", "--json", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let value = json(&out);
    assert_eq!(value["ok"], false);
    let extra = find(&value["extra"], "__文档检查_多余").expect("多余文档应被报告");
    assert_eq!(extra["kind"], "extra");
    assert_eq!(extra["docs"][0]["line"], 6);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_check_drift_is_report_only() {
    let dir = temp_dir("report");
    let path = dir.join("a.md");
    write(&path, "# 测试文档\n\n| `$大写字母 文本$` | 转大写 |\n");
    let out = run(&["--json", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "默认只报告不阻断");
    let value = json(&out);
    assert_eq!(value["ok"], false);
    assert!(!names(&value["missing"]).is_empty());

    let text_out = run(&[dir.to_str().unwrap()]);
    assert_eq!(text_out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("结果：发现漂移"), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn index_json_maps_names_to_doc_locations() {
    let out = run(&["--index", "--json", repo_docs().to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let value = json(&out);
    let entries = value["index"].as_array().unwrap();
    assert!(entries.len() >= 400, "索引条目过少：{}", entries.len());

    let upper = find(&value["index"], "大写字母").expect("大写字母 应在索引中");
    let docs = upper["docs"].as_array().unwrap();
    assert!(!docs.is_empty());
    assert!(docs[0]["file"]
        .as_str()
        .unwrap()
        .ends_with("字符串操作.md"));
    assert!(docs[0]["line"].as_u64().unwrap() > 0);
    assert!(!docs[0]["title"].as_str().unwrap().is_empty());
}

#[test]
fn index_text_is_non_empty() {
    let out = run(&["--index", repo_docs().to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .find(|l| l.starts_with("大写字母\t"))
        .unwrap_or_else(|| panic!("索引缺少 大写字母：{text}"));
    let fields: Vec<&str> = line.split('\t').collect();
    assert_eq!(fields.len(), 3, "{line}");
    assert!(fields[1].contains("字符串操作.md:"), "{line}");
    assert!(!fields[2].is_empty());
}

#[test]
fn only_nebula_fences_are_documented() {
    let dir = temp_dir("fence");
    let path = dir.join("a.md");
    write(
        &path,
        "# 测试文档\n\n```js\n$__文档检查_代码$\n```\n\n```n\n$__文档检查_签名 参数$\n```\n\n```wn\n$__文档检查_网页 参数$\n```\n",
    );
    let out = run(&["--json", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let value = json(&out);
    assert!(find(&value["extra"], "__文档检查_代码").is_none());
    assert!(find(&value["extra"], "__文档检查_签名").is_some());
    assert!(find(&value["extra"], "__文档检查_网页").is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_and_index_conflict_exits_two() {
    let out = run(&["--check", "--index", repo_docs().to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("不能同时使用"));
}

#[test]
fn missing_path_exits_two() {
    let dir = temp_dir("badpath");
    let missing = dir.join("不存在");
    let out = run(&["--check", missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nebula:"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_flag_exits_two() {
    let out = run(&["--nope"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("未知参数"));
}

#[test]
fn doc_help_exits_zero() {
    let out = run(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("doc [--check]"), "{text}");
    assert!(text.contains("--index"), "{text}");
}
