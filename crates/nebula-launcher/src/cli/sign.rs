//! `ext-sign` / `ext-verify` 子命令：原生扩展旁签生成与验签。

use std::path::{Path, PathBuf};

use super::print_help;

pub(super) fn cmd_ext_sign(args: &[String]) -> Result<i32, String> {
    let mut key: Option<String> = None;
    let mut target: Option<String> = None;
    let mut includes: Vec<PathBuf> = Vec::new();
    let mut force = false;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--force" => force = true,
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--key" => {
                i += 1;
                key = Some(
                    args.get(i)
                        .ok_or_else(|| "--key 缺少参数".to_string())?
                        .clone(),
                );
            }
            s if s.starts_with("--key=") => {
                key = Some(s["--key=".len()..].to_string());
            }
            "--include" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| "--include 缺少参数".to_string())?;
                includes.push(PathBuf::from(p));
            }
            s if s.starts_with("--include=") => {
                let p = &s["--include=".len()..];
                if p.is_empty() {
                    return Err("--include 缺少参数".to_string());
                }
                includes.push(PathBuf::from(p));
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => {
                if target.is_some() {
                    return Err("ext-sign 只接受一个扩展文件".to_string());
                }
                target = Some(s.to_string());
            }
        }
        i += 1;
    }
    let target = target.ok_or_else(|| "ext-sign 需要扩展文件路径".to_string())?;
    let key = key.ok_or_else(|| "ext-sign 需要 --key <私钥文件>".to_string())?;
    let path = Path::new(&target);
    let key = nebula::security::extsign::KeyPair::load(Path::new(&key), true)?;
    // 只给主文件时保持 v1（兼容旧旁签）；给了 --include 才生成覆盖依赖列表的 v2。
    let sig = if includes.is_empty() {
        nebula::security::extsign::sign_file(path, &key)?
    } else {
        nebula::security::extsign::sign_files(path, &includes, &key)?
    };
    let sig_path = nebula::security::extsign::write_signature(path, &sig, force)?;
    println!("已签名：{}", sig_path.display());
    if sig.version() == 2 {
        println!(
            "格式：{}（含 {} 个文件）",
            nebula::security::extsign::SIG_FORMAT_V2,
            sig.files.len()
        );
    } else {
        println!("格式：{}", nebula::security::extsign::SIG_FORMAT);
    }
    println!("发布者：{}", sig.publisher);
    println!("key_id：{}", sig.key_id);
    println!("内容哈希：{}", sig.sha256);
    for f in &sig.files {
        println!("文件：{} {}", f.path, f.sha256);
    }
    Ok(0)
}

pub(super) fn cmd_ext_verify(args: &[String]) -> Result<i32, String> {
    let mut root: Option<String> = None;
    let mut target: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--root" => {
                i += 1;
                root = Some(
                    args.get(i)
                        .ok_or_else(|| "--root 缺少参数".to_string())?
                        .clone(),
                );
            }
            s if s.starts_with("--root=") => {
                root = Some(s["--root=".len()..].to_string());
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            s => {
                if target.is_some() {
                    return Err("ext-verify 只接受一个扩展文件".to_string());
                }
                target = Some(s.to_string());
            }
        }
        i += 1;
    }
    let target = target.ok_or_else(|| "ext-verify 需要扩展文件路径".to_string())?;
    let path = Path::new(&target);
    let trust = if let Some(root) = root {
        nebula::security::extsign::TrustStore::load(Path::new(&root))?
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| "无法确定扩展所在目录".to_string())?;
        // 扩展通常位于 <库目录>/扩展/；信任根从库目录的上一级开始找，
        // 不能把安装包自带的 trusted-keys.json 当作信任根。
        let lib_root = if parent
            .file_name()
            .is_some_and(|n| n == nebula::base::paths::EXT_DIR_NAME)
        {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        let file = nebula::security::extsign::trust_file_for(lib_root);
        nebula::security::extsign::TrustStore::load_file(&file)?
    };
    let verified = nebula::security::extsign::verify_file(path, &trust, None)?;
    if verified.unsigned {
        println!("未签名（已显式允许）");
    } else {
        println!("签名有效");
        println!("发布者：{}", verified.publisher);
        println!("key_id：{}", verified.key_id);
        println!("内容哈希：{}", verified.sha256);
        if !verified.files.is_empty() {
            println!(
                "格式：{}（含 {} 个文件）",
                nebula::security::extsign::SIG_FORMAT_V2,
                verified.files.len()
            );
            for f in &verified.files {
                println!("文件：{} {}", f.path, f.sha256);
            }
        } else {
            println!("格式：{}", nebula::security::extsign::SIG_FORMAT);
        }
    }
    Ok(0)
}
