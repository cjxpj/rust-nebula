//! SFTP 服务端。
//!
//! 基于 `russh`（SSH 传输）+ `russh-sftp`（sftp 子系统）实现：
//!   - 口令认证（用户名/密码取自 `[SFTP]` 配置）；
//!   - `session` 通道 + `subsystem=sftp`，其余 exec/shell 请求拒绝；
//!   - 根目录锁定在应用数据目录（`crate::common::app_dir()`），路径按段归一化并拒绝 `..`/盘符越权；
//!   - 主机密钥持久化到 `private/sftp/sftp_host_key`（存在则加载，否则生成 Ed25519 后落盘）；
//!   - 配置读写 `private/system/config.yaml` 的 `[SFTP]` 段（启用/端口/用户名/密码/调试）。
//!
//!   - 不做开机自动启动；本模块仅由
//!     `save_sftp` 触发启停，`get_sftp` 额外回传运行状态与监听端口。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use once_cell::sync::Lazy;
use serde_json::json;

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use russh::keys::{Algorithm, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Server as _, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use russh_sftp::protocol::{
    Attrs, Data, File as SftpFile, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode,
};
use russh_sftp::server::Handler as SftpHandler;

use crate::common::{app_dir, b, err, i, ok, reg, s};
use crate::ftp::{bool_str, cfg_bool, cfg_int, cfg_set, cfg_str, load_root, save_root};

/// 配置默认端口。
const DEFAULT_PORT: i64 = 22;

// ===================== 注册 =====================

/// 注册 SFTP 相关 OPUI type（`get_sftp`/`save_sftp`）。
pub fn register(ctx: &PluginContext) {
    reg(ctx, &["get_sftp", "save_sftp"], handle_api);
}

fn handle_api(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_sftp" => get_sftp(req),
        "save_sftp" => save_sftp(req),
        other => err(format!("未知的 SFTP 类型: {other}")),
    }
}

// ===================== 配置结构 =====================

/// SFTP 配置。
#[derive(Clone)]
struct SftpConfig {
    open: bool,
    port: u16,
    username: String,
    password: String,
    debug: bool,
}

/// 运行中的 SFTP 服务句柄。
struct SftpHandle {
    shutdown: russh::server::RunningServerHandle,
    join: Option<thread::JoinHandle<()>>,
    port: u16,
}

/// 进程级单例：当前运行中的 SFTP 服务。
static SERVER: Lazy<Mutex<Option<SftpHandle>>> = Lazy::new(|| Mutex::new(None));

// ===================== OPUI API =====================

/// `get_sftp`：回读 `[SFTP]` 配置，并附带运行状态与监听端口。
fn get_sftp(_req: &ApiRequest) -> ApiResponse {
    let cfg = load_sftp_config();
    let (running, listen_port) = current_status();
    ok(json!({
        "open": cfg.open,
        "port": cfg.port,
        "username": cfg.username,
        "password": cfg.password,
        "debug": cfg.debug,
        "running": running,
        "listen_port": listen_port,
    }))
}

/// `save_sftp`：校验并写入 `[SFTP]` 配置，然后按「启用」启停服务端。
fn save_sftp(req: &ApiRequest) -> ApiResponse {
    let open = b(req, "open");
    let raw_port = i(req, "port");
    let port = if raw_port <= 0 {
        DEFAULT_PORT
    } else {
        raw_port
    };
    if port > 65535 {
        return err("端口必须在 1-65535 之间");
    }
    let cfg = SftpConfig {
        open,
        port: port as u16,
        username: s(req, "username"),
        password: s(req, "password"),
        debug: b(req, "debug"),
    };

    if let Err(e) = write_sftp_config(&cfg) {
        return err(format!("保存 SFTP 配置失败: {e}"));
    }

    if open {
        match start_sftp(&cfg) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        }
    } else {
        stop_sftp();
        ok(json!({}))
    }
}

// ===================== 服务端生命周期 =====================

