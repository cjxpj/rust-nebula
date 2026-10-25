//! ZIP 压缩类内置函数与原生类。
//!
//! - **原生类 `ZIP`**（注入类，任何词库无需 `$引入`）：`$z:$new ZIP$` 后调用
//!   `压缩 / 解压 / 添加 / 列表 / 删除`，参数均显式传入 zip 路径。
//! - `备份服务器`：后台把整个应用数据目录打包（仅非 wasm）。

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{err, reg};
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::model::{ClassInstance, NasFunc};
use crate::value::Value;

pub fn register() {
    // 备份服务器：后台压缩整个应用数据目录，立即返回 zip 相对名字
    #[cfg(not(target_arch = "wasm32"))]
    reg("备份服务器", 0, false, backup_server);
    register_zip_class();
    register_zip_tool_class();
}

/// 模式别名归一到 r / w / a / x。
fn normalize_mode(s: &str) -> Option<&'static str> {
    match s.trim() {
        "" | "r" | "读" => Some("r"),
        "w" | "写" | "覆盖" => Some("w"),
        "a" | "追加" => Some("a"),
        "x" | "新建" | "独占" => Some("x"),
        _ => None,
    }
}

fn tool_instance(d: &DicInputs) -> Result<Arc<ClassInstance>> {
    d.v.scope
        .self_class()
        .ok_or_else(|| err("ZIP工具：缺少实例上下文"))
}

/// 读取 `ZIP工具` 实例的 zip 路径与模式。
fn tool_file(d: &DicInputs) -> Result<(Arc<ClassInstance>, String, String)> {
    let inst = tool_instance(d)?;
    let file = match inst.local_value.get("文件") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    };
    if file.is_empty() {
        return Err(err("ZIP工具：未指定 zip 文件"));
    }
    let mode = match inst.local_value.get("模式") {
        Some(Value::Str(s)) => s,
        _ => "r".to_string(),
    };
    Ok((inst, file, mode))
}

