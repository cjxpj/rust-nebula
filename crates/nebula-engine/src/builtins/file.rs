//! 文件类内置函数（另含「读文件MD5」/「下载文件」/「文件属性/设置文件属性」）。
//!
//! 说明：Rust 侧直接以传入路径
//! 交给 `std::fs` 处理，相对路径相对当前工作目录解析。

// 「下载文件」相关实现（依赖 HTTP 客户端）仅在非 wasm 目标编译，其专用导入同样门控。
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use serde_json::Value as Json;

use super::{err, reg};
#[cfg(not(target_arch = "wasm32"))]
use crate::inputs::DicInputs;
#[cfg(not(target_arch = "wasm32"))]
use crate::model::{DicClass, NasFunc};
#[cfg(not(target_arch = "wasm32"))]
use crate::value::Val;
use crate::value::Value;

// ===================== 基础工具 =====================

/// 路径：空串视为当前目录。
fn path_of(s: &str) -> PathBuf {
    if s.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(s)
    }
}

/// 读取整文件字节：磁盘优先；缺失时回退插件内嵌的库种子（`pkg/<库名>/<相对路径>`，不落盘）。
fn read_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    fs::read(path).or_else(|e| crate::imports::read_app_bytes(path).ok_or(e))
}

/// 读取整文件为字符串（非法 UTF-8 时以替换字符容错）。
fn read_text(path: &str) -> std::io::Result<String> {
    let b = read_bytes(path)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// 写入整文件，自动创建父目录。
fn write_to_file(path: &str, data: &str) {
    write_bytes_to_file(path, data.as_bytes());
}

/// 写入整文件（原始字节），自动创建父目录。
fn write_bytes_to_file(path: &str, data: &[u8]) {
    let pb = PathBuf::from(path);
    if let Some(dir) = pb.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    let _ = fs::write(&pb, data);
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

/// 按行读取后以 \n 重新拼接（统一换行、去掉末尾空行）。
fn read_from_file(path: &str) -> Option<String> {
    let data = fs::read(path).ok()?;
    let s = String::from_utf8_lossy(&data).into_owned();
    if s.is_empty() {
        return Some(String::new());
    }
    let s2 = s.strip_suffix('\n').unwrap_or(&s);
    let lines: Vec<String> = s2
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    Some(lines.join("\n"))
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

// ===================== 键值文本文件 =====================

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

/// 跳过首行（更新时间行）后按 `key=value` 查值。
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

/// 返回 `[{"key":..,"data":..}]` 的 JSON。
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

/// 首行为更新时间，其余为 `key=value`。
fn write_key_value(path: &str, key: &str, value: &str) {
    let data = read_from_file(path).unwrap_or_default();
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
    write_to_file(path, &lines.join("\n"));
}

// ===================== JSON 键值文件 =====================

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
                n.as_f64().map(crate::util::fmt_float).unwrap_or_default()
            }
        }
        Json::Null => "null".to_string(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

fn write_json_key_file(path: &str, key: &str, value: &str) {
    let mut obj = match read_text(path) {
        Ok(t) if !t.trim().is_empty() => {
            serde_json::from_str(&t).unwrap_or_else(|_| Json::Object(serde_json::Map::new()))
        }
        _ => Json::Object(serde_json::Map::new()),
    };
    json_set_str(&mut obj, &split_json_path(key), value);
    if let Ok(s) = serde_json::to_string(&obj) {
        write_to_file(path, &s);
    }
}

fn read_json_key_file(path: &str, key: &str, default: &str) -> String {
    let data = match read_text(path) {
        Ok(t) => t,
        Err(_) => return default.to_string(),
    };
    let mut cur: Json = match serde_json::from_str(&data) {
        Ok(v) => v,
        Err(_) => return default.to_string(),
    };
    for k in split_json_path(key) {
        cur = match &cur {
            Json::Object(m) => match m.get(&k) {
                Some(v) => v.clone(),
                None => return default.to_string(),
            },
            Json::Array(a) => match k.parse::<usize>() {
                Ok(i) if i < a.len() => a[i].clone(),
                _ => return default.to_string(),
            },
            _ => return default.to_string(),
        };
    }
    json_scalar_to_string(&cur)
}

// ===================== 复制工具 =====================

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let p = entry.path();
        let d = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir(&p, &d)?;
        } else {
            fs::copy(&p, &d)?;
        }
    }
    Ok(())
}

