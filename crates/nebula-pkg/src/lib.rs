//! Nebula 库管理器（`np`）：与语言引擎、启动器解耦的独立工具。

// 清单与扫描：`nebula.ini` 解析、库发现与列表。
pub mod manifest;
pub mod package;

// 安装与锁：安装事务、依赖解析、`nebula.lock` 与种子同步。
pub mod dependency;
pub mod install;
pub mod lock;
pub mod sync;

// 发布与审计：可复现打包、包签名与安装审计。
pub mod archive;
pub mod audit;
pub mod signature;

// 设置。
pub mod settings;

#[cfg(test)]
pub(crate) mod test_support;

// 公开入口：清单与扫描。
pub use manifest::{
    is_safe_segment, manifest_version, parse_manifest, read_manifest, read_manifest_file, Manifest,
    MANIFEST_FILE,
};
pub use package::{autostart, find, list_json, scan, Package};

// 公开入口：安装与锁。
pub use install::{
    ensure_lock, install, parse_np_command, refresh_lock, remove, vendor, InstallOptions,
    InstallResult,
    RemoveResult,
};
pub use lock::{LockEntry, LockFile, LOCK_FILE};
pub use sync::sync_packages;

// 公开入口：发布与审计。
pub use archive::{pack_dir, suggested_file_name, PackOptions, PackResult};
pub use signature::{
    has_signature, package_hash, read_trusted_key, verify_package, PackageKey, SignedPackage,
    TrustStore, TrustedKey, SIGNATURE_FILE, TRUST_FILE,
};

/// 库根下的锁文件路径。
pub fn lock_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join(LOCK_FILE)
}
