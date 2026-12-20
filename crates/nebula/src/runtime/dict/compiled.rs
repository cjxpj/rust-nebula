//! 字节码编译模式的运行期登记表：内嵌编译产物、库身份与外部源码加载开关。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::base::error::{EngineError, Result};
use crate::runtime::core::model::BuildValue;

static BYTECODE_ONLY: AtomicBool = AtomicBool::new(false);

fn libraries() -> &'static Mutex<HashSet<String>> {
    static LIBS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LIBS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn dictionaries() -> &'static Mutex<HashMap<String, Arc<BuildValue>>> {
    static DICS: OnceLock<Mutex<HashMap<String, Arc<BuildValue>>>> = OnceLock::new();
    DICS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 设置是否处于字节码编译模式（预编译产物运行期不加载外部源码词库）。
pub fn set_bytecode_only(on: bool) {
    BYTECODE_ONLY.store(on, Ordering::Release);
}

/// 当前是否处于字节码编译模式。
pub fn bytecode_only() -> bool {
    BYTECODE_ONLY.load(Ordering::Acquire)
}

/// 字节码模式下拒绝需要源码编译的外部词库操作。
pub fn ensure_external_dic_allowed(action: &str) -> Result<()> {
    if bytecode_only() {
        return Err(EngineError::new(format!(
            "字节码编译模式不支持{action}：外部词库的源码创建与执行仅解释器模式可用"
        )));
    }
    Ok(())
}

/// 登记一个已编译进当前可执行文件的库名（让 `@/` 资源根与库归属在无 `.n` 源码时仍可解析）。
pub fn register_compiled_library(name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    libraries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(name.to_string());
}

/// 该库名是否由字节码载荷登记。
pub fn is_compiled_library(name: &str) -> bool {
    libraries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(name.trim())
}

/// 清空已登记的编译库名（测试 / 重载复位）。
pub fn clear_compiled_libraries() {
    libraries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// 规范化编译产物登记键：统一为正斜杠相对路径。
fn normalize_key(path: &str) -> String {
    let rel = crate::runtime::dict::imports::app_rel_path(path)
        .unwrap_or_else(|| path.replace('\\', "/"));
    rel.trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

/// 以路径为键登记一份已编译产物。
pub fn register_compiled_dic(path: &str, data: Arc<BuildValue>) {
    let key = normalize_key(path);
    if key.is_empty() {
        return;
    }
    dictionaries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, data);
}

/// 按路径查找已登记的编译产物（`$引入` 入口、广播处理等按文件加载时命中）。
pub fn lookup_compiled_dic(path: &str) -> Option<Arc<BuildValue>> {
    let key = normalize_key(path);
    dictionaries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
}

/// 清空已登记的编译产物（测试 / 重载复位）。
pub fn clear_compiled_dics() {
    dictionaries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn collect_entry_info(
    entry: &crate::runtime::core::model::BuildDic,
    paths: &mut HashSet<String>,
    libs: &mut HashSet<String>,
) {
    if !entry.source_path.is_empty() {
        paths.insert(entry.source_path.to_string());
    }
    if let Some(owner) = entry.owner.as_deref() {
        libs.insert(owner.to_string());
    }
    if let Some(lib) = entry.source_lib.as_deref() {
        libs.insert(lib.to_string());
    }
}

/// 登记整份应用编译产物：入口路径、全部来源文件与用到的库名，并切入字节码模式。
pub fn register_compiled_app(entry: &str, data: Arc<BuildValue>) {
    set_bytecode_only(true);
    let mut paths: HashSet<String> = HashSet::new();
    let mut libs: HashSet<String> = HashSet::new();
    if !entry.trim().is_empty() {
        paths.insert(entry.trim().to_string());
    }
    for d in data.dic.iter() {
        collect_entry_info(d, &mut paths, &mut libs);
    }
    for list in data.dic_funcs.values() {
        for d in list {
            collect_entry_info(d, &mut paths, &mut libs);
        }
    }
    for class in data.class.values() {
        for list in class.dic_funcs.values() {
            for d in list {
                collect_entry_info(d, &mut paths, &mut libs);
            }
        }
    }
    for lib in &libs {
        register_compiled_library(lib);
        paths.insert(format!("pkg/{}/main.n", lib));
    }
    for path in paths {
        register_compiled_dic(&path, data.clone());
    }
}
