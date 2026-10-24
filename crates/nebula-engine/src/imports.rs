//! 词库编译期文件引入与资源加载：`$引入` / `//@资源` / `//@一次性资源`。
//!
//! 含 AES-GCM 加解密与词库编译缓存（`private/.dic_cache`）。
//!
//! 降级项见各函数注释，主要：
//!   - 工作目录/应用数据目录统一取进程当前工作目录，因此 `private/` 相对进程工作目录解析。
//!   - 缓存/编译产物原为 gob 序列化，这里改用等价语义的 JSON 序列化（`Value::Bytes` 承载）；
//!     `//@资源` 的 `.n` 编译产物经 JSON 往返后 `Bytes` 会退化为 base64 字符串。
//!   - 本模块不负责运行 `runCompileChecks`（词条静态检查在别处完成）。
//!   - 诊断的 `line` 由调用方（parser）传入；本模块内部产生的诊断行号填 0。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use aes::cipher::consts::U12;
use aes::cipher::KeyInit;
use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, Aes256Gcm};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::error::{EngineError, Result};
use crate::model::{BuildDic, BuildValue, BuildWarning, DicClass, NasFunc};
use crate::value::{Val, Value};

// ===================== 常量 =====================

/// 单次引入/资源读取的文件大小上限（字节）：64 MiB。
pub const MAX_IMPORT_FILE_SIZE: u64 = 64 << 20;
/// 引入链最大嵌套层数。
pub const MAX_IMPORT_DEPTH: usize = 64;
/// 目录形式引入单次加载的文件数量上限。
pub const MAX_IMPORT_FILE_COUNT: usize = 1024;
/// 私有目录名（引入与编译期资源的唯一来源，相对应用数据目录）。
pub const PRIVATE_DIR_NAME: &str = "private";
/// 词库编译缓存格式版本（18：中间件只由文件头部承载，头部词条改用 `@头部` 触发词）。
const DIC_CACHE_VERSION: i64 = 18;

// ===================== 词库解密密钥 =====================

/// 全局词库解密密钥。为空时解密必然失败，加密词库经 `$引入`
/// 会被当作普通文本处理。宿主应在加载词库前调用 [`set_dic_key`] 注入。
static DICT_KEY: LazyLock<Mutex<Vec<u8>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 设置词库解密密钥。
pub fn set_dic_key(key: &[u8]) {
    *DICT_KEY.lock().unwrap() = key.to_vec();
}

/// 读取当前词库解密密钥。
pub fn dic_key() -> Vec<u8> {
    DICT_KEY.lock().unwrap().clone()
}

// ===================== AES-GCM =====================

/// AES-192 GCM（aes-gcm 未直接导出该别名）。
type Aes192Gcm = aes_gcm::AesGcm<aes::Aes192, U12>;

/// AES-GCM 解密：base64(nonce||ciphertext||tag)。
pub fn decrypt_dic(text: &str, key: &[u8]) -> Result<String> {
    let data =
        crate::util::base64_decode(text).ok_or_else(|| EngineError::new("密文 base64 解码失败"))?;
    if data.len() < 12 {
        return Err(EngineError::new("ciphertext too short"));
    }
    let (nonce, body) = data.split_at(12);
    let n = aes_gcm::Nonce::<U12>::from_slice(nonce);
    let pt = decrypt_aes_gcm(key, n, body)?;
    Ok(String::from_utf8_lossy(&pt).into_owned())
}

fn decrypt_aes_gcm(key: &[u8], nonce: &aes_gcm::Nonce<U12>, body: &[u8]) -> Result<Vec<u8>> {
    let out = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .decrypt(nonce, body),
        n => {
            return Err(EngineError::new(format!(
                "AES密钥长度必须为16/24/32字节，实际{}",
                n
            )))
        }
    };
    out.map_err(|e| EngineError::new(format!("GCM 解密失败：{}", e)))
}

/// AES-GCM 加密：输出 base64(nonce||ciphertext||tag)。
pub fn encrypt_dic(plaintext: &str, key: &[u8]) -> Result<String> {
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let n = aes_gcm::Nonce::<U12>::from_slice(&nonce);
    let ct = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| EngineError::new("AES密钥长度错误"))?
            .encrypt(n, plaintext.as_bytes()),
        n => {
            return Err(EngineError::new(format!(
                "AES密钥长度必须为16/24/32字节，实际{}",
                n
            )))
        }
    }
    .map_err(|e| EngineError::new(format!("GCM 加密失败：{}", e)))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(crate::util::base64_encode(&out))
}

/// sha256 十六进制摘要。
pub fn dic_hash_bytes(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let out = Sha256::digest(b);
    let mut s = String::with_capacity(out.len() * 2);
    for byte in out.iter() {
        s.push(HEX[(byte >> 4) as usize] as char);
        s.push(HEX[(byte & 0xf) as usize] as char);
    }
    s
}

/// 字符串 sha256 十六进制摘要。
pub fn dic_hash(s: &str) -> String {
    dic_hash_bytes(s.as_bytes())
}

// ===================== 路径工具 =====================

fn to_slash(p: &str) -> String {
    p.replace('\\', "/")
}

fn current_dir_path() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// 把可能是绝对路径的词库路径归一为「相对应用数据目录」的形式。
///
/// 词库路径的约定是相对应用数据目录（如 `private/x.n`），但宿主 / 编译检查可能以
/// 绝对路径载入词库；此时相对引入（如 `$引入 ./工具.n$`）若原样拼出绝对路径会被越界校验拒绝。
/// 故先尝试：位于应用数据目录之下的绝对路径 → 还原为相对形式；否则原样返回。
fn to_app_rel(dic_path: &str) -> String {
    let p = to_slash(dic_path);
    if !(Path::new(dic_path).is_absolute() || has_drive_prefix(dic_path)) {
        return p;
    }
    let base = normalize_abs(&crate::layout::app_dir_path());
    let rel = rel_from(&base, Path::new(dic_path));
    if rel.as_os_str().is_empty() || rel.components().any(|c| matches!(c, Component::ParentDir)) {
        return p;
    }
    to_slash(&rel.to_string_lossy())
}

/// 词法规范化：转绝对路径并消解 `.` / `..`（不解析符号链接，等价 `filepath.Abs`+`Clean`）。
pub(crate) fn normalize_abs(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        match current_dir_path() {
            Some(c) => c.join(p),
            None => p.to_path_buf(),
        }
    };
    let mut prefix: Option<std::ffi::OsString> = None;
    let mut root = false;
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(pfx) => prefix = Some(pfx.as_os_str().to_os_string()),
            Component::RootDir => root = true,
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(s) => stack.push(s.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(pfx) = prefix {
        out.push(pfx);
    }
    if root {
        out.push(Component::RootDir.as_os_str());
    }
    for s in stack {
        out.push(s);
    }
    out
}

/// 词法相对路径（等价 `filepath.Rel`，不解析符号链接）。
pub(crate) fn rel_from(root: &Path, target: &Path) -> PathBuf {
    let root = normalize_abs(root);
    let target = normalize_abs(target);
    let rc: Vec<std::ffi::OsString> = root
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let tc: Vec<std::ffi::OsString> = target
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let mut common = 0;
    while common < rc.len() && common < tc.len() && rc[common] == tc[common] {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..rc.len() {
        out.push("..");
    }
    for c in &tc[common..] {
        out.push(c);
    }
    out
}

/// 判断 `target` 是否位于 `root` 之内（含 root 本身）。
pub fn is_within(root: &Path, target: &Path) -> bool {
    let rel = rel_from(root, target);
    if rel.as_os_str().is_empty() {
        return true;
    }
    for comp in rel.components() {
        if matches!(comp, Component::ParentDir) {
            return false;
        }
    }
    true
}

/// 逐个分量检查 `target`（须位于 `root` 内）路径上是否存在重解析点
/// （符号链接 / 目录联接等）。
fn path_has_reparse_point(root: &Path, target: &Path) -> Result<bool> {
    let rel = rel_from(root, target);
    if rel.as_os_str().is_empty() {
        return Ok(false);
    }
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => cur.push(s),
            _ => continue,
        }
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    return Ok(true);
                }
            }
            // 不存在的分量视为正常终止（后续读取会失败，不构成越界）。
            Err(_) => return Ok(false),
        }
    }
    Ok(false)
}

/// 引入目标（相对应用数据目录，如 `private/x.n`）的绝对路径。
/// 应用数据目录由宿主下发（`layout::set_app_dir`），未下发时为进程当前工作目录。
fn import_target_abs(rel_path: &str) -> PathBuf {
    let base = crate::layout::app_dir_path();
    normalize_abs(&base.join(rel_path))
}

/// 绝对路径 / 相对应用数据目录的路径 → 「相对应用数据目录」的正斜杠路径。
/// 不在应用数据目录之内时返回 `None`。
pub fn app_rel_path(path: &str) -> Option<String> {
    let base = normalize_abs(&crate::layout::app_dir_path());
    let abs = import_target_abs(path);
    let rel = to_slash(&rel_from(&base, &abs).to_string_lossy());
    if rel.is_empty() || rel == "." || rel == ".." || rel.starts_with("../") {
        return None;
    }
    Some(rel)
}

/// 内嵌库种子内容（`pkg/<库名>/<相对路径>`，见 [`register_lib_packages`]）。
///
/// 库目录没落到磁盘（内置库不再释放到本地）时，词库 / 资源读取按此回退（内容取自内存）。
fn seed_content(name: &str) -> Option<String> {
    let rel = app_rel_path(name)?;
    if !rel.starts_with(&format!("{}/", crate::layout::PACKAGE_DIR_NAME)) {
        return None;
    }
    resource_dic(&rel)
}

/// 读取应用数据目录下的文件字节：**磁盘优先**，缺失时回退内嵌库种子（不落盘）。
pub fn read_app_bytes(path: &str) -> Option<Vec<u8>> {
    if let Ok(b) = fs::read(import_target_abs(path)) {
        return Some(b);
    }
    seed_content(path).map(|s| s.into_bytes())
}

