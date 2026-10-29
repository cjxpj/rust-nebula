//! 包安装审计：安装 / 升级 / 卸载事件写入 JSONL 哈希链。
//!
//! 记录格式、轮转、脱敏与校验复用 `nebula-audit`（引擎 `nebula::audit` 的同一实现），
//! 但本 crate 不依赖引擎。默认关闭：只有 `settings::AUDIT_FILE` 非空（或显式
//! `set_file`）才写文件；审计写入失败不影响安装 / 卸载业务，调用方按尽力而为处理。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use nebula_audit::{scrub_text, truncate_bytes, Writer};

pub use nebula_audit::{verify, VerifyError, VerifyReport};

/// 未配置操作者名时使用的名字。
const DEFAULT_ACTOR: &str = "np";
/// 错误摘要最多保留的字节数。
const MAX_ERROR_BYTES: usize = 240;

static STATE: OnceLock<Mutex<Option<Writer>>> = OnceLock::new();
static INIT: OnceLock<()> = OnceLock::new();

fn ensure_init() {
    INIT.get_or_init(|| {
        let mut sink = None;
        if let Some(path) = crate::settings::AUDIT_FILE {
            let max_bytes = crate::settings::AUDIT_MAX_BYTES.clamp(1, nebula_audit::MAX_MAX_BYTES);
            let max_files = crate::settings::AUDIT_MAX_FILES.clamp(1, nebula_audit::MAX_MAX_FILES);
            if let Ok(writer) = Writer::open(path, max_bytes, max_files) {
                sink = Some(writer);
            }
        }
        let _ = STATE.get_or_init(|| Mutex::new(sink));
    });
}

fn state() -> MutexGuard<'static, Option<Writer>> {
    ensure_init();
    STATE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 当前是否已打开审计文件。
pub fn enabled() -> bool {
    state().is_some()
}

/// 当前实际写入的审计文件；未配置或打开失败为 None。
pub fn current_file() -> Option<PathBuf> {
    state().as_ref().map(|w| w.path().to_path_buf())
}

/// 配置中的审计文件；未配置为 None。打开失败时仍返回配置路径，便于诊断。
pub fn configured_file() -> Option<PathBuf> {
    if let Some(path) = current_file() {
        return Some(path);
    }
    crate::settings::AUDIT_FILE.map(PathBuf::from)
}

/// 操作者名：settings::AUDIT_ACTOR，空串回退 np。
pub fn actor() -> String {
    let name = crate::settings::AUDIT_ACTOR.trim();
    if name.is_empty() {
        DEFAULT_ACTOR.to_string()
    } else {
        name.to_string()
    }
}

/// 打开（或切换）审计文件；max_bytes / max_files 会夹到安全范围。
pub fn set_file(path: &Path, max_bytes: u64, max_files: usize) -> io::Result<()> {
    ensure_init();
    let writer = Writer::open(path, max_bytes, max_files)?;
    *state() = Some(writer);
    Ok(())
}

/// 关闭审计输出；之后 record 为无操作。
pub fn close_file() {
    if STATE.get().is_some() {
        *state() = None;
    }
}

/// 追加一条审计记录；未启用审计时返回 Ok，写入错误原样返回。
pub fn record(event: &str, outcome: &str, fields: &[(&str, &str)]) -> io::Result<()> {
    let actor = actor();
    let mut guard = state();
    let Some(writer) = guard.as_mut() else {
        return Ok(());
    };
    writer.append(event, outcome, &actor, fields)?;
    Ok(())
}

/// 一次安装 / 升级 / 卸载的审计上下文。
///
/// 流程中逐步补充字段，结束时调用 `record` 写一条事件；未启用审计时是空操作。
#[derive(Debug, Clone)]
pub struct PackageAudit {
    /// 动作：install / upgrade / remove。
    pub action: &'static str,
    /// 本地全名：作者/库名。
    pub package: String,
    pub version: String,
    /// 来源（URL、仓库或本地路径）。
    pub source: String,
    /// install 完成后落盘内容哈希；remove 前记录待删内容哈希。
    pub content_hash: String,
    /// 签名发布者；未签名为空。
    pub signer: String,
    /// 签名公钥 id；未签名为空。
    pub key_id: String,
    /// None 表示流程尚未走到签名校验；false 表示显式允许的未签名包。
    pub signed: Option<bool>,
    /// 失败摘要；成功事件不写。
    pub error: String,
}

impl PackageAudit {
    /// 新建一个动作上下文；字段由调用方在流程中填充。
    pub fn new(action: &'static str) -> PackageAudit {
        PackageAudit {
            action,
            package: String::new(),
            version: String::new(),
            source: String::new(),
            content_hash: String::new(),
            signer: String::new(),
            key_id: String::new(),
            signed: None,
            error: String::new(),
        }
    }

