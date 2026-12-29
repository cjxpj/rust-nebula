//! 词库引入解析、路径校验、加解密、缓存与资源登记。

#![allow(unused_imports)]
use std::collections::{HashMap, HashSet};

use std::fs;

use std::path::{Component, Path, PathBuf};

use std::sync::{Arc, LazyLock, Mutex};

use aes::cipher::consts::U12;

use aes::cipher::KeyInit;

use aes_gcm::aead::Aead;

use aes_gcm::{Aes128Gcm, Aes256Gcm};

use rand::RngCore;

use sha2::{Digest, Sha256};

use crate::base::error::{EngineError, Result};

use crate::runtime::core::model::{
    BuildDic, BuildValue, BuildWarning, DicClass, EnumDecl, EnumVariant, InterfaceDecl,
    InterfaceImpl, InterfaceMethod, NasFunc,
};

use crate::runtime::core::value::{Val, Value};

pub const MAX_IMPORT_FILE_SIZE: u64 = 64 << 20;

pub const MAX_IMPORT_DEPTH: usize = 64;

pub const MAX_IMPORT_FILE_COUNT: usize = 1024;

pub const PRIVATE_DIR_NAME: &str = "private";

/// 词库缓存格式版本；缓存字段结构变化后递增（26 → 27 包目录合并，27 → 28 移除成员类型，
/// 28 → 29 `json_fields` 改为保存完整字段类型文本，29 → 30 结构体字段元数据按库隔离，
/// 30 → 31 构建告警新增同名函数重复定义，31 → 32 编译产物新增结构体名集合 `json_names`，
/// 35 → 36 磁盘缓存改为库清单 + 词条字节码分片，36 → 37 目录即包、缓存键改为包目录）。
pub const DIC_CACHE_VERSION: i64 = 37;

// 宿主会话的注入类覆盖层（线程局部）。
//
// 会话自己的类只在 `NebulaHostCompile` 的作用域内可见，结束后自动恢复；
// 全局表（内置的 `机器人` / `事件` / `ZIP` 等）照常可见，同名时会话的类优先。
thread_local! {
    #[allow(clippy::type_complexity)]
    static SCOPED_CLASSES: std::cell::RefCell<Option<std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>>> =
        const { std::cell::RefCell::new(None) };
}