/// 读取应用数据目录下的文本文件（磁盘优先，缺失时回退内嵌库种子）。
pub fn read_app_text(path: &str) -> Option<String> {
    read_app_bytes(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 应用数据目录下的文件是否存在（磁盘优先，其次内嵌库种子）。
fn app_file_exists(path: &str) -> bool {
    import_target_abs(path).is_file() || seed_content(path).is_some()
}

/// 按 `/` 拼接并消解 `.` / `..`，统一正斜杠。
fn path_join(a: &str, b: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for part in a.split('/').chain(b.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    segs.join("/")
}

/// 判断路径是否以 Windows 盘符前缀开头（如 `C:`）。
fn has_drive_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    if b.len() < 2 || b[1] != b':' {
        return false;
    }
    b[0].is_ascii_alphabetic()
}

/// 判断单个路径分量是否为目录回退（`..`）。
fn is_parent_traversal(seg: &str) -> bool {
    if seg == ".." {
        return true;
    }
    if seg.trim_matches([' ', '.']).is_empty() && seg.matches('.').count() >= 2 {
        return true;
    }
    seg.trim_end_matches(' ') == ".."
}

/// 判断单个路径分量是否为 Windows 保留设备名。
fn is_windows_reserved_name(seg: &str) -> bool {
    let name = match seg.find('.') {
        Some(i) => &seg[..i],
        None => seg,
    };
    let name = name.trim().to_ascii_uppercase();
    if matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    name.len() == 4
        && (name.starts_with("COM") || name.starts_with("LPT"))
        && name.as_bytes()[3].is_ascii_digit()
}

/// 校验编译期文件读取指令的目标路径。
pub fn validate_import_target(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    let p = trimmed.strip_suffix("/*").unwrap_or(trimmed);
    if p.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", raw)));
    }
    if Path::new(p).is_absolute()
        || has_drive_prefix(p)
        || p.starts_with('/')
        || p.starts_with('\\')
    {
        return Err(EngineError::new(format!("禁止绝对路径或跨区路径：{}", raw)));
    }
    let p = to_slash(p);
    for seg in p.split('/') {
        if is_parent_traversal(seg) {
            return Err(EngineError::new(format!("禁止目录回退（..）：{}", raw)));
        }
        if seg.contains(':') {
            return Err(EngineError::new(format!("禁止包含冒号的路径分量：{}", raw)));
        }
        if is_windows_reserved_name(seg.trim_end_matches([' ', '.'])) {
            return Err(EngineError::new(format!(
                "禁止 Windows 保留设备名：{}",
                raw
            )));
        }
    }
    Ok(())
}

/// 校验目标确实位于本次编译允许的私有目录之内。
///
/// 例外：与私有目录同级的两个目录里的词库同样允许被引入
/// —— 库目录 `package`（`$引入 <库名>$` 的库入口及其库内相对引入）与全局库目录 `lib`
/// （见 [`PACKAGE_DIR_NAME`](crate::layout::PACKAGE_DIR_NAME) / [`LIB_DIR_NAME`](crate::layout::LIB_DIR_NAME)）。
pub fn ensure_within_private(rel_path: &str, private_rel: &str) -> Result<()> {
    if Path::new(rel_path).is_absolute() || has_drive_prefix(rel_path) {
        return Err(EngineError::new(format!("禁止绝对路径：{}", rel_path)));
    }
    let base = crate::layout::app_dir_path();
    let abs_base = normalize_abs(&base);
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        private_rel.to_string()
    };
    let root = normalize_abs(&abs_base.join(Path::new(&to_slash(&private_rel))));
    let abs_target = import_target_abs(rel_path);
    if !is_within(&root, &abs_target) {
        for dir in [crate::layout::PACKAGE_DIR_NAME, crate::layout::LIB_DIR_NAME] {
            let shared = normalize_abs(&abs_base.join(Path::new(dir)));
            if is_within(&shared, &abs_target) {
                if path_has_reparse_point(&shared, &abs_target)? {
                    return Err(EngineError::new(format!(
                        "引入目标经符号链接/目录联接越界：{}",
                        rel_path
                    )));
                }
                return Ok(());
            }
        }
        return Err(EngineError::new(format!(
            "引入目标越界（须在私有目录内）：{}",
            rel_path
        )));
    }
    if path_has_reparse_point(&root, &abs_target)? {
        return Err(EngineError::new(format!(
            "引入目标经符号链接/目录联接越界：{}",
            rel_path
        )));
    }
    Ok(())
}

/// 读取前校验文件大小上限（文件不存在交由后续读取处理）。
pub fn check_import_file_size(rel_path: &str) -> Result<()> {
    let p = import_target_abs(rel_path);
    let md = match fs::metadata(&p) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    if md.is_dir() {
        return Err(EngineError::new(format!(
            "引入目标是目录，非文件：{}",
            rel_path
        )));
    }
    if md.len() > MAX_IMPORT_FILE_SIZE {
        return Err(EngineError::new(format!(
            "引入文件超过大小上限（{} 字节）：{}",
            MAX_IMPORT_FILE_SIZE, rel_path
        )));
    }
    Ok(())
}

/// 将 `$引入` 目标或顶层词库路径规范化为统一的文件路径（`<私有目录>/xxx.n`）。
pub fn import_file_path(name: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        private_rel.to_string()
    };
    let name = to_slash(name);
    let prefix = format!("{}/", to_slash(&private_rel));
    let mut name = if name.starts_with(&prefix) {
        name
    } else {
        path_join(&private_rel, &name)
    };
    if !name.ends_with(".n") {
        name.push_str(".n");
    }
    name
}

/// 解析 `$引入` 目标的「相对应用数据目录」文件路径：
///   - `@/xxx`：以**私有目录**为根（显式指定 private，如 `@/lib/x.n` → `private/lib/x.n`）；
///   - 其它：相对**当前词库文件所在目录**（`dic_path` 的父目录）。
///
/// `dic_path` 无目录部分（裸文件名）时回退到私有目录，保持裸词库名可用的旧行为。
pub fn resolve_import_path(dic_path: &str, target: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        to_slash(private_rel)
    };
    let target = to_slash(target);
    if let Some(rest) = target.strip_prefix("@/") {
        return path_join(&private_rel, rest);
    }
    let dic = to_app_rel(dic_path);
    let dir = match dic.rfind('/') {
        Some(i) => dic[..i].to_string(),
        None => String::new(),
    };
    if dir.is_empty() {
        path_join(&private_rel, &target)
    } else {
        path_join(&dir, &target)
    }
}

// ===================== 词库文件读取 =====================

struct DicFileContent {
    lines: Vec<String>,
    raw: Vec<u8>,
    encrypted: bool,
}

/// 读取词库文件内容：单行密文则整块解密后重新切分。
///
/// 磁盘优先；文件不在磁盘上时回退插件内嵌的库种子（`pkg/<库名>/<相对路径>`，不落盘）。
fn read_dic_file_content(file_path: &str) -> Result<DicFileContent> {
    check_import_file_size(file_path)?;
    let data = read_app_bytes(file_path)
        .ok_or_else(|| EngineError::new(format!("词库文件读取失败：{}", file_path)))?;
    let mut lines = crate::util::split_lines(&data);
    let mut raw = data;
    let mut encrypted = false;
    if lines.len() == 1 {
        let key = dic_key();
        if let Ok(plain) = decrypt_dic(&crate::util::remove_comments(&lines[0]), &key) {
            lines = plain.split('\n').map(|s| s.to_string()).collect();
            raw = plain.into_bytes();
            encrypted = true;
        }
    }
    Ok(DicFileContent {
        lines,
        raw,
        encrypted,
    })
}

/// 目录内文件列表（仅文件，按文件名排序）。
fn list_dir_files(dir: &Path) -> Result<Vec<String>> {
    let mut v: Vec<String> = Vec::new();
    for e in fs::read_dir(dir).map_err(|e| EngineError::new(e.to_string()))? {
        let e = e.map_err(|e| EngineError::new(e.to_string()))?;
        if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            v.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    v.sort();
    Ok(v)
}

/// 目录引入的入口文件（参考 Node.js 的目录入口）：`main.n` 优先，缺失回退 `index.n`。
///
/// 磁盘优先；目录不在磁盘上时按内嵌库种子判断（`pkg/<库名>/main.n` 等，不落盘）。
fn dir_entry_file(dir: &str) -> Option<String> {
    for entry in ["main.n", "index.n"] {
        let p = path_join(dir, entry);
        if app_file_exists(&p) {
            return Some(p);
        }
    }
    None
}

/// 内嵌库种子目录下的直接子文件（不含子目录），按名排序。
fn seed_dir_files(dir: &str) -> Vec<String> {
    let Some(rel) = app_rel_path(dir) else {
        return Vec::new();
    };
    let prefix = format!("{}/", rel);
    let mut out: Vec<String> = resource_dic_names(&rel)
        .into_iter()
        .filter_map(|k| k.strip_prefix(&prefix).map(|s| s.to_string()))
        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
        .collect();
    out.sort();
    out
}

/// 裸库名（**纯名字**）：不含扩展名、不含目录部分、不带 `@`、不含通配。
///
/// `$引入 MyLib$` → `Some("MyLib")`，按「先当前词库同目录、再 `package/`」查找（`lib/` 自动并入、不参与）；
/// 而指定词库文件 / 路径 / 资源写法一律不是裸库名：
/// `$引入 MyLib.n$`（带扩展名）/ `$引入 @/x$` / `$引入 dic/*$` / `$引入 ../x$` → `None`。
pub(crate) fn bare_lib_name(target: &str) -> Option<String> {
    let t = target.trim();
    if t.starts_with('@') {
        return None;
    }
    let t = to_slash(t);
    if t.contains('/') || t.contains('\\') || t.contains('*') || t.ends_with(".n") {
        return None;
    }
    if t.is_empty() {
        return None;
    }
    Some(t)
}

/// Python 式「包/子包」绝对导入的库根候选：目标含 `/`（如 `QQ官方机器人/用户端`）且不是 `@/`、
/// 也不是已带 `pkg/` 前缀时，返回 `pkg/<目标>.n`；调用方再按文件 / 目录入口解析。
///
/// 仅作为「当前执行词库目录未命中」后的回退，故普通同目录相对引入不受影响。
fn pkg_subpackage_path(target: &str) -> Option<String> {
    let t = to_slash(target.trim());
    if t.starts_with('@') || t.starts_with("pkg/") || !t.contains('/') || t.ends_with("/*") {
        return None;
    }
    let t = t.trim_start_matches("./");
    if t.is_empty() {
        return None;
    }
    let mut p = path_join(crate::layout::PACKAGE_DIR_NAME, t);
    if !p.ends_with(".n") {
        p.push_str(".n");
    }
    Some(p)
}

/// 库尚未落到磁盘时（内置库不再释放到本地、或用户删除了库目录），
/// 库种子由插件 `init` 经 [`register_lib_packages`]（或 [`register_lib_seed_src`]）登记（库名 = 子目录名 / 插件名），
/// `$引入 <库名>$` 直接从内存种子解析（见 [`read_app_bytes`] / [`seed_content`]），**不写盘**。

// ===================== 已引入的库（供「库管理」登记菜单 / 路由 / 接口） =====================

/// 已引入的库：`(库名, 入口词库绝对路径)`，按首次引入顺序（进程级）。
///
/// 库不像其它目录那样自动加载：**只有被 `$引入 <库名>$` 后才生效**。这里记录引入过的库，
/// 供加载器在启动后按库入口的 `[函数]词库信息` 登记 菜单 / 路由 / 接口。
static IMPORTED_LIBS: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String)>>> =
    std::sync::OnceLock::new();

fn imported_libs_slot() -> &'static std::sync::Mutex<Vec<(String, String)>> {
    IMPORTED_LIBS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 已引入的库（`(库名, 入口词库绝对路径)`，按首次引入顺序）。
