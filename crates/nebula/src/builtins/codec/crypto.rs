use std::sync::Arc;

use aes::cipher::consts::U12;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, Aes256Gcm};
use chacha20poly1305::{ChaCha20Poly1305, Nonce as ChaChaNonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use num_bigint::BigInt;
use rand::{CryptoRng, RngCore};
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs8::{
    DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey, LineEnding,
};
use rsa::{PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use sha2::{Digest, Sha512};

use crate::builtins::{err};
use crate::runtime::core::inputs::DicInputs;
use crate::base::util;
use crate::runtime::core::value::Value;

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// 小写 hex 编码。
fn hex_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(data.len() * 2);
    for b in data {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

/// hex 解码（失败返回 None）。
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        out.push((hex_val(bytes[i])? << 4) | hex_val(bytes[i + 1])?);
        i += 2;
    }
    Some(out)
}

/// 读取二进制参数：Bytes 原样，字符串取其 UTF-8 字节。
fn arg_bytes(d: &DicInputs, i: usize) -> Vec<u8> {
    match d.inputs.get(i) {
        Some(Value::Bytes(b)) => (**b).clone(),
        Some(v) => crate::runtime::core::value::convert::any_to_string(v).into_bytes(),
        None => Vec::new(),
    }
}

enum Aes {
    A128(aes::Aes128),
    A192(aes::Aes192),
    A256(aes::Aes256),
}

impl Aes {
    fn new(key: &[u8]) -> Result<Aes, String> {
        Ok(match key.len() {
            16 => Aes::A128(
                aes::Aes128::new_from_slice(key).map_err(|_| "AES密钥长度错误".to_string())?,
            ),
            24 => Aes::A192(
                aes::Aes192::new_from_slice(key).map_err(|_| "AES密钥长度错误".to_string())?,
            ),
            32 => Aes::A256(
                aes::Aes256::new_from_slice(key).map_err(|_| "AES密钥长度错误".to_string())?,
            ),
            n => {
                return Err(format!(
                    "创建加密器失败: AES密钥长度必须为16/24/32字节，实际{}",
                    n
                ))
            }
        })
    }

    fn encrypt_block(&self, block: &mut [u8]) {
        let b = GenericArray::from_mut_slice(&mut block[..16]);
        match self {
            Aes::A128(c) => c.encrypt_block(b),
            Aes::A192(c) => c.encrypt_block(b),
            Aes::A256(c) => c.encrypt_block(b),
        }
    }

    fn decrypt_block(&self, block: &mut [u8]) {
        let b = GenericArray::from_mut_slice(&mut block[..16]);
        match self {
            Aes::A128(c) => c.decrypt_block(b),
            Aes::A192(c) => c.decrypt_block(b),
            Aes::A256(c) => c.decrypt_block(b),
        }
    }
}

const AES_BLOCK: usize = 16;

type Aes192Gcm = aes_gcm::AesGcm<aes::Aes192, U12>;

fn check_iv(iv: &[u8]) -> Result<(), String> {
    if iv.len() != AES_BLOCK {
        return Err(format!("IV长度必须为{}字节", AES_BLOCK));
    }
    Ok(())
}

fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let padding = AES_BLOCK - (data.len() % AES_BLOCK);
    let mut v = data.to_vec();
    v.extend(std::iter::repeat_n(padding as u8, padding));
    v
}

/// AES-CBC 加密（NoPadding，明文长度须为块大小整数倍），返回原始密文字节。
fn cbc_encrypt_raw(key: &[u8], iv: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes::new(key)?;
    check_iv(iv)?;
    if !plaintext.len().is_multiple_of(AES_BLOCK) {
        return Err("明文长度必须是块大小的整数倍（NoPadding）".to_string());
    }
    let mut data = plaintext.to_vec();
    let mut prev = iv.to_vec();
    for chunk in data.chunks_mut(AES_BLOCK) {
        for i in 0..AES_BLOCK {
            chunk[i] ^= prev[i];
        }
        cipher.encrypt_block(chunk);
        prev.copy_from_slice(&chunk[..AES_BLOCK]);
    }
    Ok(data)
}

