//! 资源级能力策略（R3 切片 1）：在进程沙箱之上按「能力 + 资源」授权。

use std::cell::RefCell;

use std::collections::BTreeMap;

use std::fmt;

use std::path::Path;

use std::sync::{Arc, Mutex, OnceLock};

use crate::base::error::{EngineError, Result};

use crate::security::sandbox::NativeGuard;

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
    /// 全部能力，顺序即文档中的展示顺序。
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

    /// 中文能力名，用于错误文本。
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
            Cap::EnvRead => "全局变量读",
            Cap::EnvWrite => "全局变量写",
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

    /// 稳定的英文代码，用于 JSON 策略。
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
                ..
            } => Err(denial_error(cap, &resource, &func)),
        }
    }

    fn ensure_manifest_layer(&mut self) {
        if !self.layers.iter().any(|l| l.layer == Layer::Manifest) {
            self.layers.insert(0, CapLayer::new(Layer::Manifest));
        }
    }
}

thread_local! {
    /// 执行器/派生执行的子策略栈；每层都必须放行（交集）。
    static CHILD_POLICIES: RefCell<Vec<SharedPolicy>> = const { RefCell::new(Vec::new()) };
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

mod pattern;
mod guard;
mod catalog;
mod scope;
mod parse;
pub use catalog::{
    audit_expected_caps, audit_high_risk, audit_table_names, ensure_catalog, publish_catalog,
};
#[allow(unused_imports)]
use pattern::MANIFEST_KEYS;
#[allow(unused_imports)]
use pattern::PatternKind;
pub use pattern::ResourcePattern;
#[allow(unused_imports)]
use pattern::NetTarget;
#[allow(unused_imports)]
use pattern::split_net_authority;
#[allow(unused_imports)]
use pattern::parse_net_port;
#[allow(unused_imports)]
use pattern::net_matches;
#[allow(unused_imports)]
use pattern::net_resource;
#[allow(unused_imports)]
use pattern::name_matches;
#[allow(unused_imports)]
use guard::denial_error;
#[allow(unused_imports)]
use guard::builtin_path_cap;
#[allow(unused_imports)]
use guard::high_risk_cap;
#[allow(unused_imports)]
use guard::first_arg;
pub use guard::guard_builtin;
#[allow(unused_imports)]
use guard::native_path_cap;
#[allow(unused_imports)]
use guard::native_arg;
pub use guard::guard_native_cap;
#[allow(unused_imports)]
use scope::SharedPolicy;
#[allow(unused_imports)]
use scope::POLICY;
#[allow(unused_imports)]
use scope::policy_slot;
#[allow(unused_imports)]
use scope::lock_policy;
pub use scope::set_policy;
pub use scope::clear_policy;
pub use scope::policy;
pub use scope::enforcing;
#[allow(unused_imports)]
use scope::child_policies;
pub use scope::ScopeSnapshot;
pub use scope::capture_scope;
pub use scope::CapScope;
pub use scope::enter_child;
pub use scope::enter_inherited;
#[allow(unused_imports)]
use parse::MANIFEST_SECTIONS;
#[allow(unused_imports)]
use parse::TENANT_SECTIONS;
#[allow(unused_imports)]
use parse::HOST_SECTIONS;
#[allow(unused_imports)]
use parse::is_capability_section;
#[allow(unused_imports)]
use parse::is_meta_key;
pub use parse::from_ini;
pub use parse::from_ini_with_mode;
#[allow(unused_imports)]
use parse::ini_mode;
#[allow(unused_imports)]
use parse::check_ini_version;
#[allow(unused_imports)]
use parse::check_version;
#[allow(unused_imports)]
use parse::ini_layer;
#[allow(unused_imports)]
use parse::json_scalar;
#[allow(unused_imports)]
use parse::json_value_list;
#[allow(unused_imports)]
use parse::json_grants;
#[allow(unused_imports)]
use parse::json_mode;
pub use parse::from_json;
pub use parse::from_json_with_mode;
#[allow(unused_imports)]
use parse::has_capability_section;
#[allow(unused_imports)]
use parse::root_has_capability_keys;
pub use parse::default_mode;
pub use parse::load;
pub use parse::load_with_mode;
pub use parse::load_manifest;
pub use parse::load_manifest_with_mode;
pub use parse::install_from_settings;
#[cfg(test)]
mod tests;