pub fn imported_libs() -> Vec<(String, String)> {
    imported_libs_slot()
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

/// 清空「已引入的库」记录（重载 / 测试用）。
pub fn clear_imported_libs() {
    if let Ok(mut v) = imported_libs_slot().lock() {
        v.clear();
    }
}

fn record_imported_lib(name: &str, entry: &str) {
    if let Ok(mut v) = imported_libs_slot().lock() {
        if v.iter().any(|(n, _)| n == name) {
            return;
        }
        v.push((name.to_string(), entry.to_string()));
    }
}

/// 库入口带进来的生命周期词条改名：`初始化` → `库初始化::<库名>`、
/// 头部代码（`@头部`）→ `库初始化::<库名>::中间件`。
///
/// 这样库自己的 `初始化` 不会覆盖引入方的 `初始化`，且引入方首次执行时各跑一次
/// （见 `runner::run_init_once`）；库内其余函数 / 类照常并入。
fn transform_lib_entry(pkg: &mut BuildValue, lib_name: &str) {
    let Some(list) = pkg.dic_funcs.get_mut("函数") else {
        return;
    };
    for e in list.iter_mut() {
        let renamed = if e.trigger == crate::model::INIT_TRIGGER {
            Some(format!("{}{}", crate::model::LIB_INIT_PREFIX, lib_name))
        } else if e.trigger == crate::model::HEADER_TRIGGER {
            Some(format!(
                "{}{}{}",
                crate::model::LIB_INIT_PREFIX,
                lib_name,
                crate::model::LIB_INIT_MIDDLEWARE_SUFFIX
            ))
        } else {
            None
        };
        if let Some(trigger) = renamed {
            let mut nd = (**e).clone();
            nd.trigger = trigger;
            *e = Arc::new(nd);
        }
    }
}

/// 给「库带来的全部词条」打上 `owner = Some(库名)`：遍历 `dic_funcs` 的**所有类别**
/// （`函数` / `公开函数` / `内部` / `函数:类` / …）以及 `class` 下每个类的 `dic_funcs`（类方法）。
///
/// 在**合并进引入方之前**对库那一次的编译结果调用（见 [`ImportStack::load_import`]）——
/// 此时 `z` 里只有库的条目，语义清晰、不会误伤引入方自身条目。运行时 `$名$` 解析据 owner
/// 过滤私有全局函数（见 `interp::run_func_indexed`）。
pub fn mark_owner(v: &mut BuildValue, lib_name: &str) {
    let owner: Arc<str> = Arc::from(lib_name);
    let retag = |list: &mut Vec<Arc<BuildDic>>| {
        for e in list.iter_mut() {
            let mut nd = (**e).clone();
            nd.owner = Some(owner.clone());
            *e = Arc::new(nd);
        }
    };
    for list in v.dic_funcs.values_mut() {
        retag(list);
    }
    for class in v.class.values_mut() {
        let mut funcs = (*class.dic_funcs).clone();
        for list in funcs.values_mut() {
            retag(list);
        }
        *class = Arc::new(DicClass {
            local_value: class.local_value.clone(),
            dic_funcs: Arc::new(funcs),
            fn_map: class.fn_map.clone(),
        });
    }
}

/// 撞名编译告警：显式 `$引入 <库名>$` 带入的**私有全局函数**（`[函数]X`，`private` 且
/// `owner` 非空）若与引入方自身（`owner = None`）的同名 `函数` / `公开函数` 冲突。
///
/// 私有全局函数运行时按 owner 过滤、不外泄，故 `$同名$` 命中的是引入方自身的定义，
/// 这里给出一条 warning 提示用户注意（只报「库私有 vs 引入方自身」，不报库内部自身同名）。
pub fn lib_private_conflict_warnings(
    dic_funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    file: &str,
) -> Vec<BuildWarning> {
    let name_of = |t: &str| match t.rfind("->") {
        Some(i) => t[..i].to_string(),
        None => t.to_string(),
    };
    // 引入方自身（owner=None）在 函数 / 公开函数 里的名字集合。
    let mut own: HashSet<String> = HashSet::new();
    for cat in ["函数", "公开函数"] {
        if let Some(list) = dic_funcs.get(cat) {
            for e in list {
                if e.owner.is_none() {
                    own.insert(name_of(&e.trigger));
                }
            }
        }
    }
    let mut ws = Vec::new();
    if let Some(list) = dic_funcs.get("函数") {
        for e in list {
            if !e.private {
                continue;
            }
            let Some(owner) = e.owner.as_deref() else {
                continue;
            };
            let n = name_of(&e.trigger);
            if own.contains(&n) {
                ws.push(BuildWarning::new(
                    crate::diagnostic::code::LIB_PRIVATE_CONFLICT,
                    "warning",
                    file,
                    e.trigger_line,
                    1,
                    format!(
                        "库 \"{}\" 的私有函数 {} 与本词库同名定义冲突：私有函数不外泄，`${}$` 命中的是本词库的定义",
                        owner, n, n
                    ),
                ));
            }
        }
    }
    ws
}

// ===================== 编译产物序列化（简化：JSON 取代 gob） =====================

fn build_dic_to_json(d: &BuildDic) -> serde_json::Value {
    // 预编译字节码随产物落盘：命中缓存 / 单文件运行器时直接执行，免去首轮 parse+compile。
    // 以**压缩字符串**承载（gzip+base64，加载时不解码），首次执行该词条时才解码为指令。
    // 用关闭参数折叠的 `FoldEnv` 编译（`precompiled_instrs`），跨进程语义一致。
    let code = crate::compile::encode_instrs(&d.precompiled_instrs());
    serde_json::json!({
        "trigger": d.trigger,
        "text": d.text,
        "line_nums": d.line_nums,
        "param_rule": d.param_rule,
        "desc": d.desc,
        "trigger_line": d.trigger_line,
        // 私有全局函数标记与库归属随产物序列化（编译缓存命中后仍需按 owner 做运行时隔离）。
        "private": d.private,
        "owner": d.owner.as_deref(),
        // 定义文件所属库随产物序列化（缓存命中后仍需挂模块作用域）。
        "source_lib": d.source_lib.as_deref(),
        // 自动引入库标记随产物序列化：编译缓存命中后仍需据此透传调用方变量表。
        "auto_import": d.auto_import,
        // 缩进模式模式随产物序列化（缓存命中后 `如果>` / `<如果` 仍需继续失效）。
        "indent_if": d.indent_if,
        // 预编译字节码（反序列化后挂到 `compiled`，运行期直接执行）。
        "code": code,
    })
}

fn build_dic_from_json(j: &serde_json::Value) -> BuildDic {
    let strs = |k: &str| -> Vec<String> {
        j.get(k)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let nums = |k: &str| -> Vec<i64> {
        j.get(k)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .unwrap_or_default()
    };
    // 预编译字节码用词条自身的 `line_nums` 编译 → 挂到触发词 / 事件路径的缓存槽。
    let code_body = match j.get("code").and_then(|c| c.as_str()) {
        Some(code) => crate::model::CompiledBody::Lazy(code.to_string()),
        None => crate::model::CompiledBody::None,
    };
    let compiled = Arc::new(Mutex::new(crate::model::CompiledBody::None));
    let compiled_lines = Arc::new(Mutex::new(code_body));
    BuildDic {
        trigger: j
            .get("trigger")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        text: strs("text"),
        line_nums: nums("line_nums"),
        param_rule: j
            .get("param_rule")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        desc: j
            .get("desc")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        trigger_line: j.get("trigger_line").and_then(|v| v.as_i64()).unwrap_or(0),
        owner: j
            .get("owner")
            .and_then(|v| v.as_str())
            .map(|s| Arc::<str>::from(s)),
        source_lib: j
            .get("source_lib")
            .and_then(|v| v.as_str())
            .map(|s| Arc::<str>::from(s)),
        private: j.get("private").and_then(|v| v.as_bool()).unwrap_or(false),
        auto_import: j
            .get("auto_import")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        indent_if: j
            .get("indent_if")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        compiled,
        compiled_lines,
        var_needs: std::sync::OnceLock::new(),
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        jit: Arc::new(Default::default()),
    }
}

fn funcs_to_json(m: &HashMap<String, Vec<Arc<BuildDic>>>) -> serde_json::Value {
    let mut o = serde_json::Map::new();
    for (k, v) in m {
        o.insert(
            k.clone(),
            serde_json::Value::Array(v.iter().map(|d| build_dic_to_json(d)).collect()),
        );
    }
    serde_json::Value::Object(o)
}

fn funcs_from_json(j: &serde_json::Value) -> HashMap<String, Vec<Arc<BuildDic>>> {
    let mut m = HashMap::new();
    if let Some(o) = j.as_object() {
        for (k, v) in o {
            if let Some(a) = v.as_array() {
                m.insert(
                    k.clone(),
                    a.iter().map(|d| Arc::new(build_dic_from_json(d))).collect(),
                );
            }
        }
    }
    m
}

/// 序列化可序列化的编译产物子集；含 bot 注入（`my_func` 非空或**非注入类**的方法非空）时返回 `None`。
///
/// 插件注入的原生类（`INJECTED_CLASSES` 里登记的类名）对任何词库都会并入，其方法无法序列化，
/// 但可在反序列化时按注册表重建（见 [`merge_injected_classes`]），故不阻塞缓存。
fn build_value_serializable(v: &BuildValue) -> Option<serde_json::Value> {
    if !v.my_func.is_empty() {
        return None;
    }
    let injected = injected_class_names();
    for (name, c) in &v.class {
        if !c.fn_map.is_empty() && !injected.contains(name) {
            return None;
        }
    }
    let mut class_obj = serde_json::Map::new();
    for (name, c) in &v.class {
        class_obj.insert(name.clone(), funcs_to_json(&c.dic_funcs));
    }
    let mut res_obj = serde_json::Map::new();
    for (k, val) in &v.resources {
        res_obj.insert(k.clone(), crate::util::value_to_json(val));
    }
    let once: Vec<String> = v.once_resources.iter().cloned().collect();
    let warnings: Vec<serde_json::Value> = v
        .warnings
        .iter()
        .map(|w| {
            serde_json::json!({
                "code": w.code,
                "line": w.line,
                "column": w.column,
                "file": w.file,
                "text": w.text,
                "level": w.level,
            })
        })
        .collect();
    Some(serde_json::json!({
        "version": DIC_CACHE_VERSION,
        "dic": v.dic.iter().map(|d| build_dic_to_json(d)).collect::<Vec<_>>(),
        "dic_funcs": funcs_to_json(&v.dic_funcs),
        "class": serde_json::Value::Object(class_obj),
        "bot_imports": v.bot_imports,
        "warnings": warnings,
        "resources": serde_json::Value::Object(res_obj),
        "once_resources": once,
        "indent_if": v.indent_if,
    }))
}

/// 从序列化 JSON 重建 `BuildValue`（`MyFunc` 与 `Class.Fn` 为空）。
fn build_value_from_json(j: &serde_json::Value) -> Option<BuildValue> {
    let mut v = BuildValue::new();
    if let Some(a) = j.get("dic").and_then(|x| x.as_array()) {
        v.dic = a.iter().map(|d| Arc::new(build_dic_from_json(d))).collect();
    }
    if let Some(df) = j.get("dic_funcs") {
        v.dic_funcs = funcs_from_json(df);
    }
    if let Some(co) = j.get("class").and_then(|x| x.as_object()) {
        let mut m = HashMap::new();
        for (name, cf) in co {
            m.insert(
                name.clone(),
                Arc::new(DicClass {
                    local_value: Val::arc(),
                    dic_funcs: Arc::new(funcs_from_json(cf)),
                    fn_map: Arc::new(HashMap::new()),
                }),
            );
        }
        v.class = m;
        v.refresh_has_classes();
    }
    // 反序列化缓存命中：注入原生类不随产物序列化（`fn_map` 无法序列化），按注册表重建。
    merge_injected_classes(&mut v.class);
    v.refresh_has_classes();
    if let Some(a) = j.get("bot_imports").and_then(|x| x.as_array()) {
        v.bot_imports = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    v.indent_if = j
        .get("indent_if")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    if let Some(a) = j.get("warnings").and_then(|x| x.as_array()) {
        v.warnings = a
            .iter()
            .map(|w| BuildWarning {
                code: w
                    .get("code")
                    .and_then(|x| x.as_str())
                    .unwrap_or(crate::diagnostic::code::GENERIC)
                    .to_string(),
                line: w.get("line").and_then(|x| x.as_i64()).unwrap_or(0),
                column: w.get("column").and_then(|x| x.as_i64()).unwrap_or(1),
                file: w
                    .get("file")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                text: w
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                level: w
                    .get("level")
                    .and_then(|x| x.as_str())
                    .unwrap_or("warning")
                    .to_string(),
            })
            .collect();
    }
    if let Some(ro) = j.get("resources").and_then(|x| x.as_object()) {
        let mut m = HashMap::new();
        for (k, val) in ro {
            m.insert(k.clone(), crate::util::json_to_value(val));
        }
        v.resources = m;
    }
    if let Some(a) = j.get("once_resources").and_then(|x| x.as_array()) {
        v.once_resources = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    Some(v)
}

/// 将编译产物序列化为 JSON 字节。
pub fn marshal_build_value(v: &BuildValue) -> Result<Vec<u8>> {
    let j = build_value_serializable(v)
        .ok_or_else(|| EngineError::new("词库含自定义函数（bot 注入），暂不支持序列化"))?;
    serde_json::to_vec(&j).map_err(|e| EngineError::new(e.to_string()))
}

/// 反序列化编译产物并重建 `BuildValue`。
pub fn unmarshal_build_value(data: &[u8]) -> Result<BuildValue> {
    let j: serde_json::Value =
        serde_json::from_slice(data).map_err(|e| EngineError::new(e.to_string()))?;
    if let Some(ver) = j.get("version").and_then(|x| x.as_i64()) {
        if ver != DIC_CACHE_VERSION {
            return Err(EngineError::new(format!(
                "编译产物版本不匹配：期望 {}，实际 {}",
                DIC_CACHE_VERSION, ver
            )));
        }
    }
    build_value_from_json(&j).ok_or_else(|| EngineError::new("解码编译产物失败"))
}

// ===================== 词库编译缓存（private/.dic_cache） =====================

/// 词库编译缓存目录（应用数据目录下的「私有目录/.dic_cache」）。
pub fn dic_cache_dir() -> String {
    crate::layout::app_dir_path()
        .join(crate::layout::private_dir_name())
        .join(".dic_cache")
        .to_string_lossy()
        .into_owned()
}

/// 返回某词库应使用的缓存目录：
/// 词库在账号目录内时收敛到 `<账号>/<私有目录>/.dic_cache`，避免缓存散落到各机器人目录、
/// 或混进网站词库目录被当作词库列出；否则用默认目录。
pub fn dic_cache_dir_for(dic_path: &str) -> String {
    if let Some(account) = crate::layout::account_root_of(dic_path) {
        return Path::new(&account)
            .join(crate::layout::private_dir_name())
            .join(".dic_cache")
            .to_string_lossy()
            .into_owned();
    }
    dic_cache_dir()
}

/// 某词库在指定缓存目录下的缓存文件路径（`<sha256 摘要>.gob`）。
pub fn dic_cache_path(cache_dir: &str, dic_path: &str) -> String {
    Path::new(cache_dir)
        .join(format!("{}.gob", dic_hash(dic_path)))
        .to_string_lossy()
        .into_owned()
}

fn build_cache_json(
    value: &BuildValue,
    deps: &HashMap<String, String>,
) -> Option<serde_json::Value> {
    let mut j = build_value_serializable(value)?;
    if let Some(o) = j.as_object_mut() {
        o.insert("version".to_string(), serde_json::json!(DIC_CACHE_VERSION));
        o.insert("deps".to_string(), serde_json::json!(deps));
    }
    Some(j)
}

/// 将编译结果写入磁盘缓存（临时文件 + 原子替换）。
pub fn save_dic_cache(
    cache_dir: &str,
    dic_path: &str,
    value: &BuildValue,
    deps: &HashMap<String, String>,
) {
    let Some(j) = build_cache_json(value, deps) else {
        return;
    };
    let Ok(data) = serde_json::to_vec(&j) else {
        return;
    };
    write_dic_cache_file(cache_dir, dic_path, &data);
}

/// 将已编码的缓存字节写入磁盘（**唯一临时文件 + 原子替换**）。
///
/// 并发（同进程多线程 / 多进程）写同一缓存路径时，若临时文件名固定（`{p}.tmp`），后写者会覆盖
/// 先写者的临时文件 —— 轻则先写者把**别人的数据** `rename` 成最终文件，重则 `rename` 失败丢缓存。
/// 故临时名带「进程号 + 自增序号」保证唯一；写完后 `rename` 原子替换，读者永远只看到完整文件。
pub fn write_dic_cache_file(cache_dir: &str, dic_path: &str, data: &[u8]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let p = dic_cache_path(cache_dir, dic_path);
    let pb = PathBuf::from(&p);
    if let Some(dir) = pb.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    let tmp = format!(
        "{}.{}.{}.tmp",
        p,
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    if fs::write(&tmp, data).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// 读取并校验磁盘编译缓存；命中则返回重建的 `BuildValue`。
pub fn load_dic_cache(cache_dir: &str, dic_path: &str, main_hash: &str) -> Option<BuildValue> {
    let p = dic_cache_path(cache_dir, dic_path);
    let data = fs::read(&p).ok()?;
    let j: serde_json::Value = serde_json::from_slice(&data).ok()?;
    if j.get("version").and_then(|v| v.as_i64()) != Some(DIC_CACHE_VERSION) {
        return None;
    }
    let deps: HashMap<String, String> = j
        .get("deps")
        .and_then(|d| serde_json::from_value(d.clone()).ok())
        .unwrap_or_default();
    if deps.get(dic_path).map(|s| s.as_str()) != Some(main_hash) {
        return None;
    }
    for (dep, h) in deps.iter() {
        if dep == dic_path {
            continue;
        }
        let c = read_dic_file_content(dep).ok()?;
        if &dic_hash_bytes(&c.raw) != h {
            return None;
        }
        if c.encrypted {
            return None;
        }
    }
    let mut v = build_value_from_json(&j)?;
    v.deps = deps;
    Some(v)
}

/// 清空磁盘编译缓存目录。
pub fn clear_dic_cache(cache_dir: &str) {
    let _ = fs::remove_dir_all(cache_dir);
}

/// 单条词库编译缓存信息。
pub struct DicCacheItem {
    pub name: String,
    pub dic_path: String,
    pub size: i64,
    pub mod_time: i64,
    pub deps: usize,
}

/// 列出磁盘编译缓存，按写入时间倒序。
pub fn list_dic_cache() -> Vec<DicCacheItem> {
    let dir = dic_cache_dir();
    let mut items: Vec<DicCacheItem> = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else {
        return items;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".gob") {
            continue;
        }
        let Ok(md) = e.metadata() else {
            continue;
        };
        if md.is_dir() {
            continue;
        }
        let mod_time = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut item = DicCacheItem {
            name: name.clone(),
            dic_path: String::new(),
            size: md.len() as i64,
            mod_time,
            deps: 0,
        };
        if let Ok(data) = fs::read(e.path()) {
            if let Ok(j) = serde_json::from_slice::<serde_json::Value>(&data) {
                if let Some(deps) = j.get("deps").and_then(|d| d.as_object()) {
                    item.deps = deps.len();
                    for dep in deps.keys() {
                        if format!("{}.gob", dic_hash(dep)) == name {
                            item.dic_path = dep.clone();
                            break;
                        }
                    }
                }
            }
        }
        items.push(item);
    }
    items.sort_by(|a, b| b.mod_time.cmp(&a.mod_time));
    items
}

/// 删除单条词库编译缓存（按缓存文件名）。
pub fn remove_dic_cache(name: &str) -> Result<()> {
    let base = Path::new(name)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned());
    if base.as_deref() != Some(name) || !name.ends_with(".gob") {
        return Err(EngineError::new("非法的缓存文件名"));
    }
    let p = Path::new(&dic_cache_dir()).join(name);
    match fs::remove_file(&p) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(EngineError::new(format!("清理缓存失败: {}", e))),
    }
}

// ===================== bot 注入函数注册表 =====================

/// 编译期 bot 注入函数注册表：
/// 路径（`@` 前缀可省略）-> 原生函数表。
static BOT_FUNC_REGISTRY: LazyLock<Mutex<HashMap<String, HashMap<String, NasFunc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 注册一组 bot 注入函数。
pub fn register_bot_funcs(path: &str, funcs: HashMap<String, NasFunc>) {
    BOT_FUNC_REGISTRY
        .lock()
        .unwrap()
        .insert(path.to_string(), funcs);
}

/// 命中则返回注入的函数表，否则 `None`。
fn inject_bot_funcs(path: &str) -> Option<HashMap<String, NasFunc>> {
    let key = path.strip_prefix('@').unwrap_or(path);
    BOT_FUNC_REGISTRY.lock().unwrap().get(key).cloned()
}

// ===================== 插件注入原生类注册表 =====================

/// 插件注入的**原生类**注册表（类名 -> 方法表），进程级、对所有词库生效。
///
/// 用途：插件（如库加载器 `dic-loader`）把自定义能力注册为「类的实例方法」，
/// 任何词库都能 `$机:$new 机器人$` 后 `$机.状态 …$` 调用，**无需任何 `$引入`**；
/// 引擎不再为机器人等专用能力提供全局内置函数。
static INJECTED_CLASSES: LazyLock<Mutex<HashMap<String, HashMap<String, NasFunc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 注册一个插件注入的原生类（类名 -> 方法表）。同名后者覆盖前者。
pub fn register_injected_class(name: &str, methods: HashMap<String, NasFunc>) {
    INJECTED_CLASSES
        .lock()
        .unwrap()
        .insert(name.to_string(), methods);
}

/// 注入原生类的快照（供 parser 每个词库注入），按类名排序以保证确定性。
pub fn injected_classes() -> Vec<(String, HashMap<String, NasFunc>)> {
    let g = INJECTED_CLASSES.lock().unwrap();
    let mut v: Vec<(String, HashMap<String, NasFunc>)> =
        g.iter().map(|(k, m)| (k.clone(), m.clone())).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 清空注入原生类注册表（供测试隔离）。
pub fn clear_injected_classes() {
    INJECTED_CLASSES.lock().unwrap().clear();
}

/// 注入原生类的类名集合（序列化豁免 + 反序列化重建用）。
fn injected_class_names() -> HashSet<String> {
    INJECTED_CLASSES.lock().unwrap().keys().cloned().collect()
}

/// 把注入原生类并入一组已构建的类（反序列化缓存命中时调用）：
/// 词库 / 库自身定义的类（`dic_funcs` 非空）**优先**，仅对纯注入类补上 `fn_map`。
fn merge_injected_classes(class: &mut HashMap<String, Arc<DicClass>>) {
    for (name, methods) in injected_classes() {
        match class.get(&name) {
            Some(c) if !c.dic_funcs.is_empty() => {}
            Some(c) => {
                let c = c.clone();
                class.insert(
                    name,
                    Arc::new(DicClass {
                        local_value: c.local_value.clone(),
                        dic_funcs: c.dic_funcs.clone(),
                        fn_map: Arc::new(methods),
                    }),
                );
            }
            None => {
                let local_value = Val::arc();
                local_value.set_class_name(Some(name.clone()));
                class.insert(
                    name,
                    Arc::new(DicClass {
                        local_value,
                        dic_funcs: Arc::new(HashMap::new()),
                        fn_map: Arc::new(methods),
                    }),
                );
            }
        }
    }
}

// ===================== 插件资源词库注册表 =====================

/// 插件内嵌「资源词库」注册表（相对名 → 内容）。
///
/// 插件在启动时把自己 `assets/dic/**` 的词库注册进来；`@/xxx` 形式的引入会**优先**命中本表
/// （内容取自内存，不落盘、不走磁盘编译缓存），未命中再回退账号私有目录 `private/xxx`。
/// 机器人库（`QQ默认词库.n` / `NapCat默认词库.n` / `飞书默认词库.n` / `云湖默认词库.n` / `Secluded默认词库.n`）
/// 即通过此表提供。
static RESOURCE_DICS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 规范化资源词库名：去掉 `@/` 前缀与首部 `/`，统一为正斜杠分隔的相对路径。
fn normalize_resource_name(name: &str) -> String {
    let n = name.trim();
    let n = n.strip_prefix("@/").unwrap_or(n);
    n.replace('\\', "/").trim_start_matches('/').to_string()
}

/// 注册一个插件资源词库（`name` 相对资源词库根，如 `QQ默认词库.n` / `system/auth.n`）。
pub fn register_resource_dic(name: &str, content: &str) {
    let name = normalize_resource_name(name);
    if name.is_empty() {
        return;
    }
    RESOURCE_DICS
        .lock()
        .unwrap()
        .insert(name, content.to_string());
}

/// 批量注册插件资源词库。
pub fn register_resource_dics(items: impl IntoIterator<Item = (String, String)>) {
    for (name, content) in items {
        register_resource_dic(&name, &content);
    }
}

/// 查询资源词库内容（`name` 不带 `.n` 时自动补 `.n`）。
pub fn resource_dic(name: &str) -> Option<String> {
    let name = normalize_resource_name(name);
    if name.is_empty() {
        return None;
    }
    let g = RESOURCE_DICS.lock().unwrap();
    if let Some(c) = g.get(&name) {
        return Some(c.clone());
    }
    if !name.ends_with(".n") {
        return g.get(&format!("{}.n", name)).cloned();
    }
    None
}

/// 列出资源词库名（`prefix` 非空时仅返回该目录下的项），按名排序。
pub fn resource_dic_names(prefix: &str) -> Vec<String> {
    let prefix = normalize_resource_name(prefix);
    let g = RESOURCE_DICS.lock().unwrap();
    let mut v: Vec<String> = g
        .keys()
        .filter(|k| prefix.is_empty() || k.starts_with(&prefix))
        .cloned()
        .collect();
    v.sort();
    v
}

/// 清空资源词库注册表（测试与热重载用）。
pub fn clear_resource_dics() {
    RESOURCE_DICS.lock().unwrap().clear();
}

// ===================== 自动引入库（引擎 / 插件内嵌自带库） =====================

/// 一条「自动引入库」登记：已登记来源（`@` 开头的资源词库名）→ 该库的编译值。
struct AutoImportLib {
    dir: String,
    value: Arc<BuildValue>,
}

static AUTO_IMPORTS: LazyLock<Mutex<Vec<AutoImportLib>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 把「资源词库」（[`register_resource_dics`] 登记的内嵌词库，如引擎 / 插件自带库）里
/// 名称以 `prefix` 开头的全部 `.n` 登记为自动引入库（`prefix` 为空表示全部）。
///
/// 用途：让内嵌的 `.n` 库（引擎自带文本库、插件机器人库等）对任何词库直接生效、无需落盘；
/// 需要额外引入用户自己的词库时，词库侧用 `$引入` 显式引入即可。
/// 返回本次新登记的文件数；同名文件已登记则跳过（幂等）。
pub fn add_auto_import_resource_dir(prefix: &str) -> Result<usize> {
    let prefix = normalize_resource_name(prefix);
    let scan = if prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", prefix)
    };
    let mut added = 0usize;
    for name in resource_dic_names(&scan) {
        let key = format!("@{}", name);
        if AUTO_IMPORTS.lock().unwrap().iter().any(|l| l.dir == key) {
            continue;
        }
        let Some(content) = resource_dic(&name) else {
            continue;
        };
        if push_auto_import(&name, &content) {
            added += 1;
        }
    }
    Ok(added)
}

/// 把磁盘目录 `dir`（如数据目录下的 `lib`）里的全部 `.n` 登记为自动引入库，
/// 登记名带 `prefix` 前缀（`prefix = "lib"` 时 `xxx.n` → `@lib/xxx.n`）。
///
/// 与 [`add_auto_import_resource_dir`] 的差别：内容取自磁盘文件，且**同名覆盖**已登记项，
/// 即「库以磁盘上的 `<数据目录>/lib/**` 为准」（用户可查看 / 修改，改动随之生效）。
/// 目录不存在视为无文件。返回登记（含覆盖）的文件数。
pub fn add_auto_import_dir(dir: &Path, prefix: &str) -> Result<usize> {
    let prefix = normalize_resource_name(prefix);
    let mut files: Vec<PathBuf> = Vec::new();
    collect_n_files(dir, &mut files)?;
    files.sort();
    let mut n = 0usize;
    for path in files {
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name = if prefix.is_empty() {
            rel
        } else {
            format!("{}/{}", prefix, rel)
        };
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        push_auto_import(&name, &content);
        n += 1;
    }
    Ok(n)
}

/// 递归收集 `dir` 下的 `.n` 文件（目录不存在时返回空）。
fn collect_n_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(EngineError::new(format!(
                "读取自动引入库目录失败 {}: {}",
                dir.display(),
                e
            )))
        }
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_n_files(&p, out)?;
        } else if p
            .extension()
            .map(|e| e.eq_ignore_ascii_case("n"))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
    Ok(())
}

