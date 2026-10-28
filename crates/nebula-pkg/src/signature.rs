//! 包签名与可信发布者（T7）。
//!
//! 包根放一个 nebula.sig，使用 Ed25519 对清单哈希与内容哈希签名；
//! 安装前必须能用 trusted-keys.json 里的公钥验签，未知密钥默认拒绝。
//! 私钥文件只由 np keygen 生成，不进入包，也不写入日志。

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::RngCore;
use sha2::{Digest, Sha256};

/// 包签名文件名，位于包根。
pub const SIGNATURE_FILE: &str = "nebula.sig";
/// 库根下的可信公钥文件。
pub const TRUST_FILE: &str = "trusted-keys.json";

const SIG_FORMAT: &str = "nebula-signature-v1";
const SIG_ALG: &str = "ed25519";
const KEY_VERSION: u32 = 1;
const TRUST_VERSION: u32 = 1;
const MESSAGE_PREFIX: &[u8] = b"NEBULA-PACKAGE-V1\0";
const MAX_SIGNATURE_BYTES: u64 = 64 * 1024;
const MAX_KEY_FILE_BYTES: u64 = 16 * 1024;
const MAX_PUBLISHER_CHARS: usize = 64;
pub(crate) const MAX_PACKAGE_FILES: usize = 100_000;
const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 发布者密钥；私钥只在签名进程内存中使用。
#[derive(Clone)]
pub struct PackageKey {
    pub publisher: String,
    pub key_id: String,
    verifying: VerifyingKey,
    signing: Option<SigningKey>,
}

impl std::fmt::Debug for PackageKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackageKey")
            .field("publisher", &self.publisher)
            .field("key_id", &self.key_id)
            .field("public_key", &self.public_base64())
            .field("has_private", &self.signing.is_some())
            .finish()
    }
}

