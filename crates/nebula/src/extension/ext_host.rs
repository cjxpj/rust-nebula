//! R5 进程外原生扩展宿主（默认关闭）。

use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::base::error::{EngineError, Result};
use crate::extension::extloader::{FuncInfo, NativeLib};

/// 帧协议版本；不匹配直接拒绝。
const PROTOCOL: u32 = 1;
/// 单帧 JSON 上限，防止对端用超大长度拖垮内存。
const MAX_FRAME: usize = 64 * 1024 * 1024;
/// settings 中超时填 0 时使用的默认值。
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// 关闭时等待宿主退出的宽限时间。
const CLOSE_GRACE: Duration = Duration::from_millis(500);

const ENABLED_UNSET: u8 = 0;
const ENABLED_ON: u8 = 1;
const ENABLED_OFF: u8 = 2;

static ENABLED: AtomicU8 = AtomicU8::new(ENABLED_UNSET);

#[derive(Serialize, Deserialize)]
struct Hello {
    protocol: u32,
    token: String,
    pid: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct Request {
    protocol: u32,
    id: u64,
    op: String,
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    lib_name: Option<String>,
    #[serde(default)]
    lib_dir: Option<String>,
    #[serde(default)]
    seal_root: Option<String>,
    #[serde(default)]
    func: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Response {
    protocol: u32,
    id: u64,
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    funcs: Option<Vec<ProtoFunc>>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    sealed: Option<String>,
    #[serde(default)]
    key_id: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    /// 加载请求的目标没有 ext_* 导出，是同目录辅助库，不是扩展。
    #[serde(default)]
    not_ext: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct ProtoFunc {
    name: String,
    l: String,
}

struct Loaded {
    native: Box<dyn NativeLib>,
    funcs: Vec<FuncInfo>,
    sealed: PathBuf,
    key_id: String,
    sha256: String,
}

/// 是否启用进程外宿主：运行期设置优先，缺省用 settings。
pub fn enabled() -> bool {
    match ENABLED.load(Ordering::SeqCst) {
        ENABLED_ON => true,
        ENABLED_OFF => false,
        _ => crate::host::settings::ext_host(),
    }
}

/// 覆盖启用开关；[`reset_enabled`] 可恢复 settings 默认值。
pub fn set_enabled(on: bool) {
    ENABLED.store(if on { ENABLED_ON } else { ENABLED_OFF }, Ordering::SeqCst);
}

/// 恢复 settings 的默认启用状态（默认关闭）。
pub fn reset_enabled() {
    ENABLED.store(ENABLED_UNSET, Ordering::SeqCst);
}

#[derive(Clone)]
struct HostConfig {
    program: Option<PathBuf>,
    seal_root: Option<PathBuf>,
    timeout: Duration,
    max_restarts: u32,
}

fn config_slot() -> &'static Mutex<Option<HostConfig>> {
    static C: OnceLock<Mutex<Option<HostConfig>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 测试/嵌入用配置覆盖：宿主程序、封存根、单次响应超时、重启上限。
pub fn configure_host(
    program: impl AsRef<Path>,
    seal_root: impl AsRef<Path>,
    timeout_ms: u64,
    max_restarts: u32,
) {
    let timeout = if timeout_ms == 0 {
        Duration::from_millis(DEFAULT_TIMEOUT_MS)
    } else {
        Duration::from_millis(timeout_ms)
    };
    *config_slot().lock().unwrap() = Some(HostConfig {
        program: Some(program.as_ref().to_path_buf()),
        seal_root: Some(seal_root.as_ref().to_path_buf()),
        timeout,
        max_restarts,
    });
}

/// 清除测试/嵌入覆盖，回到 settings.rs 的静态配置。
pub fn reset_host_config() {
    *config_slot().lock().unwrap() = None;
}

fn host_config() -> HostConfig {
    let timeout_ms = crate::host::settings::ext_host_timeout_ms();
    let program = crate::host::settings::ext_host_program();
    let seal_root = crate::host::settings::ext_host_seal_root();
    let mut cfg = HostConfig {
        program: program
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from),
        seal_root: seal_root
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from),
        timeout: Duration::from_millis(if timeout_ms == 0 {
            DEFAULT_TIMEOUT_MS
        } else {
            timeout_ms
        }),
        max_restarts: crate::host::settings::ext_host_max_restarts(),
    };
    if let Some(over) = config_slot().lock().unwrap().clone() {
        if over.program.is_some() {
            cfg.program = over.program;
        }
        if over.seal_root.is_some() {
            cfg.seal_root = over.seal_root;
        }
        cfg.timeout = over.timeout;
        cfg.max_restarts = over.max_restarts;
    }
    cfg
}

fn default_program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = format!("nebula-ext-host{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = vec![dir.join(&name)];
    // cargo test 的可执行文件在 target/debug/deps 下，宿主在上一级。
    if let Some(parent) = dir.parent() {
        candidates.push(parent.join(&name));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 宿主侧启动入口：`nebula-ext-host --port <port> --token <token>`。
pub fn host_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&args).and_then(|(port, token)| serve(port, &token));
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[扩展宿主] {e}");
            2
        }
    }
}

