//! 系统域。
//!
//! 注册的控制面板 API 类型：
//!   - 系统：`get_autostart` `set_autostart` `cancel_autostart` `get_server_logs` `clear_server_logs`
//!           `tail_server_logs` `terminal_input` `get_sys_status` `check_update` `online_update`
//!           `pause_update` `resume_update` `get_update_status`
//!   - 配置：`get_global_config` `save_global_config` `get_ai_config` `save_ai_config`
//!   - 背景：`get_bg` `save_bg`
//!   - 终端会话（PTY，见需求 3）：`terminal_create` `terminal_write` `terminal_read`
//!           `terminal_resize` `terminal_close`
//!
//! 说明：
//!   - `sysstatus` 用 `sysinfo` 实现（CPU/内存/磁盘/主机/进程/网络速率）。
//!   - 配置文件为 `private/system/config.yaml`。因不可改 Cargo.toml，
//!     这里用「文本行处理」实现两层的节/键读写（够用即可），不引入 serde_yaml。

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Local;
use once_cell::sync::Lazy;
use serde_json::{json, Value};

use nebula_engine::{ApiRequest, ApiResponse, PluginContext};
use sysinfo::{Disks, Networks, ProcessesToUpdate, System};

use crate::common::{app_dir, arr, b, data_dir, err, i, ok, reg, s};

// ===================== 全局状态 =====================

/// 服务启动时间。
static SERVER_START: Lazy<chrono::DateTime<Local>> = Lazy::new(Local::now);

/// 在线更新下载状态。
#[derive(Clone)]
struct UpdateProgress {
    status: String,
    total: i64,
    done: i64,
    err_msg: String,
}

static UPDATE_STATUS: Lazy<Mutex<UpdateProgress>> = Lazy::new(|| {
    Mutex::new(UpdateProgress {
        status: "idle".to_string(),
        total: 0,
        done: 0,
        err_msg: String::new(),
    })
});

/// 网络速率采样上一帧（Instant、累计接收、累计发送）。
static NET_SAMPLE: Lazy<Mutex<(Option<Instant>, u64, u64)>> =
    Lazy::new(|| Mutex::new((None, 0, 0)));

// ===================== 注册 =====================

pub fn register(ctx: &PluginContext) {
    // 系统
    reg(
        ctx,
        &[
            "get_autostart",
            "set_autostart",
            "cancel_autostart",
            "get_server_logs",
            "clear_server_logs",
            "tail_server_logs",
            "terminal_input",
            "get_sys_status",
            "check_update",
            "online_update",
            "pause_update",
            "resume_update",
            "get_update_status",
        ],
        handle_system,
    );
    // 配置
    reg(
        ctx,
        &[
            "get_global_config",
            "save_global_config",
            "get_ai_config",
            "save_ai_config",
        ],
        handle_config,
    );
    // 背景
    reg(ctx, &["get_bg", "save_bg"], handle_bg);
    // 终端会话（PTY，需求 3）
    reg(
        ctx,
        &[
            "terminal_create",
            "terminal_write",
            "terminal_read",
            "terminal_resize",
            "terminal_close",
        ],
        handle_terminal,
    );
}

// ===================== 系统 =====================

fn handle_system(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_autostart" => match autostart_get() {
            Ok(enabled) => ApiResponse::ok(json!({ "enabled": enabled })),
            Err(_) => ApiResponse::ok(json!({ "enabled": false })),
        },
        "set_autostart" => match autostart_set() {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "cancel_autostart" => match autostart_cancel() {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "get_server_logs" => {
            let limit = i(req, "limit");
            let skip = i(req, "skip");
            let (logs, has_more) = read_server_logs(limit, skip);
            ApiResponse::ok(json!({ "logs": logs, "hasMore": has_more }))
        }
        "clear_server_logs" => {
            clear_server_logs();
            ApiResponse::ok(json!({ "ok": true }))
        }
        "tail_server_logs" => ApiResponse::ok(tail_server_logs(req)),
        "terminal_input" => terminal_input(req),
        "get_sys_status" => ApiResponse::ok(collect_sys_status()),
        "check_update" => ApiResponse::ok(check_update()),
        "online_update" => ApiResponse::ok(json!({
            "msg": "开始下载更新",
            "data": crate::misc::online_update_start(),
        })),
        "pause_update" => ApiResponse::ok(json!({"data": crate::misc::online_update_pause()})),
        "resume_update" => ApiResponse::ok(json!({
            "msg": "开始下载更新",
            "data": crate::misc::online_update_start(),
        })),
        "get_update_status" => ApiResponse::ok(get_update_status()),
        _ => err(format!("invalid type: {}", req.type_name)),
    }
}

// ---------- 终端词库执行 ----------

/// 终端输入：把输入作为触发词运行 `private/system/terminal.n`，输出汇入活动 PTY 会话与 stdout。
fn terminal_input(req: &ApiRequest) -> ApiResponse {
    let input = s(req, "input");
    let input = input.trim().to_string();
    if input.is_empty() {
        return err("输入不能为空");
    }
    std::thread::spawn(move || {
        let rel = "private/system/terminal.n";
        let full = if Path::new(rel).is_file() {
            rel.to_string()
        } else {
            app_dir().join(rel).to_string_lossy().to_string()
        };
        match nebula_engine::runner::dic_run_file(&full, &input) {
            Ok(out) => {
                if !out.is_empty() {
                    nebula_engine::log_plugin("opui", &out);
                    // 汇入所有活动 PTY 会话输出缓冲，供面板终端实时回显（Android 无 PTY，跳过）。
                    #[cfg(not(target_os = "android"))]
                    {
                        let data = format!("{}\r\n", out).into_bytes();
                        let mut map = TERMINALS.lock().unwrap();
                        for sess in map.values_mut() {
                            sess.output.lock().unwrap().extend_from_slice(&data);
                        }
                    }
                }
            }
            Err(e) => nebula_engine::log_plugin("opui", &format!("终端 终端触发词库不可用: {}", e)),
        }
    });
    ok(json!({}))
}

// ---------- 开机自启 ----------

#[cfg(windows)]
const AUTOSTART_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const AUTOSTART_NAME: &str = "NebulaApp";

#[cfg(windows)]
fn autostart_get() -> Result<bool, String> {
    let out = std::process::Command::new("reg")
        .args(["query", AUTOSTART_KEY, "/v", AUTOSTART_NAME])
        .output()
        .map_err(|e| e.to_string())?;
    Ok(out.status.success())
}

#[cfg(windows)]
fn autostart_set() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let val = format!("\"{}\" --autostart", exe.display());
    let status = std::process::Command::new("reg")
        .args([
            "add",
            AUTOSTART_KEY,
            "/v",
            AUTOSTART_NAME,
            "/t",
            "REG_SZ",
            "/d",
            &val,
            "/f",
        ])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("写入注册表失败".to_string())
    }
}

#[cfg(windows)]
fn autostart_cancel() -> Result<(), String> {
    // 值不存在时 reg delete 返回非 0，视为已取消，直接忽略。
    let _ = std::process::Command::new("reg")
        .args(["delete", AUTOSTART_KEY, "/v", AUTOSTART_NAME, "/f"])
        .status();
    Ok(())
}

#[cfg(not(windows))]
fn autostart_get() -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(windows))]
fn autostart_set() -> Result<(), String> {
    Err("开机自启不支持当前系统".to_string())
}

