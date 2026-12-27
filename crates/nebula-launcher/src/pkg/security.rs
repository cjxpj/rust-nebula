//! 安装来源安全检测：扫描库源码里的高风险调用。
//!
//! 只做静态提示、不阻断安装：从 GitHub / Gitee 等远程来源拉入的库，只要 `.n`
//! 里出现文件读写 / 删除、系统命令 / 进程、原生扩展、动态执行代码、定时任务等
//! 可能危害本机的内置调用，就报告「库名 + 文件 + 行:列 + 调用名」，让用户在安装
//! 时看到风险所在位置。

use std::fs;
use std::path::{Path, PathBuf};

const MAX_SCAN_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SCAN_FILES: usize = 20_000;

/// 高风险调用类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskKind {
    /// 读取文件 / 目录。
    FileRead,
    /// 写入、追加、复制、移动、创建目录等。
    FileWrite,
    /// 删除文件 / 文件夹。
    FileDelete,
    /// 执行系统命令、启动 / 结束进程、打开终端。
    Process,
    /// 加载原生扩展（动态库）。
    Native,
    /// 动态执行词库 / 网页词库代码。
    CodeExec,
    /// 创建定时任务。
    Schedule,
    /// 开放网络端口 / 监听服务。
    Network,
}

impl RiskKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::FileRead => "读取文件",
            Self::FileWrite => "写入/修改文件",
            Self::FileDelete => "删除文件或文件夹",
            Self::Process => "执行系统命令/进程",
            Self::Native => "加载原生扩展",
            Self::CodeExec => "动态执行代码",
            Self::Schedule => "创建定时任务",
            Self::Network => "开放网络端口/监听",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::FileRead => "read",
            Self::FileWrite => "file_write",
            Self::FileDelete => "file_delete",
            Self::Process => "process",
            Self::Native => "native",
            Self::CodeExec => "code_exec",
            Self::Schedule => "schedule",
            Self::Network => "network",
        }
    }
}

/// 读取类内置函数（`crates/nebula/src/funcs/file.rs` / `config.rs`）。
const READ_OPS: &[&str] = &[
    "读",
    "读文件",
    "读字节",
    "读文件_随机一行",
    "读文件_行数",
    "读文件行",
    "读文件范围",
    "读文件MD5",
    "读文件SHA256",
    "读文件SHA512",
    "读配置",
    "文件后缀",
    "存在文件",
    "存在文件夹",
    "存在文件或文件夹",
    "文件夹列表",
    "目录条目",
    "文件名",
    "搜索文件",
    "文件列表",
    "文件夹大小",
    "文件大小",
    "文件属性",
    "读图片",
    "读sqlite",
];

/// 写入 / 修改类内置函数。
const WRITE_OPS: &[&str] = &[
    "写",
    "读写",
    "写文件",
    "追加写文件",
    "追加文件",
    "B64写文件",
    "下载文件",
    "创建文件夹",
    "重命名",
    "复制粘贴",
    "设置文件属性",
    "设置工作目录",
    "写配置",
    "清理临时目录",
    "写图片",
    "写日志",
    "写sqlite",
    "备份服务器",
    "设置日志文件",
];

/// 删除类内置函数。
const DELETE_OPS: &[&str] = &["删除文件", "删除文件夹", "db_删除文件", "db_删除文件夹"];

/// 执行系统命令 / 进程类内置函数。
const PROCESS_OPS: &[&str] = &[
    "执行命令",
    "启动进程",
    "结束进程",
    "创建终端",
    "创建Shell终端",
];

/// 加载原生扩展：在宿主权限下执行机器码。
const NATIVE_OPS: &[&str] = &["加载扩展"];

/// 动态执行代码：加载并运行词库 / 网页词库。
const CODE_EXEC_OPS: &[&str] = &[
    "执行词库函数",
    "执行网页词库文件",
    "执行网页词库",
    "执行PHP网页词库",
    "执行PHP网页词库文件",
];

/// 创建持久化定时任务。
const SCHEDULE_OPS: &[&str] = &["添加定时任务"];

/// 在本机开放监听端口。
const NETWORK_OPS: &[&str] = &["创建服务器", "创建WS", "创建TCP服务"];

/// 注入类 ZIP / ZIP工具 的写入 / 解压方法。
const CLASS_WRITE_OPS: &[&str] = &[
    "ZIP工具.写",
    "ZIP工具.写文本",
    "ZIP工具.解压",
    "ZIP工具.全部解压",
    "ZIP.压缩",
    "ZIP.解压",
    "ZIP.添加",
    "ZIP.写入",
    "ZIP.解压条目",
];

