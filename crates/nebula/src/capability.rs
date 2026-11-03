//! 资源级能力策略（R3 切片 1）：在进程沙箱之上按「能力 + 资源」授权。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::{EngineError, Result};
use crate::sandbox::NativeGuard;

/// 资源级能力。每个能力对应一类可授权的宿主资源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cap {
    FsRead,
    FsWrite,
    FsDelete,
    FsList,
    FsMeta,
    NetOut,
    NetListen,
    ProcSpawn,
    CodeLoad,
    ExtLoad,
    EnvRead,
    EnvWrite,
    ClockRead,
    RandomRead,
    DbRead,
    DbWrite,
    DbSchema,
    KeyUse,
    UiNotify,
    UiBrowser,
    ClipRead,
    ClipWrite,
    TaskSpawn,
    SysConfig,
    StateShared,
    DeviceInfo,
}

impl Cap {
    /// 全部能力，顺序即文档与审计中的展示顺序。
    pub const ALL: &'static [Cap] = &[
        Cap::FsRead,
        Cap::FsWrite,
        Cap::FsDelete,
        Cap::FsList,
        Cap::FsMeta,
        Cap::NetOut,
        Cap::NetListen,
        Cap::ProcSpawn,
        Cap::CodeLoad,
        Cap::ExtLoad,
        Cap::EnvRead,
        Cap::EnvWrite,
        Cap::ClockRead,
        Cap::RandomRead,
        Cap::DbRead,
        Cap::DbWrite,
        Cap::DbSchema,
        Cap::KeyUse,
        Cap::UiNotify,
        Cap::UiBrowser,
        Cap::ClipRead,
        Cap::ClipWrite,
        Cap::TaskSpawn,
        Cap::SysConfig,
        Cap::StateShared,
        Cap::DeviceInfo,
    ];

    /// 中文能力名，用于错误文本与审计。
    pub fn as_str(self) -> &'static str {
        match self {
            Cap::FsRead => "文件读",
            Cap::FsWrite => "文件写",
            Cap::FsDelete => "文件删",
            Cap::FsList => "文件列表",
            Cap::FsMeta => "文件属性",
            Cap::NetOut => "网络出",
            Cap::NetListen => "网络入",
            Cap::ProcSpawn => "进程启动",
            Cap::CodeLoad => "代码加载",
            Cap::ExtLoad => "扩展加载",
            Cap::EnvRead => "系统变量读",
            Cap::EnvWrite => "系统变量写",
            Cap::ClockRead => "时钟读取",
            Cap::RandomRead => "随机读取",
            Cap::DbRead => "数据库读",
            Cap::DbWrite => "数据库写",
            Cap::DbSchema => "数据库结构",
            Cap::KeyUse => "密钥使用",
            Cap::UiNotify => "界面通知",
            Cap::UiBrowser => "界面浏览器",
            Cap::ClipRead => "剪贴板读",
            Cap::ClipWrite => "剪贴板写",
            Cap::TaskSpawn => "任务创建",
            Cap::SysConfig => "系统配置",
            Cap::StateShared => "共享状态",
            Cap::DeviceInfo => "设备信息",
        }
    }

    /// 稳定的英文代码，用于 JSON 策略与审计。
    pub fn code(self) -> &'static str {
        match self {
            Cap::FsRead => "fs.read",
            Cap::FsWrite => "fs.write",
            Cap::FsDelete => "fs.delete",
            Cap::FsList => "fs.list",
            Cap::FsMeta => "fs.meta",
            Cap::NetOut => "net.out",
            Cap::NetListen => "net.listen",
            Cap::ProcSpawn => "proc.spawn",
            Cap::CodeLoad => "code.load",
            Cap::ExtLoad => "ext.load",
            Cap::EnvRead => "env.read",
            Cap::EnvWrite => "env.write",
            Cap::ClockRead => "clock.read",
            Cap::RandomRead => "random.read",
            Cap::DbRead => "db.read",
            Cap::DbWrite => "db.write",
            Cap::DbSchema => "db.schema",
            Cap::KeyUse => "key.use",
            Cap::UiNotify => "ui.notify",
            Cap::UiBrowser => "ui.browser",
            Cap::ClipRead => "clip.read",
            Cap::ClipWrite => "clip.write",
            Cap::TaskSpawn => "task.spawn",
            Cap::SysConfig => "sys.config",
            Cap::StateShared => "state.shared",
            Cap::DeviceInfo => "device.info",
        }
    }

    /// 清单键名（nebula.ini [能力] 中使用的键）。
    pub fn manifest_key(self) -> &'static str {
        MANIFEST_KEYS
            .iter()
            .find(|(_, cap)| *cap == self)
            .map(|(key, _)| *key)
            .unwrap_or("")
    }

    /// 按中文名、英文代码或清单键名解析能力。
    pub fn parse(raw: &str) -> Option<Cap> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(cap) = Cap::ALL.iter().copied().find(|c| c.as_str() == s) {
            return Some(cap);
        }
        if let Some((_, cap)) = MANIFEST_KEYS.iter().find(|(key, _)| *key == s) {
            return Some(*cap);
        }
        Cap::ALL
            .iter()
            .copied()
            .find(|c| c.code().eq_ignore_ascii_case(s))
    }

    fn pattern_kind(self) -> PatternKind {
        match self {
            Cap::FsRead
            | Cap::FsWrite
            | Cap::FsDelete
            | Cap::FsList
            | Cap::FsMeta
            | Cap::CodeLoad
            | Cap::ExtLoad
            | Cap::DbRead
            | Cap::DbWrite
            | Cap::DbSchema => PatternKind::Path,
            Cap::NetOut | Cap::NetListen => PatternKind::Host,
            _ => PatternKind::Name,
        }
    }
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 声明键 → 能力。键名同时接受英文能力代码。
const MANIFEST_KEYS: &[(&str, Cap)] = &[
    ("允许文件读", Cap::FsRead),
    ("允许文件写", Cap::FsWrite),
    ("允许文件删", Cap::FsDelete),
    ("允许文件列表", Cap::FsList),
    ("允许文件属性", Cap::FsMeta),
    ("允许网络出", Cap::NetOut),
    ("允许网络入", Cap::NetListen),
    ("允许进程启动", Cap::ProcSpawn),
    ("允许代码加载", Cap::CodeLoad),
    ("允许扩展加载", Cap::ExtLoad),
    ("允许系统变量读", Cap::EnvRead),
    ("允许系统变量写", Cap::EnvWrite),
    ("允许时钟", Cap::ClockRead),
    ("允许随机", Cap::RandomRead),
    ("允许数据库读", Cap::DbRead),
    ("允许数据库写", Cap::DbWrite),
    ("允许数据库结构", Cap::DbSchema),
    ("允许密钥", Cap::KeyUse),
    ("允许界面通知", Cap::UiNotify),
    ("允许界面浏览器", Cap::UiBrowser),
    ("允许剪贴板读", Cap::ClipRead),
    ("允许剪贴板写", Cap::ClipWrite),
    ("允许任务", Cap::TaskSpawn),
    ("允许系统配置", Cap::SysConfig),
    ("允许共享状态", Cap::StateShared),
    ("允许设备信息", Cap::DeviceInfo),
];

