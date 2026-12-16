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
use crate::model::{
    BuildDic, BuildValue, BuildWarning, DicClass, EnumDecl, EnumVariant, InterfaceDecl,
    InterfaceImpl, InterfaceMethod, NasFunc,
};
use crate::value::{Val, Value};

pub const MAX_IMPORT_FILE_SIZE: u64 = 64 << 20;
pub const MAX_IMPORT_DEPTH: usize = 64;
pub const MAX_IMPORT_FILE_COUNT: usize = 1024;
pub const PRIVATE_DIR_NAME: &str = "private";
/// 词库缓存格式版本；缓存字段结构变化后递增（26 → 27 包目录合并，27 → 28 移除成员类型，
/// 28 → 29 `json_fields` 改为保存完整字段类型文本，29 → 30 结构体字段元数据按库隔离，
/// 30 → 31 构建告警新增同名函数重复定义，31 → 32 编译产物新增结构体名集合 `json_names`）。
pub const DIC_CACHE_VERSION: i64 = 33;

static DICT_KEY: LazyLock<Mutex<Vec<u8>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 设置词库解密密钥。
pub fn set_dic_key(key: &[u8]) {
    *DICT_KEY.lock().unwrap() = key.to_vec();
}

/// 读取当前词库解密密钥。
pub fn dic_key() -> Vec<u8> {
    DICT_KEY.lock().unwrap().clone()
}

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

/// 记忆条目上限：超出直接清空，避免长期进程里条目无限增长。
const FILE_HASH_MEMO_MAX: usize = 8192;

/// 词库文件内容指纹的记忆：文件未改动时避免重复读盘与哈希。
struct FileHashMemo {
    len: u64,
    modified: Option<std::time::SystemTime>,
    hash: String,
    lines: usize,
}

static FILE_HASH_MEMO: LazyLock<Mutex<HashMap<String, FileHashMemo>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 取文件内容哈希与原始行数；大小与修改时间都没变时命中记忆，不重复读全文。
pub(crate) fn memoized_file_hash(path: &str) -> Option<(String, usize)> {
    let full = import_target_abs(path);
    let meta = fs::metadata(&full).ok()?;
    let key = full.to_string_lossy().into_owned();
    let len = meta.len();
    let modified = meta.modified().ok();
    {
        let g = FILE_HASH_MEMO.lock().unwrap();
        if let Some(e) = g.get(&key) {
            if e.len == len && e.modified == modified {
                return Some((e.hash.clone(), e.lines));
            }
        }
    }
    let bytes = fs::read(&full).ok()?;
    let hash = dic_hash_bytes(&bytes);
    let lines = crate::util::split_lines(&bytes).len();
    let entry = FileHashMemo {
        len,
        modified,
        hash: hash.clone(),
        lines,
    };
    let mut g = FILE_HASH_MEMO.lock().unwrap();
    if g.len() >= FILE_HASH_MEMO_MAX {
        g.clear();
    }
    g.insert(key, entry);
    Some((hash, lines))
}

/// 字符串 sha256 十六进制摘要。
pub fn dic_hash(s: &str) -> String {
    dic_hash_bytes(s.as_bytes())
}

fn to_slash(p: &str) -> String {
    p.replace('\\', "/")
}

fn current_dir_path() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// 把可能是绝对路径的词库路径归一为虚拟路径（private/... / lib/... / pkg/...）。
fn to_app_rel(dic_path: &str) -> String {
    match app_rel_path(dic_path) {
        Some(v) => v,
        None => to_slash(dic_path),
    }
}

/// 词法规范化：转绝对路径并消解 . / ..（不解析符号链接，等价 filepath.Abs+Clean）。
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

