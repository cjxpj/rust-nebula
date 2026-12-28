use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::{Engine, EngineConfig};
use serde_json::json;

static STARTED: AtomicBool = AtomicBool::new(false);
static RUNTIME_INFO: Mutex<Option<String>> = Mutex::new(None);

/// 启动词库库与 HTTP 服务（Android 入口）。
#[no_mangle]
pub extern "C" fn NebulaRun(cfg_json: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    crate::api::ffi::guard(|| {
        // Android 不走启动器 main，需要在这里建立 stdout 捕获管道，
        // 否则 $打印 / $日志 / 启动横幅不会进入控制台环形缓冲，面板「在线终端」无日志。
        crate::host::console::start_stdout_capture();
        if STARTED.load(Ordering::SeqCst) {
            if let Some(info) = RUNTIME_INFO.lock().ok().and_then(|g| g.clone()) {
                return info;
            }
        }

        let raw = unsafe { crate::api::ffi::cstr(cfg_json) };
        let cfg: serde_json::Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));
        let app_dir = cfg
            .get("appDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if app_dir.is_empty() {
            return crate::api::ffi::err_env("NebulaRun 缺少 appDir");
        }
        let listen = cfg
            .get("listen")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "127.0.0.1:8080".to_string());

        let _ = std::fs::create_dir_all(&app_dir);
        if let Err(e) = std::env::set_current_dir(&app_dir) {
            return crate::api::ffi::err_env(format!("切换工作目录失败：{e}"));
        }
        // 若宿主下发了 zstd 资源包（APK assets 里的单个高压缩归档），解压到 appDir。
        // Kotlin 只负责把 assets 里的 .bin 拷到 appDir，不需要懂 zstd。
        if let Some(pack) = cfg
            .get("resPack")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if let Err(e) = extract_res_pack(
                std::path::Path::new(pack),
                std::path::Path::new(&app_dir),
            ) {
                return crate::api::ffi::err_env(format!("解压内置资源失败：{e}"));
            }
        }
        // 平台下发数据目录：锁定后 `$设置工作目录` 不再覆盖。
        crate::base::paths::lock_app_dir(&app_dir);
        crate::net::http::set_default_listen(&listen);
        if let Ok(mut g) = super::app_dir().lock() {
            *g = app_dir.clone();
        }
        // Android 端 pkg/ 与启动库 start/ 都在 appDir 下（没有 start/ 时回退单个 start.n）。
        crate::base::paths::set_program_dir(&app_dir);

        let config = EngineConfig {
            log_dir: String::new(),
            debug: super::debug_flag().load(Ordering::SeqCst),
            on_uncaught: None,
        };
        let mut engine = Box::new(Engine::new(config));
        if let Err(e) = engine.run() {
            return crate::api::ffi::err_env(format!("启动失败：{}", e));
        }
        // 与桌面启动器一致：优先执行 `<appDir>/start/` 目录（合并目录下全部 .n 后跑 main）。
        // 启动词库的 [f]初始化 会 $创建服务器$ + .启动()，[f]main 广播服务器启动给面板库挂路由。
        // 没有 start/ 时回退到单个 start.n；错误必须回传，否则宿主只能看到 ok 却白屏。
        let root = std::path::Path::new(&app_dir);
        let start_dir = root.join("start");
        let boot = if start_dir.is_dir() {
            engine.run_start_dir(&start_dir)
        } else {
            let file = root.join("start.n");
            if file.is_file() {
                engine.run_start(&file)
            } else {
                Ok(String::new())
            }
        };
        let boot_out = match boot {
            Ok(s) => s,
            Err(e) => return crate::api::ffi::err_env(format!("启动词库执行失败：{e}")),
        };
        let _alive: &'static Engine = Box::leak(engine);

        let info = crate::api::ffi::ok_env(json!({
            "listen": listen,
            "opuiUrl": "/nebula",
            "boot": boot_out.chars().take(600).collect::<String>(),
            "progDir": crate::base::paths::program_dir(),
            "appDir": crate::base::paths::app_dir(),
            "pkgExists": crate::runtime::dict::imports::is_package_dir(
                &std::path::Path::new(&app_dir).join("pkg/管理面板").to_string_lossy()
            )
        }));
        STARTED.store(true, Ordering::SeqCst);
        if let Ok(mut g) = RUNTIME_INFO.lock() {
            *g = Some(info.clone());
        }
        info
    })
}

