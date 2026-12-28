//! `np` 的命令行实现：启动器内置 `np` 与独立 `np` 可执行文件共用同一入口。

use std::path::{Path, PathBuf};

use crate::pkg::lock::{self, Layout};
use crate::pkg::{
    has_signature, install, list_json, pack_dir, read_manifest, read_trusted_key, scan,
    suggested_file_name, sync_packages, verify_package, InstallOptions, PackOptions, PackageKey,
    TrustStore,
};

#[derive(Debug, Default)]
struct Opts {
    root: Option<PathBuf>,
    project: Option<PathBuf>,
    program: Option<PathBuf>,
    global: bool,
    json: bool,
    force: bool,
    locked: bool,
    frozen: bool,
    name: Option<String>,
    author: Option<String>,
    from: Option<PathBuf>,
    to: Option<PathBuf>,
    key: Option<PathBuf>,
    out: Option<PathBuf>,
    publisher: Option<String>,
    trust_key: Option<PathBuf>,
    allow_unsigned: bool,
}

/// 是否为库管理器子命令（含别名）；启动器据此支持 `nebula.exe install ...` 直接调用。
pub fn is_command(name: &str) -> bool {
    matches!(
        name,
        "help"
            | "list"
            | "ls"
            | "install"
            | "add"
            | "i"
            | "remove"
            | "rm"
            | "uninstall"
            | "sync"
            | "root"
            | "keygen"
            | "sign"
            | "verify"
            | "trust"
            | "pack"
            | "init"
            | "lock"
            | "update"
            | "migrate"
    )
}

/// 执行一次库管理器命令，返回进程退出码。
///
/// 面板下载队列靠 pid 文件取消、靠进度文件收尾。启动器以 `nebula.exe install ...`
/// 复用本入口，所以钩子放在这里，而不是只放在独立的 np 二进制里。
pub fn run(args: Vec<String>) -> i32 {
    if let Ok(path) = std::env::var("NEBULA_INSTALL_PID_FILE") {
        let path = path.trim();
        if !path.is_empty() {
            let _ = std::fs::write(path, std::process::id().to_string());
        }
    }
    // 进程刚拉起时先写一个阶段，面板不用等到第一次联网才有状态可显示。
    crate::pkg::install::write_stage("正在启动");
    let code = dispatch(args);
    if let Ok(path) = std::env::var("NEBULA_INSTALL_PROGRESS_FILE") {
        let path = path.trim();
        if !path.is_empty() {
            let _ = std::fs::write(path, format!("完成|{code}"));
        }
    }
    code
}
/// 实际分发库管理器子命令。
fn dispatch(args: Vec<String>) -> i32 {
    if args.is_empty() {
        print_help();
        return 0;
    }
    let mut opts = Opts::default();
    let mut cmd: Option<String> = None;
    let mut pos: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                print_help();
                return 0;
            }
            "-v" | "--version" => {
                println!("Nebula 库管理器 {}", env!("CARGO_PKG_VERSION"));
                return 0;
            }
            "-g" | "--global" => {
                opts.global = true;
                i += 1;
            }
            "-l" | "--local" => {
                opts.global = false;
                i += 1;
            }
            "--json" => {
                opts.json = true;
                i += 1;
            }
            "--force" => {
                opts.force = true;
                i += 1;
            }
            "--locked" => {
                opts.locked = true;
                i += 1;
            }
            "--frozen" => {
                opts.frozen = true;
                i += 1;
            }
            "--allow-unsigned" => {
                opts.allow_unsigned = true;
                i += 1;
            }
            "--root" | "--project" | "--program" | "--name" | "--author" | "--from" | "--to"
            | "--key" | "--out" | "--publisher" | "--trust-key" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!("库管理器: {arg} 缺少参数");
                    return 2;
                };
                let p = PathBuf::from(value);
                match arg {
                    "--root" => opts.root = Some(p),
                    "--project" => opts.project = Some(p),
                    "--program" => opts.program = Some(p),
                    "--name" => opts.name = Some(value.clone()),
                    "--author" => opts.author = Some(value.clone()),
                    "--from" => opts.from = Some(p),
                    "--to" => opts.to = Some(p),
                    "--key" => opts.key = Some(p),
                    "--out" => opts.out = Some(p),
                    "--publisher" => opts.publisher = Some(value.clone()),
                    "--trust-key" => opts.trust_key = Some(p),
                    _ => {}
                }
                i += 2;
            }
            s if s.starts_with('-') => {
                eprintln!("库管理器: 未知参数 {s}（--help 查看用法）");
                return 2;
            }
            s => {
                if cmd.is_none() {
                    cmd = Some(s.to_string());
                } else {
                    pos.push(s.to_string());
                }
                i += 1;
            }
        }
    }

    let Some(cmd) = cmd else {
        print_help();
        return 0;
    };
    let result = match cmd.as_str() {
        "help" => {
            print_help();
            return 0;
        }
        "list" | "ls" => cmd_list(&opts),
        "install" | "i" => cmd_install(&opts, &pos),
        "add" => cmd_add(&opts, &pos),
        "remove" | "rm" | "uninstall" => cmd_remove(&opts, &pos),
        "sync" => cmd_sync(&opts),
        "root" => cmd_root(&opts),
        "keygen" => cmd_keygen(&opts),
        "sign" => cmd_sign(&opts, &pos),
        "verify" => {
            if pos.is_empty() || opts.project.is_some() {
                cmd_verify_lock(&opts)
            } else {
                cmd_verify(&opts, &pos)
            }
        }
        "trust" => cmd_trust(&opts, &pos),
        "pack" => cmd_pack(&opts, &pos),
        "init" => cmd_init(&opts, &pos),
        "lock" => cmd_lock(&opts),
        "update" => cmd_update(&opts),
        "migrate" => cmd_migrate(&opts),
        other => Err(format!("未知命令：{other}（--help 查看用法）")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("库管理器: {e}");
            1
        }
    }
}

