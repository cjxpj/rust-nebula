# Nebula Android 平台端（已实现，未真机联调）

> **状态：面板与保活已实现，未真机联调。** 本目录提供 Android 工程与对接说明，
> 不参与仓库根 `Cargo.toml` 的 workspace 构建。

## 现状

- 启动页 `MainActivity`：申请「所有文件访问 / 通知」权限 → 后台线程 `Nebula.run`
  启动引擎与 `127.0.0.1:8080` 服务 → 从 `pkg/初始化/资源/默认` 补齐数据目录缺失的
  `private/`、`public/` 默认文件（不覆盖已有文件）→ 探测 HTTP 就绪 → 启动前台保活服务 →
  注入手机端 6 个宿主函数 → WebView 打开控制面板（默认 `/nebula`）。
- 前台服务 `NebulaService`：常驻通知 + `PARTIAL_WAKE_LOCK`（每 9 分钟续期）+
  循环播放极低幅度波形音频（`res/raw/silence.wav`，播放器音量 0，避免被系统判为长时间零数据而暂停），返回 `START_STICKY`。
- WebView 已开启 JS / DOM Storage、禁用文件访问、允许本地 HTTP 明文；
  返回键先回退网页历史，再退到后台。
- Rust 侧核心为 `crates/nebula`；对外 C ABI 也由 `crates/nebula` 提供
  （`sdk` / `ffi` 模块，默认 `crate-type = ["rlib", "cdylib"]`，动态库产物 `libnebula.so`；静态库需显式 `cargo rustc --crate-type staticlib`）。
- 导出符号以 `crates/nebula/src/sdk.rs` 为准，例如：
  `NebulaInit` / `NebulaVersion` / `NebulaDicRun` / `NebulaDicRunTimeout` /
  `NebulaDicRunPrivate` / `NebulaDicRunEvent` / `NebulaDicRunWeb` /
  `NebulaSandboxScan` / `NebulaPollEvent` / `NebulaFreeString` 等。
- 本脚手架一律使用 Rust DLL 的真实符号，不臆造。

## 对接点

```
Kotlin(com.nebula.Nebula)  ──JNI──▶  jni_bridge.cpp  ──C ABI──▶  libnebula(.so/.a)
   external fun ...                   Java_com_nebula_...         crates/nebula
```

1. **Kotlin 封装**：`app/src/main/java/com/nebula/Nebula.kt`
   —— `System.loadLibrary("nebula")` + `external fun` 声明，全部返回 JSON 信封字符串。
2. **JNI 实现**：`app/src/main/cpp/jni_bridge.cpp`
   —— 把 jstring 转 UTF-8 调 C ABI，再把返回的 `char*` 转 jstring 并用 `NebulaFreeString` 释放，
   **不把裸指针暴露给 Kotlin**，避免宿主自行 `free()`。
3. **构建胶水**：`app/src/main/cpp/CMakeLists.txt` —— 编译桥接层并链接引擎。

### UTF 转换说明

Java 的 `GetStringUTFChars` 得到的是 **modified UTF-8**（与标准 UTF-8 在补充平面/代理对上不同）。
若词库含 emoji 等 4 字节字符，建议改用 `GetStringChars`（UTF-16）+ 手工编码为标准 UTF-8
（脚手架先用最简 `GetStringUTFChars`，已在 `jni_bridge.cpp` 顶部标注 TODO）。

## 宿主函数注入（手机端能力）

手机端 6 个函数 `设备信息` / `设备电量` / `发送通知` / `执行DEX` / `Shizuku检查` / `Shizuku执行`
**不在引擎内实现**（引擎已移除其占位注册），改由 Java 负责实现并通过 DLL 的通用注入导出注入：

```
Kotlin hostFunc(name, argsJson): String  ◀── nebula_host_call ──  NebulaInjectFunc
        ▲ 实现 6 个函数 / 采集设备数据            JNI trampoline         (crates/nebula)
```

- 注入入口：`Java_com_nebula_Nebula_injectHostFuncs`（`jni_bridge.cpp`），由 Kotlin 在引擎启动后调用一次；
  内部对 6 个函数逐一调用 `NebulaInjectFunc(name, l, unlimited, nebula_host_call)`（`l` 为最多参数个数，`unlimited` 为无上限开关）。
- Kotlin 契约：`Nebula` 实现 `fun hostFunc(name: String, argsJson: String): String`，返回 JSON 信封
  `{"ok":true,"data":...}` 或 `{"ok":false,"error":"..."}`；`data` 为字符串时即函数返回值，
  `argsJson` 是参数 JSON 数组（如 `["标题","内容"]`）。
- 回调可能来自任意线程：trampoline 已做 `AttachCurrentThread`；返回值须 `malloc` 分配（引擎读取后 `free`）。
- 注销：`NebulaRemoveFunc(name)`，或由 `NebulaClose` 统一回收。

## 所需工具链

- JDK 17、Android SDK（compileSdk 34 / minSdk 30）、Android NDK（r26+）。
- Rust：`rustup target add aarch64-linux-android x86_64-linux-android`
- `cargo install cargo-ndk`
- `ANDROID_NDK_HOME` 指向 NDK 目录。

## 构建步骤

### 1) 交叉编译引擎（二选一）

**动态链接（推荐）**——把引擎 `libnebula.so` 放进 `jniLibs/`：

```powershell
cargo ndk -t arm64-v8a -t x86_64 -o android/app/src/main/jniLibs build -p nebula --features full --release
# 此时 jniLibs/arm64-v8a/libnebula.so、jniLibs/x86_64/libnebula.so 就位。
# 桥接层需另命名为 libnebula_jni.so，Kotlin 放开双库加载注释
# （引擎产物已是 libnebula.so，与桥接层不同名，无需改名）。
```

**静态链接（可选）**——默认构建只产出 rlib / cdylib，静态库需显式生成：

```powershell
# 按 Android 目标自行指定 target / 链接器，再追加 --crate-type staticlib
cargo rustc -p nebula --features full --release --lib --crate-type staticlib
# 得到 libnebula.a 后放到 android/app/src/main/cpp/prebuilt/<ANDROID_ABI>/libnebula.a
# 目录名需与 Gradle 的 abiFilters 对应（arm64-v8a / x86_64）。
```

### 2) 打包 APK

```powershell
cd android
./gradlew :app:assembleDebug
```

> 说明：`cargo-ndk` 输出的目标目录名（`arm64-v8a`）需与 `app/build.gradle.kts` 的
> `abiFilters` 一致；若使用 `--target` 形式请自行调整目录名。

## 未完成项

- **未真机联调**：未在真机/模拟器验证加载、权限与调用。
- 数据目录固定为 `/storage/emulated/0/Documents/Nebula`，如需可改为应用私有目录 + SAF。
- 引擎 HTTP 服务目前只监听 `127.0.0.1:8080`，不对外暴露。
- 前台保活服务、通知、Shizuku 提权等特性**桥接入口已就位**（见「宿主函数注入」），
  Kotlin 侧 `hostFunc` 已实现通知 / Shizuku / DEX / Termux 终端，但尚未在真机上验证权限与提交流程。
- `NebulaCloudServe`（网站词库公开访问）、机器人相关符号在 SDK 中为「暂未实现」，Android 端同样不可用。
- 未提供 `gradle/wrapper`；需本机 Gradle 8.x 或用 Android Studio 打开生成。
