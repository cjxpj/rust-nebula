//! 内置能力目录数据模型：分组、稳定性、可用性、能力需求与注册作用域。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 内置能力领域分组，与 `builtins/<group>` 目录对应。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BuiltinCategory {
    Core,
    Text,
    Math,
    Codec,
    Io,
    Net,
    Data,
    Media,
    System,
    Class,
    Runtime,
}

impl BuiltinCategory {
    /// 全部分组，顺序即 CLI / 文档中的展示顺序。
    pub const ALL: &'static [BuiltinCategory] = &[
        BuiltinCategory::Core,
        BuiltinCategory::Text,
        BuiltinCategory::Math,
        BuiltinCategory::Codec,
        BuiltinCategory::Io,
        BuiltinCategory::Net,
        BuiltinCategory::Data,
        BuiltinCategory::Media,
        BuiltinCategory::System,
        BuiltinCategory::Class,
        BuiltinCategory::Runtime,
    ];

    /// 稳定的英文代码（JSON / `--category` 参数使用）。
    pub fn as_str(self) -> &'static str {
        match self {
            BuiltinCategory::Core => "core",
            BuiltinCategory::Text => "text",
            BuiltinCategory::Math => "math",
            BuiltinCategory::Codec => "codec",
            BuiltinCategory::Io => "io",
            BuiltinCategory::Net => "net",
            BuiltinCategory::Data => "data",
            BuiltinCategory::Media => "media",
            BuiltinCategory::System => "system",
            BuiltinCategory::Class => "class",
            BuiltinCategory::Runtime => "runtime",
        }
    }

    /// 中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            BuiltinCategory::Core => "核心",
            BuiltinCategory::Text => "文本",
            BuiltinCategory::Math => "数学",
            BuiltinCategory::Codec => "编解码",
            BuiltinCategory::Io => "文件",
            BuiltinCategory::Net => "网络",
            BuiltinCategory::Data => "数据",
            BuiltinCategory::Media => "媒体",
            BuiltinCategory::System => "系统",
            BuiltinCategory::Class => "类",
            BuiltinCategory::Runtime => "运行时",
        }
    }

    /// 按英文代码或中文名解析分组。
    pub fn parse(raw: &str) -> Option<BuiltinCategory> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        BuiltinCategory::ALL
            .iter()
            .copied()
            .find(|c| c.as_str().eq_ignore_ascii_case(s) || c.label() == s)
    }
}

/// 稳定性分级。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stability {
    Stable,
    Experimental,
    Internal,
    Deprecated {
        since: &'static str,
        replacement: Option<&'static str>,
    },
}

impl Stability {
    /// 稳定的英文代码（JSON 使用；Deprecated 另带字段）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Stability::Stable => "stable",
            Stability::Experimental => "experimental",
            Stability::Internal => "internal",
            Stability::Deprecated { .. } => "deprecated",
        }
    }

    /// 中文展示名。
    pub fn label(&self) -> &'static str {
        match self {
            Stability::Stable => "稳定",
            Stability::Experimental => "实验",
            Stability::Internal => "内部",
            Stability::Deprecated { .. } => "已废弃",
        }
    }

    /// 目录 JSON 表示。
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Stability::Stable => serde_json::json!("stable"),
            Stability::Experimental => serde_json::json!("experimental"),
            Stability::Internal => serde_json::json!("internal"),
            Stability::Deprecated { since, replacement } => serde_json::json!({
                "deprecated": {
                    "since": since,
                    "replacement": replacement,
                }
            }),
        }
    }
}

/// 可用性标注：解释某个函数在哪些构建下存在。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Availability {
    All,
    Desktop,
    Platform(&'static str),
    Feature(&'static str),
    /// §6 官方包分层后使用：能力由官方包提供。
    Package(&'static str),
}

impl Availability {
    /// 稳定的字符串表示（JSON / 展示使用）。
    pub fn as_str(self) -> String {
        match self {
            Availability::All => "all".to_string(),
            Availability::Desktop => "desktop".to_string(),
            Availability::Platform(p) => format!("platform:{p}"),
            Availability::Feature(f) => format!("feature:{f}"),
            Availability::Package(p) => format!("package:{p}"),
        }
    }

    /// 中文展示名。
    pub fn label(self) -> String {
        match self {
            Availability::All => "全部".to_string(),
            Availability::Desktop => "桌面".to_string(),
            Availability::Platform(p) => format!("平台:{p}"),
            Availability::Feature(f) => format!("特性:{f}"),
            Availability::Package(p) => format!("官方包:{p}"),
        }
    }

    /// 是否标注为移动端 / 宿主平台专属。
    pub fn is_platform(self) -> bool {
        matches!(self, Availability::Platform(_))
    }
}

/// 一项资源级能力需求。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CapUse {
    /// 对应 `Cap::code()` 的稳定能力代码，如 `"fs.read"` / `"net.listen"`。
    pub cap: &'static str,
    /// 资源所在的参数下标（1 起算，与 `inputs.string(i)` 对齐）。
    pub arg_indexes: &'static [u8],
    /// 资源按网络地址归一化后再判权。
    pub net_resource: bool,
}

impl CapUse {
    /// 目录 JSON 表示。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "cap": self.cap,
            "arg_indexes": self.arg_indexes,
            "net_resource": self.net_resource,
        })
    }
}