/// 项目布局：`--project` 指定项目根；`--root` 指向 pkg 根（名为 `pkg` 时取父目录为项目根）。
fn project_layout(opts: &Opts, default_global: bool) -> Result<Layout, String> {
    if let Some(p) = &opts.project {
        let pkg_root = opts.root.clone().unwrap_or_else(|| {
            let sub = p.join("pkg");
            if sub.is_dir() {
                sub
            } else {
                p.clone()
            }
        });
        return Ok(Layout {
            project_dir: p.clone(),
            pkg_root,
        });
    }
    if let Some(r) = &opts.root {
        let is_pkg_dir = r.file_name().and_then(|s| s.to_str()) == Some("pkg");
        if is_pkg_dir {
            let proj = r.parent().map(Path::to_path_buf).unwrap_or_else(|| r.clone());
            return Ok(Layout {
                project_dir: proj,
                pkg_root: r.clone(),
            });
        }
        let has_manifest = r.join(crate::pkg::TOML_MANIFEST_FILE).is_file()
            || r.join(crate::pkg::MANIFEST_FILE).is_file()
            || r.join(crate::pkg::LOCK_FILE).is_file();
        if has_manifest {
            let sub = r.join("pkg");
            let pkg_root = if sub.is_dir() { sub } else { r.clone() };
            return Ok(Layout {
                project_dir: r.clone(),
                pkg_root,
            });
        }
        let proj = r.parent().map(Path::to_path_buf).unwrap_or_else(|| r.clone());
        return Ok(Layout {
            project_dir: proj,
            pkg_root: r.clone(),
        });
    }
    if opts.global || default_global {
        let root = global_root(opts)?;
        return Ok(Layout {
            project_dir: root.clone(),
            pkg_root: root,
        });
    }
    let cwd = std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?;
    let sub = cwd.join("pkg");
    let pkg_root = if sub.is_dir() { sub } else { cwd.clone() };
    Ok(Layout {
        project_dir: cwd,
        pkg_root,
    })
}