/// 原生类 `ZIP工具`：参考 Python `zipfile.ZipFile` 的状态化封装。
fn register_zip_tool_class() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // new <zip路径> [模式]：校验模式并初始化（w 重建 / a 不存在则新建 / x 仅新建 / r 必须存在）
    methods.insert(
        "new".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let file = d.inputs.string(1).trim().to_string();
            if file.is_empty() {
                return Err(err("ZIP工具：未指定 zip 文件"));
            }
            let mode = normalize_mode(&d.inputs.string(2))
                .ok_or_else(|| err("ZIP工具：模式只能是 r/读、w/写、a/追加、x/新建"))?;
            let inst = tool_instance(d)?;
            let exists = Path::new(&file).exists();
            match mode {
                "r" if !exists => {
                    return Err(err(format!("ZIP工具：文件不存在：{}", file)))
                }
                "x" if exists => return Err(err("ZIP工具：文件已存在（x 模式不覆盖）")),
                "x" => reset_zip(&file)?,
                "w" => reset_zip(&file)?,
                "a" if !exists => reset_zip(&file)?,
                _ => {}
            }
            inst.local_value.set("文件", Value::Str(file));
            inst.local_value.set("模式", Value::Str(mode.to_string()));
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 写 <源路径> [压缩内路径]
    methods.insert(
        "写".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, mode) = tool_file(d)?;
            if mode == "r" {
                return Err(err("ZIP工具：r 模式不可写入"));
            }
            add_to_zip(&file, &d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 写文本 <条目> <文本>
    methods.insert(
        "写文本".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, mode) = tool_file(d)?;
            if mode == "r" {
                return Err(err("ZIP工具：r 模式不可写入"));
            }
            write_entry(&file, &d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 读 <条目>
    methods.insert(
        "读".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(read_entry(&file, &d.inputs.string(1))?))
        }) as NasFunc,
    );

    // 列表
    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(list_names(&file)?))
        }) as NasFunc,
    );

    // 信息 [条目]
    methods.insert(
        "信息".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(info_zip(&file, &d.inputs.string(1))?))
        }) as NasFunc,
    );

    // 解压 <条目> [目标目录]
    methods.insert(
        "解压".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            extract_entry(&file, &d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 全部解压 [目标目录]
    methods.insert(
        "全部解压".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            let dest = d.inputs.string(1);
            let dest = if dest.trim().is_empty() {
                "."
            } else {
                dest.as_str()
            };
            if !do_unzip(&file, dest) {
                return Err(err("ZIP工具：解压失败"));
            }
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 测试
    methods.insert(
        "测试".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(test_zip(&file)?))
        }) as NasFunc,
    );

    // 删除 <条目>
    methods.insert(
        "删除".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, mode) = tool_file(d)?;
            if mode == "r" {
                return Err(err("ZIP工具：r 模式不可写入"));
            }
            delete_zip_entry(&file, &d.inputs.string(1))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 关闭：各操作即时落盘，仅保持调用习惯
    methods.insert(
        "关闭".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value> {
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    crate::imports::register_injected_class("ZIP工具", methods);
}

/// 注册原生类 `ZIP`：面向对象的 ZIP 操作（方法参数全部显式，便于在 lib 中封装）。
fn register_zip_class() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 压缩 <源目录> <目标zip>
    methods.insert(
        "压缩".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let src = d.inputs.string(1);
            let dest = d.inputs.string(2);
            if src.trim().is_empty() || dest.trim().is_empty() {
                return Err(err("ZIP.压缩：缺少源目录或目标 zip"));
            }
            Ok(Value::Str(
                if do_zip(&src, &dest) { "true" } else { "false" }.to_string(),
            ))
        }) as NasFunc,
    );

    // 解压 <zip> <目标目录>：目标目录为空时解到当前目录
    methods.insert(
        "解压".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let src = d.inputs.string(1);
            let dest = d.inputs.string(2);
            if src.trim().is_empty() {
                return Err(err("ZIP.解压：缺少 zip 路径"));
            }
            let dest = if dest.trim().is_empty() {
                ".".to_string()
            } else {
                dest
            };
            Ok(Value::Str(
                if do_unzip(&src, &dest) {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            ))
        }) as NasFunc,
    );

    // 添加 <zip> <源路径> [压缩内路径]：文件或目录均可，返回新增条目数
    methods.insert(
        "添加".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let n = add_to_zip(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Str(n.to_string()))
        }) as NasFunc,
    );

    // 写入 <zip> <条目> <文本>：追加一条文本（同 Python writestr）
    methods.insert(
        "写入".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            write_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Str("true".to_string()))
        }) as NasFunc,
    );

    // 读取 <zip> <条目>：读出条目文本（同 Python read）
    methods.insert(
        "读取".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            Ok(Value::Str(read_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
            )?))
        }) as NasFunc,
    );

    // 解压条目 <zip> <条目> <目标目录>：解压单个条目（同 Python extract）
    methods.insert(
        "解压条目".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            extract_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Str("true".to_string()))
        }) as NasFunc,
    );

    // 列表 <zip>：条目名 JSON 数组（同 Python namelist）
    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            Ok(Value::Str(list_names(&d.inputs.string(1))?))
        }) as NasFunc,
    );

    // 信息 <zip> [条目]：条目信息 JSON（同 Python infolist / getinfo）
    methods.insert(
        "信息".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            Ok(Value::Str(info_zip(
                &d.inputs.string(1),
                &d.inputs.string(2),
            )?))
        }) as NasFunc,
    );

    // 测试 <zip>：逐条读取校验（同 Python testzip），正常返回空串，否则返回首个异常条目名
    methods.insert(
        "测试".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            Ok(Value::Str(test_zip(&d.inputs.string(1))?))
        }) as NasFunc,
    );

    // 重置 <zip>：清空/新建一个空 zip
    methods.insert(
        "重置".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            reset_zip(&d.inputs.string(1))?;
            Ok(Value::Str("true".to_string()))
        }) as NasFunc,
    );

    // 删除 <zip> <条目>：删除该条目（目录前缀下的内容一并删除），返回删除条目数
    methods.insert(
        "删除".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let n = delete_zip_entry(&d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(n.to_string()))
        }) as NasFunc,
    );

    crate::imports::register_injected_class("ZIP", methods);
}