/// 注入类 ZIP / ZIP工具 的删除方法。
const CLASS_DELETE_OPS: &[&str] = &["ZIP工具.删除", "ZIP.删除"];

/// 注入类 ZIP / ZIP工具 的读取方法。
const CLASS_READ_OPS: &[&str] = &["ZIP工具.读", "ZIP工具.列表", "ZIP工具.信息", "ZIP.读取", "ZIP.列表", "ZIP.信息"];

/// 一条高风险调用告警。
#[derive(Debug, Clone)]
pub struct SecurityWarning {
    /// 库名（安装后的文件夹名）。
    pub package: String,
    /// 相对库根的源文件路径。
    pub file: String,
    /// 行号（从 1 开始）。
    pub line: usize,
    /// 列号（从 1 开始，指 `$` 的位置）。
    pub column: usize,
    /// 命中的内置调用名。
    pub call: String,
    /// 风险类别。
    pub kind: RiskKind,
}

impl SecurityWarning {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "package": self.package,
            "file": self.file,
            "line": self.line,
            "column": self.column,
            "call": self.call,
            "kind": self.kind.key(),
            "label": self.kind.label(),
        })
    }

    /// 人类可读位置：`库名：文件:行:列 调用（类别）`。
    pub fn display(&self) -> String {
        format!(
            "{}：{}:{}:{} {}（{}）",
            self.package,
            self.file,
            self.line,
            self.column,
            self.call,
            self.kind.label()
        )
    }
}

/// 扫描一个库目录里的 `.n` 源码，返回全部高风险调用告警。
pub fn scan(package: &str, dir: &Path) -> Vec<SecurityWarning> {
    let mut files = Vec::new();
    collect_n_files(dir, &mut files);
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let Ok(md) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !md.is_file() || md.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        scan_text(&text, package, &rel, &mut out);
    }
    out
}

fn collect_n_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_SCAN_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with('_') || name == "target" {
            continue;
        }
        let path = entry.path();
        let Ok(md) = fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_n_files(&path, out);
        } else {
            let is_n = path
                .extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("n"))
                .unwrap_or(false);
            if is_n {
                out.push(path);
            }
        }
    }
}

fn scan_text(text: &str, package: &str, file: &str, out: &mut Vec<SecurityWarning>) {
    for (idx, line) in text.lines().enumerate() {
        // 行注释里的示例不算实际调用。
        if line.trim_start().starts_with("//") {
            continue;
        }
        scan_line(line, package, file, idx + 1, out);
    }
}

/// 在一行里查找 `$调用 ...$` 片段并分类。
fn scan_line(line: &str, package: &str, file: &str, line_no: usize, out: &mut Vec<SecurityWarning>) {
    let mut search_from = 0usize;
    while let Some(rel_start) = line[search_from..].find('$') {
        let start = search_from + rel_start;
        let Some(rel_end) = line[start + 1..].find('$') else {
            break;
        };
        let end = start + 1 + rel_end;
        let inner = &line[start + 1..end];
        if let Some((kind, call)) = classify(inner) {
            out.push(SecurityWarning {
                package: package.to_string(),
                file: file.to_string(),
                line: line_no,
                column: line[..start].chars().count() + 1,
                call,
                kind,
            });
        }
        search_from = end + 1;
    }
}