/// AES-CBC 解密（NoPadding），返回原始明文字节。
fn cbc_decrypt_raw(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes::new(key)?;
    check_iv(iv)?;
    if ciphertext.len() < AES_BLOCK || !ciphertext.len().is_multiple_of(AES_BLOCK) {
        return Err("密文长度必须是块大小的整数倍".to_string());
    }
    let mut data = ciphertext.to_vec();
    let mut prev = iv.to_vec();
    for chunk in data.chunks_mut(AES_BLOCK) {
        let ct = chunk.to_vec();
        cipher.decrypt_block(chunk);
        for i in 0..AES_BLOCK {
            chunk[i] ^= prev[i];
        }
        prev = ct;
    }
    Ok(data)
}

fn cbc_encrypt(key: &[u8], iv: &[u8], plaintext: &[u8]) -> Result<String, String> {
    let cipher = Aes::new(key)?;
    check_iv(iv)?;
    let mut data = pkcs7_pad(plaintext);
    let mut prev = iv.to_vec();
    for chunk in data.chunks_mut(AES_BLOCK) {
        for i in 0..AES_BLOCK {
            chunk[i] ^= prev[i];
        }
        cipher.encrypt_block(chunk);
        prev.copy_from_slice(&chunk[..AES_BLOCK]);
    }
    Ok(hex_encode(&data))
}

/// AES-ECB 加密（PKCS7 填充），返回原始密文字节。
fn ecb_encrypt(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes::new(key)?;
    let mut data = pkcs7_pad(plaintext);
    for chunk in data.chunks_mut(AES_BLOCK) {
        cipher.encrypt_block(chunk);
    }
    Ok(data)
}

/// AES-ECB 解密（PKCS7 去填充），返回原始明文字节。
fn ecb_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes::new(key)?;
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(AES_BLOCK) {
        return Err("密文长度必须是块大小的整数倍".to_string());
    }
    let mut data = ciphertext.to_vec();
    for chunk in data.chunks_mut(AES_BLOCK) {
        cipher.decrypt_block(chunk);
    }
    let padding = *data.last().unwrap() as usize;
    if padding == 0 || padding > AES_BLOCK || padding > data.len() {
        return Err("解密失败：填充无效".to_string());
    }
    let start = data.len() - padding;
    if data[start..].iter().any(|&b| b != padding as u8) {
        return Err("解密失败：填充无效".to_string());
    }
    data.truncate(start);
    Ok(data)
}

fn cbc_decrypt(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<String, String> {
    let cipher = Aes::new(key)?;
    check_iv(iv)?;
    if ciphertext.len() < AES_BLOCK {
        return Err("密文太短".to_string());
    }
    if !ciphertext.len().is_multiple_of(AES_BLOCK) {
        return Err("密文长度必须是块大小的整数倍".to_string());
    }
    let mut data = ciphertext.to_vec();
    let mut prev = iv.to_vec();
    for chunk in data.chunks_mut(AES_BLOCK) {
        let ct = chunk.to_vec();
        cipher.decrypt_block(chunk);
        for i in 0..AES_BLOCK {
            chunk[i] ^= prev[i];
        }
        prev = ct;
    }
    let padding = *data.last().unwrap() as usize;
    if padding == 0 || padding > AES_BLOCK || padding > data.len() {
        return Err("解密失败：填充无效".to_string());
    }
    let start = data.len() - padding;
    if data[start..].iter().any(|&b| b != padding as u8) {
        return Err("解密失败：填充无效".to_string());
    }
    data.truncate(start);
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// CTR（计数器按 128 位大端递增）。
fn ctr_xor(cipher: &Aes, iv: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut counter = iv.to_vec();
    for chunk in out.chunks_mut(AES_BLOCK) {
        let mut ks = counter.clone();
        cipher.encrypt_block(&mut ks);
        for i in 0..chunk.len() {
            chunk[i] ^= ks[i];
        }
        for i in (0..AES_BLOCK).rev() {
            counter[i] = counter[i].wrapping_add(1);
            if counter[i] != 0 {
                break;
            }
        }
    }
    out
}

fn gcm_encrypt(key: &[u8], plaintext: &[u8]) -> Result<String, String> {
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let n = aes_gcm::Nonce::<U12>::from_slice(&nonce);
    let ct = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM加密器失败".to_string())?
            .encrypt(n, plaintext),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM加密器失败".to_string())?
            .encrypt(n, plaintext),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM加密器失败".to_string())?
            .encrypt(n, plaintext),
        n => {
            return Err(format!(
                "创建加密器失败: AES密钥长度必须为16/24/32字节，实际{}",
                n
            ))
        }
    }
    .map_err(|e| format!("GCM加密失败: {}", e))?;

    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(hex_encode(&out))
}

fn gcm_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<String, String> {
    if ciphertext.len() < 28 {
        return Err("密文太短".to_string());
    }
    let nonce = &ciphertext[..12];
    let body = &ciphertext[12..];
    let n = aes_gcm::Nonce::<U12>::from_slice(nonce);
    let pt = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM解密器失败".to_string())?
            .decrypt(n, body),
        24 => Aes192Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM解密器失败".to_string())?
            .decrypt(n, body),
        32 => Aes256Gcm::new_from_slice(key)
            .map_err(|_| "创建GCM解密器失败".to_string())?
            .decrypt(n, body),
        n => {
            return Err(format!(
                "创建加密器失败: AES密钥长度必须为16/24/32字节，实际{}",
                n
            ))
        }
    }
    .map_err(|e| format!("GCM解密失败: {}", e))?;
    Ok(String::from_utf8_lossy(&pt).into_owned())
}

