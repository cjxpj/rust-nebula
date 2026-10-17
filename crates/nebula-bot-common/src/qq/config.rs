//! QQ 机器人配置（`private/system/config.yaml` 的 `QQ` / `QQ2` … 节）。
//!
//! YAML 读取与取值辅助由本 crate（[`crate::config`]）提供，
//! 本模块只负责把节里的 `键: 值` 映射为 QQ 账号字段。

use crate::config::{load_root, yaml_bool, yaml_int, yaml_str};

/// 判断节名是否为 QQ 机器人（`QQ`、`QQ2` …）。
pub fn is_qq_section(name: &str) -> bool {
    name == "QQ"
        || (name.starts_with("QQ")
            && name.len() > 2
            && name[2..].chars().all(|c| c.is_ascii_digit()))
}

/// QQ 节的序号：`QQ` → 0，`QQ2` → 2。
pub fn qq_section_num(name: &str) -> Option<i64> {
    if name == "QQ" {
        Some(0)
    } else {
        name.strip_prefix("QQ").and_then(|r| r.parse::<i64>().ok())
    }
}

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
            errs.push(format!(
                "[{}] 缺少 APPID（QQ 开放平台机器人 ID）",
                self.section
            ));
        }
        if self.secret.trim().is_empty() {
            errs.push(format!(
                "[{}] 缺少 密钥（QQ 开放平台机器人密钥）",
                self.section
            ));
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
