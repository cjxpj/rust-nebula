//! QQ 开放平台 Webhook 签名与校验。

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};

/// 由 botSecret 派生 32 字节 seed（不足则重复扩展后截断），空串返回 `None`。
fn derive_seed(secret: &str) -> Option<[u8; 32]> {
    if secret.is_empty() {
        return None;
    }
    let mut seed = secret.as_bytes().to_vec();
    while seed.len() < 32 {
        seed = seed.repeat(2);
    }
    seed.truncate(32);
    let mut out = [0u8; 32];
    out.copy_from_slice(&seed);
    Some(out)
}

/// 生成开放平台校验（op=13）结果 JSON：`{"plain_token":..,"signature":..}`。
pub fn generate_validation_result(secret: &str, event_ts: &str, plain_token: &str) -> Option<String> {
    let seed = derive_seed(secret)?;
    let sk = SigningKey::from_bytes(&seed);
    let msg = format!("{}{}", event_ts, plain_token);
    let sig = sk.sign(msg.as_bytes());
    Some(
        serde_json::json!({
            "plain_token": plain_token,
            "signature": hex_encode(&sig.to_bytes()),
        })
        .to_string(),
    )
}

/// 校验 Webhook 请求签名（`X-Signature-Ed25519` + `X-Signature-Timestamp`）。
pub fn verify_webhook_signature(secret: &str, signature_hex: &str, timestamp: &str, body: &[u8]) -> bool {
    let Some(seed) = derive_seed(secret) else {
        return false;
    };
    let sk = SigningKey::from_bytes(&seed);
    let vk: VerifyingKey = sk.verifying_key();
    let Some(sig_bytes) = hex_decode(signature_hex) else {
        return false;
    };
    let Ok(sig_arr) = <[u8; 64]>::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    let mut msg = timestamp.as_bytes().to_vec();
    msg.extend_from_slice(body);
    vk.verify(&msg, &sig).is_ok()
}

fn hex_encode(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16)?;
        let lo = (bytes[i + 1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
        i += 2;
    }
    Some(out)
}
