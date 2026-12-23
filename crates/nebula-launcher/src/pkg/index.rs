use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::pkg::manifest::{is_safe_segment, parse_ini, read_manifest};

/// 主仓根部的云库总目录地址（库名 → 独立仓库地址与展示元信息）。
pub const PUBLIC_INDEX_URL: &str =
    "https://raw.githubusercontent.com/cjxpj/rust-nebula/main/pkg-list.json";
/// 索引缓存默认有效时长（秒）：过期后启动器 / 面板会尝试拉取最新总目录。
pub const INDEX_TTL_SECS: u64 = 1800;
/// GitHub 加速镜像前缀（与启动词库的更新地址一致）。
pub const MIRROR_PREFIX: &str = "https://gh-proxy.com/";

/// 把 GitHub 官方地址换成 gh-proxy.com 镜像地址；非 GitHub 地址返回 None。
pub fn mirror_url(url: &str) -> Option<String> {
    let url = url.trim();
    (url.starts_with("https://raw.githubusercontent.com/")
        || url.starts_with("https://github.com/"))
    .then(|| format!("{MIRROR_PREFIX}{url}"))
}

/// 一条库索引：库名由 `packages` 的键承载，条目只存仓库地址与展示信息。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexEntry {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub adapt: String,
    #[serde(default)]
    pub docs: bool,
}

/// 库索引文件：`version` 为格式版本，`updated` 为上次拉取主仓总目录的 Unix 秒。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageIndex {
    #[serde(default = "default_schema")]
    pub version: u32,
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub packages: BTreeMap<String, IndexEntry>,
}

fn default_schema() -> u32 {
    nebula::runtime::dict::pkg_index::INDEX_SCHEMA
}

impl Default for PackageIndex {
    fn default() -> Self {
        Self {
            version: nebula::runtime::dict::pkg_index::INDEX_SCHEMA,
            updated: 0,
            packages: BTreeMap::new(),
        }
    }
}

/// 本机索引文件路径：`<数据目录>/<私有目录>/库索引.json`。
pub fn index_path(data_root: &Path) -> PathBuf {
    data_root
        .join(nebula::base::paths::private_dir_name())
        .join(nebula::runtime::dict::pkg_index::INDEX_FILE_NAME)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 读取本机索引；文件缺失或损坏时返回 None。
pub fn load(path: &Path) -> Option<PackageIndex> {
    let text = fs::read_to_string(path).ok()?;
    let mut idx: PackageIndex = serde_json::from_str(&text).ok()?;
    if idx.version == 0 {
        idx.version = nebula::runtime::dict::pkg_index::INDEX_SCHEMA;
    }
    Some(idx)
}

/// 读取本机索引，缺失时返回空索引。
pub fn load_or_default(path: &Path) -> PackageIndex {
    load(path).unwrap_or_default()
}

/// 原子写入本机索引。
pub fn save(path: &Path, index: &PackageIndex) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(index)
        .map_err(|e| format!("序列化库索引失败：{e}"))?;
    nebula::base::fs::atomic_fs::write_atomic(path, &bytes)
        .map_err(|e| format!("写入库索引失败（{}）：{e}", path.display()))
}

/// 判断索引是否仍在有效期内。
pub fn is_fresh(index: &PackageIndex) -> bool {
    now_secs().saturating_sub(index.updated) < INDEX_TTL_SECS
}

/// 拉取主仓总目录：先走 gh-proxy.com 镜像，失败时回退官方直连。
/// 校验 JSON 结构后返回，空包列表视为无效响应。
pub fn fetch_remote(url: &str, timeout: Duration) -> Result<PackageIndex, String> {
    let mut errors = Vec::new();
    if let Some(mirror) = mirror_url(url) {
        match fetch_remote_once(&mirror, timeout) {
            Ok(idx) => return Ok(idx),
            Err(e) => errors.push(e),
        }
    }
    match fetch_remote_once(url, timeout) {
        Ok(idx) => return Ok(idx),
        Err(e) => errors.push(e),
    }
    Err(errors.join("；"))
}

/// 主仓总目录的原始格式：`packages` 是云库仓库地址数组。
#[derive(Debug, Clone, Default, Deserialize)]
struct RemoteCatalog {
    #[serde(default = "default_schema")]
    version: u32,
    #[serde(default)]
    packages: Vec<String>,
}

