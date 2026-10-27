use std::net::IpAddr;
use std::sync::OnceLock;

use hickory_resolver::proto::rr::rdata::TXT;
use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::Resolver;

use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

use super::reg;

pub fn register() {
    reg("解析域名", 2, false, dns_resolve);
    reg("域名解析", 2, false, dns_resolve);
    reg("DNS解析", 2, false, dns_resolve);
}

/// 进程级同步解析器（构造时读取系统 DNS 配置）。初始化失败时退化为「始终返回 []」。
fn resolver() -> Option<&'static Resolver> {
    static R: OnceLock<Option<Resolver>> = OnceLock::new();
    R.get_or_init(|| Resolver::from_system_conf().ok()).as_ref()
}

fn dns_resolve(d: &mut DicInputs) -> Result<Value> {
    let name = dns_host_of(&d.inputs.string(1));
    if name.is_empty() {
        return Ok(empty());
    }
    let mut typ = d.inputs.string_default(2, "A").trim().to_uppercase();
    if typ.is_empty() {
        typ = "A".to_string();
    }
    let Some(resolver) = resolver() else {
        return Ok(empty());
    };

    let out: Vec<String> = match typ.as_str() {
        "A" | "IPV4" => resolver
            .ipv4_lookup(name.as_str())
            .map(|l| l.iter().map(|ip| ip.to_string()).collect())
            .unwrap_or_default(),
        "AAAA" | "IPV6" => resolver
            .ipv6_lookup(name.as_str())
            .map(|l| l.iter().map(|ip| ip.to_string()).collect())
            .unwrap_or_default(),
        "IP" => {
            let mut out: Vec<String> = resolver
                .ipv4_lookup(name.as_str())
                .map(|l| l.iter().map(|ip| ip.to_string()).collect())
                .unwrap_or_default();
            if let Ok(l) = resolver.ipv6_lookup(name.as_str()) {
                out.extend(l.iter().map(|ip| ip.to_string()));
            }
            out
        }
        "CNAME" => resolver
            .lookup(name.as_str(), RecordType::CNAME)
            .map(|l| {
                l.iter()
                    .filter_map(|rdata| match rdata {
                        RData::CNAME(v) => Some(trim_dot(&v.0.to_string())),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        "MX" => resolver
            .mx_lookup(name.as_str())
            .map(|l| {
                l.iter()
                    .map(|mx| trim_dot(&mx.exchange().to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        "NS" => resolver
            .ns_lookup(name.as_str())
            .map(|l| l.iter().map(|ns| trim_dot(&ns.0.to_string())).collect())
            .unwrap_or_default(),
        "TXT" => resolver
            .txt_lookup(name.as_str())
            .map(|l| l.iter().map(txt_text).collect())
            .unwrap_or_default(),
        "SRV" => resolver
            .srv_lookup(name.as_str())
            .map(|l| {
                l.iter()
                    .map(|srv| trim_dot(&srv.target().to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        "PTR" => match name.parse::<IpAddr>() {
            Ok(ip) => resolver
                .reverse_lookup(ip)
                .map(|l| l.iter().map(|ptr| trim_dot(&ptr.0.to_string())).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    };

    Ok(json_of(out))
}

/// TXT 记录的一串字符串块拼接为一个文本。
fn txt_text(txt: &TXT) -> String {
    let mut s = String::new();
    for chunk in txt.txt_data() {
        s.push_str(&String::from_utf8_lossy(chunk));
    }
    s
}

fn trim_dot(s: &str) -> String {
    s.trim_end_matches('.').to_string()
}

fn empty() -> Value {
    Value::Str("[]".to_string())
}

/// 记录列表编码为 JSON 数组字符串；空列表返回 []。
fn json_of(list: Vec<String>) -> Value {
    if list.is_empty() {
        return empty();
    }
    Value::Str(serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string()))
}

/// 从任意输入中提取主机名，兼容 https://host/path、host:port、[::1]:port 等写法。
fn dns_host_of(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return String::new();
    }
    if let Some(i) = s.find("://") {
        s = s[i + 3..].to_string();
    }
    if let Some(i) = s.find(|c| c == '/' || c == '?' || c == '#') {
        s = s[..i].to_string();
    }
    if let Some(i) = s.rfind('@') {
        s = s[i + 1..].to_string();
    }
    if let Some(h) = split_host_port(&s) {
        s = h;
    } else if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
        s = s[1..s.len() - 1].to_string();
    }
    s.trim().trim_end_matches('.').to_string()
}

fn split_host_port(s: &str) -> Option<String> {
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return Some(rest[..end].to_string());
        }
    }
    if let Some(i) = s.rfind(':') {
        let host = &s[..i];
        let port = &s[i + 1..];
        if !host.contains(':') && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            return Some(host.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::dns_host_of;

    #[test]
    fn dns_host_of_extracts_host() {
        assert_eq!(dns_host_of("https://example.com/path?x=1"), "example.com");
        assert_eq!(dns_host_of("example.com:8080"), "example.com");
        assert_eq!(dns_host_of("[::1]:80"), "::1");
        assert_eq!(dns_host_of("user@example.com"), "example.com");
        assert_eq!(dns_host_of(" example.com. "), "example.com");
        assert_eq!(dns_host_of(""), "");
    }
}
