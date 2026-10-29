//! 原生扩展签名（R5 切片）。
//!
//! 进程内 DLL 能完全绕过词库沙箱，属于供应链信任边界。扩展启用
//! （settings.rs 的 ALLOW_EXTENSIONS）后，.dll/.so 默认必须带有同名 .sig 旁签文件，
//! 且签名公钥必须已写入库根的 trusted-keys.json。
//! 独立进程扩展（plugin.json）已有进程隔离，不走这套校验。
//!
//! 旁签有两种格式：
//! - v1（`nebula-extension-v1`）：只签主文件，由 `sign_file` 生成，保持可读；
//! - v2（`nebula-extension-v2`）：`files` 列出主文件与旁加载依赖（同目录文件名 + 哈希），
//!   签名消息覆盖排序后的整个列表，由 `sign_files` 生成。
//!
//! 验签成功后 `seal_extension` 把列表内的文件复制到内容寻址的封存目录，加载器只从封存目录
//! 加载主文件；未列入签名的文件既不复制也不加载。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

/// 旁签文件后缀，紧跟在扩展文件名之后：foo.dll -> foo.dll.sig。
pub const SIG_SUFFIX: &str = ".sig";
/// 签名 JSON 的格式标识（v1：只签主文件）。
pub const SIG_FORMAT: &str = "nebula-extension-v1";
/// 多文件签名格式标识（v2：主文件 + 依赖，签名覆盖整个文件列表）。
pub const SIG_FORMAT_V2: &str = "nebula-extension-v2";
/// 签名算法标识。
pub const ALG: &str = "ed25519";
/// 库根下的可信公钥文件，与包签名共用。
pub const TRUST_FILE: &str = "trusted-keys.json";
/// 库根下的扩展吊销列表（key_id / sha256）。
pub const REVOKE_FILE: &str = "revoked-extensions.json";
/// 封存根目录名（应用数据目录下，内容寻址、跨库共享）。
pub const SEAL_DIR_NAME: &str = ".ext_seal";

const MESSAGE_PREFIX: &[u8] = b"NEBULA-EXTENSION-V1\0";
const MESSAGE_PREFIX_V2: &[u8] = b"NEBULA-EXTENSION-V2\0";
const MAX_SIG_BYTES: u64 = 64 * 1024;
const MAX_KEY_BYTES: u64 = 16 * 1024;
const MAX_EXT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PUBLISHER_CHARS: usize = 64;
/// v2 文件列表条目上限：避免旁签被塞入海量条目拖慢每次加载。
const MAX_SIG_FILES: usize = 512;
/// v2 文件名长度上限（主流文件系统的单个文件名上限）。
const MAX_FILE_NAME_BYTES: usize = 255;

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

/// 扩展吊销列表：命中的签名密钥或文件哈希一律拒绝加载。
#[derive(Debug, Clone, Default)]
pub struct RevocationList {
    pub key_ids: BTreeSet<String>,
    pub sha256: BTreeSet<String>,
}

impl RevocationList {
    /// 从指定文件读取；文件不存在返回空列表（默认零影响）。
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(format!("读取扩展吊销列表失败（{}）：{e}", path.display()))
            }
        };
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("扩展吊销列表不是有效 JSON（{}）：{e}", path.display()))?;
        let obj = v
            .as_object()
            .ok_or_else(|| "扩展吊销列表格式错误：顶层应为对象".to_string())?;
        if obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0) != 1 {
            return Err("不支持的扩展吊销列表版本（需要 1）".to_string());
        }
        let mut out = Self::default();
        if let Some(list) = obj.get("key_ids") {
            let arr = list
                .as_array()
                .ok_or_else(|| "扩展吊销列表的 key_ids 应为数组".to_string())?;
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| "扩展吊销列表的 key_ids 只能包含字符串".to_string())?;
                let s = s.trim();
                if !s.is_empty() {
                    out.key_ids.insert(s.to_string());
                }
            }
        }
        if let Some(list) = obj.get("sha256") {
            let arr = list
                .as_array()
                .ok_or_else(|| "扩展吊销列表的 sha256 应为数组".to_string())?;
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| "扩展吊销列表的 sha256 只能包含字符串".to_string())?;
                let norm = normalize_sha256(s)
                    .ok_or_else(|| format!("扩展吊销列表的 sha256 格式错误：{s}"))?;
                out.sha256.insert(norm);
            }
        }
        Ok(out)
    }

    pub fn is_empty(&self) -> bool {
        self.key_ids.is_empty() && self.sha256.is_empty()
    }

    pub fn is_key_revoked(&self, key_id: &str) -> bool {
        self.key_ids.contains(key_id)
    }

    pub fn is_hash_revoked(&self, sha256: &str) -> bool {
        normalize_sha256(sha256)
            .map(|s| self.sha256.contains(&s))
            .unwrap_or(false)
    }

    /// 检查验签结果：密钥、主文件哈希、v2 任一依赖哈希命中即拒绝。
    pub fn check(&self, verified: &VerifiedExtension) -> Result<(), String> {
        if verified.unsigned {
            return Ok(());
        }
        if self.is_key_revoked(&verified.key_id) {
            return Err(format!(
                "扩展签名密钥已被吊销（key_id={}）：请换用受信任的新密钥签名",
                verified.key_id
            ));
        }
        if self.is_hash_revoked(&verified.sha256) {
            return Err(format!(
                "扩展内容已被吊销（sha256={}）：该版本存在已知风险，请升级后再加载",
                verified.sha256
            ));
        }
        for f in &verified.files {
            if self.is_hash_revoked(&f.sha256) {
                return Err(format!("扩展依赖已被吊销：{}（sha256={}）", f.path, f.sha256));
            }
        }
        Ok(())
    }
}