/// 启动 SFTP 服务端（先停旧服务；端口占用返回明确错误）。幂等。
fn start_sftp(cfg: &SftpConfig) -> Result<(), String> {
    stop_sftp();

    // 先在当前线程绑定端口，便于把「端口被占用」等错误同步返回给面板。
    let listener = StdTcpListener::bind(("0.0.0.0", cfg.port))
        .map_err(|e| format!("SFTP 监听失败：端口 {} 可能已被占用（{e}）", cfg.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("SFTP 监听初始化失败: {e}"))?;

    let host_key = load_or_generate_host_key()?;
    let root = fs::canonicalize(app_dir()).unwrap_or_else(|_| app_dir());
    let (shutdown, join) = spawn_server(listener, root, cfg, host_key)?;

    nebula_engine::log_plugin("opui", &format!("SFTP 服务已启动，端口: {}", cfg.port));
    *SERVER.lock().unwrap() = Some(SftpHandle {
        shutdown,
        join: Some(join),
        port: cfg.port,
    });
    Ok(())
}

/// 在独立线程内以 tokio 运行时承载 russh 服务端；返回停机句柄与服务线程。
///
/// `listener` 需已绑定并设为非阻塞；返回前会等待服务进入 Accept 循环（可同步暴露启动错误）。
fn spawn_server(
    listener: StdTcpListener,
    root: PathBuf,
    cfg: &SftpConfig,
    host_key: PrivateKey,
) -> Result<(russh::server::RunningServerHandle, thread::JoinHandle<()>), String> {
    let mut methods = MethodSet::empty();
    methods.push(MethodKind::Password);
    let server_cfg = Arc::new(russh::server::Config {
        keys: vec![host_key],
        methods,
        ..Default::default()
    });
    let (tx, rx) = mpsc::channel::<Result<russh::server::RunningServerHandle, String>>();
    let (user, pass, debug) = (cfg.username.clone(), cfg.password.clone(), cfg.debug);

    let join = thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(Err(format!("SFTP 运行时初始化失败: {e}")));
                return;
            }
        };
        rt.block_on(async move {
            let tokio_listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx.send(Err(format!("SFTP 监听初始化失败: {e}")));
                    return;
                }
            };
            let mut server = SftpServer {
                root,
                user,
                pass,
                debug,
            };
            let running = server.run_on_socket(server_cfg, &tokio_listener);
            let handle = running.handle();
            let _ = tx.send(Ok(handle));
            // 阻塞直到收到关闭信号（`RunningServerHandle::shutdown`）。
            let _ = running.await;
        });
    });

    match rx.recv() {
        Ok(Ok(handle)) => Ok((handle, join)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("SFTP 服务启动失败".to_string()),
    }
}

/// 停止 SFTP 服务端（幂等）。
fn stop_sftp() {
    if let Some(h) = SERVER.lock().unwrap().take() {
        h.shutdown.shutdown("SFTP 服务已停止".to_string());
        if let Some(join) = h.join {
            let _ = join.join();
        }
    }
}

/// 当前运行状态：(是否运行中, 监听端口)。
fn current_status() -> (bool, u16) {
    match SERVER.lock().unwrap().as_ref() {
        Some(h) => (true, h.port),
        None => (false, 0),
    }
}

// ===================== 主机密钥 =====================

/// 主机密钥路径。
fn host_key_path() -> PathBuf {
    app_dir().join("private").join("sftp").join("sftp_host_key")
}

