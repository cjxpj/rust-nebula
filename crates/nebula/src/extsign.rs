//! 原生扩展签名（R5 切片）。
//!
//! 进程内 DLL 能完全绕过词库沙箱，属于供应链信任边界。扩展启用
//! （NEBULA_ALLOW_EXT）后，.dll/.so 默认必须带有同名 .sig 旁签文件，
//! 且签名公钥必须已写入库根的 trusted-keys.json。
//! 独立进程扩展（plugin.json）已有进程隔离，不走这套校验。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

/// 旁签文件后缀，紧跟在扩展文件名之后：foo.dll -> foo.dll.sig。
pub const SIG_SUFFIX: &str = ".sig";
/// 签名 JSON 的格式标识。
pub const SIG_FORMAT: &str = "nebula-extension-v1";
/// 签名算法标识。
pub const ALG: &str = "ed25519";
/// 库根下的可信公钥文件，与包签名共用。
pub const TRUST_FILE: &str = "trusted-keys.json";

const MESSAGE_PREFIX: &[u8] = b"NEBULA-EXTENSION-V1\0";
const MAX_SIG_BYTES: u64 = 64 * 1024;
const MAX_KEY_BYTES: u64 = 16 * 1024;
const MAX_EXT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PUBLISHER_CHARS: usize = 64;

/// 发布者密钥；私钥只在签名进程内存中使用。
#[derive(Clone)]
pub struct KeyPair {
    pub publisher: String,
    pub key_id: String,
    verifying: VerifyingKey,
    signing: Option<SigningKey>,
}

impl std::fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPair")
            .field("publisher", &self.publisher)
            .field("key_id", &self.key_id)
            .field("public_key", &self.public_base64())
            .field("has_private", &self.signing.is_some())
            .finish()
    }
}

impl KeyPair {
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

    /// 读取密钥 JSON（与 np keygen 生成的格式一致）。
    /// need_private 为真时必须带私钥，Unix 下权限不能宽于 0600。
    pub fn load(path: &Path, need_private: bool) -> Result<Self, String> {
        let meta =
            fs::metadata(path).map_err(|e| format!("读取密钥失败（{}）：{e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("密钥不是普通文件：{}", path.display()));
        }
        if meta.len() > MAX_KEY_BYTES {
            return Err(format!("密钥文件过大：{}", path.display()));
        }
        let text = fs::read_to_string(path)
            .map_err(|e| format!("读取密钥失败（{}）：{e}", path.display()))?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("密钥不是有效 JSON：{e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "密钥格式错误：顶层应为对象".to_string())?;
        if obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0) != 1 {
            return Err("不支持的密钥版本（需要 1）".to_string());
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
        let public_raw = decode_exact(public_text, 32, "public_key")?;
        let mut public_bytes = [0u8; 32];
        public_bytes.copy_from_slice(&public_raw);
        let verifying =
            VerifyingKey::from_bytes(&public_bytes).map_err(|e| format!("公钥无效：{e}"))?;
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

    fn sign_message(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        let signing = self
            .signing
            .as_ref()
            .ok_or_else(|| "密钥没有私钥，不能签名".to_string())?;
        Ok(signing.sign(message).to_bytes().to_vec())
    }
}

/// 可信公钥。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    pub key_id: String,
    pub publisher: String,
    pub public_key: [u8; 32],
}

impl TrustedKey {
    pub fn public_base64(&self) -> String {
        B64.encode(self.public_key)
    }

    fn verifying_key(&self) -> Result<VerifyingKey, String> {
        VerifyingKey::from_bytes(&self.public_key).map_err(|e| format!("公钥无效：{e}"))
    }
}

/// 库根的 trusted-keys.json；缺失时为空集合。
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    pub keys: BTreeMap<String, TrustedKey>,
}

impl TrustStore {
    /// 从库根读取 trusted-keys.json。
    pub fn load(root: &Path) -> Result<Self, String> {
        Self::load_file(&root.join(TRUST_FILE))
    }

