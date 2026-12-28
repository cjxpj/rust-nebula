//! 项目清单 `nebula.toml` 与锁文件 `nebula.lock` v1：解析 / 写入 / 锁操作 / CLI 端到端（全程离线）。

use std::fs;
use std::path::{Path, PathBuf};

use nebula_launcher::pkg::lock::{
    self, check_manifest_lock, ensure_consistent, ensure_lock, refresh_lock, verify_project,
    LockFile, LockPackage, LOCK_FILE,
};
use nebula_launcher::pkg::project::{
    self, parse_project_toml, render_project_toml, DependencyDecl, PackageInfo, ProjectManifest,
    TypesPolicy,
};
use nebula_launcher::pkg::{
    install, manifest_consistency_warning, manifest_version, read_manifest, read_project,
    InstallOptions,
};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_pkg_lock_it_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 当前环境删除是否可靠（沙箱虚拟化删除时跳过卸载断言）。
fn deletes_work(dir: &Path) -> bool {
    let probe = dir.join(".nebula_probe");
    fs::write(&probe, b"x").is_ok() && fs::remove_file(&probe).is_ok() && !probe.exists()
}

fn write_lib(pkg: &Path, name: &str, version: &str, address: &str) {
    let dir = pkg.join(name);
    fs::create_dir_all(&dir).unwrap();
    let addr = if address.is_empty() {
        String::new()
    } else {
        format!("地址 = {address}\n")
    };
    fs::write(
        dir.join("nebula.ini"),
        format!("名称 = {name}\n版本 = {version}\n{addr}"),
    )
    .unwrap();
    fs::write(dir.join("main.n"), format!("\n[公开函数]问候\n{name}\n")).unwrap();
}

fn write_project(dir: &Path, deps: &str) {
    fs::write(
        dir.join("nebula.toml"),
        format!(
            "[package]\nname = \"演示项目\"\nversion = \"0.1.0\"\nkind = \"app\"\n\n[engine]\nadapter = 7\n\n[dependencies]\n{deps}"
        ),
    )
    .unwrap();
}

/// `nebula.toml` 渲染 / 解析往返与旧 ini 兼容读取。
#[test]
fn project_toml_roundtrip_and_ini_compat() {
    let mut deps = std::collections::BTreeMap::new();
    deps.insert(
        "工具".to_string(),
        DependencyDecl {
            name: "工具".to_string(),
            version: "^2.0".to_string(),
            address: Some("github.com/acme/nebula-tools/工具".to_string()),
            ..DependencyDecl::default()
        },
    );
    deps.insert(
        "本地模块".to_string(),
        DependencyDecl {
            name: "本地模块".to_string(),
            version: "*".to_string(),
            path: Some("../共享库".to_string()),
            optional: true,
            ..DependencyDecl::default()
        },
    );
    let m = ProjectManifest {
        package: PackageInfo {
            name: "订单编排".to_string(),
            version: "0.1.0".to_string(),
            kind: "app".to_string(),
            description: "示例项目".to_string(),
            author: "alice".to_string(),
            icon: "资源/图标.svg".to_string(),
            address: "github.com/acme/orders/订单编排".to_string(),
        },
        adapter: Some(7),
        types_policy: TypesPolicy::Strict,
        dependencies: deps,
        autostart: true,
        auto_update: true,
    };
    let text = render_project_toml(&m);
    let back = parse_project_toml(&text).expect("roundtrip");
    assert_eq!(back, m);

    // 目录里的 nebula.toml 优先，`read_manifest` / `manifest_version` 同时支持两种格式。
    let base = temp_dir("roundtrip");
    fs::write(base.join("nebula.ini"), "名称 = 旧名\n版本 = 1.0.0\n").unwrap();
    fs::write(base.join("nebula.toml"), &text).unwrap();
    let manifest = read_manifest(&base).expect("manifest");
    assert_eq!(manifest.name, "订单编排");
    assert_eq!(manifest.kind, "app");
    assert_eq!(manifest.adapter, Some(7));
    assert_eq!(manifest.types_policy, TypesPolicy::Strict);
    assert_eq!(manifest_version(&text), Some("0.1.0".to_string()));
    assert_eq!(manifest_version("名称 = x\n版本 = 2.0.0\n"), Some("2.0.0".to_string()));
    let warn = manifest_consistency_warning(&base).expect("应提示两清单不一致");
    assert!(warn.contains("nebula.toml 为准"), "{warn}");
    let _ = fs::remove_dir_all(&base);
}

