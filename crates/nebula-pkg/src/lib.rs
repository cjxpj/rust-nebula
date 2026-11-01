//! Nebula 库管理器（`np`）：与语言引擎、启动器解耦的独立工具。
//!
//! 负责 `<程序目录>/pkg/`（或任意库根）下的库清单、GitHub / zip / 本地目录安装、
//! 删除与运行时种子同步；不执行词库，也不依赖 `nebula` 引擎。

pub mod archive;
pub mod audit;
pub mod dependency;
pub mod install;
pub mod lock;
pub mod manifest;
pub mod package;
pub mod settings;
pub mod signature;
pub mod sync;

#[cfg(test)]
pub(crate) mod test_support;

pub use archive::{pack_dir, suggested_file_name, PackOptions, PackResult};
pub use install::{
    ensure_lock, install, parse_np_command, remove, vendor, InstallOptions, InstallResult,
    RemoveResult,
};
pub use lock::{LockEntry, LockFile, LOCK_FILE};
pub use manifest::{
    is_safe_segment, manifest_version, parse_manifest, read_manifest, read_manifest_file, Manifest,
    MANIFEST_FILE,
};
pub use package::{autostart, find, list_json, scan, Package};
pub use signature::{
    has_signature, package_hash, read_trusted_key, verify_package, PackageKey, SignedPackage,
    TrustStore, TrustedKey, SIGNATURE_FILE, TRUST_FILE,
};
pub use sync::sync_packages;

/// 库根下的锁文件路径。
pub fn lock_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join(LOCK_FILE)
}
