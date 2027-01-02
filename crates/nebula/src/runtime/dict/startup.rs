//! 启动词库执行入口，以及启动器在默认文件就绪后的库载入。

use std::path::Path;
use std::sync::Arc;

use crate::base::error::{EngineError, Result};
use crate::runtime::core::model::BuildValue;
use crate::runtime::core::value::Value;

/// 运行期 `$引入 <库名>$`：等待目标库就绪（或编译并执行其 `[f]初始化`），再登记 `[广播函数]`。
/// 同一库并发被引入时只有一个线程执行初始化，其余线程等待其完成；循环依赖直接报错。
pub fn import_library_runtime(name: &str) -> Result<()> {
    let name = name.trim();
    if !safe_lib_name(name) {
        return Err(EngineError::new(format!("非法的库名：{name}")));
    }
    let Some(claim) = crate::runtime::dict::runner::acquire_for_import(name)? else {
        return Ok(());
    };
    let dir = crate::base::paths::lib_dir(name);
    if !dir.is_dir() && !crate::runtime::dict::compiled::is_compiled_library(name) {
        let msg = format!("库不存在或缺少词库文件（.n）：{name}");
        claim.fail(&msg);
        return Err(EngineError::new(msg));
    }
    crate::runtime::dict::pkg_index::ensure_imported_library_indexed(name, &dir);
    let path = dir.to_string_lossy().replace('\\', "/");
    let mut dic = match crate::runtime::dict::runner::NebulaDic::from_file(&path) {
        Ok(d) => d,
        Err(e) => {
            claim.fail(&e.message);
            return Err(e);
        }
    };
    // 运行期加载的库同样给自身词条补上 owner，回调里的库函数才能挂回本库模块读取 `.变量`。
    crate::runtime::dict::imports::mark_owner_unset(dic.build_mut(), name);
    if let Some(w) = dic.data.warnings.iter().find(|w| {
        w.level == "error"
            && matches!(
                w.code.as_str(),
                crate::lang::diagnostic::code::IMPORT_FAILED | crate::lang::diagnostic::code::IMPORT_ERROR
            )
    }) {
        let at = if w.file.is_empty() {
            String::new()
        } else {
            format!("（{}:{}）", w.file, w.line)
        };
        let msg = format!("引入库失败：{}{}", w.text, at);
        claim.fail(&msg);
        return Err(EngineError::new(msg));
    }
    // 触发词给一个不可能命中的哨兵：只执行库入口的 `[f]初始化` 与头部中间件。
    crate::runtime::dict::runner::dic_run(&dic, "\u{1}");
    if let Some(msg) = crate::runtime::dict::runner::lib_init_failure(name) {
        return Err(EngineError::new(msg));
    }
    crate::runtime::state::broadcast::register_from_dic(&dic);
    claim.finish();
    Ok(())
}

/// 显式执行启动词库（启动服务器在其中完成）。
pub fn run_start(path: &Path) -> Result<String> {
    let dic = crate::runtime::dict::runner::NebulaDic::from_file(&path.to_string_lossy())?;
    run_prepared(&dic)
}

/// 显式执行启动文件夹（库形式启动）：目录下全部 .n 合并成一个启动词库后执行 `main`。
///
/// 与 [run_start] 的单文件入口相对，这里走目录包合并——`start/main.n` 仍是应用启动入口，
/// 其余 `.n` 自动并入同一命名空间，跨文件可直接调用函数、共享初始化 / 头部。
pub fn run_start_dir(dir: &Path) -> Result<String> {
    let pkg = crate::runtime::dict::imports::build_dic_from_dir(dir)?;
    let main_path = dir.join("main.n").to_string_lossy().into_owned();
    let dic = crate::runtime::dict::runner::NebulaDic::from_build_value(&main_path, pkg);
    run_prepared(&dic)
}

/// 执行内嵌的字节码启动产物（字节码编译模式：不读源码，直接按入口路径执行已编译 BuildValue）。
pub fn run_start_shared(path: &str, data: Arc<BuildValue>) -> Result<String> {
    let dic = crate::runtime::dict::runner::NebulaDic::from_shared(path, data);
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
    // 引擎统一加载 pkg 库：管理面板优先完成启动，其余自启库各自异步初始化。
    boot_pkg_libraries();
    Ok(out)
}

/// 引擎加载 pkg 下自启库：管理面板优先同步就绪，其余勾选自启用的库各自独立线程异步启动。
pub fn boot_pkg_libraries() {
    crate::runtime::dict::lib_boot::boot_pkg_libraries();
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
pub(crate) fn safe_lib_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !name.contains(['/', '\\'])
        && !name.contains([':', '*', '?', '"', '<', '>', '|', '$', '%'])
        && !name.chars().any(|c| c.is_control())
}
