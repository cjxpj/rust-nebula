//! 编译库：把 Nebula 应用目录编译成独立可执行文件，支持两种模式。
//!
//! - 字节码模式（`bytecode`）：词库源码在编译期经 AST 编译为引擎字节码，载荷直接内嵌进
//!   可执行文件；运行期不解析源码，启动快、占用低、体积小。该模式只执行内嵌的预编译产物，
//!   不支持从外部源码创建 / 执行词库（`$执行词库文件$`、网页词库、动态引入等）。
//! - 解释器模式（`interpreter`）：把完整启动器与 `pkg/`、`start/`、原生库压缩内嵌进可执行
//!   文件，启动时释放到运行目录再运行；不限制外部词库创建执行，保留全部生态能力。

mod bytecode;
pub mod interpreter;
mod runner;

use std::path::{Path, PathBuf};

pub use bytecode::{
    parse_compiled, read_compiled_self, CompiledPayload, ResourceEntry, COMPILED_MAGIC,
};
pub use interpreter::BundleStats;
pub use runner::{boot as boot_compiled, extract_resources};

/// 编译模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileMode {
    /// 预编译为字节码直接内嵌，运行期不解析源码。
    Bytecode,
    /// 内嵌完整解释器与源码资源，启动释放后运行。
    Interpreter,
}

impl CompileMode {
    /// 命令行模式名解析。
    pub fn parse(text: &str) -> Option<CompileMode> {
        match text.trim().to_ascii_lowercase().as_str() {
            "bytecode" | "bc" | "字节码" => Some(CompileMode::Bytecode),
            "interpreter" | "interp" | "解释器" => Some(CompileMode::Interpreter),
            _ => None,
        }
    }

    /// 模式的标准名称。
    pub fn as_str(&self) -> &'static str {
        match self {
            CompileMode::Bytecode => "bytecode",
            CompileMode::Interpreter => "interpreter",
        }
    }

    /// 中文展示名。
    pub fn label(&self) -> &'static str {
        match self {
            CompileMode::Bytecode => "字节码",
            CompileMode::Interpreter => "解释器",
        }
    }
}

/// 编译选项。
#[derive(Debug, Clone)]
pub struct CompileOptions {
    /// 编译模式。
    pub mode: CompileMode,
    /// 应用目录（含 `start/main.n`，可选 `pkg/`、`lib/`）。
    pub source: PathBuf,
    /// 输出可执行文件路径。
    pub out: PathBuf,
    /// 启动器模板可执行文件；None 时使用当前进程可执行文件（自动去掉尾部载荷）。
    pub runner: Option<PathBuf>,
    /// 解释器模式附加的原生库路径；None 时优先复用模板内嵌原生库或模板同目录原生库。
    pub dll: Option<PathBuf>,
    /// 输出已存在时是否覆盖。
    pub force: bool,
    /// 是否压缩载荷（默认压缩）。
    pub compress: bool,
}

/// 编译结果。
#[derive(Debug, Clone)]
pub struct CompileResult {
    /// 输出文件路径。
    pub path: PathBuf,
    /// 使用的编译模式。
    pub mode: CompileMode,
    /// 打包的文件数（字节码模式为内嵌资源数，解释器模式为内嵌条目数）。
    pub files: usize,
    /// 字节码模式预编译的库名列表。
    pub libs: Vec<String>,
    /// 压缩前载荷字节数。
    pub raw_bytes: usize,
    /// 压缩后包体字节数。
    pub payload_bytes: usize,
    /// 输出可执行文件总字节数。
    pub output_bytes: usize,
}

impl CompileResult {
    /// 面板 / CLI 使用的 JSON 表示。
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "path": self.path.to_string_lossy(),
            "mode": self.mode.as_str(),
            "files": self.files,
            "libs": self.libs,
            "rawBytes": self.raw_bytes,
            "payloadBytes": self.payload_bytes,
            "outputBytes": self.output_bytes,
        })
    }
}

/// 按选项编译应用目录为独立可执行文件。
pub fn compile_app(opts: &CompileOptions) -> Result<CompileResult, String> {
    let source = absolutize(&opts.source)?;
    if !source.is_dir() {
        return Err(format!("应用目录不存在：{}", source.display()));
    }
    let out = absolutize_target(&opts.out)?;
    if out.is_dir() {
        return Err(format!("输出路径是目录：{}", out.display()));
    }
    if out.exists() && !opts.force {
        return Err(format!(
            "输出文件已存在：{}（使用 --force 覆盖）",
            out.display()
        ));
    }

    let runner_path = match &opts.runner {
        Some(p) => absolutize(p)?,
        None => std::env::current_exe().map_err(|e| format!("读取当前程序路径失败：{e}"))?,
    };
    if !runner_path.is_file() {
        return Err(format!("启动器模板不存在：{}", runner_path.display()));
    }
    let runner_bytes =
        std::fs::read(&runner_path).map_err(|e| format!("读取启动器模板失败：{e}"))?;
    let embedded = crate::bundle::parse(&runner_bytes)
        .ok()
        .flatten()
        .map(|(_, entries)| entries);
    let launcher_base = strip_known_tail(&runner_bytes).to_vec();
    if launcher_base.is_empty() {
        return Err("启动器模板为空".to_string());
    }

    match opts.mode {
        CompileMode::Bytecode => compile_bytecode(&source, &out, &launcher_base, opts),
        CompileMode::Interpreter => compile_interpreter(
            &source,
            &out,
            &launcher_base,
            &runner_path,
            embedded.as_deref(),
            opts,
        ),
    }
}

