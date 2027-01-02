use super::*;

impl Server {
    /// 从工作区索引里找定义；索引懒加载，磁盘缓存见 `lsp_index`。
    pub(super) fn find_entry_in_index(
        &self,
        uri: &str,
        name: &str,
    ) -> Option<(String, usize, String)> {
        let from = PathBuf::from(uri_to_path(uri));
        let lib = crate::toolkit::lsp::index::lib_root_from(from.parent().unwrap_or(&from));
        // 索引里的文件路径经过 canonicalize（Windows 带 `\\?\` 前缀），库根取同源形式。
        let lib = lib.canonicalize().unwrap_or(lib);
        self.ensure_index(&lib);
        self.touch_index_file(&from);
        let cache = self.indexes.borrow();
        let index = cache
            .values()
            .find(|idx| {
                idx.libs
                    .iter()
                    .any(|l| crate::toolkit::lsp::index::same_path(l, &lib))
            })
            .or_else(|| cache.values().next())?;
        let entry = index.lookup(name, &lib)?;
        let text = std::fs::read_to_string(&entry.file).ok()?;
        let line_text = line_at(&text, entry.line).unwrap_or("").to_string();
        Some((file_uri(&entry.file), entry.line, line_text))
    }

    /// 增量校验：只检查当前文件，磁盘内容变了就替换该文件的条目，不做全量扫描。
    pub(super) fn touch_index_file(&self, path: &Path) {
        let mut slot = self.indexes.borrow_mut();
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        for index in slot.values_mut() {
            let found = index
                .files
                .iter()
                .find(|f| crate::toolkit::lsp::index::same_path(&f.path, &key))
                .map(|f| (f.path.clone(), f.mtime, f.size));
            let Some((stored, mtime, size)) = found else {
                continue;
            };
            if crate::toolkit::lsp::index::file_matches(&stored, mtime, size) {
                return;
            }
            if crate::toolkit::lsp::index::refresh_file(index, &key, None) {
                crate::toolkit::lsp::index::save(index);
            }
            return;
        }
    }

    /// 当前库归属的工作区根：优先包含它且路径最深的根，其次任一 Nebula 项目根。
    pub(super) fn root_for_lib(&self, lib: &Path) -> Option<PathBuf> {
        let mut best: Option<PathBuf> = None;
        for root in &self.roots {
            if crate::runtime::dict::imports::is_within(root, lib)
                && best
                    .as_ref()
                    .is_none_or(|cur| root.as_os_str().len() > cur.as_os_str().len())
            {
                best = Some(root.clone());
            }
        }
        best.or_else(|| {
            self.roots
                .iter()
                .find(|r| crate::toolkit::lsp::index::is_nebula_project(r))
                .cloned()
        })
        .or_else(|| self.roots.first().cloned())
    }

    /// 确保索引覆盖当前库：内存已有直接复用，内存没有才读缓存，
    /// 缓存不存在（或版本 / 库不符）时才从启动词库全量构建。
    /// 非 Nebula 项目不建索引，直接返回（跳转退回目录扫描）。
    pub(super) fn ensure_index(&self, lib: &Path) {
        let Some(root) = self.root_for_lib(lib) else {
            return;
        };
        if !crate::toolkit::lsp::index::is_nebula_project(&root) {
            return;
        }
        {
            let slot = self.indexes.borrow();
            if slot.values().any(|index| {
                crate::toolkit::lsp::index::same_path(&index.root, &root)
                    && index
                        .libs
                        .iter()
                        .any(|l| crate::toolkit::lsp::index::same_path(l, lib))
            }) {
                return;
            }
        }
        let from_cache = crate::toolkit::lsp::index::load(&root, lib);
        let index = match from_cache {
            Some(index) => index,
            None => {
                let index = crate::toolkit::lsp::index::build(&root, lib);
                crate::toolkit::lsp::index::save(&index);
                index
            }
        };
        self.indexes.borrow_mut().insert(index.root.clone(), index);
    }

    pub(super) fn doc_position(&self, params: &Value) -> Option<(&Document, usize, usize)> {
        let uri = params
            .get("textDocument")
            .and_then(|v| v.get("uri"))
            .and_then(Value::as_str)?;
        let doc = self.docs.get(uri)?;
        let position = params.get("position")?;
        let line_no = position.get("line")?.as_u64()? as usize;
        let character = position.get("character")?.as_u64()? as usize;
        let line = line_at(&doc.text, line_no)?;
        let char_idx = utf16_to_char(line, character);
        Some((doc, line_no, char_idx))
    }

    pub(super) fn find_entry(&self, doc: &Document, name: &str) -> Option<usize> {
        entry_line(&doc.text, name)
    }

