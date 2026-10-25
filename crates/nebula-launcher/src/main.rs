//! Nebula 单文件启动器。
//!
//! 职责：
//!   1. 从自身尾部读取运行时包（宿主库 + 插件 DLL），按内容指纹解压到用户缓存目录；
//!   2. `LoadLibrary` 宿主库 `nebula_host.dll`（引擎能力 + 核心插件装配），调用
//!      `NebulaHostCreate` / `NebulaHostRun`；
//!   3. 扫描 `<运行时>/plugins/*/plugin.json`，加载插件 DLL 并按依赖序 `init` / `start`。
//!
//! 引擎（`nebula.dll`）与 SDK / 单文件运行器不随启动器分发，属于独立的引擎包；
//! 开发时可用 `--runtime <目录>` 直接指向已准备好的运行时目录（不打单文件包）。

mod bundle;

use std::ffi::{c_char, c_int, CStr, CString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nebula_plugin_abi::NebulaHostApi;

type HostApiFn = unsafe extern "C" fn() -> *const NebulaHostApi;
type HostCreateFn = unsafe extern "C" fn(*const c_char) -> *mut c_char;
type HostRunFn = unsafe extern "C" fn() -> *mut c_char;
type HostStopFn = unsafe extern "C" fn() -> *mut c_char;
type HostServingFn = unsafe extern "C" fn() -> c_int;
type FreeStringFn = unsafe extern "C" fn(*mut c_char);

type PluginInfoFn = unsafe extern "C" fn() -> *const c_char;
type PluginInitFn = unsafe extern "C" fn(*const NebulaHostApi) -> c_int;
type PluginStartFn = unsafe extern "C" fn() -> c_int;
type PluginStopFn = unsafe extern "C" fn() -> c_int;

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("启动失败：{e}");
            1
        }
    };
    std::process::exit(code);
}

/// 命令行参数。
struct Cli {
    runtime: Option<PathBuf>,
    data: Option<PathBuf>,
    list: bool,
    debug: bool,
}

fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli {
        runtime: None,
        data: None,
        list: false,
        debug: false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--runtime" => {
                cli.runtime = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--runtime 缺少目录参数")?,
                ));
                i += 2;
            }
            "--data" => {
                cli.data = Some(PathBuf::from(args.get(i + 1).ok_or("--data 缺少目录参数")?));
                i += 2;
            }
            "--list" => {
                cli.list = true;
                i += 1;
            }
            "--debug" => {
                cli.debug = true;
                i += 1;
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}（--help 查看用法）")),
        }
    }
    Ok(cli)
}

fn print_help() {
    println!("Nebula 启动器");
    println!("无参数                       自解压运行时并启动引擎 + 动态插件");
    println!("--runtime <目录>             直接使用指定运行时目录（开发模式，不打单文件包）");
    println!(
        "--data <目录>                指定数据目录（默认 %LOCALAPPDATA%\\Nebula\\NebulaData）"
    );
    println!("--list                       列出运行时包内文件");
    println!("--debug                      开启引擎调试日志");
}

