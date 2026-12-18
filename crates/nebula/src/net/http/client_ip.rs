use super::*;

/// 单条转发地址文本的最大长度；合法 IP 文本远小于该值，超长直接忽略。
pub(super) const MAX_FORWARDED_ENTRY_LEN: usize = 64;

/// 单次请求最多解析的转发地址个数，避免超长头拖慢连接处理。
pub(super) const MAX_FORWARDED_HOPS: usize = 32;

/// 一个可信代理来源：精确地址视为前缀拉满的网段。
#[derive(Clone, Copy, Debug)]
pub(super) struct TrustedNet {
    pub(super) base: IpAddr,
    pub(super) prefix: u8,
}

pub(super) fn ip_bits(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// 把地址按前缀清零主机位；调用方保证 `prefix <= ip_bits(ip)`。
pub(super) fn mask_ip(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
        }
        IpAddr::V6(v6) => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
        }
    }
}

impl TrustedNet {
    /// 解析 `IP` 或 `IP/前缀`；畸形写法返回 `None`，按“不信任”处理。
    pub(super) fn parse(raw: &str) -> Option<TrustedNet> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let (addr_text, prefix_text) = match raw.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (raw, None),
        };
        let addr = addr_text.parse::<IpAddr>().ok()?;
        let prefix = match prefix_text {
            None => ip_bits(addr),
            Some(text) => {
                if text.is_empty() || text.len() > 3 || !text.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                text.parse::<u8>().ok()?
            }
        };
        if prefix > ip_bits(addr) {
            return None;
        }
        // IPv4-mapped IPv6 先归一成 IPv4；前缀按 96 位偏移换算，保持与归一后的地址可比。
        let (ip, prefix) = match (addr, canonical_ip(addr)) {
            (IpAddr::V6(_), IpAddr::V4(v4)) => (IpAddr::V4(v4), prefix.checked_sub(96)?),
            (_, canonical) => (canonical, prefix),
        };
        Some(TrustedNet {
            base: mask_ip(ip, prefix),
            prefix,
        })
    }

    pub(super) fn contains(&self, candidate: IpAddr) -> bool {
        let candidate = canonical_ip(candidate);
        match (self.base, candidate) {
            (IpAddr::V4(base), IpAddr::V4(candidate)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.prefix)
                };
                u32::from(base) & mask == u32::from(candidate) & mask
            }
            (IpAddr::V6(base), IpAddr::V6(candidate)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.prefix)
                };
                u128::from(base) & mask == u128::from(candidate) & mask
            }
            _ => false,
        }
    }
}

/// 解析可信代理列表；空列表只信任本机回环（127.0.0.0/8 与 ::1）。
pub(super) fn trusted_nets(entries: &[&str]) -> Vec<TrustedNet> {
    if entries.is_empty() {
        return vec![
            TrustedNet {
                base: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)),
                prefix: 8,
            },
            TrustedNet {
                base: IpAddr::V6(Ipv6Addr::LOCALHOST),
                prefix: 128,
            },
        ];
    }
    entries
        .iter()
        .filter_map(|entry| TrustedNet::parse(entry))
        .collect()
}

pub(super) fn is_trusted_proxy(nets: &[TrustedNet], ip: IpAddr) -> bool {
    nets.iter().any(|net| net.contains(ip))
}

/// 解析单条转发地址；带端口、带方括号或超长的写法都视为无效。
pub(super) fn parse_forwarded_ip(raw: &str) -> Option<IpAddr> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_FORWARDED_ENTRY_LEN {
        return None;
    }
    raw.parse::<IpAddr>().ok().map(canonical_ip)
}

pub(super) fn forwarded_header_values<'a>(
    headers: &'a [(String, String)],
    name: &'a str,
) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .iter()
        .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// 从受信代理传来的头里取最接近客户端的非代理地址；没有可用值时返回 `None`。