/// 能力模式：Legacy 完全沿用旧沙箱；Enforce 按声明拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapMode {
    Legacy,
    Enforce,
}

impl CapMode {
    pub fn parse(raw: &str) -> Option<CapMode> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "legacy" | "宽松" | "兼容" | "off" => Some(CapMode::Legacy),
            "enforce" | "声明" | "严格" | "on" => Some(CapMode::Enforce),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CapMode::Legacy => "legacy",
            CapMode::Enforce => "enforce",
        }
    }

    pub fn is_enforce(self) -> bool {
        self == CapMode::Enforce
    }
}

impl fmt::Display for CapMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 策略层：清单是基线，租户/宿主只能进一步收窄（各层取交集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Manifest,
    Tenant,
    Host,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Manifest => "清单",
            Layer::Tenant => "租户",
            Layer::Host => "宿主",
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatternKind {
    Path,
    Host,
    Name,
}

/// 简化版资源模式：任意 / 路径前缀 / 主机 / 名称。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourcePattern {
    Any,
    Path { root: String, recursive: bool },
    Host { host: String },
    Name(String),
}

impl ResourcePattern {
    /// 按能力类型解析声明值；* / 任意 表示任意资源，空串不授权。
    pub fn parse(cap: Cap, raw: &str) -> ResourcePattern {
        let raw = raw.trim();
        if raw == "*" || raw == "任意" {
            return ResourcePattern::Any;
        }
        if raw.is_empty() {
            return ResourcePattern::Name(String::new());
        }
        match cap.pattern_kind() {
            PatternKind::Path => {
                if let Some(rest) = raw.strip_prefix('=') {
                    return ResourcePattern::Path {
                        root: rest.trim().to_string(),
                        recursive: false,
                    };
                }
                let body = raw
                    .strip_suffix("/**")
                    .or_else(|| raw.strip_suffix("/*"))
                    .unwrap_or(raw);
                ResourcePattern::Path {
                    root: body.trim().to_string(),
                    recursive: true,
                }
            }
            PatternKind::Host => {
                let mut host = raw.trim_end_matches('/').to_string();
                // 网络入只约束绑定地址与端口：协议前缀（tcp://、ws:// 等）不参与匹配，
                // 统一剥掉，避免用户写了 ws:// 之后永远匹配不上。
                if matches!(cap, Cap::NetListen) {
                    if let Some(index) = host.find("://") {
                        host = host[index + 3..].to_string();
                    }
                }
                ResourcePattern::Host { host }
            }
            PatternKind::Name => ResourcePattern::Name(raw.to_string()),
        }
    }

    /// 资源是否命中该模式。
    pub fn matches(&self, resource: &str) -> bool {
        match self {
            ResourcePattern::Any => true,
            ResourcePattern::Path { root, recursive } => {
                if resource.trim().is_empty() || root.trim().is_empty() {
                    return false;
                }
                let target = crate::sandbox::normalize_path(Path::new(resource));
                let prefix = crate::sandbox::normalize_path(Path::new(root));
                let target_key = crate::sandbox::path_key(&target);
                let prefix_key = crate::sandbox::path_key(&prefix);
                if *recursive {
                    crate::sandbox::path_prefix_match(&target_key, &prefix_key)
                } else {
                    target_key == prefix_key
                }
            }
            ResourcePattern::Host { host } => net_matches(host, resource),
            ResourcePattern::Name(name) => name_matches(name, resource),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            ResourcePattern::Any => "*".to_string(),
            ResourcePattern::Path { root, recursive } => {
                if *recursive {
                    root.clone()
                } else {
                    format!("={root}")
                }
            }
            ResourcePattern::Host { host } => host.clone(),
            ResourcePattern::Name(name) => name.clone(),
        }
    }
}

/// 网络资源/模式解析结果：协议、主机（可为通配或任意绑定地址）与端口。
#[derive(Debug, Clone, PartialEq, Eq)]
struct NetTarget {
    scheme: Option<String>,
    host: String,
    port: Option<u16>,
    /// 主机为 * / 0.0.0.0 / :: / 空，表示任意地址（监听场景常见）。
    any_host: bool,
    /// 端口片段非法：失败关闭，永不匹配。
    invalid: bool,
}