/// ChaCha20-Poly1305 加密：12 字节随机 nonce 前置，输出十六进制。
fn chacha_encrypt(key: &[u8], plaintext: &[u8]) -> Result<String, String> {
    if key.len() != 32 {
        return Err(format!("ChaCha20密钥长度必须为32字节，实际{}", key.len()));
    }
    let cipher =
        ChaCha20Poly1305::new_from_slice(key).map_err(|_| "创建ChaCha20加密器失败".to_string())?;
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let ct = cipher
        .encrypt(ChaChaNonce::from_slice(&nonce), plaintext)
        .map_err(|e| format!("ChaCha20加密失败: {}", e))?;
    let mut out = Vec::with_capacity(nonce.len() + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(hex_encode(&out))
}

/// ChaCha20-Poly1305 解密：统一失败信息，不区分密钥错误与密文篡改。
fn chacha_decrypt(key: &[u8], ciphertext: &[u8]) -> Result<String, String> {
    if key.len() != 32 {
        return Err(format!("ChaCha20密钥长度必须为32字节，实际{}", key.len()));
    }
    if ciphertext.len() < 12 + 16 {
        return Err("ChaCha20解密失败：密文太短".to_string());
    }
    let nonce = &ciphertext[..12];
    let body = &ciphertext[12..];
    let cipher =
        ChaCha20Poly1305::new_from_slice(key).map_err(|_| "创建ChaCha20解密器失败".to_string())?;
    let pt = cipher
        .decrypt(ChaChaNonce::from_slice(nonce), body)
        .map_err(|_| "ChaCha20解密失败：密钥错误或密文被篡改".to_string())?;
    Ok(String::from_utf8_lossy(&pt).into_owned())
}

fn parse_rsa_public_key(pem_str: &str) -> Result<RsaPublicKey, String> {
    if let Ok(k) = RsaPublicKey::from_public_key_pem(pem_str) {
        return Ok(k);
    }
    if let Ok(k) = RsaPublicKey::from_pkcs1_pem(pem_str) {
        return Ok(k);
    }
    Err("公钥解析失败：不支持的公钥格式".to_string())
}

fn parse_rsa_private_key(pem_str: &str) -> Result<RsaPrivateKey, String> {
    if let Ok(k) = RsaPrivateKey::from_pkcs8_pem(pem_str) {
        return Ok(k);
    }
    if let Ok(k) = RsaPrivateKey::from_pkcs1_pem(pem_str) {
        return Ok(k);
    }
    Err("私钥解析失败：不支持的私钥格式".to_string())
}

/// 把 rand 0.8 的 RNG 适配成 rsa 0.10 依赖的 rand_core 0.10 接口。
struct Rng10<R>(R);

impl<R: RngCore + CryptoRng> rsa::rand_core::TryRng for Rng10<R> {
    type Error = rsa::rand_core::Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok(self.0.next_u32())
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(self.0.next_u64())
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        self.0.fill_bytes(dst);
        Ok(())
    }
}

