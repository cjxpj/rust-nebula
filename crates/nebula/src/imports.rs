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
/// 词库缓存格式版本；泛型函数的 `type_params` 入缓存后递增（23 → 24）。
pub const DIC_CACHE_VERSION: i64 = 24;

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

/// 虚拟路径 → 绝对路径：pkg/... 走全局根 <程序目录>/pkg，其余走应用数据目录。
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
    None
}

/// 从词库路径解析所属库名，返回规范化的「作者/库名」：
/// vendor/<作者>/<库名> 或 pkg/<作者>/<库名>；旧式顶层库返回裸名。
pub fn lib_owner_from_path(path: &str) -> Option<String> {
    let abs = import_target_abs(path);
    for root in [crate::layout::vendor_root(), crate::layout::pkg_root()] {
        if let Some(owner) = owner_from_root(&root, &abs) {
            return Some(owner);
        }
    }
    None
}

fn owner_from_root(root: &Path, abs: &Path) -> Option<String> {
    let root = normalize_abs(root);
    let abs = normalize_abs(abs);
    if !is_within(&root, &abs) {
        return None;
    }
    let rel = to_slash(&rel_from(&root, &abs).to_string_lossy());
    let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let first = *segs.first()?;
    // 旧式顶层库：<root>/<库名>/main.n 或 <库名>.n
    let first_dir = root.join(first);
    if first_dir.join("main.n").is_file() {
        return Some(first.to_string());
    }
    let first_file = root.join(format!("{}.n", first));
    if first_file.is_file() {
        return Some(first.to_string());
    }
    // 作者命名空间：<root>/<作者>/<库名>（目录入口 main.n 或单文件 <库名>.n）
    if let Some(second) = segs.get(1) {
        let second = second.trim_end_matches(".n");
        if !second.is_empty() && second != "." && second != ".." {
            let dir = root.join(first).join(second);
            if dir.join("main.n").is_file()
                || root.join(first).join(format!("{}.n", second)).is_file()
            {
                return Some(format!("{}/{}", first, second));
            }
        }
    }
    Some(first.to_string())
}