impl PackageKey {
    /// 生成新的 Ed25519 密钥对。发布者不能为空。
    pub fn generate(publisher: &str) -> Result<Self, String> {
        let mut seed = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut seed);
        Self::from_seed(publisher, &seed)
    }

    /// 从 32 字节种子恢复密钥；发布者会去掉首尾空白。
    pub fn from_seed(publisher: &str, seed: &[u8; 32]) -> Result<Self, String> {
        let publisher = normalize_publisher(publisher)?;
        let signing = SigningKey::from_bytes(seed);
        let verifying = signing.verifying_key();
        let key_id = key_id_for(verifying.as_bytes());
        Ok(Self {
            publisher,
            key_id,
            verifying,
            signing: Some(signing),
        })
    }

    pub fn public_base64(&self) -> String {
        B64.encode(self.verifying.as_bytes())
    }

    pub fn trusted(&self) -> TrustedKey {
        TrustedKey {
            key_id: self.key_id.clone(),
            publisher: self.publisher.clone(),
            public_key: self.verifying.to_bytes(),
        }
    }

    /// 读取密钥 JSON；need_private 为真时必须带私钥（np sign 用）。
    pub fn load(path: &Path, need_private: bool) -> Result<Self, String> {
        let meta =
            fs::metadata(path).map_err(|e| format!("读取密钥失败（{}）：{e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("密钥不是普通文件：{}", path.display()));
        }
        if meta.len() > MAX_KEY_FILE_BYTES {
            return Err(format!("密钥文件过大：{}", path.display()));
        }
        let text = fs::read_to_string(path)
            .map_err(|e| format!("读取密钥失败（{}）：{e}", path.display()))?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("密钥不是有效 JSON：{e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "密钥格式错误：顶层应为对象".to_string())?;
        if obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0) != KEY_VERSION as u64 {
            return Err(format!("不支持的密钥版本（需要 {}）", KEY_VERSION));
        }
        let publisher = obj
            .get("publisher")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let publisher = normalize_publisher(&publisher)?;
        let public_text = obj
            .get("public_key")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "密钥缺少 public_key".to_string())?;
        let public_bytes = decode_exact(public_text, 32, "public_key")?;
        let mut public_raw = [0u8; 32];
        public_raw.copy_from_slice(&public_bytes);
        let verifying =
            VerifyingKey::from_bytes(&public_raw).map_err(|e| format!("公钥无效：{e}"))?;
        let derived = key_id_for(verifying.as_bytes());
        if let Some(given) = obj.get("key_id").and_then(|x| x.as_str()) {
            if !given.is_empty() && given != derived {
                return Err(format!(
                    "密钥 key_id 与公钥不匹配（文件={given}，应为={derived}）"
                ));
            }
        }
        let signing = match obj.get("private_key").and_then(|x| x.as_str()) {
            Some(s) if !s.trim().is_empty() => {
                let seed = decode_exact(s, 32, "private_key")?;
                let mut raw = [0u8; 32];
                raw.copy_from_slice(&seed);
                let sk = SigningKey::from_bytes(&raw);
                if sk.verifying_key() != verifying {
                    return Err("私钥与公钥不匹配".to_string());
                }
                if need_private {
                    check_private_permissions(path)?;
                }
                Some(sk)
            }
            _ => None,
        };
        if need_private && signing.is_none() {
            return Err(format!(
                "密钥没有私钥，不能签名：{}（请使用 np keygen 生成的私钥文件）",
                path.display()
            ));
        }
        Ok(Self {
            publisher,
            key_id: derived,
            verifying,
            signing,
        })
    }

    /// 写出密钥 JSON。私钥文件在 Unix 上强制 0600。
    pub fn save(&self, path: &Path, force: bool) -> Result<(), String> {
        let signing = self
            .signing
            .as_ref()
            .ok_or_else(|| "没有私钥可保存".to_string())?;
        if path.exists() && !force {
            return Err(format!(
                "密钥文件已存在：{}（使用 --force 覆盖）",
                path.display()
            ));
        }
        if let Ok(md) = fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err(format!("拒绝写入符号链接：{}", path.display()));
            }
        }
        let v = serde_json::json!({
            "version": KEY_VERSION,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "public_key": self.public_base64(),
            "private_key": B64.encode(signing.to_bytes()),
        });
        let mut text =
            serde_json::to_string_pretty(&v).map_err(|e| format!("序列化密钥失败：{e}"))?;
        text.push('\n');
        write_file_atomic(path, text.as_bytes(), Some(0o600), force)
    }

    /// 只写出公钥 JSON（可安全分发，用于 np trust / --trust-key）。
    pub fn save_public(&self, path: &Path, force: bool) -> Result<(), String> {
        if path.exists() && !force {
            return Err(format!(
                "公钥文件已存在：{}（使用 --force 覆盖）",
                path.display()
            ));
        }
        if let Ok(md) = fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err(format!("拒绝写入符号链接：{}", path.display()));
            }
        }
        let v = serde_json::json!({
            "version": KEY_VERSION,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "public_key": self.public_base64(),
        });
        let mut text =
            serde_json::to_string_pretty(&v).map_err(|e| format!("序列化公钥失败：{e}"))?;
        text.push('\n');
        write_file_atomic(path, text.as_bytes(), Some(0o644), force)
    }

    /// 对包目录签名并写入 nebula.sig，返回签名信息。
    pub fn sign_package(&self, dir: &Path) -> Result<SignedPackage, String> {
        let signing = self
            .signing
            .as_ref()
            .ok_or_else(|| "没有私钥，不能签名".to_string())?;
        if self.publisher.trim().is_empty() {
            return Err("密钥缺少发布者，不能签名".to_string());
        }
        let manifest = crate::manifest::read_manifest(dir)
            .ok_or_else(|| format!("签名失败：{} 缺少 nebula.ini", dir.display()))?;
        let manifest_hash = manifest_hash(dir)?;
        let content_hash = package_hash(dir)?;
        let meta = SignatureMeta {
            key_id: self.key_id.clone(),
            publisher: self.publisher.clone(),
            version: manifest.version.clone(),
            manifest: manifest_hash,
            content: content_hash,
        };
        let message = meta.message();
        let signature = signing.sign(&message);
        let v = serde_json::json!({
            "format": SIG_FORMAT,
            "algorithm": SIG_ALG,
            "key_id": meta.key_id,
            "publisher": meta.publisher,
            "version": meta.version,
            "manifest": meta.manifest,
            "content": meta.content,
            "signature": B64.encode(signature.to_bytes()),
        });
        let mut text =
            serde_json::to_string_pretty(&v).map_err(|e| format!("序列化签名失败：{e}"))?;
        text.push('\n');
        write_file_atomic(&dir.join(SIGNATURE_FILE), text.as_bytes(), None, true)?;
        Ok(SignedPackage {
            publisher: self.publisher.clone(),
            key_id: self.key_id.clone(),
            version: meta.version,
            manifest: meta.manifest,
            content: meta.content,
        })
    }
}