    /// 写一条 `pkg.<action>` 事件；审计未启用或写入失败都被忽略。
    pub fn record(&self, outcome: &str) {
        if !enabled() {
            return;
        }
        let event = format!("pkg.{}", self.action);
        let package = scrub_text(self.package.trim());
        let version = scrub_text(self.version.trim());
        let source = scrub_text(self.source.trim());
        let content_hash = truncate_bytes(self.content_hash.trim(), 128);
        let signer = scrub_text(self.signer.trim());
        let key_id = scrub_text(self.key_id.trim());
        let error = if self.error.trim().is_empty() {
            String::new()
        } else {
            truncate_bytes(&scrub_text(self.error.trim()), MAX_ERROR_BYTES)
        };
        let signed = self
            .signed
            .map(|v| if v { "true" } else { "false" }.to_string());

        let mut fields: Vec<(&str, String)> = Vec::new();
        if !package.is_empty() {
            fields.push(("package", package));
        }
        if !version.is_empty() {
            fields.push(("version", version));
        }
        if !source.is_empty() {
            fields.push(("source", source));
        }
        if !content_hash.is_empty() {
            fields.push(("content_hash", content_hash));
        }
        if !signer.is_empty() {
            fields.push(("signer", signer));
        }
        if !key_id.is_empty() {
            fields.push(("key_id", key_id));
        }
        if let Some(signed) = signed {
            fields.push(("signed", signed));
        }
        if !error.is_empty() {
            fields.push(("error", error));
        }
        let pairs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let _ = record(&event, outcome, &pairs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::fs;
    use std::sync::Mutex as StdMutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_audit_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lines(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn success_and_failure_events_are_redacted_and_linked() {
        let _g = guard();
        close_file();
        let dir = temp_dir("events");
        let file = dir.join("audit.jsonl");
        set_file(&file, 1_000_000, 5).unwrap();
        assert!(enabled());
        assert_eq!(current_file().as_deref(), Some(file.as_path()));

        let mut ok = PackageAudit::new("install");
        ok.package = "alice/Greet".to_string();
        ok.version = "1.0.0".to_string();
        ok.source = "https://user:pass@example.com/a.zip".to_string();
        ok.content_hash = "a".repeat(64);
        ok.signer = "Alice".to_string();
        ok.key_id = "key-1".to_string();
        ok.signed = Some(true);
        ok.record("success");

        let mut fail = PackageAudit::new("install");
        fail.package = "bob/Broken".to_string();
        fail.source = "https://example.com/b.zip?token=secret&ok=1".to_string();
        fail.error = "下载失败：https://example.com/c?token=topsecret（超时）".to_string();
        fail.record("failure");

        let rows = lines(&file);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["event"], "pkg.install");
        assert_eq!(rows[0]["outcome"], "success");
        assert_eq!(rows[0]["fields"]["package"], "alice/Greet");
        assert_eq!(rows[0]["fields"]["version"], "1.0.0");
        assert_eq!(rows[0]["fields"]["signed"], "true");
        assert_eq!(rows[0]["fields"]["signer"], "Alice");
        let source = rows[0]["fields"]["source"].as_str().unwrap();
        assert!(source.contains("***@example.com"), "source={source}");
        assert!(!source.contains("pass"), "source={source}");

        assert_eq!(rows[1]["outcome"], "failure");
        let source = rows[1]["fields"]["source"].as_str().unwrap();
        assert!(source.contains("token=***"), "source={source}");
        assert!(!source.contains("secret"), "source={source}");
        let error = rows[1]["fields"]["error"].as_str().unwrap();
        assert!(error.contains("token=***"), "error={error}");
        assert!(!error.contains("topsecret"), "error={error}");

        let report = verify(&file).unwrap();
        assert_eq!(report.records, 2);
        assert_eq!(report.first_seq, 1);
        assert!(!report.truncated);
        close_file();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unconfigured_audit_is_a_noop() {
        let _g = guard();
        close_file();
        assert!(!enabled());
        assert!(configured_file().is_none());
        assert!(record("pkg.install", "success", &[("package", "a/b")]).is_ok());
        let mut audit = PackageAudit::new("remove");
        audit.package = "a/b".to_string();
        audit.record("success");
        assert!(!enabled());
    }

    #[test]
    fn tampered_record_is_rejected() {
        let _g = guard();
        close_file();
        let dir = temp_dir("tamper");
        let file = dir.join("audit.jsonl");
        set_file(&file, 1_000_000, 5).unwrap();
        let mut audit = PackageAudit::new("install");
        audit.package = "a/b".to_string();
        audit.record("success");
        audit.record("failure");
        close_file();
        assert!(verify(&file).is_ok());

        let text = fs::read_to_string(&file).unwrap();
        let tampered = text.replacen("\"outcome\":\"success\"", "\"outcome\":\"failure\"", 1);
        fs::write(&file, tampered).unwrap();
        let err = verify(&file).unwrap_err();
        assert!(err.reason.contains("hash 不匹配"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_chain_verifiable() {
        let _g = guard();
        close_file();
        let dir = temp_dir("rotate");
        let file = dir.join("audit.jsonl");
        set_file(&file, 200, 2).unwrap();
        for i in 0..8 {
            let mut audit = PackageAudit::new("install");
            audit.package = format!("alice/Package{i}");
            audit.version = "1.0.0".to_string();
            audit.source = format!("https://example.com/{i}.zip");
            audit.record("success");
        }
        close_file();
        let report = verify(&file).unwrap();
        assert!(report.records >= 1, "records={}", report.records);
        assert!(report.files >= 2, "files={}", report.files);
        assert!(report.truncated);
        assert!(nebula_audit::archive_path(&file, 1).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sensitive_field_values_are_masked() {
        let _g = guard();
        close_file();
        let dir = temp_dir("fields");
        let file = dir.join("audit.jsonl");
        set_file(&file, 1_000_000, 5).unwrap();
        record(
            "pkg.install",
            "failure",
            &[("package", "a/b"), ("token", "abc"), ("password", "x")],
        )
        .unwrap();
        close_file();
        let rows = lines(&file);
        assert_eq!(rows[0]["fields"]["token"], "***");
        assert_eq!(rows[0]["fields"]["password"], "***");
        assert_eq!(rows[0]["fields"]["package"], "a/b");
        let _ = fs::remove_dir_all(&dir);
    }
}
