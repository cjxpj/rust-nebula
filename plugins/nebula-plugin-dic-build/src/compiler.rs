//! 词库编译核心（原引擎 `pack` 模块迁移至此）。
//!
//! 把词库编译为**只静态链接引擎**的单文件运行器（`crates/nebula-dic`）：
//! - `windows`/`linux`：用引擎**内置编译器**编译词库，并把编译产物**追加**到随包预编译的
//!   运行器副本尾部，生成单文件 exe/ELF —— 全程**不调用任何外部工具链**；
//! - `dll`：调用 `cargo build -p nebula-dll --release` 产出 `nebula.dll`/`libnebula.so`；
//! - `android`：若存在 `android/` 工程且 `gradlew` 可用，则执行 `assembleDebug` 产出 APK。

use std::path::{Path, PathBuf};

/// 目标平台 → 运行器可执行文件名（与 `crates/nebula-dic` 各平台产物一致）。
/// 与宿主平台**无关**：Windows 主机也能打 Linux 包，只要随包提供了 `nebula-dic`。
fn runner_name(target: &str) -> &'static str {
    if target == "windows" {
        "nebula-dic.exe"
    } else {
        "nebula-dic"
    }
}

/// 本机对应的打包目标（用于判断「本机运行器」是否就绪）。
fn host_target() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// 追加在可执行文件尾部的编译产物标识（16 字节）。文件末尾布局为
/// `[编译产物][MAGIC][长度 u64 小端]`；本常量与运行器
/// `nebula-dic` 的 `PAYLOAD_MAGIC` **必须保持一致**。
const PAYLOAD_MAGIC: &[u8; 16] = b"NEBULADICPAYLOAD";

/// 打包能力探测结果（供控制面板「编译」页展示可用项）。
#[derive(Clone, Debug, Default)]
pub struct PackCaps {
    pub windows: bool,
    pub linux: bool,
    pub android: bool,
    /// 随包预编译运行器（`nebula-dic`）是否就绪：「编译词库」所需（无需外部工具链）。
    pub runner: bool,
}

/// 探测本机可用的打包能力。
pub fn caps() -> PackCaps {
    let base = base_dir();
    PackCaps {
        // 目标是否可用 = 是否找得到该平台对应的预编译运行器（与宿主平台无关）。
        windows: locate_runner(&base, "windows").is_ok(),
        linux: locate_runner(&base, "linux").is_ok(),
        android: base.join("android/gradlew.bat").is_file()
            || base.join("android/gradlew").is_file(),
        runner: locate_runner(&base, host_target()).is_ok(),
    }
}

/// 源码 / 发布根目录。
///
/// 服务运行时会 `$设置工作目录 NebulaData$` 切换进程工作目录，故不能直接用相对 cwd 的路径：
/// 优先环境变量 `NEBULA_REPO_ROOT`，否则从当前工作目录向上查找含 `Cargo.toml` + `crates/`
/// 的目录（工作区根），仍找不到时退回「含 Cargo.toml 的目录」，最终回退当前工作目录。
fn base_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_REPO_ROOT") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut fallback: Option<PathBuf> = None;
    let mut cur: Option<&Path> = Some(cwd.as_path());
    while let Some(dir) = cur {
        if dir.join("Cargo.toml").is_file() {
            if dir.join("crates").is_dir() {
                return dir.to_path_buf();
            }
            if fallback.is_none() {
                fallback = Some(dir.to_path_buf());
            }
        }
        cur = dir.parent();
    }
    fallback.unwrap_or(cwd)
}

/// 运行器格式标记（与 `crates/nebula-dic` 运行器一致）：`locate_runner` 据此识别**当前版本**
/// 运行器，跳过过期/损坏的旧二进制。
const RUNNER_MARKER: &[u8] = b"NEBULADIC-RUNNER-V1";

