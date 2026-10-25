//! 认证类内置函数：JWT（HS256）签发 / 校验、TOTP 动态口令、PBKDF2 密码哈希、随机令牌。
//!
//! 全部以纯中文名注册，密钥 / 令牌均为文本；不依赖外部服务。

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use rand::RngCore;
use serde_json::Value as J;
use sha1::Sha1;
use sha2::Sha256;

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

use super::err;

pub fn register() {
    // 令牌签发 <载荷JSON> <密钥> [有效期秒] [签发者] → JWT
    reg("令牌签发", 4, false, token_sign);
    // 令牌校验 <令牌> <密钥> [签发者] → 载荷 JSON（失败报错）
    reg("令牌校验", 3, false, token_verify);
    // 令牌载荷 <令牌> → 载荷 JSON（不验签）
    reg("令牌载荷", 1, false, token_payload);

    // 动态口令 <密钥> [时间戳] [步长] [位数]
    reg("动态口令", 4, false, totp_code);
    // 动态口令校验 <密钥> <口令> [容差] [步长] [位数] → true / false
    reg("动态口令校验", 5, false, totp_verify);

    // 密码哈希 <密码> [迭代次数] → pbkdf2_sha256$迭代$盐$摘要
    reg("密码哈希", 2, false, password_hash);
    // 密码校验 <密码> <哈希> → true / false
    reg("密码校验", 2, false, password_verify);

    // 随机令牌 [字节数] → base64url
    reg("随机令牌", 1, false, random_token);
}

// ===================== 公共工具 =====================

fn s_at(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(v) => crate::util::any_to_string(v),
        None => String::new(),
    }
}

fn b64url(data: &[u8]) -> String {
    crate::util::base64_encode(data)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn b64url_decode(s: &str) -> Result<Vec<u8>> {
    let mut t = s.trim().replace('-', "+").replace('_', "/");
    while t.len() % 4 != 0 {
        t.push('=');
    }
    crate::util::base64_decode(&t).ok_or_else(|| err("base64url 解码失败"))
}

fn hmac256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    for p in parts {
        mac.update(p);
    }
    let out = mac.finalize().into_bytes();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    mac.update(data);
    let out = mac.finalize().into_bytes();
    let mut arr = [0u8; 20];
    arr.copy_from_slice(&out);
    arr
}

/// 常量时间比较，避免按字节提前返回。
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

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ===================== JWT =====================

fn token_sign(d: &mut DicInputs) -> Result<Value> {
    let secret = s_at(d, 2);
    if secret.is_empty() {
        return Err(err("密钥不能为空"));
    }
    // 原样 JSON 框存下的对象直接使用，省去「序列化 → 解析」。
    let payload = match d.inputs.get(1) {
        Some(v @ (Value::Map(_) | Value::List(_))) => crate::util::value_to_json(v),
        _ => serde_json::from_str::<J>(&s_at(d, 1)).unwrap_or(J::Null),
    };
    let mut obj = match payload {
        J::Object(m) => m,
        _ => return Err(err("载荷必须是 JSON 对象")),
    };
    let ttl = if d.inputs.len() >= 3 {
        s_at(d, 3).trim().parse::<i64>().unwrap_or(0)
    } else {
        0
    };
    let issuer = if d.inputs.len() >= 4 {
        s_at(d, 4)
    } else {
        String::new()
    };
    let now = now_ts();
    if ttl > 0 {
        obj.insert("exp".into(), J::Number((now + ttl).into()));
    }
    obj.entry("iat").or_insert_with(|| J::Number(now.into()));
    if !issuer.is_empty() {
        obj.insert("iss".into(), J::String(issuer));
    }
    let payload = serde_json::to_string(&J::Object(obj)).unwrap_or_default();
    let header = "{\"alg\":\"HS256\",\"typ\":\"JWT\"}";
    let signing = format!(
        "{}.{}",
        b64url(header.as_bytes()),
        b64url(payload.as_bytes())
    );
    let sig = hmac256(secret.as_bytes(), &[signing.as_bytes()]);
    Ok(Value::Str(format!("{}.{}", signing, b64url(&sig))))
}

