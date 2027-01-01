use std::sync::Arc;

use encoding_rs::{GB18030, GBK};

use crate::builtins::err;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

fn bytes_value(b: Vec<u8>) -> Value {
    Value::Bytes(Arc::new(b))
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
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let hex_val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        out.push((hex_val(bytes[i])? << 4) | hex_val(bytes[i + 1])?);
        i += 2;
    }
    Some(out)
}

/// 读取第 i 个参数（文本语义）：字符串原样、字节串按 UTF-8 宽松解码、其余 AnyToString。
fn arg_text(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(Value::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
        Some(v) => crate::runtime::core::value::convert::any_to_string(v),
        None => String::new(),
    }
}

/// 读取第 i 个参数的原始字节：字节串原样，图片字节标记解码还原，其余取其 UTF-8 字节。
fn arg_bytes(d: &DicInputs, i: usize) -> Vec<u8> {
    match d.inputs.get(i) {
        Some(Value::Bytes(b)) => (**b).clone(),
        Some(Value::Str(s)) => match crate::runtime::core::value::convert::decode_image_marker(s) {
            Some((b, _)) => b,
            None => s.as_bytes().to_vec(),
        },
        Some(v) => crate::runtime::core::value::convert::any_to_string(v).into_bytes(),
        None => Vec::new(),
    }
}

/// GBK / GB18030 编码：有不可映射字符返回 None。
fn encode_with(enc: &'static encoding_rs::Encoding, text: &str) -> Option<Vec<u8>> {
    let (bytes, _, had) = enc.encode(text);
    if had {
        None
    } else {
        Some(bytes.into_owned())
    }
}

/// GBK / GB18030 解码：无效字节以替换字符处理（不报错）。
fn decode_with(enc: &'static encoding_rs::Encoding, data: &[u8]) -> String {
    let (s, _, _) = enc.decode(data);
    s.into_owned()
}

/// ISO-8859-1 编码：码点超过 0xFF 时返回 None。
fn latin1_encode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        let cp = c as u32;
        if cp > 0xFF {
            return None;
        }
        out.push(cp as u8);
    }
    Some(out)
}

/// ISO-8859-1 解码：字节即码点。
fn latin1_decode(data: &[u8]) -> String {
    data.iter().map(|&b| b as char).collect()
}

/// 逐字节展开为 8 位二进制串（%08b 表）。
fn bin_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 8);
    for b in data {
        s.push_str(&format!("{:08b}", b));
    }
    s
}

/// HZ-GB2312 编码（GBK 表 + HZ 框架）。失败返回 None。
fn hz_encode(text: &str) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut gb = false;
    for ch in text.chars() {
        if (ch as u32) < 0x80 {
            let c = ch as u8;
            if c == b'~' {
                out.push(b'~');
                out.push(b'~');
            } else {
                if gb {
                    out.push(b'~');
                    out.push(b'}');
                    gb = false;
                }
                out.push(c);
            }
        } else {
            let buf: String = ch.to_string();
            let (bytes, _, had) = GBK.encode(&buf);
            if had || bytes.len() != 2 || bytes[0] < 0x80 {
                return None;
            }
            let c0 = bytes[0].wrapping_sub(0x80);
            let c1 = bytes[1].wrapping_sub(0x80);
            if !(0x21..0x7e).contains(&c0) || !(0x21..0x7f).contains(&c1) {
                return None;
            }
            if !gb {
                out.push(b'~');
                out.push(b'{');
                gb = true;
            }
            out.push(c0);
            out.push(c1);
        }
    }
    Some(out)
}

