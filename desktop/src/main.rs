//! # nebula-desktop
//!
//! Nebula Windows 桌面壳：系统托盘图标 + 单实例 + 拉起/关闭引擎宿主 `nebula-host` +
//! openUrl（用默认浏览器打开控制面板）+ 开机自启。
//!
//! ## 定位
//! 桌面壳**不承载词库引擎本体**，只负责常驻体验：托盘菜单、单实例、开机自启、
//! 打开控制面板，并负责拉起/关闭引擎宿主 `nebula-host` 子进程。
//!
//! ## 命令行
//! - 无参数         正常启动：托盘常驻 + 启动宿主 + 就绪后打开面板
//! - `--autostart`  开机自启方式启动：切到 exe 所在目录、静默（不自动打开面板）
//! - `--silent`     静默启动（仅托盘，不自动打开面板）
//! - `-autostart`   注册开机自启（写 `HKCU\...\Run`）
//! - `-noautostart` 取消开机自启
//! - `-help` / `-v` 帮助 / 版本

use std::error::Error;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use single_instance::SingleInstance;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
    TrayIcon, TrayIconBuilder,
};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

/// 控制面板地址（与引擎 `$create_server :8080$` 默认端口一致；服务端为面板注入 base）。
const PANEL_URL: &str = "http://127.0.0.1:8080/nebula";

/// 控制面板监听端口（用于探测宿主是否就绪）。
const HOST_PORT: u16 = 8080;

/// 单实例 key（Windows 上表现为命名互斥量，需全局唯一）。
const INSTANCE_KEY: &str = "nebula-desktop-single-instance";

/// 单实例 IPC 端口：二次启动时用本机回环端口通知已运行实例「唤起面板」。
const IPC_PORT: u16 = 39876;

/// 引擎宿主可执行文件名（与 `cargo run -p nebula-host` 一致）。
const HOST_EXE: &str = "nebula-host";

/// 等待宿主面板就绪的上限；超过后即使未探测到端口也打开面板（宿主可能在别处运行）。
const HOST_READY_TIMEOUT: Duration = Duration::from_secs(15);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // 终止性命令（帮助/版本/自启开关）直接处理并退出。
    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }

    let is_autostart = args.iter().any(|a| a == "--autostart");
    let silent = is_autostart || args.iter().any(|a| a == "--silent");

    // 开机自启时切到 exe 所在目录，保证相对路径资源稳定。
    if is_autostart {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let _ = std::env::set_current_dir(dir);
            }
        }
    }

    // 1) 单实例：已有实例则通知其唤起面板，然后退出（避免重复托盘与端口占用）。
    //    `instance` 需存活至进程结束，故绑定在 main 栈上。
    let instance = SingleInstance::new(INSTANCE_KEY)?;
    if !instance.is_single() {
        notify_existing_instance();
        return Ok(());
    }

    // 2) 主事件循环（承载托盘消息泵）；用户事件用于 IPC 唤起面板。
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    start_ipc_listener(proxy.clone());

    let mut app = App::new(silent);
    event_loop.run_app(&mut app)?;

    // 5) 退出前优雅关闭宿主子进程。
    app.shutdown();
    Ok(())
}

/// 进程内用户事件（唤醒事件循环）。
enum UserEvent {
    /// 二次启动请求唤起面板。
    ShowPanel,
}

/// 来自事件循环的用户事件承载类型之外的菜单项 id。
#[derive(Clone)]
struct MenuIds {
    open: MenuId,
    reload: MenuId,
    quit: MenuId,
}

/// 桌面壳应用状态。
struct App {
    silent: bool,
    initialized: bool,
    panel_opened: bool,
    started: Instant,
    tray: Option<TrayIcon>,
    ids: Option<MenuIds>,
    host: Option<HostProcess>,
}

impl App {
    fn new(silent: bool) -> Self {
        Self {
            silent,
            initialized: false,
            panel_opened: false,
            started: Instant::now(),
            tray: None,
            ids: None,
            host: None,
        }
    }