/// 字节码模式：预编译应用目录并追加到启动器模板尾部。
fn compile_bytecode(
    source: &Path,
    out: &Path,
    launcher_base: &[u8],
    opts: &CompileOptions,
) -> Result<CompileResult, String> {
    let built = bytecode::build_payload(source)?;
    let raw_bytes = built.payload_bytes;
    let payload = bytecode::encode_compiled_payload(&built.payload)?;
    let (method, body) = if opts.compress {
        (
            1u8,
            zstd::stream::encode_all(&payload[..], 19).map_err(|e| format!("压缩字节码载荷失败：{e}"))?,
        )
    } else {
        (0u8, payload)
    };
    let mut exe = Vec::with_capacity(launcher_base.len() + body.len() + 25);
    exe.extend_from_slice(launcher_base);
    exe.extend_from_slice(&body);
    exe.extend((body.len() as u64).to_le_bytes());
    exe.push(method);
    exe.extend_from_slice(COMPILED_MAGIC);
    write_output(out, &exe, opts.force)?;
    Ok(CompileResult {
        path: out.to_path_buf(),
        mode: CompileMode::Bytecode,
        files: built.resource_count,
        libs: built.payload.libs.clone(),
        raw_bytes,
        payload_bytes: body.len(),
        output_bytes: exe.len(),
    })
}

/// 解释器模式：复用现有启动器尾部包，内嵌 pkg/start/lib 与原生库。
fn compile_interpreter(
    source: &Path,
    out: &Path,
    launcher_base: &[u8],
    runner_path: &Path,
    embedded: Option<&[crate::bundle::Entry]>,
    opts: &CompileOptions,
) -> Result<CompileResult, String> {
    let start = source.join("start");
    if !start.join("main.n").is_file() {
        return Err(format!(
            "应用目录缺少启动入口：{}（需要 start/main.n）",
            start.join("main.n").display()
        ));
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    if source.join("pkg").is_dir() {
        paths.extend(interpreter::collect_root(&source.join("pkg"), "pkg")?);
    }
    paths.extend(interpreter::collect_root(&start, "start")?);
    if source.join("lib").is_dir() {
        paths.extend(interpreter::collect_root(&source.join("lib"), "lib")?);
    }
    let mut raw_total = 0usize;
    for (name, path) in &paths {
        let data = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        raw_total += data.len();
        files.push((name.clone(), data));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let native = resolve_native_entries(opts, runner_path, embedded)?;
    for (name, data) in &native {
        raw_total += data.len();
        files.push((name.clone(), data.clone()));
    }
    if files.is_empty() {
        return Err("内嵌内容为空".to_string());
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let count = files.len();
    let (packed, payload_bytes) = interpreter::encode_bundle(files, opts.compress)?;
    let method = if opts.compress { 1u8 } else { 0u8 };
    let mut exe = Vec::with_capacity(launcher_base.len() + packed.len() + 25);
    exe.extend_from_slice(launcher_base);
    exe.extend_from_slice(&packed);
    exe.extend((packed.len() as u64).to_le_bytes());
    exe.push(method);
    exe.extend_from_slice(crate::bundle::MAGIC);
    write_output(out, &exe, opts.force)?;
    Ok(CompileResult {
        path: out.to_path_buf(),
        mode: CompileMode::Interpreter,
        files: count,
        libs: Vec::new(),
        raw_bytes: raw_total,
        payload_bytes,
        output_bytes: exe.len(),
    })
}

/// 解析解释器模式内嵌的原生库：显式 `--dll` 优先，其次模板内嵌条目，最后模板同目录。
fn resolve_native_entries(
    opts: &CompileOptions,
    runner_path: &Path,
    embedded: Option<&[crate::bundle::Entry]>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    if let Some(dll) = &opts.dll {
        let dll = absolutize(dll)?;
        if !dll.is_file() {
            return Err(format!("原生库不存在：{}", dll.display()));
        }
        let data = std::fs::read(&dll).map_err(|e| format!("读取原生库失败：{e}"))?;
        let name = interpreter::dll_entry_name(&dll)?;
        return Ok(vec![(format!("native/{name}"), data)]);
    }
    if let Some(entries) = embedded {
        let native: Vec<(String, Vec<u8>)> = entries
            .iter()
            .filter(|e| {
                let name = e.name.replace('\\', "/");
                name.starts_with("native/") && !name["native/".len()..].contains('/')
            })
            .map(|e| (e.name.replace('\\', "/"), e.data.clone()))
            .collect();
        if !native.is_empty() {
            return Ok(native);
        }
    }
    if let Some(dir) = runner_path.parent() {
        for cand in ["nebula.dll", "libnebula.so", "libnebula.dylib"] {
            let p = dir.join(cand);
            if p.is_file() {
                let data = std::fs::read(&p).map_err(|e| format!("读取原生库失败：{e}"))?;
                return Ok(vec![(format!("native/{cand}"), data)]);
            }
        }
    }
    Ok(Vec::new())
}

/// 去掉可执行文件尾部已有的包体（兼容已打包启动器作为模板）。
pub(crate) fn strip_known_tail(data: &[u8]) -> &[u8] {
    for magic in [&crate::bundle::MAGIC, &COMPILED_MAGIC] {
        if let Some(len) = bytecode::tail_payload_len(data, magic) {
            return &data[..data.len() - bytecode::FOOTER_LEN - len];
        }
    }
    data
}

/// 写入输出文件：先写临时文件再替换（输出已存在时由调用方按 `force` 决定）。
fn write_output(out: &Path, bytes: &[u8], force: bool) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
        }
    }
    if out.exists() && !force {
        return Err(format!(
            "输出文件已存在：{}（使用 --force 覆盖）",
            out.display()
        ));
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = out.with_file_name(format!(
        ".nebula-compile-{}-{}",
        std::process::id(),
        nanos
    ));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入输出失败：{e}"));
    }
    if out.exists() {
        if let Err(e) = std::fs::remove_file(out) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("覆盖输出失败：{e}"));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, out) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入输出失败：{e}"));
    }
    Ok(())
}

