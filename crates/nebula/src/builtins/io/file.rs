#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use serde_json::Value as Json;

use super::{err};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::core::inputs::DicInputs;
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::core::model::{DicClass, NasFunc};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::core::value::Val;
use crate::runtime::core::value::Value;

/// 路径：展开 Windows 风格 `%变量%`，空串视为当前数据根；相对路径以 `app_dir`（租户内为租户根）为基准。
/// 相对路径的解析基准是**数据目录**；数据目录里不存在时回退到**程序目录**。
///
/// 目的是让面板「文件管理」既能编辑运行数据（`database/`、`public/`…），
/// 又能编辑内置资源（`pkg/`、`start/`）——这两类在开发态分属两个目录
/// （`dev/` 与 `crates/nebula-launcher/assets/`），但在界面上是同一棵树。
/// 写新文件时按父目录是否存在决定落点，避免把 `database/x.db` 写到程序目录里。
fn path_of(s: &str) -> PathBuf {
    let s = crate::base::util::expand_env_path(s);
    if s.is_empty() {
        return crate::base::paths::app_dir_path();
    }
    let p = crate::base::paths::resolve_app_path(&s);
    if p.exists() || Path::new(&s).is_absolute() {
        return p;
    }
    let has_dir = Path::new(&s)
        .parent()
        .is_some_and(|d| !d.as_os_str().is_empty());
    let alt = crate::base::paths::program_dir_path().join(&s);
    if alt.exists() || (has_dir && alt.parent().is_some_and(|d| d.is_dir())) {
        return alt;
    }
    p
}

/// 路径参数：只有 `@/` 前缀按当前执行词库所在目录展开成绝对路径，其它原样返回
/// （相对路径随后由 [`path_of`] 按数据目录解析，空串仍为空）。
fn input_path(d: &crate::runtime::core::inputs::DicInputs, raw: &str) -> String {
    crate::builtins::at_path(d, raw).unwrap_or_else(|| raw.to_string())
}

/// 取第 i 个路径参数并解析成绝对/数据目录基准的 PathBuf。
fn arg_path(d: &crate::runtime::core::inputs::DicInputs, i: usize) -> PathBuf {
    path_of(&input_path(d, &d.inputs.string(i)))
}

/// 递归收集目录条目（`$搜索文件` 用）：`rel` 是相对给定根的路径前缀。
fn collect_search(
    dir: &Path,
    rel: &str,
    deep: bool,
    matched: &dyn Fn(&str) -> bool,
    out: &mut Vec<Json>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // 同 `$目录条目`：跟随符号链接 / junction 判断目录，否则搜索会漏掉链接指向的子树。
        let Ok(md) = fs::metadata(e.path()) else {
            continue;
        };
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel, name)
        };
        if matched(&name) {
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let mut item = serde_json::Map::new();
            item.insert("name".to_string(), Json::String(name.clone()));
            item.insert("path".to_string(), Json::String(path.clone()));
            item.insert("dir".to_string(), Json::Bool(md.is_dir()));
            item.insert("size".to_string(), Json::from(md.len() as i64));
            item.insert("mtime".to_string(), Json::from(mtime));
            out.push(Json::Object(item));
        }
        if deep && md.is_dir() {
            collect_search(&e.path(), &path, deep, matched, out);
        }
    }
}

/// 读取字节区间：磁盘文件只读指定范围，缺失时回退内嵌内容切片；文本按 UTF-8 字符边界裁剪。
fn read_range_bytes(path: &str, start: u64, len: usize) -> std::io::Result<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let p = path_of(path);
        if let Ok(mut f) = fs::File::open(&p) {
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            if start >= size || len == 0 {
                return Ok(Vec::new());
            }
            f.seek(SeekFrom::Start(start))?;
            let want = (size - start).min(len as u64) as usize;
            let mut buf = vec![0u8; want];
            let mut filled = 0usize;
            while filled < want {
                match f.read(&mut buf[filled..])? {
                    0 => break,
                    n => filled += n,
                }
            }
            buf.truncate(filled);
            return Ok(trim_utf8_chunk(buf));
        }
    }
    let data = read_bytes(path)?;
    let start = start.min(data.len() as u64) as usize;
    let end = start.saturating_add(len).min(data.len());
    Ok(trim_utf8_chunk(data[start..end].to_vec()))
}

/// 文本块末尾若停在多字节字符中间，退回该字符开头；二进制原样返回。
fn trim_utf8_chunk(mut buf: Vec<u8>) -> Vec<u8> {
    if buf.is_empty() {
        return buf;
    }
    match std::str::from_utf8(&buf) {
        Ok(_) => buf,
        Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
            buf.truncate(e.valid_up_to());
            buf
        }
        Err(_) => buf,
    }
}

/// 读取整文件字节：磁盘优先；缺失时回退插件内嵌的库种子（pkg/<库名>/<相对路径>，不落盘）。
fn read_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    match crate::security::limits::read_file(&path_of(path)) {
        Ok(data) => Ok(data),
        // 超限错误必须原样返回；其它读取失败回退插件内嵌内容。
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Err(e),
        Err(e) => {
            let Some(data) = crate::runtime::dict::imports::read_app_bytes(path) else {
                return Err(e);
            };
            crate::security::limits::check(data.len(), "读取内嵌文件")
                .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidData, msg))?;
            Ok(data)
        }
    }
}

/// 读取整文件为字符串（非法 UTF-8 时以替换字符容错）。
fn read_text(path: &str) -> std::io::Result<String> {
    let b = read_bytes(path)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// 写入整文件（原子替换），自动创建父目录。
fn write_to_file(path: &str, data: &str) -> std::io::Result<()> {
    write_bytes_to_file(path, data.as_bytes())
}

/// 写入整文件（原始字节，原子替换），自动创建父目录。
fn write_bytes_to_file(path: &str, data: &[u8]) -> std::io::Result<()> {
    crate::base::fs::atomic_fs::write_atomic(&path_of(path), data)
}

/// 追加写入文件（原始字节），自动创建父目录。
fn append_bytes_to_file(path: &str, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let pb = path_of(path);
    if let Some(dir) = pb.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&pb)?;
    f.write_all(data)
}