impl NetTarget {
    fn parse(raw: &str) -> NetTarget {
        let mut target = NetTarget {
            scheme: None,
            host: String::new(),
            port: None,
            any_host: false,
            invalid: false,
        };
        let s = raw.trim();
        if s.is_empty() {
            target.invalid = true;
            return target;
        }
        let rest = match s.find("://") {
            Some(i) => {
                let scheme = s[..i].trim().to_ascii_lowercase();
                if scheme.is_empty() {
                    target.invalid = true;
                    return target;
                }
                target.scheme = Some(scheme);
                &s[i + 3..]
            }
            None => s,
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        if authority.is_empty() {
            target.invalid = true;
            return target;
        }
        let (host, port, bad) = split_net_authority(authority);
        target.host = host.trim_end_matches('.').to_ascii_lowercase();
        target.port = port;
        target.invalid = bad;
        target.any_host = matches!(target.host.as_str(), "" | "*" | "0.0.0.0" | "::");
        target
    }

    /// 主机维度匹配：任意地址模式放行一切；*. 为后缀通配；其余精确匹配。
    fn host_matches(&self, resource: &NetTarget) -> bool {
        if self.any_host {
            return true;
        }
        if resource.host.is_empty() {
            return false;
        }
        if let Some(suffix) = self.host.strip_prefix("*.") {
            resource.host == suffix || resource.host.ends_with(&format!(".{suffix}"))
        } else {
            self.host == resource.host
        }
    }
}

/// 拆分 host[:port] / [v6][:port] / 裸端口；返回（主机、端口、是否非法）。
fn split_net_authority(authority: &str) -> (String, Option<u16>, bool) {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return (String::new(), None, true);
        };
        let host = &rest[..end];
        let after = &rest[end + 1..];
        if after.is_empty() {
            return (host.to_string(), None, false);
        }
        let Some(port_text) = after.strip_prefix(':') else {
            return (String::new(), None, true);
        };
        let (bad, port) = parse_net_port(port_text);
        return (host.to_string(), port, bad);
    }
    match authority.rsplit_once(':') {
        Some((host, port_text)) => {
            if host.contains(':') {
                // 未加方括号的 IPv6：整体按主机处理。
                return (authority.to_string(), None, false);
            }
            let (bad, port) = parse_net_port(port_text);
            (host.to_string(), port, bad)
        }
        None => {
            if !authority.is_empty() && authority.chars().all(|c| c.is_ascii_digit()) {
                let (bad, port) = parse_net_port(authority);
                (String::new(), port, bad)
            } else {
                (authority.to_string(), None, false)
            }
        }
    }
}

/// 解析端口片段：空串或 * 表示不限端口；非数字、0、越界一律非法（失败关闭）。
fn parse_net_port(text: &str) -> (bool, Option<u16>) {
    let text = text.trim();
    if text.is_empty() || text == "*" {
        return (false, None);
    }
    match text.parse::<u16>() {
        Ok(0) | Err(_) => (true, None),
        Ok(port) => (false, Some(port)),
    }
}

/// 网络模式匹配：协议、端口、主机三个维度；任一维度不匹配即拒绝。
/// 模式不写协议/端口时不限制该维度；写了就必须完全相同。
fn net_matches(pattern: &str, resource: &str) -> bool {
    let pattern = NetTarget::parse(pattern);
    let resource = NetTarget::parse(resource);
    if pattern.invalid || resource.invalid {
        return false;
    }
    if let Some(scheme) = &pattern.scheme {
        if resource.scheme.as_deref() != Some(scheme.as_str()) {
            return false;
        }
    }
    if let Some(port) = pattern.port {
        if resource.port != Some(port) {
            return false;
        }
    }
    pattern.host_matches(&resource)
}

/// 网络能力检查用的资源文本：带协议与端口，便于按 host:port / scheme://host 匹配。
fn net_resource(cap: Cap, func: &str, raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let target = NetTarget::parse(raw);
    if target.invalid {
        return raw.to_string();
    }
    if cap == Cap::NetListen {
        return match target.port {
            Some(port) => format!("tcp://{}:{port}", target.host),
            None => format!("tcp://{}", target.host),
        };
    }
    // DNS 解析没有协议维度，只按主机名授权。
    if func == "DNS解析" {
        return target.host;
    }
    let scheme = target.scheme.clone().unwrap_or_else(|| match func {
        "创建mysql" => "mysql".to_string(),
        "腾讯接口" => "https".to_string(),
        _ => "http".to_string(),
    });
    let port = target.port.unwrap_or(match scheme.as_str() {
        "https" | "wss" => 443,
        "mysql" => 3306,
        _ => 80,
    });
    format!("{scheme}://{}:{port}", target.host)
}

fn name_matches(pattern: &str, resource: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let r = resource.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    if let Some(prefix) = p.strip_suffix('*') {
        r.starts_with(prefix)
    } else {
        p == r
    }
}

/// 一层能力声明。同一能力可声明多个资源模式，命中任意一个即放行。
#[derive(Debug, Clone)]
pub struct CapLayer {
    pub layer: Layer,
    pub grants: BTreeMap<Cap, Vec<ResourcePattern>>,
}

impl CapLayer {
    pub fn new(layer: Layer) -> CapLayer {
        CapLayer {
            layer,
            grants: BTreeMap::new(),
        }
    }

    /// 以分号分隔的资源声明追加授权。
    pub fn allow(mut self, cap: Cap, spec: &str) -> CapLayer {
        self.grant(cap, spec);
        self
    }

    pub fn grant(&mut self, cap: Cap, spec: &str) {
        let entry = self.grants.entry(cap).or_default();
        for part in spec.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            entry.push(ResourcePattern::parse(cap, part));
        }
    }

    pub fn with_pattern(mut self, cap: Cap, pattern: ResourcePattern) -> CapLayer {
        self.grants.entry(cap).or_default().push(pattern);
        self
    }

    fn check(&self, cap: Cap, resource: &str, func: &str) -> Option<CapDecision> {
        match self.grants.get(&cap) {
            None => Some(self.deny(cap, resource, func, "未声明该能力")),
            Some(patterns) if patterns.is_empty() => {
                Some(self.deny(cap, resource, func, "能力未授予任何资源"))
            }
            Some(patterns) => {
                if patterns.iter().any(|p| p.matches(resource)) {
                    None
                } else {
                    Some(self.deny(cap, resource, func, "资源不在允许范围"))
                }
            }
        }
    }

    fn deny(&self, cap: Cap, resource: &str, func: &str, hint: &'static str) -> CapDecision {
        CapDecision::Deny {
            cap,
            resource: resource.to_string(),
            func: func.to_string(),
            layer: self.layer,
            hint,
        }
    }
}

/// 能力判定结果。拒绝时携带能力、资源、函数、命中的策略层与提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapDecision {
    Allow,
    Deny {
        cap: Cap,
        resource: String,
        func: String,
        layer: Layer,
        hint: &'static str,
    },
}

impl CapDecision {
    pub fn is_allow(&self) -> bool {
        matches!(self, CapDecision::Allow)
    }

    pub fn denial(&self) -> Option<(Cap, &str, &str, Layer, &'static str)> {
        match self {
            CapDecision::Allow => None,
            CapDecision::Deny {
                cap,
                resource,
                func,
                layer,
                hint,
            } => Some((*cap, resource.as_str(), func.as_str(), *layer, hint)),
        }
    }
}

