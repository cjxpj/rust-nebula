use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::pkg::index::{self, PackageIndex};
use crate::pkg::install::{install, InstallOptions};

const MAX_SCAN_LIBS: usize = 512;
const MAX_SCAN_FILES: usize = 20_000;

/// 启动前预下载结果：本次自动下载的库与补录进索引的本地库。
#[derive(Debug, Clone, Default)]
pub struct PrepareReport {
    pub downloaded: Vec<String>,
    pub indexed: Vec<String>,
}

/// 从 `$引入` 目标里取库名：只认平铺库（`库名` / `库名/子包`），跳过 `@/`、单文件与动态目标。
fn target_lib_name(target: &str) -> Option<String> {
    let t = target.trim().replace('\\', "/");
    if t.is_empty()
        || t.starts_with('@')
        || t.ends_with(".n")
        || t.contains("://")
        || t.contains('%')
        || t.contains('$')
    {
        return None;
    }
    let t = t.trim_start_matches("./").trim_matches('/');
    let first = t.split('/').find(|s| !s.is_empty())?;
    if matches!(first, "." | "..") || first.starts_with('@') {
        return None;
    }
    Some(first.to_string())
}

/// 扫描一个词库文件的 `$引入` 行，收集外部库名。
fn scan_file_imports(file: &Path, out: &mut Vec<String>) {
    let Ok(text) = fs::read_to_string(file) else {
        return;
    };
    let text = text.trim_start_matches('\u{feff}');
    for line in text.lines() {
        if let Some((_alias, target)) = nebula::lang::syntax::parse_import_line(line.trim()) {
            if let Some(name) = target_lib_name(&target) {
                out.push(name);
            }
        }
    }
}

/// 收集目录下全部 `.n` 文件（跳过隐藏项与符号链接）。
fn collect_n_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_SCAN_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        if out.len() >= MAX_SCAN_FILES {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with('_') || name == "target" {
            continue;
        }
        let Ok(md) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_n_files(&e.path(), out);
        } else if e.path().extension().and_then(|s| s.to_str()) == Some("n") {
            out.push(e.path());
        }
    }
}

/// 扫描路径（启动词库文件或启动文件夹）里的全部 `$引入`。
fn startup_imports(startup: &Path) -> Vec<String> {
    let mut files = Vec::new();
    if startup.is_file() {
        files.push(startup.to_path_buf());
    } else if startup.is_dir() {
        collect_n_files(startup, &mut files);
    }
    let mut names = Vec::new();
    for f in files {
        scan_file_imports(&f, &mut names);
    }
    names
}

/// 扫描一个库目录内全部 `.n` 的 `$引入`。
fn library_imports(lib_dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_n_files(lib_dir, &mut files);
    let mut names = Vec::new();
    for f in files {
        scan_file_imports(&f, &mut names);
    }
    names
}

fn refresh_remote(index: &mut PackageIndex, data_root: &Path) -> bool {
    let path = index::index_path(data_root);
    match index::fetch_remote(index::PUBLIC_INDEX_URL, Duration::from_secs(12)) {
        Ok(remote) => {
            index::merge(index, &remote);
            let _ = index::save(&path, index);
            true
        }
        Err(_) => false,
    }
}

