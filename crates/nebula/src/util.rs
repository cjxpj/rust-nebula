use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::value::Value;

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
        match crate::config::env_var_opt(name) {
            Some(v) if !name.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[start..start + end + 2]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// 浮点格式化（最短往返、不用科学计数法）。
pub fn fmt_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    format!("{}", v)
}

/// AnyIsString：字符串原样返回，否则空串。
pub fn any_is_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        _ => String::new(),
    }
}

/// AnyToString：统一把值转成字符串（数值字符串化，其余 JSON 编码）。
pub fn any_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => fmt_float(*f),
        Value::Decimal(d) => crate::decimal::to_text(d),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Bytes(b) => {
            image_bytes_marker(b).unwrap_or_else(|| String::from_utf8_lossy(b).to_string())
        }
        Value::Ptr(_) => "[指针]".to_string(),
        // 函数值取词条名：装饰器把它追加进列表时落成函数名，运行期再按名还原成指针。
        Value::Func(f) => match &f.body {
            crate::model::FuncBody::Entry(e) => e.trigger.clone(),
            crate::model::FuncBody::Text { .. } => {
                if f.self_name.is_empty() {
                    "[函数]".to_string()
                } else {
                    f.self_name.clone()
                }
            }
        },
        Value::Task(handle) => handle.display(),
        Value::Error(e) => e.text(),
        Value::Tuple(items) => tuple_text(items),
        _ => match serde_json::to_string(&value_to_json(v)) {
            Ok(s) => s,
            Err(_) => String::new(),
        },
    }
}

/// 参数组（元组）的展示文本：`(A, B)`，单元素补尾逗号、空元组 `()`。
fn tuple_text(items: &[Value]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|v| match v {
            Value::Str(s) => s.clone(),
            other => any_to_string(other),
        })
        .collect();
    match parts.len() {
        0 => "()".to_string(),
        1 => format!("({},)", parts[0]),
        _ => format!("({})", parts.join(", ")),
    }
}

/// 图片字节 → ±img=<base64>±；非图片返回 None。
fn image_bytes_marker(b: &[u8]) -> Option<String> {
    let is_image = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"\xff\xd8\xff")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(b"BM")
        || b.starts_with(b"\x00\x00\x01\x00")
        || (b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP");
    if !is_image {
        return None;
    }
    Some(format!("±img={}±", base64_encode(b)))
}

/// 图片信封 → (原始字节, MIME)；不是信封或解不开返回 None。
///
/// 与 [`image_bytes_marker`] 互逆。HTTP 路由把函数返回值当响应体时用它还原二进制，
/// 否则浏览器拿到的是 `±img=<base64>±` 这串文本。
pub fn decode_image_marker(s: &str) -> Option<(Vec<u8>, &'static str)> {
    let b64 = s.strip_prefix("±img=")?.strip_suffix('±')?;
    let b = base64_decode(b64)?;
    let mime = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if b.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        "image/gif"
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        "image/webp"
    } else if b.starts_with(b"BM") {
        "image/bmp"
    } else {
        return None;
    };
    Some((b, mime))
}

/// 类实例转 JSON 的最大展开层数；成员互相引用时到此退化为 `"[对象]"`，避免无限递归。
const CLASS_JSON_MAX_DEPTH: usize = 8;

/// Value -> serde_json::Value。类实例按公开成员展开成 JSON 对象。
pub fn value_to_json(v: &Value) -> serde_json::Value {
    value_to_json_at(v, 0)
}