impl<R: RngCore + CryptoRng> rsa::rand_core::TryCryptoRng for Rng10<R> {}

fn rev32(b: &[u8; 32]) -> [u8; 32] {
    let mut r = [0u8; 32];
    for i in 0..32 {
        r[i] = b[31 - i];
    }
    r
}

fn mod_p(x: &BigInt, p: &BigInt) -> BigInt {
    let r = x % p;
    if r.sign() == num_bigint::Sign::Minus {
        r + p
    } else {
        r
    }
}

fn big_to_be32(x: &BigInt) -> [u8; 32] {
    let (_, bytes) = x.to_bytes_be();
    let mut out = [0u8; 32];
    let start = 32usize.saturating_sub(bytes.len());
    out[start..].copy_from_slice(&bytes[bytes.len().saturating_sub(32)..]);
    out
}

/// Ed25519 公钥（压缩 Edwards 点）→ Curve25519 公钥（Montgomery u）。
fn edwards_to_montgomery(pub_key: &[u8; 32]) -> [u8; 32] {
    let p = BigInt::parse_bytes(
        b"7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed",
        16,
    )
    .unwrap();
    let d = BigInt::parse_bytes(
        b"52036cee2b6ffe738cc740797779e89800700a4d4141d8ab75eb4dca135978a3",
        16,
    )
    .unwrap();
    let i = BigInt::parse_bytes(
        b"2b8324804fc1df0b2b4d00993dfbd7a72f431806ad2fe478c4ee1b274a0ea0b0",
        16,
    )
    .unwrap();

    let mut y = BigInt::from_bytes_be(num_bigint::Sign::Plus, &rev32(pub_key));
    let sign_bit = y.bit(255);
    y.set_bit(255, false);

    let two = BigInt::from(2u32);
    let one = BigInt::from(1u32);
    let y2 = y.modpow(&two, &p);
    let num = mod_p(&(&y2 - &one), &p);
    let den = mod_p(&(&d * &y2 + &one), &p);
    let den_inv = den.modinv(&p).unwrap_or_else(|| BigInt::from(0u32));
    let x2 = mod_p(&(&num * &den_inv), &p);

    let exp = (&p + BigInt::from(3u32)) / BigInt::from(8u32);
    let mut x = x2.modpow(&exp, &p);
    if mod_p(&x.modpow(&two, &p), &p) != x2 {
        x = mod_p(&(&x * &i), &p);
    }
    if x.bit(0) != sign_bit {
        x = &p - &x;
    }
    let _ = &x;

    let u_num = mod_p(&(&one + &y), &p);
    let u_den = mod_p(&(&one - &y), &p);
    let u_den_inv = u_den.modinv(&p).unwrap_or_else(|| BigInt::from(0u32));
    let u = mod_p(&(&u_num * &u_den_inv), &p);
    big_to_be32(&u)
}

/// Ed25519 私钥(种子) → Curve25519 标量。
fn edwards_private_to_curve25519_scalar(seed: &[u8]) -> [u8; 32] {
    let mut h = Sha512::new();
    h.update(seed);
    let digest = h.finalize();
    let mut s = [0u8; 32];
    s.copy_from_slice(&digest[..32]);
    s[0] &= 248;
    s[31] &= 127;
    s[31] |= 64;
    s
}

/// 构造 JSON 对象字符串（插入顺序即输出顺序）。
fn json_obj(pairs: &[(&str, Value)]) -> String {
    let mut m = serde_json::Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), crate::runtime::core::value::convert::value_to_json(v));
    }
    serde_json::Value::Object(m).to_string()
}

fn bytes_value(b: Vec<u8>) -> Value {
    Value::Bytes(Arc::new(b))
}