/// `np init` 生成清单与锁骨架；`np migrate` 把旧 ini 转成 toml。
#[test]
fn init_and_migrate_project() {
    let base = temp_dir("init");
    let path = lock::init_project(&base, Some("演示"), false).expect("init");
    assert!(path.ends_with("nebula.toml"));
    let manifest = read_project(&base).unwrap().expect("nebula.toml");
    assert_eq!(manifest.package.name, "演示");
    assert_eq!(manifest.package.kind, "app");
    assert_eq!(manifest.adapter, Some(nebula::LIB_ADAPTER_VERSION));
    let lock = LockFile::read(&base.join(LOCK_FILE)).unwrap().expect("lock");
    assert_eq!(lock.version, 1);
    assert!(lock.packages.is_empty());
    assert!(lock::init_project(&base, None, false).is_err(), "已存在需 --force");

    // 旧 ini 迁移。
    let old = temp_dir("migrate");
    fs::write(
        old.join("nebula.ini"),
        "名称 = 旧项目\n作者 = bob\n版本 = 3.1.0\n适配版本 = 7\n类型策略 = 严格\n依赖 = 工具@^1.0\n",
    )
    .unwrap();
    let msg = lock::migrate_project(&old, false).expect("migrate");
    assert!(msg.contains("依赖 1 条"), "{msg}");
    let migrated = read_project(&old).unwrap().expect("nebula.toml");
    assert_eq!(migrated.package.name, "旧项目");
    assert_eq!(migrated.package.version, "3.1.0");
    assert_eq!(migrated.adapter, Some(7));
    assert_eq!(migrated.types_policy, TypesPolicy::Strict);
    assert_eq!(migrated.dependencies["工具"].version, "^1.0");
    assert!(lock::migrate_project(&old, false).is_err(), "toml 已存在需 --force");
    assert!(lock::migrate_project(&temp_dir("migrate_empty"), false).is_err());
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&old);
}

/// `ensure_lock` 只补缺失记录：已有条目的校验和保持不变；纯本地项目不落锁。
#[test]
fn ensure_lock_only_fills_missing() {
    let base = temp_dir("ensure");
    let pkg = base.join("pkg");
    write_lib(&pkg, "本地库", "1.0.0", "");
    write_lib(&pkg, "工具", "1.2.0", "github.com/acme/tools/工具");
    assert!(ensure_lock(&pkg).expect("ensure_lock"));
    let lock_path = base.join(LOCK_FILE);
    let lock = LockFile::read(&lock_path).unwrap().expect("lock");
    assert!(!lock.packages.contains_key("本地库"));
    assert_eq!(lock.packages["工具"].version, "1.2.0");
    assert_eq!(lock.packages["工具"].source, "git");
    assert_eq!(lock.packages["工具"].path, "pkg/工具");

    // 人工改动已有条目：ensure_lock 不覆盖；新增库只补新记录。
    let mut edited = lock.clone();
    let mut p = edited.packages["工具"].clone();
    p.checksum = "sha256:keep-me".to_string();
    edited.upsert("工具", p);
    edited.write(&lock_path).unwrap();
    write_lib(&pkg, "新库", "0.2.0", "github.com/acme/new/新库");
    assert!(ensure_lock(&pkg).expect("第二遍"));
    let after = LockFile::read(&lock_path).unwrap().unwrap();
    assert_eq!(after.packages["工具"].checksum, "sha256:keep-me");
    assert!(after.packages.contains_key("新库"));
    assert!(!ensure_lock(&pkg).expect("第三遍"));

    // 纯本地项目：ensure_lock 不生成锁文件。
    let pure = temp_dir("ensure_pure");
    let pure_pkg = pure.join("pkg");
    write_lib(&pure_pkg, "本地库", "1.0.0", "");
    assert!(!ensure_lock(&pure_pkg).expect("pure"));
    assert!(!pure.join(LOCK_FILE).exists());
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&pure);
}

