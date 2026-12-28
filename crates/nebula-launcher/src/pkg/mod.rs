//! Nebula 库管理器（`np`）：清单、安装 / 删除 / 同步、签名与可复现打包。

// 清单与扫描：`nebula.ini` / `nebula.toml` 解析、库发现与列表。
pub mod manifest;
pub mod package;

// 项目清单：`nebula.toml` 解析 / 渲染与旧清单兼容。
pub mod project;

// 锁文件：`nebula.lock` v1 读写、一致性校验与锁操作。
pub mod lock;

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
    is_safe_segment, looks_like_toml_manifest, manifest_version, parse_manifest, parse_manifest_ini,
    read_manifest, read_manifest_file, Manifest, MANIFEST_FILE,
};
pub use package::{find, list_json, scan, Package};

// 公开入口：`nebula.toml` 项目清单（含 `[types] policy` 读取）。
pub use project::{
    consistency_warning as manifest_consistency_warning, parse_project_toml, read_project,
    render_project_toml, write_project, DependencyDecl, PackageInfo, ProjectManifest, TypesPolicy,
    TOML_MANIFEST_FILE,
};

// 公开入口：`nebula.lock` v1 锁文件与项目操作。
pub use lock::{
    add_dependency, check_manifest_lock, ensure_consistent, ensure_lock, init_project,
    migrate_project, parse_dep_spec, read_project_any, record_installed, record_removed,
    refresh_lock, remove_dependency, update_project, verify_project, AddReport, Layout, LockFile,
    LockPackage, UpdateReport, VerifyReport, LOCK_FILE, LOCK_VERSION,
};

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