/// 加载已有主机密钥；不存在则生成 Ed25519 密钥并落盘（同时写出 `.pub`）。
fn load_or_generate_host_key() -> Result<PrivateKey, String> {
    let path = host_key_path();
    if let Ok(data) = fs::read(&path) {
        if let Ok(key) = PrivateKey::from_openssh(&data) {
            return Ok(key);
        }
    }

    let key = PrivateKey::random(&mut rand10::rng(), Algorithm::Ed25519)
        .map_err(|e| format!("生成 SFTP 主机密钥失败: {e}"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建 SFTP 密钥目录失败: {e}"))?;
    }
    let pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .map_err(|e| format!("编码 SFTP 私钥失败: {e}"))?;
    fs::write(&path, pem.as_bytes()).map_err(|e| format!("保存 SFTP 私钥失败: {e}"))?;
    if let Ok(pub_line) = key.public_key().to_openssh() {
        let _ = fs::write(path.with_extension("pub"), pub_line.as_bytes());
    }
    Ok(key)
}

// ===================== SSH 侧（russh） =====================

/// SSH 处理器错误：承载 `russh::Error`。
#[derive(Debug)]
struct SshError(String);

impl std::fmt::Display for SshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SshError {}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        SshError(e.to_string())
    }
}

/// SSH 服务端：为每个新连接创建会话处理器。
#[derive(Clone)]
struct SftpServer {
    root: PathBuf,
    user: String,
    pass: String,
    debug: bool,
}

impl russh::server::Server for SftpServer {
    type Handler = SshSession;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> SshSession {
        SshSession {
            channels: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            root: self.root.clone(),
            user: self.user.clone(),
            pass: self.pass.clone(),
            debug: self.debug,
        }
    }
}

/// 单个 SSH 会话：口令认证 + 打开 session 通道 + 启动 sftp 子系统。
struct SshSession {
    channels: Arc<tokio::sync::Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    root: PathBuf,
    user: String,
    pass: String,
    debug: bool,
}

/// 常量时间字符串比较（口令比较不依赖提前返回）。
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl russh::server::Handler for SshSession {
    type Error = SshError;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        // 未配置用户名 / 密码时拒绝一切登录（避免空凭据直接放行）。
        let configured = !self.user.is_empty() && !self.pass.is_empty();
        if configured && ct_eq(user, &self.user) && ct_eq(password, &self.pass) {
            if self.debug {
                nebula_engine::log_plugin("opui", &format!("SFTP 认证成功（用户: {user}）"));
            }
            Ok(Auth::Accept)
        } else {
            if self.debug {
                nebula_engine::log_plugin("opui", &format!("SFTP 认证失败（用户: {user}）"));
            }
            // 失败退避：压制在线爆破。
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.close(channel)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(channel_id)?;
            return Ok(());
        }
        let channel = self.channels.lock().await.remove(&channel_id);
        match channel {
            Some(channel) => {
                session.channel_success(channel_id)?;
                if self.debug {
                    nebula_engine::log_plugin(
                        "opui",
                        &format!("SFTP 子系统已启动，根目录: {}", self.root.display()),
                    );
                }
                let fs = SftpFs::new(self.root.clone());
                russh_sftp::server::run(channel.into_stream(), fs).await;
                Ok(())
            }
            None => {
                session.channel_failure(channel_id)?;
                Ok(())
            }
        }
    }
}

// ===================== SFTP 子系统（文件系统处理器） =====================

/// 已打开句柄：文件或目录（目录带读取游标）。
enum Entry {
    File(File),
    Dir(Vec<SftpFile>, usize),
}

/// SFTP 文件系统处理器：所有操作限定在 `root` 内。
struct SftpFs {
    root: PathBuf,
    handles: HashMap<String, Entry>,
    next: u64,
}

impl SftpFs {
    fn new(root: PathBuf) -> Self {
        // 统一成真实路径：与 `canonicalize` 的结果比较时前缀才一致（Windows 会带 `\\?\`）。
        let root = fs::canonicalize(&root).unwrap_or(root);
        SftpFs {
            root,
            handles: HashMap::new(),
            next: 0,
        }
    }

