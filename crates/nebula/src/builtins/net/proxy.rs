//! 出站代理策略：HTTP 客户端（ureq）与 WebSocket 客户端共用，不依赖 ureq。
use crate::base::error::Result;

/// 代理选择：跟随全局设置 / 强制直连 / 本对象专用。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ProxyMode {
    /// 跟随 `HTTP_PROXY` 全局变量 / 常量 / 环境变量（本机地址与 `NO_PROXY` 自动直连）。
    #[default]
    Inherit,
    /// 本对象强制直连，忽略全局代理。
    Off,
    /// 本对象专用代理（不参与 `NO_PROXY` 判断）。
    Custom(String),
}

impl ProxyMode {
    #[allow(dead_code)]
    pub(crate) fn as_json(&self) -> String {
        match self {
            ProxyMode::Inherit => "inherit".to_string(),
            ProxyMode::Off => "off".to_string(),
            ProxyMode::Custom(s) => s.clone(),
        }
    }
}

/// 显式关闭代理的哨兵值（`$全局变量 HTTP_PROXY 直连$`）。
fn proxy_off_sentinel(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "off" | "none" | "direct" | "关闭" | "直连" | "无"
    )
}

/// 校验代理地址文本（供 ureq 与 WebSocket 客户端共用）：拒绝 socks 与明显非法地址。
pub(crate) fn validate_proxy(raw: &str) -> Result<()> {
    let low = raw.trim().to_ascii_lowercase();
    if low.starts_with("socks") {
        return Err(super::err(format!(
            "不支持的代理协议（当前构建只支持 http/https 代理）：{}",
            raw
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(super::err(format!("代理地址无效（{}）：地址为空", raw)));
    }
    let rest = match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return Err(super::err(format!(
                    "代理地址无效（{}）：不支持的代理协议 {}",
                    raw, scheme
                )));
            }
            rest
        }
        None => trimmed,
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty()
        || authority.chars().any(|c| c.is_whitespace())
        || authority.starts_with(':')
    {
        return Err(super::err(format!("代理地址无效（{}）：缺少主机", raw)));
    }
    if !authority.starts_with('[') {
        if let Some((_, port)) = authority.rsplit_once(':') {
            if port.parse::<u16>().is_err() {
                return Err(super::err(format!(
                    "代理地址无效（{}）：端口无效 {}",
                    raw, port
                )));
            }
        }
    }
    Ok(())
}

/// 沙箱启用时代理地址本身也要过网络白名单，否则等于给了一条绕过内网限制的隧道。
fn guard_proxy_addr(raw: &str) -> Result<()> {
    if !crate::security::sandbox::active() {
        return Ok(());
    }
    crate::security::sandbox::guard_net_arg(raw).map_err(|e| {
        super::err(format!(
            "沙箱模式禁止使用代理 {}：{}（用 ALLOW_NET 放行，或把 HTTP_PROXY 设为「直连」）",
            raw, e.message
        ))
    })
}

fn is_loopback_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// 拆 `host:port` / `[v6]:port`；没写端口返回 None。
fn split_host_port(s: &str) -> (String, Option<u16>) {
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let port = rest[end + 1..]
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok());
            return (rest[..end].to_string(), port);
        }
    }
    match s.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), Some(p.parse().unwrap())),
        _ => (s.to_string(), None),
    }
}

/// `NO_PROXY` 匹配：`*` 全匹配；条目可带 scheme、userinfo、端口与 `*.` 前缀。
fn no_proxy_hit(host: &str, port: u16) -> bool {
    no_proxy_match(&crate::host::settings::no_proxy(), host, port)
}

fn no_proxy_match(entries: &[String], host: &str, port: u16) -> bool {
    let host = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    for entry in entries {
        let mut e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        if e == "*" {
            return true;
        }
        if let Some((_, rest)) = e.split_once("://") {
            e = rest.to_string();
        }
        if let Some((_, rest)) = e.rsplit_once('@') {
            e = rest.to_string();
        }
        e = e.trim_end_matches('/').to_string();
        let (e_host, e_port) = split_host_port(&e);
        if let Some(p) = e_port {
            if p != port {
                continue;
            }
        }
        let e_host = e_host
            .trim_start_matches('*')
            .trim_start_matches('.')
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_string();
        if e_host.is_empty() {
            continue;
        }
        if host == e_host || host.ends_with(&format!(".{}", e_host)) {
            return true;
        }
    }
    false
}