fn token_verify(d: &mut DicInputs) -> Result<Value> {
    let token = s_at(d, 1);
    let secret = s_at(d, 2);
    if secret.is_empty() {
        return Err(err("密钥不能为空"));
    }
    let issuer = if d.inputs.len() >= 3 {
        s_at(d, 3)
    } else {
        String::new()
    };
    let parts: Vec<&str> = token.trim().split('.').collect();
    if parts.len() != 3 {
        return Err(err("令牌格式错误"));
    }
    let header = serde_json::from_slice::<J>(&b64url_decode(parts[0])?)
        .map_err(|_| err("令牌头不是合法 JSON"))?;
    if header.get("alg").and_then(|v| v.as_str()) != Some("HS256") {
        return Err(err("不支持的令牌算法（仅 HS256）"));
    }
    let signing = format!("{}.{}", parts[0], parts[1]);
    let expect = hmac256(secret.as_bytes(), &[signing.as_bytes()]);
    let actual = b64url_decode(parts[2])?;
    if !ct_eq(&expect, &actual) {
        return Err(err("令牌签名无效"));
    }
    let payload_bytes = b64url_decode(parts[1])?;
    let payload =
        serde_json::from_slice::<J>(&payload_bytes).map_err(|_| err("令牌载荷不是合法 JSON"))?;
    let now = now_ts();
    if let Some(exp) = payload.get("exp").and_then(|v| v.as_i64()) {
        if now >= exp {
            return Err(err("令牌已过期"));
        }
    }
    if let Some(nbf) = payload.get("nbf").and_then(|v| v.as_i64()) {
        if now < nbf {
            return Err(err("令牌尚未生效"));
        }
    }
    if !issuer.is_empty() && payload.get("iss").and_then(|v| v.as_str()) != Some(issuer.as_str()) {
        return Err(err("令牌签发者不匹配"));
    }
    Ok(Value::Str(
        String::from_utf8_lossy(&payload_bytes).to_string(),
    ))
}

fn token_payload(d: &mut DicInputs) -> Result<Value> {
    let token = s_at(d, 1);
    let parts: Vec<&str> = token.trim().split('.').collect();
    if parts.len() != 3 {
        return Err(err("令牌格式错误"));
    }
    let bytes = b64url_decode(parts[1])?;
    let _ = serde_json::from_slice::<J>(&bytes).map_err(|_| err("令牌载荷不是合法 JSON"))?;
    Ok(Value::Str(String::from_utf8_lossy(&bytes).to_string()))
}

// ===================== TOTP =====================