/// `备份服务器`：先确定备份 zip 的相对名字并立即返回，压缩在后台线程进行。
///
/// 备份整个应用数据目录到 `<应用数据目录>/backup/backup-<时间戳>.zip`，
/// 压缩时跳过 `backup/` 目录自身，避免把备份文件再打进去。
#[cfg(not(target_arch = "wasm32"))]
fn backup_server(_d: &mut DicInputs) -> Result<Value> {
    let root = crate::layout::app_dir_path();
    let backup_dir = root.join("backup");
    std::fs::create_dir_all(&backup_dir).map_err(|e| err(format!("创建备份目录失败：{}", e)))?;

    let name = format!(
        "backup-{}.zip",
        chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")
    );
    let out = backup_dir.join(&name);
    let tmp = backup_dir.join(format!("{}.tmp", name));
    std::thread::spawn(move || {
        if let Err(e) = zip_dir_excluding(&root, &tmp, &backup_dir) {
            let _ = std::fs::remove_file(&tmp);
            crate::log_plugin_err("备份服务器", &format!("备份失败：{}", e));
            return;
        }
        let _ = std::fs::rename(&tmp, &out);
    });

    Ok(Value::Str(format!("backup/{}", name)))
}

/// 递归打包目录，跳过 `skip` 目录；先写临时文件，成功后由调用方改名。
#[cfg(not(target_arch = "wasm32"))]
fn zip_dir_excluding(root: &Path, out: &Path, skip: &Path) -> std::result::Result<(), String> {
    let files = collect_tree(root, "", Some(skip)).map_err(|e| e.to_string())?;
    let file = File::create(out).map_err(|e| format!("创建 {} 失败：{}", out.display(), e))?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    add_files(&mut writer, &files, opts).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// 向 zip 写入文件或目录（同名条目覆盖），返回新增条目数。
///
/// - 文件：压缩内路径缺省用文件名；
/// - 目录：压缩内路径非空时作为前缀，空则把目录内容放到 zip 根。
fn add_to_zip(zip_path: &str, src: &str, entry: &str) -> Result<usize> {
    let zip_path = zip_path.trim();
    let src = src.trim();
    if zip_path.is_empty() || src.is_empty() {
        return Err(err("ZIP.添加：缺少 zip 路径或源路径"));
    }
    let src_path = Path::new(src);
    if !src_path.exists() {
        return Err(err(format!("ZIP.添加：源路径不存在：{}", src)));
    }
    let base = entry.trim().trim_matches('/');
    let files: Vec<(String, PathBuf)> = if src_path.is_dir() {
        let prefix = if base.is_empty() {
            String::new()
        } else {
            safe_entry(base)?
        };
        collect_tree(src_path, &prefix, None).map_err(|e| err(format!("读取源目录失败：{}", e)))?
    } else {
        let name = if base.is_empty() {
            src_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            safe_entry(base)?
        };
        if name.is_empty() {
            return Err(err("ZIP.添加：无法确定条目名"));
        }
        vec![(name, src_path.to_path_buf())]
    };
    let n = files.len();
    write_entries(zip_path, &files, &[])?;
    Ok(n)
}

/// 递归收集目录下的文件（条目名 = 前缀 + 相对路径）；`skip` 为要跳过的目录。
fn collect_tree(
    root: &Path,
    prefix: &str,
    skip: Option<&Path>,
) -> io::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    walk_tree(root, root, prefix, skip, &mut out)?;
    Ok(out)
}