/// 无显式路径参数时：当前目录像项目就按当前目录，否则回退全局库根（兼容旧 `remove`）。
fn project_layout_auto(opts: &Opts) -> Result<Layout, String> {
    if opts.project.is_none() && opts.root.is_none() && !opts.global {
        if let Ok(cwd) = std::env::current_dir() {
            if cwd.join(crate::pkg::TOML_MANIFEST_FILE).is_file()
                || cwd.join(crate::pkg::MANIFEST_FILE).is_file()
                || cwd.join(crate::pkg::LOCK_FILE).is_file()
                || cwd.join("pkg").is_dir()
            {
                return project_layout(opts, false);
            }
        }
        return project_layout(opts, true);
    }
    project_layout(opts, true)
}

fn cmd_list(opts: &Opts) -> Result<(), String> {
    let root = resolve_root(opts, true)?;
    if opts.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&list_json(&root)).unwrap_or_else(|_| "{}".into())
        );
        return Ok(());
    }
    let libs = scan(&root);
    println!("库根：{}", root.display());
    if libs.is_empty() {
        println!("（没有已安装的库）");
        return Ok(());
    }
    for p in libs {
        let version = if p.manifest.version.is_empty() {
            String::new()
        } else {
            format!("v{}", p.manifest.version)
        };
        println!("{:<32} {:<10} {}", p.name, version, p.manifest.desc);
    }
    Ok(())
}

fn cmd_install(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let Some(spec) = pos.first() else {
        return cmd_install_manifest(opts);
    };
    let root = if let Some(r) = &opts.root {
        r.clone()
    } else if let Some(p) = &opts.project {
        p.join("pkg")
    } else if opts.global {
        global_root(opts)?
    } else {
        std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?
    };
    // 库索引优先：允许直接 `install <库名>`，并在按仓库地址安装时还原出库目录名。
    let data_root = root
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| root.clone());
    let (spec, indexed_name) = match crate::pkg::index::resolve_spec(&data_root, spec) {
        Some((name, address)) => (address, Some(name)),
        None => (spec.to_string(), None),
    };
    let result = install(
        &spec,
        &InstallOptions {
            root: root.clone(),
            name: opts.name.clone().or(indexed_name),
            author: opts.author.clone(),
            force: opts.force,
            allow_unsigned: opts.allow_unsigned,
            trust_key: opts.trust_key.clone(),
            locked: opts.locked,
        },
    )?;
    crate::pkg::index::touch_after_install(&data_root, &result.name, &result.dir);
    if opts.json {
        println!("{}", result.json());
    } else {
        println!("已安装：{} -> {}", result.name, result.dir.display());
        if result.signed {
            println!(
                "签名：{}（key {}）",
                if result.publisher.is_empty() {
                    "未署名"
                } else {
                    &result.publisher
                },
                result.key_id
            );
        } else {
            println!("警告：未签名包（已显式允许）");
        }
        if result.replaced {
            println!("（已覆盖旧版本）");
        }
        if !result.dependencies.is_empty() {
            println!("依赖：{}", result.dependencies.join("、"));
        }
        if !result.warnings.is_empty() {
            eprintln!(
                "警告：远程库源码包含高风险调用，共 {} 处（位置：库 文件:行:列 调用）：",
                result.warnings.len()
            );
            for w in &result.warnings {
                eprintln!("  {}", w.display());
            }
        }
    }
    Ok(())
}

/// `np install` 无位置参数：按项目清单 `[dependencies]` 安装带地址的依赖（需精确版本或地址）。
fn cmd_install_manifest(opts: &Opts) -> Result<(), String> {
    let layout = project_layout(opts, false)?;
    if opts.locked {
        lock::ensure_consistent(&layout.project_dir, &layout.pkg_root)?;
    }
    let project = lock::read_project_any(&layout.project_dir)?
        .ok_or_else(|| "install 缺少库来源（GitHub / Gitee 仓库 / zip 直链 / 本地目录）".to_string())?;
    let mut installed: Vec<String> = Vec::new();
    for (name, decl) in &project.dependencies {
        let Some(address) = decl.address.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let req = crate::pkg::dependency::VersionReq::parse(&decl.version)
            .map_err(|e| format!("依赖「{name}」版本约束无效：{e}"))?;
        let spec = match req.exact_version() {
            Some(v) => format!("{}@{}", address, v),
            None => address.to_string(),
        };
        let result = install(
            &spec,
            &InstallOptions {
                root: layout.pkg_root.clone(),
                name: Some(name.clone()),
                author: opts.author.clone(),
                force: opts.force,
                allow_unsigned: opts.allow_unsigned,
                trust_key: opts.trust_key.clone(),
                locked: false,
            },
        )
        .map_err(|e| format!("安装依赖「{name}」失败：{e}"))?;
        installed.push(result.name);
    }
    if opts.json {
        println!("{}", serde_json::json!({ "status": "ok", "installed": installed }));
    } else if installed.is_empty() {
        println!("没有需要联网安装的依赖");
    } else {
        println!("已安装：{}", installed.join("、"));
    }
    Ok(())
}

