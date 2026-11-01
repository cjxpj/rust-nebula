//! `np`：Nebula 库管理器 CLI。与引擎、启动器分开，只操作 `pkg/` 目录。

use std::path::PathBuf;

use nebula_pkg::{
    ensure_lock, has_signature, install, list_json, pack_dir, read_manifest, read_trusted_key,
    refresh_lock, remove, scan, suggested_file_name, sync_packages, vendor, verify_package,
    InstallOptions, PackOptions, PackageKey, TrustStore,
};

#[derive(Debug, Default)]
struct Opts {
    root: Option<PathBuf>,
    program: Option<PathBuf>,
    global: bool,
    json: bool,
    force: bool,
    name: Option<String>,
    author: Option<String>,
    from: Option<PathBuf>,
    to: Option<PathBuf>,
    app: Option<PathBuf>,
    key: Option<PathBuf>,
    out: Option<PathBuf>,
    publisher: Option<String>,
    trust_key: Option<PathBuf>,
    allow_unsigned: bool,
}

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
                println!("np {}", env!("CARGO_PKG_VERSION"));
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
            "--allow-unsigned" => {
                opts.allow_unsigned = true;
                i += 1;
            }
            "--root" | "--program" | "--name" | "--author" | "--from" | "--to" | "--app"
            | "--key" | "--out" | "--publisher" | "--trust-key" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!("np: {arg} 缺少参数");
                    return 2;
                };
                let p = PathBuf::from(value);
                match arg {
                    "--root" => opts.root = Some(p),
                    "--program" => opts.program = Some(p),
                    "--name" => opts.name = Some(value.clone()),
                    "--author" => opts.author = Some(value.clone()),
                    "--from" => opts.from = Some(p),
                    "--to" => opts.to = Some(p),
                    "--app" => opts.app = Some(p),
                    "--key" => opts.key = Some(p),
                    "--out" => opts.out = Some(p),
                    "--publisher" => opts.publisher = Some(value.clone()),
                    "--trust-key" => opts.trust_key = Some(p),
                    _ => {}
                }
                i += 2;
            }
            s if s.starts_with('-') => {
                eprintln!("np: 未知参数 {s}（--help 查看用法）");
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
        "install" | "add" | "i" => cmd_install(&opts, &pos),
        "remove" | "rm" | "uninstall" => cmd_remove(&opts, &pos),
        "sync" => cmd_sync(&opts),
        "vendor" => cmd_vendor(&opts),
        "lock" => cmd_lock(&opts),
        "audit" => cmd_audit(&opts, &pos),
        "root" => cmd_root(&opts),
        "keygen" => cmd_keygen(&opts),
        "sign" => cmd_sign(&opts, &pos),
        "verify" => cmd_verify(&opts, &pos),
        "trust" => cmd_trust(&opts, &pos),
        "pack" => cmd_pack(&opts, &pos),
        other => Err(format!("未知命令：{other}（--help 查看用法）")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("np: {e}");
            1
        }
    }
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
        let legacy = if p.legacy { "（旧式）" } else { "" };
        println!(
            "{:<32} {:<10} {}{}",
            p.name, version, p.manifest.desc, legacy
        );
    }
    Ok(())
}

fn cmd_install(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let Some(spec) = pos.first() else {
        return Err("install 缺少库来源（GitHub 仓库 / zip 直链 / 本地目录）".to_string());
    };
    let root = if let Some(r) = &opts.root {
        r.clone()
    } else if opts.global {
        global_root(opts)?
    } else {
        std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?
    };
    let result = install(
        spec,
        &InstallOptions {
            root,
            name: opts.name.clone(),
            author: opts.author.clone(),
            force: opts.force,
            allow_unsigned: opts.allow_unsigned,
            trust_key: opts.trust_key.clone(),
        },
    )?;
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
    }
    Ok(())
}