/// 转为绝对路径（保留已存在路径；Windows 去掉 `\\?\` 前缀）。
pub(crate) fn absolutize(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("读取当前目录失败：{e}"))?
            .join(path)
    };
    let clean = strip_unc_verbatim(&abs);
    if let Ok(canon) = std::fs::canonicalize(&clean) {
        return Ok(strip_unc_verbatim(&canon));
    }
    Ok(clean)
}

/// 输出目标路径：不要求已存在，只解析父目录与文件名。
fn absolutize_target(path: &Path) -> Result<PathBuf, String> {
    let abs = absolutize(path)?;
    Ok(abs)
}

/// 去掉 Windows `\\?\` 前缀。
pub(crate) fn strip_unc_verbatim(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 字节码载荷编码 / 解码与尾部剥离往返一致。
    #[test]
    fn compiled_payload_roundtrip_and_strip_tail() {
        let payload = CompiledPayload {
            version: 1,
            entry: "start/main.n".to_string(),
            dic: b"{\"version\":1}".to_vec(),
            libs: vec!["演示库".to_string()],
            resources: vec![ResourceEntry {
                name: "start/资源/数据.txt".to_string(),
                data: b"hello".to_vec(),
            }],
        };
        let raw = bytecode::encode_compiled_payload(&payload).unwrap();
        let packed = zstd::stream::encode_all(&raw[..], 1).unwrap();
        let mut exe = b"BASE-LAUNCHER".to_vec();
        exe.extend_from_slice(&packed);
        exe.extend((packed.len() as u64).to_le_bytes());
        exe.push(1);
        exe.extend_from_slice(COMPILED_MAGIC);
        let parsed = parse_compiled(&exe).unwrap().expect("应解析出字节码载荷");
        assert_eq!(parsed.entry, "start/main.n");
        assert_eq!(parsed.dic, payload.dic);
        assert_eq!(parsed.libs, payload.libs);
        assert_eq!(parsed.resources.len(), 1);
        assert_eq!(parsed.resources[0].name, "start/资源/数据.txt");
        assert_eq!(strip_known_tail(&exe), b"BASE-LAUNCHER");
    }

    /// 解释器模式包体可被既有尾部包解析器读出。
    #[test]
    fn interpreter_bundle_roundtrip() {
        let files = vec![
            ("pkg/演示库/main.n".to_string(), b"main".to_vec()),
            ("start/main.n".to_string(), b"start".to_vec()),
        ];
        let (packed, raw_total) = interpreter::encode_bundle(files, true).unwrap();
        assert!(raw_total > 0);
        let mut exe = b"LAUNCHER".to_vec();
        exe.extend_from_slice(&packed);
        exe.extend((packed.len() as u64).to_le_bytes());
        exe.push(1);
        exe.extend_from_slice(crate::bundle::MAGIC);
        let (_, entries) = crate::bundle::parse(&exe).unwrap().expect("应解析出尾部包");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["pkg/演示库/main.n", "start/main.n"]);
    }
}
