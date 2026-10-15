//! 云湖机器人配置读取（`private/system/config.yaml` 的 `云湖` 节）。
//!
//! 内置覆盖扁平「节 → 键 → 值」结构的最小 YAML 读取，与 `builtins/config.rs` 语义一致。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub const CONFIG_PATH: &str = "private/system/config.yaml";

/// 应用主目录：环境变量 `NEBULA_APP_DIR` 优先，否则当前工作目录。
pub fn app_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NEBULA_APP_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn config_path() -> PathBuf {
    app_dir().join(CONFIG_PATH)
}

/// 配置文件「签名」（修改时间 + 长度），用于热重载变更检测；文件不存在返回 0。
pub fn config_signature() -> u64 {
    match fs::metadata(config_path()) {
        Ok(m) => {
            let len = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            mtime.wrapping_mul(1_000_003).wrapping_add(len)
        }
        Err(_) => 0,
    }
}

/// 云湖对接配置。
#[derive(Debug, Clone, Default)]
pub struct YunHuConfig {
    /// 是否开启
    pub open: bool,
    /// 词库路径（单文件，如 `private/bot/yunhu/dic.n`）
    pub dic: String,
    /// 访问路径（配置中不含前导 `/`，如 `yunhu-bot`）
    pub path: String,
    /// 密钥（发送消息接口 token）
    pub secret: String,
    /// 调试打印。
    pub debug: bool,
}

impl YunHuConfig {
    /// 回调入口路径（`"/" + 访问路径`）。
    pub fn addr(&self) -> String {
        let p = self.path.trim().trim_start_matches('/');
        if p.is_empty() {
            String::new()
        } else {
            format!("/{}", p)
        }
    }

    /// 是否已配置发送密钥。
    pub fn has_secret(&self) -> bool {
        !self.secret.trim().is_empty()
    }

    /// 启动前配置校验：返回「问题」列表（空表示通过）。
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.open {
            return problems;
        }
        if self.addr().is_empty() {
            problems.push("未配置 访问路径，已回退为 /yunhu（请在云湖开放平台填写同地址）".to_string());
        }
        if !self.has_secret() {
            problems.push("缺少 密钥（云湖发送消息接口 token），将无法回发消息".to_string());
        }
        if self.dic.trim().is_empty() {
            problems.push("缺少 词库 路径，收到消息后不会执行任何词库".to_string());
        }
        problems
    }
}

fn parse_scalar(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

/// 读取指定节的「键 → 值」映射（值均为字符串）。
fn read_section(section: &str) -> HashMap<String, String> {
    let text = match fs::read_to_string(config_path()) {
        Ok(t) => t,
        Err(_) => return HashMap::new(),
    };
    let mut out: HashMap<String, String> = HashMap::new();
    let mut cur: Option<String> = None;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            match trimmed.find(':') {
                Some(colon) => cur = Some(trimmed[..colon].trim().to_string()),
                None => cur = None,
            }
            continue;
        }
        if let Some(sec) = &cur {
            if sec == section {
                if let Some(colon) = trimmed.find(':') {
                    let k = trimmed[..colon].trim().to_string();
                    let v = parse_scalar(&trimmed[colon + 1..]);
                    out.insert(k, v);
                }
            }
        }
    }
    out
}

fn parse_bool(s: &str, def: bool) -> bool {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "on" => true,
        "0" | "false" | "f" | "no" | "off" => false,
        _ => def,
    }
}

/// 读取 `云湖` 节配置。
pub fn load() -> YunHuConfig {
    let m = read_section("云湖");
    YunHuConfig {
        open: parse_bool(m.get("启用").map(String::as_str).unwrap_or(""), false),
        dic: m.get("词库").cloned().unwrap_or_default(),
        path: m.get("访问路径").cloned().unwrap_or_default(),
        secret: m.get("密钥").cloned().unwrap_or_default(),
        debug: parse_bool(m.get("调试打印").map(String::as_str).unwrap_or(""), false),
    }
}