/// HZ-GB2312 解码；无效序列以替换字符处理。
fn hz_decode(data: &[u8]) -> String {
    fn flush(out: &mut String, buf: &mut Vec<u8>) {
        if !buf.is_empty() {
            let (s, _, _) = GBK.decode(&buf[..]);
            out.push_str(&s);
            buf.clear();
        }
    }

    let mut out = String::new();
    let mut gb_buf: Vec<u8> = Vec::new();
    let mut gb = false;
    let mut i = 0;
    while i < data.len() {
        let c0 = data[i];
        if c0 >= 0x80 {
            flush(&mut out, &mut gb_buf);
            out.push('\u{FFFD}');
            i += 1;
            continue;
        }
        if c0 == b'~' {
            if i + 1 >= data.len() {
                flush(&mut out, &mut gb_buf);
                out.push('\u{FFFD}');
                break;
            }
            match data[i + 1] {
                b'{' => {
                    gb = true;
                    i += 2;
                }
                b'}' => {
                    flush(&mut out, &mut gb_buf);
                    gb = false;
                    i += 2;
                }
                b'~' => {
                    flush(&mut out, &mut gb_buf);
                    out.push('~');
                    i += 2;
                }
                b'\n' => {
                    i += 2;
                }
                _ => {
                    flush(&mut out, &mut gb_buf);
                    out.push('\u{FFFD}');
                    i += 2;
                }
            }
            continue;
        }
        if !gb {
            flush(&mut out, &mut gb_buf);
            out.push(c0 as char);
            i += 1;
        } else {
            if i + 1 >= data.len() {
                flush(&mut out, &mut gb_buf);
                out.push('\u{FFFD}');
                break;
            }
            let c1 = data[i + 1];
            if !(0x21..0x7e).contains(&c0) || !(0x21..0x7f).contains(&c1) {
                flush(&mut out, &mut gb_buf);
                out.push('\u{FFFD}');
                i += 1;
                continue;
            }
            gb_buf.push(c0 + 0x80);
            gb_buf.push(c1 + 0x80);
            i += 2;
        }
    }
    flush(&mut out, &mut gb_buf);
    out
}

/// url.QueryEscape：空格转 +，仅保留 A-Za-z0-9-_.~。
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// url.QueryUnescape：%XX 与 + 解码；非法转义返回 None。
fn query_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let hex_val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_val(bytes[i + 1])?;
                let lo = hex_val(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// 严格 RFC 3986 百分号编码：仅保留 `A-Za-z0-9-_.~`，其余字节编码为 `%XX`（大写十六进制）。
fn rfc3986_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(data.len());
    for &b in data {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// url.PathEscape：保留 A-Za-z0-9-_.~$&+:=@，其余按 UTF-8 百分号编码。
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'~' | b'$' | b'&' | b'+' | b':' | b'=' | b'@'
            )
        {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// url.PathUnescape：只解码 %XX（不处理 +）；非法转义返回 None。
fn path_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let hex_val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// 内置函数「编码」实现。
pub(crate) fn encode_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let kind = d.inputs.string(1);
    match kind.as_str() {
        "GBK" => match encode_with(GBK, &arg_text(d, 2)) {
            Some(b) => Ok(bytes_value(b)),
            None => Err(err("报错")),
        },
        "GB18030" => match encode_with(GB18030, &arg_text(d, 2)) {
            Some(b) => Ok(bytes_value(b)),
            None => Err(err("报错")),
        },
        "HZGB2312" => match hz_encode(&arg_text(d, 2)) {
            Some(b) => Ok(bytes_value(b)),
            None => Err(err("报错")),
        },
        "ASCII" => {
            let text = arg_text(d, 2);
            let parts: Vec<String> = text.chars().map(|c| (c as u32).to_string()).collect();
            Ok(Value::Str(parts.join(" ")))
        }
        "ISO-8859-1" => match latin1_encode(&arg_text(d, 2)) {
            Some(b) => Ok(bytes_value(b)),
            None => Err(err("报错")),
        },
        "十六进制" => Ok(Value::Str(hex_encode(&arg_bytes(d, 2)))),
        "二进制" => Ok(Value::Str(bin_encode(&arg_bytes(d, 2)))),
        _ => Err(err("未知编码")),
    }
}

/// 内置函数「解码」实现。
pub(crate) fn decode_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() != 2 {
        return Err(err("参数错误"));
    }
    let kind = d.inputs.string(1);
    match kind.as_str() {
        "GBK" => Ok(Value::Str(decode_with(GBK, &arg_bytes(d, 2)))),
        "GB18030" => Ok(Value::Str(decode_with(GB18030, &arg_bytes(d, 2)))),
        "HZGB2312" => Ok(Value::Str(hz_decode(&arg_bytes(d, 2)))),
        "ASCII" => {
            let text = arg_text(d, 2);
            let mut out = String::new();
            for part in text.split(' ') {
                match part.parse::<i64>() {
                    Ok(code) => match char::from_u32(code as u32) {
                        Some(ch) => out.push(ch),
                        None => out.push('\u{FFFD}'),
                    },
                    Err(_) => return Err(err("报错")),
                }
            }
            Ok(Value::Str(out))
        }
        "ISO-8859-1" => Ok(Value::Str(latin1_decode(&arg_bytes(d, 2)))),
        "十六进制" => match hex_decode(&d.inputs.string(2)) {
            Some(b) => Ok(match String::from_utf8(b) {
                Ok(s) => Value::Str(s),
                Err(e) => bytes_value(e.into_bytes()),
            }),
            None => Err(err("报错")),
        },
        "二进制" => {
            let s = d.inputs.string(2);
            let bytes = s.as_bytes();
            if !bytes.len().is_multiple_of(8) {
                return Err(err("error1"));
            }
            let mut out = Vec::with_capacity(bytes.len() / 8);
            let mut i = 0;
            while i < bytes.len() {
                let parsed = std::str::from_utf8(&bytes[i..i + 8])
                    .ok()
                    .and_then(|cs| u8::from_str_radix(cs, 2).ok());
                match parsed {
                    Some(v) => out.push(v),
                    None => return Err(err("error2")),
                }
                i += 8;
            }
            Ok(Value::Str(String::from_utf8_lossy(&out).into_owned()))
        }
        _ => Err(err("未知编码")),
    }
}