#[cfg(not(windows))]
fn autostart_cancel() -> Result<(), String> {
    Err("开机自启不支持当前系统".to_string())
}

// ---------- 服务器日志 ----------

const MAX_SERVER_LOG_LINES: usize = 20000;
const SERVER_LOG_PAGE_SIZE: i64 = 300;

/// 日志目录：环境变量 `NEBULA_LOG_DIR` 优先，否则 `<NebulaData>/logs`。
fn log_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_LOG_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    data_dir().join("logs")
}

/// 列出日志目录下所有 `.txt` 文件，按路径升序（即时间升序）。
fn list_log_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("txt") {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

/// 读取文件末尾最多 `need` 行（时间升序）。
fn read_file_tail_lines(path: &Path, need: usize) -> Vec<String> {
    if need == 0 {
        return Vec::new();
    }
    let Ok(data) = std::fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&data);
    let mut all: Vec<String> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if all.len() > need {
        all.drain(0..all.len() - need);
    }
    all
}

/// 收集最近的日志行（时间升序），最多 `max_lines` 行。
fn collect_recent_log_lines(max_lines: usize) -> Vec<String> {
    let files = list_log_files(&log_dir());
    let mut lines: Vec<String> = Vec::new();
    for path in files.iter().rev() {
        if lines.len() >= max_lines {
            break;
        }
        let need = max_lines - lines.len();
        let mut file_lines = read_file_tail_lines(path, need);
        file_lines.append(&mut lines);
        lines = file_lines;
    }
    lines
}

/// 从日志行首 `[Level]` 提取级别，仅识别已知级别，其余默认 Info。
fn parse_log_level(line: &str) -> &'static str {
    let bytes = line.as_bytes();
    if bytes.first() != Some(&b'[') {
        return "Info";
    }
    let Some(end) = line.find(']') else {
        return "Info";
    };
    if end <= 1 {
        return "Info";
    }
    match &line[1..end] {
        "Debug" => "Debug",
        "Info" => "Info",
        "Warning" => "Warning",
        "Error" => "Error",
        _ => "Info",
    }
}

/// 分页读取最近日志：跳过最新的 `skip` 行，返回其后 `limit` 行；返回 (logs, hasMore)。
fn read_server_logs(limit: i64, skip: i64) -> (Vec<Value>, bool) {
    let limit = if limit <= 0 {
        SERVER_LOG_PAGE_SIZE
    } else {
        limit
    };
    let skip = skip.max(0);
    let lines = collect_recent_log_lines(MAX_SERVER_LOG_LINES);
    let total = lines.len() as i64;
    let end = total - skip;
    if end <= 0 {
        return (Vec::new(), false);
    }
    let start = (end - limit).max(0);
    let logs = lines[start as usize..end as usize]
        .iter()
        .map(|l| json!({ "level": parse_log_level(l), "line": l }))
        .collect();
    (logs, start > 0)
}

/// 清空当天日志文件（不影响历史日期）。
fn clear_server_logs() {
    let name = format!("{}.txt", Local::now().format("%Y%m%d"));
    let _ = std::fs::remove_file(log_dir().join(name));
}

/// 实时日志增量读取（供 opui 插件按订阅把新日志推给控制面板）。
///
/// 入参：`file` 上次读取的日志文件名、`offset` 上次读取到的字节偏移。
/// 返回：`{ file, offset, lines: [{ level, line }] }`。
/// 换文件（跨天）或偏移失效（日志被清空 / 截断）时只重置基线，不回放旧日志；
/// 末尾未写完的残行留到下次读取，避免把半行推给面板。
fn tail_server_logs(req: &ApiRequest) -> Value {
    const MAX_LINES: usize = 500;
    let req_file = s(req, "file");
    let req_offset = req.data.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
    let Some(path) = list_log_files(&log_dir()).pop() else {
        return json!({ "file": "", "offset": 0, "lines": [] });
    };
    let name = path
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    // 基线：换文件或偏移越界时仅对齐到文件末尾
    if req_file != name || req_offset > len {
        return json!({ "file": name, "offset": len, "lines": [] });
    }
    let baseline = json!({ "file": name.clone(), "offset": len, "lines": [] });
    let Ok(mut f) = std::fs::File::open(&path) else {
        return baseline;
    };
    if std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(req_offset)).is_err() {
        return baseline;
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() || buf.is_empty() {
        return json!({ "file": name, "offset": req_offset, "lines": [] });
    }
    // 只处理到最后一个换行符，残行下次再读
    let end = match buf.rfind('\n') {
        Some(i) => i + 1,
        None => return json!({ "file": name, "offset": req_offset, "lines": [] }),
    };
    let mut lines: Vec<Value> = buf[..end]
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| json!({ "level": parse_log_level(l), "line": l }))
        .collect();
    if lines.len() > MAX_LINES {
        lines.drain(0..lines.len() - MAX_LINES);
    }
    json!({ "file": name, "offset": req_offset + end as u64, "lines": lines })
}

// ---------- 系统状态（sysinfo） ----------

/// 采集系统实时状态；额外附带 `processes` / `net` 便于面板展示。
fn collect_sys_status() -> Value {
    // ===== CPU（采样一个最小更新间隔） =====
    let mut sys = System::new();
    sys.refresh_cpu_usage();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    sys.refresh_cpu_usage();
    let cpu_percent = sys.global_cpu_usage() as f64;
    let cores = sys.cpus().len();
    let model = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_default();
    let mut cpu_info = json!({ "percent": cpu_percent, "cores": cores });
    if !model.is_empty() {
        cpu_info["model"] = json!(model);
    }

    // ===== 磁盘 IO（整机读写速率与繁忙占比） =====
    let (disk_io, disk_io_pct) = read_disk_io();

    // ===== 内存 =====
    sys.refresh_memory();
    let mem_total = sys.total_memory();
    let mem_used = sys.used_memory();
    let mem_free = sys.free_memory();
    let mem_percent = if mem_total > 0 {
        mem_used as f64 / mem_total as f64 * 100.0
    } else {
        0.0
    };
    let mem_info = json!({
        "total": mem_total,
        "used": mem_used,
        "free": mem_free,
        "percent": mem_percent,
    });

    // ===== 磁盘 =====
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_string_lossy().to_string()))
        .unwrap_or_default();
    let app_mount_key = detect_app_mount(&exe_dir);
    let mut app_mount_raw = String::new();

    let disks = Disks::new_with_refreshed_list();
    let mut disk_list: Vec<Value> = Vec::new();
    let mut seen: HashMap<String, bool> = HashMap::new();
    for d in disks.list() {
        let fs_type = d.file_system().to_string_lossy().to_string();
        if skip_virtual_fs(&fs_type) {
            continue;
        }
        let mount = d.mount_point().to_string_lossy().to_string();
        let key = normalize_mount(&mount);
        if key.is_empty() || seen.contains_key(&key) {
            continue;
        }
        let total = d.total_space();
        if total == 0 {
            continue;
        }
        seen.insert(key.clone(), true);
        if !app_mount_key.is_empty() && key == app_mount_key {
            app_mount_raw = mount.clone();
        }
        let free = d.available_space();
        let used = total.saturating_sub(free);
        let percent = if total > 0 {
            used as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        disk_list.push(json!({
            "mount": mount,
            "fs_type": fs_type,
            "total": total,
            "used": used,
            "free": free,
            "percent": percent,
        }));
    }

    // ===== CPU 温度 =====
    let cpu_temp = read_cpu_temp();

    // ===== 综合负载 =====
    let overall_load = {
        let total = 0.50 * cpu_percent + 0.30 * mem_percent + 0.20 * disk_io_pct;
        if total > 100.0 {
            100.0
        } else {
            total
        }
    };

    // ===== 主机信息 =====
    let os = go_os_name();
    let arch = System::cpu_arch().unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let hostname = System::host_name().unwrap_or_default();
    let platform = format!(
        "{} {}",
        System::name().unwrap_or_default(),
        System::os_version().unwrap_or_default()
    )
    .trim()
    .to_string();
    let uptime = System::uptime();
    let host = json!({
        "hostname": hostname,
        "os": os,
        "platform": platform,
        "uptime": uptime,
        "arch": arch,
    });

    // ===== 进程（额外） =====
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let mut procs: Vec<(f32, u64, u32, String)> = sys
        .processes()
        .iter()
        .map(|(pid, p)| {
            (
                p.cpu_usage(),
                p.memory(),
                pid.as_u32(),
                p.name().to_string_lossy().to_string(),
            )
        })
        .collect();
    procs.sort_by(|a, b| b.1.cmp(&a.1));
    let processes: Vec<Value> = procs
        .iter()
        .take(50)
        .map(|(cpu, mem, pid, name)| json!({ "pid": pid, "name": name, "cpu": cpu, "mem": mem }))
        .collect();

    json!({
        "cpu": cpu_info,
        "disk_io": disk_io,
        "mem": mem_info,
        "disk": disk_list,
        "app_mount": app_mount_raw,
        "overall_load": overall_load,
        "cpu_temp": cpu_temp,
        "host": host,
        "time": now_secs(),
        "run_time": (now_secs() - SERVER_START.timestamp()).max(0),
        "processes": processes,
        "net": net_rates(),
    })
}