mod encrypt;
mod hash;
mod path;
mod resolve;
mod load;
mod cache;
mod classes;
mod resources;
// 引入版本约束、项目清单与锁（P 线）：只读本地文件，不联网。
mod version;
mod lock;
pub use version::strip_version_constraint;
// 供 LSP 等工具链模块读取清单 / 锁（只读视图）。
pub(crate) use lock::{parse_toml_manifest, read_manifest_info};
pub(crate) use lock::{LockedPackage, ManifestInfo, ProjectLock};
pub(crate) use version::VersionReq;
#[allow(unused_imports)]
use version::{parse_policy, split_target_constraint, VersionOp};
#[allow(unused_imports)]
use lock::{
    looks_like_module, parse_ini_manifest, DepDecl, ProjectContext, INI_MANIFEST_FILE, LOCK_FILE,
    TOML_MANIFEST_FILE,
};
#[allow(unused_imports)]
use lock::project_context;
#[allow(unused_imports)]
use lock::importer_manifest;
#[allow(unused_imports)]
use resolve::ImportResolution;
#[allow(unused_imports)]
use resolve::resolve_import_target;
#[allow(unused_imports)]
use encrypt::DICT_KEY;
pub use encrypt::set_dic_key;
pub use encrypt::dic_key;
#[allow(unused_imports)]
use encrypt::Aes192Gcm;
pub use encrypt::decrypt_dic;
#[allow(unused_imports)]
use encrypt::decrypt_aes_gcm;
pub use encrypt::encrypt_dic;
pub use hash::dic_hash_bytes;
#[allow(unused_imports)]
use hash::FILE_HASH_MEMO_MAX;
#[allow(unused_imports)]
use hash::FileHashMemo;
#[allow(unused_imports)]
use hash::FILE_HASH_MEMO;
pub(crate) use hash::memoized_file_hash;
pub(crate) use hash::memoized_dep_fingerprint;
#[allow(unused_imports)]
use hash::DepFingerprint;
#[allow(unused_imports)]
use hash::DEP_FINGERPRINT_MEMO;
pub use hash::dic_hash;
#[allow(unused_imports)]
use path::to_slash;
#[allow(unused_imports)]
use path::current_dir_path;
#[allow(unused_imports)]
use path::to_app_rel;
pub(crate) use path::normalize_abs;
#[allow(unused_imports)]
use path::component_eq;
pub(crate) use path::rel_from;
pub use path::is_within;
#[allow(unused_imports)]
use path::path_has_reparse_point;
pub(crate) use path::import_target_abs;
pub(crate) use path::abs_path_of;
pub use path::app_rel_path;
pub use path::lib_owner_from_path;
#[allow(unused_imports)]
use path::lib_adapter_decl;
#[allow(unused_imports)]
use path::adapter_mismatch_text;
#[allow(unused_imports)]
use path::owner_from_root;
pub use path::read_app_bytes;
pub use path::read_app_text;
#[allow(unused_imports)]
use path::app_file_exists;
#[allow(unused_imports)]
use path::path_join;
#[allow(unused_imports)]
use path::has_drive_prefix;
#[allow(unused_imports)]
use path::is_parent_traversal;
#[allow(unused_imports)]
use path::is_windows_reserved_name;
pub use path::validate_import_target;
pub use path::ensure_within_private;
pub use path::check_import_file_size;
pub use path::import_file_path;
pub use path::resolve_import_path;
#[allow(unused_imports)]
use resolve::DicFileContent;
#[allow(unused_imports)]
use resolve::read_dic_file_content;
#[allow(unused_imports)]
use resolve::entry_parent;
#[allow(unused_imports)]
use resolve::has_package_files;
#[allow(unused_imports)]
use resolve::lib_dir_here;
pub use resolve::is_package_dir;
pub use resolve::package_dir_path;
pub(crate) use resolve::package_entry_files;
#[allow(unused_imports)]
use resolve::PACKAGE_HASH_MEMO;
pub use resolve::package_hash;
pub use resolve::build_package_from_dir;
#[allow(unused_imports)]
use load::build_package_dir;
pub(crate) use resolve::lib_root_of;
pub(crate) use resolve::lib_target_name;
#[allow(unused_imports)]
use resolve::resolve_at_import;
#[allow(unused_imports)]
use resolve::resolve_pkg_library;
#[allow(unused_imports)]
use load::IMPORTED_LIBS;
#[allow(unused_imports)]
use load::imported_libs_slot;
pub use load::imported_libs;
pub use load::remove_imported_lib;
pub use load::clear_imported_libs;
#[allow(unused_imports)]
use load::record_imported_lib;
#[allow(unused_imports)]
use load::transform_lib_entry;
pub use load::mark_owner;
pub use load::lib_private_conflict_warnings;
pub use load::duplicate_function_warnings;
pub use load::ImportStack;
pub use load::LoadedImport;
pub(crate) use load::sibling_class_sigs;
pub use load::import_into_build;
pub use load::parse_selective_alias;
#[allow(unused_imports)]
use load::merge_import_value;
#[allow(unused_imports)]
use load::merge_package_value;
#[allow(unused_imports)]
use load::merge_import_value_opts;
pub(crate) use load::merge_deco_vars;
pub use load::build_dic_from_dir;
#[allow(unused_imports)]
use load::compile_dic_resource;
#[allow(unused_imports)]
use cache::build_dic_to_json;
#[allow(unused_imports)]
use cache::build_value_serializable;
#[allow(unused_imports)]
use cache::build_value_from_json;
pub use cache::marshal_build_value;
pub use cache::unmarshal_build_value;
pub use cache::dic_cache_dir;
pub use cache::dic_cache_dir_for;
pub use cache::dic_cache_path;
#[allow(unused_imports)]
use cache::build_cache_json;
pub use cache::save_dic_cache;
pub use cache::write_dic_cache_file;
pub use cache::load_dic_cache;
pub use cache::remove_dic_cache;
pub use cache::clear_dic_cache;
pub use cache::DicCacheItem;
pub use cache::list_dic_cache;
#[allow(unused_imports)]
use classes::INJECTED_CLASSES;
pub use classes::register_injected_class;
#[allow(unused_imports)]
use classes::ScopedClassesGuard;
pub use classes::with_scoped_classes;
pub use classes::scoped_classes_active;
pub use classes::injected_classes;
pub use classes::clear_injected_classes;
#[allow(unused_imports)]
use classes::injected_class_names;
#[allow(unused_imports)]
use classes::merge_injected_classes;
#[allow(unused_imports)]
use resources::RESOURCE_DICS;
#[allow(unused_imports)]
use resources::normalize_resource_name;
pub use resources::register_resource_dic;
pub use resources::register_resource_dics;
pub use resources::resource_dic;
pub use resources::resource_dic_names;
#[allow(unused_imports)]
use resources::AutoImportLib;
#[allow(unused_imports)]
use resources::AUTO_IMPORTS;
pub use resources::add_auto_import_resource_dir;
pub use resources::add_auto_import_dir;
pub use resources::clear_auto_import_prefix;
pub use resources::refresh_auto_import_dir;
#[allow(unused_imports)]
use resources::collect_n_files;
#[allow(unused_imports)]
use resources::push_auto_import;
pub use resources::auto_import_values;
pub use resources::auto_import_funcs;
pub use resources::auto_import_dirs;
pub use resources::register_resource_dics_from_dir;
#[allow(unused_imports)]
use resources::collect_resource_dics;
#[allow(unused_imports)]
use resources::collect_resource_dics_in;
#[cfg(test)]
mod tests;