/// 归一化 sha256：接受带/不带 `sha256:` 前缀，输出小写前缀形式。
fn normalize_sha256(raw: &str) -> Option<String> {
    let t = raw.trim();
    let t = t.strip_prefix("sha256:").unwrap_or(t);
    if t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("sha256:{}", t.to_ascii_lowercase()))
}

/// 找到库根的吊销列表：优先 crate::settings::EXT_REVOKE_FILE，
/// 否则从库目录向上最多 5 层查找 revoked-extensions.json。
pub fn revoke_file_for(lib_dir: &Path) -> PathBuf {
    if let Some(custom) = crate::settings::EXT_REVOKE_FILE {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    for dir in lib_dir.ancestors().skip(1).take(5) {
        let candidate = dir.join(REVOKE_FILE);
        if candidate.is_file() {
            return candidate;
        }
    }
    lib_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join(REVOKE_FILE))
        .unwrap_or_else(|| lib_dir.join(REVOKE_FILE))
}

/// v2 签名覆盖的一个文件：同目录文件名 + 内容哈希。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedFile {
    pub path: String,
    pub sha256: String,
}

/// 扩展旁签文件内容。
#[derive(Debug, Clone)]
pub struct ExtensionSignature {
    pub publisher: String,
    pub key_id: String,
    pub sha256: String,
    /// v2 覆盖的文件列表（按路径排序，主文件必在列表内）；v1 为空。
    pub files: Vec<SignedFile>,
    signature: Vec<u8>,
}