    /// 退出前优雅关闭宿主子进程。
    fn shutdown(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.shutdown();
        }
    }

    /// 打开控制面板并按需标记「已打开」。
    fn open_panel(&mut self) {
        open_panel(PANEL_URL);
        self.panel_opened = true;
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // 只初始化一次（resumed 可能被多次调用）。
        if self.initialized {
            return;
        }
        self.initialized = true;

        // 2) 创建系统托盘图标与菜单。
        match build_tray() {
            Ok((tray, ids)) => {
                self.tray = Some(tray);
                self.ids = Some(ids);
            }
            Err(e) => eprintln!("[nebula-desktop] 创建托盘失败：{e}"),
        }

        // 3) 启动引擎宿主子进程。
        match HostProcess::spawn() {
            Ok(host) => self.host = Some(host),
            Err(e) => eprintln!(
                "[nebula-desktop] 启动 nebula-host 失败：{e}（请先 cargo build -p nebula-host，\
                 或将 nebula-host 放入同目录/PATH）"
            ),
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ShowPanel => self.open_panel(),
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, _event: WindowEvent) {
        // 桌面壳无自建窗口（面板走默认浏览器），无需处理窗口事件。
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 4) 托盘菜单事件：tray-icon 经全局通道投递，需在此轮询分发。
        //    先克隆出 id 表，避免在循环内对 self 的可变借用与不可变借用冲突。
        let ids = self.ids.clone();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let Some(ids) = &ids else { continue };
            if ev.id == ids.open {
                self.open_panel();
            } else if ev.id == ids.reload {
                reload_panel();
            } else if ev.id == ids.quit {
                self.shutdown();
                event_loop.exit();
                return;
            }
        }

        // 宿主就绪（或等待超时）后自动打开面板，仅一次、非静默模式。
        if !self.silent && !self.panel_opened {
            let timed_out = self.started.elapsed() >= HOST_READY_TIMEOUT;
            if host_ready() || timed_out {
                self.open_panel();
            }
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }
}

/// 菜单事件轮询周期。
const TICK: Duration = Duration::from_millis(200);

/// 构建托盘：菜单项「打开面板 / 重载面板 / 退出」，并使用内嵌生成的图标。
fn build_tray() -> Result<(TrayIcon, MenuIds), Box<dyn Error>> {
    let menu = Menu::new();
    let open_item = MenuItem::new("打开面板", true, None);
    let reload_item = MenuItem::new("重载面板", true, None);
    let quit_item = MenuItem::new("退出", true, None);
    menu.append_items(&[
        &open_item,
        &reload_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])?;

    let ids = MenuIds {
        open: open_item.id().clone(),
        reload: reload_item.id().clone(),
        quit: quit_item.id().clone(),
    };

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Nebula")
        .with_icon(app_icon())
        .build()?;

    Ok((tray, ids))
}

/// 用系统默认浏览器打开指定 URL。
///
/// `opener` 在 Windows 上等价于 `rundll32 url.dll,FileProtocolHandler <url>`；
/// macOS/Linux 分别走 `open` / `xdg-open`。
fn open_panel(url: &str) {
    if let Err(e) = opener::open(url) {
        eprintln!("[nebula-desktop] 打开面板失败：{e}");
    }
}

/// 重载面板：面板为无状态前端，重新打开即可拉取最新状态。
fn reload_panel() {
    open_panel(PANEL_URL);
}

// ---------- 宿主子进程 ----------

/// 引擎宿主子进程包装：负责启动与退出时优雅关闭。
struct HostProcess {
    child: Child,
}

impl HostProcess {
    /// 启动 `nebula-host`：优先同目录可执行文件，否则回退到 PATH 中的命令名。
    fn spawn() -> std::io::Result<Self> {
        let exe_name = if cfg!(windows) {
            "nebula-host.exe"
        } else {
            "nebula-host"
        };
        let local = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join(exe_name)));
        let program = match local {
            Some(p) if p.is_file() => p,
            _ => std::path::PathBuf::from(HOST_EXE),
        };
        let child = Command::new(program).spawn()?;
        Ok(Self { child })
    }

    /// 结束子进程（对应退出清理）。
    fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 探测宿主 HTTP 是否已就绪（能否连接控制面板端口）。
fn host_ready() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], HOST_PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

// ---------- 单实例 IPC ----------

/// 二次启动：连接已运行实例的 IPC 端口并请求唤起面板。
fn notify_existing_instance() {
    if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", IPC_PORT)) {
        let _ = stream.write_all(b"show");
    }
}

/// 已运行实例侧：监听 IPC 端口，收到请求即通过事件循环代理唤起面板。
fn start_ipc_listener(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let Ok(listener) = TcpListener::bind(("127.0.0.1", IPC_PORT)) else {
            return;
        };
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 16];
            let _ = stream.read(&mut buf);
            if proxy.send_event(UserEvent::ShowPanel).is_err() {
                break;
            }
        }
    });
}

// ---------- 开机自启（写 HKCU\...\Run） ----------

#[cfg(windows)]
const AUTOSTART_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const AUTOSTART_VALUE: &str = "Nebula";

/// 注册开机自启：写入 `HKCU\...\Run`，值为 `<exe> --autostart`。
#[cfg(windows)]
fn install_autostart() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let data = format!("\"{}\" --autostart", exe.display());
    let status = Command::new("reg")
        .args([
            "add",
            AUTOSTART_RUN_KEY,
            "/v",
            AUTOSTART_VALUE,
            "/t",
            "REG_SZ",
            "/d",
            &data,
            "/f",
        ])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("reg add 失败"))
    }
}

/// 取消开机自启。
#[cfg(windows)]
fn uninstall_autostart() -> std::io::Result<()> {
    let status = Command::new("reg")
        .args(["delete", AUTOSTART_RUN_KEY, "/v", AUTOSTART_VALUE, "/f"])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("reg delete 失败（可能本就未设置）"))
    }
}