/// 登记一条自动引入库（内容已在内存）：同名（`@name`）已登记则用新内容覆盖。
/// 返回是否为**新增**（覆盖返回 `false`）。
fn push_auto_import(name: &str, content: &str) -> bool {
    let key = format!("@{}", name);
    let lines = crate::util::split_lines(content.as_bytes());
    let holder = format!("{}/{}", crate::layout::private_dir_name(), name);
    let bv = Arc::new(crate::parser::build_dic(&holder, &lines));
    let mut g = AUTO_IMPORTS.lock().unwrap();
    if let Some(slot) = g.iter_mut().find(|l| l.dir == key) {
        slot.value = bv;
        return false;
    }
    g.push(AutoImportLib {
        dir: key,
        value: bv,
    });
    true
}

/// 已登记自动引入库的编译值快照（供 parser 并入每个词库）。
pub fn auto_import_values() -> Vec<Arc<BuildValue>> {
    AUTO_IMPORTS
        .lock()
        .unwrap()
        .iter()
        .map(|l| l.value.clone())
        .collect()
}

/// 已登记自动引入库的公开函数清单（类别「公开函数」）：`(函数名, 参数规则)`，按名排序。
/// 供面板函数列表 / 补全 / 积木使用。
pub fn auto_import_funcs() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for lib in auto_import_values() {
        if let Some(funcs) = lib.dic_funcs.get("公开函数") {
            for f in funcs {
                if out.iter().any(|(n, _)| n == &f.trigger) {
                    continue;
                }
                out.push((f.trigger.clone(), f.param_rule.clone()));
            }
        }
    }
    out.sort();
    out
}

