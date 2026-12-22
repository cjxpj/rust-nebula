//! 进程级通用原语：系统状态、词库格式化。
//!
//! 这些函数都是「与具体业务无关」的通用能力：任何库（管理面板、运维脚本、外部集成）
//! 都能用它们读写进程级状态，而不是把面板功能硬编码进引擎。

use std::sync::OnceLock;
use std::time::Instant;

use crate::builtins::reg;
use crate::runtime::core::value::Value;

#[cfg(not(target_arch = "wasm32"))]
static START: OnceLock<Instant> = OnceLock::new();
#[cfg(not(target_arch = "wasm32"))]
static START_TS: OnceLock<i64> = OnceLock::new();

/// 记录引擎启动锚点：由 `crate::init` 调用，运行时长与启动时间戳从这里起算。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn mark_start() {
    START.get_or_init(Instant::now);
    let secs = now_secs();
    START_TS.get_or_init(|| secs);
}

pub fn register() {
    // 库已加载：库入口 [f]初始化 已执行（启动词库 $引入 或按库管理勾选自启动加载）时返回 true。
    // 只查运行期状态，不读磁盘、不触发加载；库不存在或尚未加载返回 false。
    reg("库已加载", 1, false, |d| {
        let name = d.inputs.string(1);
        Ok(Value::Bool(
            !name.trim().is_empty()
                && crate::runtime::dict::runner::lib_entry_initialized(name.trim()),
        ))
    });

    // 库已启用：库管理里勾选了自启动（缺省读 nebula.ini 的 自启动），下次启动会被引擎加载。
    // 只读配置，不触发加载；用于面板在库尚未加载完时也能稳定生成左侧菜单。
    reg("库已启用", 1, false, |d| {
        let name = d.inputs.string(1);
        Ok(Value::Bool(
            !name.trim().is_empty() && crate::runtime::dict::lib_boot::lib_enabled(name.trim()),
        ))
    });

    // 回收库：运行期按库名关闭并自动完全回收该库登记的事件、路由、函数、扩展、缓存等。
    // 加载库用运行期 `$引入 <库名>$`（与启动时自启动加载同一套库初始化语义）。
    // 失败写引擎日志并返回 false。管理面板由引擎固定持有，拒绝回收。
    reg("回收库", 1, false, |d| {
        let name = d.inputs.string(1);
        match crate::runtime::dict::lib_boot::unload_library(&name) {
            Ok(()) => Ok(Value::Bool(true)),
            Err(e) => {
                eprintln!("[插件] 回收库 {} 失败：{}", name.trim(), e.message);
                Ok(Value::Bool(false))
            }
        }
    });

    // SHA256：返回小写十六进制摘要，用于通用校验/缓存键，不用于口令存储；口令请用 $密码哈希$。
    reg("SHA256", 1, false, |d| {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(d.inputs.string(1).as_bytes());
        Ok(Value::Str(
            digest.iter().map(|b| format!("{b:02x}")).collect(),
        ))
    });

    // 程序参数：进程 argv（去掉可执行文件路径）的 JSON 数组。
    // 扩展被宿主启动时会追加 --nebula-plugin-port 等参数，词库靠它知道自己该监听哪里。
    reg("程序参数", 0, false, |_d| {
        let args: Vec<String> = std::env::args().skip(1).collect();
        Ok(Value::Str(serde_json::json!(args).to_string()))
    });

    // 读参数：按 `--名称 值` / `--名称=值` 取一个参数值，找不到返回空串。
    // 名称可以写 `--nebula-plugin-port`，也可以写 `nebula-plugin-port`（自动补前缀）。
    reg("读参数", 1, false, |d| {
        let raw = d.inputs.string(1);
        let want = raw.trim().to_string();
        if want.is_empty() {
            return Ok(Value::Str(String::new()));
        }
        let bare = want.trim_start_matches('-').to_string();
        let dashed = format!("--{bare}");
        let single = format!("-{bare}");
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut out = String::new();
        for i in 0..args.len() {
            let a = args[i].trim();
            if a == want || a == dashed || a == single {
                if i + 1 < args.len() {
                    out = args[i + 1].clone();
                }
                break;
            }
            if let Some(v) = a.strip_prefix(&dashed).and_then(|r| r.strip_prefix('=')) {
                out = v.to_string();
                break;
            }
        }
        Ok(Value::Str(out))
    });

    // 词库信息：读词库头部 [函数]词库信息 的键值，返回 JSON 对象文本（读不到返回 {}）。
    reg("词库信息", 1, false, |d| {
        let rel = crate::builtins::expand_at_path(&d.inputs.string(1));
        let path = resolve_app_path(&rel);
        let json = match crate::NebulaDic::from_file(&path.to_string_lossy()) {
            Ok(dic) => dic
                .read_info_all()
                .unwrap_or_else(|_| serde_json::json!({})),
            Err(_) => serde_json::json!({}),
        };
        Ok(Value::Str(json.to_string()))
    });

    // 函数签名：列出内置函数与自动引入函数，返回 [{name,no_arg,rule}]（面板命令补全用）。
    reg("函数签名", 0, false, |_d| {
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<serde_json::Value> = Vec::new();
        for (name, rule) in crate::builtins::list_funcs() {
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({
                "name": name,
                "no_arg": rule == "0",
                "rule": rule,
            }));
        }
        for (name, rule) in crate::runtime::dict::imports::auto_import_funcs() {
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({
                "name": name,
                "no_arg": rule == "0",
                "rule": rule,
            }));
        }
        Ok(Value::Str(
            serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string()),
        ))
    });

    // 词库格式化：与编辑器「格式化」按钮同一套缩进算法。
    reg("格式化词库", 1, false, |d| {
        Ok(Value::Str(crate::toolkit::format::format_dic(&d.inputs.string(1))))
    });

    // 网页词库（.wn）格式化：与 .n 是两套排版规则，按扩展名分开调用。
    reg("格式化网页词库", 1, false, |d| {
        Ok(Value::Str(crate::toolkit::format::format_web_dic(
            &d.inputs.string(1),
        )))
    });

    #[cfg(not(target_arch = "wasm32"))]
    reg("系统状态", 0, false, |_d| {
        Ok(Value::Str(collect_sys_status().to_string()))
    });

    #[cfg(target_arch = "wasm32")]
    reg("系统状态", 0, false, |_d| {
        Ok(Value::Str("{}".to_string()))
    });
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 相对路径按数据目录解析（与 `$读文件` 等文件类内置一致）。
fn resolve_app_path(p: &str) -> std::path::PathBuf {
    let p = p.trim();
    let pb = std::path::PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        crate::base::paths::app_dir_path().join(pb)
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 系统状态：CPU / 内存 / 磁盘 / 主机 / 运行时长，字段名与管理面板前端约定一致。
#[cfg(not(target_arch = "wasm32"))]
fn collect_sys_status() -> serde_json::Value {
    use serde_json::json;
    let start = START.get_or_init(Instant::now);
    let start_ts = *START_TS.get_or_init(now_secs);
    let run_time = start.elapsed().as_secs() as i64;

    // 磁盘 IO 只统计星云数据目录所在的那块盘，与前端 app_mount 同一基准。
    // 首次调用在 CPU 采样前建立该盘的基线，等睡眠结束后再取一次得到速率。
    let app_dir = crate::base::paths::app_dir_path();
    let io_early = super::disk_io::sample_for(&app_dir);
    let mut sys = sysinfo::System::new();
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
    let mut cpu = json!({ "percent": round1(cpu_percent), "cores": cores });
    if !model.is_empty() {
        cpu["model"] = json!(model);
    }

    sys.refresh_memory();
    let total = sys.total_memory();
    let used = sys.used_memory();
    let free = sys.free_memory();
    let mem_percent = if total > 0 {
        used as f64 / total as f64 * 100.0
    } else {
        0.0
    };
    let mem = json!({
        "total": total,
        "used": used,
        "free": free,
        "percent": round1(mem_percent),
    });

    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut disk = Vec::new();
    for d in disks.list() {
        let total = d.total_space();
        let free = d.available_space();
        let used = total.saturating_sub(free);
        let percent = if total > 0 {
            used as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        disk.push(json!({
            "mount": d.mount_point().to_string_lossy(),
            "fs_type": d.file_system().to_string_lossy(),
            "total": total,
            "used": used,
            "free": free,
            "percent": round1(percent),
        }));
    }

    let hostname = sysinfo::System::host_name().unwrap_or_default();
    let os = sysinfo::System::name().unwrap_or_default();
    let platform = format!(
        "{} {}",
        os,
        sysinfo::System::os_version().unwrap_or_default()
    )
    .trim()
    .to_string();
    let arch = sysinfo::System::cpu_arch().unwrap_or_else(|| std::env::consts::ARCH.to_string());
    let host = json!({
        "hostname": hostname,
        "os": os,
        "platform": platform,
        "arch": arch,
        "uptime": sysinfo::System::uptime(),
    });

    let io = io_early
        .or_else(|| super::disk_io::sample_for(&app_dir))
        .unwrap_or_default();
    let disk_io = json!({
        "read_rate": round2(io.read_kbps),
        "write_rate": round2(io.write_kbps),
        "percent": round1(io.percent),
    });

    json!({
        "cpu": cpu,
        "mem": mem,
        "disk": disk,
        "disk_io": disk_io,
        "host": host,
        "overall_load": round1(0.5 * cpu_percent + 0.3 * mem_percent + 0.2 * io.percent),
        "cpu_temp": 0,
        "app_mount": app_dir.to_string_lossy(),
        "run_time": run_time,
        "start_ts": start_ts,
        "time": now_secs(),
    })
}