/// 判断参数是否像依赖名（`名称[@约束]`）而不是安装来源（路径 / URL / 仓库地址）。
fn is_dep_spec(spec: &str) -> bool {
    let s = spec.trim();
    if s.is_empty()
        || s.contains("://")
        || s.ends_with(".zip")
        || s.starts_with('.')
        || s.starts_with('/')
        || s.starts_with("pkg/")
    {
        return false;
    }
    if Path::new(s).exists() {
        return false;
    }
    let base = s.split('@').next().unwrap_or(s);
    crate::pkg::manifest::is_safe_segment(base)
}

fn cmd_add(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let Some(spec) = pos.first() else {
        return Err("add 缺少库名（格式：名称[@约束]）".to_string());
    };
    let layout = project_layout(opts, false)?;
    // 新语义：项目有 nebula.toml 且参数是「名称[@约束]」时，更新清单 + 锁 / 安装。
    if is_dep_spec(spec) && crate::pkg::read_project(&layout.project_dir)?.is_some() {
        let report = lock::add_dependency(
            &layout.project_dir,
            &layout.pkg_root,
            spec,
            opts.force,
        )?;
        if opts.json {
            println!("{}", report.json());
        } else {
            println!("已添加依赖：{}（{}）", report.name, report.constraint);
            if let Some(dir) = &report.dir {
                println!("位置：{}", dir.display());
            }
        }
        return Ok(());
    }
    // 兼容旧行为：`np add <来源>` 等同 `np install <来源>`。
    cmd_install(opts, pos)
}

fn cmd_remove(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let Some(name) = pos.first() else {
        return Err("remove 缺少库名".to_string());
    };
    let layout = project_layout_auto(opts)?;
    let msg = lock::remove_dependency(&layout.project_dir, &layout.pkg_root, name, opts.force)?;
    if opts.json {
        println!("{}", serde_json::json!({ "status": "ok", "removed": name, "message": msg }));
    } else {
        println!("{msg}");
    }
    Ok(())
}

fn cmd_sync(opts: &Opts) -> Result<(), String> {
    let from = opts
        .from
        .clone()
        .ok_or_else(|| "sync 需要 --from <运行时 pkg 目录>".to_string())?;
    let to = opts
        .to
        .clone()
        .or_else(|| opts.root.clone())
        .ok_or_else(|| "sync 需要 --to <目标 pkg 目录>".to_string())?;
    if opts.frozen {
        // 冻结模式：目标项目清单与锁不一致时直接失败，不做任何同步。
        let layout = if opts.project.is_some() || opts.root.is_some() {
            project_layout(opts, false)?
        } else if to.file_name().and_then(|s| s.to_str()) == Some("pkg") {
            Layout {
                project_dir: to.parent().map(Path::to_path_buf).unwrap_or_else(|| to.clone()),
                pkg_root: to.clone(),
            }
        } else {
            Layout {
                project_dir: to.clone(),
                pkg_root: to.clone(),
            }
        };
        lock::ensure_consistent(&layout.project_dir, &layout.pkg_root)?;
    }
    let updated = sync_packages(&from, &to);
    if opts.json {
        println!(
            "{}",
            serde_json::json!({ "status": "ok", "updated": updated })
        );
    } else if updated.is_empty() {
        println!("没有需要同步的库");
    } else {
        println!("已同步：{}", updated.join("、"));
    }
    Ok(())
}