/// 行切分（按 \n，去掉行尾 \r，末尾换行不产生空行）。
fn scan_lines(data: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(data);
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

/// 按行归一化文本（统一换行、去掉末尾空行）。
fn normalize_text(data: &[u8]) -> String {
    let s = String::from_utf8_lossy(data).into_owned();
    if s.is_empty() {
        return String::new();
    }
    let s2 = s.strip_suffix('\n').unwrap_or(&s);
    let lines: Vec<String> = s2
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    lines.join("\n")
}

/// 读取并归一化；文件不存在返回 None，其它读取错误向上抛出。
fn read_from_file_checked(path: &str) -> std::io::Result<Option<String>> {
    match crate::security::limits::read_file(&path_of(path)) {
        Ok(data) => Ok(Some(normalize_text(&data))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 按行读取后以 \n 重新拼接；读取失败按空内容处理（读取类函数的旧契约）。
fn read_from_file(path: &str) -> Option<String> {
    read_from_file_checked(path).ok().flatten()
}

/// 返回最后一个点（含点）起的后缀；无点返回空。
fn file_ext(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match base.rfind('.') {
        Some(i) => base[i..].to_string(),
        None => String::new(),
    }
}

fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn escape_kv(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

fn unescape_kv(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'n' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                b'r' => {
                    out.push('\r');
                    i += 2;
                    continue;
                }
                b'\\' => {
                    out.push('\\');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 跳过首行（更新时间行）后按 key=value 查值。
fn read_key_value(path: &str, key: &str) -> Option<String> {
    let data = read_from_file(path)?;
    for line in data.split('\n').skip(1) {
        if let Some((k, v)) = line.split_once('=') {
            if k == key {
                return Some(unescape_kv(v));
            }
        }
    }
    None
}

/// 返回 [{"key":..,"data":..}] 的 JSON。
fn read_key_list(path: &str) -> Option<String> {
    let data = read_from_file(path)?;
    let mut arr: Vec<Json> = Vec::new();
    for line in data.split('\n').skip(1) {
        if let Some((k, v)) = line.split_once('=') {
            let mut m = serde_json::Map::new();
            m.insert("key".to_string(), Json::String(k.to_string()));
            m.insert("data".to_string(), Json::String(unescape_kv(v)));
            arr.push(Json::Object(m));
        }
    }
    serde_json::to_string(&Json::Array(arr)).ok()
}

/// 首行为更新时间，其余为 key=value。
fn write_key_value(path: &str, key: &str, value: &str) -> std::io::Result<()> {
    let data = read_from_file_checked(path)?.unwrap_or_default();
    let mut lines: Vec<String> = data.split('\n').map(|s| s.to_string()).collect();
    let mut found = false;
    for line in lines.iter_mut() {
        if let Some((k, _)) = line.split_once('=') {
            if k == key {
                *line = format!("{}={}", key, escape_kv(value));
                found = true;
                break;
            }
        }
    }
    if !found {
        lines.push(format!("{}={}", key, escape_kv(value)));
    }
    lines[0] = format!("更新时间: {}", now_string());
    write_to_file(path, &lines.join("\n"))
}

fn split_json_path(key: &str) -> Vec<String> {
    key.split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_string())
        .collect()
}

/// 按键路径写入字符串值。
fn json_set_str(data: &mut Json, keys: &[String], val: &str) {
    if keys.is_empty() {
        return;
    }
    match data {
        Json::Object(m) => {
            let key = keys[0].clone();
            if keys.len() == 1 {
                m.insert(key, Json::String(val.to_string()));
            } else {
                let needs_container = matches!(m.get(&key), None | Some(Json::Null));
                if needs_container {
                    let next_is_idx = keys[1].parse::<i64>().is_ok();
                    m.insert(
                        key.clone(),
                        if next_is_idx {
                            Json::Array(Vec::new())
                        } else {
                            Json::Object(serde_json::Map::new())
                        },
                    );
                }
                if let Some(child) = m.get_mut(&key) {
                    if matches!(child, Json::Null) {
                        *child = Json::Object(serde_json::Map::new());
                    }
                    json_set_str(child, &keys[1..], val);
                }
            }
        }
        Json::Array(a) => {
            if let Ok(idx) = keys[0].parse::<usize>() {
                while a.len() <= idx {
                    a.push(Json::Null);
                }
                if keys.len() == 1 {
                    a[idx] = Json::String(val.to_string());
                } else {
                    if matches!(a[idx], Json::Null) {
                        let next_is_idx = keys[1].parse::<i64>().is_ok();
                        a[idx] = if next_is_idx {
                            Json::Array(Vec::new())
                        } else {
                            Json::Object(serde_json::Map::new())
                        };
                    }
                    json_set_str(&mut a[idx], &keys[1..], val);
                }
            }
        }
        _ => {}
    }
}

fn json_scalar_to_string(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        Json::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                n.as_f64().map(crate::base::util::fmt_float).unwrap_or_default()
            }
        }
        Json::Null => "null".to_string(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

fn write_json_key_file(path: &str, key: &str, value: &str) -> std::io::Result<()> {
    let mut obj = match read_text(path) {
        Ok(t) if !t.trim().is_empty() => {
            serde_json::from_str(&t).unwrap_or_else(|_| Json::Object(serde_json::Map::new()))
        }
        _ => Json::Object(serde_json::Map::new()),
    };
    json_set_str(&mut obj, &split_json_path(key), value);
    let s = serde_json::to_string(&obj)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_to_file(path, &s)
}

/// 读取 JSON 键路径；文件 / 键不存在或不是合法 JSON 时返回 None。
fn read_json_key_opt(path: &str, key: &str) -> Option<String> {
    let data = read_text(path).ok()?;
    let mut cur: Json = serde_json::from_str(&data).ok()?;
    for k in split_json_path(key) {
        cur = match &cur {
            Json::Object(m) => m.get(&k)?.clone(),
            Json::Array(a) => {
                let i = k.parse::<usize>().ok()?;
                if i >= a.len() {
                    return None;
                }
                a[i].clone()
            }
            _ => return None,
        };
    }
    Some(json_scalar_to_string(&cur))
}

fn read_json_key_file(path: &str, key: &str, default: &str) -> String {
    read_json_key_opt(path, key).unwrap_or_else(|| default.to_string())
}

fn copy_file_interruptible(src: &Path, dst: &Path) -> std::io::Result<()> {
    // 文件复制走 1 MiB 分块，取消后在块边界停止；
    // fs::copy 是一次不可中断的内核调用，无法在超大文件上响应 RunCancel。
    // 先写同目录临时文件再 rename：取消不会破坏已存在的目标文件。
    let parent = match dst.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = dst.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "复制：目标路径没有文件名")
    })?;
    let mut rng = rand::rngs::OsRng;
    let tmp = parent.join(format!(
        ".{}.nebula-copy-{}-{:016x}",
        name.to_string_lossy(),
        std::process::id(),
        rand::RngCore::next_u64(&mut rng)
    ));
    let mut input = fs::File::open(src)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut output = opts.open(&tmp)?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut result = Ok(());
    loop {
        if crate::base::cancel::is_cancelled() {
            result = Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "执行已取消",
            ));
            break;
        }
        match std::io::Read::read(&mut input, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(e) = std::io::Write::write_all(&mut output, &buf[..n]) {
                    result = Err(e);
                    break;
                }
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    if result.is_ok() {
        if let Err(e) = std::io::Write::flush(&mut output) {
            result = Err(e);
        }
    }
    if result.is_ok() {
        // 保留源文件权限，与 fs::copy 的行为保持一致。
        if let Ok(meta) = fs::metadata(src) {
            let _ = output.set_permissions(meta.permissions());
        }
    }
    drop(output);
    if result.is_ok() {
        if let Err(e) = fs::rename(&tmp, dst) {
            result = Err(e);
        }
    }
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    if crate::base::cancel::is_cancelled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "执行已取消",
        ));
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        if crate::base::cancel::is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "执行已取消",
            ));
        }
        let entry = entry?;
        let p = entry.path();
        let d = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir(&p, &d)?;
        } else {
            copy_file_interruptible(&p, &d)?;
        }
    }
    Ok(())
}