fn parse_args(args: &[String]) -> std::result::Result<(u16, String), String> {
    let mut port = None;
    let mut token = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                let v = args.get(i).ok_or("--port 缺少值")?;
                let p: u16 = v.parse().map_err(|e| format!("--port 不是有效端口：{e}"))?;
                if p == 0 {
                    return Err("--port 不能为 0".to_string());
                }
                port = Some(p);
            }
            "--token" => {
                i += 1;
                let v = args.get(i).ok_or("--token 缺少值")?;
                if v.len() < 16 {
                    return Err("--token 太短".to_string());
                }
                token = Some(v.clone());
            }
            other => return Err(format!("未知参数：{other}")),
        }
        i += 1;
    }
    let port = port.ok_or("缺少 --port")?;
    let token = token.ok_or("缺少 --token")?;
    Ok((port, token))
}

fn serve(port: u16, token: &str) -> std::result::Result<(), String> {
    let mut stream = connect_with_retry(port)?;
    stream.set_nodelay(true).ok();
    let hello = Hello {
        protocol: PROTOCOL,
        token: token.to_string(),
        pid: std::process::id(),
    };
    write_frame(&mut stream, &hello).map_err(|e| format!("发送握手失败：{e}"))?;

    let mut loaded: Option<Loaded> = None;
    loop {
        let body = match read_frame(&mut stream) {
            Ok(Some(b)) => b,
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("读取请求失败：{e}")),
        };
        let req: Request =
            serde_json::from_slice(&body).map_err(|e| format!("请求不是有效 JSON：{e}"))?;
        if req.protocol != PROTOCOL {
            return Err(format!("协议版本不匹配：收到 {}", req.protocol));
        }
        let mut resp = Response {
            protocol: PROTOCOL,
            id: req.id,
            ok: false,
            ..Default::default()
        };
        let keep = match req.op.as_str() {
            "load" => match load_extension(&req) {
                Ok(Some(l)) => {
                    resp.ok = true;
                    resp.pid = Some(std::process::id());
                    resp.funcs = Some(
                        l.funcs
                            .iter()
                            .map(|f| ProtoFunc {
                                name: f.name.clone(),
                                l: f.l.clone(),
                            })
                            .collect(),
                    );
                    resp.sealed = Some(l.sealed.to_string_lossy().into_owned());
                    resp.key_id = Some(l.key_id.clone());
                    resp.sha256 = Some(l.sha256.clone());
                    loaded = Some(l);
                    true
                }
                Ok(None) => {
                    resp.ok = true;
                    resp.pid = Some(std::process::id());
                    resp.funcs = Some(Vec::new());
                    resp.not_ext = true;
                    false
                }
                Err(e) => {
                    resp.error = Some(e);
                    true
                }
            },
            "call" => match loaded.as_mut() {
                Some(l) => {
                    let func = req.func.as_deref().unwrap_or("");
                    let args = req.args.as_deref().unwrap_or(&[]);
                    match l.native.call(func, args) {
                        Ok(r) => {
                            resp.ok = true;
                            resp.result = Some(r);
                        }
                        Err(e) => resp.error = Some(e.to_string()),
                    }
                    true
                }
                None => {
                    resp.error = Some("宿主尚未加载扩展".to_string());
                    true
                }
            },
            "close" => {
                if let Some(mut l) = loaded.take() {
                    let _ = l.native.close();
                }
                resp.ok = true;
                false
            }
            "ping" => {
                resp.ok = true;
                true
            }
            other => {
                resp.error = Some(format!("未知操作：{other}"));
                true
            }
        };
        write_frame(&mut stream, &resp).map_err(|e| format!("发送响应失败：{e}"))?;
        if !keep {
            return Ok(());
        }
    }
}

