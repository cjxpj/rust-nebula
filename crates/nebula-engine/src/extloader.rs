//! 库私有原生扩展加载（Windows `.dll` / 其它平台 `.so`）。
//!
//! 扩展以固定 C ABI 导出符号（`ext_init`/`ext_close`/`ext_count`/`ext_name`/`ext_l`/`ext_call`），
//! 服务端据此枚举其函数列表并注册为**该库私有**的字典函数（`funcs::register_owned`），
//! 只有 owner 相同的调用方可用 `$函数名 参数$` 调用。
//!
//! 目录约定：`<全局 pkg>/<库名>/扩展/`，由库在首次进入运行时加载；不再有全局
//! `private/plugins` 扫描。
//!
//! 两种后端：
//!   - 动态库文件（`.dll`/`.so`）走进程内后端（`libloading` 加载）；
//!   - 含 `plugin.json` 的目录走独立进程后端：启动扩展进程，经本地 TCP 交换
//!     「换行分隔的 JSON」消息（每行一条）。端口经环境变量 `NEBULA_PLUGIN_PORT` 注入，
//!     库名 / 库目录经 `NEBULA_LIB_NAME` / `NEBULA_LIB_DIR` 注入。

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, CStr, CString};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::util::any_to_string;
use crate::value::Value;

/// 独立进程扩展的清单文件名。
const IPC_MANIFEST_NAME: &str = "plugin.json";
/// 启动扩展后等待其监听端口的超时。
const IPC_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// 握手（取函数列表）的超时。
const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// 扩展声明的一个字典函数。
#[derive(Clone, Debug)]
pub struct FuncInfo {
    pub name: String,
    pub l: String,
}

// ===================== 平台后端抽象 =====================

/// 动态库句柄抽象，由各平台后端实现。
trait NativeLib: Send + Sync {
    fn init(&mut self) -> Result<()>;
    fn close(&mut self) -> Result<()>;
    fn count(&self) -> i32;
    fn name(&self, index: i32) -> String;
    fn l(&self, index: i32) -> String;
    fn call(&mut self, name: &str, args: &[String]) -> Result<String>;
}

/// 一个已加载的扩展。
pub struct Lib {
    /// 扩展名（文件名 / 目录名），仅用于日志。
    name: String,
    native: Mutex<Box<dyn NativeLib>>,
    funcs: Vec<FuncInfo>,
    /// 保证单个扩展的调用串行执行：进程内 C 扩展使用静态返回缓冲区，
    /// 独立进程后端亦为「一次一个请求」的协议，二者都要求串行调用。
    call_mu: Mutex<()>,
}

impl Lib {
    /// 调用扩展中的函数，返回其执行结果；对单个扩展串行加锁。
    fn call(&self, func_name: &str, args: Vec<String>) -> Result<String> {
        let _guard = self.call_mu.lock().unwrap();
        self.native.lock().unwrap().call(func_name, &args)
    }

    /// 关闭扩展并释放动态库。
    fn close(&self) -> Result<()> {
        self.native.lock().unwrap().close()
    }
}

/// 已加载扩展表：`(库名, 扩展名) -> 扩展`。
fn libs() -> &'static Mutex<HashMap<(String, String), Arc<Lib>>> {
    static LIBS: OnceLock<Mutex<HashMap<(String, String), Arc<Lib>>>> = OnceLock::new();
    LIBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 输出一条错误日志。
fn log_error(msg: &str) {
    eprintln!("{}", msg);
}

// ===================== 对外 API =====================

/// 加载某个库的私有扩展（`<库目录>/扩展/`），函数注册为 `owner = 库名`。
///
/// 目录不存在或为空时返回 `Ok(())`；同一库重复调用幂等。任一扩展加载失败或同库函数重名时，
/// 关闭本次已加载的扩展并返回错误，不注册任何函数。
pub fn load_for_lib(lib: &str, lib_dir: &Path) -> Result<()> {
    let ext_dir = lib_dir.join(crate::layout::EXT_DIR_NAME);
    if !ext_dir.is_dir() {
        return Ok(());
    }
    if libs()
        .lock()
        .unwrap()
        .keys()
        .any(|(owner, _)| owner == lib)
    {
        return Ok(());
    }
    let names = scan_dir(&ext_dir)?;
    if names.is_empty() {
        return Ok(());
    }

    let mut loaded: Vec<(String, Arc<Lib>)> = Vec::new();
    let mut func_names: HashSet<String> = HashSet::new();
    for name in names {
        match load(&ext_dir.join(&name), lib, lib_dir) {
            Ok(ext) => {
                for f in &ext.funcs {
                    if !func_names.insert(f.name.clone()) {
                        for (_, old) in loaded.drain(..) {
                            let _ = old.close();
                        }
                        let _ = ext.close();
                        return Err(EngineError::new(format!(
                            "库 `{}` 的扩展函数重名：{}",
                            lib, f.name
                        )));
                    }
                }
                loaded.push((name, ext));
            }
            Err(e) => {
                for (_, old) in loaded.drain(..) {
                    let _ = old.close();
                }
                return Err(EngineError::new(format!("加载扩展 {} 失败：{}", name, e)));
            }
        }
    }

    for (name, ext) in loaded {
        register_lib(lib, &ext);
        libs()
            .lock()
            .unwrap()
            .insert((lib.to_string(), name), ext);
    }
    Ok(())
}