fn copy_path(src: &str, dst: &str) -> std::io::Result<()> {
    let sp = path_of(src);
    let dp = path_of(dst);
    match fs::metadata(&sp) {
        Ok(m) if m.is_dir() => copy_dir(&sp, &dp),
        Ok(_) => copy_file_interruptible(&sp, &dp),
        Err(e) => Err(e),
    }
}

#[derive(Default)]
#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
struct DlState {
    progress: f64,
    speed: f64,
    downloaded: i64,
    total: i64,
    status: String,
    error: String,
}

#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
fn do_download(url: &str, save: &str) -> DlState {
    const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
    let agent = match crate::builtins::net::download_agent(url, 120) {
        Ok(a) => a,
        Err(e) => {
            return DlState {
                status: "失败".to_string(),
                error: e.message,
                ..Default::default()
            }
        }
    };
    match agent.get(url).call() {
        Ok(resp) => {
            let mut buf: Vec<u8> = Vec::new();
            if let Err(e) = resp
                .into_reader()
                .take(MAX_DOWNLOAD_BYTES + 1)
                .read_to_end(&mut buf)
            {
                return DlState {
                    status: "失败".to_string(),
                    error: e.to_string(),
                    ..Default::default()
                };
            }
            if buf.len() as u64 > MAX_DOWNLOAD_BYTES {
                return DlState {
                    status: "失败".to_string(),
                    error: "下载内容超过大小上限".to_string(),
                    ..Default::default()
                };
            }
            let pb = path_of(save);
            if let Some(dir) = pb.parent() {
                if !dir.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(dir);
                }
            }
            match fs::write(&pb, &buf) {
                Ok(_) => {
                    let n = buf.len() as i64;
                    DlState {
                        progress: 100.0,
                        speed: 0.0,
                        downloaded: n,
                        total: n,
                        status: "完成".to_string(),
                        error: String::new(),
                    }
                }
                Err(e) => DlState {
                    status: "失败".to_string(),
                    error: e.to_string(),
                    ..Default::default()
                },
            }
        }
        Err(e) => DlState {
            status: "失败".to_string(),
            error: e.to_string(),
            ..Default::default()
        },
    }
}

#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
fn dl_class(state: Arc<Mutex<DlState>>) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let s = state.clone();
        fn_map.insert(
            "进度".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::number(s.lock().unwrap().progress))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "速度".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::number(s.lock().unwrap().speed))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "已下载".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::number((s.lock().unwrap().downloaded) as f64))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "总大小".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::number((s.lock().unwrap().total) as f64))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::Str(s.lock().unwrap().status.clone()))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "错误".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                Ok(Value::Str(s.lock().unwrap().error.clone()))
            }) as NasFunc,
        );
    }
    Value::Class(Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    }))
}

#[cfg(windows)]
fn file_attr_get(path: &str) -> String {
    use std::os::windows::fs::MetadataExt;
    let md = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return "{}".to_string(),
    };
    let a = md.file_attributes();
    let items: [(&str, u32); 10] = [
        ("只读", 0x1),
        ("隐藏", 0x2),
        ("系统", 0x4),
        ("目录", 0x10),
        ("存档", 0x20),
        ("临时", 0x100),
        ("压缩", 0x800),
        ("离线", 0x1000),
        ("非内容索引", 0x2000),
        ("加密", 0x4000),
    ];
    let mut m = serde_json::Map::new();
    for (k, bit) in items {
        m.insert(k.to_string(), Json::Bool(a & bit != 0));
    }
    Json::Object(m).to_string()
}

#[cfg(windows)]
fn run_attrib(path: &str, flags: &[&str]) -> bool {
    let mut c = std::process::Command::new("attrib");
    c.args(flags).arg(path);
    matches!(c.output(), Ok(o) if o.status.success())
}

#[cfg(windows)]
fn file_attr_set(path: &str, spec: &str) -> bool {
    let spec = spec.replace(['，', '、'], ",");
    let spec = spec.trim();
    if spec == "正常" {
        return run_attrib(path, &["-R", "-H", "-S", "-A"]);
    }
    let mut flags: Vec<&str> = Vec::new();
    for name in spec.split(',') {
        match name.trim() {
            "" => {}
            "只读" => flags.push("+R"),
            "隐藏" => flags.push("+H"),
            "系统" => flags.push("+S"),
            "存档" => flags.push("+A"),
            _ => return false,
        }
    }
    if flags.is_empty() {
        return false;
    }
    run_attrib(path, &flags)
}

#[cfg(not(windows))]
fn file_attr_get(_path: &str) -> String {
    "{}".to_string()
}

#[cfg(not(windows))]
fn file_attr_set(_path: &str, _spec: &str) -> bool {
    false
}

#[cfg(not(target_arch = "wasm32"))]
static LOCK_NEXT: AtomicU64 = AtomicU64::new(1);

#[cfg(not(target_arch = "wasm32"))]
fn lock_table() -> &'static Mutex<HashMap<u64, crate::base::fs::filelock::FileLock>> {
    static TABLE: std::sync::OnceLock<Mutex<HashMap<u64, crate::base::fs::filelock::FileLock>>> =
        std::sync::OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 释放全部文件锁（停机钩子调用），返回释放数量。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn close_all_locks() -> usize {
    let drained: Vec<crate::base::fs::filelock::FileLock> = {
        let mut table = lock_table().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *table).into_values().collect()
    };
    drained.len()
}

#[cfg(not(target_arch = "wasm32"))]
/// 临时文件扩展名：接受 `n` / `.n` / `wn`，省略时默认 `.n`。
fn temp_file_ext(raw: &str) -> std::result::Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(".n".to_string());
    }
    let ext = if raw.starts_with('.') {
        raw.to_string()
    } else {
        format!(".{raw}")
    };
    let rest = &ext[1..];
    if rest.is_empty()
        || ext.chars().count() > 16
        || rest.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '.'
                )
        })
    {
        return Err("临时写文件：扩展名不合法".to_string());
    }
    Ok(ext)
}

/// 模块初始化辅助（内置函数条目见 `builtins::register`）。
pub(crate) fn setup() {
    #[cfg(not(target_arch = "wasm32"))]
    file_object::register();
}

/// 内置函数「读」实现。
pub(crate) fn read_file_key(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    if path.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    if file_ext(&path).eq_ignore_ascii_case(".json") {
        if d.inputs.len_ok(&["1"]) {
            return Ok(Value::Str(read_text(&path).unwrap_or_default()));
        }
        let key = d.inputs.string(2);
        let default = d.inputs.string(3);
        return Ok(Value::Str(read_json_key_file(&path, &key, &default)));
    }
    if d.inputs.len_ok(&["1"]) {
        return Ok(Value::Str(
            read_key_list(&path).unwrap_or_else(|| "[]".to_string()),
        ));
    }
    let key = d.inputs.string(2);
    match read_key_value(&path, &key) {
        Some(v) => Ok(Value::Str(v)),
        None => Ok(Value::Str(d.inputs.string(3))),
    }
}