/// 判断给定文件是否为**当前版本**的运行器（含格式标记）。
fn is_valid_runner(p: &Path) -> bool {
    std::fs::read(p)
        .map(|b| b.windows(RUNNER_MARKER.len()).any(|w| w == RUNNER_MARKER))
        .unwrap_or(false)
}

/// 定位**指定目标平台**的随包预编译运行器，按优先级依次查找：
/// 环境变量 `NEBULA_DIC_RUNNER`（文件名须与目标一致）→ 发布/打包目录 `dist/<目标平台>/`
/// （`.vscode/tasks.json` 的布局：`dist/win`、`dist/linux`）→ 交叉编译产物
/// `target/<triple>/release/` → 本机构建产物 `target/release`、`target/debug` →
/// 宿主可执行文件同目录（发布态随包提供）。
/// **优先 release**（体积更小，约 debug 的 1/2）；仅接受**当前版本**（含格式标记）者。
fn locate_runner(base: &Path, target: &str) -> Result<PathBuf, String> {
    let name = runner_name(target);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("NEBULA_DIC_RUNNER") {
        // 仅当文件名与目标一致时才采用，避免把 Windows 运行器当成 Linux 产物。
        if Path::new(&p).file_name().and_then(|x| x.to_str()) == Some(name) {
            candidates.push(PathBuf::from(p));
        }
    }
    // 发布/打包产物目录（dist/win、dist/linux）：跨平台打包的主要来源。
    candidates.push(base.join("dist").join(target).join(name));
    // 交叉编译产物：cargo zigbuild --target <triple> → target/<triple>/release/<name>。
    if let Ok(entries) = std::fs::read_dir(base.join("target")) {
        for e in entries.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                candidates.push(e.path().join("release").join(name));
            }
        }
    }
    candidates.push(base.join("target/release").join(name));
    candidates.push(base.join("target/debug").join(name));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // 发布态：运行器与宿主同目录随包提供。
            candidates.push(dir.join(name));
        }
    }

    for c in candidates {
        if is_valid_runner(&c) {
            return Ok(c);
        }
    }
    let plat = if target == "windows" {
        "Windows"
    } else {
        "Linux"
    };
    let hint = if target == "windows" {
        "请执行 cargo build -p nebula-dic --release（或用 .vscode 任务「打包 Windows 可执行」→ dist/win）"
    } else {
        "请先用 .vscode 任务「打包 Linux 可执行」交叉编译（cargo zigbuild --target x86_64-unknown-linux-gnu -p nebula-dic --release → dist/linux）"
    };
    Err(format!(
        "未找到当前版本的 {} 预编译运行器 {}：{}；也可用 NEBULA_DIC_RUNNER 指向该文件",
        plat, name, hint
    ))
}

