use super::*;

pub(super) static RESOURCE_DICS: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 规范化资源词库名：去掉 @/ 前缀与首部 /，统一为正斜杠分隔的相对路径。
pub(super) fn normalize_resource_name(name: &str) -> String {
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

pub(super) struct AutoImportLib {
    pub(super) dir: String,
    pub(super) value: Arc<BuildValue>,
}

pub(super) static AUTO_IMPORTS: LazyLock<Mutex<Vec<AutoImportLib>>> = LazyLock::new(|| Mutex::new(Vec::new()));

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
    if prefix == crate::base::paths::LIB_DIR_NAME {
        // 释放失败不阻断加载：本地已有文件照常参与自动引入。
        let _ = crate::release_builtin_lib(dir);
    }
    clear_auto_import_prefix(prefix);
    add_auto_import_dir(dir, prefix)
}

/// 递归收集 dir 下的 .n 文件（目录不存在时返回空）。
pub(super) fn collect_n_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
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
pub(super) fn push_auto_import(name: &str, content: &str) -> bool {
    let key = format!("@{}", name);
    let lines = crate::base::util::split_lines(content.as_bytes());
    let holder = format!("{}/{}", crate::base::paths::private_dir_name(), name);
    let bv = Arc::new(crate::lang::parser::build_dic(&holder, &lines));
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
pub(super) fn collect_resource_dics(
    dir: &include_dir::Dir<'_>,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) {
    let base = format!("{}/", dir.path().to_string_lossy().replace('\\', "/"));
    collect_resource_dics_in(dir, &base, prefix, out);
}

pub(super) fn collect_resource_dics_in(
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