fn walk_tree(
    root: &Path,
    cur: &Path,
    prefix: &str,
    skip: Option<&Path>,
    out: &mut Vec<(String, PathBuf)>,
) -> io::Result<()> {
    for entry in std::fs::read_dir(cur)? {
        let path = entry?.path();
        if skip == Some(path.as_path()) {
            continue;
        }
        if path.is_dir() {
            walk_tree(root, &path, prefix, skip, out)?;
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let name = if prefix.is_empty() {
            rel
        } else {
            format!("{}/{}", prefix, rel)
        };
        out.push((name, path));
    }
    Ok(())
}

/// 把一组文件写入 writer。
fn add_files(
    writer: &mut ZipWriter<File>,
    files: &[(String, PathBuf)],
    opts: SimpleFileOptions,
) -> io::Result<()> {
    for (name, path) in files {
        writer
            .start_file(name, opts)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        let mut f = File::open(path)?;
        io::copy(&mut f, writer)?;
    }
    Ok(())
}

/// 把一组文本条目写入 writer。
fn add_texts(
    writer: &mut ZipWriter<File>,
    texts: &[(String, String)],
    opts: SimpleFileOptions,
) -> io::Result<()> {
    for (name, text) in texts {
        writer
            .start_file(name, opts)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        writer.write_all(text.as_bytes())?;
    }
    Ok(())
}

/// zip 中是否已存在任一目标条目名。
fn has_any_name(zip_path: &str, names: &HashSet<&str>) -> Result<bool> {
    let mut archive = open_archive(zip_path)?;
    for i in 0..archive.len() {
        let e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        if names.contains(e.name()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 写入一批条目（同名覆盖）：无冲突时直接追加，否则重建后替换原文件。
fn write_entries(
    zip_path: &str,
    files: &[(String, PathBuf)],
    texts: &[(String, String)],
) -> Result<()> {
    let zip_path = zip_path.trim();
    if zip_path.is_empty() {
        return Err(err("ZIP：缺少 zip 路径"));
    }
    if let Some(p) = Path::new(zip_path).parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p).map_err(|e| err(format!("创建目录失败：{}", e)))?;
        }
    }
    let mut names: HashSet<&str> = HashSet::new();
    for (n, _) in files {
        names.insert(n.as_str());
    }
    for (n, _) in texts {
        names.insert(n.as_str());
    }
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let src = Path::new(zip_path);
    let existing = src.is_file() && src.metadata().map(|m| m.len() > 0).unwrap_or(false);

    // 快速路径：没有同名条目时直接追加，避免整包重写 / 重压缩。
    if existing && !has_any_name(zip_path, &names)? {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(zip_path)
            .map_err(|e| err(format!("打开 zip 失败：{}", e)))?;
        let mut writer =
            ZipWriter::new_append(file).map_err(|e| err(format!("解析 zip 失败：{}", e)))?;
        add_files(&mut writer, files, opts).map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        add_texts(&mut writer, texts, opts).map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        writer
            .finish()
            .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        return Ok(());
    }

    // 覆盖 / 新建：重建到临时文件后替换。
    let tmp = format!("{}.tmp", zip_path);
    {
        let out = File::create(&tmp).map_err(|e| err(format!("创建临时文件失败：{}", e)))?;
        let mut writer = ZipWriter::new(out);
        if existing {
            let file = File::open(src).map_err(|e| err(format!("打开 zip 失败：{}", e)))?;
            let mut archive =
                ZipArchive::new(file).map_err(|e| err(format!("解析 zip 失败：{}", e)))?;
            for i in 0..archive.len() {
                let mut e = archive
                    .by_index(i)
                    .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
                let name = e.name().to_string();
                if names.contains(name.as_str()) {
                    continue;
                }
                if e.is_dir() {
                    writer
                        .add_directory(name, opts)
                        .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
                } else {
                    writer
                        .start_file(name, opts)
                        .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
                    io::copy(&mut e, &mut writer)
                        .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
                }
            }
        }
        add_files(&mut writer, files, opts).map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        add_texts(&mut writer, texts, opts).map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        let file = writer
            .finish()
            .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
        drop(file);
    }
    std::fs::rename(&tmp, zip_path).map_err(|e| err(format!("替换 zip 失败：{}", e)))?;
    Ok(())
}

/// 校验并规范压缩内条目名（禁止绝对路径与 `..`）。
fn safe_entry(name: &str) -> Result<String> {
    let name = name.trim().replace('\\', "/");
    let name = name.trim_start_matches('/').to_string();
    if name.is_empty() {
        return Err(err("ZIP：条目名不能为空"));
    }
    if name
        .split('/')
        .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(err(format!("ZIP：非法的条目名：{}", name)));
    }
    Ok(name)
}

/// 打开 zip 用于读取。
fn open_archive(zip_path: &str) -> Result<ZipArchive<File>> {
    let zip_path = zip_path.trim();
    if zip_path.is_empty() {
        return Err(err("ZIP：缺少 zip 路径"));
    }
    let file = File::open(zip_path).map_err(|e| err(format!("打开 zip 失败：{}", e)))?;
    ZipArchive::new(file).map_err(|e| err(format!("解析 zip 失败：{}", e)))
}