/// 操作系统命名（macOS 记为 darwin）。
fn go_os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

// ---------- 磁盘 IO（整机读写速率 / 繁忙占比） ----------
//
// 读写速率单位 KB/s，
// `percent` 为整机磁盘繁忙占比。Windows 用 PDH 计数器（`Get-Counter`），Linux 读
// `/proc/diskstats` 差分；其它平台或读取失败时返回全 0。

#[cfg(target_os = "linux")]
static DISK_SAMPLE: Lazy<Mutex<(Option<Instant>, u64, u64, u64)>> =
    Lazy::new(|| Mutex::new((None, 0, 0, 0)));

#[cfg(windows)]
fn read_disk_io() -> (Value, f64) {
    use std::process::Command;
    let zero = (
        json!({ "read_rate": 0.0, "write_rate": 0.0, "percent": 0.0 }),
        0.0,
    );
    let ps = "$ErrorActionPreference='Stop'; \
              $s = Get-Counter -Counter '\\PhysicalDisk(_Total)\\Disk Read Bytes/sec','\\PhysicalDisk(_Total)\\Disk Write Bytes/sec','\\PhysicalDisk(_Total)\\% Disk Time' -SampleInterval 1 -MaxSamples 1; \
              $s.CounterSamples | ForEach-Object { Write-Output ($_.Path + '=' + $_.CookedValue) }";
    let out = match Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return zero,
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut read_bps = 0.0f64;
    let mut write_bps = 0.0f64;
    let mut pct = 0.0f64;
    let mut got = false;
    for line in text.lines() {
        let Some((path, val)) = line.trim().rsplit_once('=') else {
            continue;
        };
        let Ok(v) = val.trim().parse::<f64>() else {
            continue;
        };
        let p = path.to_lowercase();
        if p.contains("disk read bytes") {
            read_bps = v;
            got = true;
        } else if p.contains("disk write bytes") {
            write_bps = v;
            got = true;
        } else if p.contains("% disk time") {
            pct = v;
            got = true;
        }
    }
    if !got {
        return zero;
    }
    let percent = pct.clamp(0.0, 100.0);
    (
        json!({
            "read_rate": read_bps / 1024.0,
            "write_rate": write_bps / 1024.0,
            "percent": percent,
        }),
        percent,
    )
}

#[cfg(target_os = "linux")]
fn read_disk_io() -> (Value, f64) {
    // /proc/diskstats 字段：3=读完成次数 6=读扇区 10=写扇区 13=IO 耗时(ms)
    let text = std::fs::read_to_string("/proc/diskstats").unwrap_or_default();
    let mut read_sectors = 0u64;
    let mut write_sectors = 0u64;
    let mut io_ms = 0u64;
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        let name = f[2];
        if name.starts_with("loop") || name.starts_with("ram") {
            continue;
        }
        read_sectors += f[5].parse::<u64>().unwrap_or(0);
        write_sectors += f[9].parse::<u64>().unwrap_or(0);
        io_ms += f[12].parse::<u64>().unwrap_or(0);
    }
    let read_bytes = read_sectors.saturating_mul(512);
    let write_bytes = write_sectors.saturating_mul(512);
    let now = Instant::now();
    let mut g = DISK_SAMPLE.lock().unwrap();
    let (read_rate, write_rate, percent) = match g.0 {
        Some(prev) => {
            let dt = now.duration_since(prev).as_secs_f64();
            if dt > 0.0 {
                let rr = read_bytes.saturating_sub(g.1) as f64 / dt / 1024.0;
                let wr = write_bytes.saturating_sub(g.2) as f64 / dt / 1024.0;
                let busy = io_ms.saturating_sub(g.3) as f64 / (dt * 1000.0) * 100.0;
                (rr, wr, busy.min(100.0))
            } else {
                (0.0, 0.0, 0.0)
            }
        }
        None => (0.0, 0.0, 0.0),
    };
    *g = (Some(now), read_bytes, write_bytes, io_ms);
    (
        json!({ "read_rate": read_rate, "write_rate": write_rate, "percent": percent }),
        percent,
    )
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_disk_io() -> (Value, f64) {
    (
        json!({ "read_rate": 0.0, "write_rate": 0.0, "percent": 0.0 }),
        0.0,
    )
}

/// CPU 温度：Windows 经 WMI `MSAcpi_ThermalZoneTemperature`（失败返回 -1）；Linux 读 sysfs thermal zone。
#[cfg(target_os = "windows")]
fn read_cpu_temp() -> f64 {
    use std::process::Command;
    let ps = "Get-CimInstance -Namespace root/WMI -ClassName MSAcpi_ThermalZoneTemperature \
              -ErrorAction SilentlyContinue | ForEach-Object { Write-Output $_.CurrentTemperature }";
    let out = match Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return -1.0,
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut max = 0u64;
    for line in text.lines() {
        if let Ok(v) = line.trim().parse::<u64>() {
            if v > max {
                max = v;
            }
        }
    }
    if max == 0 {
        return -1.0;
    }
    // CurrentTemperature 单位为 0.1K。
    let c = max as f64 / 10.0 - 273.15;
    if !(0.0..=150.0).contains(&c) {
        return -1.0;
    }
    c
}