    /// 将客户端虚拟路径解析为 `root` 下的物理路径；`..` 仅回退不会越权，含盘符的段一律拒绝。
    fn resolve(&self, p: &str) -> Result<PathBuf, StatusCode> {
        let mut segs: Vec<String> = Vec::new();
        for part in p.split(|c| c == '/' || c == '\\') {
            match part {
                "" | "." => {}
                ".." => {
                    segs.pop();
                }
                other => {
                    if other.contains(':') {
                        return Err(StatusCode::PermissionDenied);
                    }
                    segs.push(other.to_string());
                }
            }
        }
        let mut full = self.root.clone();
        for seg in &segs {
            full.push(seg);
        }
        // 防符号链接逃逸：最近存在的祖先规范化后必须仍在 root 内；
        // 悬空链接一律拒绝（写入会顺着它落到 root 之外）。
        let mut probe = full.clone();
        loop {
            match fs::canonicalize(&probe) {
                Ok(real) => {
                    return if real.starts_with(&self.root) {
                        Ok(full)
                    } else {
                        Err(StatusCode::PermissionDenied)
                    };
                }
                Err(_) => {
                    if let Ok(md) = fs::symlink_metadata(&probe) {
                        if md.file_type().is_symlink() {
                            return Err(StatusCode::PermissionDenied);
                        }
                    }
                    if probe == self.root {
                        return Ok(full);
                    }
                    match probe.parent() {
                        Some(parent) => probe = parent.to_path_buf(),
                        None => return Err(StatusCode::PermissionDenied),
                    }
                }
            }
        }
    }

    /// 归一化后的虚拟绝对路径（供 `realpath` 返回）。
    fn virtual_path(p: &str) -> String {
        let mut segs: Vec<&str> = Vec::new();
        for part in p.split(|c| c == '/' || c == '\\') {
            match part {
                "" | "." => {}
                ".." => {
                    segs.pop();
                }
                other => segs.push(other),
            }
        }
        if segs.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", segs.join("/"))
        }
    }

    fn new_handle(&mut self, entry: Entry) -> String {
        self.next += 1;
        let handle = format!("h{}", self.next);
        self.handles.insert(handle.clone(), entry);
        handle
    }
}