/// 解析 `$...$` 里的第一个标识符并归类；带模块前缀的用户函数不算内置调用。
fn classify(inner: &str) -> Option<(RiskKind, String)> {
    let token = inner.split_whitespace().next()?.trim();
    if token.is_empty() {
        return None;
    }
    // 注入类方法只认 ZIP / ZIP工具 这些明确的内置类，避免把用户函数误报。
    if CLASS_DELETE_OPS.contains(&token) {
        return Some((RiskKind::FileDelete, token.to_string()));
    }
    if CLASS_WRITE_OPS.contains(&token) {
        return Some((RiskKind::FileWrite, token.to_string()));
    }
    if CLASS_READ_OPS.contains(&token) {
        return Some((RiskKind::FileRead, token.to_string()));
    }
    if token.contains('.') {
        return None;
    }
    let kind = if DELETE_OPS.contains(&token) {
        RiskKind::FileDelete
    } else if PROCESS_OPS.contains(&token) {
        RiskKind::Process
    } else if NATIVE_OPS.contains(&token) {
        RiskKind::Native
    } else if CODE_EXEC_OPS.contains(&token) {
        RiskKind::CodeExec
    } else if SCHEDULE_OPS.contains(&token) {
        RiskKind::Schedule
    } else if NETWORK_OPS.contains(&token) {
        RiskKind::Network
    } else if WRITE_OPS.contains(&token) {
        RiskKind::FileWrite
    } else if READ_OPS.contains(&token) {
        RiskKind::FileRead
    } else {
        return None;
    };
    Some((kind, token.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_pkg_scan_{}_{}_{}",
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

    /// 读写 / 删除调用都要报出文件与行列；注释、非 `.n` 与模块前缀函数忽略。
    #[test]
    fn reports_file_operations_with_location() {
        let dir = temp_dir("ops");
        fs::create_dir_all(dir.join("子目录")).unwrap();
        fs::write(
            dir.join("main.n"),
            "[f]初始化\n内容:$读文件 private/a.txt$\n$写文件 private/a.txt %内容%$\n$删除文件夹 private/旧$\n$工具.写文件 x y$\n",
        )
        .unwrap();
        fs::write(
            dir.join("子目录/工具.n"),
            "\n// $写文件 注释里的示例$\n$删除文件 private/a.json$\n",
        )
        .unwrap();
        fs::write(dir.join("说明.md"), "$写文件 a b$").unwrap();

        let warnings = scan("演示库", &dir);
        assert_eq!(warnings.len(), 4, "{warnings:#?}");

        assert_eq!(
            (
                warnings[0].file.as_str(),
                warnings[0].line,
                warnings[0].column,
                warnings[0].call.as_str(),
                warnings[0].kind
            ),
            ("main.n", 2, 4, "读文件", RiskKind::FileRead)
        );
        assert_eq!(
            (
                warnings[1].line,
                warnings[1].call.as_str(),
                warnings[1].kind
            ),
            (3, "写文件", RiskKind::FileWrite)
        );
        assert_eq!(
            (
                warnings[2].line,
                warnings[2].call.as_str(),
                warnings[2].kind
            ),
            (4, "删除文件夹", RiskKind::FileDelete)
        );
        let last = warnings.last().unwrap();
        assert_eq!(last.file, "子目录/工具.n");
        assert_eq!(last.line, 3);
        assert_eq!(last.call, "删除文件");
        assert_eq!(last.kind, RiskKind::FileDelete);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 命令 / 进程、原生扩展、动态代码、定时任务都要归到对应风险类别。
    #[test]
    fn reports_dangerous_system_calls() {
        let dir = temp_dir("danger");
        fs::write(
            dir.join("main.n"),
            "[f]初始化\n$执行命令 whoami$\n$启动进程 cmd /C dir$\n$结束进程 1234$\n$创建Shell终端$\n$加载扩展 演示 扩展$\n$执行词库函数 a.n f$\n$执行网页词库 %代码%$\n$添加定时任务 1 2 3 4 5 6$\n$创建服务器 :8080$\n$创建TCP服务 9000$\n$ZIP.解压 a.zip b$\n$ZIP工具.删除 a.zip b$\n$工具.写文件 x y$\n",
        )
        .unwrap();

        let warnings = scan("演示库", &dir);
        let got: Vec<(&str, RiskKind)> = warnings
            .iter()
            .map(|w| (w.call.as_str(), w.kind))
            .collect();
        assert_eq!(
            got,
            vec![
                ("执行命令", RiskKind::Process),
                ("启动进程", RiskKind::Process),
                ("结束进程", RiskKind::Process),
                ("创建Shell终端", RiskKind::Process),
                ("加载扩展", RiskKind::Native),
                ("执行词库函数", RiskKind::CodeExec),
                ("执行网页词库", RiskKind::CodeExec),
                ("添加定时任务", RiskKind::Schedule),
                ("创建服务器", RiskKind::Network),
                ("创建TCP服务", RiskKind::Network),
                ("ZIP.解压", RiskKind::FileWrite),
                ("ZIP工具.删除", RiskKind::FileDelete),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 位置展示包含库名、文件、行列与类别。
    #[test]
    fn display_contains_position() {
        let warning = SecurityWarning {
            package: "演示库".to_string(),
            file: "main.n".to_string(),
            line: 12,
            column: 5,
            call: "写文件".to_string(),
            kind: RiskKind::FileWrite,
        };
        let text = warning.display();
        assert!(text.contains("演示库"), "{text}");
        assert!(text.contains("main.n:12:5"), "{text}");
        assert!(text.contains("写文件"), "{text}");
    }
}
