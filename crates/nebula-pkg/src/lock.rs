//! `nebula.lock` v1：模块/别名 → 本地库、版本、来源与校验。
//!
//! 格式（UTF-8，行式）：
//! ```text
//! # Nebula lock v1
//! # 模块/库名 = 本地库名@版本|来源|路径|commit|sha256|签名者|key_id
//! github.com/cjxpj/rust-nebula/面板 = cjxpj/面板@1.1.0|github.com/cjxpj/rust-nebula|pkg/cjxpj/面板||hash|alice|0123456789abcdef0123456789abcdef
//! # 未签名条目只写到 sha256 段，保持旧格式可读。
//! # 别名 = 模块/库名
//! 面板 = github.com/cjxpj/rust-nebula/面板
//! ```
//!
//! 旧版 `库名 = 版本|来源|sha256` 仍可读取；写入统一用 v1。

use std::collections::BTreeMap;
use std::path::Path;

pub const LOCK_FILE: &str = "nebula.lock";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockEntry {
    /// 全局模块路径；旧式本地库为空。
    pub module: String,
    /// 本地库全名：`作者/库名` 或旧式裸名。
    pub local: String,
    pub version: String,
    pub source: String,
    pub path: String,
    pub commit: String,
    pub hash: String,
    /// 包签名发布者；未签名为空。
    pub signer: String,
    /// 包签名 Ed25519 公钥 id；未签名为空。
    pub key_id: String,
}

