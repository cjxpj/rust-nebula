//! 图表测试共用的图片断言。
//!
//! 词库函数的可观测输出是文本，图片只能通过 `±img=<base64>±` 这个传输封装带出来；
//! 这里只把封装当作“取数据的信封”，真正断言的是解码后的 PNG 字节与尺寸。

use base64::Engine;

/// 解析 `±img=<base64>±`，返回 `(PNG 字节, 宽, 高)`；并校验 PNG 签名与尺寸。
pub fn png_of(out: &str) -> (Vec<u8>, u32, u32) {
    let rest = out
        .strip_prefix("±img=")
        .unwrap_or_else(|| panic!("缺少图片封装：{out:.120}"));
    let b64 = rest
        .strip_suffix('±')
        .unwrap_or_else(|| panic!("图片封装未闭合：{out:.120}"));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .expect("图片 base64 解码失败");
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "解码结果不是 PNG（前 8 字节：{:02x?}）",
        &bytes[..bytes.len().min(8)]
    );
    assert!(bytes.len() > 64, "PNG 数据过短：{} 字节", bytes.len());
    assert!(bytes.len() >= 24, "PNG 缺少 IHDR");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert!(w > 0 && h > 0, "PNG 尺寸无效：{w}x{h}");
    (bytes, w, h)
}

/// 断言输出是一张指定尺寸的 PNG。
pub fn assert_png(out: &str, width: u32, height: u32) -> Vec<u8> {
    let (bytes, w, h) = png_of(out);
    assert_eq!((w, h), (width, height), "PNG 尺寸不符");
    bytes
}
