use std::sync::LazyLock;

use regex::Regex;

/// 展开 Windows 风格的 `%变量%`：变量存在时替换为值，不存在或非 Windows 时原样保留。
pub fn expand_env_path(s: &str) -> String {
    if !cfg!(windows) || !s.contains('%') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        let Some(end) = tail.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &tail[..end];
        match crate::base::config::env_var_opt(name) {
            Some(v) if !name.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// 浮点格式化：统一走 `number::fmt`（最短往返、整值不带小数、`-0` 归一为 `0`）。
pub fn fmt_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    crate::runtime::core::value::number::fmt(&crate::runtime::core::value::number::from_f64_lossy(v))
}

/// 按行切分（按 \n 切分、去除行尾 \r、 且丢弃文件末尾换行产生的最后一个空元素）。
pub fn split_lines(data: &[u8]) -> Vec<String> {
    let raw = String::from_utf8_lossy(data);
    // 文件开头的 UTF-8 BOM 不属于源码：留着会让首行 `$引入` / 词条头识别失败。
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
}

static RE_BLOCK1: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*([^*]|\*+[^*/])*\*+/").unwrap());

static RE_BLOCK2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*[^*]*\*+([^*/][^*]*\*+)*/").unwrap());

static RE_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//.*").unwrap());

/// RemoveComments：去除块注释与行注释。
pub fn remove_comments(text: &str) -> String {
    let t = RE_BLOCK1.replace_all(text, "");
    let t = RE_BLOCK2.replace_all(&t, "");
    RE_LINE.replace_all(&t, "").to_string()
}

/// RandNum：区间随机整数；区间非法时返回 min-1（调用方据此判空）。
pub fn rand_num(min: i64, max: i64) -> i64 {
    use rand::Rng;
    if max < min {
        return min - 1;
    }
    let mut rng = rand::thread_rng();
    rng.gen_range(min..=max)
}

/// unescapeText：处理 \r→换行、\:→冒号、\\→反斜杠。
pub fn unescape_text(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'r' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                b':' => {
                    out.push(':');
                    i += 2;
                    continue;
                }
                b'\\' => {
                    out.push('\\');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 还原方括号字面转义：`\[` → `[`、`\]` → `]`。
pub fn unescape_brackets(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && matches!(bytes.get(i + 1), Some(b'[') | Some(b']')) {
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 本机局域网 IP：UDP「连接」只选路不发包，取默认出口网卡地址；取不到时回退 127.0.0.1。
pub fn local_ip() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::net::UdpSocket;
        for (bind, probe) in [
            ("0.0.0.0:0", "8.8.8.8:80"),
            ("[::]:0", "[2001:4860:4860::8888]:80"),
        ] {
            let Ok(sock) = UdpSocket::bind(bind) else {
                continue;
            };
            if sock.connect(probe).is_err() {
                continue;
            }
            let Ok(addr) = sock.local_addr() else {
                continue;
            };
            let ip = addr.ip();
            if ip.is_unspecified() || ip.is_loopback() {
                continue;
            }
            // 链路本地地址（169.254.x.x / fe80::）不能用于跨机访问，继续探测下一族。
            if match ip {
                std::net::IpAddr::V4(v4) => v4.is_link_local(),
                std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
            } {
                continue;
            }
            return ip.to_string();
        }
        "127.0.0.1".to_string()
    }
    #[cfg(target_arch = "wasm32")]
    {
        "127.0.0.1".to_string()
    }
}

/// 判断字符是否为汉字（CJK 统一表意文字）。
pub fn is_han(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF
        | 0x3400..=0x4DBF
        | 0x20000..=0x2A6DF
        | 0xF900..=0xFAFF)
}

/// scanKeyPrefix：扫描 text 开头的键名，返回操作符起始下标。
pub fn scan_key_prefix(text: &str) -> usize {
    scan_key_prefix_dyn(text, false)
}

/// 变量名词法扫描：返回变量名结束（即算子起始）的字节下标。
pub fn scan_key_prefix_dyn(text: &str, allow_dyn: bool) -> usize {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n && bytes[i] == b'*' {
        i += 1;
    }
    let mut json_head = false;
    while i < n {
        let c = bytes[i];
        if json_head {
            if c == b'>' {
                json_head = false;
                i += 1;
                continue;
            }
            break;
        }
        if c == b'-' && i + 1 < n && bytes[i + 1] == b':' {
            break;
        }
        if c == b'-' {
            json_head = true;
            i += 1;
            continue;
        }
        if allow_dyn && c == b'%' {
            match text[i + 1..].find('%') {
                Some(off) => {
                    i = i + 1 + off + 1;
                    continue;
                }
                None => break,
            }
        }
        if c.is_ascii_alphanumeric() || c == b'_' {
            i += 1;
            continue;
        }
        let ch = match text[i..].chars().next() {
            Some(ch) => ch,
            None => break,
        };
        if is_han(ch) || ch.is_alphabetic() || ch.is_numeric() {
            i += ch.len_utf8();
            continue;
        }
        break;
    }
    i
}

/// Base64 编码（标准表）。
pub fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Base64 解码。超长输入按解码失败处理，避免在分配前失去长度控制。
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    crate::security::limits::check(s.len(), "Base64 解码").ok()?;
    let out = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    crate::security::limits::check(out.len(), "Base64 解码").ok()?;
    Some(out)
}



/// 转义控制字符，保证输出为单行可见文本： 先转义反斜杠（避免把原本就是 \n 字面量的内容二次混淆），再依次转义 \r/\n/\t。
pub fn escape_control_chars(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// 单调秒计时（跨平台的唯一时钟入口）。
///
/// `wasm32-unknown-unknown` 没有时钟：`Instant::now()` / `SystemTime::now()` 一调用就 panic
/// （std 的 "time not implemented on this platform"）。引擎里用到时钟的地方只有
/// TTL / 执行超时这类粗粒度判断，所以统一成秒级 f64：
/// 桌面端以首次取值为基准保持单调；wasm 端取 JS 的 `Date.now()`
/// （系统时间被调整时可能不单调，对超时判断够用）。
pub fn monotonic_secs() -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::OnceLock;
        use std::time::Instant;
        static BASE: OnceLock<Instant> = OnceLock::new();
        BASE.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_env_path_keeps_unknown_vars() {
        assert_eq!(expand_env_path("private/a.txt"), "private/a.txt");
        assert_eq!(
            expand_env_path("%NEBULA_TEST_NOT_SET_XYZ%\\a"),
            "%NEBULA_TEST_NOT_SET_XYZ%\\a"
        );
        if cfg!(windows) {
            let drive = crate::base::config::env_var("SystemDrive", "");
            assert!(!drive.is_empty(), "SystemDrive 缺失");
            assert_eq!(
                expand_env_path("%SystemDrive%\\Nebula"),
                format!("{drive}\\Nebula")
            );
        }
    }

    #[test]
    fn escape_control_chars_matches_go() {
        assert_eq!(escape_control_chars("a\nb\tc\rd\\e"), "a\\nb\\tc\\rd\\\\e");
        assert_eq!(escape_control_chars("无控制字符"), "无控制字符");
    }
}