/// 内置函数「AES_CBC加密」实现。
pub(crate) fn aes_cbc_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let pt = d.inputs.string(3);
    cbc_encrypt(&key, &iv, pt.as_bytes())
        .map(Value::Str)
        .map_err(err)
}

/// 内置函数「AES_CBC解密」实现。
pub(crate) fn aes_cbc_decrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let ct = hex_decode(&d.inputs.string(3)).ok_or_else(|| err("密文hex解码失败"))?;
    cbc_decrypt(&key, &iv, &ct).map(Value::Str).map_err(err)
}

/// 内置函数「AES_CBC解密原始」实现。
pub(crate) fn aes_cbc_decrypt_raw(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let ct =
        util::base64_decode(&d.inputs.string(3)).ok_or_else(|| err("密文base64解码失败"))?;
    cbc_decrypt_raw(&key, &iv, &ct)
        .map(bytes_value)
        .map_err(err)
}

/// 内置函数「AES_CBC加密原始」实现。
pub(crate) fn aes_cbc_encrypt_raw(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let pt = arg_bytes(d, 3);
    cbc_encrypt_raw(&key, &iv, &pt)
        .map(|b| Value::Str(util::base64_encode(&b)))
        .map_err(err)
}

/// 内置函数「AES_ECB加密原始」实现。
pub(crate) fn aes_ecb_encrypt_raw(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let pt = arg_bytes(d, 2);
    ecb_encrypt(&key, &pt).map(bytes_value).map_err(err)
}

/// 内置函数「AES_ECB解密原始」实现。
pub(crate) fn aes_ecb_decrypt_raw(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let ct = arg_bytes(d, 2);
    ecb_decrypt(&key, &ct).map(bytes_value).map_err(err)
}

/// 内置函数「AES_GCM加密」实现。
pub(crate) fn aes_gcm_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let pt = d.inputs.string(2);
    gcm_encrypt(&key, pt.as_bytes())
        .map(Value::Str)
        .map_err(err)
}

/// 内置函数「AES_GCM解密」实现。
pub(crate) fn aes_gcm_decrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let ct = hex_decode(&d.inputs.string(2)).ok_or_else(|| err("密文hex解码失败"))?;
    gcm_decrypt(&key, &ct).map(Value::Str).map_err(err)
}

/// 内置函数「ChaCha20_Poly1305加密」实现。
pub(crate) fn chacha20_poly1305_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let pt = d.inputs.string(2);
    chacha_encrypt(&key, pt.as_bytes())
        .map(Value::Str)
        .map_err(err)
}

/// 内置函数「ChaCha20_Poly1305解密」实现。
pub(crate) fn chacha20_poly1305_decrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let ct = hex_decode(&d.inputs.string(2)).ok_or_else(|| err("密文hex解码失败"))?;
    chacha_decrypt(&key, &ct).map(Value::Str).map_err(err)
}

/// 内置函数「AES_CTR加密」实现。
pub(crate) fn aes_ctr_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let pt = d.inputs.string(3);
    let cipher = Aes::new(&key).map_err(err)?;
    check_iv(&iv).map_err(err)?;
    let out = ctr_xor(&cipher, &iv, pt.as_bytes());
    Ok(Value::Str(hex_encode(&out)))
}

/// 内置函数「AES_CTR解密」实现。
pub(crate) fn aes_ctr_decrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let iv = arg_bytes(d, 2);
    let ct = hex_decode(&d.inputs.string(3)).ok_or_else(|| err("密文hex解码失败"))?;
    let cipher = Aes::new(&key).map_err(err)?;
    check_iv(&iv).map_err(err)?;
    if ct.len() < AES_BLOCK {
        return Err(err("密文太短"));
    }
    let out = ctr_xor(&cipher, &iv, &ct);
    Ok(Value::Str(String::from_utf8_lossy(&out).into_owned()))
}