/// 关闭某个库的全部扩展，并注销其私有函数。
pub fn close_lib(lib: &str) {
    let list: Vec<Arc<Lib>> = {
        let mut guard = libs().lock().unwrap();
        let keys: Vec<(String, String)> = guard
            .keys()
            .filter(|(owner, _)| owner == lib)
            .cloned()
            .collect();
        keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
    };
    for ext in list {
        if let Err(e) = ext.close() {
            log_error(&format!("关闭扩展 {} 失败：{}", ext.name, e));
        }
    }
    crate::funcs::unregister_owner(lib);
}

/// 关闭全部扩展并释放动态库。程序退出时调用一次。
pub fn close_all() {
    let (list, owners) = {
        let mut guard = libs().lock().unwrap();
        let owners: HashSet<String> = guard.keys().map(|(owner, _)| owner.clone()).collect();
        let list: Vec<Arc<Lib>> = guard.values().cloned().collect();
        guard.clear();
        (list, owners)
    };
    for lib in list {
        if let Err(e) = lib.close() {
            log_error(&format!("关闭扩展 {} 失败：{}", lib.name, e));
        }
    }
    for owner in owners {
        crate::funcs::unregister_owner(&owner);
    }
}

/// 已加载扩展列表：`(库名, 扩展名, 函数列表)`，按库名 / 扩展名排序。
pub fn list_loaded() -> Vec<(String, String, Vec<(String, String)>)> {
    let guard = libs().lock().unwrap();
    let mut v: Vec<(String, String, Vec<(String, String)>)> = guard
        .iter()
        .map(|((owner, ext), lib)| {
            let funcs = lib
                .funcs
                .iter()
                .map(|f| (f.name.clone(), f.l.clone()))
                .collect();
            (owner.clone(), ext.clone(), funcs)
        })
        .collect();
    v.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
    v
}

/// 某个库已加载的扩展：`(扩展名, 函数列表)`。
pub fn list_loaded_for(lib: &str) -> Vec<(String, Vec<(String, String)>)> {
    list_loaded()
        .into_iter()
        .filter(|(owner, _, _)| owner == lib)
        .map(|(_, ext, funcs)| (ext, funcs))
        .collect()
}

// ===================== 加载与扫描 =====================

/// 加载指定扩展路径：目录走独立进程后端，文件走进程内后端。
fn load(path: &Path, lib_name: &str, lib_dir: &Path) -> Result<Arc<Lib>> {
    let meta = std::fs::metadata(path)?;
    let mut native: Box<dyn NativeLib> = if meta.is_dir() {
        open_ipc(path, lib_name, lib_dir)?
    } else {
        open_native(path)?
    };
    if let Err(e) = native.init() {
        let _ = native.close();
        return Err(e);
    }
    let cnt = native.count();
    if cnt < 0 {
        let _ = native.close();
        return Err(EngineError::new(format!("扩展返回非法函数数量 {}", cnt)));
    }
    let mut funcs = Vec::with_capacity(cnt as usize);
    for i in 0..cnt {
        funcs.push(FuncInfo {
            name: native.name(i),
            l: native.l(i),
        });
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Arc::new(Lib {
        name,
        native: Mutex::new(native),
        funcs,
        call_mu: Mutex::new(()),
    }))
}