/// 内置函数「MD5编码」实现。
pub(crate) fn md5_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use md5::{Digest, Md5};
    let digest = Md5::digest(d.inputs.string(1).as_bytes());
    Ok(Value::Str(hex_encode(&digest)))
}

/// 内置函数「B64编码」实现。
pub(crate) fn b64_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(crate::base::util::base64_encode(&arg_bytes(
        d, 1,
    ))))
}

/// 内置函数「B64解码」实现。
pub(crate) fn b64_decode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match crate::base::util::base64_decode(&d.inputs.string(1)) {
        Some(b) => Ok(match String::from_utf8(b) {
            Ok(s) => Value::Str(s),
            Err(e) => bytes_value(e.into_bytes()),
        }),
        None => Ok(Value::Str(String::new())),
    }
}

/// 内置函数「URL编码」实现。
pub(crate) fn url_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(query_escape(&d.inputs.string(1))))
}

/// 内置函数「URL解码」实现。
pub(crate) fn url_decode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match query_unescape(&d.inputs.string(1)) {
        Some(s) => Ok(Value::Str(s)),
        None => Ok(Value::Str(String::new())),
    }
}

/// 内置函数「URL链接编码」实现。
pub(crate) fn url_path_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(path_escape(&d.inputs.string(1))))
}

/// 内置函数「URL规范编码」实现。
pub(crate) fn url_rfc3986_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(rfc3986_encode(&arg_bytes(d, 1))))
}

/// 内置函数「URL链接解码」实现。
pub(crate) fn url_path_decode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    match path_unescape(&d.inputs.string(1)) {
        Some(s) => Ok(Value::Str(s)),
        None => Ok(Value::Str(String::new())),
    }
}

/// 内置函数「sha256」实现。
pub(crate) fn sha256(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(arg_bytes(d, 1));
    Ok(bytes_value(digest.to_vec()))
}

/// 内置函数「sha512」实现。
pub(crate) fn sha512(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sha2::{Digest, Sha512};
    let digest = Sha512::digest(arg_bytes(d, 1));
    Ok(bytes_value(digest.to_vec()))
}

/// 内置函数「SHA512」实现。
pub(crate) fn SHA512(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sha2::{Digest, Sha512};
    let digest = Sha512::digest(d.inputs.string(1).as_bytes());
    Ok(Value::Str(hex_encode(&digest)))
}

/// 内置函数「字节转文本」实现。
pub(crate) fn bytes_to_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(
        String::from_utf8_lossy(&arg_bytes(d, 1)).into_owned(),
    ))
}

/// 内置函数「文本转字节」实现。
pub(crate) fn text_to_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(bytes_value(arg_bytes(d, 1)))
}

/// 内置函数「是文本字节」实现。
pub(crate) fn is_text_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let b = arg_bytes(d, 1);
    let text = !b.contains(&0) && std::str::from_utf8(&b).is_ok();
    Ok(Value::Bool(text))
}

/// 内置函数「字节截取」实现。
pub(crate) fn bytes_slice(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let b = arg_bytes(d, 1);
    let start = d.inputs.usize_checked(2).map_err(err)?;
    let len = if d.inputs.get(3).is_some() {
        d.inputs.usize_checked(3).map_err(err)?
    } else {
        0
    };
    if start >= b.len() {
        return Ok(bytes_value(Vec::new()));
    }
    let end = if len == 0 {
        b.len()
    } else {
        (start + len).min(b.len())
    };
    Ok(bytes_value(b[start..end].to_vec()))
}