    /// 从指定文件读取；文件不存在返回空集合。
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("读取可信密钥失败（{}）：{e}", path.display())),
        };
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("可信密钥文件不是有效 JSON：{e}"))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "可信密钥格式错误：顶层应为对象".to_string())?;
        if obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0) != 1 {
            return Err("不支持的可信密钥版本（需要 1）".to_string());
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
            let raw = decode_exact(public_text, 32, "public_key")?;
            let mut public_key = [0u8; 32];
            public_key.copy_from_slice(&raw);
            let publisher = o
                .get("publisher")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let publisher = normalize_publisher(&publisher)?;
            let derived = key_id_for(&public_key);
            if derived != *id {
                return Err(format!(
                    "可信密钥 {id} 的 key_id 与公钥不匹配（应为 {derived}）"
                ));
            }
            out.keys.insert(
                id.clone(),
                TrustedKey {
                    key_id: derived,
                    publisher,
                    public_key,
                },
            );
        }
        Ok(out)
    }

    pub fn get(&self, key_id: &str) -> Option<&TrustedKey> {
        self.keys.get(key_id)
    }
}

/// 扩展旁签文件内容。
#[derive(Debug, Clone)]
pub struct ExtensionSignature {
    pub publisher: String,
    pub key_id: String,
    pub sha256: String,
    signature: Vec<u8>,
}

impl ExtensionSignature {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "format": SIG_FORMAT,
            "algorithm": ALG,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "sha256": self.sha256,
            "signature": B64.encode(&self.signature),
        })
    }
}

/// 验签成功后的扩展信息。
#[derive(Debug, Clone)]
pub struct VerifiedExtension {
    pub publisher: String,
    pub key_id: String,
    pub sha256: String,
    /// 显式允许未签名时为 true。
    pub unsigned: bool,
}

