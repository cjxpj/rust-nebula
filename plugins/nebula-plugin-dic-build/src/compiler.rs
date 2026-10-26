use std::path::{Path, PathBuf};

/// 目标平台 → 运行器可执行文件名（与 crates/nebula-dic 各平台产物一致）。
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

const PAYLOAD_MAGIC: &[u8; 16] = b"NEBULADICPAYLOAD";

#[derive(Clone, Debug, Default)]
pub struct PackCaps {
    pub windows: bool,
    pub linux: bool,
    pub android: bool,
    pub runner: bool,
}

/// 探测本机可用的打包能力。
pub fn caps() -> PackCaps {
    let base = base_dir();
    PackCaps {
        windows: locate_runner(&base, "windows").is_ok(),
        linux: locate_runner(&base, "linux").is_ok(),
        android: base.join("android/gradlew.bat").is_file()
            || base.join("android/gradlew").is_file(),
        runner: locate_runner(&base, host_target()).is_ok(),
    }
}

/// 源码 / 发布根目录。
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

const RUNNER_MARKER: &[u8] = b"NEBULADIC-RUNNER-V1";

/// 判断给定文件是否为当前版本的运行器（含格式标记）。
fn is_valid_runner(p: &Path) -> bool {
    std::fs::read(p)
        .map(|b| b.windows(RUNNER_MARKER.len()).any(|w| w == RUNNER_MARKER))
        .unwrap_or(false)
}

/// 定位指定目标平台的随包预编译运行器，按优先级依次查找： 环境变量 NEBULA_DIC_RUNNER（文件名须与目标一致）→ 发布/打包目录 dist/<目标平台>/ （.vscode/tasks.json 的布局：dist/win、dis…
fn locate_runner(base: &Path, target: &str) -> Result<PathBuf, String> {
    let name = runner_name(target);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("NEBULA_DIC_RUNNER") {
        if Path::new(&p).file_name().and_then(|x| x.to_str()) == Some(name) {
            candidates.push(PathBuf::from(p));
        }
    }
    candidates.push(base.join("dist").join(target).join(name));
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

/// 把编译产物追加到可执行文件尾部（[产物][MAGIC][长度 u64 小端]），生成单文件运行器。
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

/// 执行打包。kind ∈ windows | linux | dll | android；返回产物路径。
pub fn build(kind: &str, out_dir: &str, dic_path: &str) -> Result<String, String> {
    let base = base_dir();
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

/// 把词库编译为单文件运行器（nebula-dic.exe / nebula-dic）——全程只用内置编译器， 不调用任何外部工具链。target ∈ windows | linux，决定使用 哪个平台的运行器
fn build_runner(
    base: &Path,
    out_dir: &str,
    dic_path: &str,
    target: &str,
) -> Result<String, String> {
    if dic_path.trim().is_empty() {
        return Err("词库路径不能为空".into());
    }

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

    let runner = locate_runner(base, target)?;

    let dst = Path::new(out_dir).join(runner_name(target));
    std::fs::copy(&runner, &dst).map_err(|e| format!("复制运行器失败：{}", e))?;
    append_payload(&dst, &artifact)?;
    Ok(dst.to_string_lossy().to_string())
}
