//! `private/system/config.yaml` 的最小读写（各机器人插件共用）。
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

/// 取顶层某个「节」的映射。
pub fn section<'a>(root: &'a Yaml, name: &str) -> Option<&'a Mapping> {
    root.get(name).and_then(|v| v.as_mapping())
}

/// 取字符串值（数字 / 布尔按文本读出；缺项为空串）。
pub fn yaml_str(m: &Mapping, key: &str) -> String {
    m.get(Yaml::String(key.to_string()))
        .and_then(|v| match v {
            Yaml::String(s) => Some(s.clone()),
            Yaml::Number(n) => Some(n.to_string()),
            Yaml::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

/// 取布尔值（`true` / `1` 为真；缺项用 `def`）。
pub fn yaml_bool(m: &Mapping, key: &str, def: bool) -> bool {
    match m.get(Yaml::String(key.to_string())) {
        Some(Yaml::Bool(b)) => *b,
        Some(Yaml::String(s)) => s == "true" || s == "1",
        _ => def,
    }
}

/// 取整数值（字符串按数字解析；缺项用 `def`）。
pub fn yaml_int(m: &Mapping, key: &str, def: i64) -> i64 {
    match m.get(Yaml::String(key.to_string())) {
        Some(Yaml::Number(n)) => n.as_i64().unwrap_or(def),
        Some(Yaml::String(s)) => s.parse().unwrap_or(def),
        _ => def,
    }
}

// ===================== 面板下发的 JSON 覆盖 =====================

/// 面板「热重载 / 保存」传入的 JSON 对配置的覆盖辅助。
///
/// 兼容两种形态（面板与测试都有用）：`{"config": {…}}` 包装形态，或直接给配置对象本身。
/// 用法：以配置文件为基线，逐个字段「存在才覆盖」：
///
/// ```ignore
/// let o = Overlay::new(v);
/// o.bool("open", &mut cfg.open);
/// o.str("dic", &mut cfg.dic);
/// ```
pub struct Overlay<'a> {
    obj: Option<&'a serde_json::Map<String, serde_json::Value>>,
}

impl<'a> Overlay<'a> {
    pub fn new(v: &'a serde_json::Value) -> Self {
        let obj = v
            .get("config")
            .filter(|x| x.is_object())
            .and_then(|x| x.as_object())
            .or_else(|| v.as_object());
        Overlay { obj }
    }

    fn get(&self, key: &str) -> Option<&'a serde_json::Value> {
        self.obj.and_then(|o| o.get(key))
    }

    /// 字符串字段：JSON 中存在该键（且为字符串）则覆盖。
    pub fn str(&self, key: &str, slot: &mut String) {
        if let Some(x) = self.get(key).and_then(|x| x.as_str()) {
            *slot = x.to_string();
        }
    }

    /// 布尔字段：JSON 中存在该键（且为布尔）则覆盖。
    pub fn bool(&self, key: &str, slot: &mut bool) {
        if let Some(x) = self.get(key).and_then(|x| x.as_bool()) {
            *slot = x;
        }
    }

    /// 整数字段：JSON 中存在该键（且为整数）则覆盖。
    pub fn int(&self, key: &str, slot: &mut i64) {
        if let Some(x) = self.get(key).and_then(|x| x.as_i64()) {
            *slot = x;
        }
    }
}
