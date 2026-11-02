# Nebula Windows 桌面壳

> 本目录是**独立 Rust 工程**（`Cargo.toml` 内含空 `[workspace]` 表），
> 不属于仓库根 workspace，不参与 `cargo build --workspace` / `cargo test --workspace`。

## 定位

桌面壳负责常驻体验，**不承载词库引擎本体**：

- 系统托盘图标与菜单（打开面板 / 重载 / 退出）
- 单实例检查（避免重复托盘与端口占用）；二次启动时唤起已运行实例的面板
- **内嵌 WebView 窗口**（wry）：默认在应用内打开控制面板（`http://127.0.0.1:8080/nebula`）；
  WebView2 不可用或传 `--browser` 时回退系统默认浏览器
- 关窗只隐藏到托盘，进程继续驻留并保持宿主运行
- 开机自启（`-autostart` / `-noautostart`）与静默启动（`--silent` / `--autostart`）
- 拉起并管理引擎宿主 `nebula-host` 子进程（退出时优雅关闭）

> 内嵌窗口只承载面板页面，不把引擎编进桌面壳；面板前端仍然是 `pkg/cjxpj/管理面板` 直出的 Vue 产物。

引擎本体二选一：
1. **拉起 `nebula-host` 子进程**（本壳默认采用，与 `cargo run -p nebula-launcher --bin nebula-host` 一致）；
2. 或本进程内直接依赖 `nebula` 起 HTTP 服务（见 `Cargo.toml` 注释）。

## 命令行

| 参数 | 说明 |
| --- | --- |
| （无参数） | 正常启动：托盘常驻 + 启动宿主 + 就绪后在内嵌窗口打开面板 |
| `--browser` | 不创建内嵌窗口，用系统默认浏览器打开面板 |
| `--autostart` | 开机自启方式启动：切到 exe 所在目录、静默（不自动打开面板） |
| `--silent` | 静默启动（仅托盘，不自动打开面板） |
| `-autostart` | 注册开机自启（写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`） |
| `-noautostart` | 取消开机自启 |
| `-help` / `-v` | 帮助 / 版本 |

依赖 crates：`tray-icon`、`single-instance`、`opener`、`winit`、`wry`（Windows 走 WebView2，系统需已安装 WebView2 Runtime）。

## 默认行为

- 事件循环：winit 0.30 `ApplicationHandler`；托盘菜单事件按 200ms 周期轮询分发。
- 托盘图标：内嵌代码生成的 32×32 渐变圆角「N」图标，无需外部图片资源。
- 单实例：`single-instance` 命名互斥量判重；二次启动通过 `127.0.0.1:39876` 通知已运行实例打开面板。
- 面板就绪：轮询 `127.0.0.1:8080` 端口，连上后（或等待 15s 超时）自动打开面板。

## 所需工具链

- Rust（stable）+ MSVC 工具链（Windows）。
- 无需额外系统 SDK（`tray-icon`/`winit` 走 Win32）。

## 构建步骤

```powershell
cd desktop
cargo build --release
# 产物 target/release/nebula-desktop.exe
```

运行：

```powershell
.\target\release\nebula-desktop.exe
```

> 本壳会拉起 `nebula-host`：请先 `cargo build -p nebula-launcher --bin nebula-host`，并将其可执行文件放入
> 本壳同目录或 PATH（否则启动宿主会失败并打印提示，托盘仍可用）。

## 未完成项

- **未在 Windows 上实际运行联调**：托盘/单实例/宿主生命周期/内嵌 WebView 尚未跑过真机验证。
- 未提供打包/签名（`resource.syso`、版本信息、图标）。
