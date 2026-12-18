use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::{err, reg};
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{ClassInstance, DicClass, NasFunc};
use crate::runtime::core::value::{Val, Value};

pub fn register() {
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

/// 校验路径与模式并按需初始化 zip 文件，返回归一后的模式。
fn prepare_zip_file(file: &str, raw_mode: &str, prefix: &str) -> Result<&'static str> {
    let mode = normalize_mode(raw_mode)
        .ok_or_else(|| err(format!("{prefix}：模式只能是 r/读、w/写、a/追加、x/新建")))?;
    crate::security::sandbox::guard_path_arg(file)?;
    let exists = Path::new(file).exists();
    match mode {
        "r" if !exists => return Err(err(format!("{prefix}：文件不存在：{}", file))),
        "x" if exists => return Err(err(format!("{prefix}：文件已存在（x 模式不覆盖）"))),
        "x" | "w" => reset_zip(file)?,
        "a" if !exists => reset_zip(file)?,
        _ => {}
    }
    Ok(mode)
}

fn tool_instance(d: &DicInputs) -> Result<Arc<ClassInstance>> {
    d.v.scope
        .self_class()
        .ok_or_else(|| err("ZIP工具：缺少实例上下文"))
}

/// 读取 ZIP工具 实例的 zip 路径与模式。
fn tool_file(d: &DicInputs) -> Result<(Arc<ClassInstance>, String, String)> {
    let inst = tool_instance(d)?;
    let file = match inst.local_value.get("文件") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    };
    if file.is_empty() {
        return Err(err("ZIP工具：未指定 zip 文件"));
    }
    crate::security::sandbox::guard_path_arg(&file)?;
    let mode = match inst.local_value.get("模式") {
        Some(Value::Str(s)) => s,
        _ => "r".to_string(),
    };
    Ok((inst, file, mode))
}

/// ZIP工具 的方法表：实例只能由自由函数 `打开压缩文件` 构造。
fn tool_methods() -> Arc<HashMap<String, NasFunc>> {
    static METHODS: OnceLock<Arc<HashMap<String, NasFunc>>> = OnceLock::new();
    METHODS
        .get_or_init(|| Arc::new(build_tool_methods()))
        .clone()
}

fn build_tool_methods() -> HashMap<String, NasFunc> {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 旧构造入口的墓碑：明确报错，避免 `new $ZIP工具` 静默构造空对象。
    methods.insert(
        "new".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value> {
            Err(err(
                "ZIP工具：new 构造入口已移除，请改用 $打开压缩文件 路径 [模式]$",
            ))
        }) as NasFunc,
    );

    methods.insert(
        "写".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, mode) = tool_file(d)?;
            if mode == "r" {
                return Err(err("ZIP工具：r 模式不可写入"));
            }
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            add_to_zip(&file, &d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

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

    methods.insert(
        "读".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(read_entry(&file, &d.inputs.string(1))?))
        }) as NasFunc,
    );

    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(list_names(&file)?))
        }) as NasFunc,
    );

    methods.insert(
        "信息".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(info_zip(&file, &d.inputs.string(1))?))
        }) as NasFunc,
    );

    methods.insert(
        "解压".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            crate::security::sandbox::guard_path_arg(&d.inputs.string(2))?;
            extract_entry(&file, &d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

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
            crate::security::sandbox::guard_path_arg(dest)?;
            if !do_unzip(&file, dest) {
                return Err(err("ZIP工具：解压失败"));
            }
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    methods.insert(
        "测试".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let (_, file, _) = tool_file(d)?;
            Ok(Value::Str(test_zip(&file)?))
        }) as NasFunc,
    );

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

    methods.insert(
        "关闭".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value> { Ok(Value::Str(String::new())) })
            as NasFunc,
    );

    methods
}

fn register_zip_tool_class() {
    crate::runtime::dict::imports::register_injected_class("ZIP工具", (*tool_methods()).clone());
    reg("打开压缩文件", 1, true, open_zip_file);
}

