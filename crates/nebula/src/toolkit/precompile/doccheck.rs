//! 内置函数文档漂移检查（T9）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::builtins::{self as funcs, FuncInfo};

/// 未传路径时默认检查的文档目录。
pub const DEFAULT_DOCS_DIR: &str = "pkg/管理面板/文档/函数";

/// 文档中的一条 `$函数...$` 记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocRef {
    /// 文档文件路径（按命令行传入的路径原样展示）。
    pub file: PathBuf,
    /// 行号，从 1 开始。
    pub line: usize,
    /// 最近的上级 Markdown 标题；没有标题时用文件名。
    pub title: String,
}

/// 「注册了但文档没有」的分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingKind {
    /// 真实缺失：需要补文档，计入漂移。
    Missing,
    /// 中英文别名：文档只写主名称，不计入漂移。
    Alias,
    /// 引擎内部 / 历史遗留函数：明确列入基线，不计入漂移。
    Internal,
}

impl MissingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MissingKind::Missing => "missing",
            MissingKind::Alias => "alias",
            MissingKind::Internal => "internal",
        }
    }
}

/// 一个注册了但未在文档中出现的函数。
#[derive(Clone, Debug)]
pub struct MissingFunc {
    pub name: String,
    pub l: usize,
    pub unlimited: bool,
    pub kind: MissingKind,
    /// 别名对应的主名称（仅 `kind == Alias` 时有值）。
    pub alias_of: Option<&'static str>,
}

/// 「文档写了但注册表没有」的分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraKind {
    /// 真实多余：补注册或删文档，计入漂移。
    Extra,
    /// 由引擎自带词库库（`assets/lib/*.n`）实现的公开函数。
    Lib,
    /// 运行时注入 / 编译期指令（如 `引入`、WS 会话里的 `断开连接`）。
    Engine,
    /// 移动端 / 宿主平台专属函数（桌面构建的注册表里没有）。
    Platform,
    /// 文档占位符或语法示例，不是函数名。
    Placeholder,
}

impl ExtraKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ExtraKind::Extra => "extra",
            ExtraKind::Lib => "lib",
            ExtraKind::Engine => "engine",
            ExtraKind::Platform => "platform",
            ExtraKind::Placeholder => "placeholder",
        }
    }
}

/// 一个在文档中出现、但不在注册表中的名称。
#[derive(Clone, Debug)]
pub struct ExtraFunc {
    pub name: String,
    pub kind: ExtraKind,
    pub docs: Vec<DocRef>,
}

/// 文档内链接的问题类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkIssueKind {
    /// 链接目标里带空格：CommonMark 不认裸目标，`$MD转HTML$` 会把它渲染成纯文本。
    Space,
    /// 同文件锚点找不到对应标题，点了不跳转。
    Anchor,
}

impl LinkIssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkIssueKind::Space => "space",
            LinkIssueKind::Anchor => "anchor",
        }
    }

    /// 报告里跟在位置后面的解释。
    pub fn reason(self) -> &'static str {
        match self {
            LinkIssueKind::Space => "目标含空格，会被渲染成纯文本（空格改 %20）",
            LinkIssueKind::Anchor => "锚点找不到同文件标题",
        }
    }
}

/// 一条文档链接问题。函数表里的 `[查看](#小节)` 就靠它守住。
#[derive(Clone, Debug)]
pub struct LinkIssue {
    pub file: PathBuf,
    pub line: usize,
    /// 链接目标原文（不含 `](` 与 `)`）。
    pub target: String,
    pub kind: LinkIssueKind,
}