fn run() -> Result<i32, String> {
    let cli = parse_args()?;

    // --list 只读包，不启动运行时。
    if cli.list {
        let Some((_bundle, entries)) = bundle::read_self()? else {
            return Err("当前启动器未追加运行时包，无法执行该命令".to_string());
        };
        for e in &entries {
            println!("{:>10}  {}", e.raw_len, e.name);
        }
        return Ok(0);
    }

    // 1) 准备运行时目录（必须转绝对路径：启动词库可能 `$设置工作目录$` 改变 cwd）。
    let cache = writable_root();
    let runtime_dir = match cli.runtime.clone() {
        Some(dir) => {
            if !dir.is_dir() {
                return Err(format!("运行时目录不存在：{}", dir.display()));
            }
            absolutize(&dir)?
        }
        None => {
            let Some((raw, entries)) = bundle::read_self()? else {
                return Err(
                    "当前启动器未追加运行时包；开发模式请用 --runtime <目录> 或执行 scripts/pack-launcher.ps1"
                        .to_string(),
                );
            };
            let fp = bundle::fingerprint(&raw);
            let root = cache.join("runtime").join(&fp);
            println!("运行时目录：{}", root.display());
            bundle::ensure_extracted(&entries, &root, &fp)?;
            println!("运行时：{}", root.display());
            root
        }
    };

    // 2) 数据目录与环境（同样固定为绝对路径）。
    let data_dir = cli.data.clone().unwrap_or_else(|| cache.join("NebulaData"));
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let data_dir = absolutize(&data_dir)?;
    std::env::set_var("NEBULA_DATA", &data_dir);
    // 单文件运行器不随启动器打包：优先用运行时目录，其次启动器同目录 / 同级 engine 目录
    // （引擎包布局 `dist/<平台>/engine/nebula-dic.exe`）。
    if let Some(runner) = find_runner(&runtime_dir) {
        std::env::set_var("NEBULA_DIC_RUNNER", &runner);
    }

    // 3) 加载宿主库（引擎能力 + 核心插件装配）。
    let mut engine_path = runtime_dir.join(engine_file_name());
    if !engine_path.is_file() {
        let legacy = runtime_dir.join(legacy_engine_file_name());
        if legacy.is_file() {
            engine_path = legacy;
        }
    }
    let engine = EngineHost::load(&engine_path)?;
    println!(
        "Nebula 启动器 v{}（宿主 {}）",
        env!("CARGO_PKG_VERSION"),
        engine_path.display()
    );

    let cfg = serde_json::json!({
        "dataDir": data_dir.to_string_lossy(),
        "logDir": "",
        "debug": cli.debug,
    });
    engine.create(&cfg.to_string())?;

    // 4) 先加载动态插件（init 阶段注册 HTTP / WS 路由与菜单），再启动引擎：
    //    避免服务已经监听、但外部插件的路由尚未就绪的窗口。
    let plugin_root = runtime_dir.join("plugins");
    let mut plugins = load_plugins(&plugin_root, engine.api)?;

    engine.run()?;

    for p in plugins.iter_mut() {
        if let Err(e) = p.start() {
            eprintln!("插件 {} 启动失败：{e}", p.name);
        } else {
            println!("已加载插件 {} v{}", p.name, p.version);
        }
    }

    // 5) 常驻：HTTP 服务全部停止后退出。
    let mut idle = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if engine.serving() {
            idle = 0;
        } else {
            idle += 1;
            if idle >= 3 {
                println!("服务未在运行，已退出");
                break;
            }
        }
    }

    for p in plugins.iter().rev() {
        p.stop();
    }
    engine.stop();
    Ok(0)
}

// ===================== 引擎 DLL =====================

struct EngineHost {
    _lib: libloading::Library,
    api: *const NebulaHostApi,
    create: HostCreateFn,
    run: HostRunFn,
    stop: HostStopFn,
    serving: HostServingFn,
    free_string: FreeStringFn,
}

impl EngineHost {
    fn load(path: &Path) -> Result<EngineHost, String> {
        unsafe {
            let lib = libloading::Library::new(path)
                .map_err(|e| format!("加载引擎 DLL 失败（{}）：{e}", path.display()))?;
            let api_fn = *lib
                .get::<HostApiFn>(b"NebulaHostApi\0")
                .map_err(|e| format!("引擎缺少 NebulaHostApi：{e}"))?;
            let create = *lib
                .get::<HostCreateFn>(b"NebulaHostCreate\0")
                .map_err(|e| format!("引擎缺少 NebulaHostCreate：{e}"))?;
            let run = *lib
                .get::<HostRunFn>(b"NebulaHostRun\0")
                .map_err(|e| format!("引擎缺少 NebulaHostRun：{e}"))?;
            let stop = *lib
                .get::<HostStopFn>(b"NebulaHostStop\0")
                .map_err(|e| format!("引擎缺少 NebulaHostStop：{e}"))?;
            let serving = *lib
                .get::<HostServingFn>(b"NebulaHostServing\0")
                .map_err(|e| format!("引擎缺少 NebulaHostServing：{e}"))?;
            let free_string = *lib
                .get::<FreeStringFn>(b"NebulaFreeString\0")
                .map_err(|e| format!("引擎缺少 NebulaFreeString：{e}"))?;
            let api = api_fn();
            if api.is_null() {
                return Err("引擎返回了空的能力表".to_string());
            }
            if (*api).abi_version != nebula_plugin_abi::HOST_ABI_VERSION {
                return Err(format!(
                    "引擎 ABI 版本不匹配：插件 {} / 宿主 {}",
                    (*api).abi_version,
                    nebula_plugin_abi::HOST_ABI_VERSION
                ));
            }
            Ok(EngineHost {
                _lib: lib,
                api,
                create,
                run,
                stop,
                serving,
                free_string,
            })
        }
    }

