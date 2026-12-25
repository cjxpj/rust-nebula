use super::*;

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
pub(super) const FILE_HASH_MEMO_MAX: usize = 8192;

/// 词库文件内容指纹的记忆：文件未改动时避免重复读盘与哈希。
pub(super) struct FileHashMemo {
    pub(super) len: u64,
    pub(super) modified: Option<std::time::SystemTime>,
    pub(super) hash: String,
    pub(super) lines: usize,
}

pub(super) static FILE_HASH_MEMO: LazyLock<Mutex<HashMap<String, FileHashMemo>>> =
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
    let lines = crate::base::util::split_lines(&bytes).len();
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

/// 依赖文件的指纹记忆：文件签名不变时避免重复读全文与哈希。
pub(super) struct DepFingerprint {
    pub(super) len: u64,
    pub(super) modified: Option<std::time::SystemTime>,
    pub(super) hash: String,
    pub(super) encrypted: bool,
}

pub(super) static DEP_FINGERPRINT_MEMO: LazyLock<Mutex<HashMap<String, DepFingerprint>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 取依赖文件的内容哈希与是否加密；签名未变时复用记忆，不重复读盘与哈希。
pub(crate) fn memoized_dep_fingerprint(path: &str) -> Option<(String, bool)> {
    let full = import_target_abs(path);
    let meta = fs::metadata(&full).ok()?;
    let key = full.to_string_lossy().into_owned();
    let len = meta.len();
    let modified = meta.modified().ok();
    {
        let g = DEP_FINGERPRINT_MEMO.lock().unwrap();
        if let Some(e) = g.get(&key) {
            if e.len == len && e.modified == modified {
                return Some((e.hash.clone(), e.encrypted));
            }
        }
    }
    let content = super::resolve::read_dic_file_content(path).ok()?;
    let hash = dic_hash_bytes(&content.raw);
    let encrypted = content.encrypted;
    let entry = DepFingerprint {
        len,
        modified,
        hash: hash.clone(),
        encrypted,
    };
    let mut g = DEP_FINGERPRINT_MEMO.lock().unwrap();
    if g.len() >= FILE_HASH_MEMO_MAX {
        g.clear();
    }
    g.insert(key, entry);
    Some((hash, encrypted))
}

/// 字符串 sha256 十六进制摘要。
pub fn dic_hash(s: &str) -> String {
    dic_hash_bytes(s.as_bytes())
}
