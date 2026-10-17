//! 网络域。
//!
//! 移植说明：
//!   - 以配置（`private/system/config.yaml`）为唯一持久化载体的接口全部等价实现：
//!     防火墙/IP 黑名单、Ngrok 配置、HTTPS 证书生成/导入。
//!   - HTTPS 系统证书库（Windows 证书存储）通过 `powershell` 枚举，等价实现 `list_system_certs`；
//!     导出（`extract_system_cert`）从证书库直接取证书 DER 与私钥（PKCS#8 私钥或 CSP
//!     PRIVATEKEYBLOB），在 Rust 侧转为 PEM，并做「证书/私钥公钥一致」校验（本机无 pkcs12/openssl 依赖）。
//!   - Ngrok / FRP 隧道无等价库；
//!     这里改用 `std::process::Command` 调用外部 `ngrok` 可执行程序并解析输出（尽力等价）。
//!   - 函数服务器 / WebSocket 服务列表来源于引擎已注册的 HTTP 服务器注册表
//!     （`httpd::all()` / `httpd::core_server()`）。
//!   - 云工具相关 API 与最小 HTTP 内核已拆分到独立插件 `nebula-plugin-cloudtool`。
//!
//! 注：任务描述中提到的「本机 IP / 端口扫描 / HTTP 请求 / 下载」并不存在
//! （本域仅注册 IP 黑名单与防火墙配置），故此处不臆造对应 type。

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::Mutex;

use chrono::{Datelike, Duration, Utc};
use once_cell::sync::Lazy;
use rand::RngCore;
use rcgen::{
    date_time_ymd, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, SanType, PKCS_ECDSA_P256_SHA256,
};
use serde_json::{json, Value};

use nebula_engine::runtime_bus;
use nebula_engine::{ApiRequest, ApiResponse, PluginContext};

use crate::common::{app_dir, b, err, i, ok, reg, s};

// ===================== 配置（config.yaml）读写 =====================
//
// 配置被组织为「节 → 键 → 值」的扁平 YAML。为不破坏文件中其它
// 节/键（可能含更深层结构），这里采用「按行定位节 + 替换/追加键行」的方式就地更新。

const CONFIG_PATH: &str = "private/system/config.yaml";

fn config_file() -> PathBuf {
    app_dir().join(CONFIG_PATH)
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        let inner = &s[1..s.len() - 1];
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    s.to_string()
}

