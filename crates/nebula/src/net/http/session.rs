//! 签名会话与 CSRF：无服务端状态，会话值放在 HMAC-SHA256 签名的 Cookie 里。

use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::Sha256;

use crate::net::http::types::{HttpRequest, HttpResponse};

/// 默认会话 Cookie 名。必须是 RFC 6265 token（ASCII），中文名会被浏览器丢弃。
pub const SESSION_COOKIE: &str = "nebula_session";
pub const CSRF_COOKIE: &str = "__csrf";
const DEFAULT_TTL: i64 = 86_400;
const MAX_TTL: i64 = 31_536_000;

struct Keys {
    current: Vec<u8>,
    old: Option<Vec<u8>>,
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

fn unb64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    buf
}

fn read_key(name: &str, value: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.len() < 32 {
        return Err(format!(
            "settings.rs 的 {} 至少需要 32 个字符（当前 {}）",
            name,
            raw.len()
        ));
    }
    Ok(Some(raw.as_bytes().to_vec()))
}

fn keys() -> Result<std::sync::Arc<Keys>, String> {
    static CACHE: OnceLock<Mutex<Option<(String, String, std::sync::Arc<Keys>)>>> = OnceLock::new();
    let current_raw =
        crate::host::settings::text_of("SESSION_KEY", crate::host::settings::SESSION_KEY).unwrap_or_default();
    let old_raw = crate::host::settings::text_of("SESSION_KEY_OLD", crate::host::settings::SESSION_KEY_OLD)
        .unwrap_or_default();
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap();
    if let Some((c, o, k)) = guard.as_ref() {
        if *c == current_raw && *o == old_raw {
            return Ok(k.clone());
        }
    }
    let current = read_key(
        "SESSION_KEY",
        (!current_raw.trim().is_empty()).then_some(current_raw.as_str()),
    )?
    .unwrap_or_else(|| random_bytes(32));
    let old = read_key(
        "SESSION_KEY_OLD",
        (!old_raw.trim().is_empty()).then_some(old_raw.as_str()),
    )?;
    let keys = std::sync::Arc::new(Keys { current, old });
    *guard = Some((current_raw, old_raw, keys.clone()));
    Ok(keys)
}

fn mac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    h.update(data);
    h.finalize().into_bytes().to_vec()
}

fn verify_mac(key: &[u8], data: &[u8], sig: &[u8]) -> bool {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    h.update(data);
    h.verify_slice(sig).is_ok()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sign_body(keys: &Keys, body: &str) -> String {
    let sig = mac(&keys.current, body.as_bytes());
    format!("{}.{}", body, b64(&sig))
}

fn verify_body(keys: &Keys, token: &str) -> Option<Vec<u8>> {
    let (body, sig) = token.rsplit_once('.')?;
    let sig = unb64(sig)?;
    if verify_mac(&keys.current, body.as_bytes(), &sig) {
        return unb64(body);
    }
    if let Some(old) = keys.old.as_deref() {
        if verify_mac(old, body.as_bytes(), &sig) {
            return unb64(body);
        }
    }
    None
}

/// 生成签名会话令牌。ttl<=0 时使用服务端默认 24 小时（Cookie 仍可为会话级）。
pub fn sign_session(value: &str, ttl_secs: i64) -> Result<String, String> {
    let keys = keys()?;
    let ttl = if ttl_secs <= 0 {
        DEFAULT_TTL
    } else {
        ttl_secs.min(MAX_TTL)
    };
    let payload = serde_json::json!({
        "v": value,
        "exp": now_secs() + ttl,
        "n": b64(&random_bytes(16)),
    });
    Ok(sign_body(&keys, &b64(payload.to_string().as_bytes())))
}

/// 验证签名会话令牌并检查服务端过期时间；无效或过期返回 None。
pub fn verify_session(token: &str) -> Result<Option<String>, String> {
    let keys = keys()?;
    let Some(raw) = verify_body(&keys, token) else {
        return Ok(None);
    };
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return Ok(None);
    };
    let exp = payload.get("exp").and_then(|v| v.as_i64()).unwrap_or(0);
    if exp <= now_secs() {
        return Ok(None);
    }
    Ok(payload
        .get("v")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string()))
}

/// 生成一个随机 CSRF 令牌（base64url）。
pub fn new_csrf_token() -> String {
    b64(&random_bytes(32))
}

/// 把 CSRF 令牌封装成带签名的 Cookie 值：令牌.签名。
pub fn csrf_cookie_value(token: &str) -> Result<String, String> {
    let keys = keys()?;
    Ok(sign_body(&keys, &b64(token.as_bytes())))
}