/// 启动前检索索引列表：把启动词库及其依赖引用到、且索引中有地址的缺失库提前下载到 pkg/。
///
/// 任何必需库下载失败、或既不在本地也不在索引中，直接返回错误中止启动。
pub fn prepare_startup(
    startup: &Path,
    pkg_root: &Path,
    data_root: &Path,
) -> Result<PrepareReport, String> {
    let idx_path = index::index_path(data_root);
    let mut index = index::load_or_default(&idx_path);
    let mut report = PrepareReport::default();
    let mut dirty = false;

    // 只在遇到本地缺失且索引里查不到的库时才联网刷新总目录，全部本地就绪时不访问网络。
    let mut remote_tried = false;

    fs::create_dir_all(pkg_root)
        .map_err(|e| format!("创建库根失败（{}）：{e}", pkg_root.display()))?;

    let mut queue: VecDeque<String> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    for name in startup_imports(startup) {
        if queued.insert(name.clone()) {
            queue.push_back(name);
        }
    }

    let mut scanned: HashSet<String> = HashSet::new();
    while let Some(lib) = queue.pop_front() {
        if scanned.len() >= MAX_SCAN_LIBS {
            return Err(format!("启动前库依赖扫描超过上限（{MAX_SCAN_LIBS}）"));
        }
        let lib_dir = pkg_root.join(&lib);
        if crate::pkg::package::is_package_dir(&lib_dir) {
            if index::ensure_local_entry(&mut index, &lib, &lib_dir) {
                report.indexed.push(lib.clone());
                dirty = true;
            }
            if scanned.insert(lib.clone()) {
                for dep in library_imports(&lib_dir) {
                    if queued.insert(dep.clone()) {
                        queue.push_back(dep);
                    }
                }
            }
            continue;
        }

        let mut entry = index.packages.get(&lib).cloned();
        let stale = !index::is_fresh(&index);
        if !remote_tried
            && (stale
                || entry
                    .as_ref()
                    .is_none_or(|e| e.address.trim().is_empty()))
        {
            remote_tried = true;
            if refresh_remote(&mut index, data_root) {
                dirty = true;
            }
            entry = index.packages.get(&lib).cloned();
        }
        let Some(entry) = entry else {
            return Err(format!(
                "库不存在于索引列表且本地缺失：{lib}（索引：{}）",
                idx_path.display()
            ));
        };
        let address = entry.address.trim().trim_end_matches('/').to_string();
        if address.is_empty() {
            return Err(format!("库索引缺少仓库地址：{lib}"));
        }
        println!("[库索引] 启动前自动下载：{lib} <- {address}");
        let opts = InstallOptions {
            root: pkg_root.to_path_buf(),
            name: Some(lib.clone()),
            force: true,
            allow_unsigned: true,
            ..InstallOptions::default()
        };
        install(&address, &opts)
            .map_err(|e| format!("启动前自动下载库「{lib}」失败（{address}）：{e}"))?;
        report.downloaded.push(lib.clone());
        if scanned.insert(lib.clone()) {
            for dep in library_imports(&lib_dir) {
                if queued.insert(dep.clone()) {
                    queue.push_back(dep);
                }
            }
        }
    }

    if dirty {
        index::save(&idx_path, &index)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_preflight_{}_{}_{}",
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

    fn write_lib(dir: &Path, name: &str, addr: &str, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("nebula.ini"),
            format!("名称 = {name}\n作者 = alice\n版本 = 1.0.0\n地址 = {addr}\n"),
        )
        .unwrap();
        fs::write(dir.join("main.n"), body).unwrap();
    }

    /// 索引里有地址、本地缺失的启动依赖，启动前自动下载到 pkg/<库名>。
    #[test]
    fn downloads_missing_startup_library_from_index() {
        let base = temp_dir("download");
        let data_root = base.join("data");
        let pkg_root = data_root.join("pkg");
        let src = base.join("src").join("演示库");
        write_lib(&src, "演示库", "github.com/cjxpj/nebula-演示库", "\n[公开函数]问候\n你好\n");
        let mut idx = PackageIndex::default();
        idx.packages.insert(
            "演示库".into(),
            index::IndexEntry {
                address: src.to_string_lossy().into_owned(),
                title: "演示库".into(),
                version: "1.0.0".into(),
                ..Default::default()
            },
        );
        index::save(&index::index_path(&data_root), &idx).unwrap();

        let start = data_root.join("start.n");
        fs::write(&start, "$引入 演示库$\n\n[f]main\n").unwrap();

        let report = prepare_startup(&start, &pkg_root, &data_root).expect("preflight");
        assert_eq!(report.downloaded, vec!["演示库".to_string()]);
        assert!(pkg_root.join("演示库").join("main.n").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    /// 本地已有但索引没有的库，启动前按 nebula.ini 补录进 private/库索引.json。
    #[test]
    fn indexes_local_library_missing_from_index() {
        let base = temp_dir("local");
        let data_root = base.join("data");
        let pkg_root = data_root.join("pkg");
        write_lib(
            &pkg_root.join("本地库"),
            "本地库",
            "github.com/cjxpj/nebula-本地库",
            "\n[公开函数]问候\n你好\n",
        );
        let start = data_root.join("start.n");
        fs::write(&start, "$引入 本地库$\n\n[f]main\n").unwrap();

        let report = prepare_startup(&start, &pkg_root, &data_root).expect("preflight");
        assert_eq!(report.indexed, vec!["本地库".to_string()]);
        let loaded = index::load(&index::index_path(&data_root)).expect("索引应写入");
        assert_eq!(
            loaded.packages["本地库"].address,
            "github.com/cjxpj/nebula-本地库"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// 本地缺失且索引里没有（且拉取远端失败）的库：启动失败并报错。
    #[test]
    fn fails_when_startup_library_cannot_be_resolved() {
        let base = temp_dir("missing");
        let data_root = base.join("data");
        let pkg_root = data_root.join("pkg");
        // 写入非空索引，避免测试真的去访问远端总目录。
        let mut idx = PackageIndex::default();
        idx.packages.insert(
            "占位".into(),
            index::IndexEntry {
                address: "github.com/cjxpj/nebula-占位".into(),
                ..Default::default()
            },
        );
        index::save(&index::index_path(&data_root), &idx).unwrap();
        let start = data_root.join("start.n");
        fs::write(&start, "$引入 不存在的库$\n\n[f]main\n").unwrap();

        let err = prepare_startup(&start, &pkg_root, &data_root).expect_err("应启动失败");
        assert!(err.contains("不存在的库"), "{err}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn target_names_skip_internal_and_dynamic_imports() {
        assert_eq!(target_lib_name("ffmpeg"), Some("ffmpeg".into()));
        assert_eq!(target_lib_name("库名/子包"), Some("库名".into()));
        assert_eq!(target_lib_name("@/协议"), None);
        assert_eq!(target_lib_name("状态.n"), None);
        assert_eq!(target_lib_name("%库%"), None);
    }
}
