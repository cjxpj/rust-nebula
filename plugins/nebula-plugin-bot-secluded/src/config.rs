//! Secluded 机器人配置读取
//! （`private/system/config.yaml` 的 `Secluded` 节）。
//!
//! 内置覆盖扁平「节 → 键 → 值」结构的最小 YAML 读取。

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

/// Secluded 对接配置。
#[derive(Debug, Clone, Default)]
pub struct SecludedConfig {
    /// 是否开启
    pub open: bool,
    /// 词库目录（内含 `dic/` 子目录）
    pub dic: String,
    /// WebSocket 对接地址
    pub address: String,
    /// 令牌
    pub token: String,
    /// 调试打印
    pub debug: bool,
}

impl SecludedConfig {
    /// 是否已配置对接地址。
    pub fn has_address(&self) -> bool {
        !self.address.trim().is_empty()
    }
    /// 是否已配置令牌。
    pub fn has_token(&self) -> bool {
        !self.token.trim().is_empty()
    }

    /// 启动前配置校验：返回「问题」列表（空表示通过）。
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.open {
            return problems;
        }
        if !self.has_address() {
            problems.push("缺少 对接地址（ws://或 wss://），无法建立连接".to_string());
        }
        if !self.has_token() {
            problems.push("缺少 令牌，鉴权（Authorization: Bearer）可能被服务端拒绝".to_string());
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
            cur = trimmed
                .find(':')
                .map(|c| trimmed[..c].trim().to_string());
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

/// 读取 `Secluded` 节配置。
pub fn load() -> SecludedConfig {
    let m = read_section("Secluded");
    SecludedConfig {
        open: parse_bool(m.get("启用").map(String::as_str).unwrap_or(""), false),
        dic: m.get("词库").cloned().unwrap_or_default(),
        address: m.get("对接地址").cloned().unwrap_or_default(),
        token: m.get("令牌").cloned().unwrap_or_default(),
        debug: parse_bool(m.get("调试打印").map(String::as_str).unwrap_or(""), false),
    }
}