fn load_extension(req: &Request) -> std::result::Result<Option<Loaded>, String> {
    let ext = req
        .ext
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("load 请求缺少 ext")?;
    let lib_dir = req
        .lib_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("load 请求缺少 lib_dir")?;
    let seal_root = req
        .seal_root
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("load 请求缺少 seal_root")?;
    let ext = PathBuf::from(ext);
    let lib_dir = PathBuf::from(lib_dir);
    let seal_root = PathBuf::from(seal_root);
    let meta =
        std::fs::metadata(&ext).map_err(|e| format!("扩展不可读：{}：{e}", ext.display()))?;
    if !meta.is_file() {
        return Err(format!("扩展不是普通文件：{}", ext.display()));
    }
    // 宿主侧再验一次：不信任父进程的校验结果，也不看 EXT_ALLOW_UNSIGNED。
    let verified = crate::security::extsign::verify_native_extension_strict(&ext, &lib_dir)?;
    let sealed = crate::security::extsign::seal_extension(&ext, &verified, &seal_root)?;
    let mut native = match crate::extension::extloader::open_native_kind(&sealed)
        .map_err(|e| e.to_string())?
    {
        crate::extension::extloader::Opened::NotExtension => return Ok(None),
        crate::extension::extloader::Opened::Extension(n) => n,
    };
    if let Err(e) = native.init() {
        let _ = native.close();
        return Err(e.to_string());
    }
    let cnt = native.count();
    if cnt < 0 {
        let _ = native.close();
        return Err(format!("扩展返回非法函数数量 {cnt}"));
    }
    let mut funcs = Vec::with_capacity(cnt as usize);
    for i in 0..cnt {
        funcs.push(FuncInfo {
            name: native.name(i),
            l: native.l(i),
        });
    }
    Ok(Some(Loaded {
        native,
        funcs,
        sealed,
        key_id: verified.key_id,
        sha256: verified.sha256,
    }))
}

fn connect_with_retry(port: u16) -> std::result::Result<TcpStream, String> {
    let mut last = String::new();
    for _ in 0..100 {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => return Ok(s),
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    Err(format!("连接父进程失败（端口 {port}）：{last}"))
}

fn read_frame<R: Read>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut header[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "帧头被截断",
                ))
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("非法帧长度 {len}"),
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

fn write_frame<W: Write, T: Serialize>(w: &mut W, value: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    if body.len() > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("帧过大：{} 字节", body.len()),
        ));
    }
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

struct HostProc {
    child: Child,
    write: TcpStream,
    reader: BufReader<TcpStream>,
    next_id: u64,
}