/// 一组能力层 + 模式。Enforce 下每一层都必须放行（交集），因此子策略只能收窄。
#[derive(Debug, Clone)]
pub struct CapPolicy {
    pub mode: CapMode,
    pub layers: Vec<CapLayer>,
}

impl CapPolicy {
    pub fn new(mode: CapMode) -> CapPolicy {
        CapPolicy {
            mode,
            layers: Vec::new(),
        }
    }

    pub fn legacy() -> CapPolicy {
        CapPolicy::new(CapMode::Legacy)
    }

    /// Enforce 下的空策略：所有能力均未声明，全部拒绝（失败关闭用）。
    pub fn enforce_empty() -> CapPolicy {
        CapPolicy {
            mode: CapMode::Enforce,
            layers: vec![CapLayer::new(Layer::Manifest)],
        }
    }

    pub fn with_layer(mut self, layer: CapLayer) -> CapPolicy {
        self.layers.push(layer);
        self
    }

    pub fn add_layer(&mut self, layer: CapLayer) {
        self.layers.push(layer);
    }

    pub fn is_enforce(&self) -> bool {
        self.mode.is_enforce()
    }

    /// 判定一次资源访问；Legacy 模式直接放行。
    pub fn evaluate(&self, cap: Cap, resource: &str, func: &str) -> CapDecision {
        if !self.is_enforce() {
            return CapDecision::Allow;
        }
        if self.layers.is_empty() {
            return CapDecision::Deny {
                cap,
                resource: resource.to_string(),
                func: func.to_string(),
                layer: Layer::Manifest,
                hint: "未声明任何能力层",
            };
        }
        for layer in &self.layers {
            if let Some(decision) = layer.check(cap, resource, func) {
                return decision;
            }
        }
        CapDecision::Allow
    }

    /// 判定并在拒绝时返回统一的中文错误。
    pub fn check(&self, cap: Cap, resource: &str, func: &str) -> Result<()> {
        match self.evaluate(cap, resource, func) {
            CapDecision::Allow => Ok(()),
            CapDecision::Deny {
                cap,
                resource,
                func,
                layer,
                hint,
            } => Err(denial_error(
                cap,
                &resource,
                &func,
                layer,
                Some(hint.to_string()),
            )),
        }
    }

    fn ensure_manifest_layer(&mut self) {
        if !self.layers.iter().any(|l| l.layer == Layer::Manifest) {
            self.layers.insert(0, CapLayer::new(Layer::Manifest));
        }
    }
}

fn denial_error(
    cap: Cap,
    resource: &str,
    func: &str,
    layer: Layer,
    hint: Option<String>,
) -> EngineError {
    let resource = if resource.trim().is_empty() {
        "任意"
    } else {
        resource
    };
    let hint_text = hint.unwrap_or_default();
    let _ = crate::audit::record(
        "capability.denied",
        "denied",
        "engine",
        &[
            ("capability", cap.code()),
            ("resource", resource),
            ("function", func),
            ("layer", layer.as_str()),
            ("hint", &hint_text),
        ],
    );
    EngineError::new(format!(
        "权限不足：{} 需要 {}（函数 {}）",
        cap, resource, func
    ))
}

// ---------------------------------------------------------------------------
// 全局策略与执行器子策略
// ---------------------------------------------------------------------------

type SharedPolicy = Arc<CapPolicy>;

static POLICY: OnceLock<Mutex<Option<SharedPolicy>>> = OnceLock::new();

fn policy_slot() -> &'static Mutex<Option<SharedPolicy>> {
    POLICY.get_or_init(|| Mutex::new(None))
}

fn lock_policy() -> std::sync::MutexGuard<'static, Option<SharedPolicy>> {
    policy_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

thread_local! {
    /// 执行器/派生执行的子策略栈；每层都必须放行（交集）。
    static CHILD_POLICIES: RefCell<Vec<SharedPolicy>> = RefCell::new(Vec::new());
}

/// 替换进程级能力策略。
pub fn set_policy(policy: CapPolicy) {
    *lock_policy() = Some(Arc::new(policy));
}

/// 清除进程级能力策略（回到 Legacy 行为，测试与嵌入式宿主使用）。
pub fn clear_policy() {
    *lock_policy() = None;
}

/// 读取进程级策略快照。
pub fn policy() -> Option<SharedPolicy> {
    lock_policy().clone()
}

pub fn policy_mode() -> CapMode {
    policy().map(|p| p.mode).unwrap_or(CapMode::Legacy)
}

/// 当前是否有任何 Enforce 策略（全局或子策略）生效。
pub fn enforcing() -> bool {
    if policy().map(|p| p.is_enforce()).unwrap_or(false) {
        return true;
    }
    CHILD_POLICIES.with(|stack| stack.borrow().iter().any(|p| p.is_enforce()))
}

fn child_policies() -> Vec<SharedPolicy> {
    CHILD_POLICIES.with(|stack| stack.borrow().clone())
}

/// 能力作用域快照：在注册/派生点捕获当前子策略栈，执行时重新进入。
///
/// 快照只包含子策略，不含全局策略——执行时全局策略照样检查，
/// 因此注册时窄、执行时宽不会放大权限，注册时宽、执行时窄也不会放宽，始终取交集。
#[derive(Debug, Clone, Default)]
pub struct ScopeSnapshot {
    policies: Vec<SharedPolicy>,
}

impl ScopeSnapshot {
    /// 捕获当前线程的子策略栈。
    pub fn capture() -> ScopeSnapshot {
        ScopeSnapshot {
            policies: child_policies(),
        }
    }

    /// 快照是否为空（常见情况，进入/退出没有额外开销）。
    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    /// 在当前线程重新进入快照，Drop 时恢复原状。
    pub fn enter(&self) -> CapScope {
        if self.policies.is_empty() {
            return CapScope { depth: 0 };
        }
        CHILD_POLICIES.with(|stack| {
            let mut stack = stack.borrow_mut();
            stack.extend(self.policies.iter().cloned());
        });
        CapScope {
            depth: self.policies.len(),
        }
    }
}

/// 捕获当前能力作用域（HTTP 路由注册、定时任务注册等跨线程入口使用）。
pub fn capture_scope() -> ScopeSnapshot {
    ScopeSnapshot::capture()
}