/// 内置函数「sha1」实现。
pub(crate) fn sha1(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use sha1::{Digest, Sha1};
    let digest = Sha1::digest(arg_bytes(d, 1));
    Ok(bytes_value(digest.to_vec()))
}

/// 内置函数「HMAC_SHA1」实现。
pub(crate) fn HMAC_SHA1(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    let mut mac = Hmac::<Sha1>::new_from_slice(&arg_bytes(d, 1)).map_err(|e| err(e.to_string()))?;
    mac.update(&arg_bytes(d, 2));
    Ok(bytes_value(mac.finalize().into_bytes().to_vec()))
}

/// 内置函数「HMAC_SHA256」实现。
pub(crate) fn HMAC_SHA256(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&arg_bytes(d, 1)).map_err(|e| err(e.to_string()))?;
    mac.update(&arg_bytes(d, 2));
    Ok(bytes_value(mac.finalize().into_bytes().to_vec()))
}

/// 内置函数「HMAC_SHA512」实现。
pub(crate) fn HMAC_SHA512(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    use hmac::{Hmac, Mac};
    use sha2::Sha512;
    let mut mac =
        Hmac::<Sha512>::new_from_slice(&arg_bytes(d, 1)).map_err(|e| err(e.to_string()))?;
    mac.update(&arg_bytes(d, 2));
    Ok(bytes_value(mac.finalize().into_bytes().to_vec()))
}

/// 内置函数「PBKDF2」实现。
pub(crate) fn PBKDF2(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let password = arg_bytes(d, 1);
    let salt = arg_bytes(d, 2);
    let iterations = d.inputs.int_checked(3, 1, 10_000_000).map_err(err)? as u32;
    let out_len = d.inputs.int_checked(4, 1, 256).map_err(err)? as usize;
    let alg = d.inputs.string_default(5, "sha256").to_ascii_lowercase();
    let derive = |hash_alg: &str| -> crate::base::error::Result<Vec<u8>> {
        macro_rules! run {
            ($hash:ty) => {{
                use hmac::{Hmac, Mac};
                let prf = |msg: &[u8]| -> Vec<u8> {
                    let mut mac = Hmac::<$hash>::new_from_slice(&password)
                        .expect("HMAC 接受任意长度密钥");
                    mac.update(msg);
                    mac.finalize().into_bytes().to_vec()
                };
                let hlen = <$hash as sha2::Digest>::output_size();
                let blocks = out_len.div_ceil(hlen);
                let mut out = Vec::with_capacity(blocks * hlen);
                for block in 1..=blocks as u32 {
                    let mut input = salt.clone();
                    input.extend_from_slice(&block.to_be_bytes());
                    let mut u = prf(&input);
                    let mut t = u.clone();
                    for _ in 1..iterations {
                        u = prf(&u);
                        for (a, b) in t.iter_mut().zip(u.iter()) {
                            *a ^= *b;
                        }
                    }
                    out.extend_from_slice(&t);
                }
                out.truncate(out_len);
                Ok(out)
            }};
        }
        match hash_alg {
            "sha1" => run!(sha1::Sha1),
            "sha256" => run!(sha2::Sha256),
            "sha512" => run!(sha2::Sha512),
            other => Err(err(format!("PBKDF2：不支持的算法 {}", other))),
        }
    };
    Ok(bytes_value(derive(&alg)?))
}

/// 内置函数「整数转字节」实现。
pub(crate) fn int_to_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.int_checked(1, i64::MIN, i64::MAX).map_err(err)? as u64;
    let width = if d.inputs.get(2).is_some() {
        d.inputs.int_checked(2, 1, 8).map_err(err)? as usize
    } else {
        8
    };
    Ok(bytes_value(n.to_le_bytes()[..width].to_vec()))
}

/// 内置函数「整数转字节大端」实现。
pub(crate) fn int_to_bytes_be(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let n = d.inputs.int_checked(1, i64::MIN, i64::MAX).map_err(err)? as u64;
    let width = if d.inputs.get(2).is_some() {
        d.inputs.int_checked(2, 1, 8).map_err(err)? as usize
    } else {
        4
    };
    Ok(bytes_value(n.to_be_bytes()[8 - width..].to_vec()))
}

/// 内置函数「字节长度」实现。
pub(crate) fn bytes_len(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number((arg_bytes(d, 1).len() as i64) as f64))
}

