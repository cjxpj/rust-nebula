//! 飞书机器人配置读写（`private/system/config.yaml` 的「飞书」节）。
//!
//! 仅内置覆盖「节 → 键 → 值」两级扁平结构的最小 YAML 读写（与 `nebula-plugin-opui-server`
//! 的 `misc.rs` 语义一致）；注释不保留、不支持嵌套与数组。

use std::fs;
use std::path::PathBuf;

/// 配置节名（与 opui-server `get_feishu` / `save_feishu` 一致）。
pub const SECTION: &str = "飞书";

/// 飞书机器人配置。字段对应「飞书」配置节。
#[derive(Debug, Clone, Default)]
pub struct FeishuConfig {
    /// 是否启用。
    pub open: bool,
    /// 词库账号路径（如 `private/bot/feishu`）。
    pub dic: String,
    /// 访问路径（回调 URL 的路径部分，不含前导 `/`）。
    pub path: String,
    /// 应用 APPID。
    pub app_id: String,
    /// 应用密钥（app_secret）。
    pub app_secret: String,
    /// 事件订阅加密密钥（Encrypt Key），为空表示事件未加密。
    pub encrypt_key: String,
    /// 事件订阅验证令牌（Verification Token），为空表示不校验。
    pub verify_token: String,
    /// 调试打印。
    pub debug: bool,
}

impl FeishuConfig {
    /// 是否已配置应用凭据。
    pub fn has_credentials(&self) -> bool {
        !self.app_id.is_empty() && !self.app_secret.is_empty()
    }

    /// 回调路由路径（规范化为带前导 `/`，缺省 `feishu-bot`）。
    pub fn route_path(&self) -> String {
        let p = self.path.trim();
        if p.is_empty() {
            "/feishu-bot".to_string()
        } else if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{}", p)
        }
    }

    /// 词库账号根路径（缺省 `private/bot/feishu`）。
    pub fn dic_root(&self) -> String {
        let p = self.dic.trim();
        if p.is_empty() {
            "private/bot/feishu".to_string()
        } else {
            p.to_string()
        }
    }

    /// 启动前配置校验：返回「问题」列表（空表示通过）。
    /// 这里显式收集以便 `start` 打印明确原因。
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.open {
            return problems;
        }
        if self.app_id.trim().is_empty() {
            problems.push("缺少 APPID（飞书应用 App ID）".to_string());
        }
        if self.app_secret.trim().is_empty() {
            problems.push("缺少 密钥（飞书应用 App Secret）".to_string());
        }
        if !self.has_credentials() {
            problems.push("APPID / 密钥 不完整，将无法获取 tenant_access_token、无法回发消息".to_string());
        }
        if self.path.trim().is_empty() {
            problems.push("未配置 访问路径，已回退为 /feishu-bot（请在飞书事件订阅中填写同地址）".to_string());
        }
        if self.dic_root().is_empty() {
            problems.push("缺少 词库 路径".to_string());
        }
        problems
    }
}

// ===================== 目录 =====================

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
    app_dir().join("private").join("system").join("config.yaml")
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

// ===================== 最小 YAML：节 → 键 → 值 =====================

/// 保留节顺序的扁平 YAML 文档。
#[derive(Debug, Clone, Default)]
pub struct ConfigDoc {
    pub sections: Vec<(String, Vec<(String, String)>)>,
}

impl ConfigDoc {
    /// 解析文本；缩进行归入最近一个顶层节。
    pub fn parse(text: &str) -> ConfigDoc {
        let mut doc = ConfigDoc::default();
        let mut cur: Option<usize> = None;
        for raw in text.split('\n') {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            let Some(colon) = trimmed.find(':') else {
                continue;
            };
            let key = trimmed[..colon].trim().to_string();
            let val = unquote(trimmed[colon + 1..].trim());
            if indent == 0 {
                doc.sections.push((key, Vec::new()));
                cur = Some(doc.sections.len() - 1);
            } else if let Some(i) = cur {
                doc.sections[i].1.push((key, val));
            }
        }
        doc
    }