/// `lock --force` 重算摘要并剪掉失效条目；非 force 只补缺失。
#[test]
fn refresh_lock_force_recomputes_checksums() {
    let base = temp_dir("refresh");
    let pkg = base.join("pkg");
    write_lib(&pkg, "工具", "1.2.0", "github.com/acme/tools/工具");
    write_project(&base, "\"工具\" = { version = \"^1.0\", address = \"github.com/acme/tools/工具\" }\n");
    let mut lock = LockFile::new(Some(7));
    lock.upsert(
        "工具",
        LockPackage {
            version: "1.0.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/tools/工具".to_string(),
            checksum: "sha256:stale".to_string(),
            dependencies: vec![],
            path: "pkg/工具".to_string(),
        },
    );
    lock.upsert(
        "已删除库",
        LockPackage {
            version: "0.1.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/old/已删除库".to_string(),
            checksum: "sha256:old".to_string(),
            dependencies: vec![],
            path: "pkg/已删除库".to_string(),
        },
    );
    lock.write(&base.join(LOCK_FILE)).unwrap();

    let kept = refresh_lock(&base, &pkg, false).expect("lock");
    assert_eq!(kept.packages["工具"].checksum, "sha256:stale", "不 --force 不重算哈希");
    assert_eq!(kept.packages["工具"].version, "1.0.0");

    let refreshed = refresh_lock(&base, &pkg, true).expect("lock --force");
    assert!(!refreshed.packages.contains_key("已删除库"), "force 剪掉失效条目");
    let entry = &refreshed.packages["工具"];
    assert_eq!(entry.version, "1.2.0");
    assert_eq!(entry.checksum, nebula_launcher::pkg::package_hash(&pkg.join("工具")).unwrap());
    assert_eq!(
        refreshed.render(),
        LockFile::read(&base.join(LOCK_FILE)).unwrap().unwrap().render(),
        "写回文件与返回结果一致"
    );
    let _ = fs::remove_dir_all(&base);
}

/// `--locked`：清单与锁不一致时 `install` 在任何下载之前直接失败。
#[test]
fn install_locked_fails_on_manifest_lock_mismatch() {
    let base = temp_dir("locked");
    let pkg = base.join("pkg");
    write_lib(&pkg, "工具", "1.2.0", "github.com/acme/tools/工具");
    write_project(&base, "\"工具\" = { version = \"^2.0\", address = \"github.com/acme/tools/工具\" }\n");
    let mut lock = LockFile::new(Some(7));
    lock.upsert(
        "工具",
        LockPackage {
            version: "1.2.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/tools/工具".to_string(),
            checksum: "sha256:x".to_string(),
            dependencies: vec![],
            path: "pkg/工具".to_string(),
        },
    );
    lock.write(&base.join(LOCK_FILE)).unwrap();
    let err = ensure_consistent(&base, &pkg).expect_err("版本不满足应失败");
    assert!(err.contains("不一致") && err.contains("不满足"), "{err}");

    let err = install(
        "https://example.invalid/never-downloaded.zip",
        &InstallOptions {
            root: pkg.clone(),
            locked: true,
            ..InstallOptions::default()
        },
    )
    .expect_err("locked 不一致应先失败");
    assert!(err.contains("不一致") && err.contains("不满足"), "{err}");

    // 缺锁文件但清单声明了地址依赖：同样失败。
    fs::remove_file(base.join(LOCK_FILE)).unwrap();
    let err = ensure_consistent(&base, &pkg).expect_err("缺锁应失败");
    assert!(err.contains("缺少锁文件") && err.contains("np lock"), "{err}");
    let _ = fs::remove_dir_all(&base);
}

/// 本地目录安装后写锁，verify 通过；改动库内容后 verify 报校验和不匹配，lock --force 修复。
#[test]
fn install_local_writes_lock_and_verify_detects_tamper() {
    let base = temp_dir("install_lock");
    let project = base.join("proj");
    lock::init_project(&project, Some("演示"), false).expect("init");
    let pkg = project.join("pkg");
    let src = base.join("src").join("演示库");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("nebula.ini"),
        "名称 = 演示库\n作者 = alice\n版本 = 1.0.0\n地址 = github.com/alice/demo/演示库\n",
    )
    .unwrap();
    fs::write(src.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
    let r = install(
        src.to_str().unwrap(),
        &InstallOptions {
            root: pkg.clone(),
            allow_unsigned: true,
            ..InstallOptions::default()
        },
    )
    .expect("install");
    assert_eq!(r.name, "演示库");
    let lock_path = project.join(LOCK_FILE);
    let lock = LockFile::read(&lock_path).unwrap().expect("安装后应写锁");
    let entry = &lock.packages["演示库"];
    assert_eq!(entry.version, "1.0.0");
    assert_eq!(entry.source, "git");
    assert_eq!(entry.path, "pkg/演示库");
    assert_eq!(
        entry.checksum,
        nebula_launcher::pkg::package_hash(&pkg.join("演示库")).unwrap()
    );

    let report = verify_project(&project, &pkg).expect("verify");
    assert!(report.ok(), "{:?}", report.issues);
    assert_eq!(report.packages, 1);

    // 篡改库内容：verify 应报校验和不匹配。
    fs::write(pkg.join("演示库").join("main.n"), "\n[公开函数]问候\n被改了\n").unwrap();
    let report = verify_project(&project, &pkg).expect("verify");
    assert!(
        report.issues.iter().any(|i| i.contains("校验和不匹配")),
        "{:?}",
        report.issues
    );
    refresh_lock(&project, &pkg, true).expect("lock --force");
    let report = verify_project(&project, &pkg).expect("verify");
    assert!(report.ok(), "{:?}", report.issues);
    let _ = fs::remove_dir_all(&base);
}