fn cmd_lock(opts: &Opts) -> Result<(), String> {
    let layout = project_layout(opts, false)?;
    if let Some(w) = crate::pkg::manifest_consistency_warning(&layout.project_dir) {
        eprintln!("提示：{w}");
    }
    let lock_file = lock::refresh_lock(&layout.project_dir, &layout.pkg_root, opts.force)?;
    let path = layout.project_dir.join(crate::pkg::LOCK_FILE);
    let names: Vec<&String> = lock_file.packages.keys().collect();
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "lock": path.to_string_lossy(),
                "packages": names,
            })
        );
    } else {
        println!("已写入锁：{}（{} 个包）", path.display(), names.len());
        for name in names {
            let p = &lock_file.packages[name];
            println!("  {:<28} {:<10} {}", name, p.version, p.address);
        }
    }
    Ok(())
}

fn cmd_update(opts: &Opts) -> Result<(), String> {
    let layout = project_layout(opts, false)?;
    let report = lock::update_project(&layout.project_dir, &layout.pkg_root)?;
    if opts.json {
        println!("{}", report.json());
    } else if report.updated.is_empty() {
        println!("所有依赖已满足约束（已刷新锁）");
    } else {
        println!("已更新：{}", report.updated.join("、"));
    }
    Ok(())
}

fn cmd_init(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let dir = if let Some(p) = pos.first() {
        PathBuf::from(p)
    } else if let Some(p) = &opts.project {
        p.clone()
    } else {
        std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?
    };
    let path = lock::init_project(&dir, opts.name.as_deref(), opts.force)?;
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "manifest": path.to_string_lossy(),
                "lock": dir.join(crate::pkg::LOCK_FILE).to_string_lossy(),
            })
        );
    } else {
        println!("已生成项目清单：{}", path.display());
        println!("已生成锁骨架：{}", dir.join(crate::pkg::LOCK_FILE).display());
    }
    Ok(())
}

fn cmd_migrate(opts: &Opts) -> Result<(), String> {
    let layout = project_layout(opts, false)?;
    let msg = lock::migrate_project(&layout.project_dir, opts.force)?;
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "manifest": layout.project_dir.join(crate::pkg::TOML_MANIFEST_FILE).to_string_lossy(),
            })
        );
    } else {
        println!("{msg}");
    }
    Ok(())
}

fn cmd_verify_lock(opts: &Opts) -> Result<(), String> {
    let layout = project_layout(opts, false)?;
    let report = lock::verify_project(&layout.project_dir, &layout.pkg_root)?;
    let lock_path = layout.project_dir.join(crate::pkg::LOCK_FILE);
    if opts.json {
        println!("{}", report.json(&lock_path));
    } else {
        for w in &report.warnings {
            eprintln!("提示：{w}");
        }
        if report.ok() {
            println!(
                "锁校验通过：{}（{} 个包）",
                lock_path.display(),
                report.packages
            );
        } else {
            for issue in &report.issues {
                eprintln!("问题：{issue}");
            }
        }
    }
    if !report.ok() {
        return Err(format!("锁校验失败：{} 个问题", report.issues.len()));
    }
    Ok(())
}

fn cmd_root(opts: &Opts) -> Result<(), String> {
    println!("{}", resolve_root(opts, true)?.display());
    Ok(())
}

/// `--root` 明确指定库根；`-g` 用程序目录的 pkg；否则按 `global_default` 决定。
fn resolve_root(opts: &Opts, global_default: bool) -> Result<PathBuf, String> {
    if let Some(root) = &opts.root {
        return Ok(root.clone());
    }
    if opts.global || global_default {
        return global_root(opts);
    }
    std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))
}