/// 写入一条文本条目（同 Python `writestr`；同名条目覆盖）。
fn write_entry(zip_path: &str, entry: &str, text: &str) -> Result<()> {
    let entry = safe_entry(entry)?;
    write_entries(zip_path, &[], &[(entry, text.to_string())])
}

/// 读取条目文本（同 Python `read`）。
fn read_entry(zip_path: &str, entry: &str) -> Result<String> {
    /// 单条目读取上限（64 MiB），避免超大条目一次性撑爆内存。
    const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;
    let entry = safe_entry(entry)?;
    let mut archive = open_archive(zip_path)?;
    let mut e = archive
        .by_name(&entry)
        .map_err(|_| err(format!("ZIP：条目不存在：{}", entry)))?;
    let mut buf = Vec::new();
    e.by_ref()
        .take(MAX_READ_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
    if buf.len() as u64 > MAX_READ_BYTES {
        return Err(err("ZIP：条目过大，拒绝读取"));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 解压单个条目（同 Python `extract`）。
fn extract_entry(zip_path: &str, entry: &str, dest: &str) -> Result<()> {
    let entry = safe_entry(entry)?;
    let dest = if dest.trim().is_empty() {
        "."
    } else {
        dest.trim()
    };
    let mut archive = open_archive(zip_path)?;
    let mut e = archive
        .by_name(&entry)
        .map_err(|_| err(format!("ZIP：条目不存在：{}", entry)))?;
    let out_path = Path::new(dest).join(&entry);
    if e.is_dir() {
        std::fs::create_dir_all(&out_path).map_err(|e| err(format!("创建目录失败：{}", e)))?;
        return Ok(());
    }
    if let Some(p) = out_path.parent() {
        std::fs::create_dir_all(p).map_err(|e| err(format!("创建目录失败：{}", e)))?;
    }
    let mut out = File::create(&out_path).map_err(|e| err(format!("创建文件失败：{}", e)))?;
    io::copy(&mut e, &mut out).map_err(|e| err(format!("解压失败：{}", e)))?;
    Ok(())
}

/// 条目名列表（同 Python `namelist`）。
fn list_names(zip_path: &str) -> Result<String> {
    let mut archive = open_archive(zip_path)?;
    let mut names: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        names.push(e.name().to_string());
    }
    names.sort();
    Ok(serde_json::to_string(&names).unwrap_or_else(|_| "[]".to_string()))
}

/// 条目信息（同 Python `infolist` / `getinfo`）：给定条目返回单个对象，否则返回数组。
fn info_zip(zip_path: &str, entry: &str) -> Result<String> {
    let entry = entry.trim().trim_matches('/');
    let mut archive = open_archive(zip_path)?;
    let mut items = Vec::new();
    for i in 0..archive.len() {
        let e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        if !entry.is_empty() && e.name() != entry {
            continue;
        }
        items.push(json!({
            "名称": e.name(),
            "大小": e.size(),
            "压缩大小": e.compressed_size(),
            "CRC": e.crc32(),
            "目录": e.is_dir(),
        }));
    }
    if !entry.is_empty() {
        return items
            .into_iter()
            .next()
            .map(|v| v.to_string())
            .ok_or_else(|| err(format!("ZIP：条目不存在：{}", entry)));
    }
    items.sort_by(|a, b| a["名称"].as_str().cmp(&b["名称"].as_str()));
    Ok(serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()))
}

/// 逐条读取校验（同 Python `testzip`）：正常返回空串，否则返回首个异常条目名。
fn test_zip(zip_path: &str) -> Result<String> {
    let mut archive = open_archive(zip_path)?;
    for i in 0..archive.len() {
        let mut e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        let name = e.name().to_string();
        let mut sink = io::sink();
        if io::copy(&mut e, &mut sink).is_err() {
            return Ok(name);
        }
    }
    Ok(String::new())
}

/// 清空/新建一个空 zip。
fn reset_zip(zip_path: &str) -> Result<()> {
    let zip_path = zip_path.trim();
    if zip_path.is_empty() {
        return Err(err("ZIP：缺少 zip 路径"));
    }
    if let Some(p) = Path::new(zip_path).parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p).map_err(|e| err(format!("创建目录失败：{}", e)))?;
        }
    }
    let file = File::create(zip_path).map_err(|e| err(format!("创建 zip 失败：{}", e)))?;
    ZipWriter::new(file)
        .finish()
        .map_err(|e| err(format!("创建 zip 失败：{}", e)))?;
    Ok(())
}