/// 内置函数「RSA生成密钥」实现。
pub(crate) fn rsa_keygen(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let bits = match d.inputs.get(1) {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64_lossy(n)
            .unwrap_or(2048),
        Some(Value::Str(s)) => {
            let t = s.trim();
            if t.is_empty() {
                2048
            } else {
                crate::runtime::core::value::number::parse(t)
                    .and_then(|v| crate::runtime::core::value::number::to_i64_lossy(&v))
                    .unwrap_or(2048)
            }
        }
        _ => 2048,
    };
    if !(1024..=4096).contains(&bits) {
        return Err(err("密钥位数必须在 1024~4096 之间"));
    }
    let mut rng = Rng10(rand::thread_rng());
    let key = RsaPrivateKey::new(&mut rng, bits as usize)
        .map_err(|e| err(format!("生成RSA密钥失败: {}", e)))?;
    let private_pem = key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| err(format!("编码私钥失败: {}", e)))?;
    let public_pem = key
        .to_public_key()
        .to_public_key_pem(LineEnding::LF)
        .map_err(|e| err(format!("编码公钥失败: {}", e)))?;
    Ok(Value::Str(json_obj(&[
        ("公钥", Value::Str(public_pem)),
        ("私钥", Value::Str(private_pem.as_str().to_string())),
    ])))
}

/// 内置函数「RSA加密」实现。
pub(crate) fn rsa_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let pub_key = parse_rsa_public_key(&d.inputs.string(1)).map_err(err)?;
    let ct = pub_key
        .pkcs1v15_encrypt(d.inputs.string(2).as_bytes())
        .map_err(|e| err(format!("RSA加密失败: {}", e)))?;
    Ok(Value::Str(util::base64_encode(&ct)))
}

/// 内置函数「RSA解密」实现。
pub(crate) fn rsa_decrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let priv_key = parse_rsa_private_key(&d.inputs.string(1)).map_err(err)?;
    let ct =
        util::base64_decode(&d.inputs.string(2)).ok_or_else(|| err("密文base64解码失败"))?;
    let pt = priv_key
        .pkcs1v15_decrypt(&ct)
        .map_err(|e| err(format!("RSA解密失败: {}", e)))?;
    Ok(Value::Str(String::from_utf8_lossy(&pt).into_owned()))
}

/// 内置函数「Ed25519种子大小」实现。
pub(crate) fn ed25519_seed_len(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(32.0))
}

/// 内置函数「Ed25519生成密钥」实现。
pub(crate) fn ed25519_keygen(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let mut seed = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut seed);
    let sk = SigningKey::from_bytes(&seed);
    let vk = sk.verifying_key();
    Ok(Value::map({
        let mut m = indexmap::IndexMap::new();
        m.insert("公钥".to_string(), bytes_value(vk.to_bytes().to_vec()));
        m.insert(
            "私钥".to_string(),
            bytes_value(sk.to_keypair_bytes().to_vec()),
        );
        m
    }))
}

/// 内置函数「Ed25519从种子生成密钥」实现。
pub(crate) fn ed25519_key_from_seed(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let seed = arg_bytes(d, 1);
    if seed.len() != 32 {
        return Err(err("seed 长度错误，必须为32字节"));
    }
    let mut s = [0u8; 32];
    s.copy_from_slice(&seed);
    let sk = SigningKey::from_bytes(&s);
    let vk = sk.verifying_key();
    Ok(Value::map({
        let mut m = indexmap::IndexMap::new();
        m.insert("公钥".to_string(), bytes_value(vk.to_bytes().to_vec()));
        m.insert(
            "私钥".to_string(),
            bytes_value(sk.to_keypair_bytes().to_vec()),
        );
        m
    }))
}

/// 内置函数「Ed25519签名」实现。
pub(crate) fn ed25519_sign(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let key = arg_bytes(d, 1);
    let sk = match key.len() {
        32 => {
            let mut s = [0u8; 32];
            s.copy_from_slice(&key);
            SigningKey::from_bytes(&s)
        }
        64 => {
            let mut s = [0u8; 32];
            s.copy_from_slice(&key[..32]);
            SigningKey::from_bytes(&s)
        }
        _ => return Err(err("字符串私钥长度必须为32或64字节")),
    };
    let msg = arg_bytes(d, 2);
    let sig = sk.sign(&msg);
    Ok(bytes_value(sig.to_bytes().to_vec()))
}