/// `$打开压缩文件 路径 [模式]$`：返回已绑定 zip 路径的 ZIP工具 对象，直接调用其全套方法。
/// 第二参省略时为 `r`；传 `w` / `a` / `x` 可创建或改写 zip。
fn open_zip_file(d: &mut DicInputs) -> Result<Value> {
    let file = d.inputs.string(1).trim().to_string();
    if file.is_empty() {
        return Err(err("打开压缩文件：未指定 zip 路径"));
    }
    let raw_mode = d.inputs.string(2);
    let raw_mode = if raw_mode.trim().is_empty() {
        "r"
    } else {
        raw_mode.as_str()
    };
    let mode = prepare_zip_file(&file, raw_mode, "打开压缩文件")?;
    let local = Val::arc();
    local.set_class_name(Some("ZIP工具".to_string()));
    local.set("文件", Value::Str(file));
    local.set("模式", Value::Str(mode.to_string()));
    Ok(Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: tool_methods(),
    })))
}

/// 注册原生类 ZIP：面向对象的 ZIP 操作（方法参数全部显式，便于在 lib 中封装）。
fn register_zip_class() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    methods.insert(
        "压缩".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            let src = d.inputs.string(1);
            let dest = d.inputs.string(2);
            if src.trim().is_empty() || dest.trim().is_empty() {
                return Err(err("ZIP.压缩：缺少源目录或目标 zip"));
            }
            crate::security::sandbox::guard_path_arg(&src)?;
            crate::security::sandbox::guard_path_arg(&dest)?;
            Ok(Value::Bool(do_zip(&src, &dest)))
        }) as NasFunc,
    );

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
            crate::security::sandbox::guard_path_arg(&src)?;
            crate::security::sandbox::guard_path_arg(&dest)?;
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

    methods.insert(
        "添加".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            crate::security::sandbox::guard_path_arg(&d.inputs.string(2))?;
            let n = add_to_zip(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Str(n.to_string()))
        }) as NasFunc,
    );

    methods.insert(
        "写入".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            write_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Bool(true))
        }) as NasFunc,
    );

    methods.insert(
        "读取".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            Ok(Value::Str(read_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
            )?))
        }) as NasFunc,
    );

    methods.insert(
        "解压条目".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            crate::security::sandbox::guard_path_arg(&d.inputs.string(3))?;
            extract_entry(
                &d.inputs.string(1),
                &d.inputs.string(2),
                &d.inputs.string(3),
            )?;
            Ok(Value::Bool(true))
        }) as NasFunc,
    );

    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            Ok(Value::Str(list_names(&d.inputs.string(1))?))
        }) as NasFunc,
    );

    methods.insert(
        "信息".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            Ok(Value::Str(info_zip(
                &d.inputs.string(1),
                &d.inputs.string(2),
            )?))
        }) as NasFunc,
    );

    methods.insert(
        "测试".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            Ok(Value::Str(test_zip(&d.inputs.string(1))?))
        }) as NasFunc,
    );

    methods.insert(
        "重置".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            reset_zip(&d.inputs.string(1))?;
            Ok(Value::Bool(true))
        }) as NasFunc,
    );

    methods.insert(
        "删除".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value> {
            crate::security::sandbox::guard_path_arg(&d.inputs.string(1))?;
            let n = delete_zip_entry(&d.inputs.string(1), &d.inputs.string(2))?;
            Ok(Value::Str(n.to_string()))
        }) as NasFunc,
    );

    crate::runtime::dict::imports::register_injected_class("ZIP", methods);
}

/// 备份服务器：先确定备份 zip 的相对名字并立即返回，压缩在后台线程进行。
#[cfg(not(target_arch = "wasm32"))]
fn backup_server(_d: &mut DicInputs) -> Result<Value> {
    let root = crate::base::paths::app_dir_path();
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
            crate::log_tag_err("备份服务器", &format!("备份失败：{}", e));
            return;
        }
        let _ = std::fs::rename(&tmp, &out);
    });

    Ok(Value::Str(format!("backup/{}", name)))
}

/// 递归打包目录，跳过 skip 目录；先写临时文件，成功后由调用方改名。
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

/// 递归收集目录下的文件（条目名 = 前缀 + 相对路径）；skip 为要跳过的目录。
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

