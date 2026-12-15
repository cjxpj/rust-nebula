//! Nebula 库管理器（`np`）：清单、安装 / 删除 / 同步、签名与可复现打包。

// 清单与扫描：`nebula.ini` 解析、库发现与列表。
pub mod manifest;
pub mod package;

// 索引与启动预下载：private/库索引.json、主仓总目录拉取与启动前缺失库自动下载。
pub mod index;
pub mod preflight;

// 安装与同步：安装事务、依赖解析、来源安全检测与种子同步。
pub mod dependency;
pub mod install;
pub mod security;
pub mod sync;

// 发布：可复现打包与包签名。
pub mod archive;
pub mod signature;

// 设置。
pub mod settings;

// 命令行入口：独立 `np` 可执行文件与启动器内置 `np` 共用。
pub mod cli;

#[cfg(test)]
pub(crate) mod test_support;

// 公开入口：清单与扫描。
pub use manifest::{
    is_safe_segment, manifest_version, parse_manifest, read_manifest, read_manifest_file, Manifest,
    MANIFEST_FILE,
};
pub use package::{find, list_json, scan, Package};

// 公开入口：索引、启动预下载、安装与同步。
pub use index::{index_path, PackageIndex};
pub use preflight::{prepare_startup, PrepareReport};
pub use install::{install, remove, InstallOptions, InstallResult, RemoveResult};
pub use security::{RiskKind, SecurityWarning};
pub use sync::sync_packages;

// 公开入口：发布。
pub use archive::{pack_dir, suggested_file_name, PackOptions, PackResult};
pub use signature::{
    has_signature, package_hash, read_trusted_key, verify_package, PackageKey, SignedPackage,
    TrustStore, TrustedKey, SIGNATURE_FILE, TRUST_FILE,
};