    /// 在当前库（含子包）与被 `$引入` 的库里找词条定义。
    pub(super) fn find_entry_in_imports(
        &self,
        uri: &str,
        text: &str,
        name: &str,
    ) -> Option<(String, usize, String)> {
        let from = PathBuf::from(uri_to_path(uri));
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for dir in self.search_dirs(&from, text) {
            let mut files = BTreeSet::new();
            crate::toolkit::lsp::index::collect_dic_files(&dir, &mut files, 0);
            for file in files {
                if same_file(&file, &from) {
                    continue;
                }
                let key = file.canonicalize().unwrap_or_else(|_| file.clone());
                if !seen.insert(key) {
                    continue;
                }
                let Ok(target) = std::fs::read_to_string(&file) else {
                    continue;
                };
                if let Some(line_no) = entry_line(&target, name) {
                    let target_line = line_at(&target, line_no).unwrap_or("").to_string();
                    return Some((file_uri(&file), line_no, target_line));
                }
            }
        }
        None
    }

    /// 跳转候选目录：当前文件目录、所属库根、库根的父目录，以及文档里 `$引入` 的目标。
    pub(super) fn search_dirs(&self, from: &Path, text: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Some(dir) = from.parent() else {
            return out;
        };
        push_unique_dir(&mut out, dir.to_path_buf());

        // 库根：从文件目录向上找最近的 nebula.ini。
        let mut lib = dir.to_path_buf();
        let mut cur = Some(dir);
        let mut depth = 0;
        while let Some(d) = cur {
            if d.join("nebula.ini").is_file() {
                lib = d.to_path_buf();
                break;
            }
            if self.is_root_boundary(d) {
                break;
            }
            cur = d.parent();
            depth += 1;
            if depth > 16 {
                break;
            }
        }
        push_unique_dir(&mut out, lib.clone());

        let mut pkg_bases = Vec::new();
        // 从文件目录向上找最近的 `pkg/`：`start/main.n` 之类的非库文件也能按库名解析引入。
        let mut cur = Some(dir);
        let mut depth = 0;
        while let Some(d) = cur {
            let pkg = d.join("pkg");
            if pkg.is_dir() {
                pkg_bases.push(pkg);
                break;
            }
            if self.is_root_boundary(d) {
                break;
            }
            cur = d.parent();
            depth += 1;
            if depth > 16 {
                break;
            }
        }
        for root in &self.roots {
            push_unique_dir(&mut pkg_bases, root.join("pkg"));
        }
        for raw in text.lines() {
            let Some((_alias, target)) = crate::lang::syntax::parse_import_line(raw.trim()) else {
                continue;
            };
            if let Some(rest) = target.trim().strip_prefix("@/") {
                let rest = rest.trim_start_matches(['/', '\\']);
                if rest.is_empty() {
                    continue;
                }
                let dir_buf = dir.to_path_buf();
                for base in [&lib, &dir_buf] {
                    let path = base.join(rest);
                    if crate::runtime::dict::imports::is_package_dir(&path.to_string_lossy()) {
                        push_unique_dir(&mut out, path);
                        break;
                    }
                    if base.join(format!("{rest}.n")).is_file() {
                        push_unique_dir(&mut out, base.clone());
                        break;
                    }
                }
            } else if let Some(found) = resolve_import_dir(&target, &pkg_bases)
                .or_else(|| crate::toolkit::lsp::index::resolve_extra_library_target(&target))
            {
                push_unique_dir(&mut out, found);
            }
        }
        out
    }

    /// 路径是否正好等于某个工作区根。
    pub(super) fn is_root_boundary(&self, dir: &Path) -> bool {
        self.roots.iter().any(|r| same_file(r, dir))
    }

    /// 工作区索引里的词条说明（跨文件 / 跨库）。
    pub(super) fn index_entry_doc(&self, uri: &str, name: &str) -> Option<String> {
        let (target_uri, line, _) = self.find_entry_in_index(uri, name)?;
        entry_doc_at(&target_uri, line)
    }

    /// 按 `$引入` 扫描到的词条说明（索引不可用时兜底）。
    pub(super) fn import_entry_doc(&self, uri: &str, text: &str, name: &str) -> Option<String> {
        let (target_uri, line, _) = self.find_entry_in_imports(uri, text, name)?;
        entry_doc_at(&target_uri, line)
    }

