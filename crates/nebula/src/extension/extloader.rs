use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::base::error::{EngineError, Result};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::convert::any_to_string;
use crate::runtime::core::value::Value;

const IPC_MANIFEST_NAME: &str = "plugin.json";
const IPC_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct FuncInfo {
    pub name: String,
    pub l: String,
}

pub(crate) trait NativeLib: Send + Sync {
    fn init(&mut self) -> Result<()>;
    fn close(&mut self) -> Result<()>;
    fn count(&self) -> i32;
    fn name(&self, index: i32) -> String;
    fn l(&self, index: i32) -> String;
    fn call(&mut self, name: &str, args: &[String]) -> Result<String>;
    /// 显式加载路径是否只是同目录辅助库（宿主进程探测结果）。
    fn is_helper(&self) -> bool {
        false
    }
}

pub struct Lib {
    name: String,
    native: Mutex<Option<Box<dyn NativeLib>>>,
    funcs: Vec<FuncInfo>,
    call_mu: Mutex<()>,
}

impl Lib {
    /// 调用扩展中的函数，返回其执行结果；对单个扩展串行加锁。
    fn call(&self, func_name: &str, args: Vec<String>) -> Result<String> {
        let _guard = self.call_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = self.native.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(native) => native.call(func_name, &args),
            None => Err(EngineError::new(format!("扩展 {} 已关闭", self.name))),
        }
    }

    /// 关闭扩展并释放动态库：持调用锁等待在飞调用结束，再取走原生后端。
    fn close(&self) -> Result<()> {
        let _guard = self.call_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = self.native.lock().unwrap_or_else(|e| e.into_inner());
        match guard.take() {
            Some(mut native) => native.close(),
            None => Ok(()),
        }
    }
}

/// 已加载扩展表：(库名, 扩展名) -> 扩展。
#[allow(clippy::type_complexity)]
fn libs() -> &'static Mutex<HashMap<(String, String), Arc<Lib>>> {
    static LIBS: OnceLock<Mutex<HashMap<(String, String), Arc<Lib>>>> = OnceLock::new();
    LIBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 输出一条错误日志。
fn log_error(msg: &str) {
    eprintln!("{}", msg);
}