    fn create(&self, cfg: &str) -> Result<serde_json::Value, String> {
        self.call(self.create, cfg)
    }

    fn run(&self) -> Result<serde_json::Value, String> {
        self.call0(self.run)
    }

    fn stop(&self) {
        let _ = self.call0(self.stop);
    }

    fn serving(&self) -> bool {
        unsafe { (self.serving)() != 0 }
    }

    fn call(&self, f: HostCreateFn, arg: &str) -> Result<serde_json::Value, String> {
        let c = CString::new(arg).map_err(|_| "参数含非法空字节")?;
        let ptr = unsafe { f(c.as_ptr()) };
        parse_envelope(take_cstr(ptr, self.free_string))
    }

    fn call0(&self, f: HostRunFn) -> Result<serde_json::Value, String> {
        let ptr = unsafe { f() };
        parse_envelope(take_cstr(ptr, self.free_string))
    }
}

/// 释放引擎返回的 C 字符串并复制内容。
fn take_cstr(ptr: *mut c_char, free: FreeStringFn) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { free(ptr) };
    text
}

/// 解析 `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`。
fn parse_envelope(text: String) -> Result<serde_json::Value, String> {
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("引擎响应不是合法 JSON：{e}（{text}）"))?;
    if value.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(value
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    } else {
        Err(value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("引擎返回未知错误")
            .to_string())
    }
}

// ===================== 动态插件 =====================

struct LoadedPlugin {
    name: String,
    version: String,
    deps: Vec<String>,
    _lib: libloading::Library,
    init_fn: PluginInitFn,
    start_fn: PluginStartFn,
    stop_fn: PluginStopFn,
}

impl LoadedPlugin {
    fn init(&self, api: *const NebulaHostApi) -> Result<(), String> {
        let rc = unsafe { (self.init_fn)(api) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("返回 {rc}"))
        }
    }

    fn start(&self) -> Result<(), String> {
        let rc = unsafe { (self.start_fn)() };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("返回 {rc}"))
        }
    }

    fn stop(&self) {
        unsafe {
            (self.stop_fn)();
        }
    }
}

fn load_plugins(root: &Path, api: *const NebulaHostApi) -> Result<Vec<LoadedPlugin>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut loaded = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .map_err(|e| format!("读取插件目录失败：{e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        let manifest = read_manifest(&dir);
        if manifest.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        let entry = manifest
            .get("entry")
            .and_then(|v| v.as_str())
            .unwrap_or(plugin_file_name());
        let path = dir.join(entry);
        if !path.is_file() {
            eprintln!("跳过插件 {}：找不到 {}", dir.display(), entry);
            continue;
        }
        unsafe {
            let lib = libloading::Library::new(&path)
                .map_err(|e| format!("加载插件 {} 失败：{e}", path.display()))?;
            let info_fn = *lib
                .get::<PluginInfoFn>(b"nebula_plugin_info\0")
                .map_err(|e| format!("{} 缺少 nebula_plugin_info：{e}", path.display()))?;
            let init_fn = *lib
                .get::<PluginInitFn>(b"nebula_plugin_init\0")
                .map_err(|e| format!("{} 缺少 nebula_plugin_init：{e}", path.display()))?;
            let start_fn = *lib
                .get::<PluginStartFn>(b"nebula_plugin_start\0")
                .map_err(|e| format!("{} 缺少 nebula_plugin_start：{e}", path.display()))?;
            let stop_fn = *lib
                .get::<PluginStopFn>(b"nebula_plugin_stop\0")
                .map_err(|e| format!("{} 缺少 nebula_plugin_stop：{e}", path.display()))?;

            let raw = info_fn();
            let text = if raw.is_null() {
                String::new()
            } else {
                CStr::from_ptr(raw).to_string_lossy().into_owned()
            };
            let info: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| format!("{} 的插件信息不是合法 JSON：{e}", path.display()))?;
            let name = info
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("未命名插件")
                .to_string();
            let version = info
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("0.0.0")
                .to_string();
            let deps: Vec<String> = info
                .get("deps")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            loaded.push(LoadedPlugin {
                name,
                version,
                deps,
                _lib: lib,
                init_fn,
                start_fn,
                stop_fn,
            });
        }
    }
    // 先按依赖排序，再依次 init：保证被依赖的插件（如 opui）先注册能力。
    let sorted = sort_by_deps(loaded);
    for p in &sorted {
        p.init(api)
            .map_err(|e| format!("插件 {} 初始化失败（{e}）", p.name))?;
        println!("初始化插件 {} v{}", p.name, p.version);
    }
    Ok(sorted)
}