/// 从 `otpauth://` URI 或裸密钥中取出 Base32 密钥并解码。
fn decode_secret(raw: &str) -> Result<Vec<u8>> {
    let mut s = raw.trim();
    if s.to_lowercase().starts_with("otpauth://") {
        let mut found = "";
        for part in s.split(['?', '&']) {
            if let Some(v) = part.strip_prefix("secret=") {
                found = v;
                break;
            }
        }
        if found.is_empty() {
            return Err(err("otpauth URI 中缺少 secret 参数"));
        }
        s = found;
    }
    const ALPH: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for ch in s.chars() {
        if ch == '=' || ch.is_whitespace() {
            continue;
        }
        let up = ch.to_ascii_uppercase() as u8;
        let val = ALPH
            .iter()
            .position(|&x| x == up)
            .ok_or_else(|| err("Base32 密钥包含非法字符"))? as u32;
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    if out.is_empty() {
        return Err(err("Base32 密钥为空"));
    }
    Ok(out)
}

fn totp_at(secret: &[u8], ts: i64, step: i64, digits: u32) -> String {
    let digits = digits.clamp(4, 10);
    let counter = (ts / step.max(1)).max(0) as u64;
    let digest = hmac_sha1(secret, &counter.to_be_bytes());
    let offset = (digest[19] & 0x0f) as usize;
    let bin = ((digest[offset] as u32 & 0x7f) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | digest[offset + 3] as u32;
    let modulo = 10u32.pow(digits);
    format!("{:0width$}", bin % modulo, width = digits as usize)
}

fn totp_code(d: &mut DicInputs) -> Result<Value> {
    let secret = decode_secret(&s_at(d, 1))?;
    let ts = if d.inputs.len() >= 2 && !s_at(d, 2).trim().is_empty() {
        s_at(d, 2)
            .trim()
            .parse::<i64>()
            .map_err(|_| err("时间戳不是整数"))?
    } else {
        now_ts()
    };
    let step = if d.inputs.len() >= 3 && !s_at(d, 3).trim().is_empty() {
        s_at(d, 3).trim().parse::<i64>().unwrap_or(30)
    } else {
        30
    };
    let digits = if d.inputs.len() >= 4 && !s_at(d, 4).trim().is_empty() {
        s_at(d, 4).trim().parse::<u32>().unwrap_or(6)
    } else {
        6
    };
    Ok(Value::Str(totp_at(&secret, ts, step.max(1), digits)))
}

fn totp_verify(d: &mut DicInputs) -> Result<Value> {
    let secret = decode_secret(&s_at(d, 1))?;
    let code = s_at(d, 2).trim().to_string();
    if code.is_empty() {
        return Ok(Value::Bool(false));
    }
    let window = if d.inputs.len() >= 3 && !s_at(d, 3).trim().is_empty() {
        s_at(d, 3).trim().parse::<i64>().unwrap_or(1).abs()
    } else {
        1
    };
    let step = if d.inputs.len() >= 4 && !s_at(d, 4).trim().is_empty() {
        s_at(d, 4).trim().parse::<i64>().unwrap_or(30).max(1)
    } else {
        30
    };
    let digits = if d.inputs.len() >= 5 && !s_at(d, 5).trim().is_empty() {
        s_at(d, 5).trim().parse::<u32>().unwrap_or(6)
    } else {
        6
    };
    let now = now_ts();
    for offset in -window..=window {
        if ct_eq(
            totp_at(&secret, now + offset * step, step, digits).as_bytes(),
            code.as_bytes(),
        ) {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

// ===================== 密码哈希 =====================

fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, dklen: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(dklen);
    let mut block: u32 = 1;
    while out.len() < dklen {
        let mut u = hmac256(password, &[salt, &block.to_be_bytes()]);
        let mut t = u;
        for _ in 1..iterations {
            let next = hmac256(password, &[&u]);
            u = next;
            for i in 0..32 {
                t[i] ^= u[i];
            }
        }
        out.extend_from_slice(&t);
        block = block.saturating_add(1);
    }
    out.truncate(dklen);
    out
}

fn password_hash(d: &mut DicInputs) -> Result<Value> {
    let password = s_at(d, 1);
    let iterations = if d.inputs.len() >= 2 && !s_at(d, 2).trim().is_empty() {
        s_at(d, 2).trim().parse::<u32>().unwrap_or(100_000)
    } else {
        100_000
    }
    .clamp(1_000, 1_000_000);
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let hash = pbkdf2_sha256(password.as_bytes(), &salt, iterations, 32);
    // 用 `:` 分隔（哈希内容会插进 `$函数 %哈希%$` 的参数里，不能含 `$`）。
    Ok(Value::Str(format!(
        "pbkdf2_sha256:{}:{}:{}",
        iterations,
        b64url(&salt),
        b64url(&hash)
    )))
}

fn password_verify(d: &mut DicInputs) -> Result<Value> {
    let password = s_at(d, 1);
    let stored = s_at(d, 2);
    let parts: Vec<&str> = stored.trim().split(':').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2_sha256" {
        return Ok(Value::Bool(false));
    }
    let Ok(iterations) = parts[1].parse::<u32>() else {
        return Ok(Value::Bool(false));
    };
    // 迭代次数上限与 `密码哈希` 保持一致：防止伪造哈希触发超长 CPU 计算。
    if !(1..=1_000_000).contains(&iterations) {
        return Ok(Value::Bool(false));
    }
    let Ok(salt) = b64url_decode(parts[2]) else {
        return Ok(Value::Bool(false));
    };
    let Ok(expect) = b64url_decode(parts[3]) else {
        return Ok(Value::Bool(false));
    };
    let hash = pbkdf2_sha256(password.as_bytes(), &salt, iterations, expect.len());
    Ok(Value::Bool(ct_eq(&hash, &expect)))
}

fn random_token(d: &mut DicInputs) -> Result<Value> {
    let n = if d.inputs.len() >= 1 && !s_at(d, 1).trim().is_empty() {
        s_at(d, 1).trim().parse::<usize>().unwrap_or(32)
    } else {
        32
    }
    .clamp(1, 1024);
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    Ok(Value::Str(b64url(&buf)))
}