/// 把某个扩展的全部函数注册为该库的私有函数。
fn register_lib(owner: &str, lib: &Arc<Lib>) {
    for f in &lib.funcs {
        let lib_ref = Arc::clone(lib);
        let fname = f.name.clone();
        let func = move |d: &mut DicInputs| -> Result<Value> {
            // 取入参列表 [1..]（跳过函数名）转字符串传给扩展。
            let mut args: Vec<String> = Vec::new();
            if d.inputs.list.len() > 1 {
                args.reserve(d.inputs.list.len() - 1);
                for v in &d.inputs.list[1..] {
                    args.push(any_to_string(v));
                }
            }
            let r = lib_ref.call(&fname, args)?;
            Ok(Value::Str(r))
        };
        // 扩展清单里的 `l` 仍是字符串，注册前解析成「最多参数个数 + 无上限开关」。
        let (l, unlimited) = crate::inputs::parse_rule(&f.l);
        crate::funcs::register_owned(owner, &f.name, l, unlimited, func);
    }
}

/// 扫描扩展目录，返回扩展条目名列表：平台支持的动态库文件，以及内含
/// `plugin.json` 的子目录。目录不存在时返回空列表（不是错误）。
fn scan_dir(dir: &Path) -> Result<Vec<String>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if file_type.is_dir() {
            if is_file(&dir.join(&name).join(IPC_MANIFEST_NAME)) {
                names.push(name);
            }
            continue;
        }
        if is_ext_file(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// 判断路径是否存在且为普通文件。
fn is_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| !m.is_dir())
        .unwrap_or(false)
}

/// 判断是否为当前平台支持的扩展动态库文件。
fn is_ext_file(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if cfg!(windows) {
        ext == "dll"
    } else {
        ext == "so"
    }
}

// ===================== 进程内后端（动态库） =====================

// 扩展导出的固定 C ABI 符号签名：
//   int  ext_init(void);
//   void ext_close(void);
//   int  ext_count(void);
//   char* ext_name(int index);
//   char* ext_l(int index);
//   char* ext_call(char* name, char** args, int argc, char** err);
type ExtInit = unsafe extern "C" fn() -> c_int;
type ExtClose = unsafe extern "C" fn();
type ExtCount = unsafe extern "C" fn() -> c_int;
type ExtName = unsafe extern "C" fn(c_int) -> *const c_char;
type ExtL = unsafe extern "C" fn(c_int) -> *const c_char;
type ExtCall = unsafe extern "C" fn(
    *const c_char,
    *const *const c_char,
    c_int,
    *mut *const c_char,
) -> *const c_char;

/// 进程内动态库句柄。
struct InProcLib {
    /// 持有动态库句柄，保证函数指针在其生命周期内有效（最后一个引用释放时卸载）。
    _lib: libloading::Library,
    ext_init: ExtInit,
    ext_close: ExtClose,
    ext_count: ExtCount,
    ext_name: ExtName,
    ext_l: ExtL,
    ext_call: ExtCall,
}

/// 将进程原生标准输出重定向到日志管道。
///
/// Windows 下调用 `SetStdHandle(STD_OUTPUT_HANDLE, 当前stdout句柄)`，使扩展动态库
/// 内 CRT 的 `printf` 输出与宿主 stdout 进入同一管道（用裸 FFI，不引入额外依赖）。
#[cfg(windows)]
fn redirect_native_stdout() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut core::ffi::c_void) -> i32;
    }
    // STD_OUTPUT_HANDLE = (DWORD)-11
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if !h.is_null() {
            SetStdHandle(STD_OUTPUT_HANDLE, h);
        }
    }
}

#[cfg(not(windows))]
fn redirect_native_stdout() {}

/// 加载动态库并解析固定导出符号。
fn open_native(path: &Path) -> Result<Box<dyn NativeLib>> {
    redirect_native_stdout();
    unsafe {
        let lib = libloading::Library::new(path)
            .map_err(|e| EngineError::new(format!("加载 {} 失败：{}", path.display(), e)))?;
        let ext_init: ExtInit = *lib.get(b"ext_init\0").map_err(sym_err)?;
        let ext_close: ExtClose = *lib.get(b"ext_close\0").map_err(sym_err)?;
        let ext_count: ExtCount = *lib.get(b"ext_count\0").map_err(sym_err)?;
        let ext_name: ExtName = *lib.get(b"ext_name\0").map_err(sym_err)?;
        let ext_l: ExtL = *lib.get(b"ext_l\0").map_err(sym_err)?;
        let ext_call: ExtCall = *lib.get(b"ext_call\0").map_err(sym_err)?;
        Ok(Box::new(InProcLib {
            _lib: lib,
            ext_init,
            ext_close,
            ext_count,
            ext_name,
            ext_l,
            ext_call,
        }))
    }
}