/// 删除 zip 条目（含 `条目/` 前缀下的内容），返回删除条目数。
fn delete_zip_entry(zip_path: &str, entry: &str) -> Result<usize> {
    let zip_path = zip_path.trim();
    let entry = entry.trim().trim_matches('/');
    if zip_path.is_empty() {
        return Err(err("ZIP.删除：缺少 zip 路径"));
    }
    if entry.is_empty() {
        return Err(err("ZIP.删除：缺少条目名"));
    }
    let file = File::open(zip_path).map_err(|e| err(format!("打开 zip 失败：{}", e)))?;
    let mut archive = ZipArchive::new(file).map_err(|e| err(format!("解析 zip 失败：{}", e)))?;
    let tmp = format!("{}.tmp", zip_path);
    let mut removed = 0usize;
    {
        let out = File::create(&tmp).map_err(|e| err(format!("创建临时文件失败：{}", e)))?;
        let mut writer = ZipWriter::new(out);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let prefix = format!("{}/", entry);
        for i in 0..archive.len() {
            let mut e = archive
                .by_index(i)
                .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
            let name = e.name().to_string();
            if name == entry || name.starts_with(&prefix) {
                removed += 1;
                continue;
            }
            if e.is_dir() {
                writer
                    .add_directory(name, opts)
                    .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
            } else {
                writer
                    .start_file(name, opts)
                    .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
                io::copy(&mut e, &mut writer).map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
            }
        }
        writer
            .finish()
            .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
    }
    if removed > 0 {
        std::fs::rename(&tmp, zip_path).map_err(|e| err(format!("替换 zip 失败：{}", e)))?;
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(removed)
}

/// 递归压缩文件夹为 ZIP。
fn do_zip(src: &str, dest: &str) -> bool {
    let root = Path::new(src);
    if !root.is_dir() {
        return false;
    }
    let files = match collect_tree(root, "", None) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let file = match File::create(dest) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if add_files(&mut writer, &files, opts).is_err() {
        return false;
    }
    writer.finish().is_ok()
}

/// 解压 ZIP 到目标目录（含 Zip Slip / 解压炸弹防护）。
fn do_unzip(src: &str, dest: &str) -> bool {
    /// 条目数上限。
    const MAX_ENTRIES: usize = 100_000;
    /// 单个条目解压后字节上限（512 MiB）。
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    /// 解压后总字节上限（2 GiB）。
    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

    let file = match File::open(src) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return false,
    };
    if archive.len() > MAX_ENTRIES {
        return false;
    }
    let dest_root = Path::new(dest);
    let mut total: u64 = 0;

    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => return false,
        };
        let out_rel = match entry.enclosed_name() {
            Some(p) => p.to_path_buf(),
            None => return false,
        };
        if entry
            .unix_mode()
            .is_some_and(|m| m & 0o170000 == 0o120000)
        {
            return false;
        }
        let out_path = dest_root.join(out_rel);

        if entry.is_dir() {
            if std::fs::create_dir_all(&out_path).is_err() {
                return false;
            }
            continue;
        }
        if let Some(parent) = out_path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        let mut out = match File::create(&out_path) {
            Ok(f) => f,
            Err(_) => return false,
        };
        // 按实际解压字节限流（压缩包头里声明的 size 不可信）。
        let copied = match io::copy(&mut (&mut entry).take(MAX_ENTRY_BYTES + 1), &mut out) {
            Ok(n) => n,
            Err(_) => return false,
        };
        drop(out);
        if copied > MAX_ENTRY_BYTES {
            let _ = std::fs::remove_file(&out_path);
            return false;
        }
        total = total.saturating_add(copied);
        if total > MAX_BYTES {
            let _ = std::fs::remove_file(&out_path);
            return false;
        }
    }
    true
}