/// 把编译产物追加到可执行文件尾部（`[产物][MAGIC][长度 u64 小端]`），生成单文件运行器。
fn append_payload(exe: &Path, artifact: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(exe)
        .map_err(|e| format!("打开产物文件失败：{}", e))?;
    f.write_all(artifact).map_err(|e| e.to_string())?;
    f.write_all(PAYLOAD_MAGIC).map_err(|e| e.to_string())?;
    f.write_all(&(artifact.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 执行打包。`kind` ∈ `windows` | `linux` | `dll` | `android`；返回产物路径。
/// `dic_path` 为待打包词库的**绝对路径**（`windows`/`linux` 用于编译并内嵌产物，其余分支忽略）。
pub fn build(kind: &str, out_dir: &str, dic_path: &str) -> Result<String, String> {
    let base = base_dir();
    // 相对 out_dir 按源码根解析（服务运行时会切工作目录）。
    let out_dir = if out_dir.trim().is_empty() {
        base.join("dist")
    } else {
        let p = PathBuf::from(out_dir);
        if p.is_absolute() {
            p
        } else {
            base.join(p)
        }
    };
    let out_dir = out_dir.to_string_lossy().to_string();
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    match kind {
        "dll" | "so" => {
            let status = std::process::Command::new("cargo")
                .args(["build", "-p", "nebula-dll", "--release"])
                .current_dir(&base)
                .status()
                .map_err(|e| format!("执行 cargo 失败：{}", e))?;
            if !status.success() {
                return Err("nebula-dll 构建失败".into());
            }
            let name = if cfg!(windows) {
                "nebula.dll"
            } else {
                "libnebula.so"
            };
            let src = base.join("target/release").join(name);
            if !src.is_file() {
                return Err(format!("未找到构建产物：{}", src.display()));
            }
            let dst = Path::new(&out_dir).join(name);
            std::fs::copy(&src, &dst).map_err(|e| e.to_string())?;
            Ok(dst.to_string_lossy().to_string())
        }
        "android" => {
            let android_root = base.join("android");
            let gradlew = if cfg!(windows) {
                android_root.join("gradlew.bat")
            } else {
                android_root.join("gradlew")
            };
            if !gradlew.is_file() {
                return Err("未找到 android/ 工程（缺少 gradlew）：请先补齐移动端工程".into());
            }
            let status = std::process::Command::new(&gradlew)
                .args(["assembleDebug"])
                .current_dir(&android_root)
                .status()
                .map_err(|e| format!("执行 gradlew 失败：{}", e))?;
            if !status.success() {
                return Err("Gradle assembleDebug 失败".into());
            }
            let apk = android_root.join("app/build/outputs/apk/debug/app-debug.apk");
            if !apk.is_file() {
                return Err("未找到 APK 产物".into());
            }
            let dst = Path::new(&out_dir).join("nebula.apk");
            std::fs::copy(&apk, &dst).map_err(|e| e.to_string())?;
            Ok(dst.to_string_lossy().to_string())
        }
        "windows" | "linux" | "exe" => {
            let target = if kind == "exe" { "windows" } else { kind };
            build_runner(&base, &out_dir, dic_path, target)
        }
        other => Err(format!("未知打包类型：{}", other)),
    }
}

/// 把词库编译为单文件运行器（`nebula-dic.exe` / `nebula-dic`）——全程只用**内置编译器**，
/// 不调用任何外部工具链。`target` ∈ `windows` | `linux`，决定使用 **哪个平台**的运行器
/// （与宿主平台无关；打 Linux 包只需本机存在 Linux 版 `nebula-dic`）。
///
/// 流程：
///   1. 用引擎内置编译器编译词库为可序列化产物（`parser::build_dic` + `MarshalBuildValue`）；
///   2. 定位该目标平台的随包预编译运行器；
///   3. 复制到产物目录，并把编译产物追加到文件尾部（运行时由运行器自读取）。
fn build_runner(
    base: &Path,
    out_dir: &str,
    dic_path: &str,
    target: &str,
) -> Result<String, String> {
    if dic_path.trim().is_empty() {
        return Err("词库路径不能为空".into());
    }

    // 1) 编译词库并序列化编译产物：静态插件直接用引擎；动态插件经宿主 ABI 回调。
    #[cfg(not(feature = "dynamic"))]
    let artifact = {
        let dic = nebula_engine::runner::NebulaDic::from_file(dic_path)
            .map_err(|e| format!("词库读取/编译失败：{}", e.message))?;
        nebula_engine::imports::marshal_build_value(&dic.data)
            .map_err(|e| format!("词库编译产物序列化失败：{}", e.message))?
    };
    #[cfg(feature = "dynamic")]
    let artifact =
        nebula_plugin_abi::compile_dic(dic_path).map_err(|e| format!("词库编译失败：{e}"))?;

    // 2) 定位该目标平台的随包预编译运行器。
    let runner = locate_runner(base, target)?;

    // 3) 复制到产物目录并追加编译产物，生成单文件运行器。
    let dst = Path::new(out_dir).join(runner_name(target));
    std::fs::copy(&runner, &dst).map_err(|e| format!("复制运行器失败：{}", e))?;
    append_payload(&dst, &artifact)?;
    Ok(dst.to_string_lossy().to_string())
}