/// 组件比较：Windows 路径不区分大小写，逐字节比较会把 `c:` 与 `C:` 当成不同路径，
/// 从而把同一目录下的目标误判为越界。
fn component_eq(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        let l = left.to_string_lossy();
        let r = right.to_string_lossy();
        return l.eq_ignore_ascii_case(&r);
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// 词法相对路径（等价 filepath.Rel，不解析符号链接）。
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
    while common < rc.len() && common < tc.len() && component_eq(&rc[common], &tc[common]) {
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

/// 判断 target 是否位于 root 之内（含 root 本身）。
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

/// 逐个分量检查 target（须位于 root 内）路径上是否存在重解析点 （符号链接 / 目录联接等）。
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
            // 无法检查（权限/竞态）时按存在重解析点处理，宁可拒绝也不放行。
            Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

/// 虚拟路径 → 绝对路径：pkg/... 走全局根 <程序目录>/pkg，cloud-pkg/... 走源码树根，其余走应用数据目录。
pub(crate) fn import_target_abs(rel_path: &str) -> PathBuf {
    if Path::new(rel_path).is_absolute() || has_drive_prefix(rel_path) {
        return normalize_abs(Path::new(rel_path));
    }
    let s = to_slash(rel_path);
    let trimmed = s.trim_start_matches("./");
    let pkg_prefix = format!("{}/", crate::layout::PACKAGE_DIR_NAME);
    if trimmed == crate::layout::PACKAGE_DIR_NAME {
        return normalize_abs(&crate::layout::pkg_root());
    }
    if let Some(rest) = trimmed.strip_prefix(&pkg_prefix) {
        return normalize_abs(&crate::layout::pkg_root().join(rest));
    }
    let cloud_prefix = format!("{}/", crate::layout::CLOUD_PACKAGE_DIR_NAME);
    if trimmed == crate::layout::CLOUD_PACKAGE_DIR_NAME {
        return normalize_abs(&crate::layout::cloud_pkg_root());
    }
    if let Some(rest) = trimmed.strip_prefix(&cloud_prefix) {
        return normalize_abs(&crate::layout::cloud_pkg_root().join(rest));
    }
    normalize_abs(&crate::layout::app_dir_path().join(rel_path))
}

/// 供 layout 等模块按同一套基准解析虚拟路径。
pub(crate) fn abs_path_of(path: &str) -> PathBuf {
    import_target_abs(path)
}

/// 绝对路径 / 虚拟路径 → 统一的虚拟路径（private/...、lib/...、pkg/...）。
pub fn app_rel_path(path: &str) -> Option<String> {
    if !Path::new(path).is_absolute() && !has_drive_prefix(path) {
        let rel = path_join("", &to_slash(path));
        if rel.is_empty() || rel == "." || rel == ".." || rel.starts_with("../") {
            return None;
        }
        return Some(rel);
    }
    let abs = normalize_abs(Path::new(path));
    let app = normalize_abs(&crate::layout::app_dir_path());
    if is_within(&app, &abs) {
        let rel = to_slash(&rel_from(&app, &abs).to_string_lossy());
        if rel.is_empty() || rel == "." {
            return None;
        }
        return Some(rel);
    }
    let pkg = normalize_abs(&crate::layout::pkg_root());
    if is_within(&pkg, &abs) {
        let rel = to_slash(&rel_from(&pkg, &abs).to_string_lossy());
        if rel.is_empty() || rel == "." {
            return None;
        }
        return Some(format!("{}/{}", crate::layout::PACKAGE_DIR_NAME, rel));
    }
    let cloud = normalize_abs(&crate::layout::cloud_pkg_root());
    if is_within(&cloud, &abs) {
        let rel = to_slash(&rel_from(&cloud, &abs).to_string_lossy());
        if rel.is_empty() || rel == "." {
            return None;
        }
        return Some(format!("{}/{}", crate::layout::CLOUD_PACKAGE_DIR_NAME, rel));
    }
    None
}

/// 从词库路径解析所属库名：只有 `pkg/<库名>/...` 属于库，其它路径返回 None。
pub fn lib_owner_from_path(path: &str) -> Option<String> {
    let abs = import_target_abs(path);
    owner_from_root(&crate::layout::pkg_root(), &abs)
}

/// 库根清单里声明的适配号：`适配版本 = N`。返回 (库根, 库名, 字段原文)。
/// 覆盖全局 pkg、cloud-pkg 与多根工作区里的本地库；不在库目录内返回 None。
fn lib_adapter_decl(entry: &str) -> Option<(String, String, String)> {
    let root = lib_root_of(entry)?;
    let owner = root
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())?
        .to_string();
    let ini = path_join(&root, "nebula.ini");
    let text = read_app_text(&ini)?;
    for raw in text.lines() {
        if let Some((k, v)) = raw.trim().split_once('=') {
            if k.trim() == "适配版本" {
                let v = v.trim();
                if !v.is_empty() {
                    return Some((root, owner, v.to_string()));
                }
            }
        }
    }
    None
}

/// 适配号不一致时的警告文案；一致返回 None，非法值也给出提示。
fn adapter_mismatch_text(lib: &str, declared: &str, current: u32) -> Option<String> {
    let Ok(v) = declared.trim().parse::<u32>() else {
        return Some(format!(
            "库「{lib}」的 适配版本「{declared}」不是正整数，无法判断兼容性；请检查库根 nebula.ini。"
        ));
    };
    if v == current {
        return None;
    }
    if v < current {
        Some(format!(
            "库「{lib}」适配版本 {v} 低于当前引擎适配版本 {current}：库未跟上引擎更新，可能不兼容，请更新该库。"
        ))
    } else {
        Some(format!(
            "库「{lib}」适配版本 {v} 高于当前引擎适配版本 {current}：库需要更新的引擎，请升级引擎后再使用。"
        ))
    }
}

fn owner_from_root(root: &Path, abs: &Path) -> Option<String> {
    let root = normalize_abs(root);
    let abs = normalize_abs(abs);
    if !is_within(&root, &abs) {
        return None;
    }
    let rel = to_slash(&rel_from(&root, &abs).to_string_lossy());
    let first = rel.split('/').find(|s| !s.is_empty())?;
    if root.join(first).join("main.n").is_file() {
        return Some(first.to_string());
    }
    None
}

/// 读取 pkg/ / 私有目录下的文件字节：只读磁盘。
pub fn read_app_bytes(path: &str) -> Option<Vec<u8>> {
    fs::read(import_target_abs(path)).ok()
}

/// 读取应用数据目录下的文本文件（只读磁盘）。
pub fn read_app_text(path: &str) -> Option<String> {
    read_app_bytes(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 路径对应的文件是否存在（只读磁盘）。
fn app_file_exists(path: &str) -> bool {
    import_target_abs(path).is_file()
}

/// 按 / 拼接并消解 . / ..，统一正斜杠；任一侧是绝对路径时保留根（Linux 的 `/`）。
fn path_join(a: &str, b: &str) -> String {
    let rooted = a.starts_with('/') || b.starts_with('/');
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
    if rooted {
        format!("/{}", segs.join("/"))
    } else {
        segs.join("/")
    }
}

/// 判断路径是否以 Windows 盘符前缀开头（如 C:）。
fn has_drive_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    if b.len() < 2 || b[1] != b':' {
        return false;
    }
    b[0].is_ascii_alphabetic()
}

/// 判断单个路径分量是否为目录回退（..）。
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
    if trimmed.contains("://") {
        return Err(EngineError::new(format!(
            "不支持 URL 引入：{}；请先 install <模块>@<版本> -g",
            raw
        )));
    }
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
pub fn ensure_within_private(rel_path: &str, private_rel: &str) -> Result<()> {
    let abs_target = import_target_abs(rel_path);
    if Path::new(rel_path).is_absolute() || has_drive_prefix(rel_path) {
        for extra in crate::layout::extra_library_roots() {
            if is_within(&extra, &abs_target) {
                if path_has_reparse_point(&extra, &abs_target)? {
                    return Err(EngineError::new(format!(
                        "引入目标经符号链接/目录联接越界：{}",
                        rel_path
                    )));
                }
                return Ok(());
            }
        }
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
    if !is_within(&root, &abs_target) {
        for shared in [
            normalize_abs(&crate::layout::pkg_root()),
            normalize_abs(&crate::layout::cloud_pkg_root()),
            normalize_abs(&abs_base.join(Path::new(crate::layout::LIB_DIR_NAME))),
        ] {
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

/// 将顶层词库 / 资源路径规范化为统一的文件路径（<私有目录>/xxx.n）。
pub fn import_file_path(name: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        private_rel.to_string()
    };
    let name = to_slash(name);
    if Path::new(&name).is_absolute() || has_drive_prefix(&name) {
        return name;
    }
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

/// 解析库目标的虚拟路径（相对当前词库文件所在目录，即 dic_path 的父目录）。
pub fn resolve_import_path(dic_path: &str, target: &str, private_rel: &str) -> String {
    let private_rel = if private_rel.is_empty() {
        PRIVATE_DIR_NAME.to_string()
    } else {
        to_slash(private_rel)
    };
    let target = to_slash(target);
    let dic = to_app_rel(dic_path);
    let dir = match dic.rfind('/') {
        Some(i) => dic[..i].to_string(),
        None => String::new(),
    };
    if dir.is_empty() {
        path_join(&private_rel, &target)
    } else if Path::new(&dir).is_absolute() || has_drive_prefix(&dir) {
        to_slash(&normalize_abs(&Path::new(&dir).join(&target)).to_string_lossy())
    } else {
        path_join(&dir, &target)
    }
}

struct DicFileContent {
    lines: Vec<String>,
    raw: Vec<u8>,
    encrypted: bool,
}

/// 读取词库文件内容：单行密文则整块解密后重新切分。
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

/// 目录引入的入口文件：只认 main.n。
fn dir_entry_file(dir: &str) -> Option<String> {
    let p = path_join(dir, "main.n");
    if app_file_exists(&p) {
        Some(p)
    } else {
        None
    }
}

/// 库入口文件所属的库根目录（`pkg/库名/main.n` → `pkg/库名`）。
fn entry_parent(entry: &str) -> String {
    entry
        .rsplit_once(['/', '\\'])
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

/// 目录是否为库根：存在入口 main.n。
fn lib_dir_here(dir: &str) -> bool {
    app_file_exists(&path_join(dir, "main.n"))
}

/// 文件是否为包入口 main.n。
fn file_name_is_main(path: &str) -> bool {
    path.rsplit_once(['/', '\\'])
        .map(|(_, n)| n.eq_ignore_ascii_case("main.n"))
        .unwrap_or(false)
}

/// 目录是否按「词库包」整体编译：含 main.n，且是库根（有 nebula.ini）或库内子包目录（无 nebula.ini）。
/// 库根与子包都按包语义合并同目录全部顶层 .n；`_` / `.` 开头的文件是独立执行入口，不参与合并。
pub fn is_package_dir(dir: &str) -> bool {
    if !lib_dir_here(dir) {
        return false;
    }
    if app_file_exists(&path_join(dir, "nebula.ini")) {
        return true;
    }
    let parent = entry_parent(dir);
    !parent.is_empty() && app_file_exists(&path_join(&parent, "nebula.ini"))
}

/// 包目录下参与合并的顶层 .n：跳过 `.` / `_` 开头的文件，main.n 排最前。
pub(crate) fn package_entry_files(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let Ok(rd) = fs::read_dir(import_target_abs(dir)) else {
        return Vec::new();
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.to_ascii_lowercase().ends_with(".n") {
            continue;
        }
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        names.push(name);
    }
    names.sort_by(|a, b| {
        let am = a.eq_ignore_ascii_case("main.n");
        let bm = b.eq_ignore_ascii_case("main.n");
        bm.cmp(&am)
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
    });
    names.into_iter().map(|n| path_join(dir, &n)).collect()
}

/// 给定入口文件是 main.n 且所在目录为词库包时，返回该目录；否则 None。
pub fn package_main_dir(path: &str) -> Option<String> {
    let dir = entry_parent(path);
    let name = path
        .rsplit_once(['/', '\\'])
        .map(|(_, n)| n)
        .unwrap_or(path);
    if !name.eq_ignore_ascii_case("main.n") || !is_package_dir(&dir) {
        return None;
    }
    Some(dir)
}

/// 词库包指纹的目录签名记忆：成员文件名 / 大小 / 修改时间都不变时复用上次结果。
static PACKAGE_HASH_MEMO: LazyLock<
    Mutex<HashMap<String, (Vec<(String, u64, Option<std::time::SystemTime>)>, String)>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// 词库包的内容指纹：main.n 与同目录其余顶层 .n 的哈希拼接，供编译缓存判定过期。
pub fn package_hash(path: &str) -> Option<String> {
    let dir = package_main_dir(path)?;
    let files = package_entry_files(&dir);
    // 先取成员签名：文件都没动时直接复用整包指纹，避免逐文件读盘哈希。
    let mut sig = Vec::with_capacity(files.len());
    for f in &files {
        let meta = fs::metadata(import_target_abs(f)).ok()?;
        sig.push((f.clone(), meta.len(), meta.modified().ok()));
    }
    {
        let g = PACKAGE_HASH_MEMO.lock().unwrap();
        if let Some((s, h)) = g.get(&dir) {
            if *s == sig {
                return Some(h.clone());
            }
        }
    }
    let mut acc = String::new();
    for f in &files {
        acc.push_str(&memoized_file_hash(f)?.0);
        acc.push('|');
    }
    let hash = dic_hash(&acc);
    let mut g = PACKAGE_HASH_MEMO.lock().unwrap();
    if g.len() >= FILE_HASH_MEMO_MAX {
        g.clear();
    }
    g.insert(dir, (sig, hash.clone()));
    Some(hash)
}

/// 把 main.n 所在目录按词库包整体编译（包语义）。
pub fn build_package_from_main(main_path: &str) -> Result<BuildValue> {
    let dir = import_target_abs(&entry_parent(main_path));
    build_dic_from_dir(&dir)
}

/// 当前词库文件所属库根（虚拟路径，如 `pkg/管理面板` / `cloud-pkg/管理面板`）；
/// 文件不在含 main.n 的库里时返回 None。`@/` 引入与路径读写都以它为基准。
pub(crate) fn lib_root_of(dic_path: &str) -> Option<String> {
    let abs = normalize_abs(&import_target_abs(dic_path));
    for (root, dir_name) in [
        (crate::layout::pkg_root(), crate::layout::PACKAGE_DIR_NAME),
        (
            crate::layout::cloud_pkg_root(),
            crate::layout::CLOUD_PACKAGE_DIR_NAME,
        ),
    ] {
        let Some(owner) = owner_from_root(&root, &abs) else {
            continue;
        };
        let cand = path_join(dir_name, &owner);
        if lib_dir_here(&cand) {
            return Some(cand);
        }
    }
    // 独立库目录（多根工作区里的单独库仓库）：向上找同时含 nebula.ini 与 main.n 的目录。
    for extra in crate::layout::extra_library_roots() {
        if !is_within(&extra, &abs) {
            continue;
        }
        let mut cur = abs.parent().map(|p| p.to_path_buf());
        while let Some(d) = cur {
            if d.join("nebula.ini").is_file() && d.join("main.n").is_file() {
                return Some(to_slash(&normalize_abs(&d).to_string_lossy()));
            }
            if !is_within(&extra, &d) {
                break;
            }
            if d == extra {
                break;
            }
            cur = d.parent().map(|p| p.to_path_buf());
        }
    }
    None
}

/// 库目标形态：只有 1 段平铺库名；含 `/` 的目标按「库/子包」或文件解析，返回 None。
/// 纯名字，不含扩展名 / 通配 / 相对前缀。
pub(crate) fn lib_target_name(target: &str) -> Option<String> {
    let t = target.trim();
    if t.is_empty()
        || t.starts_with('@')
        || t.starts_with('.')
        || t.starts_with('/')
        || t.starts_with("pkg/")
        || t.contains('\\')
        || t.contains('*')
        || t.ends_with(".n")
    {
        return None;
    }
    let t = to_slash(t);
    let segs: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() != 1 {
        return None;
    }
    Some(segs[0].to_string())
}

/// 解析 `@/` 引入目标：相对当前词库所属库根（不在库内时相对当前词库目录），
/// 目标必须是含 main.n 的子库目录。
fn resolve_at_import(
    dic_path: &str,
    private_rel: &str,
    target: &str,
) -> Result<(String, String)> {
    let rest = target
        .trim()
        .strip_prefix("@/")
        .unwrap_or("")
        .trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        return Err(EngineError::new(format!(
            "引入目标为空（@/ 后需写库内子库路径）：{}",
            target
        )));
    }
    let base = if let Some(root) = lib_root_of(dic_path) {
        path_join(&root, rest)
    } else {
        resolve_import_path(dic_path, rest, private_rel)
    };
    if let Some(entry) = dir_entry_file(&base) {
        return Ok((base, entry));
    }
    // 库根散装词库（如 `@/公共` → `<库根>/公共.n`）：库内显式引入同一份命名空间。
    let file = format!("{base}.n");
    if app_file_exists(&file) {
        return Ok((entry_parent(&file), file));
    }
    if import_target_abs(&base).is_dir() {
        return Err(EngineError::new(format!(
            "目录引入缺少入口词库（main.n）：{}",
            target
        )));
    }
    Err(EngineError::new(format!(
        "库不存在（@/ 相对当前库根，须为含 main.n 的目录）：{}",
        target
    )))
}

/// 解析普通引入目标：只在 `<程序目录>/pkg/` 下按平铺库解析（静态检查期回退 `cloud-pkg/`）。
/// 返回 (库名/路径, 入口文件, 是否全局 pkg 库)。
fn resolve_pkg_library(target: &str) -> Result<(String, String, bool)> {
    let t = to_slash(target.trim());
    let t = t.trim_start_matches("./").trim_matches('/');
    if t.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", target)));
    }
    if t.starts_with('@') {
        return Err(EngineError::new(format!(
            "不支持的引入目标（库内子库请用 @/ 前缀）：{}",
            target
        )));
    }
    let segs: Vec<&str> = t.split('/').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Err(EngineError::new(format!("引入目标为空：{}", target)));
    }
    for (prefix, is_pkg) in [
        (crate::layout::PACKAGE_DIR_NAME, true),
        (crate::layout::CLOUD_PACKAGE_DIR_NAME, false),
    ] {
        let base = path_join(prefix, t);
        if segs.len() == 1 {
            if import_target_abs(&base).is_dir() {
                return match dir_entry_file(&base) {
                    Some(entry) => {
                        if is_pkg {
                            crate::pkg_index::ensure_imported_library_indexed(
                                &t,
                                &crate::layout::lib_dir(&t),
                            );
                        }
                        Ok((t.to_string(), entry, is_pkg))
                    }
                    None => Err(EngineError::new(format!(
                        "库缺少入口词库（main.n）：{}",
                        target
                    ))),
                };
            }
        } else {
            // 第一段必须是真实存在的平铺库目录，避免把任意目录当成库子包。
            if !lib_dir_here(&path_join(prefix, segs[0])) {
                continue;
            }
            if let Some(entry) = dir_entry_file(&base) {
                if is_pkg {
                    crate::pkg_index::ensure_imported_library_indexed(
                        segs[0],
                        &crate::layout::lib_dir(segs[0]),
                    );
                }
                return Ok((t.to_string(), entry, false));
            }
            return Err(EngineError::new(format!(
                "目录引入缺少入口词库（main.n）：{}",
                target
            )));
        }
    }
    // 多根工作区 / 多工作目录：额外工作目录里登记的独立库（已按名称缓存，不反复扫描）。
    if let Some(lib_dir) = crate::layout::extra_library_dir(segs[0]) {
        let rel = segs[1..].join("/");
        if rel.is_empty() {
            if lib_dir.join("main.n").is_file() {
                let entry = lib_dir.join("main.n");
                return Ok((
                    t.to_string(),
                    to_slash(&normalize_abs(&entry).to_string_lossy()),
                    true,
                ));
            }
        } else {
            let entry = lib_dir.join(&rel).join("main.n");
            if entry.is_file() {
                return Ok((
                    t.to_string(),
                    to_slash(&normalize_abs(&entry).to_string_lossy()),
                    false,
                ));
            }
            return Err(EngineError::new(format!(
                "目录引入缺少入口词库（main.n）：{}",
                target
            )));
        }
    }
    Err(EngineError::new(format!(
        "库不存在（库必须是 pkg/ 下含 main.n 的目录；只写「库名」）：{}",
        target
    )))
}

static IMPORTED_LIBS: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String)>>> =
    std::sync::OnceLock::new();

fn imported_libs_slot() -> &'static std::sync::Mutex<Vec<(String, String)>> {
    IMPORTED_LIBS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 已引入的库（(库名, 入口词库绝对路径)，按首次引入顺序）。
pub fn imported_libs() -> Vec<(String, String)> {
    imported_libs_slot()
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

fn record_imported_lib(name: &str, entry: &str) {
    if let Ok(mut v) = imported_libs_slot().lock() {
        if v.iter().any(|(n, _)| n == name) {
            return;
        }
        v.push((name.to_string(), entry.to_string()));
    }
}

/// 库入口带进来的生命周期词条改名：初始化 → 库初始化::<库名>、 头部代码（@头部）→ 库初始化::<库名>::中间件。
fn transform_lib_entry(pkg: &mut BuildValue, lib_name: &str) {
    pkg.is_lib = true;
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

/// 给「库带来的全部词条」打上 owner = Some(库名)：遍历 dic_funcs 的所有类别 （函数 / 公开函数 / 内部 / 函数:类 / …）以及 class 下每个类的 dic_funcs（类方法）。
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

/// 撞名编译告警：显式 $引入 <库名>$ 带入的私有全局函数（[函数]X，private 且 owner 非空）若与引入方自身（owner = None）的同名 函数 / 公开函数 冲突。
pub fn lib_private_conflict_warnings(
    dic_funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    file: &str,
) -> Vec<BuildWarning> {
    let mut own: HashSet<String> = HashSet::new();
    for cat in ["函数", "公开函数"] {
        if let Some(list) = dic_funcs.get(cat) {
            for e in list {
                if e.owner.is_none() {
                    own.insert(e.trigger.clone());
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
            let n = e.trigger.clone();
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

/// 同文件重复定义告警：本文件里同名顶层 `[函数]` / `[公开函数]` 被定义了多次。
///
/// 运行期按注册顺序查函数表，只有先定义的那份会命中，后面的定义是死代码；
/// 同一份源码被多条引入链带入时（行号相同）只算一次定义，不报。
pub fn duplicate_function_warnings(
    dic_funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
    file: &str,
) -> Vec<BuildWarning> {
    let mut defs: Vec<&BuildDic> = Vec::new();
    for cat in ["函数", "公开函数"] {
        let Some(list) = dic_funcs.get(cat) else {
            continue;
        };
        for e in list {
            if e.source_path.as_ref() == file {
                defs.push(e);
            }
        }
    }
    defs.sort_by_key(|e| e.trigger_line);
    let mut first: HashMap<&str, i64> = HashMap::new();
    let mut ws = Vec::new();
    for e in defs {
        match first.get(e.trigger.as_str()) {
            Some(&line) if line != e.trigger_line => ws.push(BuildWarning::new(
                crate::diagnostic::code::DUPLICATE_FUNCTION,
                "warning",
                file,
                e.trigger_line,
                1,
                format!(
                    "函数 {} 重复定义：第 {} 行已定义过同名函数，运行期只命中先定义的那份，这里的定义不会生效",
                    e.trigger, line
                ),
            )),
            Some(_) => {}
            None => {
                first.insert(e.trigger.as_str(), e.trigger_line);
            }
        }
    }
    ws
}

fn build_dic_to_json(d: &BuildDic) -> serde_json::Value {
    let code = crate::compile::encode_instrs(&d.precompiled_instrs());
    serde_json::json!({
        "trigger": d.trigger,
        "text": d.text,
        "line_nums": d.line_nums,
        "param_rule": d.param_rule,
        "ret_type": d.ret_type.as_ref().map(|t| t.display()),
        "type_params": d.type_params,
        "desc": d.desc,
        "trigger_line": d.trigger_line,
        "private": d.private,
        "owner": d.owner.as_deref(),
        "source_lib": d.source_lib.as_deref(),
        "source_path": d.source_path.as_ref(),
        "auto_import": d.auto_import,
        "decorators": d.decorators,
        "pointer_var": d.pointer_var,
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
    let compiled_lines = match j.get("code").and_then(|c| c.as_str()) {
        Some(code) => std::sync::Arc::new(crate::model::CompiledBody::lazy(code.to_string())),
        None => std::sync::Arc::new(crate::model::CompiledBody::none()),
    };
    let compiled = std::sync::Arc::new(crate::model::CompiledBody::none());
    let type_params = strs("type_params");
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
        ret_type: j
            .get("ret_type")
            .and_then(|v| v.as_str())
            .and_then(|s| crate::types::parse_type_in(s, &type_params).ok()),
        type_params,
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
        source_path: Arc::<str>::from(j.get("source_path").and_then(|v| v.as_str()).unwrap_or("")),
        private: j.get("private").and_then(|v| v.as_bool()).unwrap_or(false),
        auto_import: j
            .get("auto_import")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        decorators: j
            .get("decorators")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        pointer_var: j
            .get("pointer_var")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        compiled,
        compiled_lines,
        compiled_debug: Arc::new(crate::model::CompiledBody::none()),
        compiled_lines_debug: Arc::new(crate::model::CompiledBody::none()),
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

/// 序列化可序列化的编译产物子集；含 bot 注入（my_func 非空或非注入类的方法非空）时返回 None。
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
    let mut interface_obj = serde_json::Map::new();
    for (name, decl) in &v.interfaces {
        let methods: Vec<serde_json::Value> = decl
            .methods
            .iter()
            .map(|m| {
                serde_json::json!({
                    "name": m.name,
                    "params": m.params,
                    "ret_type": m.ret_type,
                })
            })
            .collect();
        interface_obj.insert(
            name.clone(),
            serde_json::json!({ "methods": methods, "line": decl.line }),
        );
    }
    let interface_impls: Vec<serde_json::Value> = v
        .interface_impls
        .iter()
        .map(
            |i| serde_json::json!({ "class": i.class, "interfaces": i.interfaces, "line": i.line }),
        )
        .collect();
    let mut enum_obj = serde_json::Map::new();
    for (name, decl) in &v.enums {
        let variants: Vec<serde_json::Value> = decl
            .variants
            .iter()
            .map(|x| serde_json::json!({ "name": x.name, "fields": x.fields }))
            .collect();
        enum_obj.insert(
            name.clone(),
            serde_json::json!({ "variants": variants, "line": decl.line }),
        );
    }
    let mut json_fields_obj = serde_json::Map::new();
    for (name, fields) in &v.json_fields {
        let fields: Vec<serde_json::Value> = fields
            .iter()
            .map(|(field, ty)| serde_json::json!({ "name": field, "type": ty.display() }))
            .collect();
        json_fields_obj.insert(name.clone(), serde_json::Value::Array(fields));
    }
    let mut res_obj = serde_json::Map::new();
    for (k, val) in &v.resources {
        res_obj.insert(k.clone(), crate::util::value_to_json(val));
    }
    let mut json_names: Vec<String> = v.json_names.iter().cloned().collect();
    json_names.sort();
    let once: Vec<String> = v.once_resources.iter().cloned().collect();
    let deco_vars: Vec<serde_json::Value> = v
        .deco_vars
        .iter()
        .map(|(owner, name, funcs)| serde_json::json!({ "owner": owner, "name": name, "funcs": funcs }))
        .collect();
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
        "interfaces": serde_json::Value::Object(interface_obj),
        "interface_impls": interface_impls,
        "enums": serde_json::Value::Object(enum_obj),
        "json_fields": serde_json::Value::Object(json_fields_obj),
        "json_names": json_names,
        "bot_imports": v.bot_imports,
        "warnings": warnings,
        "resources": serde_json::Value::Object(res_obj),
        "once_resources": once,
        "deco_vars": deco_vars,
    }))
}

/// 从序列化 JSON 重建 BuildValue（MyFunc 与 Class.Fn 为空）。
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
            let local_value = Val::arc();
            local_value.set_class_name(Some(name.clone()));
            m.insert(
                name.clone(),
                Arc::new(DicClass {
                    local_value,
                    dic_funcs: Arc::new(funcs_from_json(cf)),
                    fn_map: Arc::new(HashMap::new()),
                }),
            );
        }
        v.class = m;
        // 缓存不保存类定义 Val：重建后按 dic_funcs 里的 静态/属性 词条还原。
        crate::model::apply_class_metadata(&v.class);
        v.refresh_has_classes();
    }
    if let Some(io) = j.get("interfaces").and_then(|x| x.as_object()) {
        for (name, decl) in io {
            let methods = decl
                .get("methods")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|m| {
                            let mname = m.get("name")?.as_str()?.to_string();
                            let params =
                                m.get("params").and_then(|x| x.as_u64()).map(|n| n as usize);
                            let ret_type = m
                                .get("ret_type")
                                .and_then(|x| x.as_str())
                                .map(|s| s.to_string());
                            Some(InterfaceMethod {
                                name: mname,
                                params,
                                ret_type,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let line = decl.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.interfaces.insert(
                name.clone(),
                InterfaceDecl {
                    name: name.clone(),
                    methods,
                    line,
                },
            );
        }
    }
    if let Some(a) = j.get("interface_impls").and_then(|x| x.as_array()) {
        for i in a {
            let Some(class) = i.get("class").and_then(|x| x.as_str()) else {
                continue;
            };
            let interfaces = i
                .get("interfaces")
                .and_then(|x| x.as_array())
                .map(|xs| {
                    xs.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let line = i.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.interface_impls.push(InterfaceImpl {
                class: class.to_string(),
                interfaces,
                line,
            });
        }
    }
    if let Some(eo) = j.get("enums").and_then(|x| x.as_object()) {
        for (name, decl) in eo {
            let variants = decl
                .get("variants")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| {
                            let vname = v.get("name")?.as_str()?.to_string();
                            let fields = v
                                .get("fields")
                                .and_then(|f| f.as_array())
                                .map(|fs| {
                                    fs.iter()
                                        .filter_map(|f| f.as_str().map(|s| s.to_string()))
                                        .collect()
                                })
                                .unwrap_or_default();
                            Some(EnumVariant {
                                name: vname,
                                fields,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let line = decl.get("line").and_then(|x| x.as_i64()).unwrap_or(0);
            v.enums.insert(
                name.clone(),
                EnumDecl {
                    name: name.clone(),
                    variants,
                    line,
                },
            );
        }
    }
    if let Some(jf) = j.get("json_fields").and_then(|x| x.as_object()) {
        for (name, fields) in jf {
            let defs = fields
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| {
                            let field = f.get("name")?.as_str()?.to_string();
                            let ty = f
                                .get("type")
                                .and_then(|x| x.as_str())
                                .and_then(|t| crate::types::parse_type(t).ok())
                                .unwrap_or(crate::types::Type::Any);
                            Some((field, ty))
                        })
                        .collect()
                })
                .unwrap_or_default();
            v.json_fields.insert(name.clone(), defs);
        }
    }
    if let Some(a) = j.get("json_names").and_then(|x| x.as_array()) {
        v.json_names = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    merge_injected_classes(&mut v.class);
    v.refresh_has_classes();
    if let Some(a) = j.get("bot_imports").and_then(|x| x.as_array()) {
        v.bot_imports = a
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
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
    if let Some(a) = j.get("deco_vars").and_then(|x| x.as_array()) {
        v.deco_vars = a
            .iter()
            .filter_map(|x| {
                let owner = x
                    .get("owner")
                    .and_then(|o| o.as_str())
                    .map(|s| s.to_string());
                let name = x.get("name")?.as_str()?.to_string();
                let funcs = x
                    .get("funcs")
                    .and_then(|f| f.as_array())
                    .map(|fs| {
                        fs.iter()
                            .filter_map(|f| f.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                Some((owner, name, funcs))
            })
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

/// 反序列化编译产物并重建 BuildValue。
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

/// 词库编译缓存目录（应用数据目录下的「私有目录/.dic_cache」）。
pub fn dic_cache_dir() -> String {
    crate::layout::app_dir_path()
        .join(crate::layout::private_dir_name())
        .join(".dic_cache")
        .to_string_lossy()
        .into_owned()
}

/// 返回某词库应使用的缓存目录： 词库在账号目录内时收敛到 <账号>/<私有目录>/.dic_cache，避免缓存散落到各机器人目录、 或混进网站词库目录被当作词库列出；否则用默认目录。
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

/// 某词库在指定缓存目录下的缓存文件路径（<sha256 摘要>.gob）。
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

/// 将已编码的缓存字节写入磁盘（唯一临时文件 + 原子替换）。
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

/// 读取并校验磁盘编译缓存；命中则返回重建的 BuildValue。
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

/// 删除单个词库的磁盘编译缓存（引入失败的结果不落盘，避免补装库后仍读到旧错误）。
pub fn remove_dic_cache(cache_dir: &str, dic_path: &str) {
    let _ = fs::remove_file(dic_cache_path(cache_dir, dic_path));
}

/// 清空磁盘编译缓存目录。
pub fn clear_dic_cache(cache_dir: &str) {
    let _ = fs::remove_dir_all(cache_dir);
}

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

static INJECTED_CLASSES: LazyLock<Mutex<HashMap<String, HashMap<String, NasFunc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 注册一个引擎注入的原生类（类名 -> 方法表）。同名后者覆盖前者。
pub fn register_injected_class(name: &str, methods: HashMap<String, NasFunc>) {
    INJECTED_CLASSES
        .lock()
        .unwrap()
        .insert(name.to_string(), methods);
}

// 宿主会话的注入类覆盖层（线程局部）。
//
// 会话自己的类只在 `NebulaHostCompile` 的作用域内可见，结束后自动恢复；
// 全局表（内置的 `机器人` / `事件` / `ZIP` 等）照常可见，同名时会话的类优先。
thread_local! {
    static SCOPED_CLASSES: std::cell::RefCell<Option<std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>>> =
        const { std::cell::RefCell::new(None) };
}

struct ScopedClassesGuard(Option<std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>>);

impl Drop for ScopedClassesGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        SCOPED_CLASSES.with(|c| *c.borrow_mut() = prev);
    }
}

/// 会话作用域内编译：注入类表 = 全局内置类 + 会话自己的类（同名覆盖）。panic 也会恢复。
pub fn with_scoped_classes<R>(
    classes: std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = SCOPED_CLASSES.with(|c| c.borrow_mut().replace(classes));
    let _guard = ScopedClassesGuard(prev);
    f()
}

/// 当前线程是否处于宿主会话的编译作用域。
///
/// 会话编译产物里嵌着宿主回调闭包，**不能**进编译缓存：两个会话编译同一份文本
/// 会共用同一个缓存键，第二个会话就会拿到第一个会话的方法表。
pub fn scoped_classes_active() -> bool {
    SCOPED_CLASSES.with(|c| c.borrow().is_some())
}

/// 注入原生类的快照（供 parser 每个词库注入），按类名排序以保证确定性。
pub fn injected_classes() -> Vec<(String, HashMap<String, NasFunc>)> {
    let scoped = SCOPED_CLASSES.with(|c| c.borrow().clone());
    let mut v: Vec<(String, HashMap<String, NasFunc>)> = match scoped {
        Some(extra) => {
            let mut merged = INJECTED_CLASSES.lock().unwrap().clone();
            for (k, m) in extra.iter() {
                merged.insert(k.clone(), m.clone());
            }
            merged.into_iter().collect()
        }
        None => INJECTED_CLASSES
            .lock()
            .unwrap()
            .iter()
            .map(|(k, m)| (k.clone(), m.clone()))
            .collect(),
    };
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 清空注入原生类注册表（供测试隔离）。
pub fn clear_injected_classes() {
    INJECTED_CLASSES.lock().unwrap().clear();
}

/// 注入原生类的类名集合（序列化豁免 + 反序列化重建用）。
fn injected_class_names() -> HashSet<String> {
    let mut out: HashSet<String> = INJECTED_CLASSES.lock().unwrap().keys().cloned().collect();
    if let Some(extra) = SCOPED_CLASSES.with(|c| c.borrow().clone()) {
        out.extend(extra.keys().cloned());
    }
    out
}

/// 把注入原生类并入一组已构建的类（反序列化缓存命中时调用）： 词库 / 库自身定义的类（dic_funcs 非空）优先，仅对纯注入类补上 fn_map。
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

static RESOURCE_DICS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 规范化资源词库名：去掉 @/ 前缀与首部 /，统一为正斜杠分隔的相对路径。
fn normalize_resource_name(name: &str) -> String {
    let n = name.trim();
    let n = n.strip_prefix("@/").unwrap_or(n);
    n.replace('\\', "/").trim_start_matches('/').to_string()
}

/// 注册一个资源词库（name 相对资源词库根，如 QQ默认词库.n / system/auth.n）。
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

/// 批量注册资源词库。
pub fn register_resource_dics(items: impl IntoIterator<Item = (String, String)>) {
    for (name, content) in items {
        register_resource_dic(&name, &content);
    }
}

/// 查询资源词库内容（name 不带 .n 时自动补 .n）。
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

/// 列出资源词库名（prefix 非空时仅返回该目录下的项），按名排序。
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

struct AutoImportLib {
    dir: String,
    value: Arc<BuildValue>,
}

static AUTO_IMPORTS: LazyLock<Mutex<Vec<AutoImportLib>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 把「资源词库」（[register_resource_dics] 登记的内嵌词库，如引擎自带库）里 名称以 prefix 开头的全部 .n 登记为自动引入库（prefix 为空表示全部）。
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

/// 把磁盘目录 dir（如数据目录下的 lib）里的全部 .n 登记为自动引入库， 登记名带 prefix 前缀（prefix = "lib" 时 xxx.n → @lib/xxx.n）。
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

/// 清空某个前缀的自动引入登记（只清内存表，不影响资源词库注册表）。
pub fn clear_auto_import_prefix(prefix: &str) -> usize {
    let prefix = normalize_resource_name(prefix);
    let scan = if prefix.is_empty() {
        "@".to_string()
    } else {
        format!("@{}/", prefix)
    };
    let mut g = AUTO_IMPORTS.lock().unwrap();
    let before = g.len();
    g.retain(|l| !l.dir.starts_with(&scan));
    before - g.len()
}

/// 重建某前缀的自动引入：先把内嵌库缺失的文件释放到本地目录，随后只按本地文件加载。
///
/// 引擎启动与切换工作目录共用：运行期 `lib/` 不再使用内嵌内存词库，全部以磁盘文件为准。
pub fn refresh_auto_import_dir(prefix: &str, dir: &Path) -> Result<usize> {
    #[cfg(not(target_arch = "wasm32"))]
    if prefix == crate::layout::LIB_DIR_NAME {
        // 释放失败不阻断加载：本地已有文件照常参与自动引入。
        let _ = crate::release_builtin_lib(dir);
    }
    clear_auto_import_prefix(prefix);
    add_auto_import_dir(dir, prefix)
}

/// 递归收集 dir 下的 .n 文件（目录不存在时返回空）。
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

/// 登记一条自动引入库（内容已在内存）：同名（@name）已登记则用新内容覆盖。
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

/// 已登记自动引入库的公开函数清单（类别「公开函数」）：(函数名, 参数规则)，按名排序。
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

/// 从内嵌资源树注册「资源词库」：递归收集 prefix 目录下的全部 .n， 注册名去掉 prefix 前缀（如 register_resource_dics_from_dir(&ASSETS, "资源") 会把 资源/QQ默认词库.n…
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

/// 从内嵌资源树 dir 收集 prefix 目录下的全部 .n，注册名去掉 dir 自身路径与 prefix。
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

pub struct ImportStack {
    pub deps: HashMap<String, String>,
    pub warnings: Vec<BuildWarning>,
    pub errors: Vec<BuildWarning>,
    files: HashSet<String>,
    cur_file: String,
    import_depth: usize,
    private_rel: String,
    encrypted: bool,
    /// 已检查过适配号的库（库名），避免同一库被多处引入时刷屏。
    checked_adapters: HashSet<String>,
}

pub struct LoadedImport {
    pub is_dir: bool,
    /// 目标是单个 `.n` 文件：等价于 `*` 引入，不绑定模块名，也不支持赋予值。
    pub is_file: bool,
    /// 被引入库的根目录（虚拟路径，如 `pkg/管理面板`）；解析失败时为空。
    /// 引入方在自己库根内引入子包时据此判定「库内引用」，保持全平铺。
    pub root: String,
    pub value: BuildValue,
    pub instance_name: String,
}

impl ImportStack {
    /// 创建空的引入链；private_rel 为空时回退到私有目录名。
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
            private_rel,
            encrypted: false,
            checked_adapters: HashSet::new(),
        }
    }

    /// 库根清单声明了 `适配版本` 时，与引擎当前适配号比对并给出警告。
    pub(crate) fn check_library_adapter(&mut self, entry: &str, file: &str) {
        let Some((root, owner, declared)) = lib_adapter_decl(entry) else {
            return;
        };
        if !self.checked_adapters.insert(root) {
            return;
        }
        if let Some(text) = adapter_mismatch_text(&owner, &declared, crate::LIB_ADAPTER_VERSION) {
            self.warnings.push(BuildWarning::new(
                crate::diagnostic::code::LIB_ADAPTER_MISMATCH,
                "warning",
                file.to_string(),
                0,
                1,
                &text,
            ));
        }
    }

    /// 当前编译层级。
    pub fn import_depth(&self) -> usize {
        self.import_depth
    }

    /// 设置当前正在编译的词库文件（诊断归属）。
    pub fn set_cur_file(&mut self, f: &str) {
        self.cur_file = f.to_string();
    }

    /// 解析一行引入（复用 parser 的实现）。
    pub fn parse_import_line(line: &str) -> Option<(String, String)> {
        crate::parser::parse_import_line(line)
    }

    /// 将文件压入引入链；若该文件已在链上则返回 false（循环引入）。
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

    /// 加载一个 $引入 目标（本地文件或目录），返回其合并包与是否目录。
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
                is_file: false,
                root: String::new(),
                value: pkg,
                instance_name: String::new(),
            });
        }

        let trimmed = target.trim();
        if trimmed.ends_with(".n") || trimmed.ends_with("/*") {
            self.add_error(
                crate::diagnostic::code::IMPORT_ERROR,
                0,
                &format!(
                    "不再支持单文件 / 目录通配引入：{}；库必须是含 main.n 的目录，lib/ 下的 .n 会自动并入",
                    target
                ),
            );
            return Ok(LoadedImport {
                is_dir: false,
                is_file: false,
                root: String::new(),
                value: pkg,
                instance_name: String::new(),
            });
        }

        let mut files_to_load: Vec<String> = Vec::new();
        let mut lib_name: Option<String> = None;
        let mut lib_entry: Option<String> = None;
        let lib_root: String;
        let resolved = if trimmed.starts_with("@/") {
            resolve_at_import(dic_path, &self.private_rel, trimmed).map(|(_, entry)| (None, entry))
        } else {
            if trimmed.contains("://") {
                Err(EngineError::new(format!(
                    "不支持 URL 引入：{}；请先 install <来源> 安装到本地库",
                    target
                )))
            } else {
                resolve_pkg_library(trimmed).map(|(full, entry, is_pkg_lib)| {
                    (is_pkg_lib.then_some(full), entry)
                })
            }
        };
        match resolved {
            Ok((name, entry)) => {
                if let Some(name) = name {
                    lib_name = Some(name.clone());
                    lib_entry = Some(entry.clone());
                }
                lib_root = entry_parent(&entry);
                self.check_library_adapter(&entry, dic_path);
                files_to_load.push(entry);
            }
            Err(e) => {
                self.add_error(crate::diagnostic::code::IMPORT_ERROR, 0, &e.message);
                return Ok(LoadedImport {
                    is_dir: false,
                    is_file: false,
                    root: String::new(),
                    value: pkg,
                    instance_name: String::new(),
                });
            }
        }
        // 词库包（库根或库内子包）按包语义并入同目录全部顶层 .n；
        // 只有入口是 main.n 时才整包合并：显式引入库根某个散装 .n 时只合并那一个文件。
        // `_` / `.` 开头的是独立执行入口（路由 / 面板 / 会话），不参与合并。
        {
            let dir = entry_parent(&files_to_load[0]);
            if file_name_is_main(&files_to_load[0]) && is_package_dir(&dir) {
                let entry = files_to_load[0].clone();
                for f in package_entry_files(&dir) {
                    if f != entry && !files_to_load.contains(&f) {
                        files_to_load.push(f);
                    }
                }
            }
        }
        let package_merge = files_to_load
            .first()
            .map(|f| file_name_is_main(f) && is_package_dir(&entry_parent(f)))
            .unwrap_or(false);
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
            let mut z = crate::parser::build_dic_with_stack(&file_path, &content.lines, self);
            self.import_depth -= 1;
            self.pop(&file_path);

            if let Some(name) = &lib_name {
                mark_owner(&mut z, name);
            }
            if package_merge {
                merge_package_value(&mut pkg, z, f_header_name);
            } else {
                merge_import_value(&mut pkg, z, f_header_name);
            }
        }

        if let Some(name) = lib_name {
            transform_lib_entry(&mut pkg, &name);
            if let Some(entry) = lib_entry {
                record_imported_lib(&name, &import_target_abs(&entry).to_string_lossy());
            }
        }

        Ok(LoadedImport {
            is_dir: false,
            is_file: false,
            root: lib_root,
            value: pkg,
            instance_name: String::new(),
        })
    }

    /// 读取并登记一个资源（//@资源 / //@一次性资源）： .n 自动编译并序列化为字节，否则按文本存入。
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

/// 运行期把一个 $引入 目标并入已编译的词库（供 创建执行.引入 使用）。
pub fn import_into_build(bv: &mut BuildValue, dic_path: &str, target: &str) -> Result<()> {
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
    let loaded = stack.load_import(dic_path, target, "")?;
    if let Some(e) = stack.errors.first() {
        return Err(EngineError::new(format!("引入失败：{}", e.text)));
    }
    let same_root = lib_root_of(dic_path)
        .map(|root| crate::parser::shared::same_library_root(&root, &loaded.root))
        .unwrap_or(true);
    let mut value = loaded.value;
    // 结构体按库隔离：跨库运行期引入只保留 `[公开JSON]` 的字段元数据。
    if !same_root {
        let public = value.public_json.clone();
        value.json_fields.retain(|k, _| public.contains_key(k));
    }
    merge_import_value(bv, value, "");
    bv.func_index = std::sync::OnceLock::new();
    bv.callable_names = std::sync::OnceLock::new();
    bv.fold_env = std::sync::OnceLock::new();
    Ok(())
}

/// 将一次被引入文件的编译结果合并进「包」。
fn merge_import_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    merge_import_value_opts(pkg, z, f_header_name, false);
}

/// 同目录词库包合并：同名类的方法按文件顺序累加（包内文件共享命名空间）。
fn merge_package_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    merge_import_value_opts(pkg, z, f_header_name, true);
}

fn merge_import_value_opts(
    pkg: &mut BuildValue,
    z: BuildValue,
    f_header_name: &str,
    merge_classes: bool,
) {
    // 枚举声明是模块级事实，随引入一起合并，供 $枚举$ 校验变体与载荷。
    for (name, decl) in z.enums.iter() {
        pkg.enums
            .entry(name.clone())
            .or_insert_with(|| decl.clone());
    }
    // JSON 结构体字段元数据随引入合并，供 `@结构体名 参数...` 按位置填值。
    for (name, fields) in z.json_fields.iter() {
        pkg.json_fields
            .entry(name.clone())
            .or_insert_with(|| fields.clone());
    }
    // 结构体名集合含私有结构体：只用于阻止函数内隐式赋值覆盖模板常量。
    pkg.json_names.extend(z.json_names.iter().cloned());
    // [公开JSON] 常量正文随引入合并，完整库导入时由引入方并入头部供 `@名称` 复制。
    for (name, body) in z.public_json.iter() {
        pkg.public_json
            .entry(name.clone())
            .or_insert_with(|| body.clone());
    }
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
        if !class.fn_map.is_empty() && class.dic_funcs.is_empty() {
            continue;
        }
        if merge_classes {
            if let Some(existing) = pkg.class.get(name) {
                let mut funcs = (*existing.dic_funcs).clone();
                for (k, list) in class.dic_funcs.iter() {
                    let entry = funcs.entry(k.clone()).or_default();
                    for item in list {
                        // 同一方法（同名触发词）只保留先出现的定义，避免重复引入的类被追加多份。
                        if !entry.iter().any(|e| e.trigger == item.trigger) {
                            entry.push(item.clone());
                        }
                    }
                }
                let mut fn_map = (*existing.fn_map).clone();
                for (k, f) in class.fn_map.iter() {
                    fn_map.entry(k.clone()).or_insert_with(|| f.clone());
                }
                pkg.class.insert(
                    name.clone(),
                    Arc::new(DicClass {
                        local_value: existing.local_value.clone(),
                        dic_funcs: Arc::new(funcs),
                        fn_map: Arc::new(fn_map),
                    }),
                );
                for (k, f) in class.fn_map.iter() {
                    pkg.my_func.entry(k.clone()).or_insert_with(|| f.clone());
                }
                continue;
            }
        }
        pkg.class
            .entry(name.clone())
            .or_insert_with(|| class.clone());
        for (k, f) in class.fn_map.iter() {
            pkg.my_func.entry(k.clone()).or_insert_with(|| f.clone());
        }
    }
    for (k, v) in z.my_func.iter() {
        pkg.my_func.entry(k.clone()).or_insert_with(|| v.clone());
    }
    // 装饰器收集的函数指针列表随引入合并：引入方在自己的 `[f]初始化` 之后还原成函数值。
    merge_deco_vars(&mut pkg.deco_vars, &z.deco_vars);
    pkg.refresh_has_classes();
    pkg.class_values = std::sync::OnceLock::new();
}

/// 合并装饰器收集的函数指针列表：同所属库、同变量名按出现顺序去重追加。
pub(crate) fn merge_deco_vars(
    dst: &mut Vec<(Option<String>, String, Vec<String>)>,
    src: &[(Option<String>, String, Vec<String>)],
) {
    for (owner, name, funcs) in src {
        match dst
            .iter_mut()
            .find(|(o, n, _)| o.as_deref() == owner.as_deref() && n.as_str() == name.as_str())
        {
            Some((_, _, list)) => {
                for f in funcs {
                    if !list.contains(f) {
                        list.push(f.clone());
                    }
                }
            }
            None => dst.push((owner.clone(), name.clone(), funcs.clone())),
        }
    }
}

/// 把「启动文件夹」里的全部 .n 合并成单个启动包（目录包合并）。
///
/// 与 `$引入` 目录库不同：这里不是只认 `main.n` 单入口，而是把目录下每一份 `.n`
/// 都视为同一启动词库的一部分自动并入——函数 / 类 / 枚举跨文件共享同一命名空间，
/// 无需逐个 `$引入`（一个目录 = 一个包，目录下所有文件编译合并、作用域共享）。
///
/// 合并语义刻意与「库引入」相反：
/// - **不**打 owner、**不**改 `[f]初始化` 名：所有文件的 `[f]初始化` 都并入主词库根作用域，
///   按文件名排序逐个执行，变量跨文件可见。
/// - 头部中间件按主词库唯一入口处理：`main.n` 的头部照常作为中间件执行；兄弟文件的头部
///   并进同一列表但不额外改名（启动文件夹通常不用头部，如需多头部再单独扩展）。
pub fn build_dic_from_dir(dir: &Path) -> Result<BuildValue> {
    let main = dir.join("main.n");
    if !main.is_file() {
        return Err(EngineError::new(format!(
            "启动文件夹缺少入口词库（main.n）：{}",
            dir.display()
        )));
    }

    // 包是扁平的：一个目录一份包，只收集顶层 .n，不递归子目录。
    // `.` / `_` 开头的文件按约定跳过（用于放数据 / 独立入口，避免被并进包）。
    let mut files: Vec<PathBuf> = Vec::new();
    let rd = fs::read_dir(dir)
        .map_err(|e| EngineError::new(format!("读取启动文件夹失败 {}：{}", dir.display(), e)))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        if p.is_file()
            && p.extension()
                .map(|e| e.eq_ignore_ascii_case("n"))
                .unwrap_or(false)
        {
            files.push(p);
        }
    }
    files.sort();

    let mut pkg = BuildValue::new();
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(""));
    let mut main_path = String::new();
    let mut file_warnings: Vec<BuildWarning> = Vec::new();
    for path in files {
        let content = fs::read(&path)
            .map_err(|e| EngineError::new(format!("读取启动词库失败 {}：{}", path.display(), e)))?;
        let file_path = path.to_string_lossy().into_owned();
        let lines = crate::util::split_lines(&content);
        let z = crate::parser::build_dic_with_stack(&file_path, &lines, &mut stack);
        if path
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase() == "main.n")
            .unwrap_or(false)
        {
            main_path = file_path.clone();
        }
        stack.deps.insert(file_path, dic_hash_bytes(&content));
        file_warnings.extend(z.warnings.iter().cloned());
        merge_package_value(&mut pkg, z, "");
    }

    // 诊断与指纹随包带回（对齐 build_dic_opts 的组装：告警在前、错误在后）。
    //
    // 逐文件诊断必须留住：早先这里直接用 stack 覆盖 pkg.warnings，目录库（main.n +
    // 其余 .n）在 `main.n` 里漏了结尾 `$`（NEB0004）之类的解析告警会全部丢失，
    // 调用方（启动器 / 宿主）拿到空列表，作者只能靠肉眼发现。
    // 另外 `build_dic_opts` 每编一个文件都会把「当时的 stack 诊断」抄进返回值，
    // 多文件目录会重复，这里按「码 + 文件 + 行 + 文本」去重。
    let mut w = file_warnings;
    w.extend(stack.warnings.iter().cloned());
    w.extend(stack.errors.iter().cloned());
    let mut seen = HashSet::new();
    w.retain(|x| seen.insert((x.code.clone(), x.file.clone(), x.line, x.text.clone())));
    pkg.warnings = w;
    pkg.deps = stack.deps.clone();
    pkg.dir = main_path;
    // 包合并时 merge_import_value 会跳过原生类快照，最后由整包统一补一次注入类
    // （`new $事件$` / `new $面板$` 等），否则包内文件构造注入类会报「非Class」。
    merge_injected_classes(&mut pkg.class);
    pkg.refresh_has_classes();
    Ok(pkg)
}

/// 将 .n 词库资源编译并序列化（简化 JSON 字节）。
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
    let split = crate::parser::build_dic_with_stack(dic_path, &lines, stack);
    let _ = dic_hash_bytes(&raw2);
    marshal_build_value(&split)
        .ok()
        .map(|b| Value::Bytes(Arc::new(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_version_mismatch_warns_in_both_directions() {
        assert!(adapter_mismatch_text("QQ官方机器人", "1", 1).is_none());
        let stale = adapter_mismatch_text("QQ官方机器人", "1", 2).expect("落后应警告");
        assert!(stale.contains("低于当前引擎适配版本 2"));
        assert!(stale.contains("请更新该库"));
        let ahead = adapter_mismatch_text("QQ官方机器人", "3", 2).expect("超前应警告");
        assert!(ahead.contains("高于当前引擎适配版本 2"));
        assert!(ahead.contains("请升级引擎"));
        let bad = adapter_mismatch_text("QQ官方机器人", "v1", 1).expect("非法值应提示");
        assert!(bad.contains("不是正整数"));
    }

    /// 目录库（main.n + 其它 .n）必须把逐文件诊断带回包上：
    /// 2026-11-14 的 Tab列表 事故就是 `$...$` 漏结尾 `$` 被静默当文本，
    /// 而目录构建把 NEB0004 丢了，宿主 / 启动器都看不到任何提示。
    #[test]
    fn dir_build_keeps_file_level_warnings() {
        let dir = std::env::temp_dir().join(format!("nebula-dir-warn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 结尾少一个 `$`：整行会被当文本输出，必须报 NEB0004。
        std::fs::write(
            dir.join("main.n"),
            "\n[f]初始化\n上限:1\n\n[指令]坏行\n$世界.提示 %玩家名% \"坏\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("其它.n"), "\n[函数]好\n文:1\n").unwrap();

        let pkg = build_dic_from_dir(&dir).unwrap();
        let unclosed: Vec<_> = pkg
            .warnings
            .iter()
            .filter(|w| w.code == crate::diagnostic::code::UNCLOSED_DOLLAR)
            .collect();
        assert_eq!(
            unclosed.len(),
            1,
            "漏结尾 $ 必须报且只报一次（多文件会重复抄 stack 诊断）：{:?}",
            pkg.warnings
                .iter()
                .map(|w| (&w.code, &w.file, w.line))
                .collect::<Vec<_>>()
        );
        assert_eq!(unclosed[0].line, 6, "行号要对得上原文件");
        assert!(unclosed[0].file.ends_with("main.n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 绝对路径拼子路径不能丢根：Linux 上丢根会把库内子包判成相对路径，
    /// 词库包退化成单文件编译，兄弟文件里的函数全部输出成字面文本（面板 WS 鉴权失效）。
    #[test]
    fn path_join_keeps_unix_root() {
        assert_eq!(
            path_join("/home/beer/星云/pkg/管理面板/WS", "main.n"),
            "/home/beer/星云/pkg/管理面板/WS/main.n"
        );
        assert_eq!(path_join("/home/beer", "../x"), "/home/x");
        assert_eq!(path_join("pkg/管理面板", "main.n"), "pkg/管理面板/main.n");
    }

    /// 绝对路径下的库内子包必须按词库包合并（Linux 的 `/` 根不能丢）。
    #[test]
    fn absolute_subpackage_is_package_dir() {
        let dir = std::env::temp_dir().join(format!("nebula-pkg-abs-{}", std::process::id()));
        let lib = dir.join("库");
        let sub = lib.join("WS");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(lib.join("nebula.ini"), "名称 = 库\n").unwrap();
        std::fs::write(sub.join("main.n"), "\n[f]main\n").unwrap();
        std::fs::write(sub.join("兄弟.n"), "\n[函数]兄弟\n1\n").unwrap();

        let sub_text = sub.to_string_lossy().into_owned();
        assert!(
            is_package_dir(&sub_text),
            "绝对路径的库内子包必须按词库包合并"
        );
        assert!(
            package_main_dir(&sub.join("main.n").to_string_lossy()).is_some(),
            "main.n 必须识别为词库包入口"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 盘符大小写不同不应影响「是否在目录内」的判断。
    #[cfg(windows)]
    #[test]
    fn drive_letter_case_does_not_break_path_relation() {
        let root = Path::new("c:\\work\\app\\private");
        let target = Path::new("C:\\work\\app\\pkg\\lib\\main.n");
        assert!(!is_within(root, target), "不同目录不应被判为在内部");
        let inside = Path::new("C:\\work\\app\\private\\a.n");
        assert!(is_within(root, inside), "同目录下应判为在内部");
        assert_eq!(
            rel_from(root, inside),
            PathBuf::from("a.n"),
            "同目录下的相对路径应只剩文件名"
        );
    }

    /// 编译产物序列化必须保留 private 与 owner：编译缓存命中后仍需按 owner 做运行时隔离。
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

    /// 显式引入库时，库快照里的注入原生类不应搬进 my_func（否则会阻塞编译缓存序列化）。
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

    /// 接口声明和实现关系必须经过编译缓存往返仍然保留，否则缓存命中后接口校验会静默消失。
    #[test]
    fn marshal_preserves_interfaces() {
        let mut v = BuildValue::new();
        v.interfaces.insert(
            "可持久化".to_string(),
            InterfaceDecl {
                name: "可持久化".to_string(),
                methods: vec![InterfaceMethod {
                    name: "保存".to_string(),
                    params: Some(1),
                    ret_type: Some("布尔".to_string()),
                }],
                line: 12,
            },
        );
        v.interface_impls.push(InterfaceImpl {
            class: "用户".to_string(),
            interfaces: vec!["可持久化".to_string()],
            line: 20,
        });

        let bytes = marshal_build_value(&v).unwrap();
        let back = unmarshal_build_value(&bytes).unwrap();
        let decl = back.interfaces.get("可持久化").expect("接口声明丢失");
        assert_eq!(decl.line, 12);
        assert_eq!(decl.methods.len(), 1);
        assert_eq!(decl.methods[0].name, "保存");
        assert_eq!(decl.methods[0].params, Some(1));
        assert_eq!(decl.methods[0].ret_type.as_deref(), Some("布尔"));
        assert_eq!(back.interface_impls.len(), 1);
        assert_eq!(back.interface_impls[0].class, "用户");
        assert_eq!(back.interface_impls[0].interfaces, vec!["可持久化"]);
        assert_eq!(back.interface_impls[0].line, 20);
    }

    /// 枚举声明必须经过编译缓存往返仍然保留，否则缓存命中后 `$枚举$` 会报未知枚举。
    #[test]
    fn marshal_preserves_enums() {
        let mut v = BuildValue::new();
        v.enums.insert(
            "结果".to_string(),
            EnumDecl {
                name: "结果".to_string(),
                variants: vec![
                    EnumVariant {
                        name: "成功".to_string(),
                        fields: vec!["数据".to_string()],
                    },
                    EnumVariant {
                        name: "失败".to_string(),
                        fields: vec!["原因".to_string(), "代码".to_string()],
                    },
                ],
                line: 7,
            },
        );

        let bytes = marshal_build_value(&v).unwrap();
        let back = unmarshal_build_value(&bytes).unwrap();
        let decl = back.enums.get("结果").expect("枚举声明丢失");
        assert_eq!(decl.line, 7);
        assert_eq!(decl.variants.len(), 2);
        assert_eq!(decl.variants[0].name, "成功");
        assert_eq!(decl.variants[0].fields, vec!["数据"]);
        assert_eq!(decl.variants[1].fields, vec!["原因", "代码"]);
        assert!(decl.variant("失败").is_some());
    }

    /// JSON 结构体字段元数据必须经过编译缓存往返保留（含内联嵌套结构），否则缓存命中后
    /// `@结构体名 参数...` 无法填可选字段、`$创建JSON` 也无法校验嵌套结构。
    #[test]
    fn marshal_preserves_json_fields() {
        let mut v = BuildValue::new();
        v.json_fields.insert(
            "用户".to_string(),
            vec![
                ("名".to_string(), crate::types::Type::Text),
                ("年龄".to_string(), crate::types::Type::Any),
                (
                    "私聊".to_string(),
                    crate::types::Type::Optional(Box::new(crate::types::Type::Record(vec![
                        ("QQ".to_string(), crate::types::Type::Optional(Box::new(crate::types::Type::Any))),
                    ]))),
                ),
            ],
        );

        let bytes = marshal_build_value(&v).unwrap();
        let back = unmarshal_build_value(&bytes).unwrap();
        let fields = back.json_fields.get("用户").expect("字段元数据丢失");
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].0, "名");
        assert!(matches!(fields[0].1, crate::types::Type::Text));
        assert_eq!(fields[1].0, "年龄");
        assert!(matches!(fields[1].1, crate::types::Type::Any));
        let crate::types::Type::Optional(inner) = &fields[2].1 else {
            panic!("可选结构字段类型丢失：{:?}", fields[2].1);
        };
        let crate::types::Type::Record(sub) = &**inner else {
            panic!("嵌套结构字段类型丢失：{inner:?}");
        };
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].0, "QQ");
    }
}
