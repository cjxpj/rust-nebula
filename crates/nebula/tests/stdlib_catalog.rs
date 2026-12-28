//! 内置能力目录快照测试：导出排序稳定的 JSON，与当前构建预设的基线比对。

use std::path::PathBuf;

/// 当前构建预设对应的基线文件路径。
fn baseline_path() -> PathBuf {
    let name = if cfg!(feature = "standard") {
        "stdlib_catalog.standard.json"
    } else {
        "stdlib_catalog.default.json"
    };
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("assets")
        .join(name)
}

/// 渲染当前注册表目录的排序稳定 JSON 文本。
fn render_catalog() -> String {
    nebula::init();
    let value = nebula::builtins::catalog_json();
    format!("{}\n", serde_json::to_string_pretty(&value).expect("目录 JSON 序列化失败"))
}

#[test]
fn catalog_matches_baseline_snapshot() {
    let rendered = render_catalog();
    let path = baseline_path();
    if std::env::var("UPDATE_STDLIB_CATALOG").as_deref() == Ok("1") {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("创建基线目录失败");
        }
        std::fs::write(&path, rendered.as_bytes()).expect("写入目录基线失败");
        return;
    }
    let baseline = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取目录基线 {} 失败：{e}", path.display()));
    assert_eq!(
        rendered.trim_end(),
        baseline.trim_end(),
        "内置能力目录与基线不一致；更新后请提交 diff，或设置 UPDATE_STDLIB_CATALOG=1 重新生成"
    );
}

#[test]
fn catalog_entries_are_sorted_and_unique() {
    nebula::init();
    let entries = nebula::builtins::catalog();
    let names: Vec<&str> = entries.iter().map(|m| m.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted, "目录条目必须按名称排序");
    let mut dedup = names.clone();
    dedup.dedup();
    assert_eq!(names.len(), dedup.len(), "目录条目名称不能重复");
    assert!(!entries.is_empty(), "目录不应为空");
    for meta in &entries {
        assert_eq!(meta.name, meta.name.trim(), "函数名不应含空白");
        assert!(
            meta.l <= 32,
            "参数规则异常：{} {}",
            meta.name,
            meta.l
        );
    }
}

#[test]
fn init_registers_no_duplicate_builtins() {
    nebula::init();
    let duplicates = nebula::builtins::duplicates();
    assert!(
        duplicates.is_empty(),
        "内置函数存在重复注册：{duplicates:?}"
    );
}