/// 内置函数「写」实现。
pub(crate) fn write_file_key(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    if path.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    if file_ext(&path).eq_ignore_ascii_case(".json") {
        write_json_key_file(&path, &d.inputs.string(2), &d.inputs.string(3))
            .map_err(|e| err(format!("写文件失败：{}", e)))?;
        return Ok(Value::Str(String::new()));
    }
    write_key_value(&path, &d.inputs.string(2), &d.inputs.string(3))
        .map_err(|e| err(format!("写文件失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「读写」实现。
pub(crate) fn read_write_key(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    let default = d.inputs.string(3);
    if path.is_empty() {
        return Ok(Value::Str(default));
    }
    let key = d.inputs.string(2);
    if file_ext(&path).eq_ignore_ascii_case(".json") {
        if let Some(v) = read_json_key_opt(&path, &key) {
            return Ok(Value::Str(v));
        }
        write_json_key_file(&path, &key, &default)
            .map_err(|e| err(format!("写文件失败：{}", e)))?;
        return Ok(Value::Str(default));
    }
    if let Some(v) = read_key_value(&path, &key) {
        return Ok(Value::Str(v));
    }
    write_key_value(&path, &key, &default).map_err(|e| err(format!("写文件失败：{}", e)))?;
    Ok(Value::Str(default))
}

/// 内置函数「写文件」实现。
pub(crate) fn write_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    match d.inputs.get(2) {
        Some(Value::Bytes(b)) => write_bytes_to_file(&path, b),
        _ => write_to_file(&path, &d.inputs.string(2)),
    }
    .map_err(|e| err(format!("写文件失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「追加写文件」实现。
pub(crate) fn append_text_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    if path.trim().is_empty() {
        return Err(err("追加写文件：路径不能为空"));
    }
    append_bytes_to_file(&path, d.inputs.string(2).as_bytes())
        .map_err(|e| err(format!("追加写文件失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「读文件」实现。
pub(crate) fn read_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match read_bytes(&input_path(d, &d.inputs.string(1))) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => Ok(Value::Str(s)),
            Err(e) => Ok(Value::Bytes(std::sync::Arc::new(e.into_bytes()))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Err(err(format!("读文件失败：{}", e)))
        }
        Err(_) => Ok(Value::Str(d.inputs.string(2))),
    }
}

/// 内置函数「读字节」实现。
pub(crate) fn read_file_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match read_bytes(&input_path(d, &d.inputs.string(1))) {
        Ok(b) => Ok(Value::Bytes(std::sync::Arc::new(b))),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Err(err(format!("读字节失败：{}", e)))
        }
        Err(_) => Ok(Value::Bytes(std::sync::Arc::new(Vec::new()))),
    }
}

/// 内置函数「读文件范围」实现。
pub(crate) fn read_file_range(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    let start = d.inputs.int_checked(2, 0, i64::MAX).map_err(err)? as u64;
    let len = d.inputs.int_checked(3, 0, i64::MAX).map_err(err)? as usize;
    crate::security::limits::check(len, "读取文件").map_err(err)?;
    let buf = read_range_bytes(&path, start, len)
        .map_err(|e| err(format!("读文件范围失败：{}", e)))?;
    Ok(Value::Bytes(std::sync::Arc::new(buf)))
}

/// 内置函数「读文件_随机一行」实现。
pub(crate) fn file_random_line(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    let lines = match read_bytes(&path) {
        Ok(b) => scan_lines(&b),
        Err(_) => return Ok(Value::Str(d.inputs.string(2))),
    };
    if lines.is_empty() {
        return Ok(Value::Str(d.inputs.string(2)));
    }
    let idx = crate::base::util::rand_num(0, lines.len() as i64 - 1) as usize;
    Ok(Value::Str(lines[idx].clone()))
}

/// 内置函数「读文件_行数」实现。
pub(crate) fn file_line_count(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match read_bytes(&input_path(d, &d.inputs.string(1))) {
        Ok(b) => Ok(Value::number(scan_lines(&b).len() as f64)),
        Err(_) => Ok(Value::Str(d.inputs.string(2))),
    }
}

/// 内置函数「读文件行」实现。
pub(crate) fn read_file_lines(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let one = d.inputs.int_checked(2, 1, i64::MAX).map_err(err)? as usize;
    let two = d.inputs.int_checked(3, 1, i64::MAX).map_err(err)? as usize;
    let lines = match read_bytes(&input_path(d, &d.inputs.string(1))) {
        Ok(b) => scan_lines(&b),
        Err(_) => return Ok(Value::Str(d.inputs.string(4))),
    };
    let picked: Vec<String> = lines
        .into_iter()
        .enumerate()
        .filter(|(i, _)| *i >= one)
        .map(|(_, l)| l)
        .take(two)
        .collect();
    match serde_json::to_string(&picked) {
        Ok(s) => Ok(Value::Str(s)),
        Err(_) => Ok(Value::Str(d.inputs.string(4))),
    }
}

/// 内置函数「读文件MD5」实现。
pub(crate) fn file_md5(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let data =
        read_bytes(&input_path(d, &d.inputs.string(1))).map_err(|e| err(e.to_string()))?;
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(&data);
    Ok(Value::Str(format!("{:x}", h.finalize())))
}

/// 内置函数「读文件SHA256」实现。
pub(crate) fn file_sha256(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let data =
        read_bytes(&input_path(d, &d.inputs.string(1))).map_err(|e| err(e.to_string()))?;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(&data);
    Ok(Value::Str(
        digest.iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// 内置函数「读文件SHA512」实现。
pub(crate) fn file_sha512(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let data =
        read_bytes(&input_path(d, &d.inputs.string(1))).map_err(|e| err(e.to_string()))?;
    use sha2::{Digest, Sha512};
    let digest = Sha512::digest(&data);
    Ok(Value::Str(
        digest.iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// 内置函数「文件后缀」实现。
pub(crate) fn file_suffix(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(file_ext(&d.inputs.string(1))))
}

/// 内置函数「存在文件」实现。
pub(crate) fn file_exists(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(
        fs::metadata(arg_path(d, 1))
            .map(|m| m.is_file())
            .unwrap_or(false),
    ))
}

/// 内置函数「存在文件夹」实现。
pub(crate) fn dir_exists(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(
        fs::metadata(arg_path(d, 1))
            .map(|m| m.is_dir())
            .unwrap_or(false),
    ))
}

/// 内置函数「存在文件或文件夹」实现。
pub(crate) fn path_exists(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(fs::metadata(arg_path(d, 1)).is_ok()))
}

/// 内置函数「设置工作目录」实现。
pub(crate) fn set_work_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let dir = crate::base::util::expand_env_path(&d.inputs.string(1));
    if dir.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    // 工作目录是进程级状态，切进去会同时改掉所有租户的根，租户内直接拒绝。
    if crate::security::tenant::current().is_some() {
        return Err(err("租户作用域内不能设置工作目录"));
    }
    fs::create_dir_all(&dir).map_err(|e| err(e.to_string()))?;
    std::env::set_current_dir(&dir).map_err(|e| err(e.to_string()))?;
    if let Ok(abs) = std::env::current_dir() {
        crate::base::paths::set_app_dir_force(&abs.to_string_lossy());
        // 工作目录变了，lib/ 自动引入也要跟着换根；否则新目录的词库看不到 lib/。
        let lib_dir = crate::base::paths::app_dir_path().join(crate::base::paths::LIB_DIR_NAME);
        let _ = crate::runtime::dict::imports::refresh_auto_import_dir(crate::base::paths::LIB_DIR_NAME, &lib_dir);
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「创建文件夹」实现。
pub(crate) fn create_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    fs::create_dir_all(&p).map_err(|e| err(format!("创建文件夹失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「删除文件」实现。
pub(crate) fn delete_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let _ = fs::remove_file(arg_path(d, 1));
    Ok(Value::Str(String::new()))
}

/// 内置函数「删除文件夹」实现。
pub(crate) fn delete_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let _ = fs::remove_dir_all(arg_path(d, 1));
    Ok(Value::Str(String::new()))
}

/// 内置函数「文件夹列表」实现。
pub(crate) fn list_dirs(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    match fs::read_dir(&p) {
        Ok(rd) => {
            let mut list: Vec<String> = Vec::new();
            for e in rd.flatten() {
                if e.path().is_dir() {
                    list.push(e.file_name().to_string_lossy().into_owned());
                }
            }
            Ok(Value::Str(
                serde_json::to_string(&list).unwrap_or_else(|_| "{}".to_string()),
            ))
        }
        Err(_) => Ok(Value::Str("{}".to_string())),
    }
}

/// 内置函数「目录条目」实现。
pub(crate) fn dir_entries(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    let rd = fs::read_dir(&p).map_err(|e| err(format!("读取目录失败：{}", e)))?;
    let mut out: Vec<Json> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // 注意：`DirEntry::metadata()` 对符号链接 / 目录联接（junction）返回**链接本身**的信息，
        // `is_dir()` 为 false、`len()` 为 0，IDE 文件树会把 junction 显示成普通文件而无法展开。
        // 改用 `fs::metadata`（跟随链接）判断，让 junction 按真实目标呈现。
        let Ok(md) = fs::metadata(e.path()) else {
            continue;
        };
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut item = serde_json::Map::new();
        item.insert("name".to_string(), Json::String(name.clone()));
        item.insert("dir".to_string(), Json::Bool(md.is_dir()));
        item.insert("size".to_string(), Json::from(md.len() as i64));
        item.insert("mtime".to_string(), Json::from(mtime));
        out.push(Json::Object(item));
    }
    out.sort_by(|a, b| {
        let (ad, bd) = (
            a["dir"].as_bool().unwrap_or(false),
            b["dir"].as_bool().unwrap_or(false),
        );
        if ad != bd {
            return bd.cmp(&ad);
        }
        let an = a["name"].as_str().unwrap_or("").to_lowercase();
        let bn = b["name"].as_str().unwrap_or("").to_lowercase();
        an.cmp(&bn)
    });
    Ok(Value::Str(
        serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// 内置函数「B64写文件」实现。
pub(crate) fn b64_write_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    if path.trim().is_empty() {
        return Err(err("B64写文件：路径不能为空"));
    }
    let text = d.inputs.string(2);
    let bytes = crate::base::util::base64_decode(&text)
        .ok_or_else(|| err("B64写文件：内容不是合法的 base64"))?;
    let appended = d.inputs.bool(3);
    let res = if appended {
        append_bytes_to_file(&path, &bytes)
    } else {
        write_bytes_to_file(&path, &bytes)
    };
    res.map_err(|e| err(format!("B64写文件失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

/// 内置函数「追加文件」实现。
pub(crate) fn append_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let dst = arg_path(d, 1);
    let src = arg_path(d, 2);
    let data = fs::read(&src).map_err(|e| err(format!("追加文件：读取源文件失败：{}", e)))?;
    if let Some(dir) = dst.parent() {
        let _ = fs::create_dir_all(dir);
    }
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&dst)
            .map_err(|e| err(format!("追加文件：打开目标失败：{}", e)))?;
        f.write_all(&data)
            .map_err(|e| err(format!("追加文件：写入失败：{}", e)))?;
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「文件名」实现。
pub(crate) fn file_name(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d.inputs.string(1);
    let base = raw
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string();
    Ok(Value::Str(base))
}

/// 内置函数「搜索文件」实现。
pub(crate) fn search_files(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let root = arg_path(d, 1);
    let kw = d.inputs.string(2).trim().to_string();
    let deep = d.inputs.bool(3);
    let use_regex = d.inputs.bool(4);
    let compiled = if use_regex && !kw.is_empty() {
        match regex::RegexBuilder::new(&kw).case_insensitive(true).build() {
            Ok(re) => Some(re),
            Err(e) => return Err(err(format!("正则表达式无效：{}", e))),
        }
    } else {
        None
    };
    let kw_lower = kw.to_lowercase();
    let matched = |name: &str| -> bool {
        if kw.is_empty() {
            return true;
        }
        match &compiled {
            Some(re) => re.is_match(name),
            None => name.to_lowercase().contains(&kw_lower),
        }
    };
    let mut out: Vec<Json> = Vec::new();
    collect_search(&root, "", deep, &matched, &mut out);
    out.sort_by(|a, b| {
        let (ad, bd) = (
            a["dir"].as_bool().unwrap_or(false),
            b["dir"].as_bool().unwrap_or(false),
        );
        if ad != bd {
            return bd.cmp(&ad);
        }
        a["path"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["path"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(Value::Str(
        serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// 内置函数「文件列表」实现。
pub(crate) fn list_files(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    match fs::read_dir(&p) {
        Ok(rd) => {
            let mut list: Vec<String> = Vec::new();
            for e in rd.flatten() {
                if !e.path().is_dir() {
                    list.push(e.file_name().to_string_lossy().into_owned());
                }
            }
            Ok(Value::Str(
                serde_json::to_string(&list).unwrap_or_else(|_| "{}".to_string()),
            ))
        }
        Err(_) => Ok(Value::Str("{}".to_string())),
    }
}

/// 内置函数「随机文件名」实现。
pub(crate) fn random_file_name(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    let mut list: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&p) {
        for e in rd.flatten() {
            if !e.path().is_dir() {
                list.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    if list.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let idx = crate::base::util::rand_num(0, list.len() as i64 - 1) as usize;
    Ok(Value::Str(list[idx].clone()))
}

/// 内置函数「随机文件夹名」实现。
pub(crate) fn random_dir_name(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = arg_path(d, 1);
    let mut list: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&p) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                list.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    if list.is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let idx = crate::base::util::rand_num(0, list.len() as i64 - 1) as usize;
    Ok(Value::Str(list[idx].clone()))
}

/// 内置函数「文件夹大小」实现。
pub(crate) fn folder_size(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p = PathBuf::from(input_path(d, &d.inputs.string(1)));
    let size = dir_size(&p).unwrap_or(0);
    Ok(Value::number(size as f64))
}

/// 内置函数「文件大小」实现。
pub(crate) fn file_size(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // 与 读文件 / 写文件 / 存在文件 一致：相对路径按数据目录解析，
    // 否则面板在「数据目录 ≠ 进程 cwd」时会拿到 0。
    let size = match fs::metadata(arg_path(d, 1)) {
        Ok(m) if !m.is_dir() => m.len() as f64,
        _ => 0.0,
    };
    Ok(Value::number(size))
}

/// 内置函数「重命名」实现。
pub(crate) fn rename_path(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    // 相对路径按数据目录解析，与 读文件 / 写文件 / 目录条目 保持一致。
    let src = arg_path(d, 1);
    let new_name = d.inputs.string(2);
    // 只写名字 → 在同目录内改名；带分隔符 → 当成相对（或绝对）路径，可用于跨目录移动。
    let dst = if new_name.contains('/') || new_name.contains('\\') {
        path_of(&input_path(d, &new_name))
    } else {
        match src.parent() {
            Some(p) => p.join(&new_name),
            None => PathBuf::from(&new_name),
        }
    };
    Ok(Value::Bool(fs::rename(&src, &dst).is_ok()))
}

/// 内置函数「复制粘贴」实现。
pub(crate) fn copy_file_or_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let src = arg_path(d, 1).to_string_lossy().into_owned();
    let dst = arg_path(d, 2).to_string_lossy().into_owned();
    if src == dst {
        return Ok(Value::Bool(false));
    }
    match copy_path(&src, &dst) {
        Ok(()) => Ok(Value::Bool(true)),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Err(err("复制已取消")),
        Err(_) => Ok(Value::Bool(false)),
    }
}

#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
/// 内置函数「下载文件」实现。
pub(crate) fn download_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if !d.inputs.len_ok(&["2", "3", "4"]) {
        return Err(err("参数数量错误"));
    }
    let url = d.inputs.string(1);
    let save = input_path(d, &d.inputs.string(2));
    let st = do_download(&url, &save);
    Ok(dl_class(Arc::new(Mutex::new(st))))
}

/// 内置函数「文件属性」实现。
pub(crate) fn file_attr(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(file_attr_get(&input_path(
        d,
        &d.inputs.string(1),
    ))))
}

/// 内置函数「设置文件属性」实现。
pub(crate) fn set_file_attr(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Bool(file_attr_set(
        &input_path(d, &d.inputs.string(1)),
        &d.inputs.string(2),
    )))
}

/// 内置函数「追加字节」实现。
pub(crate) fn append_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    let data: Vec<u8> = match d.inputs.get(2) {
        Some(Value::Bytes(b)) => b.to_vec(),
        Some(v) => crate::runtime::core::value::convert::any_to_string(v).into_bytes(),
        None => Vec::new(),
    };
    append_bytes_to_file(&path, &data).map_err(|e| err(format!("追加字节失败：{}", e)))?;
    Ok(Value::Str(String::new()))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「创建临时目录」实现。
pub(crate) fn create_temp_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let prefix = d.inputs.string(1);
    match crate::base::fs::tempdir::create(&prefix) {
        Ok(p) => Ok(Value::Str(p.to_string_lossy().into_owned())),
        Err(e) => Err(err(format!("创建临时目录失败：{}", e))),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「临时写文件」实现。
pub(crate) fn write_temp_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let content = d.inputs.string(1);
    let ext =
        temp_file_ext(&d.inputs.string(2)).map_err(|e| err(format!("临时写文件：{e}")))?;
    let dir = crate::base::fs::tempdir::create("文件")
        .map_err(|e| err(format!("临时写文件：创建临时目录失败：{e}")))?;
    let path = dir.join(format!("临时{ext}"));
    std::fs::write(&path, content.as_bytes())
        .map_err(|e| err(format!("临时写文件失败：{e}")))?;
    Ok(Value::Str(path.to_string_lossy().into_owned()))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「清理临时目录」实现。
pub(crate) fn cleanup_temp_dir(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    match crate::base::fs::tempdir::remove(Path::new(&path)) {
        Ok(true) => Ok(Value::Bool(true)),
        Ok(false) => Err(err(
            "清理临时目录：路径不是由创建临时目录创建的目录".to_string()
        )),
        Err(e) => Err(err(format!("清理临时目录失败：{}", e))),
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「加文件锁」实现。
pub(crate) fn lock_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = input_path(d, &d.inputs.string(1));
    if path.is_empty() {
        return Err(err("加文件锁：路径不能为空".to_string()));
    }
    let mode = match crate::base::fs::filelock::LockMode::parse(&d.inputs.string(2)) {
        Some(m) => m,
        None => {
            return Err(err(
                "加文件锁：模式需要 独占/共享（也可写 exclusive/shared）".to_string(),
            ))
        }
    };
    let timeout_ms = if d.inputs.get(3).is_some() {
        d.inputs.int_checked(3, 0, 3_600_000).map_err(err)?
    } else {
        0
    };
    let lock = crate::base::fs::filelock::FileLock::acquire(
        Path::new(&path),
        mode,
        Duration::from_millis(timeout_ms as u64),
    )
    .map_err(|e| err(e.to_string()))?;
    let id = LOCK_NEXT.fetch_add(1, Ordering::Relaxed);
    lock_table()
        .lock()
        .map_err(|_| err("加文件锁：锁表已损坏".to_string()))?
        .insert(id, lock);
    Ok(Value::Str(id.to_string()))
}

#[cfg(not(target_arch = "wasm32"))]
/// 内置函数「释放文件锁」实现。
pub(crate) fn unlock_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d.inputs.string(1);
    let id = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| err(format!("释放文件锁：锁编号 {} 无效", raw)))?;
    let lock = lock_table()
        .lock()
        .map_err(|_| err("释放文件锁：锁表已损坏".to_string()))?
        .remove(&id)
        .ok_or_else(|| err(format!("释放文件锁：锁 {} 不存在或已释放", id)))?;
    let mut lock = lock;
    lock.release()
        .map_err(|e| err(format!("释放文件锁失败：{}", e)))?;
    Ok(Value::Bool(true))
}

/// 文件对象：`$打开文件 路径 模式$` 持有一个打开的句柄，后续读写都走同一个游标。
/// 句柄挂在实例的原生载荷上，对象被丢弃时文件随 Arc 一起关闭。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod file_object {
    use super::*;
    use crate::base::error::Result;
    use std::io::{Seek, SeekFrom, Write};

    struct FileHandle {
        file: Option<fs::File>,
        path: PathBuf,
        mode: String,
        readable: bool,
        writable: bool,
    }

    static FILE_NEXT: AtomicU64 = AtomicU64::new(1);

    /// 把方法表注册成原生类 `文件`（供 `$new 文件$` 与沙箱守卫使用）。
    pub(super) fn register() {
        crate::runtime::dict::imports::register_injected_class("文件", (*methods()).clone());
    
}

    /// 模式别名归一到 r / w / a / rw / x。
    fn normalize_mode(raw: &str) -> Option<&'static str> {
        match raw.trim() {
            "" | "读" | "只读" | "r" => Some("r"),
            "写" | "覆盖" | "w" => Some("w"),
            "追加" | "a" => Some("a"),
            "读写" | "r+" | "rw" => Some("rw"),
            "新建" | "x" => Some("x"),
            _ => None,
        }
    }

    fn mode_label(code: &str) -> &'static str {
        match code {
            "r" => "读",
            "w" => "写",
            "a" => "追加",
            "rw" => "读写",
            "x" => "新建",
            _ => "",
        }
    }

    fn open_handle(raw_path: &str, raw_mode: &str) -> Result<FileHandle> {
        let mode = normalize_mode(raw_mode)
            .ok_or_else(|| err("文件：模式只能是 读/写/追加/读写/新建"))?;
        let path = path_of(raw_path);
        let mut opts = fs::OpenOptions::new();
        let (readable, writable) = match mode {
            "r" => {
                opts.read(true);
                (true, false)
            }
            "w" => {
                opts.write(true).create(true).truncate(true);
                (false, true)
            }
            "a" => {
                opts.append(true).create(true);
                (false, true)
            }
            "rw" => {
                opts.read(true).write(true);
                (true, true)
            }
            "x" => {
                opts.write(true).create_new(true);
                (false, true)
            }
            _ => unreachable!(),
        };
        let file = opts
            .open(&path)
            .map_err(|e| err(format!("打开文件失败：{}", e)))?;
        Ok(FileHandle {
            file: Some(file),
            path,
            mode: mode_label(mode).to_string(),
            readable,
            writable,
        })
    }

    fn make_object(handle: FileHandle) -> Value {
        let id = FILE_NEXT.fetch_add(1, Ordering::Relaxed);
        let path = handle.path.to_string_lossy().into_owned();
        let mode = handle.mode.clone();
        let handle = Arc::new(Mutex::new(handle));
        let local = Val::arc();
        local.set_class_name(Some("文件".to_string()));
        local.set("编号", Value::Str(id.to_string()));
        local.set("路径", Value::Str(path));
        local.set("模式", Value::Str(mode));
        local.set_native(handle);
        Value::Class(Arc::new(DicClass {
            local_value: local,
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: methods(),
        }))
    }

    pub(crate) fn open_func(d: &mut DicInputs) -> Result<Value> {
        let path = input_path(d, &d.inputs.string(1));
        if path.trim().is_empty() {
            return Err(err("打开文件：路径不能为空"));
        }
        Ok(make_object(open_handle(&path, &d.inputs.string(2))?))
    }

    fn self_instance(d: &DicInputs) -> Result<Arc<DicClass>> {
        d.v.scope
            .self_class()
            .ok_or_else(|| err("文件：缺少实例上下文"))
    }

    fn current_handle(d: &DicInputs) -> Result<Arc<Mutex<FileHandle>>> {
        let inst = self_instance(d)?;
        let native = inst
            .local_value
            .native_arc()
            .ok_or_else(|| err("文件：句柄已关闭"))?;
        native
            .downcast::<Mutex<FileHandle>>()
            .map_err(|_| err("文件：句柄无效"))
    }

    fn with_state<R>(d: &DicInputs, f: impl FnOnce(&mut FileHandle) -> Result<R>) -> Result<R> {
        let handle = current_handle(d)?;
        let mut state = handle.lock().map_err(|_| err("文件：句柄状态损坏"))?;
        f(&mut state)
    }

    fn data_arg(d: &DicInputs, i: usize) -> Vec<u8> {
        match d.inputs.get(i) {
            Some(Value::Bytes(b)) => b.to_vec(),
            Some(v) => crate::runtime::core::value::convert::any_to_string(v).into_bytes(),
            None => Vec::new(),
        }
    }

    /// 合法 UTF-8 返回文本，二进制返回原始字节（与 `$读文件$` 一致）。
    fn bytes_value(b: Vec<u8>) -> Value {
        match String::from_utf8(b) {
            Ok(s) => Value::Str(s),
            Err(e) => Value::Bytes(Arc::new(e.into_bytes())),
        }
    }

    fn read_remaining(f: &mut fs::File) -> Result<Value> {
        let limit = crate::security::limits::max_allocation_bytes();
        let mut buf = Vec::new();
        if limit == usize::MAX {
            f.read_to_end(&mut buf)
                .map_err(|e| err(format!("读取失败：{}", e)))?;
        } else {
            f.take(limit as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|e| err(format!("读取失败：{}", e)))?;
            if buf.len() > limit {
                return Err(err(format!(
                    "单次分配超限：读取文件需要超过 {} 字节，上限 {} 字节（settings.rs 的 MAX_ALLOCATION_BYTES）",
                    limit, limit
                )));
            }
        }
        crate::security::quota::add_alloc(buf.len()).map_err(err)?;
        Ok(bytes_value(buf))
    }

    /// 读一行；到文件尾返回 None，行尾 `\r?\n` 不返回。
    fn read_one_line(f: &mut fs::File) -> std::io::Result<Option<String>> {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = f.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if let Some(pos) = chunk[..n].iter().position(|&b| b == b'\n') {
                buf.extend_from_slice(&chunk[..=pos]);
                let extra = n - pos - 1;
                if extra > 0 {
                    f.seek(SeekFrom::Current(-(extra as i64)))?;
                }
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if buf.is_empty() {
            return Ok(None);
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }

    fn methods() -> Arc<HashMap<String, NasFunc>> {
        static METHODS: std::sync::OnceLock<Arc<HashMap<String, NasFunc>>> =
            std::sync::OnceLock::new();
        METHODS.get_or_init(|| Arc::new(build_methods())).clone()
    }

    fn build_methods() -> HashMap<String, NasFunc> {
        let mut m: HashMap<String, NasFunc> = HashMap::new();

        m.insert(
            "new".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let inst = self_instance(d)?;
                let path = input_path(d, &d.inputs.string(1));
                if path.trim().is_empty() {
                    return Err(err("文件：路径不能为空"));
                }
                let handle = open_handle(&path, &d.inputs.string(2))?;
                let id = FILE_NEXT.fetch_add(1, Ordering::Relaxed);
                let path_s = handle.path.to_string_lossy().into_owned();
                let mode = handle.mode.clone();
                inst.local_value.set_native(Arc::new(Mutex::new(handle)));
                inst.local_value.set("编号", Value::Str(id.to_string()));
                inst.local_value.set("路径", Value::Str(path_s));
                inst.local_value.set("模式", Value::Str(mode));
                Ok(Value::Str(String::new()))
            }) as NasFunc,
        );

        m.insert(
            "读".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let count = if d.inputs.get(1).is_some() {
                    Some(d.inputs.int_checked(1, 0, i64::MAX).map_err(err)?)
                } else {
                    None
                };
                with_state(d, |st| {
                    if !st.readable {
                        return Err(err("文件：当前模式不可读取"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    match count {
                        Some(n) => {
                            if n < 0 {
                                return Err(err("文件：读取字节数不能为负"));
                            }
                            let n = n as usize;
                            crate::security::limits::check(n, "读取文件").map_err(err)?;
                            let mut buf = Vec::new();
                            f.take(n as u64)
                                .read_to_end(&mut buf)
                                .map_err(|e| err(format!("读取失败：{}", e)))?;
                            Ok(bytes_value(buf))
                        }
                        None => read_remaining(f),
                    }
                })
            }) as NasFunc,
        );

        m.insert(
            "读行".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                with_state(d, |st| {
                    if !st.readable {
                        return Err(err("文件：当前模式不可读取"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    match read_one_line(f).map_err(|e| err(format!("读取失败：{}", e)))? {
                        Some(line) => Ok(Value::Str(line)),
                        None => Ok(Value::Str(String::new())),
                    }
                })
            }) as NasFunc,
        );

        m.insert(
            "读行集".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let count = if d.inputs.get(1).is_some() {
                    Some(d.inputs.int_checked(1, 0, i64::MAX).map_err(err)?)
                } else {
                    None
                };
                with_state(d, |st| {
                    if !st.readable {
                        return Err(err("文件：当前模式不可读取"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    let max = count.map(|n| n.max(0) as usize);
                    let mut lines: Vec<String> = Vec::new();
                    loop {
                        if let Some(max) = max {
                            if lines.len() >= max {
                                break;
                            }
                        }
                        match read_one_line(f).map_err(|e| err(format!("读取失败：{}", e)))? {
                            Some(line) => lines.push(line),
                            None => break,
                        }
                    }
                    let total: usize = lines.iter().map(|l| l.len().saturating_add(1)).sum();
                    crate::security::limits::check(total, "读取文件").map_err(err)?;
                    Ok(Value::Str(
                        serde_json::to_string(&lines).unwrap_or_else(|_| "[]".to_string()),
                    ))
                })
            }) as NasFunc,
        );

        m.insert(
            "写".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let data = data_arg(d, 1);
                with_state(d, |st| {
                    if !st.writable {
                        return Err(err("文件：当前模式不可写入"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    f.write_all(&data)
                        .map_err(|e| err(format!("写入失败：{}", e)))?;
                    Ok(Value::number((data.len() as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "写行".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let mut data = data_arg(d, 1);
                data.push(b'\n');
                with_state(d, |st| {
                    if !st.writable {
                        return Err(err("文件：当前模式不可写入"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    f.write_all(&data)
                        .map_err(|e| err(format!("写入失败：{}", e)))?;
                    Ok(Value::number((data.len() as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "追加".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let data = data_arg(d, 1);
                with_state(d, |st| {
                    if !st.writable {
                        return Err(err("文件：当前模式不可写入"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    f.seek(SeekFrom::End(0))
                        .map_err(|e| err(format!("追加失败：{}", e)))?;
                    f.write_all(&data)
                        .map_err(|e| err(format!("追加失败：{}", e)))?;
                    Ok(Value::number((data.len() as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "定位".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let pos = d.inputs.int_checked(1, 0, i64::MAX).map_err(err)?;
                with_state(d, |st| {
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    f.seek(SeekFrom::Start(pos as u64))
                        .map_err(|e| err(format!("定位失败：{}", e)))?;
                    Ok(Value::number((pos) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "位置".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                with_state(d, |st| {
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    let pos = f
                        .stream_position()
                        .map_err(|e| err(format!("读取位置失败：{}", e)))?;
                    Ok(Value::number((pos as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "大小".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                with_state(d, |st| {
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    let len = f
                        .metadata()
                        .map_err(|e| err(format!("读取大小失败：{}", e)))?
                        .len();
                    Ok(Value::number((len as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "截断".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let explicit = d.inputs.get(1).is_some();
                let len = if explicit {
                    d.inputs.int_checked(1, 0, i64::MAX).map_err(err)?
                } else {
                    0
                };
                with_state(d, |st| {
                    if !st.writable {
                        return Err(err("文件：当前模式不可写入"));
                    }
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    let target = if explicit {
                        len as u64
                    } else {
                        f.stream_position()
                            .map_err(|e| err(format!("读取位置失败：{}", e)))?
                    };
                    f.set_len(target)
                        .map_err(|e| err(format!("截断失败：{}", e)))?;
                    Ok(Value::number((target as i64) as f64))
                })
            }) as NasFunc,
        );

        m.insert(
            "刷新".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                with_state(d, |st| {
                    let f = st.file.as_mut().ok_or_else(|| err("文件：句柄已关闭"))?;
                    f.flush()
                        .map_err(|e| err(format!("刷新失败：{}", e)))?;
                    Ok(Value::Str(String::new()))
                })
            }) as NasFunc,
        );

        m.insert(
            "关闭".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let inst = self_instance(d)?;
                if let Some(native) = inst.local_value.native_arc() {
                    if let Ok(handle) = native.downcast::<Mutex<FileHandle>>() {
                        if let Ok(mut st) = handle.lock() {
                            st.file.take();
                        }
                    }
                    inst.local_value.clear_native();
                }
                Ok(Value::Bool(true))
            }) as NasFunc,
        );

        m.insert(
            "已关闭".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let inst = self_instance(d)?;
                let closed = match inst.local_value.native_arc() {
                    None => true,
                    Some(native) => match native.downcast::<Mutex<FileHandle>>() {
                        Ok(handle) => handle.lock().map(|st| st.file.is_none()).unwrap_or(true),
                        Err(_) => true,
                    },
                };
                Ok(Value::Bool(closed))
            }) as NasFunc,
        );

        m.insert(
            "路径".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let inst = self_instance(d)?;
                let path = match inst.local_value.get("路径") {
                    Some(Value::Str(s)) => s,
                    _ => String::new(),
                };
                Ok(Value::Str(path))
            }) as NasFunc,
        );

        m.insert(
            "模式".to_string(),
            Arc::new(|d: &mut DicInputs| -> Result<Value> {
                let inst = self_instance(d)?;
                let mode = match inst.local_value.get("模式") {
                    Some(Value::Str(s)) => s,
                    _ => String::new(),
                };
                Ok(Value::Str(mode))
            }) as NasFunc,
        );

        m
    }
}

/// 递归求目录大小（字节）。
fn dir_size(p: &Path) -> std::io::Result<i64> {
    let mut total = 0i64;
    for entry in fs::read_dir(p)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            total += dir_size(&entry.path()).unwrap_or(0);
        } else {
            total += meta.len() as i64;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod copy_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    #[test]
    fn copy_replaces_target_with_source_content() {
        let dir = std::env::temp_dir().join(format!("nebula-copy-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");
        let data = vec![9u8; 1536 * 1024];
        fs::write(&src, &data).unwrap();
        fs::write(&dst, b"old").unwrap();

        copy_file_interruptible(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), data);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".nebula-copy-"))
            .collect();
        assert!(leftovers.is_empty(), "成功后不应留下临时文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn range_read_keeps_utf8_boundary() {
        let dir = std::env::temp_dir().join(format!("nebula-range-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("边界.txt");
        fs::write(&file, "abc中def").unwrap();

        // "abc中" 的 UTF-8 字节是 3 + 3；从 0 读 4 字节必须退到字符边界，不能切半个「中」
        let first = read_range_bytes(file.to_str().unwrap(), 0, 4).unwrap();
        assert_eq!(first, b"abc");
        let second = read_range_bytes(file.to_str().unwrap(), first.len() as u64, 3).unwrap();
        assert_eq!(String::from_utf8(second).unwrap(), "中");
        let rest = read_range_bytes(file.to_str().unwrap(), 6, 16).unwrap();
        assert_eq!(String::from_utf8(rest).unwrap(), "def");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_copy_leaves_existing_target_untouched() {
        let dir = std::env::temp_dir().join(format!("nebula-copy-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        let dst = dir.join("dst.bin");
        fs::write(&src, vec![7u8; 1024 * 1024]).unwrap();
        fs::write(&dst, b"old").unwrap();

        let _guard = crate::base::cancel::enter(Arc::new(AtomicBool::new(true)));
        let e = copy_file_interruptible(&src, &dst).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".nebula-copy-"))
            .collect();
        crate::api::test_support::assert_no_leftovers(
            leftovers.is_empty(),
            &format!("取消后不应留下临时文件，实际残留：{leftovers:?}"),
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