/// 拆分库全名：有「作者/库名」时返回 (作者, 库名)，旧式裸名返回 ("", 库名)。
pub fn split_lib_name(name: &str) -> (String, String) {
    match name.split_once('/') {
        Some((author, lib)) => (author.to_string(), lib.to_string()),
        None => (String::new(), name.to_string()),
    }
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

/// 按 / 拼接并消解 . / ..，统一正斜杠。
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
            "不支持 URL 引入：{}；请先 np install <模块>@<版本> -g",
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
        for shared in [
            normalize_abs(&crate::layout::vendor_root()),
            normalize_abs(&crate::layout::pkg_root()),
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

/// 将 $引入 目标或顶层词库路径规范化为统一的文件路径（<私有目录>/xxx.n）。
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

/// 解析 $引入 目标的虚拟文件路径（相对当前词库文件所在目录，即 dic_path 的父目录）。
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

/// 目录引入的入口文件：只认 main.n。
fn dir_entry_file(dir: &str) -> Option<String> {
    let p = path_join(dir, "main.n");
    if app_file_exists(&p) {
        Some(p)
    } else {
        None
    }
}

/// 目录是否为库根：存在入口 main.n。
fn lib_dir_here(dir: &str) -> bool {
    app_file_exists(&path_join(dir, "main.n"))
}

/// 库目标形态：1 段旧式库名，或 2 段「作者/库名」；纯名字，不含扩展名 / 通配 / 相对前缀。
/// 2 段目标的第一段若本身是旧式库目录（`pkg/<段>/main.n` 存在），按「库/子包」解析，返回 None。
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
    if segs.is_empty() || segs.len() > 2 {
        return None;
    }
    if segs.len() == 2 {
        let first = path_join(crate::layout::PACKAGE_DIR_NAME, segs[0]);
        if lib_dir_here(&first) {
            return None;
        }
    }
    Some(segs.join("/"))
}

/// 解析库目标：本地目录 / 单文件优先，再 vendor/、全局 pkg/（旧式顶层库与作者命名空间），
/// 最后对旧裸名做「作者命名空间唯一命中」的迁移回退。
/// 返回 (库全名, 入口文件, 是否全局 pkg 库)；None 表示不是库目标（按文件 / 子包解析）。
fn resolve_library(
    dic_path: &str,
    private_rel: &str,
    target: &str,
) -> Option<Result<(String, String, bool)>> {
    // 完整模块路径是显式全局身份，优先读 lock；短名 / 别名仍让本地同目录优先。
    let explicit_module = is_module_target(target);
    if explicit_module {
        if let Some(found) = resolve_locked_target(target) {
            return Some(found);
        }
    }
    if target.contains("://") {
        return Some(Err(EngineError::new(format!(
            "不支持 URL 引入：{}；请先 np install <模块>@<版本> -g",
            target
        ))));
    }
    let name = lib_target_name(target)?;
    let near = resolve_import_path(dic_path, &name, private_rel);
    if import_target_abs(&near).is_dir() {
        return Some(match dir_entry_file(&near) {
            Some(entry) => Ok((name, entry, false)),
            None => Err(EngineError::new(format!(
                "库缺少入口词库（main.n）：{}",
                target
            ))),
        });
    }
    let near_file = format!("{}.n", near);
    if app_file_exists(&near_file) {
        return Some(Ok((name, near_file, false)));
    }
    // 应用 vendor（Python venv 式隔离）优先于程序目录 pkg。
    let vendor_base = path_join(crate::layout::VENDOR_DIR_NAME, &name);
    if import_target_abs(&vendor_base).is_dir() {
        return Some(match dir_entry_file(&vendor_base) {
            Some(entry) => Ok((name, entry, true)),
            None => Err(EngineError::new(format!(
                "库缺少入口词库（main.n）：{}",
                target
            ))),
        });
    }
    let vendor_file = format!("{}.n", vendor_base);
    if app_file_exists(&vendor_file) {
        return Some(Ok((name, vendor_file, true)));
    }
    let pkg_base = path_join(crate::layout::PACKAGE_DIR_NAME, &name);
    if import_target_abs(&pkg_base).is_dir() {
        return Some(match dir_entry_file(&pkg_base) {
            Some(entry) => Ok((name, entry, true)),
            None => Err(EngineError::new(format!(
                "库缺少入口词库（main.n）：{}",
                target
            ))),
        });
    }
    let pkg_file = format!("{}.n", pkg_base);
    if app_file_exists(&pkg_file) {
        return Some(Ok((name, pkg_file, true)));
    }
    // 短名 / 本地全名别名：本地与直接库路径都没命中时，再按 lock 定位。
    if let Some(found) = resolve_locked_target(target) {
        return Some(found);
    }
    if !name.contains('/') {
        match scan_author_libraries(&name) {
            Ok(mut hits) if hits.len() == 1 => {
                let hit = hits.remove(0);
                return Some(Ok((hit.0, hit.1, true)));
            }
            Ok(hits) if hits.len() > 1 => {
                let names = hits
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                return Some(Err(EngineError::new(format!(
                    "库名不唯一，请写全「作者/库名」：{}（候选：{}）",
                    target, names
                ))));
            }
            _ => {}
        }
    }
    Some(Err(EngineError::new(format!(
        "库不存在（依次查找 {}、{}.n、{}/、{}.n、{}/、{}.n；作者库写「作者/库名」，模块写完整模块路径）：{}",
        near, near, vendor_base, vendor_base, pkg_base, pkg_base, target
    ))))
}

/// 引擎侧最小的 lock 视图：只关心模块/别名 → 本地库名。
#[derive(Debug, Clone, Default)]
struct EngineLockEntry {
    key: String,
    local: String,
    /// 新格式为 sha256:<hex>；旧 lock 为空或弱哈希，运行时跳过校验。
    hash: String,
}

#[derive(Debug, Clone, Default)]
struct EngineLock {
    entries: Vec<EngineLockEntry>,
    aliases: HashMap<String, String>,
}

impl EngineLock {
    fn parse(text: &str) -> EngineLock {
        let mut out = EngineLock::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let lhs = lhs.trim();
            let rhs = rhs.trim();
            if lhs.is_empty() || rhs.is_empty() {
                continue;
            }
            if !rhs.contains('|') {
                out.aliases.insert(lhs.to_string(), rhs.to_string());
                continue;
            }
            let first = rhs.split('|').next().unwrap_or("").trim();
            if first.is_empty() {
                continue;
            }
            let lhs_module = looks_like_module(lhs);
            let local = match first.rsplit_once('@') {
                Some((local, _))
                    if !local.trim().is_empty() && (lhs_module || local.trim() == lhs) =>
                {
                    local.trim().to_string()
                }
                _ => lhs.to_string(),
            };
            let key = if lhs_module {
                lhs.to_string()
            } else {
                local.clone()
            };
            let hash = rhs.split('|').nth(4).unwrap_or("").trim().to_string();
            out.entries.push(EngineLockEntry { key, local, hash });
        }
        out
    }

    fn resolve(&self, token: &str) -> Option<(&EngineLockEntry, String)> {
        let token = token.trim().trim_matches('/');
        if token.is_empty() {
            return None;
        }
        let mut best: Option<(&EngineLockEntry, String)> = None;
        let mut best_len = 0usize;
        for (alias, target) in &self.aliases {
            if let Some(rest) = strip_prefix_token(token, alias) {
                if let Some(entry) = self.entries.iter().find(|e| &e.key == target) {
                    if alias.len() > best_len {
                        best = Some((entry, rest));
                        best_len = alias.len();
                    }
                }
            }
        }
        for entry in &self.entries {
            if let Some(rest) = strip_prefix_token(token, &entry.key) {
                if entry.key.len() > best_len {
                    best = Some((entry, rest));
                    best_len = entry.key.len();
                }
            }
        }
        best
    }
}