#[cfg(target_os = "linux")]
fn read_cpu_temp() -> f64 {
    let mut fallback: f64 = 0.0;
    if let Ok(rd) = std::fs::read_dir("/sys/class/thermal") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("thermal_zone") {
                continue;
            }
            let dir = e.path();
            let typ = std::fs::read_to_string(dir.join("type"))
                .map(|x| x.trim().to_lowercase())
                .unwrap_or_default();
            let Ok(raw) = std::fs::read_to_string(dir.join("temp")) else {
                continue;
            };
            let Ok(v) = raw.trim().parse::<f64>() else {
                continue;
            };
            if v <= 0.0 {
                continue;
            }
            let v = v / 1000.0;
            if v > fallback {
                fallback = v;
            }
            if typ.contains("x86_pkg_temp") || typ.contains("coretemp") || typ.contains("cpu") {
                return v;
            }
        }
    }
    fallback
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn read_cpu_temp() -> f64 {
    -1.0
}

/// 网络速率（字节/秒），尽力而为：与上次采样求差。
fn net_rates() -> Value {
    let networks = Networks::new_with_refreshed_list();
    let mut rx: u64 = 0;
    let mut tx: u64 = 0;
    for (_name, data) in &networks {
        rx = rx.saturating_add(data.total_received());
        tx = tx.saturating_add(data.total_transmitted());
    }
    let now = Instant::now();
    let mut guard = NET_SAMPLE.lock().unwrap();
    let (recv_rate, sent_rate) = match guard.0 {
        Some(prev) => {
            let dt = now.duration_since(prev).as_secs_f64();
            if dt > 0.0 {
                (
                    rx.saturating_sub(guard.1) as f64 / dt,
                    tx.saturating_sub(guard.2) as f64 / dt,
                )
            } else {
                (0.0, 0.0)
            }
        }
        None => (0.0, 0.0),
    };
    *guard = (Some(now), rx, tx);
    json!({ "recv_rate": recv_rate, "sent_rate": sent_rate })
}

/// 跳过虚拟/伪文件系统，只统计真实磁盘。
fn skip_virtual_fs(fs_type: &str) -> bool {
    matches!(
        fs_type.to_lowercase().as_str(),
        "" | "proc"
            | "sysfs"
            | "devpts"
            | "devtmpfs"
            | "cgroup"
            | "cgroup2"
            | "overlay"
            | "tmpfs"
            | "ramfs"
            | "squashfs"
            | "securityfs"
            | "pstore"
            | "autofs"
            | "debugfs"
            | "mqueue"
            | "hugetlbfs"
            | "configfs"
            | "binfmt_misc"
            | "fusectl"
            | "tracefs"
            | "rpc_pipefs"
            | "nsfs"
    )
}

/// 规范化挂载点（Windows 忽略大小写并去掉尾部 `/`、`\`）。
#[cfg(windows)]
fn normalize_mount(m: &str) -> String {
    m.trim().trim_end_matches(['/', '\\']).to_lowercase()
}

#[cfg(not(windows))]
fn normalize_mount(m: &str) -> String {
    m.to_string()
}

/// 计算星云程序所在磁盘的规范化挂载点（Windows 取盘符）。
#[cfg(windows)]
fn detect_app_mount(exe_dir: &str) -> String {
    if exe_dir.is_empty() {
        return String::new();
    }
    let b = exe_dir.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        return exe_dir[..2].to_lowercase();
    }
    normalize_mount(exe_dir)
}

#[cfg(not(windows))]
fn detect_app_mount(exe_dir: &str) -> String {
    if exe_dir.is_empty() {
        String::new()
    } else {
        normalize_mount(exe_dir)
    }
}

// ---------- 在线更新 ----------

fn get_update_status() -> Value {
    let g = UPDATE_STATUS.lock().unwrap();
    let percent = if g.total > 0 {
        ((g.done * 100 / g.total).clamp(0, 100)) as i64
    } else {
        0
    };
    json!({
        "status": g.status,
        "total": g.total,
        "downloaded": g.done,
        "percent": percent,
        "error": g.err_msg,
    })
}

/// 检测最新版本：优先 Gitee，失败回退 GitHub。
fn check_update() -> Value {
    let current = nebula_engine::VERSION.to_string();
    let mut result = json!({
        "status": "ok",
        "current": current,
        "latest": "",
        "update": false,
        "big_update": false,
        "url": "",
        "notes": "",
        "down_url": "",
        "error": "",
    });
    let timeout = Duration::from_secs(8);
    let sources = [
        "https://gitee.com/api/v5/repos/cjxpj/nebula/releases/latest",
        "https://api.github.com/repos/cjxpj/nebula/releases/latest",
    ];
    for url in sources {
        if let Some((tag, html, notes, assets)) = fetch_release(url, timeout) {
            let mut release_url = html;
            if release_url.is_empty() {
                release_url = if url.contains("gitee.com") {
                    "https://gitee.com/cjxpj/nebula/releases".to_string()
                } else {
                    "https://github.com/cjxpj/nebula/releases".to_string()
                };
            }
            let latest = tag.trim_start_matches('v').to_string();
            let down_url = pick_binary_for_platform(&assets).unwrap_or_default();
            result["latest"] = json!(latest);
            result["url"] = json!(release_url);
            result["down_url"] = json!(down_url);
            result["notes"] = json!(notes);
            result["update"] = json!(compare_versions(&latest, &current) > 0);
            result["big_update"] = json!(parse_version(&latest)[0] > parse_version(&current)[0]);
            return result;
        }
    }
    result["status"] = json!("error");
    result["error"] = json!("无法获取最新版本，请检查网络后重试");
    result
}

fn fetch_release(
    url: &str,
    timeout: Duration,
) -> Option<(String, String, String, Vec<(String, String)>)> {
    let resp = ureq::get(url)
        .set("User-Agent", "Nebula-Client/1.0")
        .set("Accept", "application/json")
        .timeout(timeout)
        .call()
        .ok()?;
    let v: Value = resp.into_json().ok()?;
    let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("");
    if tag.is_empty() {
        return None;
    }
    let html = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let notes = v
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let mut assets = Vec::new();
    if let Some(list) = v.get("assets").and_then(|x| x.as_array()) {
        for it in list {
            let name = it
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let dl = it
                .get("browser_download_url")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            assets.push((name, dl));
        }
    }
    Some((tag.to_string(), html, notes, assets))
}

/// 解析形如 `16.18.2` / `v16.18.2` 的版本号，最多取前 3 段，缺省补 0。
fn parse_version(v: &str) -> [i64; 3] {
    let mut out = [0i64; 3];
    let cleaned = v.trim().trim_start_matches('v');
    for (idx, part) in cleaned.split('.').take(3).enumerate() {
        if let Ok(n) = part.trim().parse::<i64>() {
            out[idx] = n;
        }
    }
    out
}

fn compare_versions(a: &str, b: &str) -> i32 {
    let pa = parse_version(a);
    let pb = parse_version(b);
    for i in 0..3 {
        if pa[i] > pb[i] {
            return 1;
        }
        if pa[i] < pb[i] {
            return -1;
        }
    }
    0
}

