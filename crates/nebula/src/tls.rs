//! TLS 服务端配置：证书加载、协议版本、客户端证书校验与原子热切换。
//!
//! 配置对象只保存不可变快照；每次修改先在锁内构造新 ServerConfig，成功后才替换，
//! 因证书/私钥错误导致的加载失败不会影响正在服务的旧配置。

use std::sync::{Arc, Mutex, RwLock};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsVersion {
    V12,
    V13,
}

impl TlsVersion {
    fn name(self) -> &'static str {
        match self {
            TlsVersion::V12 => "TLS1.2",
            TlsVersion::V13 => "TLS1.3",
        }
    }
}

#[derive(Clone)]
struct Settings {
    cert: Option<String>,
    key: Option<String>,
    min: TlsVersion,
    max: TlsVersion,
    client_ca: Option<String>,
    client_required: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            cert: None,
            key: None,
            min: TlsVersion::V12,
            max: TlsVersion::V13,
            client_ca: None,
            client_required: false,
        }
    }
}

/// 单个 TLS 服务器的配置状态。
pub struct TlsState {
    settings: Mutex<Settings>,
    config: RwLock<Option<Arc<ServerConfig>>>,
}

impl TlsState {
    pub fn new() -> Self {
        Self {
            settings: Mutex::new(Settings::default()),
            config: RwLock::new(None),
        }
    }

    /// 当前可用的 TLS 快照；尚未加载证书时为 None。
    pub fn config(&self) -> Option<Arc<ServerConfig>> {
        self.config.read().ok().and_then(|c| c.clone())
    }

    /// 加载（或热替换）证书与私钥。失败时保留旧配置。
    pub fn load_cert(&self, cert: &str, key: &str) -> Result<(), String> {
        let cert = cert.trim();
        let key = key.trim();
        if cert.is_empty() || key.is_empty() {
            return Err("TLS：证书和私钥路径不能为空".to_string());
        }
        self.apply(|s| {
            s.cert = Some(cert.to_string());
            s.key = Some(key.to_string());
            Ok(())
        })
    }

    /// 设置协议版本范围；只传 min 时表示 min..=TLS1.3。
    pub fn set_protocol(&self, min: &str, max: &str) -> Result<(), String> {
        let min = parse_version(min)?;
        let max = if max.trim().is_empty() {
            TlsVersion::V13
        } else {
            parse_version(max)?
        };
        if min == TlsVersion::V13 && max == TlsVersion::V12 {
            return Err("TLS：协议范围无效，最低版本不能高于最高版本".to_string());
        }
        self.apply(|s| {
            s.min = min;
            s.max = max;
            Ok(())
        })
    }

    /// 设置客户端证书校验；ca 为空且 mode 为关闭时清除。
    pub fn set_client_auth(&self, ca: &str, mode: &str) -> Result<(), String> {
        let ca = ca.trim();
        let mode = mode.trim();
        let (enabled, required) = parse_client_mode(mode)?;
        if enabled && ca.is_empty() {
            return Err("TLS：启用客户端证书时必须提供 CA 证书路径".to_string());
        }
        self.apply(|s| {
            s.client_ca = if enabled { Some(ca.to_string()) } else { None };
            s.client_required = required;
            Ok(())
        })
    }

    /// 原子提交：先构造新配置，成功后才写回设置与快照。
    fn apply<F>(&self, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut Settings) -> Result<(), String>,
    {
        let mut guard = self
            .settings
            .lock()
            .map_err(|_| "TLS：配置状态锁已中毒".to_string())?;
        let mut next = guard.clone();
        f(&mut next)?;
        let cfg = match (&next.cert, &next.key) {
            (Some(cert), Some(key)) => Some(build_config(&next, cert, key)?),
            _ => None,
        };
        *self
            .config
            .write()
            .map_err(|_| "TLS：配置快照锁已中毒".to_string())? = cfg;
        *guard = next;
        Ok(())
    }

    /// 已加载证书时的最小/最大协议文本（用于状态展示）。
    pub fn protocol_text(&self) -> Option<(String, String)> {
        self.settings.lock().ok().map(|s| {
            if s.cert.is_some() {
                (s.min.name().to_string(), s.max.name().to_string())
            } else {
                (String::new(), String::new())
            }
        })
    }
}

