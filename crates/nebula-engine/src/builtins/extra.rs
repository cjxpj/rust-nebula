//! 补齐类内置函数：中文转拼音 / 炫酷文字 / 哈基米加解密。
//!
//! `github.com/cjxpj/hajimimanbo`（哈基米加解密算法）。
//!
//! 说明：`string.rs` 的 `中文转拼音`/`炫酷文字` 与 `crypto.rs` 的 `哈基米加解密` 已不再注册占位，
//! 真实现全部在本模块（`register_all` 中本模块最后执行，同名覆盖）。

use chacha20poly1305::aead::generic_array::GenericArray;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::ChaCha20Poly1305;
use hkdf::Hkdf;
use num_bigint::{BigInt, Sign};
use num_traits::{ToPrimitive, Zero};
use pinyin::ToPinyinMulti;
use rand::RngCore;
use sha2::Sha256;

use crate::builtins::reg;
use crate::value::Value;

// ===================== 中文转拼音 =====================

/// 中文转拼音（`pinyin.Tone2` + 多音字）。
///
/// 输出紧凑 JSON 二维数组，每个汉字一项（含全部读音），声调用数字表示且位于韵母之后
/// （等价 Rust `pinyin` crate 的 `with_tone_num`）。
/// 无拼音的字符（非汉字等）跳过。例：`$中文转拼音 了$` → `[["le","lia3o","lia4o"]]`。
fn pin_yin(text: &str) -> String {
    let mut out: Vec<Vec<String>> = Vec::new();
    for multi in text.to_pinyin_multi().flatten() {
        let readings: Vec<String> = multi
            .into_iter()
            .map(|p| p.with_tone_num().to_string())
            .collect();
        out.push(readings);
    }
    serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string())
}

// ===================== 哈基米加解密 =====================

const HAJIMI_MAGIC: &[u8] = b"HJM1";
const HAJIMI_SALT_SIZE: usize = 16;
const HAJIMI_NONCE_SIZE: usize = 12;
const HAJIMI_KEY_SIZE: usize = 32;
const HAJIMI_INFO: &[u8] = b"HaJiMiManbo";
const LZ_WINDOW_SIZE: usize = 1024;
const HAJIMI_SYMBOLS: [char; 5] = ['哈', '基', '米', '曼', '波'];

/// LZ77 三元组。
#[derive(Clone, Copy)]
struct Triple {
    offset: usize,
    length: usize,
    next: u8,
}

/// 五进制编码（大端整数按 5 取余，余数映射为哈基米字符）。
fn to_hajimi_string(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let mut n = BigInt::from_bytes_be(Sign::Plus, data);
    let base = BigInt::from(5);
    let mut out: Vec<char> = Vec::new();
    while !n.is_zero() {
        let rem = (&n % &base).to_u8().unwrap_or(0) as usize;
        out.push(HAJIMI_SYMBOLS[rem]);
        n = &n / &base;
    }
    out.reverse();
    out.into_iter().collect()
}

/// 五进制解码（非法字符返回 None）。
fn from_hajimi_string(s: &str) -> Option<Vec<u8>> {
    let base = BigInt::from(5);
    let mut n = BigInt::from(0);
    for r in s.chars() {
        let v = match r {
            '哈' => 0,
            '基' => 1,
            '米' => 2,
            '曼' => 3,
            '波' => 4,
            _ => return None,
        };
        n = (&n * &base) + BigInt::from(v);
    }
    if n.is_zero() {
        // 对 0 返回空切片。
        return Some(Vec::new());
    }
    Some(n.to_bytes_be().1)
}

/// LZ77 压缩。
fn compress_lz77(input: &str) -> Vec<Triple> {
    let data = input.as_bytes();
    let mut result = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let mut best_offset = 0usize;
        let mut best_length = 0usize;
        let start = i.saturating_sub(LZ_WINDOW_SIZE);
        for j in start..i {
            let mut length = 0usize;
            while i + length < data.len() && data[j + length] == data[i + length] {
                length += 1;
            }
            if length > best_length {
                best_length = length;
                best_offset = i - j;
            }
        }
        let next = if i + best_length < data.len() {
            data[i + best_length]
        } else {
            0
        };
        result.push(Triple {
            offset: best_offset,
            length: best_length,
            next,
        });
        i += best_length + 1;
    }
    result
}