/// 一次文档检查的完整结果。
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// 实际扫描的 Markdown 文件（已排序、去重）。
    pub files: Vec<PathBuf>,
    /// 注册表中的函数名数量（同名只算一个）。
    pub function_count: usize,
    /// 文档记录：函数名 -> 出现位置（按文件、行号排序）。
    pub index: BTreeMap<String, Vec<DocRef>>,
    /// 真实缺失（计入漂移）。
    pub missing: Vec<MissingFunc>,
    /// 未文档化的别名（白名单，不计入漂移）。
    pub aliases: Vec<MissingFunc>,
    /// 未文档化的内部 / 历史函数（基线，不计入漂移）。
    pub internal: Vec<MissingFunc>,
    /// 真实多余（计入漂移）。
    pub extra: Vec<ExtraFunc>,
    /// 白名单里的文档多余项（库函数 / 运行时 / 平台 / 占位）。
    pub allowlisted: Vec<ExtraFunc>,
    /// 文档内链接问题（目标含空格、锚点找不到标题），计入漂移。
    pub links: Vec<LinkIssue>,
}

impl Report {
    /// 文档中出现的不同函数名数量。
    pub fn documented_count(&self) -> usize {
        self.index.len()
    }

    /// 是否存在需要处理的漂移。
    pub fn has_drift(&self) -> bool {
        !self.missing.is_empty() || !self.extra.is_empty() || !self.links.is_empty()
    }