/// 已知文件大小达到 ZIP32 大小字段上限时必须启用 ZIP64 扩展记录。
///
/// zip crate 在写入超过 0xFFFF_FFFF 字节且未声明 large_file 时直接报错，
/// 因此已知大小达到该阈值就提前启用；拿不到大小（未知）时不盲目开启。
fn needs_zip64(size: u64) -> bool {
    size >= u32::MAX as u64
}

/// 把一组文件写入 writer。
fn add_files(
    writer: &mut ZipWriter<File>,
    files: &[(String, PathBuf)],
    opts: SimpleFileOptions,
) -> io::Result<()> {
    for (name, path) in files {
        let mut f = File::open(path)?;
        // 已知大小且达到 4 GiB 时才启用 ZIP64；拿不到元数据时不盲目开启。
        let large = f.metadata().map(|m| needs_zip64(m.len())).unwrap_or(false);
        writer
            .start_file(name, opts.large_file(large))
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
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
        let large = needs_zip64(text.len() as u64);
        writer
            .start_file(name, opts.large_file(large))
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
        let name = String::from_utf8_lossy(e.name_raw());
        if names.contains(name.as_ref()) {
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
                let name = String::from_utf8_lossy(e.name_raw()).into_owned();
                if names.contains(name.as_str()) {
                    continue;
                }
                if e.is_dir() {
                    writer
                        .add_directory(name, opts)
                        .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
                } else {
                    let large = needs_zip64(e.size());
                    writer
                        .start_file(name, opts.large_file(large))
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

/// 校验并规范压缩内条目名（禁止绝对路径与 ..）。
fn safe_entry(name: &str) -> Result<String> {
    let name = name.trim().replace('\\', "/");
    // Windows 盘符（C:/...）与 UNC 前缀在 join 后仍可能变成绝对路径。
    if name.starts_with("//") || name.contains('\0') {
        return Err(err(format!("ZIP：非法的条目名：{}", name)));
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Err(err(format!("ZIP：非法的条目名：{}", name)));
    }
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
    if Path::new(&name).is_absolute() {
        return Err(err(format!("ZIP：非法的条目名：{}", name)));
    }
    use std::path::Component;
    if Path::new(&name)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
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

/// 写入一条文本条目（同名条目覆盖）。
fn write_entry(zip_path: &str, entry: &str, text: &str) -> Result<()> {
    let entry = safe_entry(entry)?;
    write_entries(zip_path, &[], &[(entry, text.to_string())])
}

/// 读取条目文本。
fn read_entry(zip_path: &str, entry: &str) -> Result<String> {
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

/// ZIP 解压上限；默认值来自 settings.rs 的 ZIP_MAX_* 常量。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZipLimits {
    pub(crate) max_entries: usize,
    pub(crate) max_entry_bytes: u64,
    pub(crate) max_total_bytes: u64,
}

/// 配置可调高，但不能配置成无限，统一按这些硬上限截断。
const HARD_MAX_ENTRIES: u64 = 1_000_000;
const HARD_MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const HARD_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// settings.rs 把上限写成 0 时使用的历史默认值；0 不表示「不限制」。
const FALLBACK_MAX_ENTRIES: u64 = 100_000;
const FALLBACK_MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const FALLBACK_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 规范化单个上限：0 回退默认值，超过硬上限时截断。
///
/// settings.rs 的常量是编译期整数，不再有「字符串非法」分支；这里只兜底 0
/// 和越界值，避免配置成 0 时被误读为「不限制」。
fn clamp_limit(raw: u64, fallback: u64, cap: u64) -> u64 {
    if raw == 0 { fallback } else { raw }.min(cap)
}

impl ZipLimits {
    /// 从 settings.rs 读取解压上限，并统一收进硬上限。
    fn from_settings() -> Self {
        Self {
            max_entries: clamp_limit(
                crate::host::settings::ZIP_MAX_ENTRIES as u64,
                FALLBACK_MAX_ENTRIES,
                HARD_MAX_ENTRIES,
            ) as usize,
            max_entry_bytes: clamp_limit(
                crate::host::settings::ZIP_MAX_ENTRY_BYTES,
                FALLBACK_MAX_ENTRY_BYTES,
                HARD_MAX_ENTRY_BYTES,
            ),
            max_total_bytes: clamp_limit(
                crate::host::settings::ZIP_MAX_TOTAL_BYTES,
                FALLBACK_MAX_TOTAL_BYTES,
                HARD_MAX_TOTAL_BYTES,
            ),
        }
    }
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self::from_settings()
    }
}

/// 读取当前 ZIP 解压上限（全部来自 settings.rs，不读环境变量）。
pub(crate) fn limits() -> ZipLimits {
    ZipLimits::from_settings()
}

/// 解压单个条目并强制单条目字节上限，成功返回写入字节数。
///
/// 超限时关闭并删除已写入的部分文件；同一条目解压失败仍沿用「解压失败：」前缀。
pub(crate) fn extract_entry_capped(
    zip_path: &str,
    entry: &str,
    dest: &str,
    limits: &ZipLimits,
) -> std::result::Result<u64, String> {
    let entry = safe_entry(entry).map_err(|e| e.to_string())?;
    let dest = if dest.trim().is_empty() {
        "."
    } else {
        dest.trim()
    };
    let mut archive = open_archive(zip_path).map_err(|e| e.to_string())?;
    let mut e = archive
        .by_name(&entry)
        .map_err(|_| format!("ZIP：条目不存在：{}", entry))?;
    let out_path = Path::new(dest).join(&entry);
    if e.is_dir() {
        std::fs::create_dir_all(&out_path).map_err(|e| format!("创建目录失败：{}", e))?;
        return Ok(0);
    }
    if let Some(p) = out_path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("创建目录失败：{}", e))?;
    }
    let mut out = File::create(&out_path).map_err(|e| format!("创建文件失败：{}", e))?;
    let copy_result = io::copy(
        &mut (&mut e).take(limits.max_entry_bytes.saturating_add(1)),
        &mut out,
    );
    drop(out);
    let copied = match copy_result {
        Ok(n) => n,
        Err(e) => {
            // 读取/写入中途失败也留下半成品，一并清掉。
            let _ = std::fs::remove_file(&out_path);
            return Err(format!("解压失败：{}", e));
        }
    };
    if copied > limits.max_entry_bytes {
        let _ = std::fs::remove_file(&out_path);
        return Err(format!(
            "ZIP：条目超过解压上限（{} 字节）",
            limits.max_entry_bytes
        ));
    }
    Ok(copied)
}

/// 解压单个条目。
fn extract_entry(zip_path: &str, entry: &str, dest: &str) -> Result<()> {
    let limits = limits();
    extract_entry_capped(zip_path, entry, dest, &limits).map_err(|e| err(e))?;
    Ok(())
}

/// 条目名列表。
fn list_names(zip_path: &str) -> Result<String> {
    let mut archive = open_archive(zip_path)?;
    let mut names: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        names.push(String::from_utf8_lossy(e.name_raw()).into_owned());
    }
    names.sort();
    Ok(serde_json::to_string(&names).unwrap_or_else(|_| "[]".to_string()))
}

/// 条目信息：给定条目返回单个对象，否则返回数组。
fn info_zip(zip_path: &str, entry: &str) -> Result<String> {
    let entry = entry.trim().trim_matches('/');
    let mut archive = open_archive(zip_path)?;
    let mut items = Vec::new();
    for i in 0..archive.len() {
        let e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        if !entry.is_empty() && String::from_utf8_lossy(e.name_raw()).as_ref() != entry {
            continue;
        }
        items.push(json!({
            "名称": String::from_utf8_lossy(e.name_raw()),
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

/// 逐条读取校验：正常返回空串，否则返回首个异常条目名。
fn test_zip(zip_path: &str) -> Result<String> {
    let mut archive = open_archive(zip_path)?;
    for i in 0..archive.len() {
        let mut e = archive
            .by_index(i)
            .map_err(|e| err(format!("读取 zip 失败：{}", e)))?;
        let name = String::from_utf8_lossy(e.name_raw()).into_owned();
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

/// 删除 zip 条目（含 条目/ 前缀下的内容），返回删除条目数。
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
            let name = String::from_utf8_lossy(e.name_raw()).into_owned();
            if name == entry || name.starts_with(&prefix) {
                removed += 1;
                continue;
            }
            if e.is_dir() {
                writer
                    .add_directory(name, opts)
                    .map_err(|e| err(format!("写入 zip 失败：{}", e)))?;
            } else {
                let large = needs_zip64(e.size());
                writer
                    .start_file(name, opts.large_file(large))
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
    let limits = limits();
    do_unzip_with_limits(src, dest, &limits)
}

/// 使用指定上限解压 ZIP；条目数、单条或总量超限时删除当前文件并返回 false。
fn do_unzip_with_limits(src: &str, dest: &str, limits: &ZipLimits) -> bool {
    let file = match File::open(src) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return false,
    };
    if archive.len() > limits.max_entries {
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
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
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
        let copy_result = io::copy(
            &mut (&mut entry).take(limits.max_entry_bytes.saturating_add(1)),
            &mut out,
        );
        drop(out);
        let copied = match copy_result {
            Ok(n) => n,
            Err(_) => {
                let _ = std::fs::remove_file(&out_path);
                return false;
            }
        };
        if copied > limits.max_entry_bytes {
            let _ = std::fs::remove_file(&out_path);
            return false;
        }
        total = total.saturating_add(copied);
        if total > limits.max_total_bytes {
            let _ = std::fs::remove_file(&out_path);
            return false;
        }
    }
    true
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn safe_entry_rejects_windows_and_traversal_names() {
        for name in [
            "C:/windows/evil.dll",
            "C:\\windows\\evil.dll",
            "//server/share/evil",
            "../evil",
            "a/../../b",
        ] {
            assert!(safe_entry(name).is_err(), "非法条目被放行：{name:?}");
        }
        // 前导斜杠会被剥成相对路径，结果仍被限制在解压根目录内。
        assert_eq!(safe_entry("/etc/passwd").unwrap(), "etc/passwd");
        assert_eq!(safe_entry("a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(safe_entry("a\\b.txt").unwrap(), "a/b.txt");
    }
}

#[cfg(test)]
mod zip_limits_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nebula_zip_limits_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = ZipWriter::new(File::create(path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for &(name, data) in entries {
            writer.start_file(name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn clamps_zero_and_hard_caps() {
        assert_eq!(clamp_limit(0, 7, 100), 7);
        assert_eq!(clamp_limit(42, 7, 100), 42);
        assert_eq!(clamp_limit(1_000, 7, 100), 100);
        assert_eq!(
            clamp_limit(u64::MAX, 7, 8 * 1024 * 1024 * 1024),
            8 * 1024 * 1024 * 1024
        );
    }

    #[test]
    fn limits_follow_settings_and_hard_caps() {
        let limits = limits();
        assert_eq!(
            limits.max_entries,
            clamp_limit(
                crate::host::settings::ZIP_MAX_ENTRIES as u64,
                FALLBACK_MAX_ENTRIES,
                HARD_MAX_ENTRIES
            ) as usize
        );
        assert_eq!(
            limits.max_entry_bytes,
            clamp_limit(
                crate::host::settings::ZIP_MAX_ENTRY_BYTES,
                FALLBACK_MAX_ENTRY_BYTES,
                HARD_MAX_ENTRY_BYTES
            )
        );
        assert_eq!(
            limits.max_total_bytes,
            clamp_limit(
                crate::host::settings::ZIP_MAX_TOTAL_BYTES,
                FALLBACK_MAX_TOTAL_BYTES,
                HARD_MAX_TOTAL_BYTES
            )
        );
        // 0 不表示「不限制」；默认构造与 limits() 必须读到同一份配置。
        assert_eq!(limits.max_entries, ZipLimits::default().max_entries);
        assert!(limits.max_entries > 0);
        assert!(limits.max_entry_bytes > 0);
        assert!(limits.max_total_bytes > 0);
        assert!(limits.max_entries as u64 <= HARD_MAX_ENTRIES);
        assert!(limits.max_entry_bytes <= HARD_MAX_ENTRY_BYTES);
        assert!(limits.max_total_bytes <= HARD_MAX_TOTAL_BYTES);
    }

    #[test]
    fn needs_zip64_only_at_four_gib() {
        assert!(!needs_zip64(u32::MAX as u64 - 1));
        assert!(needs_zip64(u32::MAX as u64));
        assert!(needs_zip64(u32::MAX as u64 + 1));
    }

    #[test]
    fn extract_entry_capped_writes_whole_entry() {
        let dir = temp_dir("ok");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"hello")]);
        let out = dir.join("out");
        let n = extract_entry_capped(
            zip.to_str().unwrap(),
            "a.txt",
            out.to_str().unwrap(),
            &ZipLimits::default(),
        )
        .unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_entry_capped_rejects_entry_over_limit() {
        let dir = temp_dir("entry_limit");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"hello")]);
        let out = dir.join("out");
        let limits = ZipLimits {
            max_entry_bytes: 3,
            ..ZipLimits::default()
        };
        let msg = extract_entry_capped(
            zip.to_str().unwrap(),
            "a.txt",
            out.to_str().unwrap(),
            &limits,
        )
        .unwrap_err();
        assert!(msg.contains("条目超过解压上限"), "{msg}");
        crate::api::test_support::assert_removed(&out.join("a.txt"), "解压超限的文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn do_unzip_rejects_too_many_entries() {
        let dir = temp_dir("count_limit");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"a"), ("b.txt", b"b")]);
        let out = dir.join("out");
        let limits = ZipLimits {
            max_entries: 1,
            ..ZipLimits::default()
        };
        assert!(!do_unzip_with_limits(
            zip.to_str().unwrap(),
            out.to_str().unwrap(),
            &limits
        ));
        assert!(!out.join("a.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn do_unzip_stops_when_total_exceeded() {
        let dir = temp_dir("total_limit");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"aaaa"), ("b.txt", b"bbbb")]);
        let out = dir.join("out");
        let limits = ZipLimits {
            max_total_bytes: 6,
            ..ZipLimits::default()
        };
        assert!(!do_unzip_with_limits(
            zip.to_str().unwrap(),
            out.to_str().unwrap(),
            &limits
        ));
        assert!(out.join("a.txt").exists());
        crate::api::test_support::assert_removed(&out.join("b.txt"), "解压超限的当前文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn do_unzip_extracts_folder_with_default_limits() {
        let dir = temp_dir("unzip_ok");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"hello"), ("sub/b.txt", b"world")]);
        let out = dir.join("out");
        assert!(do_unzip_with_limits(
            zip.to_str().unwrap(),
            out.to_str().unwrap(),
            &ZipLimits::default()
        ));
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read(out.join("sub").join("b.txt")).unwrap(),
            b"world"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn do_unzip_removes_partial_file_over_entry_limit() {
        let dir = temp_dir("unzip_entry_limit");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("big.bin", b"hello")]);
        let out = dir.join("out");
        let limits = ZipLimits {
            max_entry_bytes: 3,
            ..ZipLimits::default()
        };
        assert!(!do_unzip_with_limits(
            zip.to_str().unwrap(),
            out.to_str().unwrap(),
            &limits
        ));
        crate::api::test_support::assert_removed(&out.join("big.bin"), "解压超限的半成品");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn do_unzip_rejects_parent_dir_entry() {
        let dir = temp_dir("unzip_traversal");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("../evil.txt", b"evil")]);
        let out = dir.join("out");
        assert!(!do_unzip_with_limits(
            zip.to_str().unwrap(),
            out.to_str().unwrap(),
            &ZipLimits::default()
        ));
        assert!(!dir.join("evil.txt").exists(), "不得写出解压目录之外的文件");
        assert!(!out.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_entry_capped_rejects_unsafe_names() {
        let dir = temp_dir("unsafe_names");
        let zip = dir.join("a.zip");
        make_zip(&zip, &[("a.txt", b"hello")]);
        let out = dir.join("out");
        let zip_s = zip.to_str().unwrap().to_string();
        let out_s = out.to_str().unwrap().to_string();
        for name in ["../evil.txt", "C:/evil.txt", "..\\evil.txt"] {
            let msg = extract_entry_capped(&zip_s, name, &out_s, &ZipLimits::default())
                .expect_err("危险条目名必须被拒绝");
            assert!(msg.contains("非法的条目名"), "{name}: {msg}");
        }
        assert!(!out.exists(), "不应为危险条目创建解压目录");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