/// 内置函数「Ed25519验证签名」实现。
pub(crate) fn ed25519_verify(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let pk = arg_bytes(d, 1);
    let msg = arg_bytes(d, 2);
    let sig = arg_bytes(d, 3);
    if pk.len() != 32 {
        return Err(err("公钥长度错误，必须为32字节"));
    }
    if sig.len() != 64 {
        return Err(err("签名长度错误，必须为64字节"));
    }
    let mut pkb = [0u8; 32];
    pkb.copy_from_slice(&pk);
    let mut sigb = [0u8; 64];
    sigb.copy_from_slice(&sig);
    let ok = match VerifyingKey::from_bytes(&pkb) {
        Ok(vk) => vk
            .verify_strict(&msg, &Signature::from_bytes(&sigb))
            .is_ok(),
        Err(_) => false,
    };
    Ok(Value::Bool(ok))
}

/// 内置函数「Ed25519公钥转换为Curve25519」实现。
pub(crate) fn ed25519_pubkey_to_curve25519(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let pk = arg_bytes(d, 1);
    if pk.len() != 32 {
        return Err(err("公钥长度必须为32字节"));
    }
    let mut b = [0u8; 32];
    b.copy_from_slice(&pk);
    Ok(bytes_value(edwards_to_montgomery(&b).to_vec()))
}

/// 内置函数「Ed25519私钥转换为Curve25519」实现。
pub(crate) fn ed25519_privkey_to_curve25519(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let pk = arg_bytes(d, 1);
    if pk.len() < 32 {
        return Err(err("私钥长度不足，必须至少32字节"));
    }
    Ok(bytes_value(
        edwards_private_to_curve25519_scalar(&pk[..32]).to_vec(),
    ))
}

/// 内置函数「Ed25519从Curve25519生成密钥」实现。
pub(crate) fn ed25519_key_from_curve25519(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数数量错误"));
    }
    let priv_key = arg_bytes(d, 1);
    let pub_key = arg_bytes(d, 2);
    if priv_key.len() != 32 || pub_key.len() != 32 {
        return Err(err("curve25519 公私钥必须都是32字节"));
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&priv_key);
    let mut u = [0u8; 32];
    u.copy_from_slice(&pub_key);
    let shared = x25519_dalek::x25519(k, u);
    Ok(Value::map({
        let mut m = indexmap::IndexMap::new();
        m.insert("共享密钥".to_string(), bytes_value(shared.to_vec()));
        m.insert("私钥".to_string(), bytes_value(priv_key));
        m
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chacha_roundtrip_and_tamper() {
        let key = [9u8; 32];
        let ct_hex = chacha_encrypt(&key, "nebula-aead".as_bytes()).unwrap();
        let ct = hex_decode(&ct_hex).unwrap();
        assert_eq!(chacha_decrypt(&key, &ct).unwrap(), "nebula-aead");

        let mut tampered = ct.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(chacha_decrypt(&key, &tampered).is_err());
        assert!(chacha_decrypt(&[8u8; 32], &ct).is_err());
    }

    #[test]
    fn ecb_roundtrip_and_padding() {
        let key = [7u8; 16];
        let ct = ecb_encrypt(&key, b"wechat-media").unwrap();
        assert_eq!(ct.len() % 16, 0);
        assert_eq!(ecb_decrypt(&key, &ct).unwrap(), b"wechat-media");
        // 空明文也要补齐一个完整块。
        let empty = ecb_encrypt(&key, b"").unwrap();
        assert_eq!(empty.len(), 16);
        assert!(ecb_decrypt(&key, &empty).unwrap().is_empty());
        assert!(ecb_decrypt(&[8u8; 16], &ct).is_err());
    }

    #[test]
    fn cbc_rejects_invalid_padding_bytes() {
        let key = [0u8; 16];
        let iv = [1u8; 16];
        let ct_hex = cbc_encrypt(&key, &iv, b"A").unwrap();
        let mut ct = hex_decode(&ct_hex).unwrap();
        let last = ct.len() - 1;
        ct[last] = 2;
        assert!(cbc_decrypt(&key, &iv, &ct).is_err());
    }
}