impl ExtensionSignature {
    /// 格式版本：v2 一定把主文件列入 files，因此「files 非空」等价于 v2。
    pub fn version(&self) -> u8 {
        if self.files.is_empty() {
            1
        } else {
            2
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        if self.version() == 1 {
            return serde_json::json!({
                "format": SIG_FORMAT,
                "algorithm": ALG,
                "publisher": self.publisher,
                "key_id": self.key_id,
                "sha256": self.sha256,
                "signature": B64.encode(&self.signature),
            });
        }
        let files: Vec<serde_json::Value> = self
            .files
            .iter()
            .map(|f| serde_json::json!({ "path": f.path, "sha256": f.sha256 }))
            .collect();
        serde_json::json!({
            "format": SIG_FORMAT_V2,
            "algorithm": ALG,
            "publisher": self.publisher,
            "key_id": self.key_id,
            "sha256": self.sha256,
            "files": files,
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
    /// v2 签名覆盖的文件列表（path, sha256）；v1 与未签名为空。
    pub files: Vec<SignedFile>,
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

/// 为扩展文件生成 v1 旁签（只签主文件）；返回签名内容，调用方再用 write_signature 落盘。
pub fn sign_file(ext: &Path, key: &KeyPair) -> Result<ExtensionSignature, String> {
    let sha256 = file_sha256(ext)?;
    let message = signature_message(&key.publisher, &key.key_id, &sha256)?;
    let signature = key.sign_message(&message)?;
    Ok(ExtensionSignature {
        publisher: key.publisher.clone(),
        key_id: key.key_id.clone(),
        sha256,
        files: Vec::new(),
        signature,
    })
}

/// 为主文件与其旁加载依赖生成 v2 旁签。
///
/// 依赖必须是主文件所在目录内的普通文件（v2 的 files 只存同目录文件名），重复的依赖按文件名
/// 去重；签名消息覆盖按路径排序后的完整文件列表，因此改动、增删任一依赖都会验签失败。
pub fn sign_files(
    ext: &Path,
    deps: &[PathBuf],
    key: &KeyPair,
) -> Result<ExtensionSignature, String> {
    let main_name = plain_file_name(ext)?;
    let main_sha256 = file_sha256(ext)?;
    let ext_dir = canonical_dir_of(ext);
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    files.insert(main_name.clone(), main_sha256);
    for dep in deps {
        let name = plain_file_name(dep)?;
        if name == main_name {
            continue;
        }
        // 先算哈希：文件不存在或目录不可读时会在这里报错。
        let sha256 = file_sha256(dep)?;
        if canonical_dir_of(dep) != ext_dir {
            return Err(format!(
                "依赖文件必须与扩展主文件在同一目录：{}",
                dep.display()
            ));
        }
        if let Some(old) = files.insert(name.clone(), sha256.clone()) {
            if old != sha256 {
                return Err(format!("同一依赖文件出现多次且哈希不同：{name}"));
            }
        }
    }
    let files: Vec<SignedFile> = files
        .into_iter()
        .map(|(path, sha256)| SignedFile { path, sha256 })
        .collect();
    let sha256 = files
        .iter()
        .find(|f| f.path == main_name)
        .map(|f| f.sha256.clone())
        .ok_or_else(|| "签名列表缺少主文件".to_string())?;
    let message = signature_message_v2(&key.publisher, &key.key_id, &sha256, &files)?;
    let signature = key.sign_message(&message)?;
    Ok(ExtensionSignature {
        publisher: key.publisher.clone(),
        key_id: key.key_id.clone(),
        sha256,
        files,
        signature,
    })
}

/// 取路径的同目录文件名（v2 files 只允许这种形式）。
fn plain_file_name(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("文件名不是合法 UTF-8：{}", path.display()))?;
    if !is_plain_file_name(name) {
        return Err(format!("文件名不合法（只允许同目录文件名）：{name}"));
    }
    Ok(name.to_string())
}

/// 路径所在目录的规范化形式，用于判断两个文件是否同目录。
fn canonical_dir_of(path: &Path) -> PathBuf {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::canonicalize(&dir).unwrap_or(dir)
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
    let format = obj.get("format").and_then(|x| x.as_str()).unwrap_or("");
    let files = match format {
        SIG_FORMAT => {
            if obj.contains_key("files") {
                return Err(format!("{SIG_FORMAT} 签名不能包含 files 字段"));
            }
            Vec::new()
        }
        SIG_FORMAT_V2 => parse_signed_files(obj.get("files"))?,
        _ => {
            return Err(format!(
                "不支持的扩展签名格式（需要 {SIG_FORMAT} 或 {SIG_FORMAT_V2}）"
            ))
        }
    };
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
        files,
        signature: raw,
    })
}

/// 解析并校验 v2 的 files：非空、路径只能是同目录文件名、哈希格式正确、无重复。
///
/// 返回按路径排序的列表，与签名时的排序保持一致，验签消息才对得上。
fn parse_signed_files(value: Option<&serde_json::Value>) -> Result<Vec<SignedFile>, String> {
    let arr = value
        .and_then(|v| v.as_array())
        .ok_or_else(|| "v2 签名缺少 files 数组".to_string())?;
    if arr.is_empty() {
        return Err("v2 签名的 files 不能为空（至少包含主文件）".to_string());
    }
    if arr.len() > MAX_SIG_FILES {
        return Err(format!("v2 签名的文件过多（最多 {MAX_SIG_FILES} 个）"));
    }
    let mut out: Vec<SignedFile> = Vec::with_capacity(arr.len());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for item in arr {
        let o = item
            .as_object()
            .ok_or_else(|| "v2 签名的 files 条目应为对象".to_string())?;
        let path = o
            .get("path")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "v2 签名的文件缺少 path".to_string())?;
        if !is_plain_file_name(path) {
            return Err(format!(
                "v2 签名的文件路径不合法（只允许同目录文件名）：{path}"
            ));
        }
        let sha256 = o
            .get("sha256")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("v2 签名的文件 {path} 缺少 sha256"))?;
        if !is_sha256_ref(sha256) {
            return Err(format!(
                "v2 签名的文件 {path} 的 sha256 必须是 sha256:<64 位十六进制>"
            ));
        }
        if !seen.insert(path.to_string()) {
            return Err(format!("v2 签名的文件重复：{path}"));
        }
        out.push(SignedFile {
            path: path.to_string(),
            sha256: sha256.to_string(),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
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
    let message = if sig.version() == 2 {
        signature_message_v2(&sig.publisher, &sig.key_id, &sig.sha256, &sig.files)?
    } else {
        signature_message(&sig.publisher, &sig.key_id, &sig.sha256)?
    };
    let signature =
        Signature::from_slice(&sig.signature).map_err(|e| format!("扩展签名格式无效：{e}"))?;
    verifying
        .verify(&message, &signature)
        .map_err(|_| "扩展签名校验失败（密钥不匹配或文件被篡改）".to_string())?;
    let actual = file_sha256(ext)?;
    if sig.version() == 1 {
        if actual != sig.sha256 {
            return Err("扩展内容与签名不一致（文件可能被篡改）".to_string());
        }
    } else {
        let main_name = plain_file_name(ext)?;
        let main = sig
            .files
            .iter()
            .find(|f| f.path == main_name)
            .ok_or_else(|| {
                format!("扩展签名缺少主文件 {main_name}（v2 必须把主文件列入 files）")
            })?;
        if main.sha256 != sig.sha256 || actual != main.sha256 {
            return Err("扩展内容与签名不一致（文件可能被篡改）".to_string());
        }
        let dir = ext
            .parent()
            .ok_or_else(|| "无法确定扩展所在目录".to_string())?;
        for f in &sig.files {
            if f.path == main_name {
                continue;
            }
            let path = dir.join(&f.path);
            let meta = fs::metadata(&path)
                .map_err(|e| format!("扩展依赖缺失：{}（{}）：{e}", f.path, path.display()))?;
            if !meta.is_file() {
                return Err(format!("扩展依赖不是普通文件：{}", path.display()));
            }
            let got = file_sha256(&path)?;
            if got != f.sha256 {
                return Err(format!("扩展依赖与签名不一致（{} 可能被篡改）", f.path));
            }
        }
    }
    Ok(VerifiedExtension {
        publisher: sig.publisher,
        key_id: sig.key_id,
        sha256: actual,
        unsigned: false,
        files: sig.files,
    })
}

/// 扩展封存根目录：应用数据目录下的 `.ext_seal`。
///
/// 目录按内容哈希寻址，因此同一文件跨库共享、库升级也不会命中旧副本。
pub fn seal_root() -> PathBuf {
    crate::layout::app_dir_path().join(SEAL_DIR_NAME)
}

/// 把已验签的扩展主文件与签名列表内的依赖复制到 `dest_root/<sha256 前 2>/<完整 sha256>/`。
///
/// 只复制签名列表内的文件（v1 没有列表，视为只含主文件）；目录已存在时复用其中哈希一致的文件。
/// 返回封存目录内主文件的路径，调用方直接加载它。Unix 下文件权限 0600、封存目录 0700。
pub fn seal_extension(
    ext: &Path,
    verified: &VerifiedExtension,
    dest_root: &Path,
) -> Result<PathBuf, String> {
    if verified.unsigned {
        return Err("未签名扩展不封存（EXT_ALLOW_UNSIGNED 时按原路径加载）".to_string());
    }
    let main_name = plain_file_name(ext)?;
    let entries: Vec<SignedFile> = if verified.files.is_empty() {
        vec![SignedFile {
            path: main_name.clone(),
            sha256: verified.sha256.clone(),
        }]
    } else {
        verified.files.clone()
    };
    let main = entries
        .iter()
        .find(|f| f.path == main_name)
        .ok_or_else(|| format!("签名列表缺少主文件 {main_name}，不能封存"))?;
    if main.sha256 != verified.sha256 {
        return Err("签名列表的主文件哈希与验签结果不一致".to_string());
    }
    let src_dir = ext
        .parent()
        .ok_or_else(|| "无法确定扩展所在目录".to_string())?;
    let dir = sealed_dir(dest_root, &verified.sha256)?;
    create_sealed_dir(&dir)?;
    for f in &entries {
        if !is_plain_file_name(&f.path) {
            return Err(format!("签名列表包含非法路径：{}", f.path));
        }
        let src = src_dir.join(&f.path);
        let dst = dir.join(&f.path);
        // 复制前复核源文件：验签到复制之间的替换必须被发现。
        let actual = file_sha256(&src)?;
        if actual != f.sha256 {
            return Err(format!("扩展依赖与签名不一致（{} 可能被篡改）", f.path));
        }
        copy_sealed(&src, &dst, &f.sha256)?;
    }
    let sealed = dir.join(&main_name);
    // 加载前再次校验封存文件哈希，确认写入完整。
    let got = file_sha256(&sealed)?;
    if got != verified.sha256 {
        return Err(format!("封存文件校验失败：{}", sealed.display()));
    }
    Ok(sealed)
}

/// 封存目录：`<dest_root>/<sha256 前 2 位>/<完整 64 位十六进制>`。
fn sealed_dir(dest_root: &Path, sha256: &str) -> Result<PathBuf, String> {
    let hex = sha256
        .strip_prefix("sha256:")
        .ok_or_else(|| "封存需要 sha256:<64 位十六进制>".to_string())?;
    if hex.len() != 64 || !is_lower_hex(hex) {
        return Err("封存需要 sha256:<64 位十六进制>".to_string());
    }
    Ok(dest_root.join(&hex[..2]).join(hex))
}

/// 创建封存目录，Unix 下收紧为 0700。
fn create_sealed_dir(dir: &Path) -> Result<(), String> {
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(2);
    if let Some(parent) = dir.parent() {
        dirs.push(parent.to_path_buf());
    }
    dirs.push(dir.to_path_buf());
    for d in dirs {
        fs::create_dir_all(&d).map_err(|e| format!("创建封存目录失败（{}）：{e}", d.display()))?;
        restrict_dir(&d)?;
    }
    Ok(())
}

/// 把源文件复制进封存目录（Unix 0600）；目标已存在且哈希一致时直接复用。
fn copy_sealed(src: &Path, dst: &Path, expect: &str) -> Result<(), String> {
    if let Ok(md) = fs::symlink_metadata(dst) {
        if md.file_type().is_symlink() {
            return Err(format!("封存目标是符号链接，拒绝写入：{}", dst.display()));
        }
        if md.is_file() && file_sha256(dst).map(|h| h == expect).unwrap_or(false) {
            return Ok(());
        }
    }
    let parent = dst
        .parent()
        .ok_or_else(|| format!("封存路径没有父目录：{}", dst.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("创建封存目录失败（{}）：{e}", parent.display()))?;
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(
        ".{name}.nebula-seal-{}-{}",
        std::process::id(),
        seal_seq()
    ));
    let result = (|| -> std::io::Result<()> {
        fs::copy(src, &tmp)?;
        // fs::copy 会带上源文件权限，先收紧再落位，避免出现宽权限窗口。
        restrict_file(&tmp).map_err(std::io::Error::other)?;
        let f = fs::OpenOptions::new().write(true).open(&tmp)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, dst)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "封存扩展文件失败（{} → {}）：{e}",
            src.display(),
            dst.display()
        ));
    }
    Ok(())
}

/// 封存临时文件名序号（进程内唯一）。
fn seal_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

#[cfg(unix)]
fn restrict_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("设置封存目录权限失败（{}）：{e}", dir.display()))
}