///
/// `header_names` 按优先级排列（来自全局变量「代理协议」策略）。对每个头都按
/// 「逗号分隔的链、从右往左跳过受信代理」处理；单值头（如 `CF-Connecting-IP`）
/// 走同一套逻辑，语义一致且天然兼容逗号链。
pub(super) fn forwarded_client(
    nets: &[TrustedNet],
    headers: &[(String, String)],
    header_names: &[String],
) -> Option<IpAddr> {
    let mut budget = MAX_FORWARDED_HOPS;
    for name in header_names {
        let values: Vec<&str> = forwarded_header_values(headers, name).collect();
        // 代理把地址追加在右侧，最右是离服务器最近的一跳；从右往左跳过受信代理。
        for value in values.iter().rev() {
            for part in value.rsplit(',') {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                if let Some(ip) = parse_forwarded_ip(part) {
                    if !is_trusted_proxy(nets, ip) {
                        return Some(ip);
                    }
                }
            }
            if budget == 0 {
                break;
            }
        }
        if budget == 0 {
            break;
        }
    }
    None
}

/// 读取当前客户端 IP 策略，返回（是否采信转发头, 头名列表）。
/// 单独抽出来是因为调用方（名额统计、metrics 判断）也要用同一份 trust 值。
pub(super) fn client_ip_policy_refs() -> (bool, Vec<String>) {
    crate::host::settings::client_ip_policy()
}

/// 单元测试注入版本：覆盖信任配置，头名用历史默认表。
#[cfg(test)]
pub(crate) fn client_ip_with(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    trusted_proxies: &[&str],
) -> IpAddr {
    let names = crate::host::settings::default_client_ip_headers();
    client_ip_with_names_inner(peer, headers, trust_proxy, trusted_proxies, &names)
}

/// 可注入头名表的版本：单测用它覆盖自定义平台头名。
pub(super) fn client_ip_with_names(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    header_names: &[String],
) -> IpAddr {
    let proxies = crate::host::settings::list_of("TRUSTED_PROXIES", crate::host::settings::TRUSTED_PROXIES);
    let trusted_refs: Vec<&str> = proxies.iter().map(String::as_str).collect();
    client_ip_with_names_inner(peer, headers, trust_proxy, &trusted_refs, header_names)
}

pub(super) fn client_ip_with_names_inner(
    peer: IpAddr,
    headers: &[(String, String)],
    trust_proxy: bool,
    trusted_proxies: &[&str],
    header_names: &[String],
) -> IpAddr {
    let peer = canonical_ip(peer);
    if !trust_proxy {
        return peer;
    }
    let nets = trusted_nets(trusted_proxies);
    if !is_trusted_proxy(&nets, peer) {
        return peer;
    }
    forwarded_client(&nets, headers, header_names).unwrap_or(peer)
}

/// 只复制当前策略指定的转发头，避免为解析客户端 IP 复制整张头表。
/// 头名来自 `CLIENT_IP_PLATFORM`；比较大小写不敏感。
pub(super) fn forwarded_header_pairs(
    headers: &HashMap<String, String>,
    header_names: &[String],
) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(key, _)| {
            header_names
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// 当前服务器是否启用代理信任；测试构建可被 `set_proxy_trust` 覆盖。
pub(super) fn proxy_trust_enabled(server: &HttpServer) -> bool {
    #[cfg(test)]
    {
        if let Some((trust, _)) = server.proxy_trust_override() {
            return trust;
        }
    }
    server.effective_client_ip_policy().0
}

/// 解析请求的客户端 IP 与代理信任开关；未启用信任时不读取任何转发头。
pub(super) fn request_client_ip(
    server: &HttpServer,
    peer: IpAddr,
    headers: &HashMap<String, String>,
) -> (IpAddr, bool) {
    // 测试注入路径：沿用历史默认头名，保持既有单测语义不变。
    #[cfg(test)]
    {
        if let Some((trust, trusted)) = server.proxy_trust_override() {
            let names = crate::host::settings::default_client_ip_headers();
            let trusted_refs: Vec<&str> = trusted.iter().map(|entry| entry.as_str()).collect();
            let pairs = if trust {
                forwarded_header_pairs(headers, &names)
            } else {
                Vec::new()
            };
            return (
                client_ip_with_names_inner(peer, &pairs, trust, &trusted_refs, &names),
                trust,
            );
        }
    }
    let (trust, header_names) = server.effective_client_ip_policy();
    if !trust {
        return (canonical_ip(peer), false);
    }
    let pairs = forwarded_header_pairs(headers, &header_names);
    (
        client_ip_with_names(peer, &pairs, trust, &header_names),
        true,
    )
}