/// 加载某个库的私有扩展（<库目录>/扩展/），函数注册为 owner = 库名。
pub fn load_for_lib(lib: &str, lib_dir: &Path) -> Result<()> {
    let ext_dir = lib_dir.join(crate::base::paths::EXT_DIR_NAME);
    if !ext_dir.is_dir() {
        return Ok(());
    }
    if libs().lock().unwrap().keys().any(|(owner, _)| owner == lib) {
        return Ok(());
    }
    // v2 旁签里列出的依赖文件是同目录辅助库，不当作扩展加载。
    let deps = signed_dependency_names(&ext_dir);
    let names: Vec<String> = scan_dir(&ext_dir)?
        .into_iter()
        .filter(|name| !deps.contains(name))
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    // 原生扩展会执行宿主权限下的机器码，能力策略开启时按 code.load 校验扩展目录。
    crate::security::capability::check(
        crate::security::capability::Cap::CodeLoad,
        &ext_dir.to_string_lossy(),
        "加载扩展",
    )?;

    let mut loaded: Vec<(String, Arc<Lib>)> = Vec::new();
    let mut func_names: HashSet<String> = HashSet::new();
    for name in names {
        match load(&ext_dir.join(&name), lib, lib_dir) {
            Ok(Some(ext)) => {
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
            Ok(None) => {}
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
        libs().lock().unwrap().insert((lib.to_string(), name), ext);
    }
    Ok(())
}

/// 关闭某个库的全部扩展，并注销其私有函数。
pub fn close_lib(lib: &str) {
    // 先注销私有函数：新调用立刻找不到入口，再串行等待在飞调用结束后关库。
    crate::builtins::unregister_owner(lib);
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
    for owner in owners {
        crate::builtins::unregister_owner(&owner);
    }
    for lib in list {
        if let Err(e) = lib.close() {
            log_error(&format!("关闭扩展 {} 失败：{}", lib.name, e));
        }
    }
}

/// 加载指定扩展路径：目录走独立进程后端；文件默认走进程内后端，EXT_HOST 时走宿主进程。
/// 返回 `Ok(None)` 表示该文件是同目录辅助库（没有任何 `ext_*` 导出），不作为扩展注册。
fn load(path: &Path, lib_name: &str, lib_dir: &Path) -> Result<Option<Arc<Lib>>> {
    let meta = std::fs::metadata(path)?;
    let mut native: Box<dyn NativeLib> = if meta.is_dir() {
        // plugin.json 后端本来就是独立进程，不进入 DLL 宿主分支。
        open_ipc(path, lib_name, lib_dir)?
    } else if crate::extension::ext_host::enabled() {
        // 默认关闭；启用后只走宿主，任何失败都不回退到进程内 dlopen。
        Box::new(crate::extension::ext_host::HostNative::new(path, lib_name, lib_dir)?)
    } else {
        let verified =
            crate::security::extsign::verify_native_extension(path, lib_dir).map_err(EngineError::new)?;
        // 已验签：只从内容寻址的封存目录加载主文件，原始扩展目录不再直接 dlopen；
        // 未签名放行（EXT_ALLOW_UNSIGNED）时保持旧路径，也不封存。
        let load_path = if verified.unsigned {
            path.to_path_buf()
        } else {
            crate::security::extsign::seal_extension(path, &verified, &crate::security::extsign::seal_root())
                .map_err(EngineError::new)?
        };
        match open_native_kind(&load_path)? {
            Opened::NotExtension => return Ok(None),
            Opened::Extension(n) => n,
        }
    };
    if let Err(e) = native.init() {
        let _ = native.close();
        return Err(e);
    }
    if native.is_helper() {
        let _ = native.close();
        return Ok(None);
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
    Ok(Some(Arc::new(Lib {
        name,
        native: Mutex::new(Some(native)),
        funcs,
        call_mu: Mutex::new(()),
    })))
}

/// 把某个扩展的全部函数注册为该库的私有函数。
fn register_lib(owner: &str, lib: &Arc<Lib>) {
    for f in &lib.funcs {
        let lib_ref = Arc::clone(lib);
        let fname = f.name.clone();
        let func = move |d: &mut DicInputs| -> Result<Value> {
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
        let (l, unlimited) = crate::runtime::core::inputs::parse_rule(&f.l);
        crate::builtins::register_owned(owner, &f.name, l, unlimited, func);
    }
}

/// 扫描扩展目录，返回扩展条目名列表：平台支持的动态库文件，以及内含 plugin.json 的子目录。目录不存在时返回空列表（不是错误）。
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

/// 收集扩展目录里 v2 旁签声明、但自身没有旁签的依赖文件名：这些是辅助库，不按扩展加载。
fn signed_dependency_names(dir: &Path) -> HashSet<String> {
    let mut mains: HashSet<String> = HashSet::new();
    let mut listed: HashSet<String> = HashSet::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return HashSet::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(main) = name.strip_suffix(".sig") else {
            continue;
        };
        if !is_ext_file(main) || !is_file(&dir.join(main)) {
            continue;
        }
        mains.insert(main.to_string());
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(files) = v.get("files").and_then(|f| f.as_array()) else {
            continue;
        };
        for f in files {
            if let Some(path) = f.get("path").and_then(|p| p.as_str()) {
                if is_ext_file(path) {
                    listed.insert(path.to_string());
                }
            }
        }
    }
    listed.retain(|name| !mains.contains(name));
    listed
}

/// 判断是否为当前平台支持的扩展动态库文件。
fn is_ext_file(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if cfg!(windows) {
        ext == "dll"
    } else if cfg!(target_os = "macos") {
        ext == "so" || ext == "dylib"
    } else {
        ext == "so"
    }
}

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

const EXT_SYMBOLS: [&str; 6] = [
    "ext_init", "ext_close", "ext_count", "ext_name", "ext_l", "ext_call",
];

struct InProcLib {
    _lib: libloading::Library,
    /// Unix 下预加载的同目录辅助库句柄：保持引用，避免主扩展依赖被提前卸载。
    _helpers: Vec<libloading::Library>,
    ext_init: ExtInit,
    ext_close: ExtClose,
    ext_count: ExtCount,
    ext_name: ExtName,
    ext_l: ExtL,
    ext_call: ExtCall,
}

/// 将进程原生标准输出重定向到日志管道。
#[cfg(windows)]
fn redirect_native_stdout() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut core::ffi::c_void) -> i32;
    }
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

/// 打开动态库后的分类：完整扩展，或同目录辅助库（没有任何 `ext_*` 导出）。
pub(crate) enum Opened {
    Extension(Box<dyn NativeLib>),
    NotExtension,
}

/// 加载动态库、区分辅助库并解析固定导出符号。
pub(crate) fn open_native_kind(path: &Path) -> Result<Opened> {
    redirect_native_stdout();
    let helpers = preload_sibling_helpers(path);
    let lib = unsafe { load_library(path) }.map_err(|e| load_failure(path, &e))?;
    let present: Vec<bool> = EXT_SYMBOLS
        .iter()
        .map(|name| unsafe { has_symbol(&lib, name) })
        .collect();
    let found = present.iter().filter(|&&p| p).count();
    if found == 0 {
        // 没有任何 ext_* 导出：视为同目录依赖库，不作为扩展加载。
        return Ok(Opened::NotExtension);
    }
    if found < EXT_SYMBOLS.len() {
        let missing: Vec<&str> = EXT_SYMBOLS
            .iter()
            .zip(&present)
            .filter(|(_, &p)| !p)
            .map(|(name, _)| *name)
            .collect();
        return Err(EngineError::new(format!(
            "找不到导出符号：{}",
            missing.join("、")
        )));
    }
    unsafe {
        let ext_init: ExtInit = get_symbol(&lib, "ext_init")?;
        let ext_close: ExtClose = get_symbol(&lib, "ext_close")?;
        let ext_count: ExtCount = get_symbol(&lib, "ext_count")?;
        let ext_name: ExtName = get_symbol(&lib, "ext_name")?;
        let ext_l: ExtL = get_symbol(&lib, "ext_l")?;
        let ext_call: ExtCall = get_symbol(&lib, "ext_call")?;
        Ok(Opened::Extension(Box::new(InProcLib {
            _lib: lib,
            _helpers: helpers,
            ext_init,
            ext_close,
            ext_count,
            ext_name,
            ext_l,
            ext_call,
        })))
    }
}

/// 打开动态库：Windows 用绝对路径 + `LOAD_WITH_ALTERED_SEARCH_PATH`，
/// 让依赖库优先在同一扩展目录（原始目录或封存目录）查找。
#[cfg(windows)]
unsafe fn load_library(path: &Path) -> std::result::Result<libloading::Library, libloading::Error> {
    use libloading::os::windows::{Library as OsLib, LOAD_WITH_ALTERED_SEARCH_PATH};
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    OsLib::load_with_flags(&abs, LOAD_WITH_ALTERED_SEARCH_PATH).map(Into::into)
}

#[cfg(not(windows))]
unsafe fn load_library(path: &Path) -> std::result::Result<libloading::Library, libloading::Error> {
    libloading::Library::new(path)
}

/// Unix 下加载扩展前把同目录辅助库以 `RTLD_GLOBAL` 预加载，
/// 使主扩展的 `DT_NEEDED` 能按 SONAME 命中；失败静默忽略。
#[cfg(unix)]
fn preload_sibling_helpers(path: &Path) -> Vec<libloading::Library> {
    use libloading::os::unix::{Library as OsLib, RTLD_GLOBAL, RTLD_LAZY, RTLD_LOCAL};
    let mut keep = Vec::new();
    let Some(dir) = path.parent() else {
        return keep;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return keep;
    };
    let mut siblings: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p != path
                && p.is_file()
                && p.file_name()
                    .map(|n| is_ext_file(&n.to_string_lossy()))
                    .unwrap_or(false)
        })
        .collect();
    siblings.sort();
    for sib in siblings {
        let Ok(probe) = (unsafe { OsLib::open(Some(sib.as_path()), RTLD_LAZY | RTLD_LOCAL) })
        else {
            continue;
        };
        let is_ext = unsafe { probe.get::<*const c_void>(b"ext_init\0").is_ok() };
        if is_ext {
            continue;
        }
        drop(probe);
        if let Ok(global) = unsafe { OsLib::open(Some(sib.as_path()), RTLD_LAZY | RTLD_GLOBAL) } {
            keep.push(global.into());
        }
    }
    keep
}

