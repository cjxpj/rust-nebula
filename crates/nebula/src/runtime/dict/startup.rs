//! 启动词库执行入口，以及启动器在默认文件就绪后的库载入。

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use crate::base::error::{EngineError, Result};
use crate::runtime::core::value::Value;

static STARTED_LIBS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn started_libs() -> &'static Mutex<HashSet<String>> {
    STARTED_LIBS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 清空已动态启动的库记录（启动词库重跑 / 测试复位）。
pub fn clear_started_libraries() {
    started_libs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 运行期 `$引入 <库名>$`：编译库入口（写编译缓存）、执行 `[f]初始化` 并登记 `[广播函数]`。
/// 已被 `$引入` 或已载入过直接跳过，避免重复初始化与广播。
pub fn import_library_runtime(name: &str) -> Result<()> {
    let name = name.trim();
    if !safe_lib_name(name) {
        return Err(EngineError::new(format!("非法的库名：{name}")));
    }
    if crate::runtime::dict::runner::lib_entry_initialized(name)
        || crate::runtime::dict::imports::imported_libs().iter().any(|(n, _)| n == name)
    {
        return Ok(());
    }
    if !started_libs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string())
    {
        return Ok(());
    }
    let entry = crate::base::paths::lib_dir(name).join("main.n");
    if !entry.is_file() {
        started_libs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        return Err(EngineError::new(format!("库不存在或缺少 main.n：{name}")));
    }
    crate::runtime::dict::pkg_index::ensure_imported_library_indexed(name, &crate::base::paths::lib_dir(name));
    let path = entry.to_string_lossy().into_owned();
    let dic = match crate::runtime::dict::runner::NebulaDic::from_file(&path) {
        Ok(d) => d,
        Err(e) => {
            started_libs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(name);
            return Err(e);
        }
    };
    if let Some(w) = dic.data.warnings.iter().find(|w| {
        w.level == "error"
            && matches!(
                w.code.as_str(),
                crate::lang::diagnostic::code::IMPORT_FAILED | crate::lang::diagnostic::code::IMPORT_ERROR
            )
    }) {
        started_libs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        let at = if w.file.is_empty() {
            String::new()
        } else {
            format!("（{}:{}）", w.file, w.line)
        };
        return Err(EngineError::new(format!("引入库失败：{}{}", w.text, at)));
    }
    // 触发词给一个不可能命中的哨兵：只执行库入口的 `[f]初始化` 与头部中间件。
    crate::runtime::dict::runner::dic_run(&dic, "\u{1}");
    crate::runtime::state::broadcast::register_from_dic(&dic);
    Ok(())
}

/// 显式执行启动词库（启动服务器在其中完成）。
pub fn run_start(path: &Path) -> Result<String> {
    let dic = crate::runtime::dict::runner::NebulaDic::from_file(&path.to_string_lossy())?;
    run_prepared(&dic)
}

/// 显式执行启动文件夹（库形式启动）：目录下全部 .n 合并成一个启动词库后执行 `main`。
///
/// 与 [run_start] 的单文件入口相对，这里走目录包合并——`main.n` 是主词库，
/// 其余 `.n` 自动并入同一命名空间，跨文件可直接调用函数、共享初始化 / 头部。
pub fn run_start_dir(dir: &Path) -> Result<String> {
    let pkg = crate::runtime::dict::imports::build_dic_from_dir(dir)?;
    let main_path = dir.join("main.n").to_string_lossy().into_owned();
    let dic = crate::runtime::dict::runner::NebulaDic::from_build_value(&main_path, pkg);
    run_prepared(&dic)
}

/// 启动词库公共收尾：校验配置、清空并登记广播、写入版本，然后执行 `main`。
fn run_prepared(dic: &crate::runtime::dict::runner::NebulaDic) -> Result<String> {
    ensure_imports_ok(dic)?;
    check_startup_config()?;
    crate::runtime::state::broadcast::clear();
    crate::runtime::state::broadcast::register_from_dic(dic);
    dic.val
        .root()
        .set("版本", Value::Str(crate::VERSION.to_string()));
    crate::runtime::core::value::global_var().set_raw("版本", Value::Str(crate::VERSION.to_string()));
    crate::runtime::core::value::global_var().set_raw(
        "适配版本",
        Value::Str(crate::LIB_ADAPTER_VERSION.to_string()),
    );
    // 启动窗口从这里开始：`main` 里就会启动服务器，而各库的路由要等广播处理完才注册。
    crate::runtime::state::broadcast::begin_startup_phase();
    let out = crate::runtime::dict::runner::dic_run(dic, "main");
    crate::runtime::state::broadcast::end_startup_phase();
    Ok(out)
}

/// 引入错误直接终止启动：缺库（含库内嵌套引入）不能静默跳过，否则运行期才炸。
fn ensure_imports_ok(dic: &crate::runtime::dict::runner::NebulaDic) -> Result<()> {
    let hit = dic.data.warnings.iter().find(|w| {
        w.level == "error"
            && matches!(
                w.code.as_str(),
                crate::lang::diagnostic::code::IMPORT_FAILED | crate::lang::diagnostic::code::IMPORT_ERROR
            )
    });
    let Some(w) = hit else {
        return Ok(());
    };
    let at = if w.file.is_empty() {
        String::new()
    } else {
        format!("（{}:{}）", w.file, w.line)
    };
    Err(EngineError::new(format!(
        "启动词库引入失败：{}{}",
        w.text, at
    )))
}

/// 启动配置校验：schema 路径与严格模式均来自 `settings.rs`，默认只告警。
fn check_startup_config() -> Result<()> {
    let dir = crate::base::paths::app_dir_path();
    crate::base::config::validate_startup(&dir).map_err(EngineError::new)?;
    Ok(())
}

/// 载入启动器选出的库：逐个 `$引入`，执行各库 `[f]初始化`，再广播 `服务器启动`。
///
/// 调用时机必须在 `start.n` 执行完毕、默认文件已落到数据目录之后，这样库初始化里
/// 读取的 `private/...` / `public/...` 才是最终数据目录里的内容。
pub fn boot_libraries(libs: &[String], server_addr: &str) -> Result<String> {
    if libs.is_empty() {
        return Ok(String::new());
    }
    let mut src = String::new();
    for lib in libs {
        if !safe_lib_name(lib) {
            return Err(EngineError::new(format!("非法的库名：{lib}")));
        }
        src.push_str("_:$引入 ");
        src.push_str(lib);
        src.push_str("$\n");
    }
    src.push_str("\n[f]main\n广播 $服务器启动 ");
    src.push_str(server_addr.trim());
    src.push_str("$\n");
    let dic = crate::runtime::dict::runner::NebulaDic::from_text("库管理.n", &src);
    crate::runtime::state::broadcast::register_from_dic(&dic);
    crate::runtime::state::broadcast::begin_startup_phase();
    let out = crate::runtime::dict::runner::dic_run(&dic, "main");
    crate::runtime::state::broadcast::end_startup_phase();
    Ok(out)
}

/// 库名只允许平铺裸名（不含路径分隔符），禁止路径逃逸与命令注入。
fn safe_lib_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.contains(['/', '\\'])
        && !name.contains([':', '*', '?', '"', '<', '>', '|', '$', '%'])
        && !name.chars().any(|c| c.is_control())
}