impl HostProc {
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn read_json<T: DeserializeOwned>(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<T, String> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("设置宿主读取超时失败：{e}"))?;
        let body = read_frame(&mut self.reader)
            .map_err(|e| describe_io(&e, timeout))?
            .ok_or_else(|| "进程在握手前退出".to_string())?;
        serde_json::from_slice(&body).map_err(|e| format!("宿主消息不是有效 JSON：{e}"))
    }

    fn exchange(
        &mut self,
        mut req: Request,
        timeout: Duration,
    ) -> std::result::Result<Response, String> {
        req.protocol = PROTOCOL;
        req.id = self.next_id;
        self.next_id += 1;
        self.write
            .set_write_timeout(Some(timeout))
            .map_err(|e| format!("设置宿主写入超时失败：{e}"))?;
        write_frame(&mut self.write, &req).map_err(|e| describe_io(&e, timeout))?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("设置宿主读取超时失败：{e}"))?;
        let body = read_frame(&mut self.reader)
            .map_err(|e| describe_io(&e, timeout))?
            .ok_or_else(|| "进程在响应前退出（崩溃或主动关闭）".to_string())?;
        let resp: Response =
            serde_json::from_slice(&body).map_err(|e| format!("宿主响应不是有效 JSON：{e}"))?;
        if resp.protocol != PROTOCOL {
            return Err(format!("宿主响应协议版本不匹配：{}", resp.protocol));
        }
        if resp.id != req.id {
            return Err(format!(
                "宿主响应 id 不匹配：期望 {}，收到 {}",
                req.id, resp.id
            ));
        }
        Ok(resp)
    }
}

fn describe_io(e: &std::io::Error, timeout: Duration) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        TimedOut | WouldBlock => format!(
            "响应超时（{} ms），已按失败关闭终止宿主进程",
            timeout.as_millis()
        ),
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => {
            "进程已退出（崩溃或连接断开）".to_string()
        }
        _ => format!("通信失败：{e}"),
    }
}

/// 主进程侧的宿主后端：一个扩展对应一个宿主进程。
pub struct HostNative {
    ext_path: PathBuf,
    lib_name: String,
    lib_dir: PathBuf,
    program: PathBuf,
    seal_root: PathBuf,
    timeout: Duration,
    max_restarts: u32,
    restarts: u32,
    proc: Option<HostProc>,
    funcs: Vec<FuncInfo>,
    closed: bool,
    is_helper: bool,
}

impl HostNative {
    /// 运行期同步全局变量里的宿主配置；程序 / 封存根变化时重启宿主进程。
    fn refresh_settings(&mut self) {
        if config_slot().lock().unwrap().is_some() {
            // 测试 / 嵌入显式覆盖时不跟随全局变量。
            return;
        }
        let cfg = host_config();
        if let Some(program) = cfg.program.or_else(default_program) {
            if program != self.program {
                self.program = program;
                self.invalidate();
                self.restarts = 0;
            }
        }
        if let Some(seal) = cfg.seal_root {
            if seal != self.seal_root {
                self.seal_root = seal;
                self.invalidate();
                self.restarts = 0;
            }
        }
        self.timeout = cfg.timeout;
        self.max_restarts = cfg.max_restarts;
    }

    /// 构造后端；真正启动宿主在 [`NativeLib::init`]。
    pub fn new(ext_path: &Path, lib_name: &str, lib_dir: &Path) -> Result<Self> {
        let cfg = host_config();
        let program = cfg.program.or_else(default_program).ok_or_else(|| {
            EngineError::new(
                "扩展宿主：找不到 nebula-ext-host 程序；请设置 settings.rs 的 EXT_HOST_PROGRAM 或构建该 bin",
            )
        })?;
        let seal_root = cfg.seal_root.unwrap_or_else(crate::security::extsign::seal_root);
        Ok(Self {
            ext_path: ext_path.to_path_buf(),
            lib_name: lib_name.to_string(),
            lib_dir: lib_dir.to_path_buf(),
            program,
            seal_root,
            timeout: cfg.timeout,
            max_restarts: cfg.max_restarts,
            restarts: 0,
            proc: None,
            funcs: Vec::new(),
            closed: false,
            is_helper: false,
        })
    }