#[cfg(not(unix))]
fn preload_sibling_helpers(_path: &Path) -> Vec<libloading::Library> {
    Vec::new()
}

/// 动态库加载失败时附带系统错误原因（Windows 的 GetLastError / Unix 的 dlerror）。
fn load_failure(path: &Path, e: &libloading::Error) -> EngineError {
    use std::error::Error as _;
    let detail = match e.source() {
        Some(src) => format!("{e}：{src}"),
        None => e.to_string(),
    };
    EngineError::new(format!("加载 {} 失败：{}", path.display(), detail))
}

/// 判断动态库是否导出了指定符号。
unsafe fn has_symbol(lib: &libloading::Library, name: &str) -> bool {
    let key = format!("{name}\0");
    lib.get::<*const c_void>(key.as_bytes()).is_ok()
}

/// 解析指定导出符号；缺失时返回带符号名的错误。
unsafe fn get_symbol<T: Copy>(lib: &libloading::Library, name: &str) -> Result<T> {
    let key = format!("{name}\0");
    lib.get::<T>(key.as_bytes())
        .map(|sym| *sym)
        .map_err(|_| EngineError::new(format!("找不到导出符号：{name}")))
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

#[derive(Deserialize)]
struct PluginManifest {
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    command: String,
    #[serde(default)]
    port: i32,
    #[serde(default)]
    timeout: i64,
}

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

#[derive(Deserialize)]
struct IpcFunc {
    name: String,
    #[serde(default)]
    l: String,
}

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

/// 读取扩展目录下的 plugin.json，返回尚未启动的独立进程扩展句柄； 端口在此处分配一次并写回清单。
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

/// 读取并解析扩展目录下的 plugin.json。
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
    let path = crate::base::config::runtime_env("PATH", crate::base::config::DEFAULT_PATH);
    let exts = crate::base::config::ext_pathex();
    for dir in std::env::split_paths(std::ffi::OsStr::new(&path)) {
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

    /// 依据清单启动扩展进程，并通过命令行参数下发监听端口与库上下文。
    fn start(&mut self) -> Result<()> {
        let exe = resolve_command(&self.dir, &self.manifest.command)?;
        let mut cmd = Command::new(&exe);
        cmd.args(&self.manifest.args);
        cmd.current_dir(&self.dir);
        cmd.arg("--nebula-plugin-port")
            .arg(self.manifest.port.to_string());
        cmd.arg("--nebula-lib-name").arg(&self.lib_name);
        cmd.arg("--nebula-lib-dir")
            .arg(self.lib_dir.to_string_lossy().into_owned());
        cmd.envs(&self.manifest.env);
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