/// 解析本次请求实际生效的代理原始地址：自定义 > 全局（不含 ureq 依赖，WS 客户端共用）。
/// 全局代理默认绕过本机回环地址与 `NO_PROXY`；沙箱启用时代理地址本身也要过网络白名单。
pub(crate) fn proxy_raw_for(mode: &ProxyMode, target: &str) -> Result<Option<String>> {
    let raw = match mode {
        ProxyMode::Off => return Ok(None),
        ProxyMode::Custom(s) => s.trim().to_string(),
        ProxyMode::Inherit => match crate::host::settings::http_proxy() {
            Some(s) => s.trim().to_string(),
            None => return Ok(None),
        },
    };
    if raw.is_empty() || proxy_off_sentinel(&raw) {
        return Ok(None);
    }
    if matches!(mode, ProxyMode::Inherit) {
        if let Some((host, port)) = crate::security::sandbox::url_host_port(target) {
            if is_loopback_host(&host) || no_proxy_hit(&host, port) {
                return Ok(None);
            }
        }
    }
    validate_proxy(&raw)?;
    guard_proxy_addr(&raw)?;
    Ok(Some(raw))
}

/// 解析对象专用代理设置：空串或 `直连` / `off` 哨兵视为强制直连，其余校验为 HTTP(S) 代理。
pub(crate) fn proxy_mode_from_raw(raw: &str) -> Result<ProxyMode> {
    let raw = raw.trim();
    if raw.is_empty() || proxy_off_sentinel(raw) {
        return Ok(ProxyMode::Off);
    }
    validate_proxy(raw)?;
    guard_proxy_addr(raw)?;
    Ok(ProxyMode::Custom(raw.to_string()))
}

/// WebSocket 客户端隧道代理地址：按对象代理策略解析，跟随全局时沿用 `NO_PROXY` 规则。
pub(crate) fn ws_proxy_raw(mode: &ProxyMode, target: &str) -> Result<Option<String>> {
    proxy_raw_for(mode, target)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn list(s: &str) -> Vec<String> {
        s.split(',').map(|x| x.trim().to_string()).collect()
    }

    #[test]
    fn no_proxy_matching_handles_common_forms() {
        let l = list("example.com, .corp.internal, 10.0.0.5:8080, http://带端口.cn:9000");
        assert!(no_proxy_match(&l, "example.com", 443));
        assert!(no_proxy_match(&l, "a.example.com", 443));
        assert!(!no_proxy_match(&l, "notexample.com", 443));
        assert!(no_proxy_match(&l, "x.corp.internal", 80));
        assert!(no_proxy_match(&l, "10.0.0.5", 8080));
        assert!(!no_proxy_match(&l, "10.0.0.5", 80));
        assert!(no_proxy_match(&l, "带端口.cn", 9000));
        assert!(!no_proxy_match(&l, "带端口.cn", 80));
        assert!(no_proxy_match(&list("*"), "任意.主机", 1));
        assert!(!no_proxy_match(&[], "example.com", 443));
    }

    #[test]
    fn loopback_and_off_sentinel_are_recognized() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.8.9.10"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("api.localhost"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("example.com"));
        assert!(proxy_off_sentinel("直连"));
        assert!(proxy_off_sentinel(" OFF "));
        assert!(!proxy_off_sentinel("http://127.0.0.1:7890"));
        assert_eq!(
            split_host_port("[::1]:8080"),
            ("::1".to_string(), Some(8080))
        );
        assert_eq!(split_host_port("host"), ("host".to_string(), None));
    }

    #[test]
    fn proxy_mode_parses_custom_off_and_rejects_socks() {
        assert_eq!(proxy_mode_from_raw("").unwrap(), ProxyMode::Off);
        assert_eq!(proxy_mode_from_raw(" 直连 ").unwrap(), ProxyMode::Off);
        assert_eq!(
            proxy_mode_from_raw("http://127.0.0.1:7890").unwrap(),
            ProxyMode::Custom("http://127.0.0.1:7890".to_string())
        );
        assert!(proxy_mode_from_raw("socks5://127.0.0.1:1080").is_err());
    }
}