    fn invalidate(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }

    fn fail(&mut self, msg: String) -> EngineError {
        let status = self
            .proc
            .as_mut()
            .and_then(|p| p.child.try_wait().ok().flatten());
        self.invalidate();
        let detail = status
            .map(|s| format!("（宿主退出状态：{s}）"))
            .unwrap_or_default();
        EngineError::new(format!("扩展宿主：{msg}{detail}"))
    }

    fn start_and_load(&mut self) -> std::result::Result<(), String> {
        self.invalidate();
        if !self.program.is_file() {
            return Err(format!(
                "扩展宿主程序不存在：{}；请设置 settings.rs 的 EXT_HOST_PROGRAM",
                self.program.display()
            ));
        }
        let listener =
            TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("无法监听回环端口：{e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("读取监听端口失败：{e}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("设置监听非阻塞失败：{e}"))?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );

        let mut child = {
            let mut cmd = Command::new(&self.program);
            cmd.arg("--port")
                .arg(port.to_string())
                .arg("--token")
                .arg(&token)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // CREATE_NO_WINDOW：宿主是后台进程，不弹控制台。
                cmd.creation_flags(0x0800_0000);
            }
            cmd.spawn()
                .map_err(|e| format!("启动扩展宿主失败（{}）：{e}", self.program.display()))?
        };

        let stream = match accept_host(&listener, &mut child, self.timeout) {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        // Windows 上 accept 出的连接可能继承监听套接字的非阻塞模式；
        // 后续请求/响应依赖阻塞读写 + SO_RCVTIMEO，必须显式恢复。
        if let Err(e) = stream.set_nonblocking(false) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("设置宿主连接阻塞模式失败：{e}"));
        }
        stream.set_nodelay(true).ok();
        let write = match stream.try_clone() {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("复制宿主连接失败：{e}"));
            }
        };
        let mut proc = HostProc {
            child,
            write,
            reader: BufReader::new(stream),
            next_id: 1,
        };

        let hello: Hello = match proc.read_json(self.timeout) {
            Ok(h) => h,
            Err(e) => {
                proc.kill();
                return Err(e);
            }
        };
        if hello.protocol != PROTOCOL {
            proc.kill();
            return Err(format!("扩展宿主协议版本不匹配：{}", hello.protocol));
        }
        if hello.token != token {
            proc.kill();
            return Err("扩展宿主握手令牌不匹配".to_string());
        }
        if hello.pid != proc.child.id() {
            proc.kill();
            return Err(format!(
                "扩展宿主 pid 不一致：握手 {}，子进程 {}",
                hello.pid,
                proc.child.id()
            ));
        }

        let req = Request {
            op: "load".to_string(),
            ext: Some(self.ext_path.to_string_lossy().into_owned()),
            lib_name: Some(self.lib_name.clone()),
            lib_dir: Some(self.lib_dir.to_string_lossy().into_owned()),
            seal_root: Some(self.seal_root.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let resp = match proc.exchange(req, self.timeout) {
            Ok(r) => r,
            Err(e) => {
                proc.kill();
                return Err(e);
            }
        };
        if !resp.ok {
            proc.kill();
            return Err(resp.error.unwrap_or_else(|| "扩展宿主拒绝加载".to_string()));
        }
        if resp.pid != Some(proc.child.id()) {
            proc.kill();
            return Err(format!(
                "扩展宿主加载响应的 pid {:?} 与子进程 {} 不一致",
                resp.pid,
                proc.child.id()
            ));
        }
        if resp.not_ext {
            // 宿主探测到目标没有 ext_* 导出：它是同目录辅助库，不作为扩展。
            proc.kill();
            self.is_helper = true;
            self.funcs.clear();
            self.proc = None;
            return Ok(());
        }
        let funcs: Vec<FuncInfo> = match resp.funcs {
            Some(list) => list
                .into_iter()
                .map(|f| FuncInfo {
                    name: f.name,
                    l: f.l,
                })
                .collect(),
            None => {
                proc.kill();
                return Err("扩展宿主未返回函数列表".to_string());
            }
        };
        if !self.funcs.is_empty() && !same_funcs(&self.funcs, &funcs) {
            proc.kill();
            return Err("扩展重启后的函数列表与首次加载不一致，已失败关闭".to_string());
        }
        self.funcs = funcs;
        self.proc = Some(proc);
        Ok(())
    }
}

