use super::*;

pub(super) static IMPORTED_LIBS: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String)>>> =
    std::sync::OnceLock::new();

pub(super) fn imported_libs_slot() -> &'static std::sync::Mutex<Vec<(String, String)>> {
    IMPORTED_LIBS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 已引入的库（(库名, 入口词库绝对路径)，按首次引入顺序）。
pub fn imported_libs() -> Vec<(String, String)> {
    imported_libs_slot()
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

pub(super) fn record_imported_lib(name: &str, entry: &str) {
    if let Ok(mut v) = imported_libs_slot().lock() {
        if v.iter().any(|(n, _)| n == name) {
            return;
        }
        v.push((name.to_string(), entry.to_string()));
    }
}

/// 移除某个库的引入记录（运行期卸载库用），使该库下次被 `$引入` 时重新走编译/初始化。
pub fn remove_imported_lib(name: &str) {
    if let Ok(mut v) = imported_libs_slot().lock() {
        v.retain(|(n, _)| n != name);
    }
}

/// 清空全部引入记录（启动词库重新执行前调用）。
pub fn clear_imported_libs() {
    if let Ok(mut v) = imported_libs_slot().lock() {
        v.clear();
    }
}

/// 库入口带进来的生命周期词条改名：初始化 → 库初始化::<库名>、 头部代码（@头部）→ 库初始化::<库名>::中间件。
pub(super) fn transform_lib_entry(pkg: &mut BuildValue, lib_name: &str) {
    pkg.is_lib = true;
    let Some(list) = pkg.dic_funcs.get_mut("函数") else {
        return;
    };
    for e in list.iter_mut() {
        let renamed = if e.trigger == crate::runtime::core::model::INIT_TRIGGER {
            Some(format!("{}{}", crate::runtime::core::model::LIB_INIT_PREFIX, lib_name))
        } else if e.trigger == crate::runtime::core::model::HEADER_TRIGGER {
            Some(format!(
                "{}{}{}",
                crate::runtime::core::model::LIB_INIT_PREFIX,
                lib_name,
                crate::runtime::core::model::LIB_INIT_MIDDLEWARE_SUFFIX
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
                    crate::lang::diagnostic::code::LIB_PRIVATE_CONFLICT,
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
                crate::lang::diagnostic::code::DUPLICATE_FUNCTION,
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

pub struct ImportStack {
    pub deps: HashMap<String, String>,
    pub warnings: Vec<BuildWarning>,
    pub errors: Vec<BuildWarning>,
    pub(super) files: HashSet<String>,
    pub(super) cur_file: String,
    pub(super) import_depth: usize,
    pub(super) private_rel: String,
    pub(super) encrypted: bool,
    /// 当前目录包全部成员文件的类方法签名（`类名.方法`）：单文件编译时补齐兄弟文件的方法。
    pub(crate) package_class_sigs: crate::toolkit::precompile::typecheck::ExtraClassSigs,
    /// 已检查过适配号的库（库名），避免同一库被多处引入时刷屏。
    pub(super) checked_adapters: HashSet<String>,
    /// 已提示过未声明依赖的（清单, 目标），避免同一引入方重复刷屏。
    pub(super) undeclared_warned: HashSet<String>,
}

/// 解析选择性引入左侧符号列表：含逗号按公开符号列表解析，否则返回 None（保持别名语义）。
pub fn parse_selective_alias(var_name: &str) -> Option<Vec<String>> {
    if !var_name.contains(',') && !var_name.contains('，') {
        return None;
    }
    let list: Vec<String> = var_name
        .split([',', '，'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

/// 扫描一个词库文件所在目录包（同目录全部顶层成员 .n）的类方法签名，
/// 供单文件预编译检查解析兄弟文件定义的 `类名.方法` 调用。
pub(crate) fn sibling_class_sigs(dic_path: &str) -> crate::toolkit::precompile::typecheck::ExtraClassSigs {
    let mut out = crate::toolkit::precompile::typecheck::ExtraClassSigs::new();
    let Some(dir) = std::path::Path::new(dic_path).parent() else {
        return out;
    };
    if dir.as_os_str().is_empty() {
        return out;
    }
    let dir = dir.to_string_lossy().replace('\\', "/");
    for file_path in package_entry_files(&dir) {
        if let Ok(content) = read_dic_file_content(&file_path) {
            crate::toolkit::precompile::typecheck::scan_class_sigs_from_lines(
                &content.lines,
                &mut out,
            );
        }
    }
    out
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
            package_class_sigs: HashMap::new(),
            checked_adapters: HashSet::new(),
            undeclared_warned: HashSet::new(),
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
                crate::lang::diagnostic::code::LIB_ADAPTER_MISMATCH,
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
        crate::lang::parser::parse_import_line(line)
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
        self.load_import_inner(dic_path, target, f_header_name, None)
    }

    /// 选择性引入（`甲,乙:$引入 库名$`）：只把列出的公开符号暴露给引入方。
    pub fn load_import_selected(
        &mut self,
        dic_path: &str,
        target: &str,
        f_header_name: &str,
        symbols: &[String],
    ) -> Result<LoadedImport> {
        self.load_import_inner(dic_path, target, f_header_name, Some(symbols))
    }

    /// 内部加载实现：`select` 为 Some 时按公开符号列表做选择性过滤。
    fn load_import_inner(
        &mut self,
        dic_path: &str,
        target: &str,
        f_header_name: &str,
        select: Option<&[String]>,
    ) -> Result<LoadedImport> {
        let mut pkg = BuildValue::new();

        if let Err(e) = validate_import_target(target) {
            self.add_error(crate::lang::diagnostic::code::IMPORT_ERROR, 0, &e.message);
            return Ok(LoadedImport {
                is_dir: false,
                is_file: false,
                root: String::new(),
                value: pkg,
                instance_name: String::new(),
            });
        }

        let trimmed = target.trim();

        let mut files_to_load: Vec<String> = Vec::new();
        let (lib_name, lib_entry, resolution) =
            match resolve_import_target(dic_path, &self.private_rel, trimmed) {
                Ok(res) => {
                    let lib_name = res.lib_name.clone().filter(|_| res.is_pkg_lib);
                    let lib_entry = lib_name.as_ref().map(|_| res.entry.clone());
                    (lib_name, lib_entry, Some(res))
                }
                Err(msg) => {
                    self.add_error(crate::lang::diagnostic::code::IMPORT_ERROR, 0, &msg);
                    return Ok(LoadedImport {
                        is_dir: false,
                        is_file: false,
                        root: String::new(),
                        value: pkg,
                        instance_name: String::new(),
                    });
                }
            };
        let entry = resolution
            .as_ref()
            .map(|r| r.entry.clone())
            .unwrap_or_default();
        let is_package = resolution.as_ref().map(|r| r.is_package).unwrap_or(false);
        let lib_root = if is_package { entry.clone() } else { entry_parent(&entry) };
        self.check_library_adapter(&entry, dic_path);
        if let Some(res) = resolution.as_ref() {
            self.check_declared_dependency(dic_path, res);
        }
        // 目录即包：库根与子包都加载目录下全部顶层成员 .n，不再依赖 main.n 入口；
        // `_` / `.` 开头的是独立执行入口（路由 / 面板 / 会话），不参与合并。
        let package_merge = is_package;
        if is_package {
            files_to_load = package_entry_files(&entry);
        } else {
            files_to_load.push(entry);
        }
        if files_to_load.len() > MAX_IMPORT_FILE_COUNT {
            self.add_warning(
                crate::lang::diagnostic::code::IMPORT_WARNING,
                0,
                &format!(
                    "目录引入文件数超过上限（{}），仅加载前 {} 个：{}",
                    MAX_IMPORT_FILE_COUNT, MAX_IMPORT_FILE_COUNT, target
                ),
            );
            files_to_load.truncate(MAX_IMPORT_FILE_COUNT);
        }

        // 目录包按文件分别编译：先扫一遍全部成员函数的类方法头，让每个文件的
        // 预编译类型检查都能解析兄弟文件里的 `类名.方法` 签名；嵌套引入结束后恢复外层上下文。
        let saved_package_sigs = std::mem::take(&mut self.package_class_sigs);
        if is_package {
            let mut sigs = crate::toolkit::precompile::typecheck::ExtraClassSigs::new();
            for file_path in &files_to_load {
                if let Ok(content) = read_dic_file_content(file_path) {
                    crate::toolkit::precompile::typecheck::scan_class_sigs_from_lines(
                        &content.lines,
                        &mut sigs,
                    );
                }
            }
            self.package_class_sigs = sigs;
        }
        for file_path in files_to_load {
            if self.import_depth >= MAX_IMPORT_DEPTH {
                self.add_warning(
                    crate::lang::diagnostic::code::IMPORT_WARNING,
                    0,
                    &format!(
                        "引入层数超过上限（{}），跳过：{}",
                        MAX_IMPORT_DEPTH, file_path
                    ),
                );
                continue;
            }
            if let Err(e) = ensure_within_private(&file_path, &self.private_rel) {
                self.add_error(crate::lang::diagnostic::code::IMPORT_ERROR, 0, &e.message);
                continue;
            }
            if !self.push(&file_path) {
                self.add_warning(
                    crate::lang::diagnostic::code::IMPORT_WARNING,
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
            let mut z = crate::lang::parser::build_dic_with_stack(&file_path, &content.lines, self);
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

        // 恢复外层目录包的类方法签名表（单文件引入不改变上下文）。
        self.package_class_sigs = saved_package_sigs;
        if let Some(name) = lib_name {
            transform_lib_entry(&mut pkg, &name);
            if let Some(entry) = lib_entry {
                record_imported_lib(&name, &import_target_abs(&entry).to_string_lossy());
            }
        }
        if let Some(symbols) = select {
            let owner = resolution
                .as_ref()
                .and_then(|r| r.lib_name.clone())
                .unwrap_or_else(|| {
                    resolution
                        .as_ref()
                        .map(|r| r.lookup.clone())
                        .unwrap_or_default()
                });
            self.apply_selective_symbols(&mut pkg, symbols, &owner);
        }

        Ok(LoadedImport {
            is_dir: false,
            is_file: false,
            root: lib_root,
            value: pkg,
            instance_name: String::new(),
        })
    }

    /// 依赖声明校验：带 `nebula.toml` 的清单要求显式声明直接依赖。
    ///
    /// 本地库未声明只给警告并放行（开发模式宽限 `pkg/` 下本地库）；
    /// 远程 / 完整地址引入未声明直接报错，阻止隐式依赖传递。旧 `nebula.ini` 清单保持宽松不报。
    fn check_declared_dependency(&mut self, dic_path: &str, res: &ImportResolution) {
        let base = res.lookup.as_str();
        if base.starts_with("@/") || base.contains("://") {
            return;
        }
        let ctx = project_context();
        let Some(manifest) = importer_manifest(dic_path, &ctx) else {
            return;
        };
        // 同库子包（库内相对引入）不算跨库依赖。
        let target_dir = import_target_abs(&res.entry);
        let target_root = if res.is_package {
            target_dir.clone()
        } else {
            target_dir
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default()
        };
        if let Some(root) = lib_root_of(dic_path) {
            let root_abs = normalize_abs(&import_target_abs(&root));
            if normalize_abs(&target_root) == root_abs || is_within(&root_abs, &target_dir) {
                return;
            }
        }
        // 引擎 / 标准自带的内嵌库放行。
        if let Some(name) = &res.lib_name {
            if crate::runtime::dict::compiled::is_compiled_library(name) {
                return;
            }
        }
        let local = read_manifest_info(&target_root);
        let lib_address = local
            .as_ref()
            .map(|m| m.address.trim().to_string())
            .unwrap_or_default();
        if manifest.declares(base, res.lib_name.as_deref(), &lib_address) {
            return;
        }
        let key = res.lib_name.clone().unwrap_or_else(|| base.to_string());
        let dedup_key = format!("{}|{}", manifest.name.trim(), key);
        if !self.undeclared_warned.insert(dedup_key) {
            return;
        }
        let owner = if manifest.name.trim().is_empty() {
            "当前项目".to_string()
        } else {
            format!("项目/库「{}」", manifest.name.trim())
        };
        if looks_like_module(base) {
            let msg = format!(
                "{} 引入了未声明的远程依赖「{}」：请在 nebula.toml 的 [dependencies] 中声明（或运行 np add {}）",
                owner, base, base
            );
            self.add_error(crate::lang::diagnostic::code::IMPORT_ERROR, 0, &msg);
        } else {
            let msg = format!(
                "{} 引入了未在清单声明的依赖「{}」：请在 nebula.toml 的 [dependencies] 中声明（或运行 np add {}）",
                owner, key, key
            );
            self.add_warning(crate::lang::diagnostic::code::IMPORT_WARNING, 0, &msg);
        }
    }

    /// 选择性引入过滤：只保留点名的公开符号，其余公开符号降为库内私有。
    fn apply_selective_symbols(&mut self, pkg: &mut BuildValue, symbols: &[String], owner: &str) {
        let owner_arc: Arc<str> = Arc::from(owner);
        let mut keep: Vec<Arc<BuildDic>> = Vec::new();
        let mut hidden: Vec<Arc<BuildDic>> = Vec::new();
        let mut found: HashSet<String> = HashSet::new();
        if let Some(list) = pkg.dic_funcs.remove("公开函数") {
            for e in list {
                if symbols.iter().any(|s| s == &e.trigger) {
                    found.insert(e.trigger.clone());
                    let mut nd = (*e).clone();
                    if nd.owner.is_none() {
                        nd.owner = Some(owner_arc.clone());
                    }
                    keep.push(Arc::new(nd));
                } else {
                    let mut nd = (*e).clone();
                    nd.private = true;
                    if nd.owner.is_none() {
                        nd.owner = Some(owner_arc.clone());
                    }
                    hidden.push(Arc::new(nd));
                }
            }
        }
        if !keep.is_empty() {
            pkg.dic_funcs.insert("公开函数".to_string(), keep);
        }
        if !hidden.is_empty() {
            let entry = pkg.dic_funcs.entry("函数".to_string()).or_default();
            for h in hidden {
                if !entry
                    .iter()
                    .any(|e| e.trigger == h.trigger && e.private)
                {
                    entry.push(h);
                }
            }
        }
        // 其余类别补齐 owner：库内函数互调按 owner 放行，但引入方不能裸名调用未点名符号。
        for list in pkg.dic_funcs.values_mut() {
            for e in list.iter_mut() {
                if e.owner.is_none() {
                    let mut nd = (**e).clone();
                    nd.owner = Some(owner_arc.clone());
                    *e = Arc::new(nd);
                }
            }
        }
        let missing: Vec<String> = symbols
            .iter()
            .filter(|s| !found.contains(s.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            self.add_warning(
                crate::lang::diagnostic::code::IMPORT_WARNING,
                0,
                &format!(
                    "选择性引入「{}」找不到公开符号：{}",
                    owner,
                    missing.join("、")
                ),
            );
        }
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
            self.add_error(crate::lang::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        let abs = resolve_import_path(dic_path, rel, &self.private_rel);
        if let Err(e) = ensure_within_private(&abs, &self.private_rel) {
            self.add_error(crate::lang::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        if let Err(e) = check_import_file_size(&abs) {
            self.add_error(crate::lang::diagnostic::code::RESOURCE_LOAD_FAILED, 0, &e.message);
            return Ok(());
        }
        let data = match read_app_bytes(&abs) {
            Some(d) => d,
            None => {
                self.add_error(
                    crate::lang::diagnostic::code::RESOURCE_LOAD_FAILED,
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
    let mut stack = ImportStack::new(&crate::base::paths::private_root_rel(dic_path));
    let loaded = stack.load_import(dic_path, target, "")?;
    if let Some(e) = stack.errors.first() {
        return Err(EngineError::new(format!("引入失败：{}", e.text)));
    }
    let same_root = lib_root_of(dic_path)
        .map(|root| crate::lang::parser::shared::same_library_root(&root, &loaded.root))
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
pub(super) fn merge_import_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    merge_import_value_opts(pkg, z, f_header_name, false);
}

/// 同目录词库包合并：同名类的方法按文件顺序累加（包内文件共享命名空间）。
pub(super) fn merge_package_value(pkg: &mut BuildValue, z: BuildValue, f_header_name: &str) {
    merge_import_value_opts(pkg, z, f_header_name, true);
}

pub(super) fn merge_import_value_opts(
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
        if let Some(existing) = pkg.class.get(name) {
            if merge_classes {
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
            } else if let Some(incoming) = class.dic_funcs.get("静态函数") {
                // 跨库同名类保留先引入的方法，仅补齐 `静态函数` 里缺失的入口。
                let mut funcs = (*existing.dic_funcs).clone();
                let entry = funcs.entry("静态函数".to_string()).or_default();
                for item in incoming {
                    if !entry.iter().any(|e| e.trigger == item.trigger) {
                        entry.push(item.clone());
                    }
                }
                pkg.class.insert(
                    name.clone(),
                    Arc::new(DicClass {
                        local_value: existing.local_value.clone(),
                        dic_funcs: Arc::new(funcs),
                        fn_map: existing.fn_map.clone(),
                    }),
                );
            }
            for (k, f) in class.fn_map.iter() {
                pkg.my_func.entry(k.clone()).or_insert_with(|| f.clone());
            }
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
    // 装饰器收集的函数指针列表随引入合并：引入方在自己的 `[f]初始化` 之后还原成函数值。
    merge_deco_vars(&mut pkg.deco_vars, &z.deco_vars);
    // `//@注入` 记录随库带入：加载方初始化完成后统一写入目标库函数列表 / 命名空间。
    pkg.injections.extend(z.injections.iter().cloned());
    // 编译期资源随文件 / 目录包合并，启动文件夹与多文件库同样能读取 `//@资源` / `//@一次性资源`。
    for (name, value) in z.resources {
        pkg.resources.entry(name).or_insert(value);
    }
    pkg.once_resources.extend(z.once_resources);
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
    let mut pkg = build_merged_dir_package(&files, "启动词库", "")?;
    pkg.dir = main.to_string_lossy().into_owned();
    Ok(pkg)
}

/// 把词库包目录下的全部成员 .n 合并成单个包（目录即包，无入口文件）。
pub(crate) fn build_package_dir(dir: &Path) -> Result<BuildValue> {
    let dir_text = to_slash(&dir.to_string_lossy());
    let files: Vec<PathBuf> = package_entry_files(&dir_text)
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect();
    if files.is_empty() {
        return Err(EngineError::new(format!(
            "目录缺少词库文件（.n）：{}",
            dir.display()
        )));
    }
    let mut pkg = build_merged_dir_package(&files, "词库", &dir_text)?;
    pkg.dir = dir_text;
    Ok(pkg)
}

/// 按文件名顺序编译并合并一组词库文件（目录包共用实现）。
fn build_merged_dir_package(
    files: &[PathBuf],
    label: &str,
    dir_field: &str,
) -> Result<BuildValue> {
    let mut pkg = BuildValue::new();
    let mut stack = ImportStack::new(&crate::base::paths::private_root_rel(""));
    let mut file_warnings: Vec<BuildWarning> = Vec::new();
    for path in files {
        let content = fs::read(path)
            .map_err(|e| EngineError::new(format!("读取{label}失败 {}：{}", path.display(), e)))?;
        let file_path = path.to_string_lossy().into_owned();
        let lines = crate::base::util::split_lines(&content);
        let mut z = crate::lang::parser::build_dic_with_stack(&file_path, &lines, &mut stack);
        // 目录包直接执行时需要保留各文件的正文触发词（`$引入` 合并仍只带函数，不泄漏触发词）。
        pkg.dic.extend(std::mem::take(&mut z.dic));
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
    pkg.dir = dir_field.to_string();
    // 包合并时 merge_import_value 会跳过原生类快照，最后由整包统一补一次注入类
    // （`new $事件$` / `new $面板$` 等），否则包内文件构造注入类会报「非Class」。
    merge_injected_classes(&mut pkg.class);
    pkg.refresh_has_classes();
    Ok(pkg)
}

/// 将 .n 词库资源编译并序列化（简化 JSON 字节）。
pub(super) fn compile_dic_resource(dic_path: &str, raw: &[u8], stack: &mut ImportStack) -> Option<Value> {
    let mut lines = crate::base::util::split_lines(raw);
    let mut raw2 = raw.to_vec();
    let mut encrypted = false;
    if lines.len() == 1 {
        let key = dic_key();
        if let Ok(plain) = decrypt_dic(&crate::base::util::remove_comments(&lines[0]), &key) {
            lines = crate::base::util::split_lines(plain.as_bytes());
            raw2 = plain.into_bytes();
            encrypted = true;
        }
    }
    if encrypted {
        stack.encrypted = true;
    }
    let split = crate::lang::parser::build_dic_with_stack(dic_path, &lines, stack);
    let _ = dic_hash_bytes(&raw2);
    marshal_build_value(&split)
        .ok()
        .map(|b| Value::Bytes(Arc::new(b)))
}