/// 从 release 资产中选出当前平台对应的二进制下载地址。
fn pick_binary_for_platform(assets: &[(String, String)]) -> Option<String> {
    let os_keys: &[&str] = match go_os_name() {
        "windows" => &["windows", "win64", "win32"],
        "linux" => &["linux"],
        "android" => &["android", "apk"],
        _ => return None,
    };
    let arch_keys: &[&str] = match go_arch() {
        "amd64" => &["amd64", "x86_64", "x64"],
        "arm64" => &["arm64", "aarch64"],
        "arm" => &["arm", "armv7"],
        "386" => &["386", "i386"],
        _ => return None,
    };

    let mut best: Option<(&str, i32)> = None;
    for (name, dl) in assets {
        let lower = name.to_lowercase();
        if lower.ends_with(".zip") || lower.ends_with(".tar.gz") || lower.ends_with(".tar") {
            continue;
        }
        let os_match = os_keys.iter().any(|k| lower.contains(k));
        let arch_match = arch_keys.iter().any(|k| lower.contains(k));
        let rank = if os_match && arch_match {
            let exact = os_keys.iter().any(|ok| {
                arch_keys.iter().any(|ak| {
                    lower.contains(&format!("{ok}_{ak}")) || lower.contains(&format!("{ok}-{ak}"))
                })
            });
            if exact {
                5
            } else {
                3
            }
        } else if os_match {
            2
        } else if arch_match {
            1
        } else {
            0
        };
        if rank > 0 && best.map_or(true, |(_, r)| rank > r) {
            best = Some((dl, rank));
        }
    }
    if let Some((dl, _)) = best {
        return Some(dl.to_string());
    }

    // 关键词匹配失败，回退扩展名匹配
    let ext: Option<&str> = match go_os_name() {
        "windows" => Some(".exe"),
        "android" => Some(".apk"),
        _ => None,
    };
    if let Some(ext) = ext {
        for (name, dl) in assets {
            if name.to_lowercase().ends_with(ext) {
                return Some(dl.clone());
            }
        }
    } else if go_os_name() == "linux" {
        for (name, dl) in assets {
            let lower = name.to_lowercase();
            if !lower.ends_with(".exe")
                && !lower.ends_with(".apk")
                && !lower.ends_with(".zip")
                && !lower.ends_with(".tar.gz")
                && !lower.ends_with(".tar")
                && !lower.starts_with("source")
            {
                return Some(dl.clone());
            }
        }
    }
    None
}

fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

// ---------- 安全信息（由 misc 域注册 `security_info`，此处不再重复实现） ----------

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ===================== 配置 =====================

fn handle_config(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_global_config" => {
            let cfg = load_config(&config_path());
            let http = cfg.get("HTTP");
            let debug = http
                .and_then(|m| m.get("调试"))
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            let interval = http
                .and_then(|m| m.get("临时读写清理周期"))
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(60);
            let dic_cache = http
                .and_then(|m| m.get("词库编译缓存"))
                .map(|v| parse_bool(v, false))
                .unwrap_or(false);
            ApiResponse::ok(json!({
                "debug": debug,
                "temp_cleanup_interval": interval,
                "dic_cache": dic_cache,
            }))
        }
        "save_global_config" => {
            let debug = b(req, "debug");
            let interval = i(req, "temp_cleanup_interval");
            let dic_cache = b(req, "dic_cache");
            let mut cfg = load_config(&config_path());
            let http = cfg.entry("HTTP".to_string()).or_default();
            http.insert("调试".to_string(), debug.to_string());
            http.insert("临时读写清理周期".to_string(), interval.to_string());
            http.insert("词库编译缓存".to_string(), dic_cache.to_string());
            match save_config(&cfg) {
                Ok(()) => ok(json!({})),
                Err(_) => err("保存系统配置失败"),
            }
        }
        "get_ai_config" => ApiResponse::ok(ai_config_json(&load_config(&config_path()))),
        "save_ai_config" => save_ai_config(req),
        _ => err(format!("invalid type: {}", req.type_name)),
    }
}

fn config_path() -> PathBuf {
    app_dir().join("private").join("system").join("config.yaml")
}

type ConfigMap = BTreeMap<String, BTreeMap<String, String>>;

/// 文本行解析 `config.yaml`：支持两层「节: / 缩进 键: 值」，值去引号（够用即可）。
fn load_config(path: &Path) -> ConfigMap {
    let mut out: ConfigMap = BTreeMap::new();
    let Ok(data) = std::fs::read_to_string(path) else {
        return out;
    };
    let mut section = String::new();
    for raw in data.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented && trimmed.ends_with(':') {
            section = unquote(trimmed.trim_end_matches(':').trim()).to_string();
            out.entry(section.clone()).or_default();
            continue;
        }
        if let Some(colon) = trimmed.find(':') {
            if section.is_empty() {
                continue;
            }
            let key = unquote(trimmed[..colon].trim()).to_string();
            let val = unescape_value(unquote(trimmed[colon + 1..].trim()));
            out.entry(section.clone()).or_default().insert(key, val);
        }
    }
    out
}

/// 还原 `save_config` 写入时的转义（`\\` / `\"` / `\n` / `\t`）。
fn unescape_value(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// 写回 `config.yaml`（两层，值统一加双引号，解析时可无损还原）。
fn save_config(cfg: &ConfigMap) -> std::io::Result<()> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut buf = String::new();
    for (section, keys) in cfg {
        buf.push_str(section);
        buf.push_str(":\n");
        for (k, v) in keys {
            buf.push_str("    ");
            buf.push_str(k);
            buf.push_str(": ");
            buf.push('"');
            buf.push_str(&v.replace('\\', "\\\\").replace('"', "\\\""));
            buf.push_str("\"\n");
        }
    }
    std::fs::write(path, buf)
}

fn unquote(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        return &s[1..s.len() - 1];
    }
    s
}

fn parse_bool(v: &str, def: bool) -> bool {
    match v.trim().to_lowercase().as_str() {
        "true" => true,
        "false" => false,
        _ => def,
    }
}

const DEFAULT_AI_MODEL: &str = "deepseek-flash";
const DEFAULT_AI_CONTEXT_LENGTH: i64 = 512 * 1024;
const DEFAULT_AI_MAX_TOKENS: i64 = 16 * 1024;
const DEFAULT_AI_AUTO_CONTINUE_MAX: i64 = 8;

/// 归一化 AI 审批模式（manual/auto/full，其余回退 auto）。
fn normalize_approval_mode(m: &str) -> String {
    match m.trim() {
        "manual" | "full" => m.trim().to_string(),
        _ => "auto".to_string(),
    }
}

/// 归一化长度限制：未配置回退默认值，输出长度不超过上下文长度。
fn normalize_model_limits(context: i64, max_tokens: i64) -> (i64, i64) {
    let ctx = if context > 0 {
        context
    } else {
        DEFAULT_AI_CONTEXT_LENGTH
    };
    let mt = if max_tokens > 0 {
        max_tokens
    } else {
        DEFAULT_AI_MAX_TOKENS
    };
    (ctx, mt.min(ctx))
}

fn ai_default_json() -> Value {
    json!({
        "open": false,
        "current_id": "",
        "approval_mode": "auto",
        "auto_continue": true,
        "auto_continue_max": DEFAULT_AI_AUTO_CONTINUE_MAX,
        "default_agent_id": "",
        "models": [],
        "timeout": 120,
        "inline_complete": true,
        "vision": false,
        "base_url": "",
        "model": DEFAULT_AI_MODEL,
        "reasoning": false,
        "reasoning_effort": "",
        "reasoning_model": "",
        "context_length": DEFAULT_AI_CONTEXT_LENGTH,
        "max_tokens": DEFAULT_AI_MAX_TOKENS,
    })
}

