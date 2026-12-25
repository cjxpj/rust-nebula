//! `repl` 子命令：累积定义 + 本次语句重新编译，变量在会话内持久。

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use nebula::NebulaDic;

/// REPL 虚拟词库路径前缀；后缀是词库代数（定义每变一次 +1，避免命中旧的初始化快照）。
const REPL_PATH_PREFIX: &str = "<repl#";
/// 历史文件默认文件名（位于应用私有目录下）。
const REPL_HISTORY_FILE: &str = "repl-history.txt";
/// 历史文件最多保留的行数。
const REPL_HISTORY_MAX: usize = 1000;

pub(super) fn cmd_repl(args: &[String]) -> Result<i32, String> {
    let mut history: Option<PathBuf> = None;
    let mut enabled_history = true;
    let mut sandbox = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => {
                print_repl_help();
                return Ok(0);
            }
            "--no-history" => enabled_history = false,
            "--sandbox" => sandbox = true,
            "--history" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| "--history 缺少参数".to_string())?;
                history = Some(PathBuf::from(p));
            }
            s if s.starts_with("--history=") => {
                let p = &s["--history=".len()..];
                if p.is_empty() {
                    return Err("--history 缺少参数".to_string());
                }
                history = Some(PathBuf::from(p));
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => return Err(format!("repl 不接受位置参数：{s}（用 :load 载入文件）")),
        }
        i += 1;
    }
    if sandbox {
        enable_repl_sandbox();
    }
    nebula::init();
    let history = if enabled_history {
        Some(history.unwrap_or_else(default_repl_history))
    } else {
        None
    };
    ReplSession::new(history).run()
}

/// 与 Engine 一致的默认沙箱：默认拒绝内网/回环地址，白名单来自 settings.rs。
fn enable_repl_sandbox() {
    let mut sb = nebula::security::sandbox::Sandbox::default();
    sb.enable();
    for p in nebula::host::settings::allow_paths() {
        let p = p.trim();
        if !p.is_empty() {
            sb.allow_paths.push(p.to_string());
        }
    }
    for h in nebula::host::settings::allow_net() {
        let h = h.trim();
        if !h.is_empty() {
            sb.allow_net.push(h.to_string());
        }
    }
    nebula::security::sandbox::set_sandbox(sb);
}