/// 可信公钥；publisher 为空表示只按 key_id 信任，不限制发布者显示名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    pub key_id: String,
    pub publisher: String,
    pub public_key: [u8; 32],
}

impl TrustedKey {
    pub fn from_public(publisher: &str, public_key: &[u8; 32]) -> Result<Self, String> {
        let publisher = normalize_publisher(publisher)?;
        let key_id = key_id_for(public_key);
        VerifyingKey::from_bytes(public_key).map_err(|e| format!("公钥无效：{e}"))?;
        Ok(Self {
            key_id,
            publisher,
            public_key: *public_key,
        })
    }

    pub fn public_base64(&self) -> String {
        B64.encode(self.public_key)
    }

    fn verifying_key(&self) -> Result<VerifyingKey, String> {
        VerifyingKey::from_bytes(&self.public_key).map_err(|e| format!("公钥无效：{e}"))
    }
}

/// 库根下的可信密钥集合（trusted-keys.json）。
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    pub keys: BTreeMap<String, TrustedKey>,
}

impl TrustStore {
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = root.join(TRUST_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("读取可信密钥失败（{}）：{e}", path.display())),
        };
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("可信密钥文件不是有效 JSON：{e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "可信密钥格式错误：顶层应为对象".to_string())?;
        if obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0) != TRUST_VERSION as u64 {
            return Err(format!("不支持的可信密钥版本（需要 {}）", TRUST_VERSION));
        }
        let keys = obj
            .get("keys")
            .and_then(|x| x.as_object())
            .ok_or_else(|| "可信密钥缺少 keys 对象".to_string())?;
        let mut out = Self::default();
        for (id, val) in keys {
            let o = val
                .as_object()
                .ok_or_else(|| format!("可信密钥 {id} 格式错误"))?;
            let public_text = o
                .get("public_key")
                .and_then(|x| x.as_str())
                .ok_or_else(|| format!("可信密钥 {id} 缺少 public_key"))?;
            let bytes = decode_exact(public_text, 32, "public_key")?;
            let mut raw = [0u8; 32];
            raw.copy_from_slice(&bytes);
            let publisher = o
                .get("publisher")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let trusted = TrustedKey::from_public(&publisher, &raw)?;
            if trusted.key_id != *id {
                return Err(format!(
                    "可信密钥 {id} 的 key_id 与公钥不匹配（应为 {}）",
                    trusted.key_id
                ));
            }
            out.keys.insert(id.clone(), trusted);
        }
        Ok(out)
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        fs::create_dir_all(root).map_err(|e| format!("创建库根失败（{}）：{e}", root.display()))?;
        let mut keys = serde_json::Map::new();
        for (id, k) in &self.keys {
            keys.insert(
                id.clone(),
                serde_json::json!({
                    "publisher": k.publisher,
                    "public_key": k.public_base64(),
                }),
            );
        }
        let v = serde_json::json!({
            "version": TRUST_VERSION,
            "keys": keys,
        });
        let mut text =
            serde_json::to_string_pretty(&v).map_err(|e| format!("序列化可信密钥失败：{e}"))?;
        text.push('\n');
        write_file_atomic(&root.join(TRUST_FILE), text.as_bytes(), None, true)
    }

    pub fn get(&self, key_id: &str) -> Option<&TrustedKey> {
        self.keys.get(key_id)
    }

    /// 写入一条可信密钥；同 id 同公钥返回 false，冲突报错。
    pub fn insert(&mut self, key: TrustedKey) -> Result<bool, String> {
        if let Some(old) = self.keys.get(&key.key_id) {
            if old.public_key != key.public_key {
                return Err(format!("可信密钥冲突：{} 已存在不同公钥", key.key_id));
            }
            if old.publisher != key.publisher
                && !old.publisher.is_empty()
                && !key.publisher.is_empty()
            {
                return Err(format!(
                    "可信密钥冲突：{} 已绑定发布者 {}",
                    key.key_id, old.publisher
                ));
            }
            return Ok(false);
        }
        self.keys.insert(key.key_id.clone(), key);
        Ok(true)
    }
}