fn ai_config_json(cfg: &ConfigMap) -> Value {
    let Some(sec) = cfg.get("AI") else {
        return ai_default_json();
    };
    let get = |k: &str| sec.get(k).map(|s| s.as_str()).unwrap_or("");
    let open = parse_bool(get("启用"), false);
    let timeout = get("超时").trim().parse::<i64>().ok().unwrap_or(120);
    let inline_complete = parse_bool(get("代码补全"), true);
    let approval_mode = normalize_approval_mode(get("审批模式"));
    let auto_continue = parse_bool(get("自动继续"), true);
    let auto_continue_max = get("自动继续次数")
        .trim()
        .parse::<i64>()
        .ok()
        .map(|n| n.max(0))
        .unwrap_or(DEFAULT_AI_AUTO_CONTINUE_MAX);
    let default_agent_id = get("默认智能体").to_string();
    let current_id = get("当前模型").to_string();

    let models: Vec<Value> = serde_json::from_str::<Value>(get("模型列表"))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(ai_model_json)
        .collect();

    // 当前选中模型（按 ID 匹配，未命中回退首项）的解析结果。
    let cur = models
        .iter()
        .find(|m| m.get("id").and_then(|x| x.as_str()) == Some(current_id.as_str()))
        .or_else(|| models.first());
    let mut out = ai_default_json();
    out["open"] = json!(open);
    out["current_id"] = json!(cur.map_or(current_id.clone(), |m| {
        m.get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    }));
    out["approval_mode"] = json!(approval_mode);
    out["auto_continue"] = json!(auto_continue);
    out["auto_continue_max"] = json!(auto_continue_max);
    out["default_agent_id"] = json!(default_agent_id);
    out["models"] = json!(models);
    out["timeout"] = json!(timeout);
    out["inline_complete"] = json!(inline_complete);
    if let Some(m) = cur {
        for k in [
            "base_url",
            "model",
            "vision",
            "reasoning",
            "reasoning_effort",
            "reasoning_model",
            "context_length",
            "max_tokens",
        ] {
            out[k] = m.get(k).cloned().unwrap_or(Value::Null);
        }
    }
    if out["model"].as_str().unwrap_or("").is_empty() {
        out["model"] = json!(DEFAULT_AI_MODEL);
    }
    out
}

/// 供 AI 域读取「当前选中模型」的运行期配置（api_key 已解密）。
pub(crate) fn ai_runtime_config() -> Option<Value> {
    let cfg = load_config(&config_path());
    let sec = cfg.get("AI")?;
    let get = |k: &str| sec.get(k).map(|s| s.as_str()).unwrap_or("");
    let models: Vec<Value> = serde_json::from_str::<Value>(get("模型列表"))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let current_id = get("当前模型");
    let m = models
        .iter()
        .find(|m| m.get("id").and_then(|x| x.as_str()) == Some(current_id))
        .or_else(|| models.first())?;
    let gs = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let gb = |k: &str| m.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    let gi = |k: &str| m.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let stored_key = gs("api_key");
    let api_key = if stored_key.starts_with(ENC_PREFIX) {
        dec_secret(&stored_key)
    } else {
        stored_key
    };
    Some(json!({
        "open": parse_bool(get("启用"), false),
        "timeout": get("超时").trim().parse::<i64>().ok().unwrap_or(120),
        "inline_complete": parse_bool(get("代码补全"), true),
        "approval_mode": normalize_approval_mode(get("审批模式")),
        "auto_continue": parse_bool(get("自动继续"), true),
        "auto_continue_max": get("自动继续次数")
            .trim()
            .parse::<i64>()
            .ok()
            .map(|n| n.max(0))
            .unwrap_or(DEFAULT_AI_AUTO_CONTINUE_MAX),
        "default_agent_id": get("默认智能体").to_string(),
        "base_url": gs("base_url"),
        "api_key": api_key,
        "model": gs("model"),
        "vision": gb("vision"),
        "reasoning": gb("reasoning"),
        "reasoning_effort": gs("reasoning_effort"),
        "reasoning_model": gs("reasoning_model"),
        "max_tokens": gi("max_tokens"),
    }))
}

fn ai_model_json(m: &Value) -> Value {
    let gs = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let gb = |k: &str| m.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    let gi = |k: &str| m.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let (ctx, mt) = normalize_model_limits(gi("context_length"), gi("max_tokens"));
    json!({
        "id": gs("id"),
        "name": gs("name"),
        "base_url": gs("base_url"),
        "api_key_set": !gs("api_key").trim().is_empty(),
        "model": gs("model"),
        "vision": gb("vision"),
        "reasoning": gb("reasoning"),
        "reasoning_effort": gs("reasoning_effort"),
        "reasoning_model": gs("reasoning_model"),
        "context_length": ctx,
        "max_tokens": mt,
        "rate_limit": gi("rate_limit"),
        "concurrency": gi("concurrency"),
    })
}

// ===================== 密钥落盘加密（enc:） =====================
//
// API 密钥加密后以 `enc:` 前缀落盘。引擎 AES 未导出到插件边界，
// 这里用「机器指纹派生的 SHA-256 密钥流」构造可逆的落盘格式：`enc:` + base64(nonce||密文)，
// 密钥流为 SHA256(key || nonce || 计数器) 逐块 XOR；同一机器可解密，异机/异盘密钥不通用。
const ENC_PREFIX: &str = "enc:";

fn machine_fingerprint() -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut s = String::new();
    s.push_str(std::env::consts::OS);
    s.push_str(std::env::consts::ARCH);
    if let Ok(h) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        s.push_str(&h);
    }
    s.push_str(&app_dir().to_string_lossy());
    Sha256::digest(s.as_bytes()).to_vec()
}

fn enc_key() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"Nebula-AI-Key-v1");
    h.update(machine_fingerprint());
    let d = h.finalize();
    let mut k = [0u8; 32];
    k.copy_from_slice(&d[..32]);
    k
}

fn keystream_xor(key: &[u8], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut out = Vec::with_capacity(data.len());
    let mut idx: u64 = 0;
    let mut pos = 0usize;
    let mut block: Vec<u8> = Vec::new();
    while pos < data.len() {
        if block.is_empty() {
            let mut h = Sha256::new();
            h.update(key);
            h.update(nonce);
            h.update(idx.to_be_bytes());
            block = h.finalize().to_vec();
            idx += 1;
        }
        let take = (data.len() - pos).min(block.len());
        for i in 0..take {
            out.push(data[pos + i] ^ block[i]);
        }
        block.drain(0..take);
        pos += take;
    }
    out
}

/// 加密为 `enc:` 落盘串（明文为空返回 None）。
fn enc_secret(plain: &str) -> Option<String> {
    use base64::Engine as _;
    if plain.is_empty() {
        return None;
    }
    let mut nonce = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut nonce);
    let ct = keystream_xor(&enc_key(), &nonce, plain.as_bytes());
    let mut buf = nonce.to_vec();
    buf.extend_from_slice(&ct);
    Some(format!(
        "{}{}",
        ENC_PREFIX,
        base64::engine::general_purpose::STANDARD.encode(buf)
    ))
}

/// 解密 `enc:` 落盘串；非 `enc:` 前缀视为历史明文原样返回。
fn dec_secret(stored: &str) -> String {
    use base64::Engine as _;
    let Some(b64) = stored.strip_prefix(ENC_PREFIX) else {
        return stored.to_string();
    };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) else {
        return String::new();
    };
    if raw.len() < 16 {
        return String::new();
    }
    let (nonce, ct) = raw.split_at(16);
    String::from_utf8_lossy(&keystream_xor(&enc_key(), nonce, ct)).to_string()
}