    /// 文本报告。
    pub fn text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "文档：{} 个文件，注册函数 {} 个，文档记录 {} 条\n",
            self.files.len(),
            self.function_count,
            self.documented_count()
        ));

        if self.has_drift() {
            if !self.missing.is_empty() {
                out.push_str(&format!("\n未文档化（{}）：\n", self.missing.len()));
                for m in &self.missing {
                    out.push_str(&format!("  {}{}\n", m.name, rule_text(m.l, m.unlimited)));
                }
            }
            if !self.extra.is_empty() {
                out.push_str(&format!("\n文档多余（{}）：\n", self.extra.len()));
                for e in &self.extra {
                    out.push_str(&format!("  {}{}\n", e.name, refs_text(&e.docs)));
                }
            }
            if !self.links.is_empty() {
                out.push_str(&format!("\n文档链接（{}）：\n", self.links.len()));
                for l in &self.links {
                    out.push_str(&format!(
                        "  {}:{} {}  ← {}\n",
                        l.file.display(),
                        l.line,
                        l.target,
                        l.kind.reason()
                    ));
                }
            }
            out.push_str("\n结果：发现漂移\n");
        } else {
            out.push_str("结果：通过\n");
        }

        let alias_names = &self.aliases;
        let internal_count = self.internal.len();
        let allow = &self.allowlisted;
        let lib = allow.iter().filter(|e| e.kind == ExtraKind::Lib).count();
        let engine = allow.iter().filter(|e| e.kind == ExtraKind::Engine).count();
        let platform = allow
            .iter()
            .filter(|e| e.kind == ExtraKind::Platform)
            .count();
        let placeholder = allow
            .iter()
            .filter(|e| e.kind == ExtraKind::Placeholder)
            .count();
        out.push_str(&format!(
            "\n白名单（不计入漂移）：别名 {}、内部/历史 {}、库函数 {}、运行时 {}、平台 {}、占位 {}\n",
            alias_names.len(),
            internal_count,
            lib,
            engine,
            platform,
            placeholder,
        ));
        out
    }

    /// `--index` 文本输出：每行「函数名<TAB>文件:行<TAB>标题」。
    pub fn index_text(&self) -> String {
        let mut out = String::new();
        for (name, refs) in &self.index {
            for r in refs {
                out.push_str(&format!(
                    "{}\t{}:{}\t{}\n",
                    name,
                    r.file.display(),
                    r.line,
                    r.title
                ));
            }
        }
        out
    }

    /// `--check --json` 的 JSON 报告。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "ok": !self.has_drift(),
            "files": self.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>(),
            "functions": self.function_count,
            "documented": self.documented_count(),
            "missing": self.missing.iter().map(missing_json).collect::<Vec<_>>(),
            "aliases": self.aliases.iter().map(missing_json).collect::<Vec<_>>(),
            "internal": self.internal.iter().map(missing_json).collect::<Vec<_>>(),
            "extra": self.extra.iter().map(extra_json).collect::<Vec<_>>(),
            "allowlisted": self.allowlisted.iter().map(extra_json).collect::<Vec<_>>(),
            "links": self.links.iter().map(|l| serde_json::json!({
                "file": l.file.display().to_string(),
                "line": l.line,
                "target": l.target,
                "kind": l.kind.as_str(),
            })).collect::<Vec<_>>(),
        })
    }

    /// `--index --json` 的 JSON 输出。
    pub fn index_json(&self) -> serde_json::Value {
        serde_json::json!({
            "files": self.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>(),
            "index": self
                .index
                .iter()
                .map(|(name, refs)| serde_json::json!({
                    "name": name,
                    "docs": refs.iter().map(doc_json).collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
        })
    }
}

fn rule_text(l: usize, unlimited: bool) -> String {
    if unlimited {
        format!("（参数 {l}..）")
    } else {
        format!("（参数 {l}）")
    }
}

fn refs_text(refs: &[DocRef]) -> String {
    match refs.first() {
        Some(r) => format!("  {}:{}", r.file.display(), r.line),
        None => String::new(),
    }
}

fn doc_json(r: &DocRef) -> serde_json::Value {
    serde_json::json!({
        "file": r.file.display().to_string(),
        "line": r.line,
        "title": r.title,
    })
}

fn missing_json(m: &MissingFunc) -> serde_json::Value {
    serde_json::json!({
        "name": m.name,
        "l": m.l,
        "unlimited": m.unlimited,
        "kind": m.kind.as_str(),
        "alias_of": m.alias_of,
    })
}

fn extra_json(e: &ExtraFunc) -> serde_json::Value {
    serde_json::json!({
        "name": e.name,
        "kind": e.kind.as_str(),
        "docs": e.docs.iter().map(doc_json).collect::<Vec<_>>(),
    })
}

/// 扫描文档并与注册表对比。
///
/// `paths` 为空时检查 `pkg/管理面板/文档/函数`。目录会递归扫描子目录里的 `.md`；
/// 传入文件则按文本解析。读取失败、路径不存在、没有可检查的 `.md` 都会返回
/// 错误字符串，由 CLI 转成退出码 2。
pub fn scan(paths: &[PathBuf]) -> Result<Report, String> {
    // 保证注册表已经填充（幂等）；这样库调用方与 CLI 行为一致。
    crate::init();

    let files = collect_doc_files(paths)?;
    let mut index: BTreeMap<String, Vec<DocRef>> = BTreeMap::new();
    let mut links: Vec<LinkIssue> = Vec::new();
    for file in &files {
        parse_file(file, &mut index, &mut links)?;
    }

    let lib_funcs = bundled_lib_functions();
    let mut registry: BTreeMap<String, FuncInfo> = BTreeMap::new();
    for info in funcs::entries() {
        registry.entry(info.name.clone()).or_insert(info);
    }

    let mut missing = Vec::new();
    let mut aliases = Vec::new();
    let mut internal = Vec::new();
    for (name, info) in &registry {
        if index.contains_key(name) {
            continue;
        }
        let alias_of = ALIASES
            .iter()
            .find(|(alias, _)| alias == name)
            .map(|(_, canonical)| *canonical);
        let kind = if alias_of.is_some() {
            MissingKind::Alias
        } else if INTERNAL.contains(&name.as_str()) {
            MissingKind::Internal
        } else {
            MissingKind::Missing
        };
        let item = MissingFunc {
            name: name.clone(),
            l: info.l,
            unlimited: info.unlimited,
            kind,
            alias_of,
        };
        match kind {
            MissingKind::Missing => missing.push(item),
            MissingKind::Alias => aliases.push(item),
            MissingKind::Internal => internal.push(item),
        }
    }

    let mut extra = Vec::new();
    let mut allowlisted = Vec::new();
    for (name, docs) in &index {
        if registry.contains_key(name) {
            continue;
        }
        let item = ExtraFunc {
            name: name.clone(),
            kind: classify_extra(name, &lib_funcs),
            docs: docs.clone(),
        };
        if item.kind == ExtraKind::Extra {
            extra.push(item);
        } else {
            allowlisted.push(item);
        }
    }

    Ok(Report {
        files,
        function_count: registry.len(),
        index,
        missing,
        aliases,
        internal,
        extra,
        allowlisted,
        links,
    })
}

fn classify_extra(name: &str, lib_funcs: &BTreeSet<String>) -> ExtraKind {
    if lib_funcs.contains(name) {
        ExtraKind::Lib
    } else if ENGINE.contains(&name) {
        ExtraKind::Engine
    } else if PLATFORM.contains(&name) {
        ExtraKind::Platform
    } else if PLACEHOLDER.contains(&name) {
        ExtraKind::Placeholder
    } else {
        ExtraKind::Extra
    }
}

/// 收集要扫描的 Markdown 文件。
fn collect_doc_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let default_path = PathBuf::from(DEFAULT_DOCS_DIR);
    let inputs: &[PathBuf] = if paths.is_empty() {
        std::slice::from_ref(&default_path)
    } else {
        paths
    };

    let mut files = Vec::new();
    for path in inputs {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}：{e}", path.display()))?;
        if meta.is_file() {
            files.push(path.clone());
            continue;
        }
        if !meta.is_dir() {
            return Err(format!("{}：不是普通文件或目录", path.display()));
        }
        let mut stack = vec![path.clone()];
        while let Some(dir) = stack.pop() {
            let rd = std::fs::read_dir(&dir).map_err(|e| format!("{}：{e}", dir.display()))?;
            for entry in rd {
                let entry = entry.map_err(|e| format!("{}：{e}", dir.display()))?;
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() && is_markdown(&p) {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(format!(
            "没有找到可检查的 .md 文档：{}",
            inputs
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(files)
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("md"))
        .unwrap_or(false)
}

/// 解析一个 Markdown 文件，收集 `$...$` 中的函数名，并检查站内链接。
fn parse_file(
    path: &Path,
    index: &mut BTreeMap<String, Vec<DocRef>>,
    links: &mut Vec<LinkIssue>,
) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("{}：读取失败：{e}", path.display()))?;
    let lines: Vec<&str> = text.lines().collect();
    check_links(path, &lines, links);
    let mut title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let mut in_fence = false;
    let mut fence_tag = String::new();

    for (i, raw) in lines.iter().enumerate() {
        let line_no = i + 1;
        let trimmed = raw.trim_start();

        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_fence {
                in_fence = false;
                fence_tag.clear();
            } else {
                in_fence = true;
                fence_tag = rest.trim().to_ascii_lowercase();
            }
            continue;
        }

        // 普通代码块（带语言标签且不是 Nebula 代码）整体跳过；无标签与 `n` / `wn`
        // 代码块按签名列表解析，见文档「解析规则」。
        if in_fence && !(fence_tag.is_empty() || is_nebula_fence(&fence_tag)) {
            continue;
        }

        if !in_fence {
            if let Some(heading) = heading_text(trimmed) {
                title = heading;
                continue;
            }
        }

        if trimmed.starts_with('|') {
            if is_table_separator(trimmed) {
                continue;
            }
            if let Some(next) = lines.get(i + 1) {
                if is_table_separator(next) {
                    // Markdown 表头：`| 函数 | 别名 |`，其中的词不是函数调用。
                    continue;
                }
            }
        }

        let line = strip_line_comment(raw);
        for name in dollar_names(line) {
            let refs = index.entry(name).or_default();
            if refs.iter().any(|r| r.file == path && r.line == line_no) {
                continue;
            }
            refs.push(DocRef {
                file: path.to_path_buf(),
                line: line_no,
                title: title.clone(),
            });
        }
    }
    Ok(())
}

/// 检查站内链接：函数表里的 `[查看](#小节)` 写错时 `$MD转HTML$` 会把它渲染成纯文本，
/// 点不动也不报错，只能靠这里查出来。
///
/// 两类问题，口径对齐面板查看器（`DocViewer.vue` 的 `scrollToAnchor`）：
/// 目标带空格（CommonMark 裸目标不接受空格，得写成 `%20`）、同文件锚点找不到标题
/// （按「去空白 + 小写」比对）。跨文档链接不查：`扩展库/<库>/…` 是面板的虚拟路径。
fn check_links(path: &Path, lines: &[&str], out: &mut Vec<LinkIssue>) {
    let mut headings: BTreeSet<String> = BTreeSet::new();
    let mut anchors: Vec<(usize, String)> = Vec::new();
    let mut in_fence = false;
    for (i, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(heading) = heading_text(trimmed) {
            headings.insert(normalize_anchor(&heading));
        }
        for dest in inline_link_dests(raw) {
            let (target, tail) = split_link_dest(&dest);
            if !tail.is_empty() && !is_link_title(&tail) {
                out.push(LinkIssue {
                    file: path.to_path_buf(),
                    line: i + 1,
                    target: dest.trim().to_string(),
                    kind: LinkIssueKind::Space,
                });
                continue;
            }
            if let Some(hash) = target.strip_prefix('#') {
                if !hash.is_empty() {
                    anchors.push((i + 1, percent_decode(hash)));
                }
            }
        }
    }
    for (line, anchor) in anchors {
        if !headings.contains(&normalize_anchor(&anchor)) {
            out.push(LinkIssue {
                file: path.to_path_buf(),
                line,
                target: format!("#{anchor}"),
                kind: LinkIssueKind::Anchor,
            });
        }
    }
}

/// 一行里的全部链接目标；行内代码（`` `[查看](#a b)` `` 这类示例）不算。
fn inline_link_dests(line: &str) -> Vec<String> {
    let mut masked = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
            masked.push(' ');
        } else if in_code {
            masked.push(' ');
        } else {
            masked.push(ch);
        }
    }
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = masked[from..].find("](") {
        let start = from + rel + 2;
        let Some(len) = masked[start..].find(')') else {
            break;
        };
        out.push(masked[start..start + len].trim().to_string());
        from = start + len + 1;
    }
    out
}

