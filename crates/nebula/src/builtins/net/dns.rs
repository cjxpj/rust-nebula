use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::Duration;

use hickory_resolver::proto::rr::rdata::TXT;
use hickory_resolver::proto::rr::{RData, RecordType};
use hickory_resolver::TokioResolver;

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

use super::reg;

/// DNS 查询等待上限：hickory 自身有单次查询超时，这里再兜底，避免进程被卡死。
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

pub fn register() {
    reg("解析域名", 2, false, dns_resolve);
    reg("域名解析", 2, false, dns_resolve);
    reg("DNS解析", 2, false, dns_resolve);
}

/// 进程级专用 tokio 运行时：hickory 0.26 只提供 async 接口，内置函数是同步的，
/// 用独立运行时执行查询，避免与宿主运行时嵌套 block_on。
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("创建 DNS 运行时失败")
    })
}

/// 进程级解析器（构造时读取系统 DNS 配置）。初始化失败时退化为「始终返回 []」。
fn resolver() -> Option<&'static TokioResolver> {
    static R: OnceLock<Option<TokioResolver>> = OnceLock::new();
    R.get_or_init(|| TokioResolver::builder_tokio().ok()?.build().ok())
        .as_ref()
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

    // 查询放到专用运行时里执行，调用线程用通道等待并带超时。
    let (tx, rx) = std::sync::mpsc::channel();
    runtime().spawn(async move {
        let _ = tx.send(lookup(&name, &typ).await);
    });
    let out = rx
        .recv_timeout(LOOKUP_TIMEOUT)
        .ok()
        .flatten()
        .unwrap_or_default();
    Ok(json_of(out))
}

async fn lookup(name: &str, typ: &str) -> Option<Vec<String>> {
    let resolver = resolver()?;
    Some(match typ {
        "A" | "IPV4" => answers(resolver, name, RecordType::A)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::A(ip) => Some(ip.0.to_string()),
                _ => None,
            })
            .collect(),
        "AAAA" | "IPV6" => answers(resolver, name, RecordType::AAAA)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::AAAA(ip) => Some(ip.0.to_string()),
                _ => None,
            })
            .collect(),
        "IP" => resolver
            .lookup_ip(name)
            .await
            .map(|l| l.iter().map(|ip| ip.to_string()).collect())
            .unwrap_or_default(),
        "CNAME" => answers(resolver, name, RecordType::CNAME)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::CNAME(v) => Some(trim_dot(&v.0.to_string())),
                _ => None,
            })
            .collect(),
        "MX" => answers(resolver, name, RecordType::MX)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::MX(mx) => Some(trim_dot(&mx.exchange.to_string())),
                _ => None,
            })
            .collect(),
        "NS" => answers(resolver, name, RecordType::NS)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::NS(ns) => Some(trim_dot(&ns.0.to_string())),
                _ => None,
            })
            .collect(),
        "TXT" => answers(resolver, name, RecordType::TXT)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::TXT(txt) => Some(txt_text(&txt)),
                _ => None,
            })
            .collect(),
        "SRV" => answers(resolver, name, RecordType::SRV)
            .await
            .into_iter()
            .filter_map(|rdata| match rdata {
                RData::SRV(srv) => Some(trim_dot(&srv.target.to_string())),
                _ => None,
            })
            .collect(),
        "PTR" => match name.parse::<IpAddr>() {
            Ok(ip) => answers(resolver, &reverse_name(ip), RecordType::PTR)
                .await
                .into_iter()
                .filter_map(|rdata| match rdata {
                    RData::PTR(ptr) => Some(trim_dot(&ptr.0.to_string())),
                    _ => None,
                })
                .collect(),
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    })
}

/// 按记录类型取应答中的 RData；查询失败按空结果处理（与原同步接口一致）。
async fn answers(resolver: &TokioResolver, name: &str, typ: RecordType) -> Vec<RData> {
    resolver
        .lookup(name, typ)
        .await
        .map(|lookup| {
            lookup
                .answers()
                .iter()
                .map(|record| record.data.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// TXT 记录的一串字符串块拼接为一个文本。
fn txt_text(txt: &TXT) -> String {
    let mut s = String::new();
    for chunk in &txt.txt_data {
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

fn json_of(out: Vec<String>) -> Value {
    Value::Str(serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string()))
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

/// IPv4 / IPv6 地址 → 反向解析域名（in-addr.arpa / ip6.arpa）。
fn reverse_name(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.{}.in-addr.arpa.", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v6) => {
            let mut s = String::with_capacity(74);
            for b in v6.octets().iter().rev() {
                s.push_str(&format!("{:x}.{:x}.", b & 0x0f, b >> 4));
            }
            s.push_str("ip6.arpa.");
            s
        }
    }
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