fn value_to_json_at(v: &Value, depth: usize) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Int(n) => J::Number((*n).into()),
        Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(J::Number)
            .unwrap_or(J::Null),
        Value::Decimal(d) => crate::decimal::to_json(d),
        Value::Str(s) => J::String(s.clone()),
        Value::Bytes(b) => J::String(base64_encode(b)),
        Value::List(l) => J::Array(l.iter().map(|x| value_to_json_at(x, depth)).collect()),
        Value::Tuple(l) => J::Array(l.iter().map(|x| value_to_json_at(x, depth)).collect()),
        Value::Map(m) => {
            let mut o = serde_json::Map::new();
            for (k, val) in m.iter() {
                o.insert(k.clone(), value_to_json_at(val, depth));
            }
            J::Object(o)
        }
        Value::Time(t) => J::String(t.to_rfc3339()),
        Value::Error(e) => e.to_json(),
        Value::Class(c) => class_to_json(c, depth),
        Value::Func(_) => J::Null,
        Value::Ptr(_) => J::Null,
        Value::Task(handle) => J::String(handle.display()),
    }
}

/// 类实例 → JSON 对象：按键名排序输出全部实例字段。
fn class_to_json(c: &crate::model::ClassInstance, depth: usize) -> serde_json::Value {
    use serde_json::Value as J;
    if depth >= CLASS_JSON_MAX_DEPTH {
        return J::String("[对象]".to_string());
    }
    let mut fields: Vec<(String, Value)> = c.local_value.get_all().into_iter().collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    let mut o = serde_json::Map::with_capacity(fields.len());
    for (key, val) in fields {
        o.insert(key, value_to_json_at(&val, depth + 1));
    }
    J::Object(o)
}

/// serde_json::Value -> Value。
pub fn json_to_value(j: &serde_json::Value) -> Value {
    use serde_json::Value as J;
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        J::String(s) => Value::Str(s.clone()),
        J::Array(a) => Value::list(a.iter().map(json_to_value).collect()),
        J::Object(o) => {
            let mut m = IndexMap::with_capacity(o.len());
            for (k, v) in o.iter() {
                m.insert(k.clone(), json_to_value(v));
            }
            Value::map(m)
        }
    }
}

fn is_json_start(s: &str) -> bool {
    let t = s.trim_start_matches([' ', '\t', '\n', '\r']);
    t.starts_with('[') || t.starts_with('{')
}

/// IsJSON：是否为 JSON 对象或数组。
pub fn is_json(s: &str) -> bool {
    if !is_json_start(s) {
        return false;
    }
    matches!(
        serde_json::from_str::<serde_json::Value>(s),
        Ok(serde_json::Value::Object(_) | serde_json::Value::Array(_))
    )
}

/// IsJSONResult：是 JSON 对象/数组则返回对应值，否则 None。
pub fn is_json_result(s: &str) -> Option<Value> {
    if !is_json_start(s) {
        return None;
    }
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
            Some(json_to_value(&v))
        }
        _ => None,
    }
}

/// JSON 数值相等：两侧都是整数时按 i128 精确比较，否则按 f64 比较（18 == 18.0 为真）。
fn json_num_eq(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    let ai = a
        .as_i64()
        .map(|v| v as i128)
        .or_else(|| a.as_u64().map(|v| v as i128));
    let bi = b
        .as_i64()
        .map(|v| v as i128)
        .or_else(|| b.as_u64().map(|v| v as i128));
    if let (Some(x), Some(y)) = (ai, bi) {
        return x == y;
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// JSON 值深度相等：对象按字段（键序无关）、数组按元素顺序、数值按数值比较。
fn json_value_eq(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as J;
    match (a, b) {
        (J::Null, J::Null) => true,
        (J::Bool(x), J::Bool(y)) => x == y,
        (J::Number(x), J::Number(y)) => json_num_eq(x, y),
        (J::String(x), J::String(y)) => x == y,
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_value_eq(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).map(|w| json_value_eq(v, w)).unwrap_or(false))
        }
        _ => false,
    }
}