fn strip_prefix_token(token: &str, prefix: &str) -> Option<String> {
    if token == prefix {
        return Some(String::new());
    }
    token
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
        .map(|s| s.to_string())
}

fn looks_like_module(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty()
        || s.starts_with('.')
        || s.starts_with('/')
        || s.starts_with("pkg/")
        || s.starts_with("vendor/")
    {
        return false;
    }
    let first = s.split('/').next().unwrap_or("");
    first.contains('.') && !first.contains("://")
}

fn is_module_target(s: &str) -> bool {
    looks_like_module(s) && s.contains('/')
}

/// 从 `<工作目录>/vendor`、`<程序目录>/pkg` 读取锁文件；vendor 优先。
fn lock_roots() -> Vec<(&'static str, EngineLock)> {
    let mut out = Vec::new();
    for (prefix, root) in [
        (crate::layout::VENDOR_DIR_NAME, crate::layout::vendor_root()),
        (crate::layout::PACKAGE_DIR_NAME, crate::layout::pkg_root()),
    ] {
        let Ok(text) = fs::read_to_string(root.join("nebula.lock")) else {
            continue;
        };
        let lock = EngineLock::parse(&text);
        if !lock.entries.is_empty() || !lock.aliases.is_empty() {
            out.push((prefix, lock));
        }
    }
    out
}

/// 解析模块路径 / 别名；只读锁，不联网。
fn resolve_locked_target(target: &str) -> Option<Result<(String, String, bool)>> {
    let t = target.trim();
    if t.is_empty()
        || t.starts_with('.')
        || t.starts_with('/')
        || t.starts_with('@')
        || t.starts_with("pkg/")
        || t.starts_with("vendor/")
        || t.contains('\\')
        || t.contains('*')
        || t.ends_with(".n")
    {
        return None;
    }
    let roots = lock_roots();
    let mut missing: Option<String> = None;
    for (prefix, lock) in &roots {
        if let Some((entry, rest)) = lock.resolve(t) {
            let root_virt = format!("{}/{}", prefix, entry.local.trim_matches('/'));
            if let Err(e) = verify_lock_hash(&entry.hash, &root_virt) {
                return Some(Err(e));
            }
            let mut local = entry.local.clone();
            if !rest.is_empty() {
                local = path_join(&local, &rest);
            }
            let virt = format!("{}/{}", prefix, local.trim_matches('/'));
            if let Some(entry_file) = resolve_lib_entry(&virt) {
                return Some(Ok((entry.local.clone(), entry_file, true)));
            }
            missing = Some(virt);
        }
    }
    if missing.is_some() {
        return Some(Err(EngineError::new(format!(
            "lock 指向的库不存在：{}（请重新安装或运行 np vendor）",
            missing.unwrap_or_default()
        ))));
    }
    if is_module_target(t) {
        return Some(Err(EngineError::new(format!(
            "模块未安装：{}（请先运行 np install {}@<版本> -g）",
            t, t
        ))));
    }
    None
}

/// 校验 lock 中的强哈希；旧格式（没有 sha256: 前缀）跳过，保证旧项目可加载。
fn verify_lock_hash(expected: &str, root_virt: &str) -> Result<()> {
    if !expected.starts_with("sha256:") {
        return Ok(());
    }
    let actual = virtual_hash(root_virt)
        .ok_or_else(|| EngineError::new(format!("lock 哈希校验失败：库不存在 {}", root_virt)))?;
    if actual != expected {
        return Err(EngineError::new(format!(
            "lock 哈希校验失败：{}（lock={}，实际={}）",
            root_virt, expected, actual
        )));
    }
    Ok(())
}