    pub(super) fn symbol_doc(&self, doc: &Document, vars: &VarTypes, name: &str) -> Option<String> {
        let lines: Vec<&str> = doc.text.lines().collect();
        for (line_idx, line) in lines.iter().enumerate() {
            let Some(head) = crate::lang::syntax::parse_entry_head(line) else {
                continue;
            };
            if entry_display(&head) == name
                || crate::lang::syntax::entry_names(&head).contains(&name)
            {
                let sig = if head.param.is_empty() {
                    format!("[{}]{}", head.category, head.name)
                } else {
                    format!("[{}]{} {}", head.category, head.name, head.param)
                };
                let mut text = format!("**{sig}**\n\n定义于第 {} 行。", line_idx + 1);
                // 词条头上方的用途注释显示在签名下方。
                if let Some(comment) = doc_comment_above(&lines, line_idx) {
                    text.push_str("\n\n");
                    text.push_str(&comment);
                }
                return Some(text);
            }
        }
        if crate::builtins::list_funcs()
            .into_iter()
            .any(|(n, _)| n == name)
        {
            let meta = crate::builtins::find_meta(name);
            let mut header = match meta.as_ref().and_then(|m| m.signature) {
                Some(signature) if !signature.is_empty() => format!("[函数]{name} {signature}"),
                _ => format!("[函数]{name}"),
            };
            if let Some(ret) = meta.as_ref().and_then(|m| m.ret) {
                header.push_str(&format!(" => {ret}"));
            }
            let mut text = format!("**{header}**");
            if let Some(meta) = &meta {
                let info = builtin_hover_meta(meta);
                if !info.is_empty() {
                    text.push_str("\n\n");
                    text.push_str(&info);
                }
            }
            if let Some(hint) = builtin_doc_hint(name) {
                text.push_str("\n\n");
                text.push_str(&hint);
            }
            return Some(text);
        }
        if let Some((receiver, method)) = name.split_once('.') {
            let receiver_type = vars.types.get(receiver).map(String::as_str);
            if let Some(text) = method_doc_hover(receiver_type, method) {
                return Some(text);
            }
        }
        keyword_help(name).map(|help| format!("**{name}**\n\n{help}"))
    }
}

/// 补全条目详情：分组 · 参数规则 · 稳定性（废弃项附替代名，别名附主名称）。
pub(super) fn builtin_completion_detail(meta: &crate::builtins::BuiltinMeta, rule: &str) -> String {
    let mut out = format!(
        "{} · 参数 {} · {}",
        meta.category.label(),
        rule,
        meta.stability.label()
    );
    if let crate::builtins::Stability::Deprecated {
        replacement: Some(replacement),
        ..
    } = &meta.stability
    {
        out.push_str(&format!("（替代：{replacement}）"));
    }
    if let Some(canonical) = meta.alias_of {
        out.push_str(&format!("（别名→{canonical}）"));
    }
    out
}

/// 悬停说明：只展示需要提醒的元信息（实验 / 内部、废弃、平台限制、能力需求与别名）。
pub(super) fn builtin_hover_meta(meta: &crate::builtins::BuiltinMeta) -> String {
    let mut lines = Vec::new();
    match &meta.stability {
        crate::builtins::Stability::Stable => {}
        crate::builtins::Stability::Experimental => lines.push("稳定性：实验".to_string()),
        crate::builtins::Stability::Internal => lines.push("稳定性：内部".to_string()),
        crate::builtins::Stability::Deprecated { since, replacement } => {
            let mut line = format!("已废弃（自 {since}）");
            if let Some(replacement) = replacement {
                line.push_str(&format!("，替代：{replacement}"));
            }
            lines.push(line);
        }
    }
    let availability: Vec<String> = meta
        .availability
        .iter()
        .filter(|a| !matches!(a, crate::builtins::Availability::All))
        .map(|a| a.label())
        .collect();
    if !availability.is_empty() {
        lines.push(format!("可用性：{}", availability.join(" / ")));
    }
    if !meta.caps.is_empty() {
        let caps: Vec<String> = meta
            .caps
            .iter()
            .map(|use_| {
                let args = if use_.arg_indexes.is_empty() {
                    "任意".to_string()
                } else {
                    use_.arg_indexes
                        .iter()
                        .map(|i| i.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let suffix = if use_.net_resource {
                    "（按网络地址）"
                } else {
                    ""
                };
                format!("{} 参数 {}{}", use_.cap, args, suffix)
            })
            .collect();
        lines.push(format!("能力需求：{}", caps.join("；")));
    }
    if let Some(canonical) = meta.alias_of {
        lines.push(format!("别名：主名称 {canonical}"));
    }
    lines.join("\n\n")
}

/// 补全是否应跳过该内置函数（Internal 不进补全）。
pub(super) fn builtin_hidden_from_completion(meta: &crate::builtins::BuiltinMeta) -> bool {
    matches!(&meta.stability, crate::builtins::Stability::Internal)
}
