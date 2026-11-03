//! 进程级通用原语：全局键值、系统状态、审计、词库格式化、快捷登录码。
//!
//! 这些函数都是「与具体业务无关」的通用能力：任何库（管理面板、运维脚本、外部集成）
//! 都能用它们读写进程级状态，而不是把面板功能硬编码进引擎。

use std::sync::OnceLock;
use std::time::Instant;

use crate::builtins::reg;
use crate::error::EngineError;
use crate::value::Value;

/// 全局键值：读（不存在返回空串）。
fn global_get(key: &str) -> Value {
    crate::globaldb::get(key).unwrap_or(Value::Str(String::new()))
}

pub fn register() {
    // 全局键值存储：进程级共享，落在 <数据目录>/database/data.db 的 fs_files 表。
    // 值是任意词库值，需要文本时用 `$变量文本` 或 `$JSON解析` 转换。
    reg("全局读", 1, false, |d| {
        let key = d.inputs.string(1);
        if key.trim().is_empty() {
            return Err(EngineError::new("全局读：键不能为空"));
        }
        Ok(global_get(key.trim()))
    });

    reg("全局写", 2, false, |d| {
        let key = d.inputs.string(1).trim().to_string();
        if key.is_empty() {
            return Err(EngineError::new("全局写：键不能为空"));
        }
        let v = d.inputs.get_cloned(2);
        crate::globaldb::set(&key, v).map_err(EngineError::new)?;
        Ok(Value::Str(String::new()))
    });

    reg("全局删", 1, false, |d| {
        let key = d.inputs.string(1).trim().to_string();
        if key.is_empty() {
            return Err(EngineError::new("全局删：键不能为空"));
        }
        crate::globaldb::delete(&key).map_err(EngineError::new)?;
        Ok(Value::Str(String::new()))
    });

    // 全局键：列出键名（JSON 数组文本）；可选前缀过滤，如 `$全局键 block_view/$`。
    reg("全局键", 1, false, |d| {
        let prefix = d.inputs.string(1);
        let keys = crate::globaldb::keys(prefix.trim());
        Ok(Value::Str(
            serde_json::to_string(&keys).unwrap_or_else(|_| "[]".to_string()),
        ))
    });

    // 内存键值：进程内共享、不落盘，进程退出即丢。
    // 适合「本次运行期间已解锁」「临时计数」这类不该写进磁盘的状态。
    reg("内存读", 1, false, |d| {
        let key = d.inputs.string(1);
        if key.is_empty() {
            return Err(EngineError::new("内存读：键不能为空"));
        }
        Ok(memory_get(&key).unwrap_or(Value::Str(String::new())))
    });

    reg("内存写", 2, false, |d| {
        let key = d.inputs.string(1);
        if key.is_empty() {
            return Err(EngineError::new("内存写：键不能为空"));
        }
        memory_insert(key, d.inputs.get_cloned(2));
        Ok(Value::Str(String::new()))
    });

    reg("内存删", 1, false, |d| {
        let key = d.inputs.string(1);
        if key.is_empty() {
            return Err(EngineError::new("内存删：键不能为空"));
        }
        memory_remove(&key);
        Ok(Value::Str(String::new()))
    });

    // SHA256：返回小写十六进制。文件锁口令哈希沿用这套算法，换算法会让旧锁打不开。
    reg("SHA256", 1, false, |d| {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(d.inputs.string(1).as_bytes());
        Ok(Value::Str(
            digest.iter().map(|b| format!("{b:02x}")).collect(),
        ))
    });

    // 词库信息：读词库头部 [函数]词库信息 的键值，返回 JSON 对象文本（读不到返回 {}）。
    reg("词库信息", 1, false, |d| {
        let rel = d.inputs.string(1);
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
        for (name, rule) in crate::funcs::list_funcs() {
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({
                "name": name,
                "no_arg": rule == "0",
                "rule": rule,
            }));
        }
        for (name, rule) in crate::imports::auto_import_funcs() {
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
        Ok(Value::Str(crate::format::format_dic(&d.inputs.string(1))))
    });

    // 网页词库（.wn）格式化：与 .n 是两套排版规则，按扩展名分开调用。
    reg("格式化网页词库", 1, false, |d| {
        Ok(Value::Str(crate::format::format_web_dic(
            &d.inputs.string(1),
        )))
    });

    // 审计：追加一条结构化审计记录；未配置审计文件时静默成功。
    // 附加信息用 JSON 对象文本传入（值统一按字符串记录）。
    reg("审计记录", 4, false, |d| {
        let event = d.inputs.string(1);
        let outcome = d.inputs.string(2);
        let actor = d.inputs.string(3);
        let extra = d.inputs.string(4);
        let mut fields: Vec<(String, String)> = Vec::new();
        if !extra.trim().is_empty() {
            if let Ok(serde_json::Value::Object(m)) = serde_json::from_str(&extra) {
                for (k, v) in m {
                    let text = match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    fields.push((k, text));
                }
            }
        }
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        crate::audit::record(&event, &outcome, &actor, &refs)
            .map_err(|e| EngineError::new(format!("审计记录失败：{e}")))?;
        Ok(Value::Str(String::new()))
    });

    // 快捷登录码：读取当前值（未生成时为空串）。
    reg("快捷登录码", 0, false, |_d| {
        Ok(Value::Str(crate::httpd::quick_token()))
    });

    // 设置快捷登录码：空串表示作废并重新生成，返回新的明文。
    reg("设置快捷登录码", 1, false, |d| {
        let v = d.inputs.string(1);
        if v.trim().is_empty() {
            crate::httpd::set_quick_token("");
            return Ok(Value::Str(crate::httpd::ensure_quick_token()));
        }
        crate::httpd::set_quick_token(v.trim());
        Ok(Value::Str(v.trim().to_string()))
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

/// 内存键值表：进程内共享，不落盘。
fn memory_map() -> &'static std::sync::Mutex<std::collections::HashMap<String, Value>> {
    static M: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Value>>> = OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn memory_get(key: &str) -> Option<Value> {
    memory_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
}

fn memory_insert(key: String, v: Value) {
    memory_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, v);
}

fn memory_remove(key: &str) {
    memory_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

/// 相对路径按数据目录解析（与 `$读文件` 等文件类内置一致）。
fn resolve_app_path(p: &str) -> std::path::PathBuf {
    let p = p.trim();
    let pb = std::path::PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        crate::layout::app_dir_path().join(pb)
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
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);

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

    json!({
        "cpu": cpu,
        "mem": mem,
        "disk": disk,
        "disk_io": { "read_rate": 0.0, "write_rate": 0.0, "percent": 0.0 },
        "host": host,
        "overall_load": round1(0.5 * cpu_percent + 0.3 * mem_percent),
        "cpu_temp": 0,
        "app_mount": crate::layout::app_dir_path().to_string_lossy(),
        "run_time": start.elapsed().as_secs() as i64,
        "time": now_secs(),
    })
}
