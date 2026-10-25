//! 词库输出分段：把文本 / 图片标记 / 图片字节拆成前端可直接渲染的片段。

use base64::Engine as _;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::json;

/// 匹配输出中的图片标记。
static OUTPUT_IMG_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"±img=([^±]+)±|<img[^>]*\bsrc=["']([^"']+)["'][^>]*>|!\[[^\]]*\]\(([^)\s]+)\)"#)
        .unwrap()
});

/// 把词库输出解析为分段（文本 / 图片）。
pub fn parse(output: &str) -> Vec<serde_json::Value> {
    let mut segments: Vec<serde_json::Value> = Vec::new();
    let mut last = 0usize;
    for cap in OUTPUT_IMG_RE.captures_iter(output) {
        let m0 = cap.get(0).unwrap();
        if m0.start() > last {
            push_text(&output[last..m0.start()], &mut segments);
        }
        let src = cap
            .get(1)
            .or_else(|| cap.get(2))
            .or_else(|| cap.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        segments.push(json!({ "type": "img", "src": resolve_img_src(src) }));
        last = m0.end();
    }
    if last < output.len() {
        push_text(&output[last..], &mut segments);
    }
    if segments.is_empty() {
        push_text(output, &mut segments);
    }
    segments
}

/// 追加文本段：整段本身就是图片二进制、或文本中嵌入图片字节时按魔数拆分为图片分段。
fn push_text(text: &str, segments: &mut Vec<serde_json::Value>) {
    if text.is_empty() {
        return;
    }
    let mut data = text.as_bytes();
    if is_image_data(data) {
        let mime = image_mime(data).unwrap_or("application/octet-stream");
        segments.push(json!({ "type": "img", "src": to_data_uri(data, mime) }));
        return;
    }
    loop {
        let img_start = find_image_start(data);
        if img_start < 0 {
            if !data.is_empty() {
                segments.push(json!({ "type": "text", "text": String::from_utf8_lossy(data) }));
            }
            return;
        }
        let start = img_start as usize;
        if start > 0 {
            segments
                .push(json!({ "type": "text", "text": String::from_utf8_lossy(&data[..start]) }));
        }
        let end = find_image_end(data, start);
        let img = &data[start..end];
        let mime = image_mime(img).unwrap_or("application/octet-stream");
        segments.push(json!({ "type": "img", "src": to_data_uri(img, mime) }));
        if end >= data.len() {
            return;
        }
        data = &data[end..];
    }
}

/// 判断字节数据是否为常见图片格式（按文件头魔数识别）。
fn is_image_data(data: &[u8]) -> bool {
    data.len() >= 8 && image_mime(data).is_some()
}

/// 在字节流中查找第一个图片数据的起始位置，找不到返回 -1。
fn find_image_start(data: &[u8]) -> i64 {
    const MAGICS: [&[u8]; 6] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"\x00\x00\x01\x00",
        b"BM",
    ];
    for i in 0..data.len() {
        if i + 12 <= data.len() && &data[i..i + 4] == b"RIFF" && &data[i + 8..i + 12] == b"WEBP" {
            return i as i64;
        }
        for magic in MAGICS {
            if i + magic.len() <= data.len() && &data[i..i + magic.len()] == magic {
                // 短魔数（如 BMP 仅 2 字节）用内容嗅探二次确认，避免文本误报。
                if magic.len() >= 4 || is_image_data(&data[i..]) {
                    return i as i64;
                }
            }
        }
    }
    -1
}

/// 返回从 `start` 开始图片数据的结束位置（不含）；无法确定时返回 `data.len()`。
fn find_image_end(data: &[u8], start: usize) -> usize {
    let rest = &data[start..];
    if rest.starts_with(b"\x89PNG\r\n\x1a\n") {
        // PNG 以 IEND chunk 结束
        if let Some(idx) = find_subslice(rest, b"\x00\x00\x00\x00IEND\xaeB`\x82") {
            return start + idx + 12;
        }
    } else if rest.starts_with(b"\xff\xd8\xff") {
        // JPEG 以 FFD9 结束
        if let Some(idx) = find_subslice(rest, b"\xff\xd9") {
            return start + idx + 2;
        }
    } else if rest.starts_with(b"GIF87a") || rest.starts_with(b"GIF89a") {
        // GIF 以 0x3B 结束
        if let Some(idx) = rest.iter().position(|&b| b == 0x3B) {
            return start + idx + 1;
        }
    } else if rest.starts_with(b"RIFF") && rest.len() >= 12 && &rest[8..12] == b"WEBP" {
        // WebP：RIFF 头部 4~7 字节为整个文件长度（含 8 字节头）
        let size = rest[4] as usize
            | (rest[5] as usize) << 8
            | (rest[6] as usize) << 16
            | (rest[7] as usize) << 24;
        if size >= 8 && rest.len() >= 8 + size {
            return start + 8 + size;
        }
    }
    data.len()
}

/// 在字节流中查找子串（首个匹配的下标）。
fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 解析图片地址为浏览器可直接显示的地址。
fn resolve_img_src(src: &str) -> String {
    let src = src.trim();
    if src.is_empty() {
        return src.to_string();
    }
    if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:") {
        return src.to_string();
    }
    // 作为本地文件（相对应用目录）。
    if let Ok(data) = std::fs::read(crate::layout::app_dir_path().join(src)) {
        return to_data_uri(&data, crate::util::mime_type(src));
    }
    // 作为 base64 图片数据。
    if let Ok(dec) = base64::engine::general_purpose::STANDARD.decode(src) {
        if let Some(mime) = image_mime(&dec) {
            return to_data_uri(&dec, mime);
        }
    }
    src.to_string()
}

fn to_data_uri(data: &[u8], mime: &str) -> String {
    format!(
        "data:{};base64,{}",
        mime,
        base64::engine::general_purpose::STANDARD.encode(data)
    )
}

/// 依据魔数识别图片类型，返回 MIME。
fn image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if data.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if data.starts_with(b"\x00\x00\x01\x00") {
        return Some("image/x-icon");
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}