/// 一个内置函数的完整目录元数据（注册表的只读投影）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinMeta {
    pub name: String,
    pub category: BuiltinCategory,
    pub l: u32,
    pub unlimited: bool,
    pub void: bool,
    pub stability: Stability,
    pub availability: &'static [Availability],
    pub caps: &'static [CapUse],
    pub alias_of: Option<&'static str>,
    pub owned: bool,
    pub doc_anchor: Option<String>,
    pub source: Option<&'static str>,
    /// 参数签名（`名=类型` 空格分隔，悬停标题用；不参与调用参数检查）。
    pub signature: Option<&'static str>,
    /// 返回类型说明（签名 `=> 类型` 的投影；参与静态类型推断，不做运行期检查）。
    pub ret: Option<&'static str>,
    /// 无能力需求的纯函数标记（审计用：非 Internal 且 caps 为空时由发布阶段判定）。
    pub pure: bool,
}

impl BuiltinMeta {
    /// 目录 JSON 表示（字段顺序固定，便于快照比对）。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "category": self.category.as_str(),
            "l": self.l,
            "unlimited": self.unlimited,
            "void": self.void,
            "stability": self.stability.to_json(),
            "availability": self.availability.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            "caps": self.caps.iter().map(CapUse::to_json).collect::<Vec<_>>(),
            "alias_of": self.alias_of,
        })
    }
}

/// 参数规则字符串（`N` 或 `N..`）。
pub fn rule_of(l: u32, unlimited: bool) -> String {
    if unlimited {
        format!("{l}..")
    } else {
        l.to_string()
    }
}

/// 注册作用域：`with_scope` 压栈后，`register` / `register_void` 自动带上分组与可用性。
#[derive(Clone, Debug)]
pub struct Scope {
    pub category: BuiltinCategory,
    availability: Vec<Availability>,
}

impl Scope {
    /// 新建一个作用域（默认可用性为 `All`）。
    pub fn new(category: BuiltinCategory) -> Scope {
        Scope {
            category,
            availability: Vec::new(),
        }
    }

    /// 仅桌面构建（`not(target_arch = "wasm32")`）可用。
    pub fn desktop(mut self) -> Scope {
        self.push_availability(Availability::Desktop);
        self
    }

    /// 需要指定 cargo feature。
    pub fn feature(mut self, name: &'static str) -> Scope {
        self.push_availability(Availability::Feature(name));
        self
    }

    /// 指定平台专属。
    pub fn platform(mut self, name: &'static str) -> Scope {
        self.push_availability(Availability::Platform(name));
        self
    }

    /// 由官方包提供。
    pub fn package(mut self, name: &'static str) -> Scope {
        self.push_availability(Availability::Package(name));
        self
    }

    fn push_availability(&mut self, value: Availability) {
        if !self.availability.contains(&value) {
            self.availability.push(value);
        }
    }

    /// 取出已驻留的可用性切片。
    pub fn availability_slice(&self) -> &'static [Availability] {
        if self.availability.is_empty() {
            return intern_availability(&[Availability::All]);
        }
        intern_availability(&self.availability)
    }
}

/// 把一组可用性驻留成 `&'static [Availability]`（组合数量有限，避免重复分配）。
pub fn intern_availability(values: &[Availability]) -> &'static [Availability] {
    static CACHE: OnceLock<Mutex<HashMap<Vec<Availability>, &'static [Availability]>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(values) {
        return found;
    }
    let leaked: &'static [Availability] = Box::leak(values.to_vec().into_boxed_slice());
    guard.insert(values.to_vec(), leaked);
    leaked
}

/// 把一组能力需求驻留成 `&'static [CapUse]`。
pub fn intern_caps(values: &[CapUse]) -> &'static [CapUse] {
    static CACHE: OnceLock<Mutex<HashMap<Vec<CapUse>, &'static [CapUse]>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(values) {
        return found;
    }
    let leaked: &'static [CapUse] = Box::leak(values.to_vec().into_boxed_slice());
    guard.insert(values.to_vec(), leaked);
    leaked
}

/// 把参数下标列表驻留成 `&'static [u8]`（供能力元数据复用）。
pub fn intern_arg_indexes(values: &[u8]) -> &'static [u8] {
    static CACHE: OnceLock<Mutex<HashMap<Vec<u8>, &'static [u8]>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(values) {
        return found;
    }
    let leaked: &'static [u8] = Box::leak(values.to_vec().into_boxed_slice());
    guard.insert(values.to_vec(), leaked);
    leaked
}

/// 无作用域注册时的告警（进程内只打印一次，避免测试输出刷屏）。
pub fn warn_unscoped(name: &str) {
    #[cfg(debug_assertions)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "[registry] 内置函数 {name} 未在 with_scope 作用域内注册，已回落为 Runtime 分组"
            );
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = name;
    }
}

/// 当前构建启用的引擎特性清单（目录导出用，忽略 jit 等宿主特性）。
pub fn build_features() -> Vec<&'static str> {
    let mut out = Vec::new();
    let flags: &[(&str, bool)] = &[
        ("standard", cfg!(feature = "standard")),
        ("pinyin", cfg!(feature = "pinyin")),
        ("dns", cfg!(feature = "dns")),
        ("markdown", cfg!(feature = "markdown")),
        ("notify", cfg!(feature = "notify")),
        ("sqlite", cfg!(feature = "sqlite")),
        ("image", cfg!(feature = "image")),
        ("html", cfg!(feature = "html")),
        ("ui", cfg!(feature = "ui")),
        ("http-client", cfg!(feature = "http-client")),
    ];
    for (name, on) in flags {
        if *on {
            out.push(*name);
        }
    }
    out
}