#[cfg(not(unix))]
fn restrict_dir(_dir: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn restrict_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("设置封存文件权限失败（{}）：{e}", path.display()))
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// 原生扩展加载前的强制校验。
///
/// - 有 .sig：必须验签成功，即使同时打开了 ALLOW_UNSIGNED。
/// - 无 .sig：只有 crate::settings::EXT_ALLOW_UNSIGNED 为 true 才放行。
pub fn verify_native_extension(ext: &Path, lib_dir: &Path) -> Result<VerifiedExtension, String> {
    verify_native_extension_with(ext, lib_dir, crate::settings::EXT_ALLOW_UNSIGNED)
}

/// 扩展宿主侧的强制校验：始终要求签名，且检查吊销列表。
///
/// 宿主进程不读取 EXT_ALLOW_UNSIGNED，任何未签名扩展都在这里被拒绝；
/// 主进程启用宿主模式后也没有进程内回退路径。
pub fn verify_native_extension_strict(
    ext: &Path,
    lib_dir: &Path,
) -> Result<VerifiedExtension, String> {
    verify_native_extension_with(ext, lib_dir, false)
}

fn verify_native_extension_with(
    ext: &Path,
    lib_dir: &Path,
    allow_unsigned_ext: bool,
) -> Result<VerifiedExtension, String> {
    let sig_path = signature_path(ext);
    // 用 symlink_metadata 判断“存在”：断链的 .sig 不能被当成未签名绕过。
    if std::fs::symlink_metadata(&sig_path).is_err() {
        if allow_unsigned_ext {
            return Ok(VerifiedExtension {
                publisher: String::new(),
                key_id: String::new(),
                sha256: file_sha256(ext).unwrap_or_default(),
                unsigned: true,
                files: Vec::new(),
            });
        }
        return Err(format!(
            "扩展未签名：{}（缺少 {}）；请用 nebula-cli ext-sign 签名，或在 settings.rs 打开 EXT_ALLOW_UNSIGNED",
            ext.display(),
            sig_path.display()
        ));
    }
    let trust_file = trust_file_for(lib_dir);
    let trust = TrustStore::load_file(&trust_file)?;
    let verified = verify_file(ext, &trust, None)
        .map_err(|e| format!("{e}（可信密钥文件：{}）", trust_file.display()))?;
    // 吊销列表缺失时为空集合：已有部署不受影响，运维可随时追加。
    let revoke_file = revoke_file_for(lib_dir);
    let revoked = RevocationList::load(&revoke_file)?;
    revoked
        .check(&verified)
        .map_err(|e| format!("{e}（吊销列表：{}）", revoke_file.display()))?;
    Ok(verified)
}