/// 子策略作用域：压栈若干层策略，Drop 时按层弹出。
pub struct CapScope {
    depth: usize,
}

impl Drop for CapScope {
    fn drop(&mut self) {
        if self.depth > 0 {
            CHILD_POLICIES.with(|stack| {
                let mut stack = stack.borrow_mut();
                for _ in 0..self.depth {
                    stack.pop();
                }
            });
        }
    }
}

/// 进入子策略作用域（执行器、派生执行），子策略与全局策略取交集。
pub fn enter_child(policy: CapPolicy) -> CapScope {
    CHILD_POLICIES.with(|stack| stack.borrow_mut().push(Arc::new(policy)));
    CapScope { depth: 1 }
}

/// 供 sandbox::enter_inherit 使用：全局 Enforce 时随执行器继承同一策略。
/// 子策略与全局策略取交集，因此不会放宽父策略。
pub fn enter_inherited() -> CapScope {
    match policy() {
        Some(p) if p.is_enforce() => {
            CHILD_POLICIES.with(|stack| stack.borrow_mut().push(p));
            CapScope { depth: 1 }
        }
        _ => CapScope { depth: 0 },
    }
}

/// 统一能力检查：全局策略与全部子策略都必须放行。
pub fn check(cap: Cap, resource: &str, func: &str) -> Result<()> {
    if let Some(p) = policy() {
        if p.is_enforce() {
            p.check(cap, resource, func)?;
        }
    }
    for p in child_policies() {
        if p.is_enforce() {
            p.check(cap, resource, func)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 内置函数 / 原生方法映射
// ---------------------------------------------------------------------------

/// 路径类内置函数 → 能力。未列出的新路径函数按最保守的「文件读」处理。
fn builtin_path_cap(name: &str) -> Cap {
    match name {
        "读"
        | "读文件"
        | "读文件_随机一行"
        | "读文件_行数"
        | "读文件行"
        | "读文件MD5"
        | "读字节"
        | "读图片"
        | "读配置"
        | "配置值"
        | "配置节"
        | "词库信息"
        | "校验配置"
        | "加载证书"
        | "加载域名证书"
        | "设置客户端证书"
        | "创建mysql" => Cap::FsRead,
        "写" | "写文件" | "读写" | "追加字节" | "输出文件" | "写图片" | "写配置" | "配置密钥"
        | "删配置节" | "B64写文件" | "追加文件" | "创建文件夹" | "搜索文件"
        | "设置文件属性" | "复制粘贴" | "重命名" | "解压" | "全部解压" | "下载文件"
        | "加文件锁" => Cap::FsWrite,
        "删除文件" | "删除文件夹" | "清理临时目录" => Cap::FsDelete,
        "文件夹列表" | "文件列表" => Cap::FsList,
        "存在文件" | "存在文件夹" | "存在文件或文件夹" | "文件属性" | "文件夹大小" | "文件大小" => {
            Cap::FsMeta
        }
        "打开sqlite" | "打开数据库" => Cap::DbRead,
        "执行词库文件" | "执行词库函数" | "执行网页词库文件" | "指针" => {
            Cap::CodeLoad
        }
        _ => Cap::FsRead,
    }
}

/// 高危但不在路径/网络/进程表里的函数 → 能力；未映射的高危函数一律默认拒绝。
fn high_risk_cap(name: &str) -> Option<Cap> {
    Some(match name {
        "创建执行" => Cap::StateShared,
        "设置沙箱" | "设置一键隔离" | "系统变量" => Cap::SysConfig,
        "执行网页词库" => Cap::CodeLoad,
        "STOP" | "重启" => Cap::StateShared,
        "添加定时任务" | "删除定时任务" | "定时任务列表" => Cap::TaskSpawn,
        "创建WS" | "注册WS" | "WS断开" | "WS发送" | "创建服务器" => Cap::NetListen,
        "WS连接" | "设置Ngrok" => Cap::NetOut,
        // 进程级全局键值：写入即影响后续所有执行，按共享状态管控。
        "全局写" | "全局删" | "内存写" | "内存删" => Cap::StateShared,
        // 调试执行会加载并运行一份词库，等价于执行词库代码。
        "调试执行" => Cap::CodeLoad,
        "设置工作目录" => Cap::FsWrite,
        "PHP" | "Python" | "执行DEX" | "Shizuku执行" | "音频转Silk" => Cap::ProcSpawn,
        "Shizuku检查" | "设备信息" | "设备电量" => Cap::DeviceInfo,
        "回收站" => Cap::FsDelete,
        "打开浏览器" => Cap::UiBrowser,
        "发送通知" => Cap::UiNotify,
        _ => return None,
    })
}

fn first_arg(inputs: &crate::inputs::Args) -> Option<String> {
    let raw = inputs.string(1);
    let raw = raw.trim();
    if raw.is_empty() {
        None
    } else {
        Some(raw.split_whitespace().next().unwrap_or(raw).to_string())
    }
}

/// 内置函数统一能力守卫：由 sandbox::guard_call 在旧沙箱检查之前调用。
pub fn guard_builtin(name: &str, inputs: &crate::inputs::Args) -> Result<()> {
    if !enforcing() {
        return Ok(());
    }
    let mut mapped = false;
    if let Some(rule) = crate::sandbox::PATH_FUNCS
        .iter()
        .find(|rule| rule.0 == name)
    {
        mapped = true;
        let cap = builtin_path_cap(name);
        for &i in rule.1.iter() {
            let raw = inputs.string(i);
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            if matches!(name, "打开sqlite" | "打开数据库")
                && crate::sandbox::is_memory_database_path(raw)
            {
                continue;
            }
            check(cap, raw, name)?;
        }
    }
    if let Some(rule) = crate::sandbox::NET_FUNCS.iter().find(|rule| rule.0 == name) {
        mapped = true;
        let raw = inputs.string(rule.1);
        let raw = raw.trim();
        if !raw.is_empty() {
            check(Cap::NetOut, &net_resource(Cap::NetOut, name, raw), name)?;
        }
    }
    if crate::sandbox::PROCESS_EXEC.contains(&name) {
        mapped = true;
        let resource = first_arg(inputs).unwrap_or_else(|| "任意".to_string());
        check(Cap::ProcSpawn, &resource, name)?;
    }
    if mapped {
        return Ok(());
    }
    if let Some(cap) = high_risk_cap(name) {
        let raw = first_arg(inputs).unwrap_or_default();
        let resource = match cap {
            Cap::NetOut | Cap::NetListen => net_resource(cap, name, &raw),
            _ => {
                if raw.is_empty() {
                    "任意".to_string()
                } else {
                    raw
                }
            }
        };
        check(cap, &resource, name)?;
    } else if crate::sandbox::is_blocked(name) {
        return Err(denial_error(
            Cap::StateShared,
            "任意",
            name,
            Layer::Manifest,
            Some("高危函数未映射到能力，默认拒绝".to_string()),
        ));
    }
    Ok(())
}

fn native_path_cap(class: &str, method: &str) -> Cap {
    if matches!(class, "异步" | "事件" | "词库函数" | "机器人") {
        return Cap::CodeLoad;
    }
    if method.contains("删除") {
        return Cap::FsDelete;
    }
    if ["写", "解压", "压缩", "添加", "重置"]
        .iter()
        .any(|keyword| method.contains(keyword))
    {
        return Cap::FsWrite;
    }
    Cap::FsRead
}

fn native_arg<'a>(args: &'a [String], index: usize) -> &'a str {
    args.get(index).map(String::as_str).unwrap_or("").trim()
}

/// 原生方法统一能力守卫：由 sandbox::guard_native 在旧守卫之前调用。
pub fn guard_native_cap(
    class: &str,
    method: &str,
    guard: &NativeGuard,
    args: &[String],
) -> Result<()> {
    if !enforcing() {
        return Ok(());
    }
    let func = format!("{class}.{method}");
    let path_cap = native_path_cap(class, method);
    let path = |indexes: &[usize]| -> Result<()> {
        for &i in indexes {
            let raw = native_arg(args, i);
            if raw.is_empty() {
                continue;
            }
            check(path_cap, raw, &func)?;
        }
        Ok(())
    };
    let net = |indexes: &[usize]| -> Result<()> {
        for &i in indexes {
            let raw = native_arg(args, i);
            if raw.is_empty() {
                continue;
            }
            check(Cap::NetOut, &net_resource(Cap::NetOut, &func, raw), &func)?;
        }
        Ok(())
    };
    match guard {
        NativeGuard::Path(indexes) => path(indexes)?,
        NativeGuard::Net(indexes) => net(indexes)?,
        NativeGuard::PathAndNet { path: p, net: n } => {
            path(p)?;
            net(n)?;
        }
        NativeGuard::Process => {
            let raw = native_arg(args, 0);
            let resource = if raw.is_empty() {
                "任意".to_string()
            } else {
                raw.split_whitespace().next().unwrap_or(raw).to_string()
            };
            check(Cap::ProcSpawn, &resource, &func)?;
        }
        NativeGuard::DbPath(index) => {
            let raw = native_arg(args, *index);
            if raw.is_empty() || crate::sandbox::is_memory_database_path(raw) {
                return Ok(());
            }
            check(Cap::DbRead, raw, &func)?;
        }
        NativeGuard::None => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 策略解析
// ---------------------------------------------------------------------------

const MANIFEST_SECTIONS: &[&str] = &["", "能力", "清单能力"];
const TENANT_SECTIONS: &[&str] = &["租户能力", "租户"];
const HOST_SECTIONS: &[&str] = &["宿主能力", "宿主"];

fn is_capability_section(name: &str) -> bool {
    MANIFEST_SECTIONS.contains(&name)
        || TENANT_SECTIONS.contains(&name)
        || HOST_SECTIONS.contains(&name)
}

fn is_meta_key(key: &str) -> bool {
    matches!(key, "能力版本" | "能力模式" | "version" | "mode")
}

/// 解析清单文本：[能力]/[清单能力] 为基线，[租户能力]/[宿主能力] 只能收窄。
pub fn from_ini(text: &str) -> std::result::Result<CapPolicy, String> {
    from_ini_with_mode(text, default_mode())
}

pub fn from_ini_with_mode(text: &str, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let map = crate::config::parse_ini(text);
    let mode = ini_mode(&map, default)?;
    check_ini_version(&map)?;
    let manifest = ini_layer(&map, MANIFEST_SECTIONS, Layer::Manifest)?;
    let tenant = ini_layer(&map, TENANT_SECTIONS, Layer::Tenant)?;
    let host = ini_layer(&map, HOST_SECTIONS, Layer::Host)?;
    let mut layers = Vec::new();
    match manifest {
        Some(layer) => layers.push(layer),
        None if mode.is_enforce() => layers.push(CapLayer::new(Layer::Manifest)),
        None => {}
    }
    if let Some(layer) = tenant {
        layers.push(layer);
    }
    if let Some(layer) = host {
        layers.push(layer);
    }
    Ok(CapPolicy { mode, layers })
}

fn ini_mode(map: &crate::config::IniMap, default: CapMode) -> std::result::Result<CapMode, String> {
    for section in MANIFEST_SECTIONS {
        if let Some(sec) = map.get(*section) {
            if let Some(value) = sec.get("能力模式") {
                let raw = value.as_text();
                return CapMode::parse(&raw)
                    .ok_or_else(|| format!("能力模式非法：{}（可选 声明/宽松）", raw.trim()));
            }
        }
    }
    Ok(default)
}

fn check_ini_version(map: &crate::config::IniMap) -> std::result::Result<(), String> {
    for section in MANIFEST_SECTIONS {
        if let Some(sec) = map.get(*section) {
            if let Some(value) = sec.get("能力版本") {
                check_version(&value.as_text())?;
            }
        }
    }
    Ok(())
}

fn check_version(raw: &str) -> std::result::Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "1" {
        Ok(())
    } else {
        Err(format!("不支持的能力版本：{raw}（当前仅支持 1）"))
    }
}

fn ini_layer(
    map: &crate::config::IniMap,
    sections: &[&str],
    layer: Layer,
) -> std::result::Result<Option<CapLayer>, String> {
    let mut found = false;
    let mut out = CapLayer::new(layer);
    for section in sections {
        let Some(sec) = map.get(*section) else {
            continue;
        };
        found = true;
        for (key, value) in sec {
            if is_meta_key(key) {
                continue;
            }
            let Some(cap) = Cap::parse(key) else {
                if key.starts_with("允许") {
                    return Err(format!("未知能力键：{key}"));
                }
                continue;
            };
            out.grant(cap, &value.as_text());
        }
    }
    Ok(if found { Some(out) } else { None })
}

fn json_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn json_value_list(value: &serde_json::Value) -> Vec<String> {
    match value {
        serde_json::Value::String(s) => s
            .split(';')
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect(),
        serde_json::Value::Array(items) => items.iter().map(json_scalar).collect(),
        other => vec![json_scalar(other)],
    }
}

fn json_grants(
    object: &serde_json::Map<String, serde_json::Value>,
) -> std::result::Result<BTreeMap<Cap, Vec<ResourcePattern>>, String> {
    let mut out: BTreeMap<Cap, Vec<ResourcePattern>> = BTreeMap::new();
    for (key, value) in object {
        if is_meta_key(key)
            || matches!(
                key.as_str(),
                "清单" | "manifest" | "能力" | "宿主" | "host" | "租户" | "tenant" | "layers"
            )
        {
            continue;
        }
        let Some(cap) = Cap::parse(key) else {
            if key.starts_with("允许") {
                return Err(format!("未知能力键：{key}"));
            }
            continue;
        };
        for part in json_value_list(value) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            out.entry(cap)
                .or_default()
                .push(ResourcePattern::parse(cap, part));
        }
    }
    Ok(out)
}

fn json_mode(
    object: &serde_json::Map<String, serde_json::Value>,
    default: CapMode,
) -> std::result::Result<CapMode, String> {
    for key in ["能力模式", "mode"] {
        if let Some(value) = object.get(key) {
            let raw = json_scalar(value);
            return CapMode::parse(&raw)
                .ok_or_else(|| format!("能力模式非法：{}（可选 声明/宽松）", raw.trim()));
        }
    }
    Ok(default)
}

/// 解析 JSON 宿主策略：顶层允许清单键，也接受 清单/tenant/host 子对象。
pub fn from_json(text: &str) -> std::result::Result<CapPolicy, String> {
    from_json_with_mode(text, default_mode())
}

pub fn from_json_with_mode(text: &str, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let root: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("能力策略 JSON 解析失败：{e}"))?;
    let object = root
        .as_object()
        .ok_or_else(|| "能力策略 JSON 顶层必须是对象".to_string())?;
    let mode = json_mode(object, default)?;
    for key in ["能力版本", "version"] {
        if let Some(value) = object.get(key) {
            check_version(&json_scalar(value))?;
        }
    }
    let mut layers = Vec::new();
    let mut manifest = CapLayer {
        layer: Layer::Manifest,
        grants: json_grants(object)?,
    };
    let mut has_manifest = !manifest.grants.is_empty();
    for key in ["清单", "manifest", "能力"] {
        if let Some(value) = object.get(key) {
            let sub = value
                .as_object()
                .ok_or_else(|| format!("{key} 必须是对象"))?;
            manifest.grants.extend(json_grants(sub)?);
            has_manifest = true;
            break;
        }
    }
    if has_manifest || mode.is_enforce() {
        layers.push(manifest);
    }
    for (keys, layer) in [
        (&["租户", "tenant"][..], Layer::Tenant),
        (&["宿主", "host"][..], Layer::Host),
    ] {
        for key in keys {
            if let Some(value) = object.get(*key) {
                let sub = value
                    .as_object()
                    .ok_or_else(|| format!("{key} 必须是对象"))?;
                layers.push(CapLayer {
                    layer,
                    grants: json_grants(sub)?,
                });
                break;
            }
        }
    }
    Ok(CapPolicy { mode, layers })
}