/// 发起一次 GET 并取回正文；非 200 或读取失败返回错误。
fn http_get(url: &str, timeout: Duration) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(timeout)
        .timeout_write(timeout)
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("请求失败（{url}）：{e}"))?;
    if resp.status() != 200 {
        return Err(format!("HTTP {}（{url}）", resp.status()));
    }
    resp.into_string()
        .map_err(|e| format!("读取正文失败（{url}）：{e}"))
}

/// 仓库地址对应的原始文件地址候选：main / master 各自镜像优先与直连回退。
fn raw_candidates(address: &str, file: &str) -> Vec<String> {
    let addr = address.trim().trim_end_matches('/');
    let stripped = addr
        .strip_prefix("https://")
        .or_else(|| addr.strip_prefix("http://"))
        .unwrap_or(addr);
    let Some(path) = stripped.strip_prefix("github.com/") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for branch in ["main", "master"] {
        let raw = format!("https://raw.githubusercontent.com/{path}/{branch}/{file}");
        if let Some(m) = mirror_url(&raw) {
            out.push(m);
        }
        out.push(raw);
    }
    out
}

/// 拉取云库仓库根目录的 `nebula.ini`；main / master 与镜像都取不到时返回 None。
fn fetch_manifest(address: &str, timeout: Duration) -> Option<String> {
    for url in raw_candidates(address, "nebula.ini") {
        if let Ok(text) = http_get(&url, timeout) {
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// 由仓库地址与 `nebula.ini` 文本生成（库名, 索引条目）；无清单返回 None。
/// 库名取清单 `名称` 并去掉空白（与 pkg 目录名约定一致），缺省用仓库短名。
fn entry_from_manifest(address: &str, manifest_text: Option<&str>) -> Option<(String, IndexEntry)> {
    let address = address.trim().trim_end_matches('/').to_string();
    if address.is_empty() {
        return None;
    }
    let text = manifest_text?;
    let m = parse_ini(text);
    let pick = |k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let raw_title = pick("名称");
    let short = address.rsplit('/').next().unwrap_or("");
    let stripped: String = raw_title.chars().filter(|c| !c.is_whitespace()).collect();
    let name = if stripped.is_empty() {
        short.to_string()
    } else {
        stripped
    };
    if !is_safe_segment(&name) {
        return None;
    }
    let title = if raw_title.is_empty() {
        name.clone()
    } else {
        raw_title
    };
    let entry = IndexEntry {
        address,
        title,
        author: pick("作者"),
        version: pick("版本"),
        desc: pick("描述"),
        icon: pick("图标"),
        adapt: pick("适配版本"),
        docs: true,
    };
    Some((name, entry))
}

/// 解析主仓总目录 JSON；`packages` 必须是仓库地址数组。
fn parse_remote_catalog(text: &str, url: &str) -> Result<RemoteCatalog, String> {
    serde_json::from_str::<RemoteCatalog>(text)
        .map_err(|e| format!("库索引不是有效 JSON（{url}）：{e}"))
}

/// 从单个地址拉取主仓总目录：先取地址数组，再并发取各仓库的 nebula.ini 组装条目。
fn fetch_remote_once(url: &str, timeout: Duration) -> Result<PackageIndex, String> {
    let text = http_get(url, timeout).map_err(|e| format!("拉取库索引失败：{e}"))?;
    let remote = parse_remote_catalog(&text, url)?;
    let addresses: Vec<String> = remote
        .packages
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if addresses.is_empty() {
        return Err(format!("库索引内容为空（{url}）"));
    }
    let fetched: Vec<Option<(String, IndexEntry)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = addresses
            .into_iter()
            .map(|addr| {
                scope.spawn(move || {
                    let text = fetch_manifest(&addr, timeout);
                    entry_from_manifest(&addr, text.as_deref())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok().flatten())
            .collect()
    });
    let mut packages = BTreeMap::new();
    for (name, entry) in fetched.into_iter().flatten() {
        packages.insert(name, entry);
    }
    if packages.is_empty() {
        return Err(format!("库索引未取到任何仓库清单（{url}）"));
    }
    Ok(PackageIndex {
        version: remote.version.max(nebula::runtime::dict::pkg_index::INDEX_SCHEMA),
        updated: 0,
        packages,
    })
}

/// 合并远端总目录到本机索引：远端覆盖同名条目，保留只在本地补录的条目。
pub fn merge(local: &mut PackageIndex, remote: &PackageIndex) {
    for (name, entry) in &remote.packages {
        local.packages.insert(name.clone(), entry.clone());
    }
    local.version = remote.version.max(nebula::runtime::dict::pkg_index::INDEX_SCHEMA);
    local.updated = now_secs();
}

/// 拉取远端总目录并合并写回本机索引；失败时返回错误（调用方可回退到本地缓存）。
pub fn refresh(
    data_root: &Path,
    url: &str,
    timeout: Duration,
) -> Result<PackageIndex, String> {
    let path = index_path(data_root);
    let mut local = load_or_default(&path);
    let remote = fetch_remote(url, timeout)?;
    merge(&mut local, &remote);
    save(&path, &local)?;
    Ok(local)
}

/// 拉取成功后写回；失败则回退本地缓存（可能为空索引）。
pub fn refresh_or_load(data_root: &Path, url: &str, timeout: Duration) -> PackageIndex {
    let path = index_path(data_root);
    let mut idx = load_or_default(&path);
    if is_fresh(&idx) && !idx.packages.is_empty() {
        return idx;
    }
    if let Ok(remote) = fetch_remote(url, timeout) {
        merge(&mut idx, &remote);
        let _ = save(&path, &idx);
    }
    idx
}

/// 把本地库按 `nebula.ini` 补录进索引（索引已有非空地址的库不动）。
pub fn ensure_local_entry(index: &mut PackageIndex, name: &str, lib_dir: &Path) -> bool {
    if !is_safe_segment(name) {
        return false;
    }
    if let Some(old) = index.packages.get(name) {
        if !old.address.trim().is_empty() {
            return false;
        }
    }
    let Some(value) = nebula::runtime::dict::pkg_index::local_entry(name, lib_dir) else {
        return false;
    };
    let Ok(entry) = serde_json::from_value::<IndexEntry>(value) else {
        return false;
    };
    if let Some(old) = index.packages.get(name) {
        if old.address.trim().is_empty()
            && entry.address.trim().is_empty()
            && old.version == entry.version
            && old.title == entry.title
        {
            return false;
        }
    }
    index.packages.insert(name.to_string(), entry);
    true
}

/// 从索引里按库名或仓库地址找到对应条目。
pub fn lookup<'a>(
    index: &'a PackageIndex,
    spec: &str,
) -> Option<(&'a str, &'a IndexEntry)> {
    let spec = spec.trim().trim_end_matches('/');
    if let Some((name, entry)) = index.packages.get_key_value(spec) {
        return Some((name.as_str(), entry));
    }
    index
        .packages
        .iter()
        .find(|(_, e)| e.address.trim().trim_end_matches('/') == spec)
        .map(|(n, e)| (n.as_str(), e))
}

/// 优先按索引把库名/地址统一成（库名, 仓库地址），供安装器与启动前预下载使用。
pub fn resolve_spec(data_root: &Path, spec: &str) -> Option<(String, String)> {
    let path = index_path(data_root);
    let idx = load(&path)?;
    let (name, entry) = lookup(&idx, spec)?;
    if entry.address.trim().is_empty() {
        return None;
    }
    Some((name.to_string(), entry.address.trim().to_string()))
}

/// 安装完成后确保索引里有该库条目（本地库有 地址 时补录）；索引文件还不存在时不主动创建。
pub fn touch_after_install(data_root: &Path, name: &str, lib_dir: &Path) {
    let path = index_path(data_root);
    if !path.is_file() {
        return;
    }
    let mut idx = load_or_default(&path);
    if ensure_local_entry(&mut idx, name, lib_dir) {
        let _ = save(&path, &idx);
    }
}

/// 仅用于测试 / 校验：索引条目与本地库清单是否一致。
pub fn entry_matches_manifest(entry: &IndexEntry, lib_dir: &Path) -> bool {
    read_manifest(lib_dir)
        .map(|m| m.address.trim().trim_end_matches('/') == entry.address.trim().trim_end_matches('/'))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_index_{}_{}_{}",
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

    fn write_lib(base: &Path, name: &str, addr: &str) {
        let dir = base.join("pkg").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("nebula.ini"),
            format!(
                "名称 = {name}\n作者 = alice\n版本 = 1.2.3\n地址 = {addr}\n描述 = 演示\n适配版本 = 5\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
    }

    #[test]
    fn local_entry_roundtrip_and_merge_keeps_local_only() {
        let base = temp_dir("merge");
        write_lib(&base, "演示库", "github.com/cjxpj/nebula-演示库");
        let mut idx = PackageIndex::default();
        assert!(ensure_local_entry(&mut idx, "演示库", &base.join("pkg").join("演示库")));
        assert_eq!(
            idx.packages["演示库"].address,
            "github.com/cjxpj/nebula-演示库"
        );
        assert!(!ensure_local_entry(&mut idx, "演示库", &base.join("pkg").join("演示库")));

        let remote: PackageIndex = serde_json::from_str(
            r#"{"version":1,"updated":0,"packages":{"远程库":{"address":"github.com/cjxpj/nebula-远程库","title":"远程库"}}}"#,
        )
        .unwrap();
        merge(&mut idx, &remote);
        assert!(idx.packages.contains_key("演示库"), "本地补录条目应保留");
        assert!(idx.packages.contains_key("远程库"), "远端条目应合并");
        assert!(idx.updated > 0);

        let path = index_path(&base);
        save(&path, &idx).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.packages["远程库"].address, "github.com/cjxpj/nebula-远程库");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mirror_url_prefixes_github_only() {
        assert_eq!(
            mirror_url("https://raw.githubusercontent.com/a/b/main/x.json").as_deref(),
            Some("https://gh-proxy.com/https://raw.githubusercontent.com/a/b/main/x.json")
        );
        assert_eq!(
            mirror_url("https://github.com/a/b/archive/HEAD.zip").as_deref(),
            Some("https://gh-proxy.com/https://github.com/a/b/archive/HEAD.zip")
        );
        assert_eq!(mirror_url("https://gitee.com/a/b/x"), None);
        assert_eq!(mirror_url("http://127.0.0.1:8080/x"), None);
    }

    #[test]
    fn remote_catalog_is_address_array() {
        let remote = parse_remote_catalog(
            r#"{"version":1,"packages":["github.com/cjxpj/nebula-ai","github.com/cjxpj/nebula-ffmpeg"]}"#,
            "test",
        )
        .unwrap();
        assert_eq!(remote.packages.len(), 2);
        assert_eq!(remote.packages[0], "github.com/cjxpj/nebula-ai");
        assert!(parse_remote_catalog(r#"{"version":1,"packages":{"AI协作":{}}}"#, "test").is_err());
    }

    #[test]
    fn entry_comes_from_repo_manifest() {
        let ini = "名称 = QQ 官方机器人\n作者 = cjxpj\n地址 = github.com/cjxpj/nebula-qq\n版本 = 3.2.1\n描述 = 第一行\n     第二行\n图标 = 资源/图标.svg\n适配版本 = 6\n";
        let (name, entry) =
            entry_from_manifest("github.com/cjxpj/nebula-qq/", Some(ini)).unwrap();
        assert_eq!(name, "QQ官方机器人");
        assert_eq!(entry.address, "github.com/cjxpj/nebula-qq");
        assert_eq!(entry.title, "QQ 官方机器人");
        assert_eq!(entry.version, "3.2.1");
        assert_eq!(entry.desc, "第一行\n第二行");
        assert_eq!(entry.icon, "资源/图标.svg");
        assert_eq!(entry.adapt, "6");
        assert!(entry.docs);
        assert!(entry_from_manifest("github.com/cjxpj/nebula-ai", None).is_none());
    }

    #[test]
    fn raw_candidates_cover_main_master_and_mirror() {
        let urls = raw_candidates("github.com/cjxpj/nebula-ai", "nebula.ini");
        assert_eq!(
            urls[0],
            "https://gh-proxy.com/https://raw.githubusercontent.com/cjxpj/nebula-ai/main/nebula.ini"
        );
        assert!(urls.iter().any(|u| u == "https://raw.githubusercontent.com/cjxpj/nebula-ai/main/nebula.ini"));
        assert!(urls.iter().any(|u| u.contains("/master/nebula.ini")));
        assert!(raw_candidates("gitee.com/a/b", "nebula.ini").is_empty());
    }

    #[test]
    fn lookup_accepts_name_and_address() {
        let mut idx = PackageIndex::default();
        idx.packages.insert(
            "演示库".into(),
            IndexEntry {
                address: "github.com/cjxpj/nebula-演示库".into(),
                ..Default::default()
            },
        );
        assert_eq!(lookup(&idx, "演示库").map(|x| x.0), Some("演示库"));
        assert_eq!(
            lookup(&idx, "github.com/cjxpj/nebula-演示库/").map(|x| x.0),
            Some("演示库")
        );
    }
}