#[derive(Debug, Clone)]
pub struct SignedPackage {
    pub publisher: String,
    pub key_id: String,
    pub version: String,
    pub manifest: String,
    pub content: String,
}

impl SignedPackage {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "signed": true,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "version": self.version,
            "manifest": self.manifest,
            "content": self.content,
        })
    }
}

#[derive(Debug, Clone)]
struct SignatureMeta {
    key_id: String,
    publisher: String,
    version: String,
    manifest: String,
    content: String,
}

impl SignatureMeta {
    fn message(&self) -> Vec<u8> {
        let mut out = MESSAGE_PREFIX.to_vec();
        for field in [
            &self.key_id,
            &self.publisher,
            &self.version,
            &self.manifest,
            &self.content,
        ] {
            out.extend((field.len() as u64).to_be_bytes());
            out.extend(field.as_bytes());
        }
        out
    }
}

fn key_id_for(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    hex(&digest)[..32].to_string()
}

fn normalize_publisher(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    if s.chars().count() > MAX_PUBLISHER_CHARS {
        return Err(format!(
            "发布者名称过长（最多 {} 个字符）",
            MAX_PUBLISHER_CHARS
        ));
    }
    if s.chars().any(|c| c.is_control()) {
        return Err("发布者名称不能包含控制字符".to_string());
    }
    Ok(s.to_string())
}

