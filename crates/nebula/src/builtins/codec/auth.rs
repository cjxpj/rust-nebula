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
use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

use super::err;

pub fn register() {
    reg("令牌签发", 4, false, token_sign);
    reg("令牌校验", 3, false, token_verify);
    reg("令牌载荷", 1, false, token_payload);

    reg("动态口令", 4, false, totp_code);
    reg("动态口令校验", 5, false, totp_verify);

    reg("密码哈希", 1, false, password_hash);
    reg("密码校验", 2, false, password_verify);

    reg("随机令牌", 1, false, random_token);
    reg("随机字节", 1, false, random_bytes);
    reg("随机整数", 2, false, random_int);
}

fn s_at(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(v) => crate::runtime::core::value::convert::any_to_string(v),
        None => String::new(),
    }
}

/// 读取可选整数参数：缺省或空文本用默认值，非整数报参数错误。
fn opt_int_at(d: &DicInputs, i: usize, def: i64) -> Result<i64> {
    let raw = s_at(d, i);
    let t = raw.trim();
    if t.is_empty() {
        return Ok(def);
    }
    t.parse::<i64>()
        .map_err(|_| err(format!("参数错误：需要整数，实际 {}", t)))
}

fn b64url(data: &[u8]) -> String {
    crate::base::util::base64_encode(data)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn b64url_decode(s: &str) -> Result<Vec<u8>> {
    let mut t = s.trim().replace('-', "+").replace('_', "/");
    while !t.len().is_multiple_of(4) {
        t.push('=');
    }
    crate::base::util::base64_decode(&t).ok_or_else(|| err("base64url 解码失败"))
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
        Some(v @ (Value::Map(_) | Value::List(_) | Value::Tuple(_))) => {
            crate::runtime::core::value::convert::value_to_json(v)
        }
        _ => serde_json::from_str::<J>(&s_at(d, 1)).unwrap_or(J::Null),
    };
    let mut obj = match payload {
        J::Object(m) => m,
        _ => return Err(err("载荷必须是 JSON 对象")),
    };
    let ttl = opt_int_at(d, 3, 0)?;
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
    let step = opt_int_at(d, 3, 30)?;
    let digits = opt_int_at(d, 4, 6)?;
    if !(0..=u32::MAX as i64).contains(&digits) {
        return Err(err(format!("参数错误：位数超出范围，实际 {}", digits)));
    }
    let digits = digits as u32;
    Ok(Value::Str(totp_at(&secret, ts, step.max(1), digits)))
}

fn totp_verify(d: &mut DicInputs) -> Result<Value> {
    let secret = decode_secret(&s_at(d, 1))?;
    let code = s_at(d, 2).trim().to_string();
    if code.is_empty() {
        return Ok(Value::Bool(false));
    }
    let window = opt_int_at(d, 3, 1)?.abs();
    let step = opt_int_at(d, 4, 30)?.max(1);
    let digits = opt_int_at(d, 5, 6)?;
    if !(0..=u32::MAX as i64).contains(&digits) {
        return Err(err(format!("参数错误：位数超出范围，实际 {}", digits)));
    }
    let digits = digits as u32;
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
    let argon2 = argon2id()?;
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let hash = argon2
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map_err(|e| err(format!("Argon2 哈希失败：{e}")))?;
    Ok(Value::Str(hash.to_string()))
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
    if !(ARGON2_MIN_M_COST..=ARGON2_MAX_M_COST).contains(&m)
        || !(ARGON2_MIN_T_COST..=ARGON2_MAX_T_COST).contains(&t)
        || !(1..=ARGON2_MAX_P_COST).contains(&p)
    {
        return false;
    }
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn password_verify(d: &mut DicInputs) -> Result<Value> {
    let password = s_at(d, 1);
    let stored = s_at(d, 2);
    Ok(Value::Bool(verify_argon2(&password, stored.trim())))
}

fn random_token(d: &mut DicInputs) -> Result<Value> {
    let n = if !d.inputs.is_empty() && !s_at(d, 1).trim().is_empty() {
        d.inputs
            .int_checked(1, 1, 1024)
            .map_err(|_| err("随机令牌：长度必须是 1 到 1024 之间的整数"))? as usize
    } else {
        32
    };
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
        d.inputs
            .int_checked(1, 1, 1_048_576)
            .map_err(|_| err("随机字节：长度必须在 1 到 1048576 之间"))? as usize
    };
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    Ok(Value::Bytes(Arc::new(buf)))
}

fn random_int(d: &mut DicInputs) -> Result<Value> {
    let limit = crate::runtime::core::value::number::MAX_SAFE_INT as i64;
    let min = d
        .inputs
        .int_checked(1, -limit, limit)
        .map_err(|_| err("随机整数：最小值必须是整数"))?;
    let max = d
        .inputs
        .int_checked(2, -limit, limit)
        .map_err(|_| err("随机整数：最大值必须是整数"))?;
    if min > max {
        return Err(err("随机整数：最小值不能大于最大值"));
    }
    Ok(Value::number(rand::thread_rng().gen_range(min..=max) as f64))
}
