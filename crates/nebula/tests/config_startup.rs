//! S9 启动切片：validate_startup_with 的只读 schema 校验、跳过与严格模式语义。
//!
//! 全部用例只使用临时目录与显式 schema 参数，不读写进程环境变量。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::{config, settings};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "nebula_config_startup_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_config(dir: &Path, body: &str) {
    let path = dir.join(config::CONFIG_PATH);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn write_schema(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("config.schema.json");
    fs::write(&path, body).unwrap();
    path
}

fn cleanup(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn missing_config_is_skipped() {
    let dir = temp_dir("missing_config");
    write_schema(&dir, r#"{"server.port":{"类型":"整数"}}"#);
    for strict in [false, true] {
        let check =
            config::validate_startup_with(&dir, None, strict).expect("缺少 config.yaml 时应跳过");
        assert!(check.skipped, "strict={strict}");
        assert!(check.issues.is_empty());
        assert_eq!(check.schema_path, None);
    }
    cleanup(&dir);
}

#[test]
fn config_without_schema_is_skipped() {
    let dir = temp_dir("missing_schema");
    write_config(&dir, "server:\n  port: 8080\n");
    for schema in [None, Some(Path::new("rules/missing.json"))] {
        for strict in [false, true] {
            let check =
                config::validate_startup_with(&dir, schema, strict).expect("缺少 schema 时应跳过");
            assert!(check.skipped, "schema={schema:?} strict={strict}");
            assert!(check.issues.is_empty());
            assert_eq!(check.schema_path, None);
        }
    }
    cleanup(&dir);
}

#[test]
fn valid_config_has_no_issues() {
    let dir = temp_dir("valid");
    write_config(&dir, "server:\n  port: 8080\n");
    let schema = write_schema(
        &dir,
        r#"{"server.port":{"类型":"整数","必填":true,"最小":1,"最大":65535}}"#,
    );
    for strict in [false, true] {
        let check = config::validate_startup_with(&dir, None, strict).expect("合法配置不应报错");
        assert!(!check.skipped);
        assert!(check.issues.is_empty(), "issues={:?}", check.issues);
        assert_eq!(check.schema_path.as_deref(), Some(schema.as_path()));
    }
    cleanup(&dir);
}

#[test]
fn required_missing_reports_path_and_rule() {
    let dir = temp_dir("required");
    write_config(&dir, "server:\n  port: 8080\n");
    write_schema(&dir, r#"{"server.host":{"类型":"字符串","必填":true}}"#);
    let check = config::validate_startup_with(&dir, None, false).expect("校验应执行");
    assert!(!check.skipped);
    assert_eq!(check.issues.len(), 1, "issues={:?}", check.issues);
    let issue = &check.issues[0];
    assert_eq!(issue.path, "server.host");
    assert_eq!(issue.rule, "字符串");
    assert!(issue.expected.contains("必填"), "{issue:?}");
    assert_eq!(issue.actual, "缺失");
    cleanup(&dir);
}

#[test]
fn explicit_schema_path_supports_relative_and_absolute() {
    let dir = temp_dir("explicit_schema");
    write_config(&dir, "server:\n  port: nope\n");
    let alt = dir.join("rules").join("custom.json");
    fs::create_dir_all(alt.parent().unwrap()).unwrap();
    fs::write(&alt, r#"{"server.port":{"类型":"整数"}}"#).unwrap();

    // 默认的 <dir>/config.schema.json 不存在，先确认会跳过。
    let default_check =
        config::validate_startup_with(&dir, None, false).expect("默认无 schema 应跳过");
    assert!(default_check.skipped);

    let by_rel = config::validate_startup_with(&dir, Some(Path::new("rules/custom.json")), false)
        .expect("相对路径 schema 应生效");
    assert!(!by_rel.skipped);
    assert_eq!(by_rel.schema_path.as_deref(), Some(alt.as_path()));
    assert_eq!(by_rel.issues.len(), 1, "issues={:?}", by_rel.issues);
    assert_eq!(by_rel.issues[0].path, "server.port");

    let by_abs = config::validate_startup_with(&dir, Some(alt.as_path()), false)
        .expect("绝对路径 schema 应生效");
    assert_eq!(by_abs.schema_path.as_deref(), Some(alt.as_path()));
    assert_eq!(by_abs.issues, by_rel.issues);
    cleanup(&dir);
}

#[test]
fn invalid_json_schema_is_error() {
    let dir = temp_dir("bad_json");
    write_config(&dir, "a: 1\n");
    write_schema(&dir, "{ not json");
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("不是合法 JSON"), "错误信息={err}");
    cleanup(&dir);
}

#[test]
fn unknown_rule_or_top_level_is_error() {
    let dir = temp_dir("unknown_rule");
    write_config(&dir, "server:\n  port: 8080\n");

    write_schema(&dir, r#"{"server.port":{"类型":"整数","未知规则":true}}"#);
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("未知规则"), "错误信息={err}");

    write_schema(&dir, r#"{"server.port":{"类型":"日期"}}"#);
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("未知类型"), "错误信息={err}");

    write_schema(&dir, r#"{"server.port":42}"#);
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("规则必须是"), "错误信息={err}");

    write_schema(&dir, "[]");
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("顶层必须是"), "错误信息={err}");
    cleanup(&dir);
}

#[test]
fn strict_fails_with_prefix_and_lenient_only_warns() {
    let dir = temp_dir("strict");
    write_config(&dir, "server:\n  port: 8080\n");
    let mut rules = String::from("{");
    for i in 0..7 {
        if i > 0 {
            rules.push(',');
        }
        rules.push_str(&format!(r#""missing.{i}":{{"类型":"整数","必填":true}}"#));
    }
    rules.push('}');
    write_schema(&dir, &rules);

    // 宽松模式只告警：仍返回结果，问题由调用方记录。
    let lenient = config::validate_startup_with(&dir, None, false).expect("宽松模式只告警");
    assert!(!lenient.skipped);
    assert_eq!(lenient.issues.len(), 7, "issues={:?}", lenient.issues);

    // 严格模式 fail-closed，且明细最多 5 条、其余只报数量。
    let err = config::validate_startup_with(&dir, None, true).unwrap_err();
    assert!(err.starts_with("启动配置校验失败："), "{err}");
    assert_eq!(err.matches("预期：").count(), 5, "{err}");
    assert!(err.contains("另有 2 项未显示"), "{err}");
    cleanup(&dir);
}

#[test]
fn production_wrapper_reads_schema_and_strict_from_settings() {
    let dir = temp_dir("wrapper");
    write_config(&dir, "server:\n  port: 8080\n");
    write_schema(&dir, r#"{"server.port":{"类型":"整数"}}"#);
    let expected = config::validate_startup_with(
        &dir,
        settings::CONFIG_SCHEMA.map(|s| Path::new(s)),
        settings::CONFIG_STRICT,
    )
    .expect("settings 默认配置应通过");
    let actual = config::validate_startup(&dir).expect("生产入口应通过");
    assert_eq!(actual, expected);
    cleanup(&dir);
}

#[test]
fn oversized_schema_is_error() {
    let dir = temp_dir("oversized");
    write_config(&dir, "a: 1\n");
    let schema = dir.join("config.schema.json");
    fs::write(&schema, vec![b' '; config::MAX_SCHEMA_BYTES as usize + 1]).unwrap();
    let err = config::validate_startup_with(&dir, None, false).unwrap_err();
    assert!(err.contains("过大"), "错误信息={err}");
    cleanup(&dir);
}
