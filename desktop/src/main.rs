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
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use wry::WebViewBuilder;

const PANEL_URL: &str = "http://127.0.0.1:8080/nebula";

const HOST_PORT: u16 = 8080;

const INSTANCE_KEY: &str = "nebula-desktop-single-instance";

const IPC_PORT: u16 = 39876;

const HOST_EXE: &str = "nebula-host";

const HOST_READY_TIMEOUT: Duration = Duration::from_secs(15);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if let Some(code) = handle_cli(&args) {
        std::process::exit(code);
    }

    let is_autostart = args.iter().any(|a| a == "--autostart");
    let silent = is_autostart || args.iter().any(|a| a == "--silent");
    // 默认在内嵌 WebView 里打开面板；--browser 回退到系统默认浏览器。
    let embedded = !args.iter().any(|a| a == "--browser");

    if is_autostart {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let _ = std::env::set_current_dir(dir);
            }
        }
    }

    let instance = SingleInstance::new(INSTANCE_KEY)?;
    if !instance.is_single() {
        notify_existing_instance();
        return Ok(());
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    start_ipc_listener(proxy.clone());

    let mut app = App::new(silent, embedded);
    event_loop.run_app(&mut app)?;

    app.shutdown();
    Ok(())
}

enum UserEvent {
    ShowPanel,
}

#[derive(Clone)]
struct MenuIds {
    open: MenuId,
    reload: MenuId,
    quit: MenuId,
}

struct App {
    silent: bool,
    embedded: bool,
    initialized: bool,
    panel_opened: bool,
    started: Instant,
    tray: Option<TrayIcon>,
    ids: Option<MenuIds>,
    host: Option<HostProcess>,
    window: Option<Window>,
    webview: Option<wry::WebView>,
}

impl App {
    fn new(silent: bool, embedded: bool) -> Self {
        Self {
            silent,
            embedded,
            initialized: false,
            panel_opened: false,
            started: Instant::now(),
            tray: None,
            ids: None,
            host: None,
            window: None,
            webview: None,
        }
    }

    /// 退出前优雅关闭宿主子进程。
    fn shutdown(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.shutdown();
        }
    }

    /// 打开控制面板：优先内嵌 WebView，失败或 `--browser` 时走系统浏览器。
    fn open_panel(&mut self) {
        if let (Some(window), Some(webview)) = (&self.window, &self.webview) {
            let _ = webview.load_url(PANEL_URL);
            let _ = webview.set_visible(true);
            window.set_visible(true);
            window.focus_window();
            let _ = webview.focus();
        } else {
            open_panel(PANEL_URL);
        }
        self.panel_opened = true;
    }

    /// 重载面板：内嵌时刷新当前页，否则重新打开浏览器。
    fn reload(&mut self) {
        if let Some(webview) = &self.webview {
            if let Err(e) = webview.reload() {
                eprintln!("[nebula-desktop] 重载面板失败：{e}");
            }
        } else {
            open_panel(PANEL_URL);
        }
    }

    /// 关闭窗口只隐藏，进程继续驻留托盘。
    fn hide_window(&mut self) {
        if let Some(window) = &self.window {
            window.set_visible(false);
        }
        if let Some(webview) = &self.webview {
            let _ = webview.set_visible(false);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.initialized {
            return;
        }
        self.initialized = true;

        match build_tray() {
            Ok((tray, ids)) => {
                self.tray = Some(tray);
                self.ids = Some(ids);
            }
            Err(e) => eprintln!("[nebula-desktop] 创建托盘失败：{e}"),
        }

        match HostProcess::spawn() {
            Ok(host) => self.host = Some(host),
            Err(e) => eprintln!(
                "[nebula-desktop] 启动 nebula-host 失败：{e}（请先 cargo build -p nebula-launcher --bin nebula-host，\
                 或将 nebula-host 放入同目录/PATH）"
            ),
        }

        if self.embedded {
            match build_webview(event_loop) {
                Ok((window, webview)) => {
                    self.window = Some(window);
                    self.webview = Some(webview);
                }
                Err(e) => {
                    eprintln!(
                        "[nebula-desktop] 内嵌 WebView 初始化失败：{e}；回退到系统浏览器（可加 --browser 跳过内嵌）"
                    );
                    self.embedded = false;
                }
            }
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ShowPanel => self.open_panel(),
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().map(Window::id) != Some(id) {
            return;
        }
        match event {
            // 关窗只隐藏，托盘常驻并继续提供宿主服务。
            WindowEvent::CloseRequested => self.hide_window(),
            WindowEvent::Destroyed => {
                self.window = None;
                self.webview = None;
            }
            WindowEvent::Resized(_) => {
                // Windows / macOS 下 wry 会跟随父窗口自动调整；Linux 需要手动 set_bounds。
                #[cfg(target_os = "linux")]
                if let (Some(window), Some(webview)) = (&self.window, &self.webview) {
                    let size = window.inner_size();
                    let _ = webview.set_bounds(wry::Rect {
                        position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
                        size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                            size.width,
                            size.height,
                        )),
                    });
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let ids = self.ids.clone();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let Some(ids) = &ids else { continue };
            if ev.id == ids.open {
                self.open_panel();
            } else if ev.id == ids.reload {
                self.reload();
            } else if ev.id == ids.quit {
                self.shutdown();
                event_loop.exit();
                return;
            }
        }

        if !self.silent && !self.panel_opened {
            let timed_out = self.started.elapsed() >= HOST_READY_TIMEOUT;
            if host_ready() || timed_out {
                self.open_panel();
            }
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + TICK));
    }
}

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
fn open_panel(url: &str) {
    if let Err(e) = opener::open(url) {
        eprintln!("[nebula-desktop] 打开面板失败：{e}");
    }
}

