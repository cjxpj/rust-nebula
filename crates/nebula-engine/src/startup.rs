//! 词库库元信息与运行时文件同步。
//!
//! 库的引入与启动由启动词库 `start.n` 负责：每个库先 `变量:$引入 <库名>$`
//! 赋给实例，再调用 `$变量.启动(服务器指针)`，把服务器指针等参数注入进去。
//! 引擎只提供 pkg 库同步、清单解析与启动词库执行入口；`start.n` 由启动器
//! 显式传给 `Engine::run_start`。工作目录里的默认文件（start.n / private /
//! public / 字体）由 `pkg/初始化` 在 `$设置工作目录` 之后加载。

use std::path::{Path, PathBuf};

use crate::error::{EngineError, Result};
use crate::value::Value;

pub const MANIFEST_FILE: &str = "nebula.ini";

#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub desc: String,
    pub entry: String,
}

fn parse_ini(text: &str) -> std::collections::HashMap<String, String> {
    let mut m = std::collections::HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        m.insert(k.to_string(), v.trim().to_string());
    }
    m
}

/// 解析清单文本；fallback_name 为 名称 缺省值。
pub fn parse_manifest(text: &str, fallback_name: &str) -> Manifest {
    let m = parse_ini(text);
    let pick = |k: &str| m.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
    let name = pick("名称");
    Manifest {
        name: if name.is_empty() {
            fallback_name.to_string()
        } else {
            name
        },
        version: pick("版本"),
        desc: pick("描述"),
        entry: {
            let e = pick("入口");
            if e.is_empty() {
                "main.n".to_string()
            } else {
                e
            }
        },
    }
}

/// 清单里的版本（空视为无版本），供同步比对。
pub fn manifest_version(text: &str) -> Option<String> {
    let v = parse_ini(text).remove("版本")?.trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 读取目录库清单；目录没有 nebula.ini 时返回 None。
pub fn read_manifest(dir: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).ok()?;
    let fallback = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(parse_manifest(&text, &fallback))
}

/// 显式执行启动词库（库引入 / 启动函数 / 服务器创建都在其中完成）。
pub fn run_start(path: &Path) -> Result<String> {
    let dic = crate::runner::NebulaDic::from_file(&path.to_string_lossy())?;
    crate::broadcast::clear();
    crate::broadcast::register_from_dic(&dic);
    dic.val
        .root()
        .set("版本", Value::Str(crate::VERSION.to_string()));
    crate::value::global_var().set_raw("版本", Value::Str(crate::VERSION.to_string()));
    Ok(crate::runner::dic_run(&dic, "main"))
}

/// 把源目录里的库同步到程序目录 `pkg/`：目标缺失 / 版本变化 / 文件缺失时整库覆盖。
/// 返回被更新的库名。源与目标是同一目录时为空操作。
pub fn sync_packages(src: &Path, dst: &Path) -> Vec<String> {
    if !src.is_dir() {
        return Vec::new();
    }
    if same_dir(src, dst) {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(src) else {
        return Vec::new();
    };
    let mut updated = Vec::new();
    for e in rd.flatten() {
        let from = e.path();
        if !from.is_dir() {
            continue;
        }
        let Some(manifest) = read_manifest(&from) else {
            continue;
        };
        let Some(name) = from.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let to = dst.join(&name);
        if need_sync(&from, &to, &manifest) && copy_tree(&from, &to).is_ok() {
            updated.push(name);
        }
    }
    updated
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn need_sync(src: &Path, dst: &Path, manifest: &Manifest) -> bool {
    let Some(dst_manifest) = read_manifest(dst) else {
        return true;
    };
    if !manifest.version.is_empty() && manifest.version != dst_manifest.version {
        return true;
    }
    if manifest.version.is_empty() && manifest.name != dst_manifest.name {
        return true;
    }
    collect_files(src)
        .iter()
        .any(|rel| !dst.join(rel).is_file())
}

fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(dir) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let from = e.path();
        let to = dst.join(e.file_name());
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 统一错误构造（供宿主调用）。
pub fn error(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}
