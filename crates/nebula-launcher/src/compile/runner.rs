//! 字节码编译应用的运行期引导：释放内嵌资源、登记编译产物并启动宿主。

use std::path::Path;
use std::sync::Arc;

use super::bytecode::{safe_rel, CompiledPayload};

/// 把字节码载荷里的非代码资源释放到运行目录（内容未变时不重复写）。
pub fn extract_resources(payload: &CompiledPayload, root: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(root)
        .map_err(|e| format!("创建运行目录失败（{}）：{e}", root.display()))?;
    let mut written = 0usize;
    for res in &payload.resources {
        let rel = safe_rel(&res.name)?;
        let path = root.join(&rel);
        if let Ok(old) = std::fs::read(&path) {
            if old == res.data {
                continue;
            }
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        std::fs::write(&path, &res.data)
            .map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        written += 1;
    }
    // 已编译的库即使没有非代码资源，也建好目录让 `%库目录%` / `@/` 有落点。
    for lib in &payload.libs {
        let lib = lib.trim();
        if lib.is_empty()
            || lib.contains(['/', '\\', ':', '.'])
            || lib.chars().any(|c| c.is_control())
        {
            continue;
        }
        let dir = root.join("pkg").join(lib);
        let _ = std::fs::create_dir_all(dir);
    }
    Ok(written)
}

/// 启动字节码编译应用：登记编译产物与库、装配宿主、执行入口 `main`、按需校验默认文件。
pub fn boot(payload: &CompiledPayload, program_dir: &Path, debug: bool) -> Result<(), String> {
    nebula::init();
    nebula::base::paths::set_program_dir(&program_dir.to_string_lossy());
    extract_resources(payload, program_dir)?;

    let data = nebula::runtime::dict::imports::unmarshal_build_value(&payload.dic)
        .map_err(|e| format!("字节码载荷解码失败：{}", e.message))?;
    let data = Arc::new(data);
    nebula::runtime::dict::compiled::register_compiled_app(&payload.entry, data.clone());
    for lib in &payload.libs {
        nebula::runtime::dict::compiled::register_compiled_library(lib);
    }

    let cfg = serde_json::json!({
        "logDir": "",
        "debug": debug,
        "programDir": program_dir.to_string_lossy(),
    });
    crate::host::create(&cfg.to_string())?;
    crate::host::run()?;
    crate::host::run_start_shared(&payload.entry, data)?;

    // 模板存在时按宿主规则生成 / 校验默认文件；纯编译应用不带初始化模板时跳过。
    if crate::defaults::default_template_dir(program_dir).is_dir() {
        crate::defaults::load_defaults().map_err(|e| format!("默认文件校验失败：{e}"))?;
    }
    Ok(())
}