/// 创建主窗口与内嵌 WebView；WebView2 / WebKit 缺失时返回错误，由调用方回退浏览器。
fn build_webview(event_loop: &ActiveEventLoop) -> Result<(Window, wry::WebView), Box<dyn Error>> {
    let window = event_loop.create_window(
        Window::default_attributes()
            .with_title("Nebula")
            .with_inner_size(LogicalSize::new(1200.0, 800.0))
            .with_visible(false),
    )?;
    let webview = WebViewBuilder::new()
        .with_url("about:blank")
        .with_devtools(cfg!(debug_assertions))
        .build(&window)?;
    Ok((window, webview))
}

struct HostProcess {
    child: Child,
}

impl HostProcess {
    /// 启动 nebula-host 宿主：优先同目录可执行文件，否则回退到 PATH 中的命令名。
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

#[cfg(windows)]
const AUTOSTART_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const AUTOSTART_VALUE: &str = "Nebula";

/// 注册开机自启：写入 HKCU\...\Run，值为 <exe> --autostart。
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

/// 处理终止性命令；返回 Some(退出码) 表示应直接退出，None 表示继续正常启动。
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

    None
}

fn print_help() {
    println!("nebula-desktop —— Nebula 桌面壳（托盘 / 单实例 / 开机自启）");
    println!("（无参数）        正常启动：托盘常驻 + 启动宿主 + 内嵌窗口打开面板");
    println!("--browser        面板改用系统默认浏览器打开（不创建内嵌窗口）");
    println!("--autostart      开机自启方式启动（切到 exe 目录、静默）");
    println!("--silent         静默启动（仅托盘，不自动打开面板）");
    println!("-autostart       注册开机自启");
    println!("-noautostart     取消开机自启");
    println!("-help            显示帮助");
    println!("-v               显示版本");
}

const ICON_SIZE: i32 = 32;

/// 生成托盘图标：竖直渐变圆角底 + 白色「N」，无需外部图片资源。
fn app_icon() -> tray_icon::Icon {
    let s = ICON_SIZE;
    let mut rgba = vec![0u8; (s * s * 4) as usize];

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

    let white = [255u8, 255, 255, 255];
    draw_seg(&mut rgba, s, 10.5, 8.0, 10.5, 24.0, 2.4, white);
    draw_seg(&mut rgba, s, 10.5, 8.0, 21.5, 24.0, 2.4, white);
    draw_seg(&mut rgba, s, 21.5, 8.0, 21.5, 24.0, 2.4, white);

    tray_icon::Icon::from_rgba(rgba, s as u32, s as u32).expect("托盘图标数据非法")
}

/// 颜色分量线性插值（t 取 [0,1]）。
fn lerp(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

/// 点是否落在圆角矩形内（圆角半径 r）。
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