fn copy_path(src: &str, dst: &str) -> bool {
    let sp = Path::new(src);
    let dp = Path::new(dst);
    match fs::metadata(sp) {
        Ok(m) if m.is_dir() => copy_dir(sp, dp).is_ok(),
        Ok(_) => fs::copy(sp, dp).is_ok(),
        Err(_) => false,
    }
}

// ===================== 下载文件（best-effort：同步下载后返回任务对象） =====================

#[derive(Default)]
#[cfg(not(target_arch = "wasm32"))]
struct DlState {
    progress: f64,
    speed: f64,
    downloaded: i64,
    total: i64,
    status: String,
    error: String,
}

#[cfg(not(target_arch = "wasm32"))]
fn do_download(url: &str, save: &str) -> DlState {
    /// 下载体积上限（256 MiB），避免被任意 URL 撑爆内存。
    const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
    // 整体超时（连接 + 读取）：慢速流不会无限占用执行线程。
    match ureq::get(url).timeout(Duration::from_secs(120)).call() {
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
            let pb = PathBuf::from(save);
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

#[cfg(not(target_arch = "wasm32"))]
fn dl_class(state: Arc<Mutex<DlState>>) -> Value {
    let mut fn_map: HashMap<String, NasFunc> = HashMap::new();
    {
        let s = state.clone();
        fn_map.insert(
            "进度".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                Ok(Value::Float(s.lock().unwrap().progress))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "速度".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                Ok(Value::Float(s.lock().unwrap().speed))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "已下载".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                Ok(Value::Int(s.lock().unwrap().downloaded))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "总大小".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                Ok(Value::Int(s.lock().unwrap().total))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "状态".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                Ok(Value::Str(s.lock().unwrap().status.clone()))
            }) as NasFunc,
        );
    }
    {
        let s = state.clone();
        fn_map.insert(
            "错误".to_string(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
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

// ===================== 文件属性 =====================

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
fn run_attrib(path: &str, flags: &[&str]) -> String {
    let mut c = std::process::Command::new("attrib");
    c.args(flags).arg(path);
    match c.output() {
        Ok(o) if o.status.success() => "true".to_string(),
        _ => "false".to_string(),
    }
}

#[cfg(windows)]
fn file_attr_set(path: &str, spec: &str) -> String {
    let spec = spec.replace('，', ",").replace('、', ",");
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
            _ => return "false".to_string(),
        }
    }
    if flags.is_empty() {
        return "false".to_string();
    }
    run_attrib(path, &flags)
}

#[cfg(not(windows))]
fn file_attr_get(_path: &str) -> String {
    "{}".to_string()
}

#[cfg(not(windows))]
fn file_attr_set(_path: &str, _spec: &str) -> String {
    "false".to_string()
}

// ===================== 注册 =====================

pub fn register() {
    // 读 <文件> [键] [默认值]：键值文本；.json 走多层键路径。
    reg("读", 3, false, |d| {
        let path = d.inputs.string(1);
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
    });

    // 写 <文件> <键> [值]
    reg("写", 3, false, |d| {
        let path = d.inputs.string(1);
        if path.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        if file_ext(&path).eq_ignore_ascii_case(".json") {
            write_json_key_file(&path, &d.inputs.string(2), &d.inputs.string(3));
            return Ok(Value::Str(String::new()));
        }
        write_key_value(&path, &d.inputs.string(2), &d.inputs.string(3));
        Ok(Value::Str(String::new()))
    });

    // 写文件 <文件> <内容>：内容为字节串时按原始字节写入（二进制安全），否则按文本写入。
    reg("写文件", 2, false, |d| {
        let path = d.inputs.string(1);
        match d.inputs.get(2) {
            Some(Value::Bytes(b)) => write_bytes_to_file(&path, b),
            _ => write_to_file(&path, &d.inputs.string(2)),
        }
        Ok(Value::Str(String::new()))
    });

    // 读文件 <文件> [默认值]
    reg("读文件", 2, false, |d| {
        match read_text(&d.inputs.string(1)) {
            Ok(s) => Ok(Value::Str(s)),
            Err(_) => Ok(Value::Str(d.inputs.string(2))),
        }
    });

    // 读字节 <文件>：读取**原始字节**（二进制安全，配 `$B64编码字节` 上传图片 / 音频；读文本用 `读文件`）。
    // 读不到时返回空字节，便于调用方（如机器人图片源）自然跳过。
    reg("读字节", 1, false, |d| {
        match read_bytes(&d.inputs.string(1)) {
            Ok(b) => Ok(Value::Bytes(std::sync::Arc::new(b))),
            Err(_) => Ok(Value::Bytes(std::sync::Arc::new(Vec::new()))),
        }
    });

    // 读文件_随机一行 <文件> [默认值]
    reg("读文件_随机一行", 2, false, |d| {
        let path = d.inputs.string(1);
        let lines = match fs::read(&path) {
            Ok(b) => scan_lines(&b),
            Err(_) => return Ok(Value::Str(d.inputs.string(2))),
        };
        if lines.is_empty() {
            return Ok(Value::Str(d.inputs.string(2)));
        }
        let idx = crate::util::rand_num(0, lines.len() as i64 - 1) as usize;
        Ok(Value::Str(lines[idx].clone()))
    });

    // 读文件_行数 <文件> [默认值]
    reg("读文件_行数", 2, false, |d| {
        match fs::read(d.inputs.string(1)) {
            Ok(b) => Ok(Value::Str(scan_lines(&b).len().to_string())),
            Err(_) => Ok(Value::Str(d.inputs.string(2))),
        }
    });

    // 读文件行 <文件> [起始行] [行数] [默认值]
    reg("读文件行", 4, false, |d| {
        let one = d.inputs.int(2).max(1) as usize;
        let two = d.inputs.int(3).max(1) as usize;
        let lines = match fs::read(d.inputs.string(1)) {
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
    });

    // 读文件MD5 <文件>
    reg("读文件MD5", 1, false, |d| {
        let data = fs::read(d.inputs.string(1)).map_err(|e| err(e.to_string()))?;
        use md5::{Digest, Md5};
        let mut h = Md5::new();
        h.update(&data);
        Ok(Value::Str(format!("{:x}", h.finalize())))
    });

    // 文件后缀 <文件>
    reg("文件后缀", 1, false, |d| {
        Ok(Value::Str(file_ext(&d.inputs.string(1))))
    });

    // 存在文件 <路径>
    reg("存在文件", 1, false, |d| {
        Ok(Value::Str(
            fs::metadata(d.inputs.string(1))
                .map(|m| m.is_file())
                .unwrap_or(false)
                .to_string(),
        ))
    });

    // 存在文件夹 <路径>
    reg("存在文件夹", 1, false, |d| {
        Ok(Value::Str(
            fs::metadata(d.inputs.string(1))
                .map(|m| m.is_dir())
                .unwrap_or(false)
                .to_string(),
        ))
    });

    // 存在文件或文件夹 <路径>
    reg("存在文件或文件夹", 1, false, |d| {
        Ok(Value::Str(
            fs::metadata(d.inputs.string(1)).is_ok().to_string(),
        ))
    });

    // 设置工作目录 <目录>：切换进程工作目录，并把**应用数据目录冻结**为切换后的绝对路径
    // （宿主已下发数据目录时忽略）。此后 `$引入` / 库 / 编译缓存等以数据目录为基准的
    // 路径都保持不变 —— 同 Node 的 `require` 不随 `process.chdir()` 变化。
    reg("设置工作目录", 1, false, |d| {
        let dir = d.inputs.string(1);
        if dir.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        fs::create_dir_all(&dir).map_err(|e| err(e.to_string()))?;
        std::env::set_current_dir(&dir).map_err(|e| err(e.to_string()))?;
        if let Ok(abs) = std::env::current_dir() {
            crate::layout::freeze_app_dir(&abs.to_string_lossy());
        }
        Ok(Value::Str(String::new()))
    });

    // 删除文件 <文件>
    reg("删除文件", 1, false, |d| {
        let _ = fs::remove_file(d.inputs.string(1));
        Ok(Value::Str(String::new()))
    });

    // 删除文件夹 <文件夹>
    reg("删除文件夹", 1, false, |d| {
        let _ = fs::remove_dir_all(d.inputs.string(1));
        Ok(Value::Str(String::new()))
    });

    // 文件夹列表 [路径]：返回目录名 JSON 数组
    reg("文件夹列表", 1, false, |d| {
        let p = path_of(&d.inputs.string(1));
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
    });

    // 文件列表 [路径]：返回文件名 JSON 数组
    reg("文件列表", 1, false, |d| {
        let p = path_of(&d.inputs.string(1));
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
    });

    // 随机文件名 [路径]
    reg("随机文件名", 1, false, |d| {
        let p = path_of(&d.inputs.string(1));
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
        let idx = crate::util::rand_num(0, list.len() as i64 - 1) as usize;
        Ok(Value::Str(list[idx].clone()))
    });

    // 随机文件夹名 [路径]
    reg("随机文件夹名", 1, false, |d| {
        let p = path_of(&d.inputs.string(1));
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
        let idx = crate::util::rand_num(0, list.len() as i64 - 1) as usize;
        Ok(Value::Str(list[idx].clone()))
    });

    // 文件夹大小 <文件夹>
    reg("文件夹大小", 1, false, |d| {
        let p = PathBuf::from(d.inputs.string(1));
        let size = dir_size(&p).unwrap_or(0);
        Ok(Value::Str(size.to_string()))
    });

    // 文件大小 <文件>
    reg("文件大小", 1, false, |d| {
        let size = match fs::metadata(d.inputs.string(1)) {
            Ok(m) if !m.is_dir() => m.len() as i64,
            _ => 0,
        };
        Ok(Value::Str(size.to_string()))
    });

    // 重命名 <文件> <新名>
    reg("重命名", 2, false, |d| {
        let src = PathBuf::from(d.inputs.string(1));
        let new_name = d.inputs.string(2);
        let dst = match src.parent() {
            Some(p) => p.join(&new_name),
            None => PathBuf::from(&new_name),
        };
        Ok(Value::Str(fs::rename(&src, &dst).is_ok().to_string()))
    });

    // 复制粘贴 <源> <目标>
    reg("复制粘贴", 2, false, |d| {
        let src = d.inputs.string(1);
        let dst = d.inputs.string(2);
        if src == dst {
            return Ok(Value::Str("false".to_string()));
        }
        Ok(Value::Str(copy_path(&src, &dst).to_string()))
    });

    // 下载文件 <url> <保存路径> [线程] [打印进度]（best-effort：同步下载）
    #[cfg(not(target_arch = "wasm32"))]
    reg("下载文件", 4, false, |d| {
        if !d.inputs.len_ok(&["2", "3", "4"]) {
            return Err(err("参数数量错误"));
        }
        let url = d.inputs.string(1);
        let save = d.inputs.string(2);
        let st = do_download(&url, &save);
        Ok(dl_class(Arc::new(Mutex::new(st))))
    });

    // 文件属性 <路径>
    reg("文件属性", 1, false, |d| {
        Ok(Value::Str(file_attr_get(&d.inputs.string(1))))
    });

    // 设置文件属性 <路径> <属性列表>
    reg("设置文件属性", 2, false, |d| {
        Ok(Value::Str(file_attr_set(
            &d.inputs.string(1),
            &d.inputs.string(2),
        )))
    });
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