/// 扩展旁签路径：foo.dll -> foo.dll.sig。
pub fn signature_path(ext: &Path) -> PathBuf {
    let mut name = ext
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_default();
    name.push(SIG_SUFFIX);
    ext.with_file_name(name)
}
/// 计算扩展文件的 SHA-256，返回带 sha256: 前缀的小写十六进制。
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let meta =
        fs::metadata(path).map_err(|e| format!("读取扩展失败（{}）：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("扩展不是普通文件：{}", path.display()));
    }
    if meta.len() > MAX_EXT_BYTES {
        return Err(format!("扩展文件过大：{}", path.display()));
    }
    let mut file =
        fs::File::open(path).map_err(|e| format!("读取扩展失败（{}）：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取扩展失败（{}）：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("sha256:{}", hex(&hasher.finalize())))
}

/// 为扩展文件生成旁签；返回签名内容，调用方再用 write_signature 落盘。
pub fn sign_file(ext: &Path, key: &KeyPair) -> Result<ExtensionSignature, String> {
    let sha256 = file_sha256(ext)?;
    let message = signature_message(&key.publisher, &key.key_id, &sha256)?;
    let signature = key.sign_message(&message)?;
    Ok(ExtensionSignature {
        publisher: key.publisher.clone(),
        key_id: key.key_id.clone(),
        sha256,
        signature,
    })
}

/// 写出旁签文件；默认不覆盖已有签名。
pub fn write_signature(
    ext: &Path,
    sig: &ExtensionSignature,
    force: bool,
) -> Result<PathBuf, String> {
    let path = signature_path(ext);
    if path.exists() && !force {
        return Err(format!(
            "签名文件已存在：{}（使用 --force 覆盖）",
            path.display()
        ));
    }
    if let Ok(md) = fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() {
            return Err(format!("拒绝写入符号链接：{}", path.display()));
        }
    }
    let text =
        serde_json::to_string_pretty(&sig.to_json()).map_err(|e| format!("序列化签名失败：{e}"))?;
    crate::atomic_fs::write_atomic(&path, text.as_bytes())
        .map_err(|e| format!("写入签名失败（{}）：{e}", path.display()))?;
    Ok(path)
}

fn read_signature(ext: &Path) -> Result<ExtensionSignature, String> {
    let path = signature_path(ext);
    let meta =
        fs::metadata(&path).map_err(|e| format!("读取扩展签名失败（{}）：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("扩展签名不是普通文件：{}", path.display()));
    }
    if meta.len() > MAX_SIG_BYTES {
        return Err(format!("扩展签名文件过大：{}", path.display()));
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("读取扩展签名失败（{}）：{e}", path.display()))?;
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("扩展签名不是有效 JSON：{e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "扩展签名格式错误：顶层应为对象".to_string())?;
    if obj.get("format").and_then(|x| x.as_str()) != Some(SIG_FORMAT) {
        return Err(format!("不支持的扩展签名格式（需要 {SIG_FORMAT}）"));
    }
    if obj.get("algorithm").and_then(|x| x.as_str()) != Some(ALG) {
        return Err(format!("不支持的扩展签名算法（需要 {ALG}）"));
    }
    let publisher = obj
        .get("publisher")
        .and_then(|x| x.as_str())
        .ok_or_else(|| "扩展签名缺少 publisher".to_string())?;
    let publisher = normalize_publisher(publisher)?;
    if publisher.is_empty() {
        return Err("扩展签名的发布者不能为空".to_string());
    }
    let key_id = obj
        .get("key_id")
        .and_then(|x| x.as_str())
        .ok_or_else(|| "扩展签名缺少 key_id".to_string())?;
    if !is_key_id(key_id) {
        return Err("扩展签名的 key_id 必须是 32 位小写十六进制".to_string());
    }
    let sha256 = obj
        .get("sha256")
        .and_then(|x| x.as_str())
        .ok_or_else(|| "扩展签名缺少 sha256".to_string())?;
    if !is_sha256_ref(sha256) {
        return Err("扩展签名的 sha256 必须是 sha256:<64 位十六进制>".to_string());
    }
    let signature = obj
        .get("signature")
        .and_then(|x| x.as_str())
        .ok_or_else(|| "扩展签名缺少 signature".to_string())?;
    let raw = decode_exact(signature, 64, "signature")?;
    Ok(ExtensionSignature {
        publisher: publisher.to_string(),
        key_id: key_id.to_string(),
        sha256: sha256.to_string(),
        signature: raw,
    })
}

/// 用可信密钥验证扩展旁签；extra 是安装/启动时显式提供的公钥。
pub fn verify_file(
    ext: &Path,
    trust: &TrustStore,
    extra: Option<&TrustedKey>,
) -> Result<VerifiedExtension, String> {
    let sig = read_signature(ext)?;
    let key = match extra {
        Some(k) if k.key_id == sig.key_id => k,
        Some(k) => {
            return Err(format!(
                "显式公钥与扩展签名不匹配（签名 key_id={}，公钥 key_id={}）",
                sig.key_id, k.key_id
            ))
        }
        None => trust.get(&sig.key_id).ok_or_else(|| {
            format!(
                "扩展签名密钥不受信任（key_id={}）：先用 np trust 导入可信公钥",
                sig.key_id
            )
        })?,
    };
    if !key.publisher.is_empty() && key.publisher != sig.publisher {
        return Err(format!(
            "扩展签名发布者不匹配（签名={}，可信密钥={}）",
            sig.publisher, key.publisher
        ));
    }
    let verifying = key.verifying_key()?;
    let message = signature_message(&sig.publisher, &sig.key_id, &sig.sha256)?;
    let signature =
        Signature::from_slice(&sig.signature).map_err(|e| format!("扩展签名格式无效：{e}"))?;
    verifying
        .verify(&message, &signature)
        .map_err(|_| "扩展签名校验失败（密钥不匹配或文件被篡改）".to_string())?;
    let actual = file_sha256(ext)?;
    if actual != sig.sha256 {
        return Err("扩展内容与签名不一致（文件可能被篡改）".to_string());
    }
    Ok(VerifiedExtension {
        publisher: sig.publisher,
        key_id: sig.key_id,
        sha256: actual,
        unsigned: false,
    })
}

/// 原生扩展加载前的强制校验。
///
/// - 有 .sig：必须验签成功，即使同时设置了 NEBULA_EXT_ALLOW_UNSIGNED。
/// - 无 .sig：只有显式 NEBULA_EXT_ALLOW_UNSIGNED=1 才放行。
pub fn verify_native_extension(ext: &Path, lib_dir: &Path) -> Result<VerifiedExtension, String> {
    let sig_path = signature_path(ext);
    // 用 symlink_metadata 判断“存在”：断链的 .sig 不能被当成未签名绕过。
    if std::fs::symlink_metadata(&sig_path).is_err() {
        if allow_unsigned() {
            return Ok(VerifiedExtension {
                publisher: String::new(),
                key_id: String::new(),
                sha256: file_sha256(ext).unwrap_or_default(),
                unsigned: true,
            });
        }
        return Err(format!(
            "扩展未签名：{}（缺少 {}）；请用 nebula-cli ext-sign 签名，或显式设置 NEBULA_EXT_ALLOW_UNSIGNED=1",
            ext.display(),
            sig_path.display()
        ));
    }
    let trust_file = trust_file_for(lib_dir);
    let trust = TrustStore::load_file(&trust_file)?;
    verify_file(ext, &trust, None)
        .map_err(|e| format!("{e}（可信密钥文件：{}）", trust_file.display()))
}

/// 找到库根的可信密钥文件：优先 NEBULA_EXT_TRUST_FILE，
/// 否则从库目录向上最多 5 层查找 trusted-keys.json。
pub fn trust_file_for(lib_dir: &Path) -> PathBuf {
    if let Some(custom) = std::env::var_os("NEBULA_EXT_TRUST_FILE") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    // 从库目录的上一级开始：库目录本身属于安装包，不能作为信任根。
    for dir in lib_dir.ancestors().skip(1).take(5) {
        let candidate = dir.join(TRUST_FILE);
        if candidate.is_file() {
            return candidate;
        }
    }
    lib_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join(TRUST_FILE))
        .unwrap_or_else(|| lib_dir.join(TRUST_FILE))
}

fn allow_unsigned() -> bool {
    matches!(
        std::env::var("NEBULA_EXT_ALLOW_UNSIGNED").ok().as_deref(),
        Some("1") | Some("true") | Some("yes") | Some("on")
    )
}

fn signature_message(publisher: &str, key_id: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let mut out = MESSAGE_PREFIX.to_vec();
    for field in [publisher, key_id, sha256] {
        let len = u64::try_from(field.len()).map_err(|_| "签名字段过长".to_string())?;
        out.extend(len.to_be_bytes());
        out.extend(field.as_bytes());
    }
    Ok(out)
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
        .map_err(|_| format!("{what} 不是有效 base64"))?;
    if bytes.len() != len {
        return Err(format!("{what} 长度应为 {len} 字节，实际 {}", bytes.len()));
    }
    Ok(bytes)
}

fn is_key_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_sha256_ref(s: &str) -> bool {
    s.len() == 7 + 64
        && s.starts_with("sha256:")
        && s[7..]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(TABLE[(b >> 4) as usize] as char);
        out.push(TABLE[(b & 0xf) as usize] as char);
    }
    out
}

#[cfg(unix)]
fn check_private_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .map_err(|e| format!("读取密钥权限失败（{}）：{e}", path.display()))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(format!(
            "私钥文件权限过宽（{:03o}）：{}，请执行 chmod 600",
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
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());
    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nebula-extsign-{}-{}-{}",
            std::process::id(),
            n,
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let dir = temp_dir("roundtrip");
        let ext = dir.join("demo.dll");
        write(&ext, b"fake-extension-bytes");
        let key = KeyPair::from_seed("alice", &[7u8; 32]).unwrap();
        let sig = sign_file(&ext, &key).unwrap();
        assert_eq!(sig.publisher, "alice");
        assert_eq!(sig.key_id, key.key_id);
        assert!(sig.sha256.starts_with("sha256:"));
        let sig_path = write_signature(&ext, &sig, false).unwrap();
        assert!(sig_path.is_file());
        assert_eq!(sig_path, dir.join("demo.dll.sig"));
        let text = fs::read_to_string(&sig_path).unwrap();
        assert!(text.contains(SIG_FORMAT));
        let mut trust = TrustStore::default();
        trust.keys.insert(key.key_id.clone(), key.trusted());
        let verified = verify_file(&ext, &trust, None).unwrap();
        assert_eq!(verified.publisher, "alice");
        assert!(!verified.unsigned);
        assert_eq!(verified.sha256, sig.sha256);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_file_is_rejected() {
        let dir = temp_dir("tamper");
        let ext = dir.join("demo.dll");
        write(&ext, b"good");
        let key = KeyPair::from_seed("alice", &[7u8; 32]).unwrap();
        let sig = sign_file(&ext, &key).unwrap();
        write_signature(&ext, &sig, false).unwrap();
        write(&ext, b"evil");
        let mut trust = TrustStore::default();
        trust.keys.insert(key.key_id.clone(), key.trusted());
        let err = verify_file(&ext, &trust, None).unwrap_err();
        assert!(err.contains("签名不一致"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_key_is_rejected() {
        let dir = temp_dir("unknown");
        let ext = dir.join("demo.dll");
        write(&ext, b"good");
        let key = KeyPair::from_seed("alice", &[7u8; 32]).unwrap();
        let sig = sign_file(&ext, &key).unwrap();
        write_signature(&ext, &sig, false).unwrap();
        let err = verify_file(&ext, &TrustStore::default(), None).unwrap_err();
        assert!(err.contains("不受信任"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsigned_extension_requires_explicit_allow() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("NEBULA_EXT_ALLOW_UNSIGNED");
        let root = temp_dir("unsigned");
        let lib_dir = root.join("alice").join("demo");
        fs::create_dir_all(&lib_dir).unwrap();
        let ext = lib_dir.join("demo.dll");
        write(&ext, b"unsigned");
        let err = verify_native_extension(&ext, &lib_dir).unwrap_err();
        assert!(err.contains("扩展未签名"), "{err}");
        std::env::set_var("NEBULA_EXT_ALLOW_UNSIGNED", "1");
        let verified = verify_native_extension(&ext, &lib_dir).unwrap();
        assert!(verified.unsigned);
        std::env::remove_var("NEBULA_EXT_ALLOW_UNSIGNED");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loader_rejects_unsigned_native_extension() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("NEBULA_EXT_ALLOW_UNSIGNED");
        let root = temp_dir("loader");
        let lib_dir = root.join("alice").join("demo");
        let ext_dir = lib_dir.join(crate::layout::EXT_DIR_NAME);
        fs::create_dir_all(&ext_dir).unwrap();
        write(&ext_dir.join("demo.dll"), b"not-a-real-dll");
        let err = crate::extloader::load_for_lib("demo", &lib_dir).unwrap_err();
        let text = format!("{err}");
        assert!(text.contains("扩展未签名"), "{text}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn trust_store_roundtrip() {
        let root = temp_dir("trust");
        let key = KeyPair::from_seed("alice", &[9u8; 32]).unwrap();
        let mut keys = serde_json::Map::new();
        keys.insert(
            key.key_id.clone(),
            serde_json::json!({
                "publisher": "alice",
                "public_key": key.public_base64(),
            }),
        );
        let v = serde_json::json!({ "version": 1, "keys": keys });
        fs::write(
            root.join(TRUST_FILE),
            serde_json::to_string_pretty(&v).unwrap(),
        )
        .unwrap();
        let trust = TrustStore::load(&root).unwrap();
        let got = trust.get(&key.key_id).expect("trusted key");
        assert_eq!(got.publisher, "alice");
        assert_eq!(got.public_key, key.trusted().public_key);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn trust_file_is_found_by_walking_up() {
        let root = temp_dir("walk");
        fs::write(root.join(TRUST_FILE), "{}").unwrap();
        let lib_dir = root.join("alice").join("demo");
        fs::create_dir_all(&lib_dir).unwrap();
        assert_eq!(trust_file_for(&lib_dir), root.join(TRUST_FILE));
        // 安装包自带的信任文件不能冒充库根信任根。
        fs::write(lib_dir.join(TRUST_FILE), r#"{"version":1,"keys":{}}"#).unwrap();
        assert_eq!(trust_file_for(&lib_dir), root.join(TRUST_FILE));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn key_file_can_be_loaded_for_signing() {
        let root = temp_dir("keyfile");
        let key = KeyPair::from_seed("alice", &[3u8; 32]).unwrap();
        let v = serde_json::json!({
            "version": 1,
            "publisher": "alice",
            "key_id": key.key_id.clone(),
            "public_key": key.public_base64(),
            "private_key": B64.encode([3u8; 32]),
        });
        let path = root.join("alice.key");
        fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        let loaded = KeyPair::load(&path, true).unwrap();
        assert_eq!(loaded.key_id, key.key_id);
        assert_eq!(loaded.publisher, "alice");
        let _ = fs::remove_dir_all(&root);
    }
}