fn same_funcs(a: &[FuncInfo], b: &[FuncInfo]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.name == y.name && x.l == y.l)
}

fn accept_host(
    listener: &TcpListener,
    child: &mut Child,
    timeout: Duration,
) -> std::result::Result<TcpStream, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, addr)) => {
                if !addr.ip().is_loopback() {
                    continue;
                }
                return Ok(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(format!("扩展宿主在连接前退出（{status}）"));
                }
                if Instant::now() >= deadline {
                    return Err(format!("扩展宿主连接超时（{} ms）", timeout.as_millis()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("等待扩展宿主连接失败：{e}")),
        }
    }
}

impl NativeLib for HostNative {
    fn init(&mut self) -> Result<()> {
        self.start_and_load().map_err(|e| {
            if e.starts_with("扩展宿主") {
                EngineError::new(e)
            } else {
                EngineError::new(format!("扩展宿主：{e}"))
            }
        })
    }

    fn close(&mut self) -> Result<()> {
        self.closed = true;
        if let Some(mut p) = self.proc.take() {
            let req = Request {
                op: "close".to_string(),
                ..Default::default()
            };
            let _ = p.exchange(req, self.timeout.min(Duration::from_secs(2)));
            let deadline = Instant::now() + CLOSE_GRACE;
            loop {
                match p.child.try_wait() {
                    Ok(Some(_)) => break,
                    _ if Instant::now() >= deadline => {
                        p.kill();
                        break;
                    }
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }
        Ok(())
    }

    fn count(&self) -> i32 {
        self.funcs.len() as i32
    }

    fn name(&self, index: i32) -> String {
        self.funcs
            .get(index.max(0) as usize)
            .map(|f| f.name.clone())
            .unwrap_or_default()
    }

    fn l(&self, index: i32) -> String {
        self.funcs
            .get(index.max(0) as usize)
            .map(|f| f.l.clone())
            .unwrap_or_default()
    }

    fn is_helper(&self) -> bool {
        self.is_helper
    }

    fn call(&mut self, name: &str, args: &[String]) -> Result<String> {
        if self.closed {
            return Err(EngineError::new("扩展宿主：后端已关闭"));
        }
        self.refresh_settings();
        if self.proc.is_none() {
            if self.restarts >= self.max_restarts {
                return Err(EngineError::new(format!(
                    "扩展宿主：已失败关闭（重启 {} 次，上限 {}）",
                    self.restarts, self.max_restarts
                )));
            }
            self.restarts += 1;
            if let Err(e) = self.start_and_load() {
                return Err(EngineError::new(format!(
                    "扩展宿主：重启失败（第 {} 次）：{e}",
                    self.restarts
                )));
            }
        }
        let req = Request {
            op: "call".to_string(),
            func: Some(name.to_string()),
            args: Some(args.to_vec()),
            ..Default::default()
        };
        let resp = match self.proc.as_mut() {
            Some(p) => match p.exchange(req, self.timeout) {
                Ok(r) => r,
                Err(e) => return Err(self.fail(e)),
            },
            None => return Err(EngineError::new("扩展宿主：进程不可用")),
        };
        if !resp.ok {
            return Err(EngineError::new(format!(
                "扩展宿主返回错误：{}",
                resp.error.unwrap_or_default()
            )));
        }
        Ok(resp.result.unwrap_or_default())
    }
}

impl Drop for HostNative {
    fn drop(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }
}