/// 已登记自动引入库的目录清单（诊断用）。
pub fn auto_import_dirs() -> Vec<String> {
    let mut v: Vec<String> = AUTO_IMPORTS
        .lock()
        .unwrap()
        .iter()
        .map(|l| l.dir.clone())
        .collect();
    v.sort();
    v
}

/// 插件用：把本插件内嵌 `assets/lib/**` 注册为「插件库」，并在**调用时立即预编译**、
/// 登记为自动引入库 —— 之后编译的任何词库都会并入其函数 / 类，可直接调用（无需 `$引入`）。
///
/// 命名空间：注册名与自动引入键统一为 `lib/<plugin>/<相对路径>`，
/// 避免不同插件的同名库相互覆盖，也不会与引擎自带库（`lib/<相对路径>`）冲突；
/// 需要显式引入时写 `@/lib/<plugin>/xxx.n`。`<plugin>` 一般传 `self.meta().name`。
///
/// 无 `assets/lib` 目录时返回 0（无操作）；可重复调用，同名以本次内容覆盖。
pub fn register_lib_seed(plugin: &str, dir: &include_dir::Dir<'_>) -> usize {
    let plugin = normalize_resource_name(plugin);
    if plugin.is_empty() {
        return 0;
    }
    let mut items: Vec<(String, String)> = Vec::new();
    collect_resource_dics(dir, "lib/", &mut items);
    let mut n = 0usize;
    for (rel, content) in items {
        let name = format!("lib/{}/{}", plugin, rel);
        register_resource_dic(&name, &content);
        push_auto_import(&name, &content);
        n += 1;
    }
    n
}

/// 已登记插件的 `src/**` 词库内容：插件名 → [(相对 `src/` 的路径, 内容)]。
///
/// 由 [`run_lib_seed`] 在登记时记录，供「库加载器」把这些库种子释放到库目录
/// （`package/<库名>/`），从而实现「每个插件的 `assets/src/` 即该插件的库（库名 = 插件名）」。
static PLUGIN_SRC: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>>,
> = std::sync::OnceLock::new();