/// 验证 CSRF Cookie 并取回其中的令牌。
pub fn csrf_from_cookie(cookie: &str) -> Result<Option<String>, String> {
    let keys = keys()?;
    let Some(raw) = verify_body(&keys, cookie) else {
        return Ok(None);
    };
    Ok(String::from_utf8(raw).ok())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 读取当前请求的 CSRF Cookie；没有则生成一个新令牌并写入响应 Cookie。
pub fn ensure_csrf_token() -> Result<String, String> {
    if let Some(t) = crate::net::http::cached_csrf() {
        return Ok(t);
    }
    if let Some(cookie) = crate::net::http::request_cookie(CSRF_COOKIE) {
        if let Some(t) = csrf_from_cookie(&cookie)? {
            crate::net::http::set_cached_csrf(&t);
            return Ok(t);
        }
    }
    let token = new_csrf_token();
    let signed = csrf_cookie_value(&token)?;
    crate::net::http::push_cookie(
        CSRF_COOKIE,
        &signed,
        0,
        "/",
        true,
        "Lax",
        crate::net::http::request_is_secure(),
    )?;
    crate::net::http::set_cached_csrf(&token);
    Ok(token)
}

/// 校验调用方提供的 CSRF 令牌是否与当前请求的 CSRF Cookie 一致。
pub fn verify_csrf(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let Some(cookie) = crate::net::http::request_cookie(CSRF_COOKIE) else {
        return false;
    };
    let Ok(Some(expected)) = csrf_from_cookie(&cookie) else {
        return false;
    };
    ct_eq(expected.as_bytes(), token.as_bytes())
}

fn csrf_request_token() -> Option<String> {
    if let Some(t) = crate::net::http::request_header("x-csrf-token") {
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    let form = crate::net::http::request_form();
    for key in ["_csrf", "csrf_token"] {
        if let Some(t) = form.get(key) {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
    }
    None
}

/// 校验整个请求：使用 X-CSRF-Token 头或表单 _csrf/csrf_token 字段。
pub fn verify_csrf_request() -> bool {
    match csrf_request_token() {
        Some(t) => verify_csrf(&t),
        None => false,
    }
}

fn csrf_forbidden(reason: &str) -> HttpResponse {
    let mut resp = HttpResponse::text(format!("CSRF 校验失败：{}", reason));
    resp.status = 403;
    resp
}

/// 非安全方法且请求带 __csrf Cookie 时强制校验；无 Cookie 的接口不涉及会话身份，直接放行。
/// Authorization: Bearer 请求按设计豁免。运行期 `DISABLE_CSRF` 可全局关闭。
pub fn csrf_guard(req: &HttpRequest) -> Option<HttpResponse> {
    if crate::host::settings::bool_of("DISABLE_CSRF", crate::host::settings::DISABLE_CSRF) {
        return None;
    }
    if matches!(req.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE") {
        return None;
    }
    let has_session = crate::net::http::request_cookie(SESSION_COOKIE).is_some();
    // 无会话 Cookie 的 Bearer 请求本来就没有可被跨站借用的身份，可豁免；
    // 一旦带会话 Cookie，Authorization 不能替代 CSRF 令牌（避免边缘/源站头解析差异）。
    if !has_session
        && req
            .headers
            .get("authorization")
            .map(|v| v.trim_start().to_ascii_lowercase().starts_with("bearer "))
            .unwrap_or(false)
    {
        return None;
    }
    let Some(cookie) = crate::net::http::request_cookie(CSRF_COOKIE) else {
        // 完全没有 CSRF Cookie 也没有会话 Cookie 的请求不携带会话身份，无需双提交校验；
        // 已经带会话 Cookie 的请求必须校验，否则攻击者可以用跨站表单借用户会话改状态。
        if has_session {
            return Some(csrf_forbidden("缺少 __csrf Cookie，请先访问页面获取令牌"));
        }
        return None;
    };
    let expected = match csrf_from_cookie(&cookie) {
        Ok(Some(t)) => t,
        _ => return Some(csrf_forbidden("CSRF Cookie 无效，请刷新页面重试")),
    };
    let Some(given) = csrf_request_token() else {
        return Some(csrf_forbidden("缺少 X-CSRF-Token 头或 _csrf 表单字段"));
    };
    if !ct_eq(expected.as_bytes(), given.as_bytes()) {
        return Some(csrf_forbidden("令牌不匹配"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_roundtrip_and_tamper() {
        let token = sign_session("alice", 60).unwrap();
        assert_eq!(verify_session(&token).unwrap().as_deref(), Some("alice"));
        let mut bad = token.into_bytes();
        let last = bad.len() - 1;
        bad[last] = if bad[last] == b'A' { b'B' } else { b'A' };
        let bad = String::from_utf8(bad).unwrap();
        assert!(verify_session(&bad).unwrap().is_none());
    }

    #[test]
    fn expired_session_is_rejected() {
        let keys = keys().unwrap();
        let body = b64(br#"{"v":"alice","exp":1}"#);
        let token = sign_body(&keys, &body);
        assert!(verify_session(&token).unwrap().is_none());
    }

    #[test]
    fn csrf_cookie_roundtrip_and_tamper() {
        let token = new_csrf_token();
        let cookie = csrf_cookie_value(&token).unwrap();
        assert_eq!(
            csrf_from_cookie(&cookie).unwrap().as_deref(),
            Some(token.as_str())
        );
        let bad = format!("{}x", cookie);
        assert!(csrf_from_cookie(&bad).unwrap().is_none());
    }
}