/// 两个文本是否都是 JSON 对象/数组，并按结构深度相等比较。
/// 至少一方不是结构体（标量 / 非法 JSON）时返回 None，由调用方回退到字符串 / 数值比较。
pub fn json_structures_equal(a: &str, b: &str) -> Option<bool> {
    let x = serde_json::from_str::<serde_json::Value>(a).ok()?;
    let y = serde_json::from_str::<serde_json::Value>(b).ok()?;
    let x_struct = x.is_object() || x.is_array();
    let y_struct = y.is_object() || y.is_array();
    if !x_struct || !y_struct {
        return None;
    }
    Some(json_value_eq(&x, &y))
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

/// 拆分赋值行；非赋值行算子为 `None`。
pub fn val_text_test(text: &str) -> (Option<crate::syntax::AssignOp>, String, String) {
    match crate::syntax::lex_assign(text) {
        Some(a) => (Some(a.op), a.key, a.value),
        None => (None, String::new(), String::new()),
    }
}

/// Base64 编码（标准表）。
pub fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// Base64 解码。超长输入按解码失败处理，避免在分配前失去长度控制。
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    crate::limits::check(s.len(), "Base64 解码").ok()?;
    let out = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    crate::limits::check(out.len(), "Base64 解码").ok()?;
    Some(out)
}

/// 静态资源的预压缩表示（与资源同目录的 `<文件>.br` / `<文件>.gz`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticEncoding {
    /// Brotli。
    Br,
    /// gzip。
    Gzip,
}

impl StaticEncoding {
    /// 预压缩文件的扩展名（不含点）。
    pub const fn ext(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gz",
        }
    }

    /// `Content-Encoding` 响应头取值。
    pub const fn content_coding(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gzip",
        }
    }
}

/// 客户端对静态资源可接受编码的解析结果。
///
/// identity 始终作为回退表示，因此不单独记录；这里只表示能否选择预压缩文件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EncodingPreference {
    /// 是否接受 `br`。
    pub br: bool,
    /// 是否接受 `gzip`（含历史别名 `x-gzip`）。
    pub gzip: bool,
}

/// 解析 `Accept-Encoding` 的 q 值，只关心静态预压缩支持的 `br` / `gzip`。
///
/// - 逗号分隔、编码名不区分大小写，`;q=<0..1>` 为权重；
/// - `q=0` 表示不接受，非法 q 值同样按不接受处理；
/// - `*` 为未显式列出的编码提供默认权重，显式条目优先；
/// - 缺失或空头不选择任何预压缩表示；`identity` 与未知编码直接忽略，
///   因为回退路径始终发送原文件。
pub fn parse_accept_encoding(header: &str) -> EncodingPreference {
    let mut br_q: Option<u16> = None;
    let mut gzip_q: Option<u16> = None;
    let mut wildcard_q: Option<u16> = None;
    for part in header.split(',') {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let q = pieces
            .filter_map(|p| {
                let (k, v) = p.split_once('=')?;
                if k.trim().eq_ignore_ascii_case("q") {
                    Some(v.trim())
                } else {
                    None
                }
            })
            .next()
            .map(|v| parse_qvalue(v).unwrap_or(0))
            .unwrap_or(1000);
        if name.eq_ignore_ascii_case("br") {
            br_q = Some(q);
        } else if name.eq_ignore_ascii_case("gzip") || name.eq_ignore_ascii_case("x-gzip") {
            gzip_q = Some(q);
        } else if name == "*" {
            wildcard_q = Some(q);
        }
    }
    EncodingPreference {
        br: br_q.or(wildcard_q).unwrap_or(0) > 0,
        gzip: gzip_q.or(wildcard_q).unwrap_or(0) > 0,
    }
}

/// 解析 q 值（0..=1）为千分比；非法值返回 None。
fn parse_qvalue(raw: &str) -> Option<u16> {
    let value: f64 = raw.parse().ok()?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return None;
    }
    Some((value * 1000.0).round() as u16)
}