/// 导出符号缺失时的统一错误。
fn sym_err(e: libloading::Error) -> EngineError {
    EngineError::new(format!("找不到导出符号：{}", e))
}

impl NativeLib for InProcLib {
    fn init(&mut self) -> Result<()> {
        let r = unsafe { (self.ext_init)() };
        if r != 0 {
            return Err(EngineError::new(format!("扩展初始化失败（返回 {}）", r)));
        }
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        unsafe { (self.ext_close)() };
        Ok(())
    }

    fn count(&self) -> i32 {
        unsafe { (self.ext_count)() }
    }

    fn name(&self, index: i32) -> String {
        let p = unsafe { (self.ext_name)(index) };
        cstr_to_string(p)
    }

    fn l(&self, index: i32) -> String {
        let p = unsafe { (self.ext_l)(index) };
        cstr_to_string(p)
    }

    fn call(&mut self, name: &str, args: &[String]) -> Result<String> {
        let c_name = CString::new(name).map_err(|_| EngineError::new("函数名含非法空字节"))?;
        let mut c_args: Vec<CString> = Vec::with_capacity(args.len());
        for a in args {
            c_args
                .push(CString::new(a.as_str()).map_err(|_| EngineError::new("参数含非法空字节"))?);
        }
        let arg_ptrs: Vec<*const c_char> = c_args.iter().map(|c| c.as_ptr()).collect();
        let args_ptr: *const *const c_char = if arg_ptrs.is_empty() {
            std::ptr::null()
        } else {
            arg_ptrs.as_ptr()
        };

        let mut err_ptr: *const c_char = std::ptr::null();
        let r = unsafe {
            (self.ext_call)(c_name.as_ptr(), args_ptr, args.len() as c_int, &mut err_ptr)
        };
        if !err_ptr.is_null() {
            return Err(EngineError::new(cstr_to_string(err_ptr)));
        }
        // 返回字符串由扩展以静态缓冲区持有，此处仅复制。
        if r.is_null() {
            return Ok(String::new());
        }
        Ok(cstr_to_string(r))
    }
}

/// 把 C 字符串（UTF-8）复制为 Rust 字符串；空指针返回空串。
fn cstr_to_string(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

// ===================== 独立进程后端（IPC） =====================

/// 独立进程扩展清单（`<全局 pkg>/<库名>/扩展/<目录>/plugin.json`）。
#[derive(Deserialize)]
struct PluginManifest {
    /// 启动参数（可选）。
    #[serde(default)]
    args: Vec<String>,
    /// 附加环境变量（可选）。
    #[serde(default)]
    env: HashMap<String, String>,
    /// 可执行文件或解释器（必填；相对路径优先相对插件目录）。
    command: String,
    /// 固定监听端口，0 表示由主程序自动分配（可选）。
    #[serde(default)]
    port: i32,
    /// 单次调用超时（毫秒），0 表示不限制（可选）。
    #[serde(default)]
    timeout: i64,
}

/// 主程序发往扩展的请求。
#[derive(Serialize)]
struct IpcRequest {
    id: i32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "fn", skip_serializing_if = "Option::is_none")]
    func: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Vec<String>>,
}

impl IpcRequest {
    fn new(kind: &str, func: Option<String>, args: Option<Vec<String>>) -> IpcRequest {
        IpcRequest {
            id: 0,
            kind: kind.to_string(),
            func,
            args,
        }
    }
}

/// 扩展声明的字典函数。
#[derive(Deserialize)]
struct IpcFunc {
    name: String,
    #[serde(default)]
    l: String,
}