/// 找到库根的可信密钥文件：优先 crate::settings::EXT_TRUST_FILE，
/// 否则从库目录向上最多 5 层查找 trusted-keys.json。
pub fn trust_file_for(lib_dir: &Path) -> PathBuf {
    if let Some(custom) = crate::settings::EXT_TRUST_FILE {
        if !custom.trim().is_empty() {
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

fn signature_message(publisher: &str, key_id: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let mut out = MESSAGE_PREFIX.to_vec();
    for field in [publisher, key_id, sha256] {
        push_len_field(&mut out, field)?;
    }
    Ok(out)
}

/// v2 签名消息：前缀 + publisher/key_id/主文件哈希 + 排序后的 (path, sha256) 列表。
///
/// 列表按路径排序后逐个长度前缀写入，避免「只签主文件」和列表重排被当成等价。
fn signature_message_v2(
    publisher: &str,
    key_id: &str,
    sha256: &str,
    files: &[SignedFile],
) -> Result<Vec<u8>, String> {
    let mut out = MESSAGE_PREFIX_V2.to_vec();
    for field in [publisher, key_id, sha256] {
        push_len_field(&mut out, field)?;
    }
    let mut sorted: Vec<&SignedFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let count = u64::try_from(sorted.len()).map_err(|_| "签名文件列表过长".to_string())?;
    out.extend(count.to_be_bytes());
    for f in sorted {
        push_len_field(&mut out, &f.path)?;
        push_len_field(&mut out, &f.sha256)?;
    }
    Ok(out)
}

/// 写入一个长度前缀（u64 大端）+ 原始字节的字段。
fn push_len_field(out: &mut Vec<u8>, field: &str) -> Result<(), String> {
    let len = u64::try_from(field.len()).map_err(|_| "签名字段过长".to_string())?;
    out.extend(len.to_be_bytes());
    out.extend(field.as_bytes());
    Ok(())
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
    s.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && is_lower_hex(h))
}

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// v2 files 的路径规则：只允许同目录文件名。
///
/// 拒绝目录分隔符、盘符/备用数据流（`:`）、`.`/`..`、控制字符，以及 Windows 会静默裁掉的
/// 结尾点和空格——否则签的名字和实际加载的文件可能不是同一个。
fn is_plain_file_name(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_FILE_NAME_BYTES || s == "." || s == ".." {
        return false;
    }
    if s.contains('/') || s.contains('\\') || s.contains(':') {
        return false;
    }
    if s.chars().any(|c| c.is_control()) {
        return false;
    }
    !(s.ends_with('.') || s.ends_with(' '))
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
        let root = temp_dir("unsigned");
        let lib_dir = root.join("alice").join("demo");
        fs::create_dir_all(&lib_dir).unwrap();
        let ext = lib_dir.join("demo.dll");
        write(&ext, b"unsigned");
        let err = verify_native_extension_with(&ext, &lib_dir, false).unwrap_err();
        assert!(err.contains("扩展未签名"), "{err}");
        let verified = verify_native_extension_with(&ext, &lib_dir, true).unwrap();
        assert!(verified.unsigned);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loader_rejects_unsigned_native_extension() {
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