fn decode_exact(text: &str, len: usize, what: &str) -> Result<Vec<u8>, String> {
    let bytes = B64
        .decode(text.trim())
        .map_err(|e| format!("{what} 不是有效 base64：{e}"))?;
    if bytes.len() != len {
        return Err(format!("{what} 长度错误（需要 {len} 字节）"));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn check_private_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .map_err(|e| format!("读取密钥权限失败：{e}"))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(format!(
            "私钥文件权限过宽（{:o}）：{}；请执行 chmod 600",
            mode,
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private_permissions(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn write_file_atomic(
    path: &Path,
    data: &[u8],
    mode: Option<u32>,
    replace: bool,
) -> Result<(), String> {
    let _ = mode;
    if !replace && path.exists() {
        return Err(format!("文件已存在：{}", path.display()));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("路径没有父目录：{}", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
    let tmp = parent.join(format!(
        ".nebula-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = (|| -> Result<(), String> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| format!("创建临时文件失败（{}）：{e}", tmp.display()))?;
        f.write_all(data)
            .map_err(|e| format!("写入临时文件失败：{e}"))?;
        f.sync_all().map_err(|e| format!("同步临时文件失败：{e}"))?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
        }
        match fs::rename(&tmp, path) {
            Ok(()) => Ok(()),
            Err(_) => {
                if replace && path.exists() {
                    fs::remove_file(path)
                        .map_err(|e| format!("替换文件失败（{}）：{e}", path.display()))?;
                    fs::rename(&tmp, path)
                        .map_err(|e| format!("写入文件失败（{}）：{e}", path.display()))
                } else {
                    Err(format!("写入文件失败（{}）", path.display()))
                }
            }
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
/// 包目录是否带签名文件（符号链接不算）。
pub fn has_signature(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(SIGNATURE_FILE))
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// 校验包签名与内容；expected_version 通常传清单版本。
/// extra 是本次安装显式提供的公钥（np install --trust-key），不会写入可信库。
pub fn verify_package(
    dir: &Path,
    expected_version: Option<&str>,
    trust: &TrustStore,
    extra: Option<&TrustedKey>,
) -> Result<SignedPackage, String> {
    let path = dir.join(SIGNATURE_FILE);
    let meta =
        fs::symlink_metadata(&path).map_err(|_| format!("包未签名（缺少 {}）", SIGNATURE_FILE))?;
    if meta.file_type().is_symlink() {
        return Err(format!("签名文件不能是符号链接：{}", path.display()));
    }
    if !meta.is_file() {
        return Err(format!("签名文件不是普通文件：{}", path.display()));
    }
    if meta.len() > MAX_SIGNATURE_BYTES {
        return Err("签名文件过大".to_string());
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("读取签名失败（{}）：{e}", path.display()))?;
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("签名文件不是有效 JSON：{e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "签名格式错误：顶层应为对象".to_string())?;
    let field = |name: &str| -> Result<&str, String> {
        obj.get(name)
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("签名缺少字段 {name}"))
    };
    if field("format")? != SIG_FORMAT {
        return Err(format!("不支持的签名格式（需要 {SIG_FORMAT}）"));
    }
    if field("algorithm")? != SIG_ALG {
        return Err(format!("不支持的签名算法（需要 {SIG_ALG}）"));
    }
    let key_id = field("key_id")?.to_string();
    if key_id.len() != 32 || !key_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("签名 key_id 格式错误".to_string());
    }
    let publisher = field("publisher")?.to_string();
    if normalize_publisher(&publisher)? != publisher {
        return Err("签名发布者名称不能有首尾空白".to_string());
    }
    let version = field("version")?.to_string();
    let manifest = field("manifest")?.to_string();
    let content = field("content")?.to_string();
    for (name, value) in [("manifest", &manifest), ("content", &content)] {
        if !is_sha256_label(value) {
            return Err(format!("签名 {name} 哈希格式错误"));
        }
    }
    if let Some(expected) = expected_version {
        if version != expected {
            return Err(format!(
                "签名版本与清单不一致（签名={version}，清单={expected}）"
            ));
        }
    }
    let sig_text = field("signature")?;
    let sig_bytes = decode_exact(sig_text, 64, "signature")?;
    let mut raw = [0u8; 64];
    raw.copy_from_slice(&sig_bytes);
    let signature = Signature::from_bytes(&raw);

    let trusted = if let Some(k) = extra.filter(|k| k.key_id == key_id) {
        k
    } else {
        trust.get(&key_id).ok_or_else(|| {
            format!(
                "未知发布者密钥 {key_id}；先用 np trust 导入可信公钥，或安装时加 --trust-key <公钥文件>"
            )
        })?
    };
    if !trusted.publisher.is_empty() && trusted.publisher != publisher {
        return Err(format!(
            "发布者与可信密钥不一致（签名={publisher}，可信={}）",
            trusted.publisher
        ));
    }
    let verifying = trusted.verifying_key()?;
    let meta = SignatureMeta {
        key_id: key_id.clone(),
        publisher: publisher.clone(),
        version: version.clone(),
        manifest: manifest.clone(),
        content: content.clone(),
    };
    verifying
        .verify(&meta.message(), &signature)
        .map_err(|_| "签名校验失败（包可能被篡改或密钥不匹配）".to_string())?;

    let actual_manifest = manifest_hash(dir)?;
    if actual_manifest != manifest {
        return Err("清单校验失败：nebula.ini 与签名不一致".to_string());
    }
    let actual_content = package_hash(dir)?;
    if actual_content != content {
        return Err("内容校验失败：包文件与签名不一致".to_string());
    }
    Ok(SignedPackage {
        publisher,
        key_id,
        version,
        manifest,
        content,
    })
}

/// 读取可信公钥文件（np trust / --trust-key 用）。
pub fn read_trusted_key(path: &Path) -> Result<TrustedKey, String> {
    let key = PackageKey::load(path, false)?;
    Ok(key.trusted())
}

/// 包内容哈希：排序后的相对路径 + 长度 + 字节；排除签名文件与 .git/.github。
pub fn package_hash(dir: &Path) -> Result<String, String> {
    let mut files: Vec<String> = Vec::new();
    let mut count = 0usize;
    collect_package_files(dir, dir, &mut files, &mut count)?;
    if files.len() > MAX_PACKAGE_FILES {
        return Err(format!("包文件过多（超过 {}）", MAX_PACKAGE_FILES));
    }
    files.sort();
    let mut h = Sha256::new();
    let mut total = 0u64;
    for rel in &files {
        let path = dir.join(rel);
        let bytes =
            fs::read(&path).map_err(|e| format!("读取包文件失败（{}）：{e}", path.display()))?;
        total = total.saturating_add(bytes.len() as u64);
        if total > MAX_PACKAGE_BYTES {
            return Err("包内容过大".to_string());
        }
        h.update(rel.as_bytes());
        h.update([0u8]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(format!("sha256:{}", hex(&h.finalize())))
}

/// nebula.ini 的严格哈希；文件必须存在。
pub fn manifest_hash(dir: &Path) -> Result<String, String> {
    let path = dir.join(crate::manifest::MANIFEST_FILE);
    let bytes = fs::read(&path).map_err(|e| format!("读取清单失败（{}）：{e}", path.display()))?;
    let mut h = Sha256::new();
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(&bytes);
    Ok(format!("sha256:{}", hex(&h.finalize())))
}

pub(crate) fn collect_package_files(
    dir: &Path,
    root: &Path,
    out: &mut Vec<String>,
    count: &mut usize,
) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("读取目录失败（{}）：{e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("读取目录项失败：{e}"))?;
        let name = entry
            .file_name()
            .to_str()
            .map(|s| s.to_string())
            .ok_or_else(|| format!("包内含非 UTF-8 文件名：{}", entry.path().display()))?;
        if name == ".git" || name == ".github" {
            continue;
        }
        let path = entry.path();
        if dir == root && name == SIGNATURE_FILE {
            continue;
        }
        let md = fs::symlink_metadata(&path)
            .map_err(|e| format!("读取文件属性失败（{}）：{e}", path.display()))?;
        if md.file_type().is_symlink() {
            return Err(format!("包内含符号链接：{}", path.display()));
        }
        if md.is_dir() {
            collect_package_files(&path, root, out, count)?;
        } else if md.is_file() {
            *count += 1;
            if *count > MAX_PACKAGE_FILES {
                return Err(format!("包文件过多（超过 {}）", MAX_PACKAGE_FILES));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| format!("无法计算相对路径：{}", path.display()))?;
            out.push(normalize_rel(rel)?);
        } else {
            return Err(format!("包内含不支持的文件类型：{}", path.display()));
        }
    }
    Ok(())
}

fn normalize_rel(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(s) => {
                let s = s
                    .to_str()
                    .ok_or_else(|| format!("包内含非 UTF-8 路径：{}", path.display()))?;
                if s == "." || s == ".." {
                    return Err(format!("包内包含非法路径：{}", path.display()));
                }
                parts.push(s.to_string());
            }
            _ => return Err(format!("包内包含非法路径：{}", path.display())),
        }
    }
    if parts.is_empty() {
        return Err("包内包含空路径".to_string());
    }
    Ok(parts.join("/"))
}

fn is_sha256_label(s: &str) -> bool {
    s.len() == 71 && s.starts_with("sha256:") && s[7..].bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_sig_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_pkg(base: &Path) -> PathBuf {
        let dir = base.join("pkg");
        fs::create_dir_all(dir.join("资源")).unwrap();
        fs::write(
            dir.join("nebula.ini"),
            "名称 = 演示\n作者 = alice\n版本 = 1.0.0\n入口 = main.n\n",
        )
        .unwrap();
        fs::write(dir.join("main.n"), "[公开函数]问候\n你好\n").unwrap();
        fs::write(dir.join("资源/a.txt"), "seed").unwrap();
        dir
    }

    fn key(publisher: &str) -> PackageKey {
        PackageKey::generate(publisher).expect("generate")
    }

    fn trust_store(k: &PackageKey) -> TrustStore {
        let mut store = TrustStore::default();
        assert!(store.insert(k.trusted()).unwrap());
        store
    }

    #[test]
    fn key_roundtrip_and_key_id_matches() {
        let base = temp_dir("key");
        let path = base.join("key.json");
        let k = key("alice");
        k.save(&path, false).unwrap();
        let loaded = PackageKey::load(&path, true).unwrap();
        assert_eq!(loaded.key_id, k.key_id);
        assert_eq!(loaded.public_base64(), k.public_base64());
        assert_eq!(loaded.publisher, "alice");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("private_key"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let base = temp_dir("roundtrip");
        let dir = make_pkg(&base);
        let k = key("alice");
        let signed = k.sign_package(&dir).expect("sign");
        assert!(dir.join(SIGNATURE_FILE).is_file());
        let store = trust_store(&k);
        let ok = verify_package(&dir, Some("1.0.0"), &store, None).expect("verify");
        assert_eq!(ok.publisher, "alice");
        assert_eq!(ok.key_id, k.key_id);
        assert_eq!(signed.content, ok.content);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn tampered_content_is_rejected() {
        let base = temp_dir("tamper");
        let dir = make_pkg(&base);
        let k = key("alice");
        k.sign_package(&dir).expect("sign");
        fs::write(dir.join("main.n"), "被篡改").unwrap();
        let store = trust_store(&k);
        let err = verify_package(&dir, Some("1.0.0"), &store, None)
            .err()
            .expect("tamper must fail");
        assert!(err.contains("内容校验失败"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn tampered_manifest_is_rejected() {
        let base = temp_dir("manifest_tamper");
        let dir = make_pkg(&base);
        let k = key("alice");
        k.sign_package(&dir).expect("sign");
        fs::write(
            dir.join("nebula.ini"),
            "名称 = 演示\n作者 = mallory\n版本 = 1.0.0\n入口 = main.n\n",
        )
        .unwrap();
        let store = trust_store(&k);
        let err = verify_package(&dir, Some("1.0.0"), &store, None)
            .err()
            .expect("tamper must fail");
        assert!(err.contains("清单校验失败"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unknown_key_is_rejected_but_explicit_trust_works() {
        let base = temp_dir("unknown");
        let dir = make_pkg(&base);
        let k = key("alice");
        k.sign_package(&dir).expect("sign");
        let empty = TrustStore::default();
        let err = verify_package(&dir, Some("1.0.0"), &empty, None)
            .err()
            .expect("unknown key must fail");
        assert!(err.contains("未知发布者密钥"), "{err}");
        let explicit = k.trusted();
        assert!(verify_package(&dir, Some("1.0.0"), &empty, Some(&explicit)).is_ok());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn signature_version_must_match_manifest() {
        let base = temp_dir("version");
        let dir = make_pkg(&base);
        let k = key("alice");
        k.sign_package(&dir).expect("sign");
        let store = trust_store(&k);
        let err = verify_package(&dir, Some("2.0.0"), &store, None)
            .err()
            .expect("version must match");
        assert!(err.contains("签名版本与清单不一致"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn trust_store_roundtrip_and_conflict() {
        let base = temp_dir("trust");
        let k = key("alice");
        let mut store = TrustStore::default();
        assert!(store.insert(k.trusted()).unwrap());
        store.save(&base).unwrap();
        let loaded = TrustStore::load(&base).unwrap();
        assert!(loaded.get(&k.key_id).is_some());
        let other = key("bob");
        let mut conflict = TrustedKey::from_public("bob", &other.trusted().public_key).unwrap();
        conflict.key_id = k.key_id.clone();
        assert!(store.insert(conflict).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn package_hash_rejects_symlink() {
        use std::os::unix::fs::symlink;
        let base = temp_dir("symlink");
        let dir = make_pkg(&base);
        symlink("/etc/passwd", dir.join("link")).unwrap();
        let err = package_hash(&dir).err().expect("symlink must fail");
        assert!(err.contains("符号链接"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }
}