// ---------- 命令行 ----------

/// 处理终止性命令；返回 `Some(退出码)` 表示应直接退出，`None` 表示继续正常启动。
fn handle_cli(args: &[String]) -> Option<i32> {
    if args.is_empty() {
        return None;
    }
    let has = |s: &str| args.iter().any(|a| a == s);

    if has("-help") || has("--help") {
        print_help();
        return Some(0);
    }
    if has("-v") || has("--version") {
        println!("nebula-desktop {}", env!("CARGO_PKG_VERSION"));
        return Some(0);
    }
    if has("-autostart") {
        #[cfg(windows)]
        {
            return Some(match install_autostart() {
                Ok(()) => {
                    println!("已设置为开机启动");
                    0
                }
                Err(e) => {
                    eprintln!("设置开机启动失败：{e}");
                    1
                }
            });
        }
        #[cfg(not(windows))]
        {
            eprintln!("开机自启仅支持 Windows");
            return Some(1);
        }
    }
    if has("-noautostart") {
        #[cfg(windows)]
        {
            return Some(match uninstall_autostart() {
                Ok(()) => {
                    println!("已取消开机启动");
                    0
                }
                Err(e) => {
                    eprintln!("取消开机启动失败：{e}");
                    1
                }
            });
        }
        #[cfg(not(windows))]
        {
            eprintln!("开机自启仅支持 Windows");
            return Some(1);
        }
    }

    // --autostart / --silent 非终止性，交由 main 继续正常启动流程。
    None
}

fn print_help() {
    println!("nebula-desktop —— Nebula 桌面壳（托盘 / 单实例 / 开机自启）");
    println!("（无参数）        正常启动：托盘常驻 + 启动宿主 + 打开面板");
    println!("--autostart      开机自启方式启动（切到 exe 目录、静默）");
    println!("--silent         静默启动（仅托盘，不自动打开面板）");
    println!("-autostart       注册开机自启");
    println!("-noautostart     取消开机自启");
    println!("-help            显示帮助");
    println!("-v               显示版本");
}

// ---------- 图标 ----------

/// 托盘图标尺寸（像素，正方形）。
const ICON_SIZE: i32 = 32;

/// 生成托盘图标：竖直渐变圆角底 + 白色「N」，无需外部图片资源。
fn app_icon() -> tray_icon::Icon {
    let s = ICON_SIZE;
    let mut rgba = vec![0u8; (s * s * 4) as usize];

    // 底：竖直渐变 #2563eb → #7c3aed 的圆角方形。
    let (a, b) = ([0x25u8, 0x63, 0xeb], [0x7cu8, 0x3a, 0xed]);
    for y in 0..s {
        let t = y as f32 / (s - 1) as f32;
        for x in 0..s {
            if !in_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, s as f32, s as f32, 7.0) {
                continue;
            }
            let i = ((y * s + x) * 4) as usize;
            rgba[i] = lerp(a[0], b[0], t);
            rgba[i + 1] = lerp(a[1], b[1], t);
            rgba[i + 2] = lerp(a[2], b[2], t);
            rgba[i + 3] = 255;
        }
    }

    // 前景：白色「N」（左竖 / 斜杠 / 右竖）。
    let white = [255u8, 255, 255, 255];
    draw_seg(&mut rgba, s, 10.5, 8.0, 10.5, 24.0, 2.4, white);
    draw_seg(&mut rgba, s, 10.5, 8.0, 21.5, 24.0, 2.4, white);
    draw_seg(&mut rgba, s, 21.5, 8.0, 21.5, 24.0, 2.4, white);

    tray_icon::Icon::from_rgba(rgba, s as u32, s as u32).expect("托盘图标数据非法")
}

/// 颜色分量线性插值（`t` 取 [0,1]）。
fn lerp(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

/// 点是否落在圆角矩形内（圆角半径 `r`）。
fn in_rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
    let cx = x.clamp(r, w - r);
    let cy = y.clamp(r, h - r);
    let (dx, dy) = (x - cx, y - cy);
    dx * dx + dy * dy <= r * r
}

/// 以给定半径在 RGBA 缓冲上绘制一条线段（圆头）。
fn draw_seg(
    rgba: &mut [u8],
    size: i32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    c: [u8; 4],
) {
    let minx = (x0.min(x1) - radius).floor().max(0.0) as i32;
    let maxx = ((x0.max(x1) + radius).ceil() as i32).min(size - 1);
    let miny = (y0.min(y1) - radius).floor().max(0.0) as i32;
    let maxy = ((y0.max(y1) + radius).ceil() as i32).min(size - 1);
    for y in miny..=maxy {
        for x in minx..=maxx {
            if dist_to_seg(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1) <= radius {
                let i = ((y * size + x) * 4) as usize;
                if i + 4 <= rgba.len() {
                    rgba[i..i + 4].copy_from_slice(&c);
                }
            }
        }
    }
}

/// 点到线段的距离。
fn dist_to_seg(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (x0 + t * dx, y0 + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}