fn has_capability_section(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        line.starts_with('[')
            && line.ends_with(']')
            && is_capability_section(&line[1..line.len() - 1])
    })
}

fn root_has_capability_keys(text: &str) -> bool {
    let map = crate::config::parse_ini(text);
    let Some(root) = map.get("") else {
        return false;
    };
    root.keys()
        .any(|key| key.starts_with("允许") || key == "能力模式" || key == "能力版本")
}

/// 宿主策略默认模式：来自 settings::CAPABILITY_MODE。
pub fn default_mode() -> CapMode {
    CapMode::parse(crate::settings::CAPABILITY_MODE).unwrap_or(CapMode::Legacy)
}

pub fn load(path: &Path) -> std::result::Result<CapPolicy, String> {
    load_with_mode(path, default_mode())
}

pub fn load_with_mode(path: &Path, default: CapMode) -> std::result::Result<CapPolicy, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("能力策略文件读取失败：{}（{e}）", path.display()))?;
    let is_json = path
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
        || text.trim_start().starts_with('{');
    if is_json {
        from_json_with_mode(&text, default)
    } else {
        from_ini_with_mode(&text, default)
    }
}

/// 读取清单文件中的能力段；没有能力段时返回 None（不安装策略）。
pub fn load_manifest(path: &Path) -> std::result::Result<Option<CapPolicy>, String> {
    load_manifest_with_mode(path, default_mode())
}