/// LZ77 解压。
fn decompress_lz77(triples: &[Triple]) -> String {
    let mut data: Vec<u8> = Vec::with_capacity(1024);
    for t in triples {
        let start = data.len() as isize - t.offset as isize;
        for k in 0..t.length {
            let idx = (start + k as isize) as usize;
            let b = data[idx];
            data.push(b);
        }
        if t.next != 0 {
            data.push(t.next);
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// 三元组序列化（大端 2 字节 Offset + 2 字节 Length + 1 字节 Next）。
fn triples_to_bytes(triples: &[Triple]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(triples.len() * 5);
    for t in triples {
        buf.push((t.offset >> 8) as u8);
        buf.push((t.offset & 0xFF) as u8);
        buf.push((t.length >> 8) as u8);
        buf.push((t.length & 0xFF) as u8);
        buf.push(t.next);
    }
    buf
}

/// 三元组反序列化。
fn bytes_to_triples(data: &[u8]) -> Vec<Triple> {
    let mut triples = Vec::new();
    let mut i = 0usize;
    while i + 4 < data.len() {
        let offset = (data[i] as usize) << 8 | data[i + 1] as usize;
        let length = (data[i + 2] as usize) << 8 | data[i + 3] as usize;
        triples.push(Triple {
            offset,
            length,
            next: data[i + 4],
        });
        i += 5;
    }
    triples
}

/// HKDF-SHA256 派生 32 字节密钥。
fn derive_key(token: &str, salt: &[u8]) -> Option<[u8; HAJIMI_KEY_SIZE]> {
    let hk = Hkdf::<Sha256>::new(Some(salt), token.as_bytes());
    let mut key = [0u8; HAJIMI_KEY_SIZE];
    hk.expand(HAJIMI_INFO, &mut key).ok()?;
    Some(key)
}

/// 哈基米加密。
/// 输出格式：`哈基米字符串( "HJM1" + salt(16) + nonce(12) + ChaCha20Poly1305密文 )`。
/// 任一步失败返回空串。
fn hajimi_encrypt(plain: &str, token: &str) -> String {
    let triples = compress_lz77(plain);
    let compressed = triples_to_bytes(&triples);

    let mut salt = [0u8; HAJIMI_SALT_SIZE];
    rand::thread_rng().fill_bytes(&mut salt);

    let key = match derive_key(token, &salt) {
        Some(k) => k,
        None => return String::new(),
    };
    let cipher = match ChaCha20Poly1305::new_from_slice(&key) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    let mut nonce_bytes = [0u8; HAJIMI_NONCE_SIZE];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = GenericArray::from_slice(&nonce_bytes);

    let ciphertext = match cipher.encrypt(nonce, compressed.as_slice()) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    let mut buf = Vec::with_capacity(4 + HAJIMI_SALT_SIZE + HAJIMI_NONCE_SIZE + ciphertext.len());
    buf.extend_from_slice(HAJIMI_MAGIC);
    buf.extend_from_slice(&salt);
    buf.extend_from_slice(&nonce_bytes);
    buf.extend_from_slice(&ciphertext);

    to_hajimi_string(&buf)
}

/// 哈基米解密，可解既有密文。失败返回空串。
fn hajimi_decrypt(data: &str, token: &str) -> String {
    let raw = match from_hajimi_string(data) {
        Some(r) => r,
        None => return String::new(),
    };
    let header = HAJIMI_MAGIC.len() + HAJIMI_SALT_SIZE + HAJIMI_NONCE_SIZE;
    if raw.len() < header || &raw[..HAJIMI_MAGIC.len()] != HAJIMI_MAGIC {
        return String::new();
    }

    let mut off = HAJIMI_MAGIC.len();
    let salt = &raw[off..off + HAJIMI_SALT_SIZE];
    off += HAJIMI_SALT_SIZE;
    let nonce_bytes = &raw[off..off + HAJIMI_NONCE_SIZE];
    off += HAJIMI_NONCE_SIZE;
    let ciphertext = &raw[off..];

    let key = match derive_key(token, salt) {
        Some(k) => k,
        None => return String::new(),
    };
    let cipher = match ChaCha20Poly1305::new_from_slice(&key) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    let nonce = GenericArray::from_slice(nonce_bytes);
    let compressed = match cipher.decrypt(nonce, ciphertext) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    let triples = bytes_to_triples(&compressed);
    decompress_lz77(&triples)
}

// ===================== 注册 =====================

pub fn register() {
    // 中文转拼音 <文本>。
    reg("中文转拼音", 1, false, |d| {
        Ok(Value::Str(pin_yin(&d.inputs.string(1))))
    });

    // 炫酷文字 <文本> [字体]（默认 standard 字体）。
    reg("炫酷文字", 2, false, |d| {
        let font = d.inputs.string_default(2, "standard");
        match crate::builtins::figlet::render(&d.inputs.string(1), &font) {
            Ok(s) => Ok(Value::Str(s)),
            Err(e) => Err(crate::builtins::err(e)),
        }
    });

    // 哈基米加密 <文本> [密钥]（默认密钥 cjxpj）。
    reg("哈基米加密", 2, false, |d| {
        let text = d.inputs.string(1);
        let token = d.inputs.string_default(2, "cjxpj");
        Ok(Value::Str(hajimi_encrypt(&text, &token)))
    });

    // 哈基米解密 <文本> [密钥]（默认密钥 cjxpj）。
    reg("哈基米解密", 2, false, |d| {
        let data = d.inputs.string(1);
        let token = d.inputs.string_default(2, "cjxpj");
        Ok(Value::Str(hajimi_decrypt(&data, &token)))
    });
}