impl LockEntry {
    pub fn key(&self) -> &str {
        if self.module.is_empty() {
            &self.local
        } else {
            &self.module
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LockFile {
    /// key（模块优先，旧式库为本地名）→ 条目。
    pub entries: BTreeMap<String, LockEntry>,
    /// 别名 → 模块/本地库 key。
    pub aliases: BTreeMap<String, String>,
}

impl LockFile {
    pub fn read(root: &Path) -> LockFile {
        Self::read_file(&root.join(LOCK_FILE))
    }

    pub fn read_file(path: &Path) -> LockFile {
        let Ok(text) = std::fs::read_to_string(path) else {
            return LockFile::default();
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> LockFile {
        let mut out = LockFile::default();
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
            if rhs.contains('|') {
                if let Some(entry) = parse_entry(lhs, rhs) {
                    out.entries.insert(entry.key().to_string(), entry);
                }
            } else {
                // 别名行：面板 = github.com/...
                out.aliases.insert(lhs.to_string(), rhs.to_string());
            }
        }
        out
    }

    pub fn render(&self) -> String {
        let mut out = String::from(
            "# Nebula lock v1\n# 模块/库名 = 本地库名@版本|来源|路径|commit|sha256|签名者|key_id\n",
        );
        for entry in self.entries.values() {
            out.push_str(&format!(
                "{} = {}@{}|{}|{}|{}|{}",
                entry.key(),
                entry.local,
                entry.version,
                entry.source,
                entry.path,
                entry.commit,
                entry.hash
            ));
            if !entry.signer.is_empty() || !entry.key_id.is_empty() {
                out.push('|');
                out.push_str(&entry.signer);
                out.push('|');
                out.push_str(&entry.key_id);
            }
            out.push('\n');
        }
        if !self.aliases.is_empty() {
            out.push_str("# 别名 = 模块/库名\n");
            for (alias, target) in &self.aliases {
                out.push_str(&format!("{} = {}\n", alias, target));
            }
        }
        out
    }

    pub fn write(&self, root: &Path) -> Result<(), String> {
        std::fs::create_dir_all(root)
            .map_err(|e| format!("创建库根失败（{}）：{e}", root.display()))?;
        std::fs::write(root.join(LOCK_FILE), self.render())
            .map_err(|e| format!("写入 {} 失败：{e}", LOCK_FILE))
    }

    /// 插入/替换条目：同一个本地库只保留一条，旧条目与指向它的别名一并清理。
    pub fn upsert(&mut self, entry: LockEntry) {
        self.remove_local(&entry.local);
        self.entries.insert(entry.key().to_string(), entry);
    }

    pub fn remove_local(&mut self, local: &str) {
        let removed: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.local == local)
            .map(|(k, _)| k.clone())
            .collect();
        for key in &removed {
            self.entries.remove(key);
        }
        self.aliases
            .retain(|_, target| !removed.iter().any(|k| k == target) && target != local);
    }

    pub fn add_alias(&mut self, alias: &str, target: &str) -> bool {
        let alias = alias.trim();
        let target = target.trim();
        if alias.is_empty() || target.is_empty() || alias == target {
            return false;
        }
        if self.entries.contains_key(alias) {
            return false;
        }
        match self.aliases.get(alias) {
            Some(existing) => existing == target,
            None => {
                self.aliases.insert(alias.to_string(), target.to_string());
                true
            }
        }
    }

    /// 解析一个导入目标：先别名，再最长模块前缀，最后本地库名。
    /// 返回条目和剩余子包路径（可能为空）。
    pub fn resolve(&self, token: &str) -> Option<(&LockEntry, String)> {
        let token = token.trim().trim_matches('/');
        if token.is_empty() {
            return None;
        }
        let mut best: Option<(&LockEntry, String)> = None;
        let mut best_len = 0usize;

        // 别名：可以带子包（别名/子包）。
        for (alias, target) in &self.aliases {
            if let Some(rest) = strip_prefix_token(token, alias) {
                if let Some(entry) = self.entries.get(target) {
                    if alias.len() > best_len {
                        best = Some((entry, rest.clone()));
                        best_len = alias.len();
                    }
                }
            }
        }
        // 模块 / 本地库名。
        for (key, entry) in &self.entries {
            if let Some(rest) = strip_prefix_token(token, key) {
                if key.len() > best_len {
                    best = Some((entry, rest.clone()));
                    best_len = key.len();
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

fn parse_entry(lhs: &str, rhs: &str) -> Option<LockEntry> {
    let parts: Vec<&str> = rhs.split('|').collect();
    if parts.is_empty() {
        return None;
    }
    let first = parts[0].trim();
    if first.is_empty() {
        return None;
    }
    let (source, path, commit, hash, signer, key_id) = match parts.len() {
        // 签名版：版本|来源|路径|commit|sha256|签名者|key_id
        n if n >= 7 => (
            parts[1].trim().to_string(),
            parts[2].trim().to_string(),
            parts[3].trim().to_string(),
            parts[4].trim().to_string(),
            parts[5].trim().to_string(),
            parts[6].trim().to_string(),
        ),
        // 未签名新版：版本|来源|路径|commit|sha256
        5 | 6 => (
            parts[1].trim().to_string(),
            parts[2].trim().to_string(),
            parts[3].trim().to_string(),
            parts[4].trim().to_string(),
            String::new(),
            String::new(),
        ),
        // 兼容旧版：版本|来源|sha256
        3 => (
            parts[1].trim().to_string(),
            String::new(),
            String::new(),
            parts[2].trim().to_string(),
            String::new(),
            String::new(),
        ),
        // 过渡格式：版本|来源|路径|sha256
        4 => (
            parts[1].trim().to_string(),
            parts[2].trim().to_string(),
            String::new(),
            parts[3].trim().to_string(),
            String::new(),
            String::new(),
        ),
        _ => (
            parts
                .get(1)
                .map(|s| s.trim().to_string())
                .unwrap_or_default(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    };

    let lhs_module = looks_like_module(lhs);
    let (local, version) = match first.rsplit_once('@') {
        Some((local, version))
            if !local.trim().is_empty() && (lhs_module || local.trim() == lhs) =>
        {
            (local.trim().to_string(), version.trim().to_string())
        }
        _ => (lhs.to_string(), first.to_string()),
    };
    if local.is_empty() {
        return None;
    }
    Some(LockEntry {
        module: if lhs_module {
            lhs.to_string()
        } else {
            String::new()
        },
        local,
        version,
        source,
        path,
        commit,
        hash,
        signer,
        key_id,
    })
}

/// 首段含点且不是路径前缀，视为模块路径（如 `github.com/...`）。
pub fn looks_like_module(s: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_module_and_alias() {
        let mut lock = LockFile::default();
        lock.upsert(LockEntry {
            module: "github.com/acme/demo/面板".to_string(),
            local: "acme/面板".to_string(),
            version: "1.1.0".to_string(),
            source: "github.com/acme/demo".to_string(),
            path: "libs/面板".to_string(),
            commit: "abc123".to_string(),
            hash: "deadbeef".to_string(),
            signer: "alice".to_string(),
            key_id: "0123456789abcdef0123456789abcdef".to_string(),
        });
        assert!(lock.add_alias("面板", "github.com/acme/demo/面板"));

        let text = lock.render();
        let parsed = LockFile::parse(&text);
        let (entry, rest) = parsed.resolve("面板").expect("alias");
        assert_eq!(entry.local, "acme/面板");
        assert_eq!(rest, "");
        let (entry, rest) = parsed
            .resolve("github.com/acme/demo/面板/子包")
            .expect("module");
        assert_eq!(entry.local, "acme/面板");
        assert_eq!(rest, "子包");
    }

    #[test]
    fn reads_legacy_lock() {
        let lock = LockFile::parse("cjxpj/面板 = 1.1.0|https://example|sha\n");
        let (entry, _) = lock.resolve("cjxpj/面板").expect("legacy");
        assert_eq!(entry.module, "");
        assert_eq!(entry.local, "cjxpj/面板");
        assert_eq!(entry.version, "1.1.0");
        assert_eq!(entry.hash, "sha");
    }

    #[test]
    fn upsert_removes_old_local_and_aliases() {
        let mut lock = LockFile::default();
        lock.upsert(LockEntry {
            module: "github.com/acme/demo".into(),
            local: "acme/demo".into(),
            version: "1".into(),
            ..LockEntry::default()
        });
        lock.add_alias("demo", "github.com/acme/demo");
        lock.upsert(LockEntry {
            module: "github.com/acme/demo/v2".into(),
            local: "acme/demo".into(),
            version: "2".into(),
            ..LockEntry::default()
        });
        assert!(lock.entries.get("github.com/acme/demo").is_none());
        assert!(lock.entries.get("github.com/acme/demo/v2").is_some());
        assert!(!lock.aliases.contains_key("demo"));
    }
}