/// 从 nebula-res-pack 生成的 zstd 归档解压到 appDir。
/// 条目名带 `pkg/` / `start/` 前缀；先拒绝绝对路径、`..`、盘符，拼接后再规范化校验最终落点仍在 appDir 内。
fn extract_res_pack(pack: &std::path::Path, app_dir: &std::path::Path) -> Result<(), String> {
    let data = std::fs::read(pack).map_err(|e| format!("读取资源包失败：{e}"))?;
    let body = zstd::stream::decode_all(&data[..]).map_err(|e| format!("zstd 解压失败：{e}"))?;
    // 目标根目录先规范化：后面每个条目都以它为前缀基准，挡掉 zip-slip / 符号链接逃逸。
    let root = std::fs::canonicalize(app_dir)
        .map_err(|e| format!("无法规范化目标目录（{}）：{e}", app_dir.display()))?;
    let mut cur = 0usize;
    while cur < body.len() {
        if cur + 2 > body.len() {
            return Err("资源包截断（名字长度）".to_string());
        }
        let name_len = u16::from_le_bytes(body[cur..cur + 2].try_into().unwrap()) as usize;
        cur += 2;
        if cur + name_len + 4 > body.len() {
            return Err("资源包截断（名字/数据长度）".to_string());
        }
        let name = std::str::from_utf8(&body[cur..cur + name_len])
            .map_err(|_| "资源名不是 UTF-8".to_string())?;
        cur += name_len;
        let data_len = u32::from_le_bytes(body[cur..cur + 4].try_into().unwrap()) as usize;
        cur += 4;
        if cur + data_len > body.len() {
            return Err("资源包截断（数据）".to_string());
        }
        let rel = name.replace('\\', "/");
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains(':')
            || rel.split('/').any(|p| p.is_empty() || p == "." || p == "..")
        {
            return Err(format!("资源包路径非法：{name}"));
        }
        // 逐级校验并创建目录：任一级命中符号链接直接拒绝，避免在 appDir 之外建目录。
        let parts: Vec<&str> = rel.split('/').collect();
        let mut dir = app_dir.to_path_buf();
        for part in &parts[..parts.len() - 1] {
            dir.push(part);
            match std::fs::symlink_metadata(&dir) {
                Ok(md) if md.file_type().is_symlink() => {
                    return Err(format!("资源包路径逃逸：{name}"));
                }
                Ok(md) if !md.is_dir() => {
                    return Err(format!("资源包路径非法：{name}"));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
                }
                Err(e) => return Err(format!("检查路径失败：{e}")),
            }
        }
        let name_last = parts[parts.len() - 1];
        let target = dir.join(name_last);
        if let Ok(md) = std::fs::symlink_metadata(&target) {
            if md.file_type().is_symlink() {
                return Err(format!("资源包路径逃逸：{name}"));
            }
            if !md.is_file() {
                return Err(format!("资源包路径非法：{name}"));
            }
        }
        // 拼接后按规范化路径复核一次，确保最终落点严格位于 appDir 内。
        let dir = std::fs::canonicalize(&dir).map_err(|e| format!("无法规范化目标目录：{e}"))?;
        let target =
            std::fs::canonicalize(dir.join(name_last)).unwrap_or_else(|_| dir.join(name_last));
        if !target.starts_with(&root) {
            return Err(format!("资源包路径逃逸：{name}"));
        }
        std::fs::write(&target, &body[cur..cur + data_len])
            .map_err(|e| format!("写入 {} 失败：{e}", target.display()))?;
        cur += data_len;
    }
    // 解压成功后删掉归档，避免数据目录里长期占 4 MB；下次启动靠 pkg/start 存在性跳过。
    let _ = std::fs::remove_file(pack);
    Ok(())
}

/// 应用根路径（控制面板已移除，Android 壳可加载根路径）。
#[no_mangle]
pub extern "C" fn NebulaGetOpuiUrl() -> *mut std::os::raw::c_char {
    crate::api::ffi::guard(|| crate::api::ffi::ok_env(json!("/nebula")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 按资源包格式拼接条目并整体 zstd 压缩。
    fn pack_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut body: Vec<u8> = Vec::new();
        for (name, data) in entries {
            body.extend((name.len() as u16).to_le_bytes());
            body.extend(name.as_bytes());
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(*data);
        }
        zstd::stream::encode_all(&body[..], 1).unwrap()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_res_pack_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 正常条目解压到 appDir 内，成功后删除归档。
    #[test]
    fn extracts_entries_inside_app_dir() {
        let base = temp_dir("ok");
        let app = base.join("app");
        std::fs::create_dir_all(&app).unwrap();
        let pack = base.join("res.bin");
        std::fs::write(&pack, pack_bytes(&[("pkg/演示/main.n", b"[f]main\n")])).unwrap();
        extract_res_pack(&pack, &app).unwrap();
        assert_eq!(
            std::fs::read(app.join("pkg/演示/main.n")).unwrap(),
            b"[f]main\n"
        );
        assert!(!pack.exists(), "解压成功后应删除归档");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `..`、绝对路径与盘符条目在字符串阶段就被拒绝，不写到 appDir 之外。
    #[test]
    fn rejects_traversal_names() {
        let base = temp_dir("trav");
        let app = base.join("app");
        std::fs::create_dir_all(&app).unwrap();
        for name in [
            "../evil.txt",
            "pkg/../../evil.txt",
            "/abs.txt",
            "C:/evil.txt",
        ] {
            let pack = base.join("res.bin");
            std::fs::write(&pack, pack_bytes(&[(name, b"x")])).unwrap();
            let err = extract_res_pack(&pack, &app).unwrap_err();
            assert!(err.contains("路径非法"), "{name}: {err}");
        }
        assert!(!base.join("evil.txt").exists(), "不得写到上级目录");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// appDir 内存在指向外部的符号链接目录时，拼接后的规范化落点校验必须拒绝写入。
    #[test]
    fn rejects_symlink_escape() {
        let base = temp_dir("link");
        let app = base.join("app");
        let outside = base.join("outside");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let link = app.join("pkg");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
        if !linked {
            println!("[测试跳过] 无法创建符号链接");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let pack = base.join("res.bin");
        std::fs::write(&pack, pack_bytes(&[("pkg/evil.txt", b"x")])).unwrap();
        let err = extract_res_pack(&pack, &app).unwrap_err();
        assert!(err.contains("逃逸"), "{err}");
        assert!(!outside.join("evil.txt").exists(), "不得写到 appDir 之外");
        let _ = std::fs::remove_dir_all(&base);
    }
}