fn yaml_value(v: &str) -> String {
    let needs = v.is_empty()
        || v.trim() != v
        || v.contains(": ")
        || v.starts_with('#')
        || v.contains(" #")
        || v.starts_with('"')
        || v.starts_with('\'')
        || v.starts_with('[')
        || v.starts_with('{')
        || v.starts_with('-')
        || v.starts_with('@');
    if needs {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

/// 读取指定节的键值；不存在返回 `None`。
fn cfg_get(section: &str, key: &str) -> Option<String> {
    let text = fs::read_to_string(config_file()).ok()?;
    let sec_header = format!("{}:", section);
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if indent == 0 {
            in_section = trimmed.trim_end() == sec_header;
            continue;
        }
        if in_section {
            if let Some(colon) = trimmed.find(':') {
                if trimmed[..colon].trim() == key {
                    return Some(unquote(&trimmed[colon + 1..]));
                }
            }
        }
    }
    None
}

fn cfg_get_str(section: &str, key: &str) -> String {
    cfg_get(section, key).unwrap_or_default()
}

fn cfg_get_bool(section: &str, key: &str, default: bool) -> bool {
    match cfg_get(section, key) {
        Some(v) => {
            let lv = v.trim().to_lowercase();
            matches!(lv.as_str(), "true" | "1" | "yes" | "on")
        }
        None => default,
    }
}

/// 写入指定节的键值（就地更新，保留文件其它内容）。
fn cfg_set(section: &str, key: &str, value: &str) -> Result<(), String> {
    let path = config_file();
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let sec_header = format!("{}:", section);
    let kv_line = format!("  {}: {}", key, yaml_value(value));

    let sec_start = lines.iter().position(|l| l.trim_end() == sec_header);
    match sec_start {
        Some(start) => {
            // 节体结束：下一个缩进为 0 的非空行
            let mut sec_end = lines.len();
            for idx in (start + 1)..lines.len() {
                let l = &lines[idx];
                if l.trim().is_empty() {
                    continue;
                }
                if l.len() - l.trim_start().len() == 0 {
                    sec_end = idx;
                    break;
                }
            }
            // 查找已有键行
            let mut found = false;
            for idx in (start + 1)..sec_end {
                let t = lines[idx].trim_start();
                if let Some(colon) = t.find(':') {
                    if t[..colon].trim() == key {
                        lines[idx] = kv_line.clone();
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                lines.insert(sec_end, kv_line);
            }
        }
        None => {
            while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(sec_header);
            lines.push(kv_line);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&path, out).map_err(|e| e.to_string())
}

fn ok_status() -> ApiResponse {
    ok(json!({}))
}

// ===================== 网络：IP 黑名单 / 防火墙 =====================

fn ip_blacklist_path() -> PathBuf {
    app_dir()
        .join("private")
        .join("system")
        .join("ip_blacklist.json")
}

fn load_ip_blacklist() -> Vec<String> {
    let text = fs::read_to_string(ip_blacklist_path()).unwrap_or_default();
    if text.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<String>>(&text).unwrap_or_default()
}

fn save_ip_blacklist(list: &[String]) {
    let path = ip_blacklist_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(
        &path,
        serde_json::to_string(list).unwrap_or_else(|_| "[]".into()),
    );
}

fn ip_blacklist_list(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(json!(load_ip_blacklist()))
}

fn ip_blacklist_add(req: &ApiRequest) -> ApiResponse {
    let ip = s(req, "ip");
    let ip = ip.trim().to_string();
    if ip.is_empty() {
        return err("invalid ip");
    }
    let mut list = load_ip_blacklist();
    if !list.iter().any(|x| x == &ip) {
        list.push(ip.clone());
    }
    save_ip_blacklist(&list);
    // 广播安全事件。
    runtime_bus::notify("ip_blacklist", &format!("已加入 IP 黑名单：{}", ip));
    ok_status()
}

fn ip_blacklist_remove(req: &ApiRequest) -> ApiResponse {
    let ip = s(req, "ip");
    let ip = ip.trim().to_string();
    if ip.is_empty() {
        return err("invalid ip");
    }
    let mut list = load_ip_blacklist();
    list.retain(|x| x != &ip);
    save_ip_blacklist(&list);
    runtime_bus::notify("ip_blacklist", &format!("已移出 IP 黑名单：{}", ip));
    ok_status()
}

fn firewall_get_config(_req: &ApiRequest) -> ApiResponse {
    let enabled = cfg_get_bool("防火墙", "启用", false);
    let dic_path = cfg_get_str("防火墙", "词库");
    ApiResponse::ok(json!({ "enabled": enabled, "dic_path": dic_path }))
}

fn firewall_save_config(req: &ApiRequest) -> ApiResponse {
    let enabled = b(req, "enabled");
    let dic_path = s(req, "dic_path");
    if let Err(e) = cfg_set("防火墙", "启用", if enabled { "true" } else { "false" }) {
        return err(format!("保存失败: {}", e));
    }
    if let Err(e) = cfg_set("防火墙", "词库", &dic_path) {
        return err(format!("保存失败: {}", e));
    }
    ok_status()
}

// ===================== Ngrok =====================

static NGROK_CHILD: Lazy<Mutex<Option<Child>>> = Lazy::new(|| Mutex::new(None));

fn stop_ngrok() {
    if let Ok(mut guard) = NGROK_CHILD.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 从一行输出中提取 http(s) URL。
fn extract_url(line: &str) -> Option<String> {
    for prefix in ["https://", "http://"] {
        if let Some(pos) = line.find(prefix) {
            let rest = &line[pos..];
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}')
                .unwrap_or(rest.len());
            let u = &rest[..end];
            if u.len() > prefix.len() {
                return Some(u.to_string());
            }
        }
    }
    None
}

/// 调用外部 `ngrok` 程序开启 HTTP 隧道，解析输出中的公网地址。
///
/// Rust 无等价库，这里改为外部进程（尽力等价）。
/// 需要本机已安装 ngrok 且在 PATH 中（或为 `ngrok.exe`）。
fn start_ngrok(local: &str, token: &str, domain: &str) -> Result<String, String> {
    stop_ngrok();

    let mut args: Vec<String> = vec![
        "http".to_string(),
        local.to_string(),
        "--log".to_string(),
        "stdout".to_string(),
        "--log-format".to_string(),
        "json".to_string(),
    ];
    if !domain.trim().is_empty() {
        args.push(format!("--domain={}", domain.trim()));
    }
    if !token.trim().is_empty() {
        args.push(format!("--authtoken={}", token.trim()));
    }

    let mut child = Command::new("ngrok")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("启动 ngrok 失败（未安装或不在 PATH）：{}", e))?;

    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(out) = stdout {
        std::thread::spawn(move || {
            use std::io::BufRead;
            let reader = std::io::BufReader::new(out);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    let mut url = String::new();
    let mut fallback: Option<String> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_millis(300)) {
            Ok(line) => {
                let lower = line.to_lowercase();
                if lower.contains("\"url\"")
                    || lower.contains("forwarding")
                    || lower.contains("started")
                {
                    if let Some(u) = extract_url(&line) {
                        url = u;
                        break;
                    }
                }
                if fallback.is_none() {
                    fallback = extract_url(&line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if url.is_empty() {
        if let Some(f) = fallback {
            url = f;
        }
    }

    if url.is_empty() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("ngrok 启动后未能解析到公网地址（输出格式不兼容或需登录认证）".to_string());
    }

    if let Ok(mut guard) = NGROK_CHILD.lock() {
        *guard = Some(child);
    }
    Ok(url)
}

/// 本地转发目标：显式地址优先；否则取核心服务器地址（`httpd::core_server()`）并归一到本机回环。
fn ngrok_local(server_addr: &str) -> String {
    let a = server_addr.trim();
    if !a.is_empty() {
        return a.to_string();
    }
    if let Some(s) = nebula_engine::httpd::core_server() {
        return local_host_addr(&s.addr());
    }
    "127.0.0.1:8080".to_string()
}

/// 把 `0.0.0.0:port` / `[::]:port` 归一为 `127.0.0.1:port`（隧道转发到本机回环）。
fn local_host_addr(addr: &str) -> String {
    let a = addr.trim();
    if let Some(rest) = a.strip_prefix("0.0.0.0:") {
        return format!("127.0.0.1:{}", rest);
    }
    if let Some(rest) = a.strip_prefix("[::]:") {
        return format!("127.0.0.1:{}", rest);
    }
    a.to_string()
}

fn ngrok_start_from_cfg(server_addr: &str) -> ApiResponse {
    let token = cfg_get_str("Ngrok", "密钥");
    let domain = cfg_get_str("Ngrok", "访问链接");
    match start_ngrok(&ngrok_local(server_addr), &token, &domain) {
        Ok(url) => ok(json!({ "url": url })),
        Err(e) => err(e),
    }
}

fn ngrok_get(_req: &ApiRequest) -> ApiResponse {
    ApiResponse::ok(json!({
        "open": cfg_get_bool("Ngrok", "启用", false),
        "token": cfg_get_str("Ngrok", "密钥"),
        "domain": cfg_get_str("Ngrok", "访问链接"),
        "server_addr": cfg_get_str("Ngrok", "服务器"),
    }))
}

fn ngrok_save(req: &ApiRequest) -> ApiResponse {
    let open = b(req, "open");
    let token = s(req, "token");
    let domain = s(req, "domain");
    let server_addr = s(req, "server_addr");

    if let Err(e) = cfg_set("Ngrok", "启用", if open { "true" } else { "false" }) {
        return err(format!("保存失败: {}", e));
    }
    let _ = cfg_set("Ngrok", "密钥", &token);
    let _ = cfg_set("Ngrok", "访问链接", &domain);
    let _ = cfg_set("Ngrok", "服务器", &server_addr);

    if open {
        ngrok_start_from_cfg(&server_addr)
    } else {
        stop_ngrok();
        ok_status()
    }
}

fn ngrok_toggle(req: &ApiRequest) -> ApiResponse {
    let open = b(req, "open");
    if let Err(e) = cfg_set("Ngrok", "启用", if open { "true" } else { "false" }) {
        return err(format!("保存失败: {}", e));
    }
    if open {
        let server_addr = cfg_get_str("Ngrok", "服务器");
        ngrok_start_from_cfg(&server_addr)
    } else {
        stop_ngrok();
        ok_status()
    }
}

// ===================== FRP =====================
//
// FRP 未注册任何 OPUI API type，是 BeerWebFrp 客户端的运行期基础设施
// （StartServerFrp / StopServerFrp），无 HTTP 入口，因此此处无 type 需要注册。
// 说明：BeerWebFrp 是私有隧道协议，其客户端由 opui 插件 `tunnel.rs` 原生实现
// （tungstenite 握手 + HTTP/WS 反向代理）；启停入口为词库函数 `$服务器.设置BeerFrp$`。
// 本模块 `save_func_server` 仅更新 frp_* 字段。

// ===================== HTTPS 证书 =====================

fn https_dir() -> PathBuf {
    let dir = app_dir().join("private").join("https");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn write_cert_files(cert_pem: &str, key_pem: &str) -> Result<(String, String), String> {
    let dir = https_dir();
    fs::write(dir.join("cert.pem"), cert_pem.as_bytes()).map_err(|e| e.to_string())?;
    fs::write(dir.join("key.pem"), key_pem.as_bytes()).map_err(|e| e.to_string())?;
    Ok((
        "private/https/cert.pem".to_string(),
        "private/https/key.pem".to_string(),
    ))
}

/// 用 rcgen 生成自签名证书（P256 / ECDSA）。
fn generate_self_signed(cn: &str, days: i64) -> Result<(String, String), String> {
    let cn = if cn.trim().is_empty() {
        "localhost".to_string()
    } else {
        cn.trim().to_string()
    };
    let days = if days <= 0 { 3650 } else { days };

    let mut params = CertificateParams::new(vec![cn.clone(), "localhost".to_string()])
        .map_err(|e| e.to_string())?;
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, cn.clone());
    params
        .distinguished_name
        .push(DnType::OrganizationName, "Nebula");
    params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::from([127, 0, 0, 1])));
    params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::from([
            0u16, 0, 0, 0, 0, 0, 0, 1,
        ])));

    let now = Utc::now();
    let nb = now - Duration::hours(1);
    let na = now + Duration::days(days);
    params.not_before = date_time_ymd(nb.year(), nb.month() as u8, nb.day() as u8);
    params.not_after = date_time_ymd(na.year(), na.month() as u8, na.day() as u8);
    params.key_usages = vec![
        KeyUsagePurpose::KeyEncipherment,
        KeyUsagePurpose::DigitalSignature,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.is_ca = IsCa::ExplicitNoCa;

    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
    let cert = params.self_signed(&key_pair).map_err(|e| e.to_string())?;
    Ok((cert.pem(), key_pair.serialize_pem()))
}

fn https_gen(req: &ApiRequest) -> ApiResponse {
    let cn = s(req, "cn");
    let days = i(req, "days");
    match generate_self_signed(&cn, days) {
        Ok((cert, key)) => match write_cert_files(&cert, &key) {
            Ok((cert_file, key_file)) => {
                ok(json!({ "cert_file": cert_file, "key_file": key_file }))
            }
            Err(e) => err(format!("证书保存失败: {}", e)),
        },
        Err(e) => err(format!("证书生成失败: {}", e)),
    }
}

fn https_import(req: &ApiRequest) -> ApiResponse {
    let cert = s(req, "cert");
    let key = s(req, "key");
    if !cert.contains("-----BEGIN CERTIFICATE-----") || !key.contains("-----BEGIN") {
        return err("证书内容格式不正确");
    }
    // 校验证书与私钥是否匹配（比对 X.509 公钥与私钥推导出的公钥）。
    if !cert_key_match(&cert, &key) {
        return err("证书与密钥不匹配");
    }
    match write_cert_files(&cert, &key) {
        Ok((cert_file, key_file)) => ok(json!({ "cert_file": cert_file, "key_file": key_file })),
        Err(e) => err(e),
    }
}

/// 枚举 Windows 系统证书库（当前用户 + 本地计算机的个人证书，仅含私钥）。
fn list_system_certs() -> Result<Value, String> {
    if !cfg!(windows) {
        return Err("系统证书库提取仅支持 Windows 平台".to_string());
    }
    let ps = r#"$r = @(); Get-ChildItem Cert:\CurrentUser\My, Cert:\LocalMachine\My -ErrorAction SilentlyContinue | Where-Object { $_.HasPrivateKey } | ForEach-Object { $r += [PSCustomObject]@{ thumbprint=$_.Thumbprint; subject=$_.Subject; issuer=$_.Issuer; not_after=$_.NotAfter.ToString('yyyy-MM-dd'); has_private_key=$_.HasPrivateKey.ToString(); store=if($_.PSPath -match 'CurrentUser'){'user'}else{'machine'} } }; $r | ConvertTo-Json -Compress -Depth 3"#;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
        .map_err(|e| format!("读取系统证书库失败: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "读取系统证书库失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout)
        .trim_start_matches('\u{feff}')
        .trim()
        .to_string();
    if text.is_empty() || text == "null" {
        return Ok(Value::Array(vec![]));
    }
    let text = if text.starts_with('[') {
        text
    } else {
        format!("[{}]", text)
    };
    serde_json::from_str(&text).map_err(|e| format!("解析系统证书失败: {}", e))
}

fn https_list(_req: &ApiRequest) -> ApiResponse {
    match list_system_certs() {
        Ok(certs) => ok(json!({ "certs": certs })),
        Err(e) => err(e),
    }
}

#[allow(dead_code)]
fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|x| format!("{:02x}", x)).collect()
}

/// 从 Windows 证书库按指纹导出证书与私钥（PEM）。
///
/// 本机无 pkcs12/openssl 依赖：证书经 `RawData`(DER) 直取；私钥优先 `.NET` 的
/// `ExportPkcs8PrivateKey`（.NET Core），回退 CSP `ExportCspBlob`（.NET Framework），
/// 在 Rust 侧统一转为 PKCS#8 PEM，并做公钥一致性校验。
/// （仅支持 RSA 私钥；ECDSA 证书因 .NET Framework 无法导出 PKCS#8/EC 私钥而返回明确错误。）
fn extract_system_cert(thumbprint: &str) -> Result<(String, String), String> {
    if !cfg!(windows) {
        return Err("系统证书库提取仅支持 Windows 平台".to_string());
    }
    let tb = thumbprint.trim().to_uppercase();
    if tb.is_empty() {
        return Err("证书指纹不能为空".to_string());
    }
    if !tb.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("证书指纹格式不正确".to_string());
    }

    let ps = format!(
        "$ErrorActionPreference='Stop'; \
         $c = Get-ChildItem Cert:\\CurrentUser\\My, Cert:\\LocalMachine\\My -ErrorAction SilentlyContinue | Where-Object {{ $_.Thumbprint -eq '{tb}' }} | Select-Object -First 1; \
         if ($null -eq $c) {{ Write-Output 'NOT_FOUND'; exit 1 }}; \
         if (-not $c.HasPrivateKey) {{ Write-Output 'NO_KEY'; exit 1 }}; \
         Write-Output ('CERT:' + [Convert]::ToBase64String($c.RawData)); \
         try {{ $k8 = $c.GetRSAPrivateKey(); Write-Output ('PKCS8:' + [Convert]::ToBase64String($k8.ExportPkcs8PrivateKey())) }} \
         catch {{ try {{ Write-Output ('CSP:' + [Convert]::ToBase64String($c.PrivateKey.ExportCspBlob($false))) }} catch {{ Write-Output 'KEYERR' }} }}"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .map_err(|e| format!("导出证书失败: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if stdout.contains("NOT_FOUND") {
        return Err("证书库中未找到该指纹的证书".to_string());
    }
    if stdout.contains("NO_KEY") {
        return Err("该证书不包含私钥，无法用于 HTTPS".to_string());
    }
    if !out.status.success() && stdout.is_empty() {
        return Err(format!(
            "导出证书失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let mut cert_der: Option<Vec<u8>> = None;
    let mut key_der: Option<Vec<u8>> = None; // 统一为 PKCS#8 DER
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("CERT:") {
            cert_der = decode_b64(v);
        } else if let Some(v) = line.strip_prefix("PKCS8:") {
            key_der = decode_b64(v);
        } else if let Some(v) = line.strip_prefix("CSP:") {
            if let Some(blob) = decode_b64(v) {
                let pkcs1 = csp_blob_to_pkcs1(&blob)?;
                key_der = Some(pkcs1_to_pkcs8(&pkcs1));
            }
        } else if line == "KEYERR" {
            return Err("导出私钥失败：证书私钥不可导出或类型不受支持（仅支持 RSA）".to_string());
        }
    }

    let cert_der = cert_der.ok_or_else(|| "导出证书失败: 未获得证书数据".to_string())?;
    let key_der =
        key_der.ok_or_else(|| "导出私钥失败: 未获得私钥数据（仅支持 RSA）".to_string())?;
    let cert_pem = der_to_pem("CERTIFICATE", &cert_der);
    let key_pem = der_to_pem("PRIVATE KEY", &key_der);
    if !cert_key_match(&cert_pem, &key_pem) {
        return Err("导出内容校验失败：证书与私钥不匹配".to_string());
    }
    Ok((cert_pem, key_pem))
}

// ===================== PEM / DER 工具（证书与私钥转换、公钥校验） =====================

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .ok()
}

/// 将 DER 字节封装成 PEM 文本（每行 64 字符）。
fn der_to_pem(label: &str, der: &[u8]) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {}-----\n", label);
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {}-----\n", label));
    out
}

/// 解析 PEM，返回第一个匹配 `want`（不区分大小写；`want` 为空表示任意块）的 (label, DER)。
fn pem_decode(text: &str, want: &[&str]) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let mut label: Option<String> = None;
    let mut b64 = String::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("-----BEGIN ") {
            if let Some(name) = rest.strip_suffix("-----") {
                label = Some(name.trim().to_string());
                b64.clear();
            }
        } else if l.starts_with("-----END ") {
            if let Some(name) = label.take() {
                let matched = want.is_empty() || want.iter().any(|w| w.eq_ignore_ascii_case(&name));
                if matched {
                    let der = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .ok()?;
                    return Some((name, der));
                }
            }
            b64.clear();
        } else if label.is_some() {
            b64.push_str(l);
        }
    }
    None
}

/// 读取一个 DER TLV，返回 (tag, value, rest)。
fn der_read(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    if b.len() < 2 {
        return None;
    }
    let tag = b[0];
    let (len, hdr) = if b[1] < 0x80 {
        (b[1] as usize, 2usize)
    } else {
        let n = (b[1] & 0x7f) as usize;
        if n == 0 || n > 4 || b.len() < 2 + n {
            return None;
        }
        let mut l = 0usize;
        for i in 0..n {
            l = (l << 8) | b[2 + i] as usize;
        }
        (l, 2 + n)
    };
    if b.len() < hdr + len {
        return None;
    }
    Some((tag, &b[hdr..hdr + len], &b[hdr + len..]))
}

fn der_len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        vec![n as u8]
    } else {
        let mut bytes = Vec::new();
        let mut v = n;
        while v > 0 {
            bytes.push((v & 0xff) as u8);
            v >>= 8;
        }
        bytes.reverse();
        let mut o = vec![0x80 | bytes.len() as u8];
        o.extend(bytes);
        o
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut o = vec![tag];
    o.extend(der_len(content.len()));
    o.extend_from_slice(content);
    o
}

/// 把一个大端整数（可含前导 0）编码成 DER INTEGER。
fn der_int_be(be: &[u8]) -> Vec<u8> {
    let mut v: &[u8] = be;
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    if v.is_empty() {
        return der_tlv(0x02, &[0]);
    }
    if v[0] & 0x80 != 0 {
        let mut c = vec![0u8];
        c.extend_from_slice(v);
        der_tlv(0x02, &c)
    } else {
        der_tlv(0x02, v)
    }
}

const OID_RSA: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC: [u8; 7] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

fn der_first_oid(alg: &[u8]) -> Option<Vec<u8>> {
    let (tag, val, _) = der_read(alg)?;
    if tag == 0x06 {
        Some(val.to_vec())
    } else {
        None
    }
}

/// 从 X.509 证书 DER 中提取 SubjectPublicKeyInfo 的 subjectPublicKey 原始字节
/// （BIT STRING 内容去掉首个「未用比特数」字节）。
fn cert_subject_public_key(cert_der: &[u8]) -> Option<Vec<u8>> {
    let (0x30, cert_body, _) = der_read(cert_der)? else {
        return None;
    };
    let (0x30, tbs, _) = der_read(cert_body)? else {
        return None;
    };
    let mut rest = tbs;
    while !rest.is_empty() {
        let (tag, val, r) = der_read(rest)?;
        if tag == 0x30 {
            if let Some((0x30, alg, after)) = der_read(val) {
                if let Some(oid) = der_first_oid(alg) {
                    if oid == OID_RSA || oid == OID_EC {
                        if let Some((0x03, bits, _)) = der_read(after) {
                            if !bits.is_empty() {
                                return Some(bits[1..].to_vec());
                            }
                        }
                    }
                }
            }
        }
        rest = r;
    }
    None
}

/// 由 RSA PKCS#1 私钥（DER）构造 RSAPublicKey（`SEQUENCE { n, e }`）DER。
fn rsa_pkcs1_public_bytes(pkcs1: &[u8]) -> Option<Vec<u8>> {
    let (0x30, body, _) = der_read(pkcs1)? else {
        return None;
    };
    let (_t, _ver, r1) = der_read(body)?;
    let (0x02, n, r2) = der_read(r1)? else {
        return None;
    };
    let (0x02, e, _r3) = der_read(r2)? else {
        return None;
    };
    let mut seq = Vec::new();
    seq.extend(der_int_be(n));
    seq.extend(der_int_be(e));
    Some(der_tlv(0x30, &seq))
}

/// 由 EC SEC1 私钥（DER）提取 [1] 公钥 BIT STRING 内容（去掉「未用比特数」字节）。
fn ec_sec1_public_bytes(sec1: &[u8]) -> Option<Vec<u8>> {
    let (0x30, body, _) = der_read(sec1)? else {
        return None;
    };
    let (_t, _ver, r1) = der_read(body)?;
    let (_t, _priv, mut rest) = der_read(r1)?;
    while !rest.is_empty() {
        let (tag, val, r) = der_read(rest)?;
        if tag == 0xa1 {
            let (0x03, bits, _) = der_read(val)? else {
                return None;
            };
            if !bits.is_empty() {
                return Some(bits[1..].to_vec());
            }
        }
        rest = r;
    }
    None
}

/// 由 PKCS#8 私钥（DER）推导其公钥原始字节。
fn pkcs8_public_bytes(pkcs8: &[u8]) -> Option<Vec<u8>> {
    let (0x30, body, _) = der_read(pkcs8)? else {
        return None;
    };
    let (_t, _ver, r1) = der_read(body)?;
    let (0x30, alg, r2) = der_read(r1)? else {
        return None;
    };
    let (0x04, inner, _) = der_read(r2)? else {
        return None;
    };
    let oid = der_first_oid(alg)?;
    if oid == OID_RSA {
        rsa_pkcs1_public_bytes(inner)
    } else if oid == OID_EC {
        ec_sec1_public_bytes(inner)
    } else {
        None
    }
}

/// 从私钥 PEM 文本推导其公钥原始字节（RSA → RSAPublicKey DER；EC → 公钥点）。
fn key_public_bytes(key_pem: &str) -> Option<Vec<u8>> {
    let (label, der) = pem_decode(
        key_pem,
        &["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"],
    )?;
    match label.as_str() {
        "RSA PRIVATE KEY" => rsa_pkcs1_public_bytes(&der),
        "EC PRIVATE KEY" => ec_sec1_public_bytes(&der),
        "PRIVATE KEY" => pkcs8_public_bytes(&der),
        _ => None,
    }
}

/// 校验证书与私钥是否匹配：比对证书 X.509 公钥与私钥推导出的公钥。
/// 无法解析（非 RSA/EC 或格式异常）时返回 `true`，保持既有「仅校验 PEM 头」的宽松行为。
fn cert_key_match(cert_pem: &str, key_pem: &str) -> bool {
    let Some((_l, cert_der)) = pem_decode(cert_pem, &["CERTIFICATE"]) else {
        return true;
    };
    let Some(cert_pub) = cert_subject_public_key(&cert_der) else {
        return true;
    };
    let Some(key_pub) = key_public_bytes(key_pem) else {
        return true;
    };
    cert_pub == key_pub
}

/// 把 CryptoAPI `PRIVATEKEYBLOB`（RSA2，小端）转换为 PKCS#1 RSAPrivateKey DER。
fn csp_blob_to_pkcs1(blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.len() < 20 {
        return Err("CSP 私钥 blob 过短".to_string());
    }
    let magic = u32::from_le_bytes([blob[8], blob[9], blob[10], blob[11]]);
    if magic != 0x3241_5352 {
        return Err("非 RSA 私钥（CSP blob magic 不匹配）".to_string());
    }
    let bitlen = u32::from_le_bytes([blob[12], blob[13], blob[14], blob[15]]) as usize;
    let pubexp = u32::from_le_bytes([blob[16], blob[17], blob[18], blob[19]]);
    let n_half = bitlen / 16;
    let n_full = bitlen / 8;
    let need = 20 + n_full + 5 * n_half + n_full;
    if bitlen == 0 || blob.len() < need {
        return Err("CSP 私钥 blob 长度不足".to_string());
    }
    let mut off = 20;
    let take = |off: &mut usize, n: usize| -> Vec<u8> {
        let v = blob[*off..*off + n].to_vec();
        *off += n;
        v
    };
    let rev = |mut v: Vec<u8>| -> Vec<u8> {
        v.reverse();
        v
    };
    let modulus = rev(take(&mut off, n_full));
    let prime1 = rev(take(&mut off, n_half));
    let prime2 = rev(take(&mut off, n_half));
    let exp1 = rev(take(&mut off, n_half));
    let exp2 = rev(take(&mut off, n_half));
    let coeff = rev(take(&mut off, n_half));
    let priv_exp = rev(take(&mut off, n_full));

    let pubexp_be = {
        let mut v = pubexp.to_be_bytes().to_vec();
        while v.len() > 1 && v[0] == 0 {
            v.remove(0);
        }
        v
    };

    let mut seq = Vec::new();
    seq.extend(der_int_be(&[0u8])); // version
    seq.extend(der_int_be(&modulus));
    seq.extend(der_int_be(&pubexp_be));
    seq.extend(der_int_be(&priv_exp));
    seq.extend(der_int_be(&prime1));
    seq.extend(der_int_be(&prime2));
    seq.extend(der_int_be(&exp1));
    seq.extend(der_int_be(&exp2));
    seq.extend(der_int_be(&coeff));
    Ok(der_tlv(0x30, &seq))
}

/// 把 PKCS#1 RSAPrivateKey DER 包成 PKCS#8 PrivateKeyInfo DER。
fn pkcs1_to_pkcs8(pkcs1: &[u8]) -> Vec<u8> {
    // AlgorithmIdentifier: SEQUENCE { OID rsaEncryption, NULL }
    let alg = vec![
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let mut inner = Vec::new();
    inner.extend(der_int_be(&[0u8])); // version 0
    inner.extend(alg);
    inner.extend(der_tlv(0x04, pkcs1)); // OCTET STRING
    der_tlv(0x30, &inner)
}

fn https_extract(req: &ApiRequest) -> ApiResponse {
    let thumbprint = s(req, "thumbprint");
    match extract_system_cert(&thumbprint) {
        Ok((cert, key)) => match write_cert_files(&cert, &key) {
            Ok((cert_file, key_file)) => {
                ok(json!({ "cert_file": cert_file, "key_file": key_file }))
            }
            Err(e) => err(e),
        },
        Err(e) => err(e),
    }
}

// ===================== WebSocket 管理 =====================
//
// 词库引擎「WebSocket」内置函数在运行时写入服务器配置；
// 本实现改为直接读取引擎的运行期 HTTP/WS 服务器注册表（`httpd::all()` / `httpd::core_server()`），
// 核心服务器（OPUI 自身）作为不可关闭项纳入列表。本模块另保留 `WS_LIST` 收纳引擎外的附加项。

#[derive(Clone)]
struct WsEntry {
    addr: String,
    cors: bool,
    open: bool,
}

static WS_LIST: Lazy<Mutex<BTreeMap<String, WsEntry>>> = Lazy::new(|| Mutex::new(BTreeMap::new()));

fn ws_get(_req: &ApiRequest) -> ApiResponse {
    let core = nebula_engine::httpd::core_server()
        .map(|s| s.addr())
        .unwrap_or_default();
    let cors = nebula_engine::httpd::cors_enabled();
    let mut items: Vec<Value> = Vec::new();
    for s in nebula_engine::httpd::all() {
        items.push(json!({
            "addr": s.addr(),
            "cors": cors,
            "open": s.is_running(),
            // 核心服务器（OPUI 自身）不可关闭。
            "closable": !s.is_core(),
            "server_addr": if core.is_empty() { s.addr() } else { core.clone() },
        }));
    }
    // 引擎注册表之外的附加 WS 项。
    for ws in WS_LIST.lock().unwrap().values() {
        items.push(json!({
            "addr": ws.addr,
            "cors": ws.cors,
            "open": ws.open,
            "closable": true,
            "server_addr": core,
        }));
    }
    ApiResponse::ok(json!({ "list": items }))
}

fn ws_close(req: &ApiRequest) -> ApiResponse {
    let addr = s(req, "addr");
    if addr.is_empty() {
        return err("addr is empty");
    }
    if WS_LIST.lock().unwrap().remove(&addr).is_some() {
        return ok_status();
    }
    if let Some(s) = nebula_engine::httpd::get(&addr) {
        if s.is_core() {
            return err("核心服务器不可关闭");
        }
        s.close();
        return ok_status();
    }
    err("服务器不存在")
}

// ===================== 函数服务器 =====================
//
// 词库引擎「服务器」内置函数在运行时填充函数服务器列表；本实现改为读取引擎的
// 运行期服务器注册表（`httpd::all()`），核心服务器即路由词库承载服务器。
// 本模块的 `FUNC_SERVERS` 仅用于收纳引擎外的可写附加项（FRP 等）。

#[derive(Clone, Default)]
struct FuncServer {
    addr: String,
    cors: bool,
    dic_data: String,
    core: bool,
    tls: bool,
    cert_file: String,
    key_file: String,
    frp_open: bool,
    frp_server_addr: String,
    frp_token: String,
    frp_debug: bool,
}

impl FuncServer {
    fn to_json(&self) -> Value {
        json!({
            "addr": self.addr,
            "cors": self.cors,
            "dic_data": self.dic_data,
            "core": self.core,
            "tls": self.tls,
            "cert_file": self.cert_file,
            "key_file": self.key_file,
            "frp_open": self.frp_open,
            "frp_server_addr": self.frp_server_addr,
            "frp_token": self.frp_token,
            "frp_debug": self.frp_debug,
        })
    }
}

static FUNC_SERVERS: Lazy<Mutex<BTreeMap<String, FuncServer>>> =
    Lazy::new(|| Mutex::new(BTreeMap::new()));

fn fs_get(_req: &ApiRequest) -> ApiResponse {
    let mut servers: Vec<Value> = Vec::new();
    for s in nebula_engine::httpd::all() {
        servers.push(json!({
            "addr": s.addr(),
            "cors": nebula_engine::httpd::cors_enabled(),
            "dic_data": s.router_dic().unwrap_or_default(),
            "core": s.is_core(),
            "tls": false,
            "cert_file": "",
            "key_file": "",
            "frp_open": false,
            "frp_server_addr": cfg_get_str("FRP", "服务器"),
            "frp_token": cfg_get_str("FRP", "密钥"),
            "frp_debug": cfg_get_bool("FRP", "调试", false),
        }));
    }
    for v in FUNC_SERVERS.lock().unwrap().values() {
        servers.push(v.to_json());
    }
    ApiResponse::ok(json!({ "servers": servers }))
}

fn fs_save(req: &ApiRequest) -> ApiResponse {
    let addr = s(req, "addr");
    // 本次请求下发的 FRP 配置（前端保存时四个字段均会带上）。
    let req_frp = (
        req.data
            .get("frp_open")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        req.data
            .get("frp_server_addr")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        req.data
            .get("frp_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        req.data
            .get("frp_debug")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    );

    // 引擎内的服务器（如核心服务器）不作为可写项：其配置由词库引擎驱动，
    // 但仍把 FRP 变更联动到隧道启停。
    if !FUNC_SERVERS.lock().unwrap().contains_key(&addr) {
        if nebula_engine::httpd::get(&addr).is_some() {
            nebula_engine::httpd::apply_frp(&addr, req_frp.0, &req_frp.1, &req_frp.2, req_frp.3);
            return ok_status();
        }
        return err("服务器不存在");
    }
    // 附加服务器：应用字段更新后取最终值，再联动隧道。
    let final_frp = {
        let mut map = FUNC_SERVERS.lock().unwrap();
        let entry = map.get_mut(&addr).unwrap();
        if let Some(v) = req.data.get("cors").and_then(|v| v.as_bool()) {
            entry.cors = v;
        }
        if let Some(v) = req.data.get("tls").and_then(|v| v.as_bool()) {
            entry.tls = v;
        }
        if let Some(v) = req.data.get("cert_file").and_then(|v| v.as_str()) {
            entry.cert_file = v.to_string();
        }
        if let Some(v) = req.data.get("key_file").and_then(|v| v.as_str()) {
            entry.key_file = v.to_string();
        }
        if let Some(v) = req.data.get("frp_open").and_then(|v| v.as_bool()) {
            entry.frp_open = v;
        }
        if let Some(v) = req.data.get("frp_server_addr").and_then(|v| v.as_str()) {
            entry.frp_server_addr = v.to_string();
        }
        if let Some(v) = req.data.get("frp_token").and_then(|v| v.as_str()) {
            entry.frp_token = v.to_string();
        }
        if let Some(v) = req.data.get("frp_debug").and_then(|v| v.as_bool()) {
            entry.frp_debug = v;
        }
        (
            entry.frp_open,
            entry.frp_server_addr.clone(),
            entry.frp_token.clone(),
            entry.frp_debug,
        )
    };
    nebula_engine::httpd::apply_frp(&addr, final_frp.0, &final_frp.1, &final_frp.2, final_frp.3);
    ok_status()
}

fn fs_close(req: &ApiRequest) -> ApiResponse {
    let addr = s(req, "addr");
    if FUNC_SERVERS.lock().unwrap().remove(&addr).is_some() {
        nebula_engine::httpd::apply_frp(&addr, false, "", "", false);
        return ok_status();
    }
    if let Some(s) = nebula_engine::httpd::get(&addr) {
        if s.is_core() {
            return err("核心服务器不可关闭");
        }
        s.close();
        nebula_engine::httpd::apply_frp(&addr, false, "", "", false);
        return ok_status();
    }
    err("服务器不存在")
}

// ===================== 注册 =====================

pub fn register(ctx: &PluginContext) {
    // --- 网络：IP 黑名单 / 防火墙 ---
    reg(ctx, &["ip_blacklist_list"], ip_blacklist_list);
    reg(ctx, &["ip_blacklist_add"], ip_blacklist_add);
    reg(ctx, &["ip_blacklist_remove"], ip_blacklist_remove);
    reg(ctx, &["firewall_get_config"], firewall_get_config);
    reg(ctx, &["firewall_save_config"], firewall_save_config);

    // --- Ngrok ---
    reg(ctx, &["get_ngrok"], ngrok_get);
    reg(ctx, &["save_ngrok"], ngrok_save);
    reg(ctx, &["toggle_ngrok"], ngrok_toggle);

    // --- HTTPS 证书 ---
    reg(ctx, &["gen_https_cert"], https_gen);
    reg(ctx, &["import_https_cert"], https_import);
    reg(ctx, &["list_system_certs"], https_list);
    reg(ctx, &["extract_system_cert"], https_extract);

    // --- WebSocket 管理 ---
    reg(ctx, &["get_websocket"], ws_get);
    reg(ctx, &["close_websocket"], ws_close);

    // --- 函数服务器 ---
    reg(ctx, &["get_func_servers"], fs_get);
    reg(ctx, &["save_func_server"], fs_save);
    reg(ctx, &["close_func_server"], fs_close);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拼接多段字节。
    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        let mut o = Vec::new();
        for p in parts {
            o.extend_from_slice(p);
        }
        o
    }

    fn rsa_spki(n: &[u8], e: &[u8]) -> Vec<u8> {
        // AlgorithmIdentifier: SEQUENCE { OID rsaEncryption, NULL }
        let alg = vec![
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05,
            0x00,
        ];
        let mut rsa_pub = Vec::new();
        rsa_pub.extend(der_int_be(n));
        rsa_pub.extend(der_int_be(e));
        let rsa_pub = der_tlv(0x30, &rsa_pub);
        // BIT STRING：首字节 0x00（未用比特数）
        let mut bits = vec![0x00u8];
        bits.extend_from_slice(&rsa_pub);
        let bitstring = der_tlv(0x03, &bits);
        // SubjectPublicKeyInfo: SEQUENCE { AlgorithmIdentifier, BIT STRING }
        der_tlv(0x30, &cat(&[&alg, &bitstring]))
    }

    /// 构造一张最小 X.509 证书 DER：SEQ{ tbs, sigAlg, sigValue }，tbs 内含 RSA SPKI。
    fn fake_cert(n: &[u8], e: &[u8]) -> Vec<u8> {
        let spki = rsa_spki(n, e);
        let tbs = cat(&[
            &der_int_be(&[1]), // serialNumber
            &spki,             // subjectPublicKeyInfo
        ]);
        let tbs = der_tlv(0x30, &tbs);
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, &OID_RSA));
        let sig_val = der_tlv(0x03, &[0x00, 0x01]);
        cat(&[&der_tlv(0x30, &cat(&[&tbs, &sig_alg, &sig_val]))])
    }

    /// 构造与 `fake_cert` 相同公钥的 PKCS#8 私钥 PEM。
    fn fake_key_pem(n: &[u8], e: &[u8]) -> String {
        let d = vec![0x01, 0x02, 0x03];
        let mut seq = Vec::new();
        seq.extend(der_int_be(&[0])); // version
        seq.extend(der_int_be(n));
        seq.extend(der_int_be(e));
        seq.extend(der_int_be(&d));
        let pkcs1 = der_tlv(0x30, &seq);
        der_to_pem("PRIVATE KEY", &pkcs1_to_pkcs8(&pkcs1))
    }

    #[test]
    fn der_int_encoding() {
        assert_eq!(der_int_be(&[0, 1]), vec![0x02, 0x01, 0x01]);
        assert_eq!(der_int_be(&[0x80]), vec![0x02, 0x02, 0x00, 0x80]);
        assert_eq!(der_int_be(&[0u8]), vec![0x02, 0x01, 0x00]);
    }

    #[test]
    fn cert_key_match_rsa_synthetic() {
        let n = [0x80u8, 0x11, 0x22, 0x33];
        let e = [0x01u8, 0x00, 0x01];
        let cert_pem = der_to_pem("CERTIFICATE", &fake_cert(&n, &e));
        let key_pem = fake_key_pem(&n, &e);
        assert!(
            cert_key_match(&cert_pem, &key_pem),
            "同源 RSA 证书/私钥应匹配"
        );

        // 换一把不同的私钥 → 公钥不同 → 不匹配
        let other_key = fake_key_pem(&[0x81u8, 0x22, 0x33, 0x44], &e);
        assert!(!cert_key_match(&cert_pem, &other_key), "异源应判定为不匹配");
    }

    #[test]
    fn csp_blob_to_pkcs1_roundtrip() {
        // 构造一个 128 位 RSA 的 CSP PRIVATEKEYBLOB（小端），验证 modulus/pubexp 转换正确。
        let bitlen: usize = 128;
        let n_full = bitlen / 8; // 16
        let n_half = bitlen / 16; // 8
        let modulus = vec![0xABu8; n_full];
        let pubexp: u32 = 65537;

        let mut blob = Vec::new();
        blob.extend_from_slice(&[0x07, 0x02, 0x00, 0x00]); // BLOBHEADER 前 4 字节
        blob.extend_from_slice(&0x0000_2400u32.to_le_bytes()); // aiKeyAlg（占位）
        blob.extend_from_slice(&0x3241_5352u32.to_le_bytes()); // magic "RSA2"
        blob.extend_from_slice(&(bitlen as u32).to_le_bytes());
        blob.extend_from_slice(&pubexp.to_le_bytes());
        blob.extend_from_slice(&modulus); // modulus（小端）
        for _ in 0..5 {
            blob.extend_from_slice(&vec![0x5Au8; n_half]); // prime1/2, exp1/2, coeff
        }
        blob.extend_from_slice(&vec![0x3Cu8; n_full]); // privateExponent

        let pkcs1 = csp_blob_to_pkcs1(&blob).unwrap();
        let pubkey = rsa_pkcs1_public_bytes(&pkcs1).unwrap();
        // 直接从 PKCS#1 中读回 n / e，应与输入一致（大端表示）。
        let (0x30, body, _) = der_read(&pkcs1).unwrap() else {
            panic!("PKCS#1 应为 SEQUENCE");
        };
        let (_t, _ver, r1) = der_read(body).unwrap();
        let (0x02, n_be, r2) = der_read(r1).unwrap() else {
            panic!("n 应为 INTEGER");
        };
        let (0x02, e_be, _) = der_read(r2).unwrap() else {
            panic!("e 应为 INTEGER");
        };
        let mut expect_n = modulus.clone();
        expect_n.reverse();
        // modulus 最高字节 0xAB 高位为 1，DER INTEGER 会补一个前导 0x00。
        let mut expected = vec![0x00u8];
        expected.extend_from_slice(&expect_n);
        assert_eq!(n_be, &expected[..]);
        assert_eq!(e_be, &[0x01, 0x00, 0x01]);
        // 公钥字节应为 SEQ{ n, e }
        assert_eq!(pubkey[0], 0x30);
    }
}