/// 扩展返回给主程序的响应。
#[derive(Deserialize)]
struct IpcResponse {
    id: i32,
    #[serde(default)]
    funcs: Option<Vec<IpcFunc>>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// 独立进程扩展句柄。
struct IpcLib {
    dir: PathBuf,
    lib_name: String,
    lib_dir: PathBuf,
    manifest: PluginManifest,
    child: Option<Child>,
    conn: Option<BufReader<TcpStream>>,
    funcs: Vec<IpcFunc>,
    timeout: Option<Duration>,
    next_id: i32,
    closed: bool,
}

/// 读取扩展目录下的 `plugin.json`，返回尚未启动的独立进程扩展句柄；
/// 端口在此处分配一次并写回清单。
fn open_ipc(dir: &Path, lib_name: &str, lib_dir: &Path) -> Result<Box<dyn NativeLib>> {
    let mut manifest = load_manifest(dir)?;
    if manifest.port <= 0 {
        manifest.port =
            alloc_port().map_err(|e| EngineError::new(format!("分配扩展端口失败：{}", e)))?;
    }
    let timeout = if manifest.timeout > 0 {
        Some(Duration::from_millis(manifest.timeout as u64))
    } else {
        None
    };
    Ok(Box::new(IpcLib {
        dir: dir.to_path_buf(),
        lib_name: lib_name.to_string(),
        lib_dir: lib_dir.to_path_buf(),
        manifest,
        child: None,
        conn: None,
        funcs: Vec::new(),
        timeout,
        next_id: 0,
        closed: false,
    }))
}

/// 读取并解析扩展目录下的 `plugin.json`。
fn load_manifest(dir: &Path) -> Result<PluginManifest> {
    let path = dir.join(IPC_MANIFEST_NAME);
    let data = std::fs::read(&path)
        .map_err(|e| EngineError::new(format!("读取 {} 失败：{}", IPC_MANIFEST_NAME, e)))?;
    let m: PluginManifest = serde_json::from_slice(&data)
        .map_err(|e| EngineError::new(format!("解析 {} 失败：{}", IPC_MANIFEST_NAME, e)))?;
    if m.command.is_empty() {
        return Err(EngineError::new(format!(
            "{} 缺少 command 字段",
            IPC_MANIFEST_NAME
        )));
    }
    Ok(m)
}

/// 让操作系统分配一个空闲的本地 TCP 端口。
fn alloc_port() -> std::io::Result<i32> {
    let ln = TcpListener::bind("127.0.0.1:0")?;
    let port = ln.local_addr()?.port() as i32;
    drop(ln);
    Ok(port)
}

/// 解析可执行文件路径：绝对路径原样使用；否则优先相对插件目录查找，找不到再回退到 PATH。
fn resolve_command(dir: &Path, command: &str) -> Result<PathBuf> {
    let p = Path::new(command);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let cand = dir.join(command);
    if is_file(&cand) {
        return Ok(cand);
    }
    if let Some(found) = lookup_path(command) {
        return Ok(found);
    }
    Err(EngineError::new(format!("找不到可执行文件 {}", command)))
}

/// 在 PATH 中查找可执行文件。
fn lookup_path(command: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .map(|p| p.split(';').map(|s| s.to_string()).collect())
            .unwrap_or_else(|_| {
                vec![
                    ".EXE".to_string(),
                    ".CMD".to_string(),
                    ".BAT".to_string(),
                    ".COM".to_string(),
                ]
            })
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(command);
        if cand.is_file() {
            return Some(cand);
        }
        if cfg!(windows) && Path::new(command).extension().is_none() {
            for ext in &exts {
                let c = dir.join(format!("{}{}", command, ext));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

impl IpcLib {
    /// 启动扩展进程、连接其端口并完成函数列表握手。
    fn do_init(&mut self) -> Result<()> {
        self.start()?;
        let stream = self.dial()?;
        self.conn = Some(BufReader::new(stream));
        let funcs = self.list()?;
        self.funcs = funcs;
        Ok(())
    }

    /// 依据清单启动扩展进程，并通过 `NEBULA_PLUGIN_PORT` 注入监听端口。
    fn start(&mut self) -> Result<()> {
        let exe = resolve_command(&self.dir, &self.manifest.command)?;
        let mut cmd = Command::new(&exe);
        cmd.args(&self.manifest.args);
        cmd.current_dir(&self.dir);
        cmd.env("NEBULA_PLUGIN_PORT", self.manifest.port.to_string());
        cmd.env("NEBULA_LIB_NAME", self.lib_name.clone());
        cmd.env("NEBULA_LIB_DIR", self.lib_dir.to_string_lossy().into_owned());
        cmd.envs(&self.manifest.env);
        // stdout/stderr 默认继承，与主程序日志管道共用。
        let child = cmd
            .spawn()
            .map_err(|e| EngineError::new(format!("启动扩展进程失败：{}", e)))?;
        self.child = Some(child);
        Ok(())
    }

    /// 在超时内重试连接扩展端口；进程提前退出时立即返回错误。
    fn dial(&mut self) -> Result<TcpStream> {
        let addr: std::net::SocketAddr = format!("127.0.0.1:{}", self.manifest.port)
            .parse()
            .map_err(|e| EngineError::new(format!("解析扩展端口失败：{}", e)))?;
        let deadline = Instant::now() + IPC_DIAL_TIMEOUT;
        loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
                Ok(c) => return Ok(c),
                Err(e) => {
                    if let Some(child) = self.child.as_mut() {
                        if let Ok(Some(status)) = child.try_wait() {
                            return Err(EngineError::new(format!("扩展进程已退出：{}", status)));
                        }
                    }
                    if Instant::now() > deadline {
                        return Err(EngineError::new(format!("连接扩展端口超时：{}", e)));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    /// 握手：向扩展索取其注册的函数列表。
    fn list(&mut self) -> Result<Vec<IpcFunc>> {
        let saved = self.timeout;
        if saved.is_none() {
            self.timeout = Some(IPC_HANDSHAKE_TIMEOUT);
        }
        let resp = self.round_trip(IpcRequest::new("list", None, None));
        self.timeout = saved;
        let resp = resp?;
        if let Some(err) = &resp.error {
            if !err.is_empty() {
                return Err(EngineError::new(err.clone()));
            }
        }
        Ok(resp.funcs.unwrap_or_default())
    }

    /// 关闭扩展：先发 close 消息、关闭连接；若未在宽限期内退出则强制结束进程。
    fn do_close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;

        if let Some(mut conn) = self.conn.take() {
            let grace = Duration::from_millis(500);
            let _ = conn.get_ref().set_write_timeout(Some(grace));
            let _ = conn.get_ref().set_read_timeout(Some(grace));
            if let Ok(data) = serde_json::to_vec(&IpcRequest::new("close", None, None)) {
                let mut buf = data;
                buf.push(b'\n');
                let _ = conn.get_mut().write_all(&buf);
            }
            let _ = conn.get_mut().shutdown(Shutdown::Both);
        }

        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() > deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// 发送一条请求并读取对应 id 的响应。
    /// 发送与读取均受 timeout 约束（None 表示不限时）。
    fn round_trip(&mut self, mut req: IpcRequest) -> Result<IpcResponse> {
        if self.closed {
            return Err(EngineError::new("扩展进程已关闭"));
        }
        self.next_id += 1;
        req.id = self.next_id;

        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| EngineError::new("扩展连接未建立"))?;
        match self.timeout {
            Some(t) => {
                let _ = conn.get_ref().set_read_timeout(Some(t));
                let _ = conn.get_ref().set_write_timeout(Some(t));
            }
            None => {
                let _ = conn.get_ref().set_read_timeout(None);
                let _ = conn.get_ref().set_write_timeout(None);
            }
        }

        let mut data = serde_json::to_vec(&req)?;
        data.push(b'\n');
        conn.get_mut()
            .write_all(&data)
            .map_err(|e| EngineError::new(format!("发送请求失败：{}", e)))?;

        let mut line: Vec<u8> = Vec::new();
        conn.read_until(b'\n', &mut line)
            .map_err(|e| EngineError::new(format!("读取扩展响应失败：{}", e)))?;
        let resp: IpcResponse = serde_json::from_slice(&line)
            .map_err(|e| EngineError::new(format!("扩展响应不是合法 JSON：{}", e)))?;
        if resp.id != req.id {
            return Err(EngineError::new(format!(
                "扩展响应 id 不匹配（期望 {}，收到 {}）",
                req.id, resp.id
            )));
        }
        Ok(resp)
    }
}

impl NativeLib for IpcLib {
    fn init(&mut self) -> Result<()> {
        self.do_init()
    }

    fn close(&mut self) -> Result<()> {
        self.do_close()
    }

    fn count(&self) -> i32 {
        self.funcs.len() as i32
    }

    fn name(&self, index: i32) -> String {
        if index < 0 || index as usize >= self.funcs.len() {
            return String::new();
        }
        self.funcs[index as usize].name.clone()
    }

    fn l(&self, index: i32) -> String {
        if index < 0 || index as usize >= self.funcs.len() {
            return String::new();
        }
        self.funcs[index as usize].l.clone()
    }

    fn call(&mut self, name: &str, args: &[String]) -> Result<String> {
        let req_args = if args.is_empty() {
            None
        } else {
            Some(args.to_vec())
        };
        let resp = self.round_trip(IpcRequest::new("call", Some(name.to_string()), req_args))?;
        if let Some(err) = &resp.error {
            if !err.is_empty() {
                return Err(EngineError::new(err.clone()));
            }
        }
        Ok(resp.result.unwrap_or_default())
    }
}