/// 默认历史文件：应用数据目录下的私有目录（settings::REPL_HISTORY 可覆盖）。
fn default_repl_history() -> PathBuf {
    if let Some(p) = nebula::host::settings::repl_history() {
        let p = p.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    nebula::base::paths::app_dir_path()
        .join(nebula::base::paths::private_dir_name())
        .join(REPL_HISTORY_FILE)
}

fn print_repl_help() {
    println!("Nebula 交互式执行（REPL）");
    println!("用法：nebula repl [--history <文件>] [--no-history] [--sandbox]");
    println!("  --history <文件>  历史文件路径（默认：应用私有目录下的 {REPL_HISTORY_FILE}）");
    println!("  --no-history      不记录历史；历史是纯文本，含敏感信息时请关闭");
    println!("  --sandbox         启用运行时沙箱（默认只拒绝内网/回环地址，白名单见 settings.rs）");
    println!("输入规则：");
    println!("  空行执行已输入的整段代码；Ctrl-D 结束输入（缓冲非空时先执行）。");
    println!("  单行纯算术（如 2+2）按内联表达式 [2+2] 求值并打印结果；变量请写 [%a%+1]。");
    println!("  以词条头（[f]、[函数]、[公开函数] ...）开头的整段输入按定义载入会话。");
    println!("命令（缓冲为空时以 : 开头）：");
    println!("  :load <文件>  读取 UTF-8 的 .n 文件：定义文件并入会话，脚本直接执行");
    println!("  :time         显示上一次执行的耗时（毫秒）");
    println!("  :clear        清空累积的定义与变量");
    println!("  :help         显示本帮助");
    println!("  :quit         退出（:q 亦可）");
}

enum ReplStep {
    Continue,
    Exit,
}

struct ReplSession {
    /// 累积的词条定义片段：每次执行都拼到正文前面重新编译。
    defs: Vec<String>,
    /// 跨执行持久化的变量表：同一个 P 交给每次执行，赋值与函数变量都留在会话里。
    vars: Arc<nebula::runtime::core::value::Val>,
    /// 词库代数：定义变化时 +1，拼进虚拟路径以绕开初始化快照缓存。
    build: u64,
    /// 执行序号：每次执行生成新的合成触发词。
    seq: u64,
    /// 上一次执行的耗时（毫秒）。
    last_ms: Option<f64>,
    /// 当前定义集合下 初始化/头部 的输出前缀：执行语句时剥掉，避免重复打印。
    init_prefix: String,
    /// 历史文件（None 表示不记录）。
    history: Option<PathBuf>,
    /// 历史中的行（含启动时读到的旧行）。
    history_lines: Vec<String>,
    /// 标准输入是终端时打印提示符与欢迎语。
    interactive: bool,
}

impl ReplSession {
    fn new(history: Option<PathBuf>) -> ReplSession {
        let history_lines = match &history {
            Some(path) => read_history_lines(path),
            None => Vec::new(),
        };
        // 会话变量表按模块作用域处理，赋值与定义都落在同一张可变表里跨执行保留。
        let vars = nebula::runtime::core::value::Val::arc();
        vars.set_module(true);
        ReplSession {
            defs: Vec::new(),
            vars,
            build: 0,
            seq: 0,
            last_ms: None,
            init_prefix: String::new(),
            history,
            history_lines,
            interactive: std::io::stdin().is_terminal(),
        }
    }

    fn dic_path(&self) -> String {
        format!("{}{}>", REPL_PATH_PREFIX, self.build)
    }

    /// 定义前缀：开头固定留一个空行，避免整段被当成「头部」脚本。
    fn defs_text(&self) -> String {
        let mut text = String::from("\n");
        for def in &self.defs {
            text.push_str(def);
            if !def.ends_with('\n') {
                text.push('\n');
            }
        }
        if !self.defs.is_empty() {
            text.push('\n');
        }
        text
    }

    /// 拼出完整源码；返回正文首行的 1-based 行号。
    fn build_source(&self, trigger: &str, body: &str) -> (String, usize) {
        let mut source = self.defs_text();
        let prefix_lines = source.matches('\n').count();
        source.push_str(trigger);
        source.push('\n');
        source.push_str(body);
        if !body.is_empty() && !body.ends_with('\n') {
            source.push('\n');
        }
        (source, prefix_lines + 2)
    }

    fn next_trigger(&mut self) -> String {
        self.seq += 1;
        format!("__repl_{}__", self.seq)
    }

    /// 编译诊断：行号相对本次输入的起点；语句只报错误，定义再报警告。
    fn report(&self, d: &NebulaDic, from_line: usize, warnings: bool) {
        for w in d.data.warnings.iter() {
            let line = w.line.max(1) as usize;
            if line < from_line {
                continue;
            }
            let rel = line - from_line + 1;
            if w.level == "error" {
                eprintln!("错误 {}（第{rel}行）：{}", w.code, w.text);
            } else if warnings {
                eprintln!("警告 {}（第{rel}行）：{}", w.code, w.text);
            }
        }
    }

    /// 载入定义：重建词库并跑一次空正文，把 初始化/头部 的输出记作前缀。
    fn add_definition(&mut self, source: &str) {
        let before = self.defs_text().matches('\n').count();
        self.defs.push(source.to_string());
        self.build += 1;
        let trigger = self.next_trigger();
        let (text, _) = self.build_source(&trigger, "");
        let d = NebulaDic::from_text(&self.dic_path(), &text);
        self.report(&d, before + 1, true);
        let warm = nebula::runtime::dict::runner::dic_run_with_p(&d, &trigger, self.vars.clone());
        self.init_prefix = warm;
    }

    /// 执行一段正文（语句），返回剥掉初始化前缀后的输出。
    fn exec_body(&mut self, path: &str, body: &str) -> String {
        let trigger = self.next_trigger();
        let (source, first_line) = self.build_source(&trigger, body);
        let d = NebulaDic::from_text(path, &source);
        self.report(&d, first_line, false);
        let start = Instant::now();
        let raw = nebula::runtime::dict::runner::dic_run_with_p(&d, &trigger, self.vars.clone());
        self.last_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
        if self.init_prefix.is_empty() {
            return raw;
        }
        raw.strip_prefix(self.init_prefix.as_str())
            .map(str::to_string)
            .unwrap_or(raw)
    }

    /// 提交一段输入：定义并入会话，其余按语句执行一次。
    fn submit(&mut self, text: &str, origin: Option<&Path>) {
        let source = normalize_source(text);
        if source.trim().is_empty() {
            return;
        }
        if is_definition_source(&source) {
            self.add_definition(&source);
            let lines = source.lines().count();
            match origin {
                Some(p) => println!(
                    "已载入定义：{}（{lines} 行，会话累计 {} 个片段）",
                    p.display(),
                    self.defs.len()
                ),
                None => println!(
                    "已登记定义（{lines} 行，会话累计 {} 个片段）",
                    self.defs.len()
                ),
            }
            return;
        }
        let body = rewrite_inline_expr(&source);
        let path = match origin {
            Some(p) => p.display().to_string(),
            None => self.dic_path(),
        };
        let out = self.exec_body(&path, &body);
        emit(&out);
    }

    fn command(&mut self, text: &str) -> ReplStep {
        let (name, rest) = match text.split_once(char::is_whitespace) {
            Some((n, r)) => (n, r.trim()),
            None => (text, ""),
        };
        match name {
            ":help" | ":h" | ":?" => print_repl_help(),
            ":quit" | ":q" | ":exit" => return ReplStep::Exit,
            ":clear" => {
                self.defs.clear();
                self.vars = nebula::runtime::core::value::Val::arc();
                self.build += 1;
                self.init_prefix.clear();
                self.last_ms = None;
                println!("已清空会话：累积定义与变量都已丢弃");
            }
            ":time" => match self.last_ms {
                Some(ms) => println!("上次执行耗时：{ms:.3} ms"),
                None => println!("尚无执行记录"),
            },
            ":load" => {
                if rest.is_empty() {
                    eprintln!(":load 需要一个文件路径（用法：:load <文件>）");
                } else {
                    self.load(Path::new(rest));
                }
            }
            other => eprintln!("未知命令：{other}（:help 查看可用命令）"),
        }
        ReplStep::Continue
    }

    fn load(&mut self, path: &Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!(":load 读取失败：{}：{e}", path.display());
                return;
            }
        };
        self.submit(&text, Some(path));
    }

    /// 历史只记源码行：空行与 : 命令不入档。
    fn record_history(&mut self, source: &str) {
        if self.history.is_none() {
            return;
        }
        let mut changed = false;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(':') {
                continue;
            }
            self.history_lines.push(line.to_string());
            changed = true;
        }
        if !changed {
            return;
        }
        if self.history_lines.len() > REPL_HISTORY_MAX {
            let drop = self.history_lines.len() - REPL_HISTORY_MAX;
            self.history_lines.drain(0..drop);
        }
        self.flush_history();
    }

    /// 纯文本历史，整体原子重写（最多 REPL_HISTORY_MAX 行）。
    fn flush_history(&self) {
        let Some(path) = &self.history else {
            return;
        };
        let mut text = String::new();
        for line in &self.history_lines {
            text.push_str(line);
            text.push('\n');
        }
        if let Err(e) = nebula::base::fs::atomic_fs::write_atomic(path, text.as_bytes()) {
            eprintln!("历史写入失败：{}：{e}", path.display());
        }
    }

    fn run(mut self) -> Result<i32, String> {
        if self.interactive {
            println!("Nebula REPL（空行执行整段输入；:help 查看命令，:quit 或 Ctrl-D 退出）");
        }
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        let mut buffer: Vec<String> = Vec::new();
        loop {
            if self.interactive {
                let prompt = if buffer.is_empty() {
                    "nebula> "
                } else {
                    "     ..> "
                };
                print!("{prompt}");
                let _ = std::io::stdout().flush();
            }
            let mut line = String::new();
            let read = reader
                .read_line(&mut line)
                .map_err(|e| format!("读取标准输入失败：{e}"))?;
            if read == 0 {
                break;
            }
            let text = line.trim_end_matches(['\r', '\n']).to_string();
            if text.trim().is_empty() {
                if !buffer.is_empty() {
                    let source = buffer.join("\n");
                    buffer.clear();
                    self.record_history(&source);
                    self.submit(&source, None);
                }
                continue;
            }
            if buffer.is_empty() && text.starts_with(':') {
                if let ReplStep::Exit = self.command(&text) {
                    self.flush_history();
                    return Ok(0);
                }
                continue;
            }
            buffer.push(text);
        }
        if !buffer.is_empty() {
            let source = buffer.join("\n");
            self.record_history(&source);
            self.submit(&source, None);
        }
        self.flush_history();
        Ok(0)
    }
}