/// `add` / `remove` / `update`：维护清单、锁与已安装库；不满足约束时拒绝且不改清单。
#[test]
fn add_remove_update_project_dependencies() {
    let base = temp_dir("ops");
    let project = base.join("ops");
    lock::init_project(&project, Some("演示"), false).expect("init");
    let pkg = project.join("pkg");
    write_lib(&pkg, "工具", "1.2.0", "github.com/acme/tools/工具");

    // add：已安装且满足约束 → 写清单 + 锁。
    let report = lock::add_dependency(&project, &pkg, "工具@^1.0", false).expect("add");
    assert_eq!(report.name, "工具");
    assert_eq!(report.constraint, "^1.0");
    assert!(report.installed);
    let manifest = read_project(&project).unwrap().unwrap();
    assert_eq!(manifest.dependencies["工具"].version, "^1.0");
    let lock = LockFile::read(&project.join(LOCK_FILE)).unwrap().unwrap();
    assert_eq!(lock.packages["工具"].version, "1.2.0");

    // add 约束不满足且不是精确版本：失败且不改清单。
    let err = lock::add_dependency(&project, &pkg, "工具@^2.0", false).expect_err("不满足约束");
    assert!(err.contains("不满足约束"), "{err}");
    assert_eq!(read_project(&project).unwrap().unwrap().dependencies["工具"].version, "^1.0");

    // update：约束内已满足 → 只刷新锁；把锁改成旧版本后 update 会写回当前版本。
    let mut stale = LockFile::new(Some(7));
    stale.upsert(
        "工具",
        LockPackage {
            version: "1.0.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/tools/工具".to_string(),
            checksum: "sha256:old".to_string(),
            dependencies: vec![],
            path: "pkg/工具".to_string(),
        },
    );
    stale.write(&project.join(LOCK_FILE)).unwrap();
    let update = lock::update_project(&project, &pkg).expect("update");
    assert!(update.updated.is_empty());
    assert_eq!(update.unchanged, vec!["工具".to_string()]);
    let lock = LockFile::read(&project.join(LOCK_FILE)).unwrap().unwrap();
    assert_eq!(lock.packages["工具"].version, "1.2.0");
    assert!(lock.packages["工具"].checksum.starts_with("sha256:"));

    // remove：删声明 + 删锁条目 + 卸载库。
    if deletes_work(&project) {
        let msg = lock::remove_dependency(&project, &pkg, "工具", false).expect("remove");
        assert!(msg.contains("已移除依赖"), "{msg}");
        let manifest = read_project(&project).unwrap().unwrap();
        assert!(!manifest.dependencies.contains_key("工具"));
        let lock = LockFile::read(&project.join(LOCK_FILE)).unwrap().unwrap();
        assert!(!lock.packages.contains_key("工具"));
        assert!(!pkg.join("工具").exists());
    }
    let _ = fs::remove_dir_all(&base);
}