fn global_root(opts: &Opts) -> Result<PathBuf, String> {
    if let Some(v) = crate::pkg::settings::PKG_ROOT {
        if !v.trim().is_empty() {
            return Ok(PathBuf::from(v));
        }
    }
    if let Some(program) = &opts.program {
        return Ok(program.join("pkg"));
    }
    if let Some(v) = crate::pkg::settings::PROGRAM_DIR {
        if !v.trim().is_empty() {
            return Ok(PathBuf::from(v).join("pkg"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("pkg").is_dir() {
                return Ok(dir.join("pkg"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("pkg").is_dir() {
            return Ok(cwd.join("pkg"));
        }
    }
    Err(
        "无法确定全局库目录：请用 --program <程序目录>、--root <pkg目录>，或在 crates/nebula-launcher/src/pkg/settings.rs 设置 PKG_ROOT"
            .to_string(),
    )
}

fn cmd_keygen(opts: &Opts) -> Result<(), String> {
    let out = opts
        .out
        .clone()
        .ok_or_else(|| "keygen 需要 --out <私钥文件>".to_string())?;
    let publisher = opts
        .publisher
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "keygen 需要 --publisher <发布者>".to_string())?;
    let key = PackageKey::generate(&publisher)?;
    key.save(&out, opts.force)?;
    let public_path = PathBuf::from(format!("{}.pub", out.display()));
    key.save_public(&public_path, opts.force)?;
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "publisher": publisher,
                "key_id": key.key_id,
                "private_key": out.to_string_lossy(),
                "public_key": public_path.to_string_lossy(),
            })
        );
    } else {
        println!("已生成密钥：{}", out.display());
        println!(
            "公钥文件：{}（可分发，用于 trust / --trust-key）",
            public_path.display()
        );
        println!("发布者：{}", publisher);
        println!("key_id：{}", key.key_id);
        println!("请妥善保管私钥；不要提交到版本库。");
    }
    Ok(())
}

fn cmd_sign(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let dir = pos
        .first()
        .map(PathBuf::from)
        .ok_or_else(|| "sign 缺少包目录".to_string())?;
    let key_path = opts
        .key
        .clone()
        .ok_or_else(|| "sign 需要 --key <私钥文件>".to_string())?;
    let key = PackageKey::load(&key_path, true)?;
    let signed = key.sign_package(&dir)?;
    if opts.json {
        println!("{}", signed.json());
    } else {
        println!("已签名：{}", dir.display());
        println!("发布者：{}", signed.publisher);
        println!("key_id：{}", signed.key_id);
        println!("版本：{}", signed.version);
        println!("清单：{}", signed.manifest);
        println!("内容：{}", signed.content);
    }
    Ok(())
}

fn cmd_verify(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let dir = pos
        .first()
        .map(PathBuf::from)
        .ok_or_else(|| "verify 缺少包目录".to_string())?;
    if !dir.is_dir() {
        return Err(format!("包目录不存在：{}", dir.display()));
    }
    let root = resolve_root(opts, false)?;
    let trust = TrustStore::load(&root)?;
    let extra = match opts.trust_key.as_ref() {
        Some(path) => Some(read_trusted_key(path)?),
        None => None,
    };
    if !has_signature(&dir) {
        if !opts.allow_unsigned {
            return Err(format!(
                "包未签名（缺少 nebula.sig）：{}；如确认来源可信，加 --allow-unsigned",
                dir.display()
            ));
        }
        if opts.json {
            println!(
                "{}",
                serde_json::json!({ "status": "ok", "signed": false, "dir": dir.to_string_lossy() })
            );
        } else {
            println!("未签名：{}（已显式允许）", dir.display());
        }
        return Ok(());
    }
    let version = read_manifest(&dir).map(|m| m.version).unwrap_or_default();
    let signed = verify_package(&dir, Some(version.as_str()), &trust, extra.as_ref())?;
    if opts.json {
        println!("{}", signed.json());
    } else {
        println!("签名有效：{}", dir.display());
        println!("发布者：{}", signed.publisher);
        println!("key_id：{}", signed.key_id);
        println!("版本：{}", signed.version);
    }
    Ok(())
}

fn cmd_trust(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let key_path = pos
        .first()
        .map(PathBuf::from)
        .ok_or_else(|| "trust 缺少公钥文件".to_string())?;
    let root = resolve_root(opts, false)?;
    let key = read_trusted_key(&key_path)?;
    let mut trust = TrustStore::load(&root)?;
    let added = trust.insert(key.clone())?;
    if added {
        trust.save(&root)?;
    }
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "status": "ok",
                "added": added,
                "key_id": key.key_id,
                "publisher": key.publisher,
                "root": root.to_string_lossy(),
            })
        );
    } else if added {
        println!("已信任 {}（key_id {}）", key.publisher, key.key_id);
        println!("可信密钥库：{}", root.join("trusted-keys.json").display());
    } else {
        println!("已存在：{}（key_id {}）", key.publisher, key.key_id);
    }
    Ok(())
}