fn plugin_src_map(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<(String, String)>>> {
    PLUGIN_SRC.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn record_plugin_src(plugin: &str, items: &[(String, String)]) {
    if plugin.is_empty() || items.is_empty() {
        return;
    }
    if let Ok(mut g) = plugin_src_map().lock() {
        g.insert(plugin.to_string(), items.to_vec());
    }
}

/// 已登记插件的 `src/**` 词库内容（插件名 → [(相对路径, 内容)]）。
pub fn lib_seed_files() -> Vec<(String, Vec<(String, String)>)> {
    plugin_src_map()
        .lock()
        .map(|g| g.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

/// 插件用：登记本插件内嵌 `assets/src/**`（= 该插件贡献的**库**）。返回词库文件数。
///
/// 只登记、**不执行**入口：内容会被记录（供加载器把库种子释放到
/// `<应用数据目录>/package/<插件名>/`），并按 `src/<plugin>/<相对路径>` 注册为资源词库
/// （磁盘缺失时的引入回退）。库的入口在词库侧 `$引入 <库名>$` 时由引擎执行其 `[f]初始化`。
pub fn register_lib_seed_src(plugin: &str, dir: &include_dir::Dir<'_>) -> usize {
    let plugin = normalize_resource_name(plugin);
    if plugin.is_empty() {
        return 0;
    }
    let mut items: Vec<(String, String)> = Vec::new();
    collect_resource_dics(dir, "src/", &mut items);
    if items.is_empty() {
        return 0;
    }
    // 记录该插件的 `src/**`（供加载器释放为库种子）。
    record_plugin_src(&plugin, &items);
    for (rel, content) in &items {
        register_resource_dic(&format!("src/{}/{}", plugin, rel), content);
    }
    items.len()
}

/// 插件用：把内嵌的机器人库资产登记为「库」。
///
/// 资产树约定：
///   - `package/<库名>/**`：**库**（子目录名 = 库名）
///     - 根下 **`*.n`（含内部子库目录，如 `QQ协议/main.n`）**：**库词库**（库入口 `main.n` 及其同目录词库）—— 由加载器
///       释放到 `<应用数据目录>/package/<库名>/` 后，词库侧 `$引入 <库名>$` 生效；此处同时按
///       `pkg/<库名>/<相对路径>` 注册为资源词库（库目录尚未释放时，库入口内的相对引入可回退命中，
///       见 [`resource_dic`]）；
///     - `资源/**`：**资源词库**（默认词库模板等）—— 注册名去掉 `资源/` 前缀（如 `QQ默认词库.n`），
///       同时随库释放到磁盘（`package/<库名>/资源/**`），供库的 `[f]初始化` 读取；
///   - `lib/*.n`：**插件库**（需要自动并入任何词库的通用类）—— 注册名 `lib/<文件名>`
///     （如 `lib/工具.n`），预编译并自动并入任何词库（无需 `$引入`）。机器人库不使用此目录：
///     其内部子库 / 用户侧类都放在各自库目录内，按需 `$引入`。
///
/// 机器人库（`QQ官方机器人` / `NapCat机器人` / `飞书机器人` / `Secluded机器人` / `云湖机器人`）即由
/// 库加载器（`nebula-plugin-dic-loader`）用本函数一行登记。返回登记的库数（不含平铺插件库）。
pub fn register_lib_packages(dir: &include_dir::Dir<'_>) -> usize {
    let mut n = 0usize;
    if let Some(pkg) = dir.get_dir("pkg") {
        for sub in pkg.dirs() {
            let Some(name) = sub
                .path()
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
            else {
                continue;
            };
            let name = normalize_resource_name(&name);
            if name.is_empty() {
                continue;
            }
            // 收集该库子目录下的全部 `.n`（相对库目录的正斜杠路径）。
            let base = format!("{}/", sub.path().to_string_lossy().replace('\\', "/"));
            let mut files: Vec<(String, String)> = Vec::new();
            collect_n_dics(sub, &base, &mut files);
            // 库清单 `nebula.ini` 不是词库，但需随种子登记：库未落盘时元信息从内存读取。
            if let Some(f) = sub.get_file(format!("{}nebula.ini", base)) {
                if let Some(text) = f.contents_utf8() {
                    files.push(("nebula.ini".to_string(), text.to_string()));
                }
            }
            let mut seeds: Vec<(String, String)> = Vec::new();
            let mut res: Vec<(String, String)> = Vec::new();
            for (rel, content) in files {
                if let Some(r) = rel.strip_prefix("资源/") {
                    res.push((r.to_string(), content.clone()));
                }
                // `资源/**` 也随库释放到磁盘（`package/<库名>/资源/**`），供库的 `[f]初始化`
                // 读取默认词库模板等资源；同时按 `pkg/<库名>/资源/...` 注册为资源词库。
                seeds.push((rel, content));
            }
            let mut hit = false;
            if !seeds.is_empty() {
                record_plugin_src(&name, &seeds);
                for (rel, content) in &seeds {
                    register_resource_dic(&format!("pkg/{}/{}", name, rel), content);
                }
                hit = true;
            }
            if !res.is_empty() {
                register_resource_dics(res);
                hit = true;
            }
            if hit {
                n += 1;
            }
        }
    }
    // 平铺的插件库（`lib/*.n`）：按文件名注册为 `lib/<文件名>` 并自动并入任何词库。
    if let Some(lib_dir) = dir.get_dir("lib") {
        let base = format!("{}/", lib_dir.path().to_string_lossy().replace('\\', "/"));
        let mut files: Vec<(String, String)> = Vec::new();
        collect_n_dics(lib_dir, &base, &mut files);
        for (rel, content) in files {
            let key = format!("lib/{}", rel);
            register_resource_dic(&key, &content);
            push_auto_import(&key, &content);
        }
    }
    n
}

/// 递归收集 `dir` 下的 `.n`，输出 `(相对 base 的正斜杠路径, 内容)`（`base` 以 `/` 结尾）。
fn collect_n_dics(dir: &include_dir::Dir<'_>, base: &str, out: &mut Vec<(String, String)>) {
    for f in dir.files() {
        let p = f.path().to_string_lossy().replace('\\', "/");
        if !p.ends_with(".n") {
            continue;
        }
        if let Some(rel) = p.strip_prefix(base) {
            if let Some(s) = f.contents_utf8() {
                out.push((rel.to_string(), s.to_string()));
            }
        }
    }
    for d in dir.dirs() {
        collect_n_dics(d, base, out);
    }
}

/// 插件用：把本插件内嵌 `assets/src/**` 注册为「插件词库实现」，并**执行入口** `src/main.n`
/// （触发词 `main`，即 `[f]main`）一次 —— 供插件用词库写自己的启动/执行逻辑（`lib/` 放可调用的库，
/// `src/` 放要跑的词库）。
///
/// 注册名：`src/<plugin>/<相对路径>`。入口内两种引入都可用：
///   - `$引入 @/src/<plugin>/xxx.n$`（显式）；
///   - 同目录相对引入，如 `$引入 子.n$`（解析为 `src/<plugin>/子.n`；磁盘缺失时回退本注册表）。
///
/// 无 `src/main.n` 时返回 `None`（无操作）；入口输出非空时按插件日志打印。
///
/// **「库 + 引入」形态下不建议再用**：请用 [`register_lib_seed_src`] 登记种子，入口由词库
/// `$引入 <库名>$`（`[f]初始化`）触发，避免在插件初始化时抢跑。
pub fn run_lib_seed(plugin: &str, dir: &include_dir::Dir<'_>) -> Option<String> {
    let plugin = normalize_resource_name(plugin);
    if plugin.is_empty() {
        return None;
    }
    if register_lib_seed_src(&plugin, dir) == 0 {
        return None;
    }
    let entry = plugin_src_map()
        .lock()
        .ok()
        .and_then(|g| g.get(&plugin).cloned())
        .and_then(|items| items.into_iter().find(|(n, _)| n == "main.n"))
        .map(|(_, c)| c)?;
    // 入口的虚拟路径**不带私有目录前缀**：`private/` 开头的路径会把私有根算成 `private/private`，
    // 导致相对引入解析越界；不带前缀时私有根就是 `private`，且引入由「资源词库」回退命中（不落盘）。
    let path = format!("src/{}/main.n", plugin);
    let dic = crate::runner::NebulaDic::from_text(&path, &entry);
    let out = crate::runner::dic_run(&dic, crate::model::MAIN_TRIGGER);
    let out = out.trim().to_string();
    if !out.is_empty() {
        crate::log_plugin("plugin-src", &format!("[{}] {}", plugin, out));
    }
    Some(out)
}

/// 由解析后的路径推导「资源词库」名：去掉私有目录前缀、正斜杠分隔。
fn resource_name_of(path: &str, private_rel: &str) -> String {
    let p = to_slash(path);
    let prefix = format!("{}/", to_slash(private_rel));
    let name = p.strip_prefix(&prefix).unwrap_or(&p);
    normalize_resource_name(name)
}

/// 从插件内嵌资源树注册「资源词库」：递归收集 `prefix` 目录下的全部 `.n`，
/// 注册名去掉 `prefix` 前缀（如 `register_resource_dics_from_dir(&ASSETS, "资源")`
/// 会把 `资源/QQ默认词库.n` 注册为 `QQ默认词库.n`）。
pub fn register_resource_dics_from_dir(dir: &include_dir::Dir<'_>, prefix: &str) {
    let prefix = normalize_resource_name(prefix);
    let prefix = if prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", prefix)
    };
    let mut items: Vec<(String, String)> = Vec::new();
    collect_resource_dics(dir, &prefix, &mut items);
    register_resource_dics(items);
}

/// 从内嵌资源树 `dir` 收集 `prefix` 目录下的全部 `.n`，注册名去掉 `dir` 自身路径与 `prefix`。
///
/// `dir` 可以是 include_dir 的**任意子目录**（如 `assets/package/QQ官方机器人`）；路径以 `dir` 为基准，
/// 故同一函数既能用于插件根资源树（`prefix = "lib"`），也能用于库资产子目录。
fn collect_resource_dics(
    dir: &include_dir::Dir<'_>,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) {
    let base = format!("{}/", dir.path().to_string_lossy().replace('\\', "/"));
    collect_resource_dics_in(dir, &base, prefix, out);
}

fn collect_resource_dics_in(
    dir: &include_dir::Dir<'_>,
    base: &str,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) {
    for f in dir.files() {
        let path = f.path().to_string_lossy().replace('\\', "/");
        // 相对本次收集根（`dir`）的路径；根目录 `path()` 为空时（`base = "/"`）原样使用。
        let rel = path.strip_prefix(base).unwrap_or(&path);
        let name = if prefix.is_empty() {
            rel
        } else {
            match rel.strip_prefix(prefix) {
                Some(r) => r,
                None => continue,
            }
        };
        if name.ends_with(".n") {
            if let Some(s) = f.contents_utf8() {
                out.push((name.to_string(), s.to_string()));
            }
        }
    }
    for d in dir.dirs() {
        collect_resource_dics_in(d, base, prefix, out);
    }
}

// ===================== 引入栈 =====================

/// 引入/资源解析上下文（循环引入检测 + 依赖指纹 + 诊断）。
pub struct ImportStack {
    /// 依赖文件（含主文件）路径 -> 内容 sha256，用于编译缓存失效校验。
    pub deps: HashMap<String, String>,
    /// 全部诊断（含 error 级，保持单一序列顺序）。
    pub warnings: Vec<BuildWarning>,
    /// 仅 error 级诊断（`warnings` 的子集）。
    pub errors: Vec<BuildWarning>,
    /// 当前引入链上的文件集合，用于循环引入检测。
    files: HashSet<String>,
    /// 当前正在编译的词库文件（规范路径），诊断归属用。
    cur_file: String,
    /// 当前编译层级：主文件为 0，进入被引入文件时递增。
    import_depth: usize,
    /// 是否禁用编译期文件读取指令。
    no_import: bool,
    /// 本次编译允许读取的私有目录「相对应用数据目录」的路径。
    private_rel: String,
    /// 本次编译链路上是否出现过加密词库（禁用磁盘缓存）。
    encrypted: bool,
}

/// 一次引入加载的结果。
pub struct LoadedImport {
    /// 目标是否为目录形式（`/*` 后缀）。
    pub is_dir: bool,
    /// 被引入文件合并而成的「包」（全部函数/类/自定义函数）。
    pub value: BuildValue,
    /// 赋予值形式的变量名；由调用方（parser）在需要时填充，加载阶段为空串。
    pub instance_name: String,
}

impl ImportStack {
    /// 创建空的引入链；`private_rel` 为空时回退到私有目录名。
    pub fn new(private_rel: &str) -> Self {
        let private_rel = if private_rel.is_empty() {
            PRIVATE_DIR_NAME.to_string()
        } else {
            to_slash(private_rel)
        };
        ImportStack {
            deps: HashMap::new(),
            warnings: Vec::new(),
            errors: Vec::new(),
            files: HashSet::new(),
            cur_file: String::new(),
            import_depth: 0,
            no_import: false,
            private_rel,
            encrypted: false,
        }
    }

    /// 当前编译层级。
    pub fn import_depth(&self) -> usize {
        self.import_depth
    }

    /// 设置是否禁用编译期文件读取指令。
    pub fn set_no_import(&mut self, v: bool) {
        self.no_import = v;
    }

    /// 是否已出现加密词库。
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// 设置当前正在编译的词库文件（诊断归属）。
    pub fn set_cur_file(&mut self, f: &str) {
        self.cur_file = f.to_string();
    }

    /// 解析一行引入（复用 parser 的实现）。
    pub fn parse_import_line(line: &str) -> Option<(String, String)> {
        crate::parser::parse_import_line(line)
    }

    /// 将文件压入引入链；若该文件已在链上则返回 `false`（循环引入）。
    pub fn push(&mut self, path: &str) -> bool {
        if self.files.contains(path) {
            return false;
        }
        self.files.insert(path.to_string());
        true
    }

    /// 将文件从引入链弹出。
    pub fn pop(&mut self, path: &str) {
        self.files.remove(path);
    }

    /// 追加一条编译警告（黄色）。
    pub fn add_warning(&mut self, code: &str, line: i64, text: &str) {
        self.warnings.push(BuildWarning::new(
            code,
            "warning",
            self.cur_file.clone(),
            line,
            1,
            text,
        ));
    }

    /// 追加一条编译错误（红色）。
    pub fn add_error(&mut self, code: &str, line: i64, text: &str) {
        let w = BuildWarning::new(code, "error", self.cur_file.clone(), line, 1, text);
        self.warnings.push(w.clone());
        self.errors.push(w);
    }

    /// 加载一个 `$引入` 目标（本地文件或目录），返回其合并包与是否目录。
    ///
    /// 失败（目标非法/越界/读取失败等）不返回 `Err`，而是记录诊断并返回空包。
    pub fn load_import(
        &mut self,
        dic_path: &str,
        target: &str,
        f_header_name: &str,
    ) -> Result<LoadedImport> {
        let mut pkg = BuildValue::new();

        if let Err(e) = validate_import_target(target) {
            self.add_error(crate::diagnostic::code::IMPORT_ERROR, 0, &e.message);
            return Ok(LoadedImport {
                is_dir: false,
                value: pkg,
                instance_name: String::new(),
            });
        }

        // bot 注入：命中注册表时直接返回注入函数表。
        if let Some(bot_funcs) = inject_bot_funcs(target) {
            pkg.my_func = bot_funcs;
            return Ok(LoadedImport {
                is_dir: false,
                value: pkg,
                instance_name: String::new(),
            });
        }

        // `@/name`：**账号私有目录优先**，未命中再回退插件资源词库。
        // 私有目录命中时交由下方磁盘流程处理；回退命中时内容取自内存（不落盘、不走磁盘缓存）。
        if !target.ends_with("/*") {
            if let Some(rest) = target.strip_prefix("@/") {
                let mut name = rest.to_string();
                if !name.ends_with(".n") {
                    name.push_str(".n");
                }
                let name = normalize_resource_name(&name);
                // 私有目录下的虚拟路径（与磁盘流程 `resolve_import_path` 的 `@/` 结果一致）。
                let virtual_path = path_join(&self.private_rel, &name);
                if !import_target_abs(&virtual_path).is_file() {
                    if let Some(content) = resource_dic(&name) {
                        if self.push(&virtual_path) {
                            self.deps
                                .insert(virtual_path.clone(), dic_hash_bytes(content.as_bytes()));
                            let lines = crate::util::split_lines(content.as_bytes());
                            self.import_depth += 1;
                            let z = crate::parser::build_dic(&virtual_path, &lines);
                            self.import_depth -= 1;
                            self.pop(&virtual_path);
                            merge_import_value(&mut pkg, z, f_header_name);
                        }
                        return Ok(LoadedImport {
                            is_dir: false,
                            value: pkg,
                            instance_name: String::new(),
                        });
                    }
                }
            }
        }

        let (dir_name, is_dir) = match target.strip_suffix("/*") {
            Some(d) => (d.to_string(), true),
            None => (target.to_string(), false),
        };

        let mut files_to_load: Vec<String> = Vec::new();
        // 命中「库目录里的同名库」时记下库名与入口路径
        // （用于库初始化词条改名 + 登记已引入的库）。
        let mut lib_name: Option<String> = None;
        let mut lib_entry: Option<String> = None;
        if is_dir {
            let dir_path = resolve_import_path(dic_path, &dir_name, &self.private_rel);
            let abs = import_target_abs(&dir_path);
            // 磁盘目录优先，其次内嵌库种子（同名以磁盘为准、不落盘）。
            let mut names: Vec<String> = if abs.is_dir() {
                list_dir_files(&abs).unwrap_or_default()
            } else {
                Vec::new()
            };
            for v in seed_dir_files(&dir_path) {
                if !names.contains(&v) {
                    names.push(v);
                }
            }
            if names.is_empty() {
                return Ok(LoadedImport {
                    is_dir,
                    value: pkg,
                    instance_name: String::new(),
                });
            }
            names.sort();
            for v in names {
                files_to_load.push(path_join(&dir_path, &v));
            }
        } else if let Some(name) = bare_lib_name(target) {
            // **裸库名（纯名字）：目录优先 —— 先当前词库目录，再库根 `package/`。**
            // 每个位置都先看**同名库目录**（取其入口 `main.n`，缺失回退 `index.n`）再看**同名单文件** `<名>.n`；
            // 都没有则报错。`lib/` 是自动并入的原生函数 / 类对象，**不**参与查找。
            // 仅命中 `package/<名>/`（目录形式）才算「库」：登记菜单 / 路由 / 接口、跑 `[f]初始化`。
            // 当前词库无目录（裸文件名）时按旧行为回退私有目录。
            // 每个位置都**磁盘优先**；磁盘缺失时回退插件内嵌库种子（不落盘）。
            let near = resolve_import_path(dic_path, &name, &self.private_rel);
            let pkg_dir = path_join(crate::layout::PACKAGE_DIR_NAME, &name);
            let mut hit: Option<(bool, String)> = None; // (是否 `package/<名>/` 目录（= 库）, 入口路径)
            for (base, is_pkg) in [(&near, false), (&pkg_dir, true)] {
                if import_target_abs(base).is_dir() || !seed_dir_files(base).is_empty() {
                    match dir_entry_file(base) {
                        Some(entry) => {
                            hit = Some((is_pkg, entry));
                            break;
                        }
                        None => {
                            self.add_error(
                                crate::diagnostic::code::IMPORT_ERROR,
                                0,
                                &format!("库缺少入口词库（main.n，回退 index.n）：{}", target),
                            );
                            return Ok(LoadedImport {
                                is_dir: false,
                                value: pkg,
                                instance_name: String::new(),
                            });
                        }
                    }
                }
                let file = format!("{}.n", base);
                if app_file_exists(&file) {
                    hit = Some((false, file));
                    break;
                }
            }
            match hit {
                Some((is_pkg_lib, entry)) => {
                    if is_pkg_lib {
                        lib_name = Some(name);
                        lib_entry = Some(entry.clone());
                    }
                    files_to_load.push(entry);
                }
                None => {
                    self.add_error(
                        crate::diagnostic::code::IMPORT_ERROR,
                        0,
                        &format!(
                            "库不存在（依次查找 {}、{}.n、{}/、{}.n）：{}",
                            near, near, pkg_dir, pkg_dir, target
                        ),
                    );
                    return Ok(LoadedImport {
                        is_dir: false,
                        value: pkg,
                        instance_name: String::new(),
                    });
                }
            }
        } else {
            // 常规解析：相对**当前执行词库所在目录**（`@/…` 以私有目录为根）：
            // 文件 → ② 目录入口（解析结果是目录时取其 `main.n` / `index.n`）→ ③ 插件资源词库。
            // 另支持 Python 式「包/子包」绝对导入：目标含 `/` 且当前位置未命中时，再按库根查找
            // `pkg/<目标>`（如 `QQ官方机器人/用户端` → `pkg/QQ官方机器人/用户端/main.n`），库内模块与用户词库共用同一写法。
            let mut p = target.to_string();
            if !p.ends_with(".n") {
                p.push_str(".n");
            }
            let mut candidates: Vec<String> =
                vec![resolve_import_path(dic_path, &p, &self.private_rel)];
            if let Some(pkg_path) = pkg_subpackage_path(target) {
                candidates.push(pkg_path);
            }
            let mut found: Option<String> = None;
            for cand in &candidates {
                if import_target_abs(cand).is_file() {
                    found = Some(cand.clone());
                    break;
                }
                // 目录引入（参考 Node.js 的目录入口）：目标是目录时取其入口词库
                // `main.n`（缺失回退 `index.n`），如 `$引入 @/工具$` → `private/工具/main.n`。
                let dir = cand
                    .strip_suffix(".n")
                    .map(|d| d.to_string())
                    .filter(|d| import_target_abs(d).is_dir() || !seed_dir_files(d).is_empty());
                if let Some(dir) = dir {
                    match dir_entry_file(&dir) {
                        Some(entry) => {
                            found = Some(entry);
                            break;
                        }
                        None => {
                            self.add_error(
                                crate::diagnostic::code::IMPORT_ERROR,
                                0,
                                &format!(
                                    "目录引入缺少入口词库（main.n，回退 index.n）：{}",
                                    target
                                ),
                            );
                            return Ok(LoadedImport {
                                is_dir: false,
                                value: pkg,
                                instance_name: String::new(),
                            });
                        }
                    }
                }
                if let Some(content) = resource_dic(&resource_name_of(cand, &self.private_rel)) {
                    if self.push(cand) {
                        self.deps
                            .insert(cand.clone(), dic_hash_bytes(content.as_bytes()));
                        let lines = crate::util::split_lines(content.as_bytes());
                        self.import_depth += 1;
                        let z = crate::parser::build_dic(cand, &lines);
                        self.import_depth -= 1;
                        self.pop(cand);
                        merge_import_value(&mut pkg, z, f_header_name);
                    }
                    return Ok(LoadedImport {
                        is_dir: false,
                        value: pkg,
                        instance_name: String::new(),
                    });
                }
            }
            match found {
                Some(f) => files_to_load.push(f),
                // 全未命中：沿用旧行为（后续读取报「词库文件读取失败」）。
                None => files_to_load.push(candidates.remove(0)),
            }
        }

        if files_to_load.len() > MAX_IMPORT_FILE_COUNT {
            self.add_warning(
                crate::diagnostic::code::IMPORT_WARNING,
                0,
                &format!(
                    "目录引入文件数超过上限（{}），仅加载前 {} 个：{}",
                    MAX_IMPORT_FILE_COUNT, MAX_IMPORT_FILE_COUNT, target
                ),
            );
            files_to_load.truncate(MAX_IMPORT_FILE_COUNT);
        }

        for file_path in files_to_load {
            if self.import_depth >= MAX_IMPORT_DEPTH {
                self.add_warning(
                    crate::diagnostic::code::IMPORT_WARNING,
                    0,
                    &format!(
                        "引入层数超过上限（{}），跳过：{}",
                        MAX_IMPORT_DEPTH, file_path
                    ),
                );
                continue;
            }
            if let Err(e) = ensure_within_private(&file_path, &self.private_rel) {
                self.add_error(crate::diagnostic::code::IMPORT_ERROR, 0, &e.message);
                continue;
            }
            if !self.push(&file_path) {
                self.add_warning(
                    crate::diagnostic::code::IMPORT_WARNING,
                    0,
                    &format!(
                        "循环引入：{} 已在引入链中，跳过加载（由 {} 引入）",
                        file_path, dic_path
                    ),
                );
                continue;
            }

            let content = match read_dic_file_content(&file_path) {
                Ok(c) => c,
                Err(_) => {
                    self.pop(&file_path);
                    continue;
                }
            };
            if content.encrypted {
                self.encrypted = true;
            }
            self.deps
                .insert(file_path.clone(), dic_hash_bytes(&content.raw));

            self.import_depth += 1;
            let mut z = crate::parser::build_dic(&file_path, &content.lines);
            self.import_depth -= 1;
            self.pop(&file_path);

            // 库入口（裸库名 `$引入 <库名>$`）：给库带来的**全部**词条打上归属 owner，
            // 供运行时 `$名$` 解析按 owner 过滤私有全局函数（见 `interp::run_func_indexed`）。
            if let Some(name) = &lib_name {
                mark_owner(&mut z, name);
            }
            merge_import_value(&mut pkg, z, f_header_name);
        }

        // 库入口：把它的 `初始化` / 头部代码改名为库初始化词条（见 `transform_lib_entry`），
        // 并记录「已引入的库」——库只有被引入才生效，加载器据此登记菜单 / 路由 / 接口。
        if let Some(name) = lib_name {
            transform_lib_entry(&mut pkg, &name);
            if let Some(entry) = lib_entry {
                record_imported_lib(&name, &import_target_abs(&entry).to_string_lossy());
            }
        }

        Ok(LoadedImport {
            is_dir,
            value: pkg,
            instance_name: String::new(),
        })
    }

    /// 读取并登记一个资源（`//@资源` / `//@一次性资源`）：
    /// `.n` 自动编译并序列化为字节，否则按文本存入。
    ///
    /// 路径解析同 `$引入`：`@/xxx` 相对私有目录，其余相对**当前词库文件所在目录**。
    ///
    /// `once` 表示「一次性资源」，此处仅作标记透传，调用方需同步记录到 `once_resources`。
    /// 失败不返回 `Err`，记录诊断后返回 `Ok(())`。
    pub fn load_resource(
        &mut self,
        dic_path: &str,
        name: &str,
        rel: &str,
        resources: &mut HashMap<String, Value>,
        once: bool,
    ) -> Result<()> {
        let _ = once;
        if let Err(e) = validate_import_target(rel) {
            self.add_error(crate::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        let abs = resolve_import_path(dic_path, rel, &self.private_rel);
        if let Err(e) = ensure_within_private(&abs, &self.private_rel) {
            self.add_error(crate::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        if let Err(e) = check_import_file_size(&abs) {
            self.add_error(crate::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        let data = match read_app_bytes(&abs) {
            Some(d) => d,
            None => {
                self.add_error(
                    crate::diagnostic::code::RESOURCE_LOAD_FAILED,
                    0,
                    &format!("资源文件读取失败：{}", abs),
                );
                return Ok(());
            }
        };
        if rel.ends_with(".n") {
            match compile_dic_resource(&abs, &data, self) {
                Some(b) => {
                    resources.insert(name.to_string(), b);
                }
                None => {
                    resources.insert(
                        name.to_string(),
                        Value::Str(String::from_utf8_lossy(&data).into_owned()),
                    );
                }
            }
        } else {
            resources.insert(
                name.to_string(),
                Value::Str(String::from_utf8_lossy(&data).into_owned()),
            );
        }
        self.deps.insert(abs, dic_hash_bytes(&data));
        Ok(())
    }
}

/// 运行期把一个 `$引入` 目标并入**已编译**的词库（供 `创建执行.引入` 使用）。
///
/// 语义与编译期 `$引入 <目标>$` 一致：裸库名按「当前词库目录 → `pkg/`」查找，库条目打 `owner`、
/// 库入口的 `初始化` / 头部代码改名为库初始化词条并登记「已引入的库」；目录入口 / 内嵌库种子 /
/// 资源词库同样可解析。目标无法解析时返回错误（不并入空包）。
pub fn import_into_build(bv: &mut BuildValue, dic_path: &str, target: &str) -> Result<()> {
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
    let loaded = stack.load_import(dic_path, target, "")?;
    if let Some(e) = stack.errors.first() {
        return Err(EngineError::new(format!("引入失败：{}", e.text)));
    }
    merge_import_value(bv, loaded.value, "");
    // 词条集合变化：失效派生缓存（函数索引 / 可调用名 / 折叠环境）。
    *bv.func_index.lock().unwrap() = None;
    *bv.callable_names.lock().unwrap() = None;
    *bv.fold_env.lock().unwrap() = None;
    Ok(())
}

/// 将一次被引入文件的编译结果合并进「包」。
///
/// 可见性说明：显式 `$引入` 仍**整体并入**（含私有 `[函数]`）——库内部 `[公开函数]` 调用同库
/// `[函数]`（私有）依赖这些私有词条也被并入。私有全局函数的**不外泄**由运行时 **owner 归属
/// 隔离**保证：库带来的词条在合并前被打上 `owner = Some(库名)`（见 [`mark_owner`]），
/// `$名$` 解析时按 caller owner 过滤（见 `interp::run_func_indexed`）。
///
/// 仅带别名的引入（`f_header_name` 非空）给 `函数` / `公开函数` 加 `别名.` 前缀做命名空间隔离。
///
/// 另注：私有全局函数**不出现在公开函数清单**（[`auto_import_funcs`]）、也**不被隐式自动引入库
/// 导出**（见 `parser` 的自动引入合并只收 `公开函数`）。
fn merge_import_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    for (k, v) in z.dic_funcs.iter() {
        let entry = pkg.dic_funcs.entry(k.clone()).or_default();
        if !f_header_name.is_empty() && (k == "函数" || k == "公开函数") {
            for d in v {
                let mut nd = (**d).clone();
                nd.trigger = format!("{}.{}", f_header_name, nd.trigger);
                entry.push(Arc::new(nd));
            }
        } else {
            entry.extend(v.iter().cloned());
        }
    }
    for (name, class) in z.class.iter() {
        // 注入原生类快照由 parser 统一补入，不从库搬运（否则会污染 `my_func`，阻塞编译缓存）。
        if !class.fn_map.is_empty() && class.dic_funcs.is_empty() {
            continue;
        }
        pkg.class
            .entry(name.clone())
            .or_insert_with(|| class.clone());
        // 类词条只留在 `class` 里（方法经 `$实例.方法$` 解析）。
        // 不能并进 `pkg.dic_funcs`：那会让同名类方法变成全局函数，遮蔽引入方的
        // 同名 `[函数]` / `[公开函数]`（如用户端兼容回复函数 `$发送文本$`）。
        for (k, f) in class.fn_map.iter() {
            pkg.my_func.entry(k.clone()).or_insert_with(|| f.clone());
        }
    }
    for (k, v) in z.my_func.iter() {
        pkg.my_func.entry(k.clone()).or_insert_with(|| v.clone());
    }
    pkg.refresh_has_classes();
    *pkg.class_values.lock().unwrap() = None;
}

/// 将 `.n` 词库资源编译并序列化（简化 JSON 字节）。
/// 无法序列化（含 bot 注入）时返回 `None`。资源为加密词库时标记整条编译链禁用缓存。
fn compile_dic_resource(dic_path: &str, raw: &[u8], stack: &mut ImportStack) -> Option<Value> {
    let mut lines = crate::util::split_lines(raw);
    let mut raw2 = raw.to_vec();
    let mut encrypted = false;
    if lines.len() == 1 {
        let key = dic_key();
        if let Ok(plain) = decrypt_dic(&crate::util::remove_comments(&lines[0]), &key) {
            lines = crate::util::split_lines(plain.as_bytes());
            raw2 = plain.into_bytes();
            encrypted = true;
        }
    }
    if encrypted {
        stack.encrypted = true;
    }
    let split = crate::parser::build_dic(dic_path, &lines);
    let _ = dic_hash_bytes(&raw2);
    marshal_build_value(&split)
        .ok()
        .map(|b| Value::Bytes(Arc::new(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编译产物序列化必须保留 `private` 与 `owner`：编译缓存命中后仍需按 owner 做运行时隔离。
    #[test]
    fn marshal_preserves_private_and_owner() {
        let mut v = BuildValue::new();
        let mut d = BuildDic::new("工具");
        d.private = true;
        d.owner = Some(Arc::<str>::from("LibX"));
        v.dic_funcs
            .entry("函数".to_string())
            .or_default()
            .push(Arc::new(d));

        let bytes = marshal_build_value(&v).unwrap();
        let back = unmarshal_build_value(&bytes).unwrap();
        let e = &back.dic_funcs["函数"][0];
        assert!(e.private);
        assert_eq!(e.owner.as_deref(), Some("LibX"));
    }

    /// 显式引入库时，库快照里的注入原生类不应搬进 `my_func`（否则会阻塞编译缓存序列化）。
    #[test]
    fn merge_import_skips_injected_class_snapshots() {
        let mut pkg = BuildValue::new();
        let mut z = BuildValue::new();
        let mut methods: HashMap<String, crate::model::NasFunc> = HashMap::new();
        methods.insert(
            "压缩".to_string(),
            Arc::new(
                |_d: &mut crate::inputs::DicInputs| -> crate::error::Result<Value> {
                    Ok(Value::Str(String::new()))
                },
            ) as crate::model::NasFunc,
        );
        z.class.insert(
            "ZIP".to_string(),
            Arc::new(DicClass {
                local_value: Val::arc(),
                dic_funcs: Arc::new(HashMap::new()),
                fn_map: Arc::new(methods),
            }),
        );

        merge_import_value(&mut pkg, z, "");
        assert!(!pkg.class.contains_key("ZIP"));
        assert!(pkg.my_func.is_empty());
    }
}