    pub fn section(&self, name: &str) -> Option<&Vec<(String, String)>> {
        self.sections
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, kv)| kv)
    }

    /// 取某节某键的值。
    pub fn get(&self, sec: &str, key: &str) -> String {
        self.section(sec)
            .and_then(|kv| kv.iter().find(|(k, _)| k == key))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    /// 覆盖写入某节（不存在则追加）。
    #[allow(dead_code)]
    pub fn set_section(&mut self, name: &str, pairs: Vec<(String, String)>) {
        if let Some(s) = self.sections.iter_mut().find(|(n, _)| n == name) {
            s.1 = pairs;
        } else {
            self.sections.push((name.to_string(), pairs));
        }
    }

    #[allow(dead_code)]
    pub fn dump(&self) -> String {
        let mut out = String::new();
        for (sec, kv) in &self.sections {
            out.push_str(&format!("{}:\n", sec));
            for (k, v) in kv {
                out.push_str(&format!("  {}: {}\n", k, quote_if_needed(v)));
            }
        }
        out
    }
}

fn unquote(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

#[allow(dead_code)]
fn quote_if_needed(s: &str) -> String {
    let first_special = s
        .chars()
        .next()
        .map(|c| {
            matches!(
                c,
                '[' | '{' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`' | '-'
            )
        })
        .unwrap_or(false);
    let needs = s.is_empty()
        || s.trim() != s
        || s.contains(':')
        || s.contains('#')
        || first_special
        || matches!(s, "true" | "false" | "null" | "~");
    if needs {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

// ===================== 读写入口 =====================

/// 读取整个配置文档（文件不存在时返回空文档）。
pub fn load_doc() -> ConfigDoc {
    match fs::read_to_string(config_path()) {
        Ok(t) => ConfigDoc::parse(&t),
        Err(_) => ConfigDoc::default(),
    }
}

/// 写回整个配置文档。
#[allow(dead_code)]
pub fn save_doc(doc: &ConfigDoc) -> std::result::Result<(), String> {
    let p = config_path();
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(&p, doc.dump()).map_err(|e| e.to_string())
}

/// 读取飞书机器人配置。
pub fn load() -> FeishuConfig {
    let doc = load_doc();
    FeishuConfig {
        open: parse_bool(&doc.get(SECTION, "启用"), false),
        dic: doc.get(SECTION, "词库"),
        path: doc.get(SECTION, "访问路径"),
        app_id: doc.get(SECTION, "APPID"),
        app_secret: doc.get(SECTION, "密钥"),
        encrypt_key: doc.get(SECTION, "加密密钥"),
        verify_token: doc.get(SECTION, "验证令牌"),
        debug: parse_bool(&doc.get(SECTION, "调试打印"), false),
    }
}

/// 保存飞书机器人配置（保留其它节）。
#[allow(dead_code)]
pub fn save(cfg: &FeishuConfig) -> std::result::Result<(), String> {
    let mut doc = load_doc();
    doc.set_section(
        SECTION,
        vec![
            ("启用".to_string(), cfg.open.to_string()),
            ("词库".to_string(), cfg.dic.clone()),
            ("访问路径".to_string(), cfg.path.clone()),
            ("APPID".to_string(), cfg.app_id.clone()),
            ("密钥".to_string(), cfg.app_secret.clone()),
            ("加密密钥".to_string(), cfg.encrypt_key.clone()),
            ("验证令牌".to_string(), cfg.verify_token.clone()),
            ("调试打印".to_string(), cfg.debug.to_string()),
        ],
    );
    save_doc(&doc)
}

/// 布尔解析（兼容 `true/1/yes/on/t`）。
fn parse_bool(s: &str, def: bool) -> bool {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "yes" | "on" | "是" => true,
        "0" | "false" | "f" | "no" | "off" | "否" => false,
        _ => def,
    }
}