fn parse_version(raw: &str) -> Result<TlsVersion, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "TLS1.2" | "TLS12" | "1.2" => Ok(TlsVersion::V12),
        "TLS1.3" | "TLS13" | "1.3" => Ok(TlsVersion::V13),
        "" => Err("TLS：协议版本不能为空，可选 TLS1.2 / TLS1.3".to_string()),
        other => Err(format!(
            "TLS：不支持的协议版本 {other}，可选 TLS1.2 / TLS1.3"
        )),
    }
}

fn parse_client_mode(raw: &str) -> Result<(bool, bool), String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "关闭" | "none" | "off" | "false" | "0" => Ok((false, false)),
        "可选" | "optional" => Ok((true, false)),
        "必需" | "必须" | "required" | "true" | "1" => Ok((true, true)),
        other => Err(format!(
            "TLS：不支持的客户端证书模式 {other}，可选 关闭 / 可选 / 必需"
        )),
    }
}

fn build_config(
    settings: &Settings,
    cert_path: &str,
    key_path: &str,
) -> Result<Arc<ServerConfig>, String> {
    let certs = load_certs(cert_path)?;
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| format!("读取 TLS 私钥失败 {key_path}：{e}"))?;

    if cfg!(unix) {
        warn_key_permissions(key_path);
    }

    let versions: Vec<&'static rustls::SupportedProtocolVersion> =
        match (settings.min, settings.max) {
            (TlsVersion::V12, TlsVersion::V13) => {
                vec![&rustls::version::TLS12, &rustls::version::TLS13]
            }
            (TlsVersion::V12, TlsVersion::V12) => vec![&rustls::version::TLS12],
            (TlsVersion::V13, TlsVersion::V13) => vec![&rustls::version::TLS13],
            (TlsVersion::V13, TlsVersion::V12) => {
                return Err("TLS：协议范围无效，最低版本不能高于最高版本".to_string())
            }
        };
    let builder = ServerConfig::builder_with_protocol_versions(&versions);
    let builder = if let Some(ca) = settings.client_ca.as_deref() {
        let mut roots = RootCertStore::empty();
        for cert in load_certs(ca)? {
            roots
                .add(cert)
                .map_err(|e| format!("TLS：CA 证书无效 {ca}：{e}"))?;
        }
        if roots.is_empty() {
            return Err(format!("TLS：CA 证书文件没有可用证书 {ca}"));
        }
        let verifier = WebPkiClientVerifier::builder(Arc::new(roots));
        let verifier = if settings.client_required {
            verifier.build()
        } else {
            verifier.allow_unauthenticated().build()
        }
        .map_err(|e| format!("TLS：客户端证书校验配置失败：{e}"))?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };

    let mut config = builder
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS：证书与私钥不匹配或证书链无效：{e}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn load_certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let iter = CertificateDer::pem_file_iter(path)
        .map_err(|e| format!("读取 TLS 证书失败 {path}：{e}"))?;
    let mut out = Vec::new();
    for item in iter {
        out.push(item.map_err(|e| format!("解析 TLS 证书失败 {path}：{e}"))?);
    }
    if out.is_empty() {
        return Err(format!("TLS：证书文件没有可用证书 {path}"));
    }
    Ok(out)
}

#[cfg(unix)]
fn warn_key_permissions(path: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.permissions().mode() & 0o077 != 0 {
            eprintln!("[TLS] 警告：私钥文件权限过宽（建议 chmod 600）：{path}");
        }
    }
}

#[cfg(not(unix))]
fn warn_key_permissions(_path: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_parsing_is_strict() {
        assert_eq!(parse_version("TLS1.2"), Ok(TlsVersion::V12));
        assert_eq!(parse_version("tls1.3"), Ok(TlsVersion::V13));
        assert!(parse_version("TLS1.0").is_err());
        assert_eq!(parse_client_mode("必需"), Ok((true, true)));
        assert_eq!(parse_client_mode("可选"), Ok((true, false)));
        assert_eq!(parse_client_mode("关闭"), Ok((false, false)));
        assert!(parse_client_mode("随便").is_err());
    }

    #[test]
    fn protocol_cannot_be_inverted() {
        let s = TlsState::new();
        assert!(s.set_protocol("TLS1.3", "TLS1.2").is_err());
        assert!(s.set_protocol("TLS1.2", "TLS1.3").is_ok());
    }
}
