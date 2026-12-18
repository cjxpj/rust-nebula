use super::*;

/// 声明键 → 能力。键名同时接受英文能力代码。
pub(super) const MANIFEST_KEYS: &[(&str, Cap)] = &[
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
    ("允许全局变量读", Cap::EnvRead),
    ("允许全局变量写", Cap::EnvWrite),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternKind {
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
                let target = crate::security::sandbox::normalize_path(Path::new(resource));
                let prefix = crate::security::sandbox::normalize_path(Path::new(root));
                let target_key = crate::security::sandbox::path_key(&target);
                let prefix_key = crate::security::sandbox::path_key(&prefix);
                if *recursive {
                    crate::security::sandbox::path_prefix_match(&target_key, &prefix_key)
                } else {
                    target_key == prefix_key
                }
            }
            ResourcePattern::Host { host } => net_matches(host, resource),
            ResourcePattern::Name(name) => name_matches(name, resource),
        }
    }

}

/// 网络资源/模式解析结果：协议、主机（可为通配或任意绑定地址）与端口。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NetTarget {
    pub(super) scheme: Option<String>,
    pub(super) host: String,
    pub(super) port: Option<u16>,
    /// 主机为 * / 0.0.0.0 / :: / 空，表示任意地址（监听场景常见）。
    pub(super) any_host: bool,
    /// 端口片段非法：失败关闭，永不匹配。
    pub(super) invalid: bool,
}

impl NetTarget {
    pub(super) fn parse(raw: &str) -> NetTarget {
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
    pub(super) fn host_matches(&self, resource: &NetTarget) -> bool {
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
pub(super) fn split_net_authority(authority: &str) -> (String, Option<u16>, bool) {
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
pub(super) fn parse_net_port(text: &str) -> (bool, Option<u16>) {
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
pub(super) fn net_matches(pattern: &str, resource: &str) -> bool {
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
pub(super) fn net_resource(cap: Cap, func: &str, raw: &str) -> String {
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
        "创建redis" => "redis".to_string(),
        "创建mongodb" | "打开数据库" => "mongodb".to_string(),
        "腾讯接口" => "https".to_string(),
        _ => "http".to_string(),
    });
    let port = target.port.unwrap_or(match scheme.as_str() {
        "https" | "wss" => 443,
        "mysql" => 3306,
        "mongodb" | "mongodb+srv" => 27017,
        "redis" | "rediss" => 6379,
        _ => 80,
    });
    format!("{scheme}://{}:{port}", target.host)
}

pub(super) fn name_matches(pattern: &str, resource: &str) -> bool {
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