fn cmd_remove(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let Some(name) = pos.first() else {
        return Err("remove 缺少库名".to_string());
    };
    let root = resolve_root(opts, true)?;
    let result = remove(&root, name, opts.force)?;
    if opts.json {
        println!("{}", result.json());
    } else {
        println!("已删除：{}（{}）", result.name, result.dir.display());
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

fn cmd_vendor(opts: &Opts) -> Result<(), String> {
    let from = opts
        .from
        .clone()
        .or_else(|| opts.root.clone())
        .ok_or_else(|| "vendor 需要 --from <源 pkg 目录>".to_string())?;
    let app = opts
        .app
        .clone()
        .unwrap_or(std::env::current_dir().map_err(|e| format!("读取当前目录失败：{e}"))?);
    let copied = vendor(&from, &app)?;
    if opts.json {
        println!(
            "{}",
            serde_json::json!({ "status": "ok", "app": app.to_string_lossy(), "copied": copied })
        );
    } else {
        println!(
            "已 vendor 到 {}：{}",
            app.join("vendor").display(),
            copied.join("、")
        );
    }
    Ok(())
}

fn cmd_lock(opts: &Opts) -> Result<(), String> {
    let root = resolve_root(opts, true)?;
    let added = ensure_lock(&root)?;
    let refreshed = if opts.force {
        refresh_lock(&root)?
    } else {
        0
    };
    if opts.json {
        println!(
            "{}",
            serde_json::json!({ "status": "ok", "root": root.to_string_lossy(), "added": added, "refreshed": refreshed })
        );
    } else if added == 0 && refreshed == 0 {
        println!("锁已是最新：{}", root.display());
    } else {
        println!(
            "已补 {} 条、刷新 {} 条锁记录：{}",
            added,
            refreshed,
            root.display()
        );
    }
    Ok(())
}

fn cmd_audit(opts: &Opts, pos: &[String]) -> Result<(), String> {
    let action = pos.first().map(|s| s.as_str()).unwrap_or("status");
    match action {
        "status" => {
            let configured = nebula_pkg::audit::configured_file();
            let enabled = nebula_pkg::audit::enabled();
            if opts.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "ok",
                        "enabled": enabled,
                        "file": configured.as_ref().map(|p| p.display().to_string()),
                        "actor": nebula_pkg::audit::actor(),
                    })
                );
            } else {
                match &configured {
                    Some(path) => println!(
                        "审计文件：{}（{}）",
                        path.display(),
                        if enabled { "启用" } else { "打开失败" }
                    ),
                    None => println!("未配置审计文件：nebula-pkg/src/settings.rs 的 AUDIT_FILE"),
                }
                println!("操作者：{}", nebula_pkg::audit::actor());
            }
            Ok(())
        }
        "verify" => {
            let path = if let Some(p) = pos.get(1) {
                PathBuf::from(p)
            } else {
                nebula_pkg::audit::configured_file()
                    .ok_or_else(|| "audit verify 缺少日志路径，且未配置 AUDIT_FILE".to_string())?
            };
            match nebula_pkg::audit::verify(&path) {
                Ok(report) => {
                    if opts.json {
                        println!("{}", report.to_json());
                    } else {
                        println!(
                            "审计链有效：{} 条记录，{} 字节，{} 个文件",
                            report.records, report.bytes, report.files
                        );
                        if report.truncated {
                            println!(
                                "（最旧归档已轮转删除，当前链从 seq {} 开始）",
                                report.first_seq
                            );
                        }
                    }
                    Ok(())
                }
                Err(e) => Err(format!("审计链校验失败：{e}")),
            }
        }
        other => Err(format!("audit 未知子命令：{other}（status / verify）")),
    }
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
    if let Some(v) = nebula_pkg::settings::PKG_ROOT {
        if !v.trim().is_empty() {
            return Ok(PathBuf::from(v));
        }
    }
    if let Some(program) = &opts.program {
        return Ok(program.join("pkg"));
    }
    if let Some(v) = nebula_pkg::settings::PROGRAM_DIR {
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
        "无法确定全局库目录：请用 --program <程序目录>、--root <pkg目录>，或在 nebula-pkg/src/settings.rs 设置 PKG_ROOT"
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
            "公钥文件：{}（可分发，用于 np trust / --trust-key）",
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
    println!("np {} — Nebula 库管理器", env!("CARGO_PKG_VERSION"));
    println!();
    println!("用法：");
    println!("  np list [--json] [--root <pkg目录>]            列出全局库");
    println!("  np install <来源> [-g] [--force] [--name 名] [--author 作者] [--allow-unsigned] [--trust-key 公钥]");
    println!("      安装库并递归安装清单 `依赖`（-g 装到程序目录 pkg/，否则当前目录；--force 覆盖/升级）");
    println!("  np remove <库名> [-g] [--force]               删除库（被依赖时需 --force）");
    println!("  np sync --from <源 pkg> --to <目标 pkg>        同步运行时种子库");
    println!(
        "  np vendor --from <源 pkg> [--app <应用目录>]    复制锁定库到 <应用>/vendor（离线隔离）"
    );
    println!("  np lock [--force] [--root <pkg>]               为带 `模块` 的库补 nebula.lock；--force 重算内容哈希");
    println!("  np root                                        打印全局库根");
    println!("  np audit status [--json]                       查看安装审计配置");
    println!("  np audit verify [日志] [--json]                校验 JSONL 哈希链（默认用 AUDIT_FILE）");
    println!("  np keygen --out <私钥文件> --publisher <名称>  生成 Ed25519 发布密钥与 .pub 公钥");
    println!("  np sign <包目录> --key <私钥文件> [--json]     写 nebula.sig");
    println!("  np verify <包目录> [--trust-key <公钥>] [--allow-unsigned]  校验签名与内容");
    println!("  np trust <公钥文件> [--root <pkg>]             把公钥写入 trusted-keys.json");
    println!(
        "  np pack <包目录> [--out <归档>] [--force]       生成固定条目顺序/时间戳/权限的 zip"
    );
    println!("      默认输出 <名称>-<版本>.zip；内容哈希与签名内容一致；输出不能位于源目录内");
    println!();
    println!("来源：");
    println!("  github.com/owner/repo[/子目录][@版本]  模块路径（推荐）");
    println!("  owner/repo             GitHub 仓库（默认 main，可写 owner/repo#分支 或 @版本）");
    println!("  https://github.com/... GitHub 仓库 URL");
    println!("  https://.../x.zip      zip 直链");
    println!("  ./本地库目录 / x.zip   本地目录或压缩包");
    println!();
    println!("依赖：");
    println!("  nebula.ini 用重复的 `依赖 = 目标@约束` 声明，例如：");
    println!("    依赖 = cjxpj/初始化@1.2.3");
    println!("    依赖 = github.com/acme/demo/libs/面板@^1.2.3");
    println!(
        "  约束支持精确版本 / ^ / ~ / >= / > / <= / < / = / *；远程依赖自动安装要求精确版本。"
    );
    println!();
    println!("版本只写在 np 命令里；$引入 里写模块路径 / 别名，不写版本、不联网。");
    println!("全局库根：--root > settings.rs PKG_ROOT > --program/pkg > exe/pkg > cwd/pkg");
}
