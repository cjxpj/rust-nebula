//! `private/system/config.yaml` 的最小读写。
//!
//! 只处理本项目实际使用的两层结构：顶层「节名」（`QQ`、`QQ2`、`NapCat` …）下挂一层
//! `键: 值`。用 `serde_yaml` 解析/序列化，保留节的顺序（`serde_yaml::Mapping` 有序）。

use std::fs;
use std::path::PathBuf;

use serde_yaml::{Mapping, Value as Yaml};

/// 配置文件的相对路径（相对进程工作目录）。
pub const CONFIG_PATH: &str = "private/system/config.yaml";

fn config_path() -> PathBuf {
    PathBuf::from(CONFIG_PATH)
}

/// 读取整份配置；文件不存在或解析失败时返回空映射。
pub fn load_root() -> Yaml {
    match fs::read_to_string(config_path()) {
        Ok(text) => serde_yaml::from_str::<Yaml>(&text).unwrap_or(Yaml::Mapping(Mapping::new())),
        Err(_) => Yaml::Mapping(Mapping::new()),
    }
}

/// 写回整份配置（自动建目录）。
pub fn save_root(root: &Yaml) -> std::io::Result<()> {
    if let Some(parent) = config_path().parent() {
        let _ = fs::create_dir_all(parent);
    }
    let text = serde_yaml::to_string(root).unwrap_or_default();
    fs::write(config_path(), text)
}

// ===================== 取值辅助 =====================

fn section<'a>(root: &'a Yaml, name: &str) -> Option<&'a Mapping> {
    root.get(name).and_then(|v| v.as_mapping())
}