/// 内置函数「字节转整数」实现。
pub(crate) fn bytes_to_int(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let b = arg_bytes(d, 1);
    let start = if d.inputs.get(2).is_some() {
        d.inputs.usize_checked(2).map_err(err)?
    } else {
        0
    };
    if start >= b.len() {
        return Ok(Value::number(0.0));
    }
    let len = if d.inputs.get(3).is_some() {
        d.inputs.usize_checked(3).map_err(err)?
    } else {
        0
    };
    let end = if len == 0 {
        b.len()
    } else {
        (start + len).min(b.len())
    };
    let big = d.inputs.len() < 4 || d.inputs.bool(4);
    let slice = &b[start..end];
    let mut v: u64 = 0;
    if big {
        for &x in slice {
            v = (v << 8) | x as u64;
        }
    } else {
        for (i, &x) in slice.iter().enumerate() {
            v |= (x as u64) << (8 * i);
        }
    }
    Ok(Value::number((v as i64) as f64))
}

/// 内置函数「字节拼接」实现。
pub(crate) fn bytes_concat(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let mut out: Vec<u8> = Vec::new();
    for i in 1..=d.inputs.len() {
        out.extend_from_slice(&arg_bytes(d, i));
    }
    Ok(bytes_value(out))
}

/// 内置函数「重复字节」实现。
pub(crate) fn repeat_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let pat = arg_bytes(d, 1);
    let count = d.inputs.int_checked(2, 0, 1_048_576).map_err(err)? as usize;
    let total = pat.len().saturating_mul(count);
    if total > 64 * 1024 * 1024 {
        return Err(err("重复字节：结果超过 64MB 上限"));
    }
    let mut out = Vec::with_capacity(total);
    for _ in 0..count {
        out.extend_from_slice(&pat);
    }
    Ok(bytes_value(out))
}

/// 内置函数「浮点转字节」实现。
pub(crate) fn float_to_bytes(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let f = match d.inputs.get(1) {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_f64(n),
        Some(Value::Str(s)) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| err("浮点转字节：不是数值"))?,
        _ => return Err(err("浮点转字节：需要数值")),
    };
    let big = d.inputs.get(2).is_some() && d.inputs.bool(2);
    let bytes = if big {
        f.to_be_bytes()
    } else {
        f.to_le_bytes()
    };
    Ok(bytes_value(bytes.to_vec()))
}

/// 内置函数「字节转浮点」实现。
pub(crate) fn bytes_to_float(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let b = arg_bytes(d, 1);
    let start = if d.inputs.get(2).is_some() {
        d.inputs.usize_checked(2).map_err(err)?
    } else {
        0
    };
    let big = d.inputs.len() < 3 || d.inputs.bool(3);
    if start + 8 > b.len() {
        return Err(err("字节转浮点：字节不足 8 个"));
    }
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&b[start..start + 8]);
    let f = if big {
        f64::from_be_bytes(arr)
    } else {
        f64::from_le_bytes(arr)
    };
    Ok(Value::number(f))
}

/// 内置函数「MD转义」实现。
pub(crate) fn markdown_escape(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(md_escape(&d.inputs.string(1))))
}

/// 内置函数「MIME类型」实现。
pub(crate) fn mime_type_of(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(mime_type(&d.inputs.string(1)).to_string()))
}

/// 内置函数「加密词库」实现。
pub(crate) fn dic_encrypt(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let raw = d.inputs.string(1);
    let base = dic_base_dir(d);
    let Some(in_path) = resolve_under(&base, &raw) else {
        return Ok(Value::Bool(false));
    };
    let is_n = in_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("n"))
        .unwrap_or(false);
    if !is_n {
        return Ok(Value::Bool(false));
    }
    let Ok(filedata) = std::fs::read(&in_path) else {
        return Ok(Value::Bool(false));
    };
    let out_rel = std::path::Path::new("encode").join(&raw);
    let Some(out_path) = resolve_under(&base, &out_rel.to_string_lossy()) else {
        return Ok(Value::Bool(false));
    };
    let key = crate::runtime::dict::imports::dic_key();
    let Ok(cipher) =
        crate::runtime::dict::imports::encrypt_dic(&String::from_utf8_lossy(&filedata), &key)
    else {
        return Ok(Value::Bool(false));
    };
    let content = format!("// {}\n{}", crate::VERSION, cipher);
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&out_path, content).is_err() {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(true))
}

/// Markdown 转义：反斜杠本身最先转义，其余特殊字符逐字符加反斜杠。
fn md_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '*' | '_' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.' | '!' | '<' | '>' | '|'
            | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// 按后缀（或文件路径的后缀）查 MIME 类型；未知后缀返回空串。