/// 清单一致性检查：传入人工构造的清单与锁，验证缺条目 / 版本不满足提示。
#[test]
fn check_manifest_lock_reports_detailed_issues() {
    let base = temp_dir("consistency");
    let pkg = base.join("pkg");
    write_lib(&pkg, "工具", "1.2.0", "github.com/acme/tools/工具");
    let mut deps = std::collections::BTreeMap::new();
    deps.insert(
        "工具".to_string(),
        DependencyDecl {
            name: "工具".to_string(),
            version: "^1.0".to_string(),
            address: Some("github.com/acme/tools/工具".to_string()),
            ..DependencyDecl::default()
        },
    );
    let project = ProjectManifest {
        dependencies: deps,
        ..ProjectManifest::default()
    };
    let mut lock = LockFile::new(None);
    let issues = check_manifest_lock(Some(&project), &lock, &base, &pkg);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(issues[0].contains("未写入 nebula.lock"), "{issues:?}");
    lock.upsert(
        "工具",
        LockPackage {
            version: "1.2.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/tools/工具".to_string(),
            checksum: "sha256:x".to_string(),
            dependencies: vec!["缺失依赖".to_string()],
            path: "pkg/工具".to_string(),
        },
    );
    let issues = check_manifest_lock(Some(&project), &lock, &base, &pkg);
    assert!(
        issues.iter().any(|i| i.contains("缺失依赖") && i.contains("未锁定也未安装")),
        "{issues:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

/// `parse_dep_spec`：名称 / 约束拆分与非法输入。
#[test]
fn dep_spec_parsing() {
    assert_eq!(lock::parse_dep_spec("工具@^1.0").unwrap(), ("工具".to_string(), "^1.0".to_string()));
    assert_eq!(lock::parse_dep_spec("工具").unwrap(), ("工具".to_string(), "*".to_string()));
    assert!(lock::parse_dep_spec("bad/name@1.0").is_err());
    assert!(lock::parse_dep_spec("工具@abc").is_err());
}

/// CLI 端到端（离线）：`np init` → `np lock` → `np verify` → `np add`（已安装本地库）。
#[test]
fn np_cli_init_lock_verify_add_offline() {
    let bin = env!("CARGO_BIN_EXE_np");
    let base = temp_dir("cli");
    let project = base.join("demo");
    fs::create_dir_all(project.join("pkg").join("工具")).unwrap();
    fs::write(
        project.join("pkg").join("工具").join("nebula.ini"),
        "名称 = 工具\n版本 = 1.2.0\n地址 = github.com/acme/tools/工具\n",
    )
    .unwrap();
    fs::write(
        project.join("pkg").join("工具").join("main.n"),
        "\n[公开函数]问候\n来自工具\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(bin)
            .args(args)
            .current_dir(&project)
            .output()
            .expect("spawn np")
    };
    let out = run(&["init", "--name", "演示"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(project.join("nebula.toml").is_file());
    assert!(project.join(LOCK_FILE).is_file());

    let out = run(&["lock"]);
    if !out.status.success() {
        panic!("np lock 失败：{}", String::from_utf8_lossy(&out.stderr));
    }
    let lock = LockFile::read(&project.join(LOCK_FILE)).unwrap().unwrap();
    assert_eq!(lock.packages["工具"].version, "1.2.0");

    let out = run(&["verify"]);
    if !out.status.success() {
        panic!("np verify 失败：{}", String::from_utf8_lossy(&out.stderr));
    }

    let out = run(&["add", "工具@^1.0"]);
    if !out.status.success() {
        panic!("np add 失败：{}", String::from_utf8_lossy(&out.stderr));
    }
    let manifest = read_project(&project).unwrap().unwrap();
    assert_eq!(manifest.dependencies["工具"].version, "^1.0");

    // 不一致时 `np verify` 返回非零。
    let mut m = project::read_project(&project).unwrap().unwrap();
    m.dependencies.get_mut("工具").unwrap().version = "^2.0".to_string();
    project::write_project(&project, &m).unwrap();
    let out = run(&["verify"]);
    assert!(!out.status.success(), "版本不满足时 verify 应失败");
    let _ = fs::remove_dir_all(&base);
}

/// `np sync --frozen`：清单与锁不一致时失败，不做同步。
#[test]
fn np_cli_sync_frozen_fails_on_mismatch() {
    let bin = env!("CARGO_BIN_EXE_np");
    let base = temp_dir("frozen");
    let project = base.join("proj");
    fs::create_dir_all(project.join("pkg")).unwrap();
    write_project(&project, "\"工具\" = { version = \"^2.0\", address = \"github.com/acme/tools/工具\" }\n");
    let mut lock = LockFile::new(Some(7));
    lock.upsert(
        "工具",
        LockPackage {
            version: "1.2.0".to_string(),
            source: "git".to_string(),
            address: "github.com/acme/tools/工具".to_string(),
            checksum: "sha256:x".to_string(),
            dependencies: vec![],
            path: "pkg/工具".to_string(),
        },
    );
    lock.write(&project.join(LOCK_FILE)).unwrap();
    let from = base.join("from");
    fs::create_dir_all(from.join("新库")).unwrap();
    fs::write(from.join("新库").join("nebula.ini"), "名称 = 新库\n版本 = 1.0.0\n").unwrap();
    fs::write(from.join("新库").join("main.n"), "\n[f]main\n").unwrap();
    let out = std::process::Command::new(bin)
        .args([
            "sync",
            "--from",
            from.to_str().unwrap(),
            "--to",
            project.join("pkg").to_str().unwrap(),
            "--frozen",
        ])
        .current_dir(&project)
        .output()
        .expect("spawn np");
    assert!(!out.status.success(), "不一致时 sync --frozen 应失败");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("不一致") || stderr.contains("不满足"), "{stderr}");
    assert!(!project.join("pkg").join("新库").exists(), "冻结失败不应同步任何库");
    let _ = fs::remove_dir_all(&base);
}