/// 静态资源的元数据：只做 `stat`，不读取正文，供流式发送使用。
#[derive(Clone, Debug)]
pub struct StaticMeta {
    /// 实际要发送的文件路径（协商命中时是 `.br` / `.gz` 变体）。
    pub path: std::path::PathBuf,
    /// 文件长度（字节）。
    pub len: u64,
    /// 修改时间（读取失败时为 None）。
    pub modified: Option<std::time::SystemTime>,
    /// 响应的 Content-Type（预压缩变体沿用原文件类型）。
    pub mime: &'static str,
    /// ETag 基础值（不含引号与编码后缀），形如 `<长度 hex>-<修改时间 ns hex>`。
    pub etag_base: String,
}

impl StaticMeta {
    /// 生成带表示编码后缀的强 ETag；identity 不带后缀。
    pub fn etag(&self, encoding: Option<StaticEncoding>) -> String {
        match encoding {
            Some(enc) => format!("\"{}-{}\"", self.etag_base, enc.content_coding()),
            None => format!("\"{}\"", self.etag_base),
        }
    }
}

/// 静态文件内容与缓存元数据。
pub struct StaticAsset {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub modified: Option<std::time::SystemTime>,
}

/// 解析静态资源路径：拒绝 `..`、点文件与越出 base_dir 的路径。
fn resolve_static_file(
    base_dir: &str,
    rel: &str,
) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    let rel = rel.trim_start_matches(['/', '\\']);
    if rel.contains("..") {
        return None;
    }
    let mut p = std::path::PathBuf::from(base_dir);
    let mut pushed = false;
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        // 静态资源不允许点文件/点目录（.env、.git/config 等），避免误发布。
        if seg.starts_with('.') {
            return None;
        }
        p.push(seg);
        pushed = true;
    }
    if !pushed {
        return None;
    }
    let root = std::fs::canonicalize(base_dir).ok()?;
    let full = std::fs::canonicalize(&p).ok()?;
    if !full.starts_with(&root) {
        return None;
    }
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((full, meta))
}

/// 读取静态文件（相对 base_dir），带路径穿越防护；返回内容、MIME 与修改时间。
pub fn serve_static_asset(base_dir: &str, rel: &str) -> Option<StaticAsset> {
    let (full, meta) = resolve_static_file(base_dir, rel)?;
    let data = std::fs::read(&full).ok()?;
    let mime = mime_type(full.to_string_lossy().as_ref());
    Some(StaticAsset {
        data,
        mime,
        modified: meta.modified().ok(),
    })
}

/// 读取静态文件元数据（只 stat，不读正文）。`path` 是已解析的绝对路径。
pub fn static_meta(path: &std::path::Path) -> std::io::Result<StaticMeta> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "静态资源不是普通文件",
        ));
    }
    // 与旧 ETag 完全一致：长度 hex - 修改时间纳秒 hex；取不到时间时用 0。
    let stamp = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(StaticMeta {
        path: path.to_path_buf(),
        len: meta.len(),
        modified: meta.modified().ok(),
        mime: mime_type(path.to_string_lossy().as_ref()),
        etag_base: format!("{:x}-{:x}", meta.len(), stamp),
    })
}

