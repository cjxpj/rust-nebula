use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::{
    password_hash::{phc::PasswordHash, PasswordHasher, PasswordVerifier},
    Algorithm, Argon2, Params, Version,
};
use hmac::{Hmac, Mac};
use rand::{Rng, RngCore};
use serde_json::Value as J;
use sha1::Sha1;
use sha2::Sha256;

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

use super::err;

pub fn register() {
    reg("令牌签发", 4, false, token_sign);
    reg("令牌校验", 3, false, token_verify);
    reg("令牌载荷", 1, false, token_payload);

    reg("动态口令", 4, false, totp_code);
    reg("动态口令校验", 5, false, totp_verify);

    reg("密码哈希", 2, false, password_hash);
    reg("密码校验", 2, false, password_verify);

    reg("随机令牌", 1, false, random_token);
    reg("随机字节", 1, false, random_bytes);
    reg("随机整数", 2, false, random_int);
}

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

fn token_sign(d: &mut DicInputs) -> Result<Value> {
    let secret = s_at(d, 2);
    if secret.is_empty() {
        return Err(err("密钥不能为空"));
    }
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

/// 从 otpauth:// URI 或裸密钥中取出 Base32 密钥并解码。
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

/// Argon2id 默认档：64 MiB 内存、3 次迭代、单线程。
/// 参数由实现固定，避免调用方误用弱参数；校验端只接受不低于下限的参数。
const ARGON2_M_COST: u32 = 64 * 1024;
const ARGON2_T_COST: u32 = 3;
const ARGON2_P_COST: u32 = 1;
/// 校验下限（OWASP 建议的最低档）与上限（防止伪造哈希触发超大内存分配）。
const ARGON2_MIN_M_COST: u32 = 19 * 1024;
const ARGON2_MIN_T_COST: u32 = 2;
const ARGON2_MAX_M_COST: u32 = 256 * 1024;
const ARGON2_MAX_T_COST: u32 = 10;
const ARGON2_MAX_P_COST: u32 = 8;

fn argon2id() -> Result<Argon2<'static>> {
    let params = Params::new(ARGON2_M_COST, ARGON2_T_COST, ARGON2_P_COST, None)
        .map_err(|e| err(format!("Argon2 参数无效：{e}")))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

fn password_hash(d: &mut DicInputs) -> Result<Value> {
    let password = s_at(d, 1);
    let mode = s_at(d, 2).trim().to_ascii_lowercase();
    if mode.is_empty() || mode == "argon2" || mode == "argon2id" || mode == "默认" {
        let argon2 = argon2id()?;
        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);
        let hash = argon2
            .hash_password_with_salt(password.as_bytes(), &salt)
            .map_err(|e| err(format!("Argon2 哈希失败：{e}")))?;
        return Ok(Value::Str(hash.to_string()));
    }
    // 兼容旧调用：数字表示 PBKDF2 迭代次数；显式写 pbkdf2 用默认 10 万次。
    // 新代码应省略第二个参数，默认使用 Argon2id。
    let iterations = if mode == "pbkdf2" {
        100_000
    } else if let Ok(n) = mode.parse::<u32>() {
        n.clamp(1_000, 1_000_000)
    } else {
        return Err(err(format!(
            "未知的密码哈希算法：{}（可省略参数使用 argon2id，或写 pbkdf2）",
            mode
        )));
    };
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let hash = pbkdf2_sha256(password.as_bytes(), &salt, iterations, 32);
    Ok(Value::Str(format!(
        "pbkdf2_sha256:{}:{}:{}",
        iterations,
        b64url(&salt),
        b64url(&hash)
    )))
}

fn verify_argon2(password: &str, stored: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    if parsed.algorithm.as_str() != "argon2id" {
        return false;
    }
    let m = parsed.params.get_decimal("m").unwrap_or(0);
    let t = parsed.params.get_decimal("t").unwrap_or(0);
    let p = parsed.params.get_decimal("p").unwrap_or(0);
    if m < ARGON2_MIN_M_COST
        || m > ARGON2_MAX_M_COST
        || t < ARGON2_MIN_T_COST
        || t > ARGON2_MAX_T_COST
        || p < 1
        || p > ARGON2_MAX_P_COST
    {
        return false;
    }
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn password_verify(d: &mut DicInputs) -> Result<Value> {
    let stored = s_at(d, 2);
    let scheme = if stored.trim().starts_with("$argon2") {
        "argon2id"
    } else if stored.trim().starts_with("pbkdf2_sha256:") {
        "pbkdf2_sha256"
    } else {
        "invalid"
    };
    let out = password_verify_inner(d);
    let ok = matches!(&out, Ok(Value::Bool(true)));
    let _ = crate::audit::record(
        "auth.password",
        if ok { "success" } else { "failure" },
        "engine",
        &[("scheme", scheme)],
    );
    out
}

fn password_verify_inner(d: &mut DicInputs) -> Result<Value> {
    let password = s_at(d, 1);
    let stored = s_at(d, 2);
    if stored.trim().starts_with("$argon2") {
        return Ok(Value::Bool(verify_argon2(&password, stored.trim())));
    }
    let parts: Vec<&str> = stored.trim().split(':').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2_sha256" {
        return Ok(Value::Bool(false));
    }
    let Ok(iterations) = parts[1].parse::<u32>() else {
        return Ok(Value::Bool(false));
    };
    if !(1..=1_000_000).contains(&iterations) {
        return Ok(Value::Bool(false));
    }
    let Ok(salt) = b64url_decode(parts[2]) else {
        return Ok(Value::Bool(false));
    };
    let Ok(expect) = b64url_decode(parts[3]) else {
        return Ok(Value::Bool(false));
    };
    // 空盐 / 空摘要会让 pbkdf2 输出 0 字节，恒时比较两个空切片必然为真。
    if salt.len() < 8 || expect.len() != 32 || iterations < 1_000 {
        return Ok(Value::Bool(false));
    }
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

fn random_bytes(d: &mut DicInputs) -> Result<Value> {
    let raw = s_at(d, 1);
    let raw = raw.trim();
    let n = if raw.is_empty() {
        32
    } else {
        raw.parse::<usize>()
            .map_err(|_| err("随机字节：长度必须是整数"))?
    };
    if n == 0 || n > 1_048_576 {
        return Err(err("随机字节：长度必须在 1 到 1048576 之间"));
    }
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    Ok(Value::Bytes(Arc::new(buf)))
}

fn random_int(d: &mut DicInputs) -> Result<Value> {
    let min = s_at(d, 1)
        .trim()
        .parse::<i64>()
        .map_err(|_| err("随机整数：最小值必须是整数"))?;
    let max = s_at(d, 2)
        .trim()
        .parse::<i64>()
        .map_err(|_| err("随机整数：最大值必须是整数"))?;
    if min > max {
        return Err(err("随机整数：最小值不能大于最大值"));
    }
    Ok(Value::Int(rand::thread_rng().gen_range(min..=max)))
}