fn read_history_lines(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.len() > REPL_HISTORY_MAX {
        let drop = lines.len() - REPL_HISTORY_MAX;
        lines.drain(0..drop);
    }
    lines
}

fn emit(text: &str) {
    if text.is_empty() {
        return;
    }
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
    let _ = std::io::stdout().flush();
}

/// 统一换行（CRLF → LF）、去掉 BOM 与行尾空白。
fn normalize_source(text: &str) -> String {
    let unified = text.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = unified.strip_prefix('\u{feff}').unwrap_or(&unified);
    stripped.trim_end().to_string()
}

/// 第一行有效代码（跳过空行与 // 注释）。
fn first_code_line(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with("//"))
}

/// 以词条定义开头（列 0）的整段输入按定义载入会话。
fn is_definition_source(text: &str) -> bool {
    first_code_line(text).is_some_and(nebula::lang::syntax::is_entry_definition_line)
}

/// 单行纯算术自动按内联表达式求值：2+2 → [2+2]。
fn rewrite_inline_expr(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    if lines.len() == 1 && is_arithmetic_line(lines[0]) {
        return format!("[{}]", lines[0].trim());
    }
    source.to_string()
}

fn is_arithmetic_line(line: &str) -> bool {
    let text = line.trim();
    if text.is_empty() || text.starts_with("//") || text.starts_with('#') {
        return false;
    }
    let mut digit = false;
    let mut op = false;
    for c in text.chars() {
        match c {
            '0'..='9' => digit = true,
            '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | '<' | '>' | '=' | '!' | '&' | '|'
            | '~' => op = true,
            '.' | ' ' | '\t' => {}
            _ => return false,
        }
    }
    digit && op
}