/// 依据 `deps` 做稳定拓扑排序；核心插件（opui 等）视为已满足。
fn sort_by_deps(plugins: Vec<LoadedPlugin>) -> Vec<LoadedPlugin> {
    use std::collections::{BTreeSet, HashMap};

    let n = plugins.len();
    let index: HashMap<&str, usize> = plugins
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();
    let mut indeg = vec![0usize; n];
    let mut adj = vec![Vec::new(); n];
    for (i, p) in plugins.iter().enumerate() {
        for dep in &p.deps {
            if let Some(&d) = index.get(dep.as_str()) {
                if d != i {
                    adj[d].push(i);
                    indeg[i] += 1;
                }
            }
        }
    }
    let mut ready: BTreeSet<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(&i) = ready.iter().next() {
        ready.remove(&i);
        order.push(i);
        for &j in &adj[i] {
            indeg[j] -= 1;
            if indeg[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if order.len() != n {
        eprintln!("插件依赖存在循环，按目录顺序加载");
        let missing: Vec<usize> = (0..n).filter(|i| !order.contains(i)).collect();
        order.extend(missing);
    }
    let mut slots: Vec<Option<LoadedPlugin>> = plugins.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

fn read_manifest(dir: &Path) -> serde_json::Value {
    std::fs::read(dir.join("plugin.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

// ===================== 平台路径 =====================

/// 选择一个可写缓存根目录：`NEBULA_CACHE_DIR` → `%LOCALAPPDATA%\Nebula` → `%TEMP%\Nebula` → exe 同目录。
///
/// 不能只看 `create_dir_all` 是否成功：受限环境允许建目录但拒绝写文件，故用探针文件确认。
fn writable_root() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("NEBULA_CACHE_DIR") {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p));
        }
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        if !p.trim().is_empty() {
            candidates.push(PathBuf::from(p).join("Nebula"));
        }
    }
    for key in ["TEMP", "TMP"] {
        if let Ok(p) = std::env::var(key) {
            if !p.trim().is_empty() {
                candidates.push(PathBuf::from(p).join("Nebula"));
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("Nebula"));
        }
    }
    for root in candidates {
        if writable(&root) {
            return root;
        }
    }
    std::env::temp_dir().join("Nebula")
}

/// 目录可创建且可写（用探针文件验证，避免受限于“能建目录不能写文件”的环境）。
fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"1") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 转为绝对路径，并去掉 Windows 的 `\\?\` 前缀（避免插件 / HTTP 层拿到非常规路径）。
fn absolutize(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("读取当前目录失败：{e}"))?
            .join(path)
    };
    let canon = std::fs::canonicalize(&abs).unwrap_or(abs);
    #[cfg(windows)]
    {
        let text = canon.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(canon)
}

/// 启动器侧宿主编排库：引擎能力 + 核心插件装配（`nebula-host` crate 产物）。
fn engine_file_name() -> &'static str {
    if cfg!(windows) {
        "nebula_host.dll"
    } else if cfg!(target_os = "macos") {
        "libnebula_host.dylib"
    } else {
        "libnebula_host.so"
    }
}

/// 兼容旧运行时目录：迁移前宿主库直接叫 `nebula.dll`。
fn legacy_engine_file_name() -> &'static str {
    if cfg!(windows) {
        "nebula.dll"
    } else if cfg!(target_os = "macos") {
        "libnebula.dylib"
    } else {
        "libnebula.so"
    }
}

fn plugin_file_name() -> &'static str {
    if cfg!(windows) {
        "plugin.dll"
    } else {
        "plugin.so"
    }
}

fn runner_name() -> &'static str {
    if cfg!(windows) {
        "nebula-dic.exe"
    } else {
        "nebula-dic"
    }
}

/// 在运行时目录、启动器同目录、同级 `engine/` 目录里查找单文件运行器。
fn find_runner(runtime_dir: &Path) -> Option<PathBuf> {
    let name = runner_name();
    let mut candidates = vec![runtime_dir.join(name)];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(name));
            candidates.push(dir.join("engine").join(name));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("engine").join(name));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}