fn cmd_pack(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let src = pos
        .first()
        .map(PathBuf::from)
        .ok_or_else(|| "pack 缺少包目录".to_string())?;
    if !src.is_dir() {
        return Err(format!("包目录不存在：{}", src.display()));
    }
    let name = suggested_file_name(&src)?;
    let out = match opts.out.as_ref() {
        Some(p) if p.is_dir() => p.join(&name),
        Some(p) => p.clone(),
        None => std::env::current_dir()
            .map_err(|e| format!("读取当前目录失败：{e}"))?
            .join(&name),
    };
    let result = pack_dir(
        &src,
        &PackOptions {
            out,
            force: opts.force,
        },
    )?;
    if opts.json {
        println!("{}", result.json());
    } else {
        println!("已打包：{}", result.path.display());
        println!("名称：{}", result.name);
        println!("版本：{}", result.version);
        println!("文件数：{}", result.files);
        println!("内容字节：{}", result.bytes);
        println!("归档哈希：{}", result.archive);
        println!("内容哈希：{}", result.content);
        println!("工具链：{}", result.toolchain);
    }
    Ok(())
}

fn print_help() {
    println!("Nebula 库管理器 {}", env!("CARGO_PKG_VERSION"));
    println!("  list [--json] [--root <pkg目录>]");
    println!("  init [目录] [--name 项目名] [--force]");
    println!("  add <名称[@约束]> [--project <项目>] [--force]  （也兼容 add <来源> 安装）");
    println!("  remove <库名> [--project <项目>] [--force]");
    println!("  install <来源> [--locked] [-g] [--force] [--name 库名] [--author 作者] [--allow-unsigned] [--trust-key 公钥]");
    println!("  lock [--project <项目>] [--root <pkg目录>] [--force]");
    println!("  update [--project <项目>] [--root <pkg目录>]");
    println!("  migrate [--project <项目>] [--force]");
    println!("  verify [--project <项目>] [--json]（无包目录时校验 nebula.lock）");
    println!("  sync --from <源 pkg> --to <目标 pkg> [--frozen]");
    println!("  verify <包目录> [--trust-key <公钥>] [--allow-unsigned]");
    println!("  root");
    println!("  keygen --out <私钥文件> --publisher <名称>");
    println!("  sign <包目录> --key <私钥文件> [--json]");
    println!("  trust <公钥文件> [--root <pkg>]");
    println!("  pack <包目录> [--out <归档>] [--force]");
}

#[cfg(test)]
mod tests {
    use super::{is_command, is_dep_spec};

    /// 启动器直接调用：子命令与别名都识别，路径参数不当作子命令。
    #[test]
    fn recognizes_direct_commands() {
        for cmd in [
            "help", "list", "ls", "install", "add", "i", "remove", "rm", "uninstall", "sync",
            "root", "keygen", "sign", "verify", "trust", "pack", "init", "lock", "update",
            "migrate",
        ] {
            assert!(is_command(cmd), "{cmd} 应识别");
        }
        assert!(!is_command("start"));
        assert!(!is_command("./start"));
    }

    /// `add` 参数区分依赖名与安装来源。
    #[test]
    fn distinguishes_dep_spec_from_source() {
        assert!(is_dep_spec("工具@^1.0"));
        assert!(is_dep_spec("官方HTTP"));
        assert!(!is_dep_spec("https://example.com/x.zip"));
        assert!(!is_dep_spec("github.com/acme/repo/工具"));
        assert!(!is_dep_spec("./local"));
        assert!(!is_dep_spec("a/b"));
    }
}