/// 打开静态文件用于流式发送；不读取正文。
pub fn open_static(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// 解析 `<rel>.br` / `<rel>.gz` 预压缩文件的路径与元数据（不读正文）。
fn resolve_static_precompressed(
    base_dir: &str,
    rel: &str,
    encoding: StaticEncoding,
) -> Option<(std::path::PathBuf, std::fs::Metadata)> {
    let sibling = format!("{}.{}", rel.trim_end_matches(['/', '\\']), encoding.ext());
    resolve_static_file(base_dir, &sibling)
}

/// 按 `Accept-Encoding` 解析静态表示，只返回元数据，不读取正文。
///
/// 原文件必须存在（预压缩文件只是同一资源的变体）。返回的 encoding 为
/// `None` 时表示按 identity 发送；不会现场压缩，也不使用部署方未生成的文件。
/// 预压缩变体沿用原文件的 Content-Type 与修改时间语义。
pub fn serve_static_meta(
    base_dir: &str,
    rel: &str,
    accept_encoding: Option<&str>,
) -> Option<(StaticMeta, Option<StaticEncoding>)> {
    let (full, _) = resolve_static_file(base_dir, rel)?;
    let mime = mime_type(full.to_string_lossy().as_ref());
    let preference = parse_accept_encoding(accept_encoding.unwrap_or(""));
    let mut chosen: (std::path::PathBuf, Option<StaticEncoding>) = (full, None);
    // 服务端偏好 br：只要客户端接受且文件存在就优先，避免同一资源出现两套缓存键。
    if preference.br {
        if let Some((path, _)) = resolve_static_precompressed(base_dir, rel, StaticEncoding::Br) {
            chosen = (path, Some(StaticEncoding::Br));
        }
    }
    if chosen.1.is_none() && preference.gzip {
        if let Some((path, _)) = resolve_static_precompressed(base_dir, rel, StaticEncoding::Gzip) {
            chosen = (path, Some(StaticEncoding::Gzip));
        }
    }
    let mut meta = static_meta(&chosen.0).ok()?;
    // 编码变体沿用原文件类型，不能把 .br/.gz 后缀当成 application/gzip。
    meta.mime = mime;
    Some((meta, chosen.1))
}

/// 按 `Accept-Encoding` 读取静态表示：优先 `.br`，其次 `.gz`，否则原文件。
///
/// 保留给需要完整字节的调用方（小文件、嵌入资源、测试）；HTTP 静态路径用
/// [`serve_static_meta`] + [`open_static`] 流式发送，避免整文件读入内存。
pub fn serve_static_negotiated(
    base_dir: &str,
    rel: &str,
    accept_encoding: Option<&str>,
) -> Option<(StaticAsset, Option<StaticEncoding>)> {
    let (meta, encoding) = serve_static_meta(base_dir, rel, accept_encoding)?;
    let data = std::fs::read(&meta.path).ok()?;
    Some((
        StaticAsset {
            data,
            mime: meta.mime,
            modified: meta.modified,
        },
        encoding,
    ))
}

/// 读取静态文件（相对 base_dir），带路径穿越防护；返回 (内容, MIME)。
pub fn serve_static(base_dir: &str, rel: &str) -> Option<(Vec<u8>, &'static str)> {
    serve_static_asset(base_dir, rel).map(|a| (a.data, a.mime))
}

/// 按扩展名推断 MIME 类型（供静态资源托管使用）。
pub fn mime_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "wn" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "map" => "application/json; charset=utf-8",
        "txt" | "n" | "log" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "wasm" => "application/wasm",
        "gz" => "application/gzip",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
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
            let drive = crate::config::env_var("SystemDrive", "");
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

    #[test]
    fn static_assets_reject_dotfiles() {
        let dir = std::env::temp_dir().join(format!(
            "nebula_static_dot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let public = dir.join("public");
        std::fs::create_dir_all(public.join(".git")).unwrap();
        std::fs::create_dir_all(public.join("sub")).unwrap();
        std::fs::write(public.join(".env"), b"SECRET=1").unwrap();
        std::fs::write(public.join(".git/config"), b"[core]").unwrap();
        std::fs::write(public.join("sub/.hidden"), b"hidden").unwrap();
        std::fs::write(public.join("visible.txt"), b"ok").unwrap();
        let base = public.to_string_lossy().to_string();
        assert!(serve_static_asset(&base, ".env").is_none());
        assert!(serve_static_asset(&base, ".git/config").is_none());
        assert!(serve_static_asset(&base, "sub/.hidden").is_none());
        assert_eq!(
            serve_static_asset(&base, "visible.txt").map(|a| a.data),
            Some(b"ok".to_vec())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_public_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_static_enc_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("public")).unwrap();
        dir
    }

    #[test]
    fn accept_encoding_understands_qvalues_and_wildcards() {
        let p = parse_accept_encoding("gzip, br");
        assert!(p.br && p.gzip);

        let p = parse_accept_encoding("gzip;q=0, br;q=0");
        assert!(!p.br && !p.gzip, "q=0 表示不接受");

        let p = parse_accept_encoding("gzip;q=0.001, br;q=0.000");
        assert!(!p.br, "q=0.000 等价于不接受");
        assert!(p.gzip);

        let p = parse_accept_encoding("*");
        assert!(p.br && p.gzip, "通配符覆盖未列出的编码");

        let p = parse_accept_encoding("*;q=0");
        assert!(!p.br && !p.gzip);

        let p = parse_accept_encoding("gzip;q=0, *");
        assert!(p.br, "显式 q=0 不应被通配符覆盖");
        assert!(!p.gzip);

        let p = parse_accept_encoding(" BR ; q=0.5 , GZip ");
        assert!(p.br && p.gzip, "编码名不区分大小写");

        let p = parse_accept_encoding("identity;q=0, *;q=0");
        assert!(!p.br && !p.gzip, "identity 不参与预压缩选择");

        let p = parse_accept_encoding("");
        assert!(!p.br && !p.gzip, "缺失/空头不选择压缩表示");

        let p = parse_accept_encoding("br;q=bogus");
        assert!(!p.br, "非法 q 值按不接受处理");

        let p = parse_accept_encoding("x-gzip");
        assert!(!p.br && p.gzip, "x-gzip 视为 gzip 的历史别名");
    }

    #[test]
    fn static_negotiation_prefers_br_then_gzip() {
        let dir = temp_public_dir("negotiate");
        let public = dir.join("public");
        std::fs::write(public.join("a.txt"), b"plain").unwrap();
        std::fs::write(public.join("a.txt.br"), b"br-bytes").unwrap();
        std::fs::write(public.join("a.txt.gz"), b"gz-bytes").unwrap();
        std::fs::write(public.join("only.txt"), b"plain-only").unwrap();
        std::fs::write(public.join("orphan.txt.br"), b"orphan-br").unwrap();
        let base = public.to_string_lossy().to_string();

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", Some("gzip, br")).unwrap();
        assert_eq!(encoding, Some(StaticEncoding::Br), "同时接受时优先 br");
        assert_eq!(asset.data, b"br-bytes".to_vec());
        assert_eq!(asset.mime, "text/plain; charset=utf-8");

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", Some("gzip")).unwrap();
        assert_eq!(encoding, Some(StaticEncoding::Gzip));
        assert_eq!(asset.data, b"gz-bytes".to_vec());
        assert_eq!(asset.mime, "text/plain; charset=utf-8");

        let (asset, encoding) =
            serve_static_negotiated(&base, "a.txt", Some("br;q=0, gzip;q=0")).unwrap();
        assert_eq!(encoding, None, "q=0 时回退 identity");
        assert_eq!(asset.data, b"plain".to_vec());

        let (asset, encoding) = serve_static_negotiated(&base, "a.txt", None).unwrap();
        assert_eq!(encoding, None, "没有 Accept-Encoding 时不选预压缩表示");
        assert_eq!(asset.data, b"plain".to_vec());

        let (asset, encoding) =
            serve_static_negotiated(&base, "only.txt", Some("gzip, br")).unwrap();
        assert_eq!(encoding, None, "没有预压缩文件时回退 identity");
        assert_eq!(asset.data, b"plain-only".to_vec());

        assert!(
            serve_static_negotiated(&base, "orphan.txt", Some("br")).is_none(),
            "只有侧车文件、原文件缺失时仍应 404"
        );
        assert!(serve_static_negotiated(&base, "missing.txt", Some("br")).is_none());
        assert!(serve_static_negotiated(&base, "../outside.txt", Some("br")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