fn save_ai_config(req: &ApiRequest) -> ApiResponse {
    // 密钥以 `enc:` 前缀加密落盘（见本文件「密钥落盘加密」节）。
    let mut cfg = load_config(&config_path());
    let old_keys: HashMap<String, String> = {
        let old = cfg
            .get("AI")
            .and_then(|s| s.get("模型列表"))
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        old.iter()
            .filter_map(|m| {
                let id = m.get("id").and_then(|x| x.as_str())?.to_string();
                let key = m.get("api_key").and_then(|x| x.as_str()).unwrap_or("");
                Some((id, dec_secret(key)))
            })
            .collect()
    };

    let mut models: Vec<Value> = Vec::new();
    for (idx, m) in arr(req, "models").iter().enumerate() {
        let mut id = m
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            id = format!("m{}", idx + 1);
        }
        let api_key = m
            .get("api_key")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let clear = m
            .get("clear_api_key")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        let api_key = if api_key.is_empty() && !clear {
            old_keys.get(&id).cloned().unwrap_or_default()
        } else {
            api_key
        };
        // 加密落盘（`enc:` 前缀）；空密钥保持为空。
        let stored_key = if api_key.is_empty() {
            String::new()
        } else {
            enc_secret(&api_key).unwrap_or_default()
        };
        let (ctx, mt) = normalize_model_limits(
            m.get("context_length")
                .and_then(|x| x.as_i64())
                .unwrap_or(0),
            m.get("max_tokens").and_then(|x| x.as_i64()).unwrap_or(0),
        );
        models.push(json!({
            "id": id,
            "name": m.get("name").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "base_url": m.get("base_url").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "api_key": stored_key,
            "model": m.get("model").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "vision": m.get("vision").and_then(|x| x.as_bool()).unwrap_or(false),
            "reasoning": m.get("reasoning").and_then(|x| x.as_bool()).unwrap_or(false),
            "reasoning_effort": m.get("reasoning_effort").and_then(|x| x.as_str()).unwrap_or(""),
            "reasoning_model": m.get("reasoning_model").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "context_length": ctx,
            "max_tokens": mt,
            "rate_limit": m.get("rate_limit").and_then(|x| x.as_i64()).unwrap_or(0).max(0),
            "concurrency": m.get("concurrency").and_then(|x| x.as_i64()).unwrap_or(1).max(1),
        }));
    }

    let current_id = {
        let want = s(req, "current_id");
        let want = want.trim();
        let hit = models
            .iter()
            .find(|m| m.get("id").and_then(|x| x.as_str()) == Some(want));
        hit.map(|m| {
            m.get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        })
        .unwrap_or_default()
    };
    let models_json = serde_json::to_string(&Value::Array(models)).unwrap_or_default();
    let timeout = {
        let t = i(req, "timeout");
        if t <= 0 {
            60
        } else {
            t
        }
    };

    let sec = cfg.entry("AI".to_string()).or_default();
    sec.insert("启用".to_string(), b(req, "open").to_string());
    sec.insert("模型列表".to_string(), models_json);
    sec.insert("当前模型".to_string(), current_id);
    sec.insert("超时".to_string(), timeout.to_string());
    sec.insert(
        "代码补全".to_string(),
        b(req, "inline_complete").to_string(),
    );
    if let Some(v) = req.data.get("approval_mode").and_then(|x| x.as_str()) {
        sec.insert("审批模式".to_string(), normalize_approval_mode(v));
    }
    if let Some(v) = req.data.get("auto_continue").and_then(|x| x.as_bool()) {
        sec.insert("自动继续".to_string(), v.to_string());
    }
    if let Some(v) = req.data.get("auto_continue_max").and_then(|x| x.as_i64()) {
        sec.insert("自动继续次数".to_string(), v.max(0).to_string());
    }
    if let Some(v) = req.data.get("default_agent_id").and_then(|x| x.as_str()) {
        sec.insert("默认智能体".to_string(), v.trim().to_string());
    }
    // 清理旧版单模型键，避免与模型列表重复。
    for k in [
        "接口地址",
        "密钥",
        "模型",
        "思考模式",
        "推理强度",
        "推理模型",
        "系统提示",
    ] {
        sec.remove(k);
    }

    match save_config(&cfg) {
        Ok(()) => ok(json!({})),
        Err(_) => err("保存系统配置失败"),
    }
}

// ===================== 背景 =====================

fn bg_path() -> PathBuf {
    data_dir().join("opui_bg.json")
}

fn handle_bg(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "get_bg" => {
            // 存储选择：本实现用独立 JSON 文件
            // `<NebulaData>/opui_bg.json`（仅面板背景一项，无需 DB；同为进程外持久化，语义等价）。
            let empty = json!({
                "light": { "type": "", "data": "", "color": "" },
                "dark": { "type": "", "data": "", "color": "" },
            });
            match std::fs::read_to_string(bg_path()) {
                Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                    Ok(v) => ApiResponse::ok(v),
                    Err(_) => ApiResponse::ok(empty),
                },
                Err(_) => ApiResponse::ok(empty),
            }
        }
        "save_bg" => {
            let light = req.data.get("light").cloned().unwrap_or(Value::Null);
            let dark = req.data.get("dark").cloned().unwrap_or(Value::Null);
            let body = json!({ "light": light, "dark": dark });
            if let Some(dir) = bg_path().parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            match std::fs::write(bg_path(), body.to_string()) {
                Ok(()) => ok(json!({})),
                Err(_) => err("save failed"),
            }
        }
        _ => err(format!("invalid type: {}", req.type_name)),
    }
}

// ===================== 终端会话（PTY） =====================
// Android 停用：`portable-pty` 依赖的 `termios` 不支持 android（见 `handle_terminal` 桩）。

#[cfg(not(target_os = "android"))]
struct TerminalSession {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    output: Arc<Mutex<Vec<u8>>>,
}

#[cfg(not(target_os = "android"))]
static TERMINALS: Lazy<Mutex<HashMap<String, TerminalSession>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

// ---------- Android：终端经 Termux 执行（无进程内 PTY） ----------
//
// 会话协议与桌面一致（create/write/read/resize/close），但「执行」落到宿主注入的
// `终端执行`（Kotlin → Termux RUN_COMMAND）。前端逐键写入，遇换行即执行一条命令。

/// Android 终端会话：待回显输出 + 尚未提交的输入行。
#[cfg(target_os = "android")]
#[derive(Default)]
struct TermuxSession {
    out: Vec<u8>,
    line: String,
}

#[cfg(target_os = "android")]
static TERMUX_SESSIONS: Lazy<Mutex<HashMap<String, TermuxSession>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// 经宿主注入的 `终端执行` 运行一条命令并取回输出。
#[cfg(target_os = "android")]
fn termux_run(command: &str) -> String {
    use nebula_engine::value::Value;
    match nebula_engine::funcs::call_func(
        "终端执行",
        vec![
            Value::Str("终端执行".to_string()),
            Value::Str(command.to_string()),
        ],
    ) {
        Some(Ok(Value::Str(s))) => s,
        Some(Ok(other)) => format!("{:?}", other),
        Some(Err(e)) => e.to_string(),
        None => {
            "Android 终端需通过 Termux 执行：请安装 Termux 并开启 allow-external-apps".to_string()
        }
    }
}