fn yaml_str(m: &Mapping, key: &str) -> String {
    m.get(Yaml::String(key.to_string()))
        .and_then(|v| match v {
            Yaml::String(s) => Some(s.clone()),
            Yaml::Number(n) => Some(n.to_string()),
            Yaml::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn yaml_bool(m: &Mapping, key: &str, def: bool) -> bool {
    match m.get(Yaml::String(key.to_string())) {
        Some(Yaml::Bool(b)) => *b,
        Some(Yaml::String(s)) => s == "true" || s == "1",
        _ => def,
    }
}

fn yaml_int(m: &Mapping, key: &str, def: i64) -> i64 {
    match m.get(Yaml::String(key.to_string())) {
        Some(Yaml::Number(n)) => n.as_i64().unwrap_or(def),
        Some(Yaml::String(s)) => s.parse().unwrap_or(def),
        _ => def,
    }
}

/// 判断节名是否为 QQ 机器人（`QQ`、`QQ2` …）。
pub fn is_qq_section(name: &str) -> bool {
    name == "QQ" || (name.starts_with("QQ") && name.len() > 2 && name[2..].chars().all(|c| c.is_ascii_digit()))
}

/// QQ 节的序号：`QQ` → 0，`QQ2` → 2。
pub fn qq_section_num(name: &str) -> Option<i64> {
    if name == "QQ" {
        Some(0)
    } else {
        name.strip_prefix("QQ").and_then(|r| r.parse::<i64>().ok())
    }
}

// ===================== QQ 配置 =====================

/// 一个 QQ 机器人账号配置。
#[derive(Clone, Debug, Default)]
pub struct QqCfg {
    /// 节名（`QQ`、`QQ2` …）。
    pub section: String,
    pub open: bool,
    /// 词库账号目录（相对工作目录，如 `private/bot/qq`）。
    pub dic: String,
    /// 回调访问路径（如 `qq-bot`）。
    pub path: String,
    pub appid: String,
    pub secret: String,
    /// 全量消息艾特兼容。
    pub at_compat: bool,
    /// 过滤开头斜杠指令前缀。
    pub filter_slash: bool,
    pub debug: bool,
    /// 是否启用 WebSocket 长连接（否则走 HTTP 回调）。
    pub ws: bool,
    /// 自定义订阅意图码（0 表示用默认探针）。
    pub ws_intents: i64,
    pub remark: String,
    /// 自定义 `robot` 变量值（union_openid 取不到时使用）。
    pub robot: String,
    /// 单文件模式：仅执行该词库文件（沙箱测试用，空则遍历 `词库/dic` 目录）。
    pub dic_file: String,
}

impl QqCfg {
    /// 账号词库目录（拼接词库子目录 `dic`）。
    pub fn dic_dir(&self) -> String {
        format!("{}/dic", self.dic.trim_end_matches(['/', '\\']))
    }

    /// 启动前校验，返回全部问题（中文，逐条可用于日志）。
    ///
    /// 只在「启用」时校验；缺少必要字段不会 panic，交由上层打日志并跳过建连。
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        if !self.open {
            return errs;
        }
        if self.appid.trim().is_empty() {
            errs.push(format!("[{}] 缺少 APPID（QQ 开放平台机器人 ID）", self.section));
        }
        if self.secret.trim().is_empty() {
            errs.push(format!("[{}] 缺少 密钥（QQ 开放平台机器人密钥）", self.section));
        }
        if self.dic.trim().is_empty() {
            errs.push(format!("[{}] 未配置 词库 目录", self.section));
        }
        if !self.ws && self.path.trim().is_empty() {
            errs.push(format!("[{}] HTTP 回调模式缺少 访问路径", self.section));
        }
        errs
    }
}

/// 读取全部 QQ 账号配置（按节序号排序）。
pub fn load_qq() -> Vec<QqCfg> {
    let root = load_root();
    let Some(map) = root.as_mapping() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in map.iter() {
        let Some(name) = k.as_str() else { continue };
        if !is_qq_section(name) {
            continue;
        }
        let Some(m) = v.as_mapping() else { continue };
        out.push(QqCfg {
            section: name.to_string(),
            open: yaml_bool(m, "启用", false),
            dic: yaml_str(m, "词库"),
            path: yaml_str(m, "访问路径"),
            appid: yaml_str(m, "APPID"),
            secret: yaml_str(m, "密钥"),
            at_compat: yaml_bool(m, "全量艾特兼容", true),
            filter_slash: yaml_bool(m, "过滤开头斜杠", true),
            debug: yaml_bool(m, "调试打印", false),
            ws: yaml_bool(m, "WebSocket", false),
            ws_intents: yaml_int(m, "监听码", 0),
            remark: yaml_str(m, "备注"),
            robot: yaml_str(m, "Robot"),
            dic_file: String::new(),
        });
    }
    out.sort_by_key(|c| qq_section_num(&c.section).unwrap_or(0));
    out
}

// ===================== NapCat 配置 =====================

/// NapCat（OneBot11）配置。节名固定为 `NapCat`。
#[derive(Clone, Debug, Default)]
pub struct NapCatCfg {
    pub open: bool,
    /// 词库账号目录。
    pub dic: String,
    /// 访问路径（反向 WS / 回调监听路径，如 `napcat`）。
    pub path: String,
    /// 发送消息接口（HTTP API 基址，如 `http://127.0.0.1:3000`，正向 WS 亦复用该地址）。
    pub api: String,
    /// 密钥（Authorization: Bearer）。
    pub secret: String,
    /// 调试打印。
    pub debug: bool,
}

impl NapCatCfg {
    pub fn dic_dir(&self) -> String {
        format!("{}/dic", self.dic.trim_end_matches(['/', '\\']))
    }

    /// 启动前校验，返回全部问题（中文）。只在「启用」时校验。
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        if !self.open {
            return errs;
        }
        if self.api.trim().is_empty() {
            errs.push("[NapCat] 缺少 发送消息接口（HTTP API 基址，如 http://127.0.0.1:3000）".to_string());
        }
        if self.dic.trim().is_empty() {
            errs.push("[NapCat] 未配置 词库 目录".to_string());
        }
        errs
    }
}

/// 读取 NapCat 配置。
pub fn load_napcat() -> NapCatCfg {
    let root = load_root();
    let Some(m) = section(&root, "NapCat") else {
        return NapCatCfg::default();
    };
    NapCatCfg {
        open: yaml_bool(m, "启用", false),
        dic: yaml_str(m, "词库"),
        path: yaml_str(m, "访问路径"),
        api: yaml_str(m, "发送消息接口"),
        secret: yaml_str(m, "密钥"),
        debug: yaml_bool(m, "调试打印", false),
    }
}