impl SftpHandler for SftpFs {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        Ok(Name {
            id,
            files: vec![SftpFile::dummy(Self::virtual_path(&path))],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let path = self.resolve(&filename)?;
        let mut opts = OpenOptions::new();
        if pflags.contains(OpenFlags::READ) {
            opts.read(true);
        }
        if pflags.contains(OpenFlags::WRITE) {
            opts.write(true);
        }
        if pflags.contains(OpenFlags::APPEND) {
            opts.append(true);
        }
        if pflags.contains(OpenFlags::CREATE) {
            if pflags.contains(OpenFlags::EXCLUDE) {
                opts.create_new(true);
            } else {
                opts.create(true);
            }
        }
        if pflags.contains(OpenFlags::TRUNCATE) {
            opts.truncate(true);
        }
        // 至少需要一种访问方式，否则 `OpenOptions` 会报错。
        if !pflags.contains(OpenFlags::READ)
            && !pflags.contains(OpenFlags::WRITE)
            && !pflags.contains(OpenFlags::APPEND)
        {
            opts.write(true);
        }
        let file = opts.open(&path).map_err(|e| io_status(&e))?;
        let handle = self.new_handle(Entry::File(file));
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, StatusCode> {
        self.handles.remove(&handle);
        Ok(status_ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let entry = self.handles.get_mut(&handle).ok_or(StatusCode::Failure)?;
        match entry {
            Entry::File(file) => {
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| io_status(&e))?;
                let mut buf = vec![0u8; len as usize];
                let n = file.read(&mut buf).map_err(|e| io_status(&e))?;
                if n == 0 {
                    return Err(StatusCode::Eof);
                }
                buf.truncate(n);
                Ok(Data { id, data: buf })
            }
            Entry::Dir(..) => Err(StatusCode::Failure),
        }
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let entry = self.handles.get_mut(&handle).ok_or(StatusCode::Failure)?;
        match entry {
            Entry::File(file) => {
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| io_status(&e))?;
                file.write_all(&data).map_err(|e| io_status(&e))?;
                let _ = file.flush();
                Ok(status_ok(id))
            }
            Entry::Dir(..) => Err(StatusCode::Failure),
        }
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let p = self.resolve(&path)?;
        let md = fs::symlink_metadata(&p).map_err(|e| io_status(&e))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&md),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let p = self.resolve(&path)?;
        let md = fs::metadata(&p).map_err(|e| io_status(&e))?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&md),
        })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        match self.handles.get(&handle) {
            Some(Entry::File(file)) => {
                let md = file.metadata().map_err(|e| io_status(&e))?;
                Ok(Attrs {
                    id,
                    attrs: FileAttributes::from(&md),
                })
            }
            Some(Entry::Dir(..)) => Ok(Attrs {
                id,
                attrs: FileAttributes::dummy(),
            }),
            None => Err(StatusCode::Failure),
        }
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let p = self.resolve(&path)?;
        apply_attrs(&p, &attrs)?;
        Ok(status_ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        match self.handles.get_mut(&handle) {
            Some(Entry::File(file)) => {
                if let Some(size) = attrs.size {
                    file.set_len(size).map_err(|e| io_status(&e))?;
                }
                if let Some(mode) = attrs.permissions {
                    let mut perm = file.metadata().map_err(|e| io_status(&e))?.permissions();
                    perm.set_readonly(mode & 0o200 == 0);
                    file.set_permissions(perm).map_err(|e| io_status(&e))?;
                }
                Ok(status_ok(id))
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        let p = self.resolve(&path)?;
        let rd = fs::read_dir(&p).map_err(|e| io_status(&e))?;
        let mut files = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let md = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            files.push(SftpFile::new(name, FileAttributes::from(&md)));
        }
        let handle = self.new_handle(Entry::Dir(files, 0));
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, StatusCode> {
        match self.handles.get_mut(&handle) {
            Some(Entry::Dir(files, cursor)) => {
                if *cursor >= files.len() {
                    return Err(StatusCode::Eof);
                }
                let remaining: Vec<SftpFile> = files[*cursor..].to_vec();
                *cursor = files.len();
                Ok(Name {
                    id,
                    files: remaining,
                })
            }
            _ => Err(StatusCode::Failure),
        }
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusCode> {
        let p = self.resolve(&filename)?;
        fs::remove_file(&p).map_err(|e| io_status(&e))?;
        Ok(status_ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let p = self.resolve(&path)?;
        fs::create_dir(&p).map_err(|e| io_status(&e))?;
        Ok(status_ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        let p = self.resolve(&path)?;
        fs::remove_dir(&p).map_err(|e| io_status(&e))?;
        Ok(status_ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, StatusCode> {
        let from = self.resolve(&oldpath)?;
        let to = self.resolve(&newpath)?;
        fs::rename(&from, &to).map_err(|e| io_status(&e))?;
        Ok(status_ok(id))
    }

    async fn readlink(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let p = self.resolve(&path)?;
        let target = fs::read_link(&p).map_err(|e| io_status(&e))?;
        Ok(Name {
            id,
            files: vec![SftpFile::dummy(target.to_string_lossy().to_string())],
        })
    }

    async fn symlink(
        &mut self,
        _id: u32,
        _linkpath: String,
        _targetpath: String,
    ) -> Result<Status, StatusCode> {
        // 跨平台创建符号链接差异较大（Windows 需特权），按「不支持」处理。
        Err(StatusCode::OpUnsupported)
    }
}

// ===================== 辅助函数 =====================

/// 构造「成功」状态应答。
fn status_ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

/// 将 `std::io::Error` 映射为 SFTP 状态码。
fn io_status(e: &std::io::Error) -> StatusCode {
    match e.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}

/// 应用 `setstat` 的属性（大小 / 只读），失败返回状态码。
fn apply_attrs(path: &PathBuf, attrs: &FileAttributes) -> Result<(), StatusCode> {
    if let Some(size) = attrs.size {
        let f = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| io_status(&e))?;
        f.set_len(size).map_err(|e| io_status(&e))?;
    }
    if let Some(mode) = attrs.permissions {
        let mut perm = fs::metadata(path).map_err(|e| io_status(&e))?.permissions();
        perm.set_readonly(mode & 0o200 == 0);
        fs::set_permissions(path, perm).map_err(|e| io_status(&e))?;
    }
    Ok(())
}

// ===================== config.yaml（[SFTP] 段）读写 =====================

/// 读取 `[SFTP]` 段配置。
fn load_sftp_config() -> SftpConfig {
    let root = load_root();
    SftpConfig {
        open: cfg_bool(&root, "SFTP", "启用", false),
        port: clamp_port(cfg_int(&root, "SFTP", "端口", DEFAULT_PORT)),
        username: cfg_str(&root, "SFTP", "用户名"),
        password: cfg_str(&root, "SFTP", "密码"),
        debug: cfg_bool(&root, "SFTP", "调试", false),
    }
}

fn clamp_port(v: i64) -> u16 {
    v.clamp(1, 65535) as u16
}

/// 写入 `[SFTP]` 段配置。
fn write_sftp_config(cfg: &SftpConfig) -> Result<(), String> {
    let mut root = load_root();
    cfg_set(&mut root, "SFTP", "启用", bool_str(cfg.open));
    cfg_set(&mut root, "SFTP", "端口", &cfg.port.to_string());
    cfg_set(&mut root, "SFTP", "用户名", &cfg.username);
    cfg_set(&mut root, "SFTP", "密码", &cfg.password);
    cfg_set(&mut root, "SFTP", "调试", bool_str(cfg.debug));
    save_root(&root)
}

// ===================== 测试 =====================

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::PublicKeyOrCertificate;
    use russh_sftp::client::SftpSession;
    use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

    struct TestClient;

    impl russh::client::Handler for TestClient {
        type Error = SshError;

        async fn check_server_key(
            &mut self,
            _key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    /// 端到端冒烟：启动服务端 → 口令登录 → sftp 子系统 → 读写/列举文件。
    #[test]
    fn sftp_roundtrip() {
        let root = std::env::temp_dir().join(format!("nebula_sftp_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let host_key = PrivateKey::random(&mut rand10::rng(), Algorithm::Ed25519).unwrap();
        let cfg = SftpConfig {
            open: true,
            port,
            username: "u".to_string(),
            password: "p".to_string(),
            debug: false,
        };
        let (shutdown, join) = spawn_server(listener, root.clone(), &cfg, host_key).unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let config = Arc::new(russh::client::Config::default());
            let mut session = russh::client::connect(config, ("127.0.0.1", port), TestClient)
                .await
                .unwrap();
            assert!(session
                .authenticate_password("u", "p")
                .await
                .unwrap()
                .success());
            let channel = session.channel_open_session().await.unwrap();
            channel.request_subsystem(true, "sftp").await.unwrap();
            let sftp = SftpSession::new(channel.into_stream()).await.unwrap();

            assert_eq!(sftp.canonicalize(".").await.unwrap(), "/");

            let mut file = sftp
                .open_with_flags(
                    "hello.txt",
                    OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::READ | OpenFlags::TRUNCATE,
                )
                .await
                .unwrap();
            file.write_all(b"hello").await.unwrap();
            file.flush().await.unwrap();
            file.rewind().await.unwrap();
            let mut content = String::new();
            file.read_to_string(&mut content).await.unwrap();
            assert_eq!(content, "hello");
            file.shutdown().await.unwrap();

            let mut names = Vec::new();
            for entry in sftp.read_dir("/").await.unwrap() {
                names.push(entry.file_name());
            }
            assert!(names.contains(&"hello.txt".to_string()));

            sftp.remove_file("/hello.txt").await.unwrap();
        });

        shutdown.shutdown("test done".to_string());
        let _ = join.join();
        let _ = fs::remove_dir_all(&root);
    }
}