/// 拆出链接目标与后面的可选标题：`#a%20b "标题"` → (`#a%20b`, `"标题"`)。
/// `<#a b>` 这种尖括号写法本身合法，按整体目标返回。
fn split_link_dest(dest: &str) -> (String, String) {
    let dest = dest.trim();
    if let Some(rest) = dest.strip_prefix('<') {
        if let Some(end) = rest.find('>') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    match dest.find(char::is_whitespace) {
        Some(pos) => (dest[..pos].to_string(), dest[pos..].trim().to_string()),
        None => (dest.to_string(), String::new()),
    }
}

/// 链接标题（`"…"` / `'…'` / `(…)`）是合法写法，不算目标里的空格。
fn is_link_title(tail: &str) -> bool {
    let t = tail.trim();
    t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"'))
            || (t.starts_with('\'') && t.ends_with('\''))
            || (t.starts_with('(') && t.ends_with(')')))
}

/// 锚点比对口径：去空白、去反引号与强调符号、转小写（与查看器的 `textContent` 对齐）。
fn normalize_anchor(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '`' | '*' | '_'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 解 `%20` 这类转义；不是合法转义就原样保留。
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Nebula 代码块语言标签：词库 `n` 与网页词库 `wn`。
fn is_nebula_fence(tag: &str) -> bool {
    tag == "n" || tag == "wn"
}

fn heading_text(line: &str) -> Option<String> {
    let level = line.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    if !line
        .chars()
        .nth(level)
        .map(|c| c == ' ' || c == '\t')
        .unwrap_or(false)
    {
        return None;
    }
    let rest = line[level..].trim();
    if rest.is_empty() {
        return None;
    }
    Some(rest.trim_end_matches('#').trim().to_string())
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.starts_with('|') || !t.contains('-') {
        return false;
    }
    t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// 去掉行尾 `//` 注释；URL 里的 `//`（前一个字符是 `:`）保留。
fn strip_line_comment(line: &str) -> &str {
    let mut start = 0;
    while let Some(rel) = line[start..].find("//") {
        let pos = start + rel;
        if line[..pos].chars().last() != Some(':') {
            return &line[..pos];
        }
        start = pos + 2;
    }
    line
}

/// 扫描一行里所有成对的 `$...$`，返回合法的函数名（去重、保持出现顺序）。
fn dollar_names(line: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 != '$' {
            i += 1;
            continue;
        }
        // 转义写法 `\$` 不当作调用起点。
        if i > 0 && chars[i - 1].1 == '\\' {
            i += 1;
            continue;
        }
        let Some(j) = (i + 1..chars.len()).find(|&j| chars[j].1 == '$') else {
            break;
        };
        let open = chars[i].0;
        let start = chars[i].0 + 1;
        let end = chars[j].0;
        let token = line[start..end].trim();
        i = j + 1;
        // `广播 $名称 参数...$` 的 `$...$` 是广播调用，首个 token 是广播名而不是函数。
        if let Some(prefix) = line[..open].trim_end().strip_suffix("广播") {
            let keep = prefix
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if !keep {
                continue;
            }
        }
        // `@$名称 参数…$` 的 `$...$` 是装饰器标记，不是函数调用。
        if line[..open].trim_end().ends_with('@') {
            continue;
        }
        // `变量:new $类名 参数...$` 的 `$...$` 是构造段，不是函数调用。
        if crate::lang::syntax::is_new_ctor_open(line, open) {
            continue;
        }
        if token.is_empty() {
            continue;
        }
        let name = token.split_whitespace().next().unwrap_or_default();
        if !valid_func_name(name) {
            continue;
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    out
}

fn valid_func_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 96 {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// 引擎自带词库库（`crates/nebula/assets/lib/*.n`）里的 `[公开函数]名称`。
fn bundled_lib_functions() -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for file in crate::LIB_ASSETS.files() {
        let Some(text) = file.contents_utf8() else {
            continue;
        };
        for line in text.lines() {
            let trimmed = line.trim();
            let Some(rest) = trimmed.strip_prefix("[公开函数]") else {
                continue;
            };
            let name = rest
                .split(|c: char| c.is_whitespace() || c == '(' || c == '（')
                .next()
                .unwrap_or(rest)
                .trim();
            if !name.is_empty() {
                set.insert(name.to_string());
            }
        }
    }
    set
}

// ---------------------------------------------------------------------------
// 白名单
// ---------------------------------------------------------------------------

/// 中英文别名：注册了、文档只写主名称。
///
/// `(别名, 主名称)`。主名称本身仍然要出现在文档里，否则会以主名称报「未文档化」。
const ALIASES: &[(&str, &str)] = &[
    ("SinDeg", "正弦度"),
    ("CosDeg", "余弦度"),
    ("TanDeg", "正切度"),
    ("SinGon", "正弦百分度"),
    ("CosGon", "余弦百分度"),
    ("TanGon", "正切百分度"),
    ("SinMil", "正弦密位"),
    ("CosMil", "余弦密位"),
    ("TanMil", "正切密位"),
    ("abs", "绝对值"),
    ("acos", "反余弦"),
    ("asin", "反正弦"),
    ("atan", "反正切"),
    ("atan2", "反正切2"),
    ("cbrt", "立方根"),
    ("ceil", "向上取整"),
    ("cos", "余弦"),
    ("count", "计数"),
    ("deg2rad", "角度转弧度"),
    ("exp", "指数"),
    ("expdist", "指数分布"),
    ("floor", "向下取整"),
    ("gon2rad", "百分度转弧度"),
    ("ln", "自然对数"),
    ("log", "自然对数"),
    ("log10", "常用对数"),
    ("log2", "二进制对数"),
    ("mean", "平均值"),
    ("median", "中位数"),
    ("mil2rad", "密位转弧度"),
    ("normal", "正态分布"),
    ("pow", "幂运算"),
    ("rad2deg", "弧度转角度"),
    ("rad2gon", "弧度转百分度"),
    ("rad2mil", "弧度转密位"),
    ("randfloat", "随机小数"),
    ("seed", "随机种子"),
    ("sin", "正弦"),
    ("sqrt", "平方根"),
    ("stddev", "标准差"),
    ("sum", "求和"),
    ("tan", "正切"),
    ("variance", "方差"),
    ("IRR", "内部收益率"),
    ("NPV", "净现值"),
    ("HTML文本", "HTML解析"),
    ("json解析", "JSON解析"),
    ("随机种子", "设置随机种子"),
];

/// 未文档化的内部 / 历史函数基线。
///
/// 这些名字已注册但 `pkg/管理面板/文档/函数` 里没有按 `$函数...$` 形式记录。**只减不增**：
/// 新增内置函数必须补文档；如果只是引擎内部辅助，不要注册成用户可见函数。
const INTERNAL: &[&str] = &[
    "STOP",
    "判断",
    "匹配数字",
    "匹配整数",
    "回调",
    "执行PHP网页词库",
    "执行PHP网页词库文件",
    "执行网页词库",
    "执行网页词库文件",
    "抛出",
    "报错",
    "断言",
    "机器人状态",
    "机器人移除",
    "注册机器人",
    "程序目录",
    "全局变量",
    "继续执行",
    "跳行",
    "重启",
    "重定向触发词",
];

/// 运行时注入 / 编译期指令：文档会写，桌面注册表里没有。
const ENGINE: &[&str] = &[
    "函数列表",
    "创建JSON",
    "引入",
    "断开连接",
    "获取上传字节",
    "获取上传文件",
    "设置日志输出",
];

/// 移动端 / 宿主平台专属函数：桌面构建不注册。
const PLATFORM: &[&str] = &[
    "Shizuku执行",
    "Shizuku检查",
    "发送通知",
    "执行DEX",
    "设备信息",
    "设备电量",
];

/// 文档占位符 / 语法示例，不是真正的函数名。
const PLACEHOLDER: &[&str] = &["argon2id", "函数", "函数名", "别名", "加"];

#[cfg(test)]
mod tests {
    use super::*;

    fn issues(lines: &[&str]) -> Vec<LinkIssue> {
        let mut out = Vec::new();
        check_links(Path::new("t.md"), lines, &mut out);
        out
    }

    #[test]
    fn link_dest_with_space_is_flagged() {
        let out = issues(&[
            "# 数组计算",
            "## 形状 / 信息 / 变形",
            "| `$数组形状$` | 数组 | [查看](#形状 / 信息 / 变形) |",
        ]);
        assert_eq!(out.len(), 1, "got {out:?}");
        assert_eq!(out[0].kind, LinkIssueKind::Space);
        assert_eq!(out[0].line, 3);
    }

    #[test]
    fn encoded_link_dest_points_at_heading() {
        let out = issues(&[
            "## 形状 / 信息 / 变形",
            "## `$打印$` 的库名前缀",
            "| [查看](#形状%20/%20信息%20/%20变形) | [查看](#$打印$%20的库名前缀) |",
        ]);
        assert!(out.is_empty(), "got {out:?}");
    }

    #[test]
    fn dead_anchor_is_flagged() {
        let out = issues(&["# 计算", "## 运算符号", "[查看](#$计算$)"]);
        assert_eq!(out.len(), 1, "got {out:?}");
        assert_eq!(out[0].kind, LinkIssueKind::Anchor);
        assert_eq!(out[0].target, "#$计算$");
    }

    #[test]
    fn link_title_and_inline_code_are_ignored() {
        assert!(issues(&["## 用法", "[查看](#用法 \"标题\")"]).is_empty());
        assert!(issues(&["## 用法", "写法是 `[查看](#没有 这个标题)`"]).is_empty());
    }
}