fn mime_type(raw: &str) -> &'static str {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let suffix = match base.rfind('.') {
        Some(i) => &base[i..],
        None => raw,
    };
    let mut key = suffix.to_lowercase();
    if !key.is_empty() && !key.starts_with('.') {
        key.insert(0, '.');
    }
    match key.as_str() {
        ".avif" => "image/avif",
        ".css" => "text/css; charset=utf-8",
        ".gif" => "image/gif",
        ".htm" | ".html" => "text/html; charset=utf-8",
        ".jpeg" | ".jpg" => "image/jpeg",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".json" => "application/json",
        ".pdf" => "application/pdf",
        ".png" => "image/png",
        ".svg" => "image/svg+xml",
        ".wasm" => "application/wasm",
        ".webp" => "image/webp",
        ".xml" => "text/xml; charset=utf-8",
        ".txt" => "text/plain; charset=utf-8",
        ".csv" => "text/csv; charset=utf-8",
        ".md" => "text/markdown; charset=utf-8",
        ".ico" => "image/vnd.microsoft.icon",
        ".bmp" => "image/bmp",
        ".tif" | ".tiff" => "image/tiff",
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".ogg" => "audio/ogg",
        ".mp4" => "video/mp4",
        ".webm" => "video/webm",
        ".zip" => "application/zip",
        ".gz" => "application/gzip",
        ".tar" => "application/x-tar",
        ".7z" => "application/x-7z-compressed",
        ".rar" => "application/vnd.rar",
        ".doc" => "application/msword",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".xls" => "application/vnd.ms-excel",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".ppt" => "application/vnd.ms-powerpoint",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        ".ttf" => "font/ttf",
        ".otf" => "font/otf",
        ".exe" => "application/x-msdownload",
        _ => "",
    }
}

/// 当前词库文件所在目录：无磁盘文件时退回进程工作目录。
fn dic_base_dir(d: &DicInputs) -> std::path::PathBuf {
    if d.dic.dir.is_empty() {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else {
        std::path::PathBuf::from(&d.dic.dir)
    }
}

/// 把相对路径解析为 base 目录内的绝对路径： 仅接受相对路径，且词法消解 .. 后必须仍在 base 之内，否则返回 None。
fn resolve_under(base: &std::path::Path, raw: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    if raw.is_empty() {
        return None;
    }
    let rel = std::path::Path::new(raw);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::Prefix(_))) {
        return None;
    }
    let mut out = base.to_path_buf();
    for c in rel.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.starts_with(base) {
        Some(out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn b64_encode_is_binary_safe() {
        let out = run(r#"
[f]main
b:$解码 十六进制 ff00$
c:$B64编码 %b%$
d:$解码 十六进制 89504e470d0a1a0a$
e:$B64编码 %d%$
m:±img=iVBORw0KGgo=±
f:$B64编码 %m%$
%c%|%e%|%f%
"#);
        assert_eq!(out, "/wA=|iVBORw0KGgo=|iVBORw0KGgo=", "got {out:?}");
    }

    #[test]
    fn md_escape_matches_native_golden() {
        let out = run(r#"
[f]main
h:你好*世界_测试[a](b)#c+d-e.f!<g>|h{i}j\x
$MD转义 %h%$
"#);
        assert_eq!(
            out, r"你好\*世界\_测试\[a\]\(b\)\#c\+d\-e\.f\!\<g\>\|h\{i\}j\\x",
            "got {out:?}"
        );
    }

    #[test]
    fn text_bytes_check_detects_binary() {
        let out = run(r#"
[f]main
a:$文本转字节 你好世界$
b:$解码 十六进制 ff00$
h:$编码 十六进制 %a%$
x:$是文本字节 %a%$
y:$是文本字节 %b%$
%h%|%x%|%y%
"#);
        assert_eq!(out, "e4bda0e5a5bde4b896e7958c|true|false", "got {out:?}");
    }

    #[test]
    fn mime_type_matches_native_golden() {
        let mime = |s: &str| run(&format!("\n[f]main\nh:{}\n$MIME类型 %h%$\n", s));
        assert_eq!(mime(".png"), "image/png");
        assert_eq!(mime("a.PNG"), "image/png");
        assert_eq!(mime("PNG"), "image/png");
        assert_eq!(mime("foo.txt"), "text/plain; charset=utf-8");
        assert_eq!(mime("tar.gz"), "application/gzip");
        assert_eq!(mime(".html"), "text/html; charset=utf-8");
        assert_eq!(mime(".unknown"), "");
        assert_eq!(mime(""), "");
    }
}