pub fn load_manifest_with_mode(
    path: &Path,
    default: CapMode,
) -> std::result::Result<Option<CapPolicy>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("清单文件读取失败：{}（{e}）", path.display()))?;
    let is_json = path
        .extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("json"))
        .unwrap_or(false)
        || text.trim_start().starts_with('{');
    if is_json {
        return Ok(Some(from_json_with_mode(&text, default)?));
    }
    if !has_capability_section(&text) && !root_has_capability_keys(&text) {
        return Ok(None);
    }
    Ok(Some(from_ini_with_mode(&text, default)?))
}

/// Engine 启动时安装策略：宿主策略文件优先，其次 nebula.ini [能力]。
/// settings::CAPABILITY_MODE = "enforce" 时即使没有策略文件也安装空策略（全部拒绝）。
pub fn install_from_settings() -> std::result::Result<(), String> {
    let mode = default_mode();
    let configured = crate::settings::CAPABILITY_POLICY
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let mut loaded = match configured {
        Some(path) => Some(load_with_mode(Path::new(path), mode)?),
        None => {
            let manifest = crate::layout::app_dir_path().join(crate::layout::PKG_MANIFEST_FILE);
            if manifest.is_file() {
                load_manifest_with_mode(&manifest, mode)?
            } else {
                None
            }
        }
    };
    if mode.is_enforce() {
        match loaded.as_mut() {
            Some(policy) => {
                policy.mode = CapMode::Enforce;
                policy.ensure_manifest_layer();
            }
            None => loaded = Some(CapPolicy::enforce_empty()),
        }
    }
    if let Some(policy) = loaded {
        set_policy(policy);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_manifest_parses_mode_and_grants() {
        let text = "[能力]\n能力版本 = 1\n能力模式 = 声明\n允许文件写 = C:/data;D:/lib\n允许网络出 = *.example.com\n";
        let policy = from_ini_with_mode(text, CapMode::Legacy).expect("清单应解析成功");
        assert!(policy.is_enforce());
        assert!(policy
            .evaluate(Cap::FsWrite, "C:/data/a.txt", "写")
            .is_allow());
        assert!(!policy
            .evaluate(Cap::FsWrite, "D:/other/a.txt", "写")
            .is_allow());
        assert!(policy
            .evaluate(Cap::NetOut, "api.example.com", "访问")
            .is_allow());
        assert!(!policy
            .evaluate(Cap::NetOut, "example.net", "访问")
            .is_allow());
    }

    #[test]
    fn unknown_version_is_rejected() {
        let text = "[能力]\n能力版本 = 2\n能力模式 = 声明\n";
        assert!(from_ini_with_mode(text, CapMode::Legacy).is_err());
    }

    #[test]
    fn exact_path_pattern_does_not_match_children() {
        let pattern = ResourcePattern::parse(Cap::FsRead, "=C:/data/a.txt");
        assert!(pattern.matches("C:/data/a.txt"));
        assert!(!pattern.matches("C:/data/a.txt.bak"));
    }

    #[test]
    fn json_policy_accepts_layers() {
        let text = r#"{"能力模式":"声明","清单":{"允许文件读":["C:/data"]},"宿主":{"允许文件读":["C:/data/sub"]}}"#;
        let policy = from_json_with_mode(text, CapMode::Legacy).expect("JSON 应解析成功");
        assert!(policy.is_enforce());
        assert!(policy
            .evaluate(Cap::FsRead, "C:/data/sub/x", "读文件")
            .is_allow());
        assert!(!policy
            .evaluate(Cap::FsRead, "C:/data/x", "读文件")
            .is_allow());
    }

    #[test]
    fn net_patterns_support_port_scheme_and_wildcards() {
        let exact = ResourcePattern::parse(Cap::NetOut, "https://api.example.com:8443");
        assert!(exact.matches("https://api.example.com:8443/x"));
        assert!(!exact.matches("http://api.example.com:8443/x"));
        assert!(!exact.matches("https://api.example.com:443/x"));
        assert!(!exact.matches("https://api.example.com/x"));

        let bare = ResourcePattern::parse(Cap::NetOut, "example.com");
        assert!(bare.matches("http://example.com:8080"));
        assert!(bare.matches("https://example.com:443/a"));
        assert!(!bare.matches("http://example.net:80"));

        let sub = ResourcePattern::parse(Cap::NetOut, "*.example.com:443");
        // 守卫传入的资源已归一化并补默认端口，端口维度按归一化后的值比较。
        assert!(sub.matches("https://api.example.com:443"));
        assert!(!sub.matches("https://api.example.com:8443"));

        let listen = ResourcePattern::parse(Cap::NetListen, "127.0.0.1:8080");
        assert!(listen.matches("tcp://127.0.0.1:8080"));
        assert!(!listen.matches("tcp://127.0.0.1:9090"));
        assert!(!listen.matches("tcp://0.0.0.0:8080"));

        let any = ResourcePattern::parse(Cap::NetListen, ":8080");
        assert!(any.matches("tcp://0.0.0.0:8080"));
        assert!(any.matches("tcp://192.168.1.2:8080"));
        assert!(!any.matches("tcp://192.168.1.2:8081"));

        // 网络入的协议前缀不参与匹配：写 ws:// 或 tcp:// 等价于只写 host:port。
        let ws = ResourcePattern::parse(Cap::NetListen, "ws://127.0.0.1:8080");
        assert!(ws.matches("tcp://127.0.0.1:8080"));
        assert!(!ws.matches("tcp://127.0.0.1:9090"));
    }

    #[test]
    fn net_resource_carries_scheme_and_default_port() {
        assert_eq!(
            net_resource(Cap::NetOut, "访问", "https://api.example.com/x"),
            "https://api.example.com:443"
        );
        assert_eq!(
            net_resource(Cap::NetOut, "访问", "api.example.com/x"),
            "http://api.example.com:80"
        );
        assert_eq!(
            net_resource(Cap::NetOut, "访问", "http://api.example.com:81/x"),
            "http://api.example.com:81"
        );
        assert_eq!(
            net_resource(Cap::NetOut, "DNS解析", "api.example.com"),
            "api.example.com"
        );
        assert_eq!(
            net_resource(Cap::NetOut, "创建mysql", "db.local"),
            "mysql://db.local:3306"
        );
        assert_eq!(
            net_resource(Cap::NetListen, "创建服务器", "127.0.0.1:8080"),
            "tcp://127.0.0.1:8080"
        );
        assert_eq!(
            net_resource(Cap::NetListen, "创建服务器", "8080"),
            "tcp://:8080"
        );
    }

    #[test]
    fn scope_snapshot_reproduces_child_stack() {
        let base = child_policies().len();
        let snapshot = {
            let _inner = enter_child(CapPolicy::enforce_empty());
            assert_eq!(child_policies().len(), base + 1);
            capture_scope()
        };
        assert_eq!(child_policies().len(), base);
        assert!(!snapshot.is_empty());
        {
            let _outer = snapshot.enter();
            assert_eq!(child_policies().len(), base + 1);
            assert!(check(Cap::FsWrite, "C:/tmp/x", "写").is_err());
            {
                let _extra = enter_child(CapPolicy::legacy());
                assert_eq!(child_policies().len(), base + 2);
            }
            assert_eq!(child_policies().len(), base + 1);
        }
        assert_eq!(child_policies().len(), base);
        assert!(ScopeSnapshot::default().is_empty());
    }
}
