//! 内置函数文档漂移检查（T9）。
//!
//! 把 `funcs::entries()` 的注册表快照与 `docs/1-内置函数/*.md` 中记录的
//! `$函数名 参数$` 调用表对比，输出三类信息：
//!
//! - **未文档化**：注册了但文档里没有，且不在别名 / 内部白名单中（真实漂移）；
//! - **文档多余**：文档里写了但注册表没有（真实漂移）；
//! - **别名 / 内部 / 库函数 / 运行时注入**：明确列入白名单，只报告、不计入漂移。
//!
//! 解析规则见 `docs/7-工具链/11-文档检查.md`。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::funcs::{self, FuncInfo};

/// 未传路径时默认检查的文档目录。
pub const DEFAULT_DOCS_DIR: &str = "docs/1-内置函数";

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
    /// 文档明确说明「已移除」的旧名称。
    Removed,
}

impl ExtraKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ExtraKind::Extra => "extra",
            ExtraKind::Lib => "lib",
            ExtraKind::Engine => "engine",
            ExtraKind::Platform => "platform",
            ExtraKind::Placeholder => "placeholder",
            ExtraKind::Removed => "removed",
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
    /// 白名单里的文档多余项（库函数 / 运行时 / 平台 / 占位 / 已移除）。
    pub allowlisted: Vec<ExtraFunc>,
}

impl Report {
    /// 文档中出现的不同函数名数量。
    pub fn documented_count(&self) -> usize {
        self.index.len()
    }

    /// 是否存在需要处理的漂移。
    pub fn has_drift(&self) -> bool {
        !self.missing.is_empty() || !self.extra.is_empty()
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
        let removed = allow
            .iter()
            .filter(|e| e.kind == ExtraKind::Removed)
            .count();
        out.push_str(&format!(
            "\n白名单（不计入漂移）：别名 {}、内部/历史 {}、库函数 {}、运行时 {}、平台 {}、占位 {}、已移除 {}\n",
            alias_names.len(),
            internal_count,
            lib,
            engine,
            platform,
            placeholder,
            removed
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
/// `paths` 为空时检查 `docs/1-内置函数`。目录只扫描直接子文件里的 `.md`；
/// 传入文件则按文本解析。读取失败、路径不存在、没有可检查的 `.md` 都会返回
/// 错误字符串，由 CLI 转成退出码 2。
pub fn scan(paths: &[PathBuf]) -> Result<Report, String> {
    // 保证注册表已经填充（幂等）；这样库调用方与 CLI 行为一致。
    crate::init();

    let files = collect_doc_files(paths)?;
    let mut index: BTreeMap<String, Vec<DocRef>> = BTreeMap::new();
    for file in &files {
        parse_file(file, &mut index)?;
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
    } else if REMOVED.contains(&name) {
        ExtraKind::Removed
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
        let rd = std::fs::read_dir(path).map_err(|e| format!("{}：{e}", path.display()))?;
        let mut dir_files = Vec::new();
        for entry in rd {
            let entry = entry.map_err(|e| format!("{}：{e}", path.display()))?;
            let p = entry.path();
            if p.is_file() && is_markdown(&p) {
                dir_files.push(p);
            }
        }
        dir_files.sort();
        files.extend(dir_files);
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

/// 解析一个 Markdown 文件，收集 `$...$` 中的函数名。
fn parse_file(path: &Path, index: &mut BTreeMap<String, Vec<DocRef>>) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("{}：读取失败：{e}", path.display()))?;
    let lines: Vec<&str> = text.lines().collect();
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

        // 普通代码块（带语言标签且不是 Nebula 签名列表）整体跳过；无标签与 `n`
        // 代码块按签名列表解析，见文档「解析规则」。
        if in_fence && !(fence_tag.is_empty() || fence_tag == "n") {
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
        let start = chars[i].0 + 1;
        let end = chars[j].0;
        let token = line[start..end].trim();
        i = j + 1;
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
/// 这些名字已注册但 `docs/1-内置函数` 里没有按 `$函数...$` 形式记录。**只减不增**：
/// 新增内置函数必须补文档；如果只是引擎内部辅助，不要注册成用户可见函数。
const INTERNAL: &[&str] = &[
    "DNS解析",
    "STOP",
    "WSPing",
    "临时写",
    "临时读",
    "关闭数据库",
    "判断",
    "判断值",
    "判断空值",
    "加密词库",
    "匹配数字",
    "匹配整数",
    "十六进制编码字节",
    "变量文本",
    "响应状态",
    "回调",
    "域名解析",
    "存在变量",
    "应用目录",
    "异步执行",
    "引用",
    "当前时间戳",
    "执行PHP网页词库",
    "执行PHP网页词库文件",
    "执行网页词库",
    "执行网页词库文件",
    "抛出",
    "报错",
    "指针",
    "数组去重",
    "数组唯一值",
    "数组排序",
    "数组排序索引",
    "整数转字节",
    "断言",
    "机器人状态",
    "机器人移除",
    "注册机器人",
    "程序目录",
    "继续执行",
    "解析域名",
    "跳行",
    "重启",
    "重定向触发词",
    "首末之间",
];

/// 运行时注入 / 编译期指令：文档会写，桌面注册表里没有。
const ENGINE: &[&str] = &[
    "WS断开连接",
    "函数列表",
    "引入",
    "断开连接",
    "核心服务器",
    "获取上传字节",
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
const PLACEHOLDER: &[&str] = &["argon2id", "new", "函数", "函数名", "别名", "加"];

/// 文档明确说明「已移除」的旧名称。
const REMOVED: &[&str] = &["GET", "POST"];