fn virtual_hash(root_virt: &str) -> Option<String> {
    let p = import_target_abs(root_virt);
    if p.is_dir() {
        return Some(hash_dir(&p));
    }
    if p.is_file() {
        return Some(hash_file(&p));
    }
    let file = import_target_abs(&format!("{}.n", root_virt.trim_end_matches('/')));
    if file.is_file() {
        return Some(hash_file(&file));
    }
    None
}

fn hash_file(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    let mut h = Sha256::new();
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(&bytes);
    format!("sha256:{}", hex_lower(&h.finalize()))
}

fn hash_dir(dir: &Path) -> String {
    let mut files: Vec<String> = Vec::new();
    collect_hash_files(dir, dir, &mut files);
    files.sort();
    let mut h = Sha256::new();
    for rel in files {
        h.update(rel.as_bytes());
        h.update([0u8]);
        let bytes = fs::read(dir.join(&rel)).unwrap_or_default();
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    format!("sha256:{}", hex_lower(&h.finalize()))
}

fn collect_hash_files(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let p = e.path();
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_hash_files(&p, root, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn resolve_lib_entry(virt: &str) -> Option<String> {
    let virt = virt.trim_end_matches('/');
    let main = format!("{}/main.n", virt);
    if app_file_exists(&main) {
        return Some(main);
    }
    let file = format!("{}.n", virt);
    if app_file_exists(&file) {
        return Some(file);
    }
    None
}

/// 在 vendor/ 与 pkg/ 的 <作者>/<库名> 里按旧裸名查找候选库（迁移用，只在唯一命中时采用）。
fn scan_author_libraries(name: &str) -> std::io::Result<Vec<(String, String)>> {
    let mut hits: Vec<(String, String)> = Vec::new();
    for (prefix, root) in [
        (crate::layout::VENDOR_DIR_NAME, crate::layout::vendor_root()),
        (crate::layout::PACKAGE_DIR_NAME, crate::layout::pkg_root()),
    ] {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        for e in rd.flatten() {
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let author = e.file_name().to_string_lossy().into_owned();
            if author.starts_with('.') {
                continue;
            }
            let full = format!("{}/{}", author, name);
            if hits.iter().any(|(n, _)| n == &full) {
                continue;
            }
            let base = path_join(prefix, &full);
            if let Some(entry) = dir_entry_file(&base) {
                hits.push((full, entry));
                continue;
            }
            let file = format!("{}.n", base);
            if app_file_exists(&file) {
                hits.push((full, file));
            }
        }
    }
    Ok(hits)
}

/// 是否允许做全局 pkg/ 回退：不带路径前缀的普通目标（./、../、/、盘符、@/、 目录通配、显式 pkg/ 都排除）。
fn plain_import_target(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty()
        || t.starts_with('.')
        || t.starts_with('/')
        || t.starts_with('@')
        || t.starts_with("pkg/")
        || t.contains('*')
        || has_drive_prefix(t)
    {
        return false;
    }
    true
}

/// Python 式「包/子包」绝对导入的库根候选：目标含 /（如 QQ官方机器人/用户端）且不是 @/、 也不是已带 pkg/ 前缀时，返回 <prefix>/<目标>.n；调用方再按文件 / 目录入口解析。
fn subpackage_path(prefix: &str, target: &str) -> Option<String> {
    let t = to_slash(target.trim());
    if t.starts_with('@')
        || t.starts_with("pkg/")
        || t.starts_with("vendor/")
        || !t.contains('/')
        || t.ends_with("/*")
    {
        return None;
    }
    let t = t.trim_start_matches("./");
    if t.is_empty() {
        return None;
    }
    let mut p = path_join(prefix, t);
    if !p.ends_with(".n") {
        p.push_str(".n");
    }
    Some(p)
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

/// 库入口带进来的生命周期词条改名：初始化 → 库初始化::<库名>、 头部代码（@头部）→ 库初始化::<库名>::中间件。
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

fn build_dic_to_json(d: &BuildDic) -> serde_json::Value {
    let code = crate::compile::encode_instrs(&d.precompiled_instrs());
    serde_json::json!({
        "trigger": d.trigger,
        "text": d.text,
        "line_nums": d.line_nums,
        "param_rule": d.param_rule,
        "ret_type": d.ret_type.as_ref().map(|t| t.display()),
        "type_params": d.type_params,
        "member_type": d.member_type.as_ref().map(|t| t.display()),
        "desc": d.desc,
        "trigger_line": d.trigger_line,
        "private": d.private,
        "owner": d.owner.as_deref(),
        "source_lib": d.source_lib.as_deref(),
        "source_path": d.source_path.as_ref(),
        "auto_import": d.auto_import,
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
    let code_body = match j.get("code").and_then(|c| c.as_str()) {
        Some(code) => crate::model::CompiledBody::Lazy(code.to_string()),
        None => crate::model::CompiledBody::None,
    };
    let compiled = Arc::new(Mutex::new(crate::model::CompiledBody::None));
    let compiled_lines = Arc::new(Mutex::new(code_body));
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
        member_type: j
            .get("member_type")
            .and_then(|v| v.as_str())
            .and_then(|s| crate::types::parse_type(s).ok()),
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
        "interfaces": serde_json::Value::Object(interface_obj),
        "interface_impls": interface_impls,
        "enums": serde_json::Value::Object(enum_obj),
        "bot_imports": v.bot_imports,
        "warnings": warnings,
        "resources": serde_json::Value::Object(res_obj),
        "once_resources": once,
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

static BOT_FUNC_REGISTRY: LazyLock<Mutex<HashMap<String, HashMap<String, NasFunc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 注册一组 bot 注入函数。
pub fn register_bot_funcs(path: &str, funcs: HashMap<String, NasFunc>) {
    BOT_FUNC_REGISTRY
        .lock()
        .unwrap()
        .insert(path.to_string(), funcs);
}

/// 命中则返回注入的函数表，否则 None。
fn inject_bot_funcs(path: &str) -> Option<HashMap<String, NasFunc>> {
    let key = path.strip_prefix('@').unwrap_or(path);
    BOT_FUNC_REGISTRY.lock().unwrap().get(key).cloned()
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

/// 清空资源词库注册表（测试与热重载用）。
pub fn clear_resource_dics() {
    RESOURCE_DICS.lock().unwrap().clear();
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

/// 工作目录切换后重建某前缀的自动引入：内嵌资源库 + 新目录下的磁盘库。
pub fn refresh_auto_import_dir(prefix: &str, dir: &Path) -> Result<usize> {
    clear_auto_import_prefix(prefix);
    let _ = add_auto_import_resource_dir(prefix);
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

/// 由解析后的路径推导「资源词库」名：去掉私有目录前缀、正斜杠分隔。
fn resource_name_of(path: &str, private_rel: &str) -> String {
    let p = to_slash(path);
    let prefix = format!("{}/", to_slash(private_rel));
    let name = p.strip_prefix(&prefix).unwrap_or(&p);
    normalize_resource_name(name)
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
    no_import: bool,
    private_rel: String,
    encrypted: bool,
}

pub struct LoadedImport {
    pub is_dir: bool,
    /// 目标是单个 `.n` 文件：等价于 `*` 引入，不绑定模块名，也不支持赋予值。
    pub is_file: bool,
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
                value: pkg,
                instance_name: String::new(),
            });
        }

        if let Some(bot_funcs) = inject_bot_funcs(target) {
            pkg.my_func = bot_funcs;
            return Ok(LoadedImport {
                is_dir: false,
                is_file: true,
                value: pkg,
                instance_name: String::new(),
            });
        }

        if target.trim_start().starts_with("@/") {
            self.add_error(
                crate::diagnostic::code::IMPORT_AT_REMOVED,
                0,
                "`@/` 私有根导入已移除：请改用相对路径，或把公共词库放到全局 pkg/ 后用裸名引入",
            );
            return Ok(LoadedImport {
                is_dir: false,
                is_file: false,
                value: pkg,
                instance_name: String::new(),
            });
        }

        let (dir_name, is_dir) = match target.strip_suffix("/*") {
            Some(d) => (d.to_string(), true),
            None => (target.to_string(), false),
        };

        let mut files_to_load: Vec<String> = Vec::new();
        let mut lib_name: Option<String> = None;
        let mut lib_entry: Option<String> = None;
        let mut single_file = false;
        if is_dir {
            let dir_path = resolve_import_path(dic_path, &dir_name, &self.private_rel);
            let abs = import_target_abs(&dir_path);
            let mut names: Vec<String> = if abs.is_dir() {
                list_dir_files(&abs).unwrap_or_default()
            } else {
                Vec::new()
            };
            if names.is_empty() {
                return Ok(LoadedImport {
                    is_dir,
                    is_file: false,
                    value: pkg,
                    instance_name: String::new(),
                });
            }
            names.sort();
            for v in names {
                files_to_load.push(path_join(&dir_path, &v));
            }
        } else if let Some(found) = resolve_library(dic_path, &self.private_rel, target) {
            match found {
                Ok((full, entry, is_pkg_lib)) => {
                    single_file = !entry.replace('\\', "/").ends_with("/main.n");
                    if is_pkg_lib {
                        lib_name = Some(full);
                        lib_entry = Some(entry.clone());
                    }
                    files_to_load.push(entry);
                }
                Err(e) => {
                    self.add_error(crate::diagnostic::code::IMPORT_ERROR, 0, &e.message);
                    return Ok(LoadedImport {
                        is_dir: false,
                        is_file: false,
                        value: pkg,
                        instance_name: String::new(),
                    });
                }
            }
        } else {
            let file_target = target.trim_end().ends_with(".n");
            let mut p = target.to_string();
            if !p.ends_with(".n") {
                p.push_str(".n");
            }
            let mut candidates: Vec<String> =
                vec![resolve_import_path(dic_path, &p, &self.private_rel)];
            if let Some(pkg_path) = subpackage_path(crate::layout::VENDOR_DIR_NAME, target) {
                candidates.push(pkg_path);
            }
            if let Some(pkg_path) = subpackage_path(crate::layout::PACKAGE_DIR_NAME, target) {
                if !candidates.contains(&pkg_path) {
                    candidates.push(pkg_path);
                }
            }
            if plain_import_target(target) {
                for prefix in [
                    crate::layout::VENDOR_DIR_NAME,
                    crate::layout::PACKAGE_DIR_NAME,
                ] {
                    let global = path_join(prefix, &p);
                    if !candidates.contains(&global) {
                        candidates.push(global);
                    }
                }
            }
            let mut found: Option<String> = None;
            for cand in &candidates {
                if import_target_abs(cand).is_file() {
                    found = Some(cand.clone());
                    break;
                }
                let dir = if file_target {
                    None
                } else {
                    cand.strip_suffix(".n")
                        .map(|d| d.to_string())
                        .filter(|d| import_target_abs(d).is_dir())
                };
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
                                &format!("目录引入缺少入口词库（main.n）：{}", target),
                            );
                            return Ok(LoadedImport {
                                is_dir: false,
                                is_file: false,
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
                        let z = crate::parser::build_dic_with_stack(cand, &lines, self);
                        self.import_depth -= 1;
                        self.pop(cand);
                        merge_import_value(&mut pkg, z, f_header_name);
                    }
                    return Ok(LoadedImport {
                        is_dir: false,
                        is_file: true,
                        value: pkg,
                        instance_name: String::new(),
                    });
                }
            }
            let mut found_is_file = false;
            match found {
                Some(f) => {
                    found_is_file = !f.replace('\\', "/").ends_with("/main.n");
                    files_to_load.push(f);
                }
                None => files_to_load.push(candidates.remove(0)),
            }
            single_file = found_is_file || file_target;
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
            let mut z = crate::parser::build_dic_with_stack(&file_path, &content.lines, self);
            self.import_depth -= 1;
            self.pop(&file_path);

            if let Some(name) = &lib_name {
                mark_owner(&mut z, name);
            }
            merge_import_value(&mut pkg, z, f_header_name);
        }

        if let Some(name) = lib_name {
            transform_lib_entry(&mut pkg, &name);
            if let Some(entry) = lib_entry {
                record_imported_lib(&name, &import_target_abs(&entry).to_string_lossy());
            }
        }

        Ok(LoadedImport {
            is_dir,
            is_file: single_file,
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
    merge_import_value(bv, loaded.value, "");
    *bv.func_index.lock().unwrap() = None;
    *bv.callable_names.lock().unwrap() = None;
    *bv.fold_env.lock().unwrap() = None;
    Ok(())
}

/// 将一次被引入文件的编译结果合并进「包」。
fn merge_import_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    // 枚举声明是模块级事实，随引入一起合并，供 $枚举$ 校验变体与载荷。
    for (name, decl) in z.enums.iter() {
        pkg.enums
            .entry(name.clone())
            .or_insert_with(|| decl.clone());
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
    pkg.refresh_has_classes();
    *pkg.class_values.lock().unwrap() = None;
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
}
