//! S9 启动切片：validate_startup 的只读 schema 校验、跳过与 fail-closed 语义。

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::config;

/// 所有用例串行执行：个别用例需要临时设置 `NEBULA_CONFIG_SCHEMA`。
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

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

/// 用例期间覆盖/清除一个环境变量，结束时恢复原值；配合 [`lock`] 避免并行污染。
struct EnvGuard {
    key: &'static str,
    old: Option<OsString>,
}

impl EnvGuard {
    fn clear(key: &'static str) -> EnvGuard {
        let old = std::env::var_os(key);
        std::env::remove_var(key);
        EnvGuard { key, old }
    }

    fn set(key: &'static str, value: impl AsRef<OsStr>) -> EnvGuard {
        let old = std::env::var_os(key);
        std::env::set_var(key, value.as_ref());
        EnvGuard { key, old }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.old.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

#[test]
fn missing_config_is_skipped() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("missing_config");
    for strict in [false, true] {
        let check = config::validate_startup(&dir, strict).expect("缺少 config.yaml 时应跳过");
        assert!(check.skipped, "strict={strict}");
        assert!(check.issues.is_empty());
        assert_eq!(check.schema_path, None);
    }
    cleanup(&dir);
}

#[test]
fn config_without_schema_is_skipped() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("missing_schema");
    write_config(&dir, "server:\n  port: 8080\n");
    let check = config::validate_startup(&dir, false).expect("缺少 schema 时应跳过");
    assert!(check.skipped);
    assert!(check.issues.is_empty());
    assert_eq!(check.schema_path, None);
    cleanup(&dir);
}

#[test]
fn valid_config_has_no_issues() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("valid");
    write_config(&dir, "server:\n  port: 8080\n");
    write_schema(
        &dir,
        r#"{"server.port":{"类型":"整数","必填":true,"最小":1,"最大":65535}}"#,
    );
    let check = config::validate_startup(&dir, false).expect("合法配置不应报错");
    assert!(!check.skipped);
    assert!(check.issues.is_empty(), "issues={:?}", check.issues);
    assert_eq!(check.schema_path, Some(dir.join("config.schema.json")));
    cleanup(&dir);
}

#[test]
fn required_missing_reports_path_and_rule() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("required");
    write_config(&dir, "server:\n  port: 8080\n");
    write_schema(&dir, r#"{"server.host":{"类型":"字符串","必填":true}}"#);
    let check = config::validate_startup(&dir, false).expect("校验应执行");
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
fn schema_env_var_overrides_default_and_relative_path_uses_config_dir() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("env_schema");
    write_config(&dir, "server:\n  port: nope\n");
    let alt_dir = dir.join("rules");
    fs::create_dir_all(&alt_dir).unwrap();
    let alt = alt_dir.join("custom.json");
    fs::write(&alt, r#"{"server.port":{"类型":"整数"}}"#).unwrap();

    // 默认的 <dir>/config.schema.json 不存在，先确认会跳过。
    let default_check = config::validate_startup(&dir, false).expect("默认无 schema 应跳过");
    assert!(default_check.skipped);

    {
        let _override = EnvGuard::set("NEBULA_CONFIG_SCHEMA", OsStr::new("rules/custom.json"));
        let check = config::validate_startup(&dir, false).expect("环境变量 schema 应生效");
        assert!(!check.skipped);
        assert_eq!(check.schema_path.as_deref(), Some(alt.as_path()));
        assert_eq!(check.issues.len(), 1, "issues={:?}", check.issues);
        assert_eq!(check.issues[0].path, "server.port");
    }

    {
        let _override = EnvGuard::set("NEBULA_CONFIG_SCHEMA", alt.as_os_str());
        let check = config::validate_startup(&dir, false).expect("绝对路径 schema 应生效");
        assert_eq!(check.schema_path.as_deref(), Some(alt.as_path()));
        assert_eq!(check.issues.len(), 1);
    }
    cleanup(&dir);
}

#[test]
fn invalid_json_schema_is_error() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("bad_json");
    write_config(&dir, "a: 1\n");
    write_schema(&dir, "{ not json");
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("不是合法 JSON"), "错误信息={err}");
    cleanup(&dir);
}

#[test]
fn unknown_rule_or_top_level_is_error() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("unknown_rule");
    write_config(&dir, "server:\n  port: 8080\n");

    write_schema(&dir, r#"{"server.port":{"类型":"整数","未知规则":true}}"#);
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("未知规则"), "错误信息={err}");

    write_schema(&dir, r#"{"server.port":{"类型":"日期"}}"#);
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("未知类型"), "错误信息={err}");

    write_schema(&dir, r#"{"server.port":42}"#);
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("规则必须是"), "错误信息={err}");

    write_schema(&dir, "[]");
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("顶层必须是"), "错误信息={err}");
    cleanup(&dir);
}

#[test]
fn strict_is_caller_policy_and_does_not_change_api_result() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("strict");
    write_config(&dir, "server:\n  port: nope\n");
    write_schema(&dir, r#"{"server.port":{"类型":"整数"}}"#);

    let lenient = config::validate_startup(&dir, false).expect("API 只返回 issues");
    let strict = config::validate_startup(&dir, true).expect("API 只返回 issues");
    assert!(!lenient.skipped && !strict.skipped);
    assert_eq!(lenient.issues.len(), 1, "issues={:?}", lenient.issues);
    assert_eq!(lenient.issues, strict.issues);
    cleanup(&dir);
}

#[test]
fn oversized_schema_is_error() {
    let _g = lock();
    let _env = EnvGuard::clear("NEBULA_CONFIG_SCHEMA");
    let dir = temp_dir("oversized");
    write_config(&dir, "a: 1\n");
    let schema = dir.join("config.schema.json");
    fs::write(&schema, vec![b' '; config::MAX_SCHEMA_BYTES as usize + 1]).unwrap();
    let err = config::validate_startup(&dir, false).unwrap_err();
    assert!(err.contains("过大"), "错误信息={err}");
    cleanup(&dir);
}