#[cfg(target_os = "android")]
fn handle_terminal(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "terminal_create" => {
            let id = uuid::Uuid::new_v4().to_string();
            TERMUX_SESSIONS
                .lock()
                .unwrap()
                .insert(id.clone(), TermuxSession::default());
            ApiResponse::ok(json!({ "status": "ok", "id": id }))
        }
        "terminal_write" => {
            let id = s(req, "id");
            let data = s(req, "data");

            // 1) 先取出本次提交的命令行（不持锁，避免执行期间阻塞 terminal_read）。
            let mut commands: Vec<String> = Vec::new();
            {
                let mut map = TERMUX_SESSIONS.lock().unwrap();
                let Some(sess) = map.get_mut(&id) else {
                    return err("会话不存在");
                };
                for ch in data.chars() {
                    match ch {
                        '\r' => {}
                        '\n' => {
                            let line = std::mem::take(&mut sess.line);
                            if !line.trim().is_empty() {
                                commands.push(line);
                            }
                        }
                        '\u{8}' | '\u{7f}' => {
                            sess.line.pop();
                        }
                        c => sess.line.push(c),
                    }
                }
            }

            // 2) 逐条执行（经 Termux）并把「命令 + 输出」写回缓冲。
            for line in commands {
                let out = termux_run(&line);
                let mut map = TERMUX_SESSIONS.lock().unwrap();
                if let Some(sess) = map.get_mut(&id) {
                    sess.out
                        .extend_from_slice(format!("$ {}\r\n", line).as_bytes());
                    sess.out.extend_from_slice(out.as_bytes());
                    if !out.ends_with('\n') {
                        sess.out.extend_from_slice(b"\r\n");
                    }
                }
            }
            ok(json!({}))
        }
        "terminal_read" => {
            let id = s(req, "id");
            let mut map = TERMUX_SESSIONS.lock().unwrap();
            match map.get_mut(&id) {
                Some(sess) => {
                    let bytes = std::mem::take(&mut sess.out);
                    ApiResponse::ok(
                        json!({ "output": String::from_utf8_lossy(&bytes).to_string() }),
                    )
                }
                None => err("会话不存在"),
            }
        }
        "terminal_resize" => ok(json!({})),
        "terminal_close" => {
            let id = s(req, "id");
            TERMUX_SESSIONS.lock().unwrap().remove(&id);
            ok(json!({}))
        }
        _ => err(format!("invalid type: {}", req.type_name)),
    }
}

#[cfg(not(target_os = "android"))]
fn handle_terminal(req: &ApiRequest) -> ApiResponse {
    match req.type_name.as_str() {
        "terminal_create" => terminal_create(req),
        "terminal_write" => terminal_write(req),
        "terminal_read" => terminal_read(req),
        "terminal_resize" => terminal_resize(req),
        "terminal_close" => terminal_close(req),
        _ => err(format!("invalid type: {}", req.type_name)),
    }
}

#[cfg(not(target_os = "android"))]
fn terminal_create(req: &ApiRequest) -> ApiResponse {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};

    let rows = {
        let v = i(req, "rows");
        if v <= 0 {
            24
        } else {
            v.min(1000) as u16
        }
    };
    let cols = {
        let v = i(req, "cols");
        if v <= 0 {
            80
        } else {
            v.min(1000) as u16
        }
    };

    let pty_system = native_pty_system();
    let pair = match pty_system.openpty(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }) {
        Ok(p) => p,
        Err(e) => return err(format!("终端创建失败：{e}")),
    };
    let portable_pty::PtyPair { master, slave } = pair;

    let cmd = if cfg!(windows) {
        CommandBuilder::new("cmd.exe")
    } else {
        CommandBuilder::new("sh")
    };
    let child = match slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => return err(format!("终端进程启动失败：{e}")),
    };
    drop(slave);

    let mut reader = match master.try_clone_reader() {
        Ok(r) => r,
        Err(e) => return err(format!("终端读取失败：{e}")),
    };
    let writer = match master.take_writer() {
        Ok(w) => w,
        Err(e) => return err(format!("终端写入句柄获取失败：{e}")),
    };

    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let out_clone = output.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out_clone.lock().unwrap().extend_from_slice(&buf[..n]),
            }
        }
    });

    let id = uuid::Uuid::new_v4().to_string();
    TERMINALS.lock().unwrap().insert(
        id.clone(),
        TerminalSession {
            master,
            writer,
            child,
            output,
        },
    );
    ApiResponse::ok(json!({ "status": "ok", "id": id }))
}

#[cfg(not(target_os = "android"))]
fn terminal_write(req: &ApiRequest) -> ApiResponse {
    let id = s(req, "id");
    let data = s(req, "data");
    let mut map = TERMINALS.lock().unwrap();
    match map.get_mut(&id) {
        Some(sess) => {
            if sess.writer.write_all(data.as_bytes()).is_err() || sess.writer.flush().is_err() {
                return err("终端写入失败");
            }
            ok(json!({}))
        }
        None => err("会话不存在"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_saved_values() {
        assert_eq!(unescape_value(r#"[{\"id\":\"a\"}]"#), r#"[{"id":"a"}]"#);
        assert_eq!(unescape_value(r"C:\\path\\x"), r"C:\path\x");
        assert_eq!(unescape_value("plain"), "plain");
    }

    #[test]
    fn load_config_restores_escaped_json() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_sys_test_{}_{}",
            std::process::id(),
            chrono::Local::now().timestamp_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.yaml");
        std::fs::write(
            &path,
            "AI:\n    模型列表: \"[{\\\"id\\\":\\\"m1\\\",\\\"model\\\":\\\"glm-4-flash\\\"}]\"\n    启用: \"true\"\n",
        )
        .unwrap();
        let cfg = load_config(&path);
        let ai = cfg.get("AI").expect("AI section");
        assert_eq!(ai.get("启用").map(|s| s.as_str()), Some("true"));
        let models = ai.get("模型列表").expect("模型列表");
        let v: Value = serde_json::from_str(models).expect("JSON 应可解析");
        assert_eq!(v[0]["model"], json!("glm-4-flash"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(not(target_os = "android"))]
fn terminal_read(req: &ApiRequest) -> ApiResponse {
    let id = s(req, "id");
    let mut map = TERMINALS.lock().unwrap();
    match map.get_mut(&id) {
        Some(sess) => {
            let bytes = {
                let mut buf = sess.output.lock().unwrap();
                std::mem::take(&mut *buf)
            };
            let text = String::from_utf8_lossy(&bytes).to_string();
            ApiResponse::ok(json!({ "output": text }))
        }
        None => err("会话不存在"),
    }
}

#[cfg(not(target_os = "android"))]
fn terminal_resize(req: &ApiRequest) -> ApiResponse {
    use portable_pty::PtySize;
    let id = s(req, "id");
    let rows = i(req, "rows").max(1).min(1000) as u16;
    let cols = i(req, "cols").max(1).min(1000) as u16;
    let map = TERMINALS.lock().unwrap();
    match map.get(&id) {
        Some(sess) => match sess.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            Ok(()) => ok(json!({})),
            Err(e) => err(format!("终端调整大小失败：{e}")),
        },
        None => err("会话不存在"),
    }
}

#[cfg(not(target_os = "android"))]
fn terminal_close(req: &ApiRequest) -> ApiResponse {
    let id = s(req, "id");
    let removed = TERMINALS.lock().unwrap().remove(&id);
    match removed {
        Some(mut sess) => {
            let _ = sess.child.kill();
            ok(json!({}))
        }
        None => err("会话不存在"),
    }
}
