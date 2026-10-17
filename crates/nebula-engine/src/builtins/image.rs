//! 图片类内置函数。
//!
//! 说明：
//! - 画布对象用 `Canvas` 表示，以 `Arc<Mutex<..>>` 共享，
//!   通过 `Value::Class` 返回，方法挂在 `fn_map` 上（`$画布.方法 参数$` 调用）。
//!   由于 `Value` 无法承载任意 Rust 对象，画布 `Arc` 挂到类实例的 `local_value`（`Val`）
//!   的**原生载荷**上，生命周期随该 `Val` 回收，方法闭包亦直接捕获 `Arc<Mutex<Canvas>>`
//!   以保证多引用共享语义；无需任何进程级注册表。
//! - 文本渲染用 `ab_glyph`；字体由
//!   `$画布.字体 <文件>$` 载入（缺省回退 `private/ttf/font.ttf`）。QR 码用 `qrcode` crate。

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::imageops::FilterType;
use image::{
    AnimationDecoder, Delay, DynamicImage, Frame, ImageDecoder, ImageFormat, Rgba, RgbaImage,
};
use qrcode::{Color as QrColor, QrCode};
use rand::Rng;
use serde_json::Value as Json;

use super::{err, reg};
use crate::inputs::DicInputs;
use crate::model::{DicClass, NasFunc};
use crate::util::{base64_decode, base64_encode};
use crate::value::{Val, Value};

// =====================================================================================
// 通用工具
// =====================================================================================

/// 读取 int 参数（整数 / 浮点 / 可解析为整数的字符串都接受）。
fn v_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Int(n)) => Some(*n),
        Some(Value::Float(f)) => Some(*f as i64),
        // 词库里的字面量参数一律是字符串（`$函数 4$` 的 `4` 不会自动转数值），
        // 必须按整数解析，否则画布类方法的数值参数会全部退化成 0。
        Some(Value::Str(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// 读取 float 参数（浮点 / 整数 / 可解析为浮点的字符串都接受）。
fn v_float(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Float(f)) => Some(*f),
        Some(Value::Int(n)) => Some(*n as f64),
        Some(Value::Str(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn v_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::Str(s)) => s.clone(),
        _ => String::new(),
    }
}

fn i_at(d: &DicInputs, i: usize) -> i64 {
    v_int(d.inputs.get(i)).unwrap_or(0)
}
fn f_at(d: &DicInputs, i: usize) -> f64 {
    v_float(d.inputs.get(i)).unwrap_or(0.0)
}
fn s_at(d: &DicInputs, i: usize) -> String {
    v_str(d.inputs.get(i))
}

fn hex_to_rgba(s: &str) -> Option<Rgba<u8>> {
    let s = s.strip_prefix('#').unwrap_or(s);
    match s.len() {
        6 => {
            let v = u32::from_str_radix(s, 16).ok()?;
            Some(Rgba([(v >> 16) as u8, (v >> 8) as u8, v as u8, 255]))
        }
        8 => {
            let v = u32::from_str_radix(s, 16).ok()?;
            Some(Rgba([
                (v >> 24) as u8,
                (v >> 16) as u8,
                (v >> 8) as u8,
                v as u8,
            ]))
        }
        _ => None,
    }
}

fn rgba_to_hex(c: Rgba<u8>) -> String {
    if c[3] == 255 {
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    } else {
        format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3])
    }
}

/// 从值中解析颜色：`#RRGGBB[AA]` 字符串，或 `[r,g,b(,a)]` 数组。
fn parse_color(v: Option<&Value>) -> Option<Rgba<u8>> {
    match v? {
        Value::Str(s) if s.starts_with('#') => hex_to_rgba(s),
        Value::List(l) if l.len() >= 3 => {
            let comp = |i: usize, d: u8| -> u8 {
                match l.get(i) {
                    Some(Value::Int(n)) => *n as u8,
                    Some(Value::Float(f)) => *f as u8,
                    _ => d,
                }
            };
            let a = if l.len() >= 4 { comp(3, 255) } else { 255 };
            Some(Rgba([comp(0, 0), comp(1, 0), comp(2, 0), a]))
        }
        _ => None,
    }
}

// =====================================================================================
// 图片编解码
// =====================================================================================

fn decode_bytes(b: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory(b).ok().map(|d| d.to_rgba8())
}

fn decode_str(s: &str) -> Option<RgbaImage> {
    if let Some(img) = decode_bytes(s.as_bytes()) {
        return Some(img);
    }
    if let Some(raw) = base64_decode(s) {
        if let Some(img) = decode_bytes(&raw) {
            return Some(img);
        }
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_url(url: &str) -> Option<Vec<u8>> {
    let resp = ureq::get(url).call().ok()?;
    let mut buf = Vec::new();
    use std::io::Read;
    resp.into_reader().read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// wasm 目标无网络栈：网络图片下载恒失败（调用方按「下载失败」处理）。
#[cfg(target_arch = "wasm32")]
fn fetch_url(_url: &str) -> Option<Vec<u8>> {
    None
}

/// 把值解析为 RGBA 图像。支持：画布类、Bytes、字符串（HTTP/二进制/base64/文件路径）。
fn resolve_rgba(d: &DicInputs, v: &Value) -> crate::error::Result<RgbaImage> {
    match v {
        Value::Class(_) => {
            if let Some(c) = canvas_from_value(v) {
                let img = c.lock().unwrap().img.clone();
                return Ok(img);
            }
            Err(err("无法识别的画布对象"))
        }
        Value::Bytes(b) => decode_bytes(b)
            .or_else(|| base64_decode(&String::from_utf8_lossy(b)).and_then(|r| decode_bytes(&r)))
            .ok_or_else(|| err("解码图片失败")),
        Value::Str(s) => {
            if s.starts_with("http://") || s.starts_with("https://") {
                let bytes = fetch_url(s).ok_or_else(|| err("下载网络图片失败"))?;
                return decode_bytes(&bytes).ok_or_else(|| err("解码网络图片失败"));
            }
            if let Some(img) = decode_str(s) {
                return Ok(img);
            }
            // 退化为本地文件路径
            match std::fs::read(s) {
                Ok(bytes) => decode_bytes(&bytes).ok_or_else(|| err("解码本地图片失败")),
                Err(e) => {
                    let _ = d;
                    Err(err(format!("打开图片失败: {}", e)))
                }
            }
        }
        _ => Err(err("图片参数类型错误")),
    }
}

fn encode_bytes(img: &RgbaImage, fmt: ImageFormat) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let dynimg = DynamicImage::ImageRgba8(img.clone());
    let dynimg = match fmt {
        ImageFormat::Jpeg => DynamicImage::ImageRgb8(dynimg.to_rgb8()),
        _ => dynimg,
    };
    dynimg.write_to(&mut Cursor::new(&mut buf), fmt).ok()?;
    Some(buf)
}

// =====================================================================================
// 画布
// =====================================================================================

struct Canvas {
    img: RgbaImage,
    /// 画笔颜色；`None` 表示随机色。
    color: Option<Rgba<u8>>,
    /// 线条宽度 / 块大小。
    size: f64,
    /// 字体原始字节（Rust 侧不做渲染，仅保存）。
    font: Option<Vec<u8>>,
}

impl Canvas {
    fn new(img: RgbaImage) -> Canvas {
        Canvas {
            img,
            color: Some(Rgba([0, 0, 0, 255])),
            size: 1.0,
            font: None,
        }
    }

    /// 当前画笔颜色（随机色时每次调用随机）。
    fn brush(&self) -> Rgba<u8> {
        match self.color {
            Some(c) => c,
            None => {
                let mut rng = rand::thread_rng();
                Rgba([rng.gen(), rng.gen(), rng.gen(), 255])
            }
        }
    }
}

/// 从类实例取画布：画布 `Arc` 挂在类实例 `local_value` 的原生载荷上，随其回收。
fn canvas_from_value(v: &Value) -> Option<Arc<Mutex<Canvas>>> {
    if let Value::Class(c) = v {
        return c.local_value.native_arc()?.downcast::<Mutex<Canvas>>().ok();
    }
    None
}

// =====================================================================================
// 绘图基元
// =====================================================================================

fn in_bounds(img: &RgbaImage, x: i64, y: i64) -> bool {
    x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height()
}

fn set_px(img: &mut RgbaImage, x: i64, y: i64, c: Rgba<u8>) {
    if in_bounds(img, x, y) {
        img.put_pixel(x as u32, y as u32, c);
    }
}

fn draw_line_bresenham(img: &mut RgbaImage, x1: i64, y1: i64, x2: i64, y2: i64, c: Rgba<u8>) {
    let (mut x0, mut y0) = (x1, y1);
    let dx = (x2 - x1).abs();
    let dy = (y2 - y1).abs();
    let sx = if x1 < x2 { 1 } else { -1 };
    let sy = if y1 < y2 { 1 } else { -1 };
    let mut e = dx - dy;
    loop {
        set_px(img, x0, y0, c);
        if x0 == x2 && y0 == y2 {
            break;
        }
        let e2 = 2 * e;
        if e2 > -dy {
            e -= dy;
            x0 += sx;
        }
        if e2 < dx {
            e += dx;
            y0 += sy;
        }
    }
}

fn draw_thick_line(
    img: &mut RgbaImage,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    thickness: i64,
    c: Rgba<u8>,
) {
    if thickness <= 1 {
        draw_line_bresenham(img, x1, y1, x2, y2, c);
        return;
    }
    let dx = (x2 - x1) as f64;
    let dy = (y2 - y1) as f64;
    let len = (dx * dx + dy * dy).sqrt();
    if len == 0.0 {
        let half = thickness / 2;
        for tx in -half..=half {
            for ty in -half..=half {
                set_px(img, x1 + tx, y1 + ty, c);
            }
        }
        return;
    }
    let px = -dy / len;
    let py = dx / len;
    let half = thickness as f64 / 2.0;
    let mut t = -half;
    while t <= half {
        let ox = (px * t).round() as i64;
        let oy = (py * t).round() as i64;
        draw_line_bresenham(img, x1 + ox, y1 + oy, x2 + ox, y2 + oy, c);
        t += 0.5;
    }
}

fn draw_filled_circle(img: &mut RgbaImage, cx: i64, cy: i64, r: i64, c: Rgba<u8>) {
    if r < 0 {
        return;
    }
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                set_px(img, cx + dx, cy + dy, c);
            }
        }
    }
}

fn colors_equal(a: Rgba<u8>, b: Rgba<u8>) -> bool {
    a == b
}

fn flood_fill(img: &mut RgbaImage, x: i64, y: i64, fill: Rgba<u8>) -> crate::error::Result<()> {
    if !in_bounds(img, x, y) {
        return Err(err("起始点不在图像范围内"));
    }
    let start = *img.get_pixel(x as u32, y as u32);
    if colors_equal(start, fill) {
        return Ok(());
    }
    let (w, h) = (img.width() as i64, img.height() as i64);
    let mut visited = vec![false; (w * h) as usize];
    let mut queue: Vec<(i64, i64)> = vec![(x, y)];
    while let Some((px, py)) = queue.pop() {
        if px < 0 || py < 0 || px >= w || py >= h {
            continue;
        }
        let vi = (py * w + px) as usize;
        if visited[vi] {
            continue;
        }
        if *img.get_pixel(px as u32, py as u32) != start {
            continue;
        }
        img.put_pixel(px as u32, py as u32, fill);
        visited[vi] = true;
        queue.push((px + 1, py));
        queue.push((px - 1, py));
        queue.push((px, py + 1));
        queue.push((px, py - 1));
    }
    Ok(())
}

fn grayscale(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let g = (0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64) as u8;
        p[0] = g;
        p[1] = g;
        p[2] = g;
    }
}

/// 任意角度旋转（逆映射 + 双线性采样），输出尺寸扩展以容纳整幅图。
fn rotate_rgba(src: &RgbaImage, deg: f64, bg: Rgba<u8>) -> RgbaImage {
    if deg == 0.0 {
        return src.clone();
    }
    let (w, h) = (src.width() as f64, src.height() as f64);
    let rad = deg.to_radians();
    let (s, c) = rad.sin_cos();
    let nw = (w * c.abs() + h * s.abs()).ceil().max(1.0) as u32;
    let nh = (w * s.abs() + h * c.abs()).ceil().max(1.0) as u32;
    let mut out = RgbaImage::from_pixel(nw, nh, bg);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (ncx, ncy) = (nw as f64 / 2.0, nh as f64 / 2.0);
    for y in 0..nh {
        for x in 0..nw {
            let dx = x as f64 - ncx;
            let dy = y as f64 - ncy;
            let sx = c * dx + s * dy + cx;
            let sy = -s * dx + c * dy + cy;
            out.put_pixel(x, y, sample_bilinear(src, sx, sy, bg));
        }
    }
    out
}

fn sample_bilinear(src: &RgbaImage, x: f64, y: f64, bg: Rgba<u8>) -> Rgba<u8> {
    let (w, h) = (src.width() as i64, src.height() as i64);
    if x < 0.0 || y < 0.0 || x > (w - 1) as f64 || y > (h - 1) as f64 {
        return bg;
    }
    let x0 = x.floor() as i64;
    let y0 = y.floor() as i64;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f64;
    let fy = y - y0 as f64;
    let p00 = src.get_pixel(x0.max(0) as u32, y0.max(0) as u32);
    let p10 = src.get_pixel(x1.max(0) as u32, y0.max(0) as u32);
    let p01 = src.get_pixel(x0.max(0) as u32, y1.max(0) as u32);
    let p11 = src.get_pixel(x1.max(0) as u32, y1.max(0) as u32);
    let mut out = [0u8; 4];
    for k in 0..4 {
        let top = p00[k] as f64 * (1.0 - fx) + p10[k] as f64 * fx;
        let bot = p01[k] as f64 * (1.0 - fx) + p11[k] as f64 * fx;
        out[k] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
    }
    Rgba(out)
}

/// 源覆盖合成（含不透明度）。
fn overlay_rgba(base: &mut RgbaImage, top: &RgbaImage, ox: i64, oy: i64, alpha: f64) {
    let (bw, bh) = (base.width() as i64, base.height() as i64);
    for y in 0..top.height() {
        for x in 0..top.width() {
            let dx = ox + x as i64;
            let dy = oy + y as i64;
            if dx < 0 || dy < 0 || dx >= bw || dy >= bh {
                continue;
            }
            let p = *top.get_pixel(x, y);
            let a = (p[3] as f64 / 255.0) * alpha;
            if a <= 0.0 {
                continue;
            }
            let b = *base.get_pixel(dx as u32, dy as u32);
            let mix = |bc: u8, pc: u8| -> u8 {
                (bc as f64 * (1.0 - a) + pc as f64 * a)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            base.put_pixel(
                dx as u32,
                dy as u32,
                Rgba([mix(b[0], p[0]), mix(b[1], p[1]), mix(b[2], p[2]), b[3]]),
            );
        }
    }
}

fn resize_rgba(src: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    image::imageops::resize(src, w.max(1), h.max(1), FilterType::Lanczos3)
}

fn in_rounded_rect(x: i64, y: i64, w: i64, h: i64, r: i64) -> bool {
    let dist = |x1: f64, y1: f64, x2: f64, y2: f64| -> f64 {
        ((x1 - x2) * (x1 - x2) + (y1 - y2) * (y1 - y2)).sqrt()
    };
    let (xf, yf, rf) = (x as f64, y as f64, r as f64);
    if x < r && y < r {
        dist(xf, yf, rf, rf) <= rf
    } else if x >= w - r && y < r {
        dist(xf, yf, (w - r - 1) as f64, rf) <= rf
    } else if x < r && y >= h - r {
        dist(xf, yf, rf, (h - r - 1) as f64) <= rf
    } else if x >= w - r && y >= h - r {
        dist(xf, yf, (w - r - 1) as f64, (h - r - 1) as f64) <= rf
    } else {
        true
    }
}

/// 整体圆角裁剪，返回新图。
fn apply_round_corners(src: &RgbaImage, radius: i64, bg: Rgba<u8>) -> RgbaImage {
    let (w, h) = (src.width() as i64, src.height() as i64);
    if radius <= 0 {
        return src.clone();
    }
    let mut dst = RgbaImage::from_pixel(src.width(), src.height(), bg);
    for y in 0..h {
        for x in 0..w {
            if in_rounded_rect(x, y, w, h, radius) {
                dst.put_pixel(x as u32, y as u32, *src.get_pixel(x as u32, y as u32));
            }
        }
    }
    dst
}

fn mosaic_region(img: &mut RgbaImage, x: i64, y: i64, w: i64, h: i64, block: i64) {
    let (iw, ih) = (img.width() as i64, img.height() as i64);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(iw);
    let y1 = (y + h).min(ih);
    let block = block.max(1);
    let mut yy = y0;
    while yy < y1 {
        let mut xx = x0;
        while xx < x1 {
            let xe = (xx + block).min(x1);
            let ye = (yy + block).min(y1);
            let (mut rs, mut gs, mut bs, mut as_, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for py in yy..ye {
                for px in xx..xe {
                    let p = img.get_pixel(px as u32, py as u32);
                    rs += p[0] as u64;
                    gs += p[1] as u64;
                    bs += p[2] as u64;
                    as_ += p[3] as u64;
                    n += 1;
                }
            }
            if n == 0 {
                xx += block;
                continue;
            }
            let avg = Rgba([
                (rs / n) as u8,
                (gs / n) as u8,
                (bs / n) as u8,
                (as_ / n) as u8,
            ]);
            for py in yy..ye {
                for px in xx..xe {
                    img.put_pixel(px as u32, py as u32, avg);
                }
            }
            xx += block;
        }
        yy += block;
    }
}

// =====================================================================================
// 文本渲染（ab_glyph）
// =====================================================================================

/// 缺省字体：优先 `private/ttf/font.ttf`，其次 `system/ttf/font.ttf`。
fn load_default_font() -> Option<Vec<u8>> {
    std::fs::read(PathBuf::from("private/ttf").join("font.ttf"))
        .or_else(|_| std::fs::read(PathBuf::from("system/ttf").join("font.ttf")))
        .ok()
}

/// 指定字体名（仅相对文件名）：与 `$画布.字体$` 相同的目录与越界规则。
fn load_font_by_name(name: &str) -> crate::error::Result<Vec<u8>> {
    if name.contains("..") || PathBuf::from(name).is_absolute() {
        return Err(err("字体名不合法"));
    }
    std::fs::read(PathBuf::from("private/ttf").join(name))
        .or_else(|_| std::fs::read(PathBuf::from("system/ttf").join(name)))
        .map_err(|_| err("请检查字体是否正常"))
}

/// 把单个字形的覆盖率混合到目标图（源覆盖的 alpha 混合）。
fn blend_glyph_px(img: &mut RgbaImage, x: i64, y: i64, color: Rgba<u8>, coverage: f32) {
    if x < 0 || y < 0 {
        return;
    }
    let (ux, uy) = (x as u32, y as u32);
    if ux >= img.width() || uy >= img.height() {
        return;
    }
    let sa = coverage * (color[3] as f32 / 255.0);
    if sa <= 0.0 {
        return;
    }
    let bg = *img.get_pixel(ux, uy);
    let ba = bg[3] as f32 / 255.0;
    let oa = sa + ba * (1.0 - sa);
    if oa <= 0.0 {
        img.put_pixel(ux, uy, Rgba([0, 0, 0, 0]));
        return;
    }
    let mix = |s: u8, b: u8| {
        ((s as f32 * sa + b as f32 * ba * (1.0 - sa)) / oa)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    img.put_pixel(
        ux,
        uy,
        Rgba([
            mix(color[0], bg[0]),
            mix(color[1], bg[1]),
            mix(color[2], bg[2]),
            (oa * 255.0).round() as u8,
        ]),
    );
}

/// 把文本绘制到图上：`x`/`y` 为**基线**起点，
/// 逐字形按 advance 推进，`\n` 换行、`\r` 忽略。
fn draw_text_into(
    img: &mut RgbaImage,
    font_bytes: &[u8],
    size: f32,
    text: &str,
    x: f64,
    y: f64,
    color: Rgba<u8>,
) -> crate::error::Result<()> {
    let font = FontRef::try_from_slice(font_bytes).map_err(|_| err("解析字体失败"))?;
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let start_x = x as f32;
    let mut cx = start_x;
    let mut cy = y as f32;
    let line_height = scaled.height();
    for ch in text.chars() {
        if ch == '\n' {
            cx = start_x;
            cy += line_height;
            continue;
        }
        if ch == '\r' {
            continue;
        }
        let gid = scaled.glyph_id(ch);
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(cx, cy));
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                blend_glyph_px(
                    img,
                    bounds.min.x as i64 + gx as i64,
                    bounds.min.y as i64 + gy as i64,
                    color,
                    cov,
                );
            });
        }
        cx += scaled.h_advance(gid);
    }
    Ok(())
}

/// 测量文本尺寸（宽 x 高，像素）。
fn measure_text(font_bytes: &[u8], size: f32, text: &str) -> crate::error::Result<(f32, f32)> {
    let font = FontRef::try_from_slice(font_bytes).map_err(|_| err("解析字体失败"))?;
    let scaled = font.as_scaled(PxScale::from(size));
    let mut max_w = 0f32;
    let mut line_w = 0f32;
    let mut lines = 1f32;
    for ch in text.chars() {
        if ch == '\n' {
            max_w = max_w.max(line_w);
            line_w = 0.0;
            lines += 1.0;
            continue;
        }
        line_w += scaled.h_advance(scaled.glyph_id(ch));
    }
    max_w = max_w.max(line_w);
    Ok((max_w, scaled.height() * lines))
}

/// 字体的 ascent（像素）。
fn font_ascent(font_bytes: &[u8], size: f32) -> crate::error::Result<f32> {
    let font = FontRef::try_from_slice(font_bytes).map_err(|_| err("解析字体失败"))?;
    Ok(font.as_scaled(PxScale::from(size)).ascent())
}

/// `$绘图$` 的「画字」：逐字形绘制并在超出右边界时自动换行。
fn draw_json_text(
    img: &mut RgbaImage,
    font_bytes: &[u8],
    size: f32,
    text: &str,
    x: i64,
    y: i64,
    color: Rgba<u8>,
) -> crate::error::Result<()> {
    let font = FontRef::try_from_slice(font_bytes).map_err(|_| err("加载字体错误"))?;
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let max_width = img.width() as i64;
    let line_height = scaled.height().ceil() as i64;
    let mut cx = x;
    let mut cy = y;
    for ch in text.chars() {
        if ch == '\n' {
            cx = x;
            cy += line_height;
            continue;
        }
        let gid = scaled.glyph_id(ch);
        let advance = scaled.h_advance(gid).ceil() as i64;
        if cx + advance > max_width {
            cx = x;
            cy += line_height;
        }
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(cx as f32, cy as f32));
        if let Some(outlined) = scaled.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                blend_glyph_px(
                    img,
                    bounds.min.x as i64 + gx as i64,
                    bounds.min.y as i64 + gy as i64,
                    color,
                    cov,
                );
            });
        }
        cx += advance;
    }
    Ok(())
}

// =====================================================================================
// 画布类构建
// =====================================================================================

fn make_canvas_class(canvas: Arc<Mutex<Canvas>>) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    // 获取 [格式]
    {
        let cv = canvas.clone();
        m.insert(
            "获取".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let fmt = s_at(d, 1).to_lowercase();
                let g = cv.lock().unwrap();
                let format = match fmt.as_str() {
                    "jpg" | "jpeg" => ImageFormat::Jpeg,
                    _ => ImageFormat::Png,
                };
                let bytes = encode_bytes(&g.img, format).ok_or_else(|| err("不支持的图片格式"))?;
                Ok(Value::Bytes(Arc::new(bytes)))
            }) as NasFunc,
        );
    }

    // 旋转 <角度> [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "旋转".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let deg = f_at(d, 1);
                let mut g = cv.lock().unwrap();
                if deg == 0.0 {
                    return Ok(Value::Null);
                }
                let c = parse_color(d.inputs.get(2)).unwrap_or_else(|| g.brush());
                g.img = rotate_rgba(&g.img, deg, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 圆角 [半径] [背景色]
    {
        let cv = canvas.clone();
        m.insert(
            "圆角".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(2)).unwrap_or_else(|| g.brush());
                let radius = i_at(d, 1);
                if radius <= 0 {
                    return Ok(Value::Null);
                }
                g.img = apply_round_corners(&g.img, radius, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 灰度
    {
        let cv = canvas.clone();
        m.insert(
            "灰度".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                grayscale(&mut g.img);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 全图马赛克 [块大小]
    {
        let cv = canvas.clone();
        m.insert(
            "全图马赛克".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let mut block = g.size as i64;
                if let Some(bs) = v_int(d.inputs.get(1)) {
                    if bs > 0 {
                        block = bs;
                    }
                }
                if block <= 0 {
                    block = 8;
                }
                let (w, h) = (g.img.width() as i64, g.img.height() as i64);
                mosaic_region(&mut g.img, 0, 0, w, h, block);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 字体 <字体文件名>
    {
        let cv = canvas.clone();
        m.insert(
            "字体".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let name = s_at(d, 1);
                let bytes = load_font_by_name(&name)?;
                cv.lock().unwrap().font = Some(bytes);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 大小 <线条宽度>
    {
        let cv = canvas.clone();
        m.insert(
            "大小".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let size = f_at(d, 1);
                if size <= 0.0 {
                    return Err(err("线条宽度必须大于0"));
                }
                cv.lock().unwrap().size = size;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 设置颜色 [随机 | #RRGGBB[AA] | r g b [a]]
    {
        let cv = canvas.clone();
        m.insert(
            "设置颜色".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                if let Some(Value::Str(s)) = d.inputs.get(1) {
                    if s == "随机" {
                        g.color = None;
                        return Ok(Value::Null);
                    }
                }
                if let Some(c) = parse_color(d.inputs.get(1)) {
                    g.color = Some(c);
                    return Ok(Value::Null);
                }
                let a = v_int(d.inputs.get(4)).unwrap_or(255) as u8;
                g.color = Some(Rgba([
                    i_at(d, 1) as u8,
                    i_at(d, 2) as u8,
                    i_at(d, 3) as u8,
                    a,
                ]));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 文本 <x> <y> <文本> [旋转] [颜色] [描边色] [描边宽]
    {
        let cv = canvas.clone();
        m.insert(
            "文本".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let x = f_at(d, 1).trunc();
                let y = f_at(d, 2).trunc();
                let text = s_at(d, 3);
                let rotate = v_float(d.inputs.get(4)).unwrap_or(0.0);
                let mut g = cv.lock().unwrap();
                let color = parse_color(d.inputs.get(5)).unwrap_or_else(|| g.brush());
                let stroke = parse_color(d.inputs.get(6));
                let stroke_width = v_float(d.inputs.get(7)).unwrap_or(2.0);
                let font_bytes = match &g.font {
                    Some(b) => b.clone(),
                    None => load_default_font()
                        .ok_or_else(|| err("请先设置字体（$画布.字体 font.ttf$）"))?,
                };
                // 字号由 `$画布.大小$` 设定。
                let size = if g.size > 0.0 { g.size as f32 } else { 1.0 };
                if rotate == 0.0 {
                    if let Some(sc) = stroke {
                        // 描边：四周八方向偏移。
                        for dx in [-1i64, 0, 1] {
                            for dy in [-1i64, 0, 1] {
                                if dx == 0 && dy == 0 {
                                    continue;
                                }
                                draw_text_into(
                                    &mut g.img,
                                    &font_bytes,
                                    size,
                                    &text,
                                    x + dx as f64 * stroke_width,
                                    y + dy as f64 * stroke_width,
                                    sc,
                                )?;
                            }
                        }
                    }
                    draw_text_into(&mut g.img, &font_bytes, size, &text, x, y, color)?;
                } else {
                    // 旋转：先绘制到透明临时层，旋转后以 Over 贴回。
                    let (tw, th) = measure_text(&font_bytes, size, &text)?;
                    let ascent = font_ascent(&font_bytes, size)?;
                    let pad = stroke_width.ceil().max(0.0);
                    let lw = ((tw as f64).ceil() + pad * 2.0).max(1.0) as u32;
                    let lh = ((th as f64).ceil() + pad * 2.0).max(1.0) as u32;
                    let mut layer = RgbaImage::from_pixel(lw, lh, Rgba([0, 0, 0, 0]));
                    if let Some(sc) = stroke {
                        for dx in [-1i64, 0, 1] {
                            for dy in [-1i64, 0, 1] {
                                if dx == 0 && dy == 0 {
                                    continue;
                                }
                                draw_text_into(
                                    &mut layer,
                                    &font_bytes,
                                    size,
                                    &text,
                                    pad + dx as f64 * stroke_width,
                                    pad + ascent as f64 + dy as f64 * stroke_width,
                                    sc,
                                )?;
                            }
                        }
                    }
                    draw_text_into(
                        &mut layer,
                        &font_bytes,
                        size,
                        &text,
                        pad as f64,
                        pad as f64 + ascent as f64,
                        color,
                    )?;
                    let rotated = rotate_rgba(&layer, rotate, Rgba([0, 0, 0, 0]));
                    overlay_rgba(&mut g.img, &rotated, x as i64, y as i64, 1.0);
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 点 <x> <y> [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "点".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let x = f_at(d, 1) as i64;
                let y = f_at(d, 2) as i64;
                let c = parse_color(d.inputs.get(3)).unwrap_or_else(|| g.brush());
                set_px(&mut g.img, x, y, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 线 <x1> <y1> <x2> <y2> [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "线".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(5)).unwrap_or_else(|| g.brush());
                let w = g.size as i64;
                draw_thick_line(
                    &mut g.img,
                    f_at(d, 1) as i64,
                    f_at(d, 2) as i64,
                    f_at(d, 3) as i64,
                    f_at(d, 4) as i64,
                    w,
                    c,
                );
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 喷漆 <x1> <y1> <x2> <y2> [范围] [密度] [颜色] [点大小]
    {
        let cv = canvas.clone();
        m.insert(
            "喷漆".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let mut range = g.size as i64;
                if let Some(v) = v_int(d.inputs.get(5)) {
                    if v > 0 {
                        range = v;
                    }
                }
                if range <= 0 {
                    range = 3;
                }
                let density = match v_int(d.inputs.get(6)) {
                    Some(v) => v.clamp(1, 100),
                    None => 50,
                };
                let point_radius = v_int(d.inputs.get(8)).filter(|v| *v > 0).unwrap_or(1);
                let c = parse_color(d.inputs.get(7)).unwrap_or_else(|| g.brush());
                let (x1, y1) = (f_at(d, 1), f_at(d, 2));
                let (x2, y2) = (f_at(d, 3), f_at(d, 4));
                let (dx, dy) = (x2 - x1, y2 - y1);
                let length = (dx * dx + dy * dy).sqrt();
                let steps = (length as i64).max(1);
                let prob = density as f64 / 100.0;
                let mut rng = rand::thread_rng();
                for i in 0..=steps {
                    let t = i as f64 / steps as f64;
                    let cx = (x1 + t * dx) as i64;
                    let cy = (y1 + t * dy) as i64;
                    if density == 100 {
                        for ox in -range..=range {
                            for oy in -range..=range {
                                if ox * ox + oy * oy <= range * range {
                                    draw_filled_circle(
                                        &mut g.img,
                                        cx + ox,
                                        cy + oy,
                                        point_radius,
                                        c,
                                    );
                                }
                            }
                        }
                    } else if rng.gen::<f64>() < prob {
                        let count = (density * 20 / 100).max(1);
                        for _ in 0..count {
                            let ox = rng.gen_range(-range..=range);
                            let oy = rng.gen_range(-range..=range);
                            draw_filled_circle(&mut g.img, cx + ox, cy + oy, point_radius, c);
                        }
                    }
                }
                let _ = &mut rng;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 波浪 <x1> <y1> <x2> <y2> [振幅] [波长] [步长]
    {
        let cv = canvas.clone();
        m.insert(
            "波浪".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = g.brush();
                let w = g.size as i64;
                let (x1, y1) = (f_at(d, 1), f_at(d, 2));
                let (x2, y2) = (f_at(d, 3), f_at(d, 4));
                let amp = v_float(d.inputs.get(5)).unwrap_or(5.0);
                let wl = v_float(d.inputs.get(6)).unwrap_or(20.0);
                let step = v_float(d.inputs.get(7)).filter(|v| *v > 0.0).unwrap_or(2.0);
                let (dx, dy) = (x2 - x1, y2 - y1);
                let length = (dx * dx + dy * dy).sqrt();
                let angle = dy.atan2(dx);
                let mut prev: Option<(f64, f64)> = None;
                let mut t = 0.0;
                while t <= length {
                    let bx = x1 + angle.cos() * t;
                    let by = y1 + angle.sin() * t;
                    let off = amp * (2.0 * std::f64::consts::PI * t / wl).sin();
                    let na = angle + std::f64::consts::PI / 2.0;
                    let wx = bx + na.cos() * off;
                    let wy = by + na.sin() * off;
                    if let Some((px, py)) = prev {
                        draw_thick_line(
                            &mut g.img, px as i64, py as i64, wx as i64, wy as i64, w, c,
                        );
                    }
                    prev = Some((wx, wy));
                    t += step;
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 油漆桶 <x> <y> [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "油漆桶".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let c = parse_color(d.inputs.get(3));
                let (x, y) = (f_at(d, 1) as i64, f_at(d, 2) as i64);
                let mut g = cv.lock().unwrap();
                let fill = c.unwrap_or_else(|| g.brush());
                flood_fill(&mut g.img, x, y, fill)?;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 方形 / 方形描边 <x> <y> <w> <h> [圆角] [颜色]
    for (name, stroke) in [("方形", false), ("方形描边", true)] {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (f_at(d, 1), f_at(d, 2));
                let (w, h) = (f_at(d, 3), f_at(d, 4));
                let radii = parse_radii(d.inputs.get(5), w, h);
                let c = parse_color(d.inputs.get(6)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                draw_rounded_rect(&mut g.img, x, y, w, h, radii, c, stroke, lw);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 椭圆 / 椭圆描边 <x1> <y1> <x2> <y2> [颜色]
    for (name, stroke) in [("椭圆", false), ("椭圆描边", true)] {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x1, y1) = (f_at(d, 1), f_at(d, 2));
                let (x2, y2) = (f_at(d, 3), f_at(d, 4));
                let c = parse_color(d.inputs.get(5)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                draw_ellipse(&mut g.img, x1, y1, x2, y2, c, stroke, lw);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 圆形（填充扇形）<cx> <cy> [半径] [起始角度] [结束角度] [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "圆形".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (cx, cy) = (f_at(d, 1), f_at(d, 2));
                let radius = v_float(d.inputs.get(3))
                    .filter(|v| *v > 0.0)
                    .unwrap_or(50.0);
                let start = v_float(d.inputs.get(4)).unwrap_or(0.0);
                let end = v_float(d.inputs.get(5)).unwrap_or(360.0);
                let c = parse_color(d.inputs.get(6)).unwrap_or_else(|| g.brush());
                draw_pie(&mut g.img, cx, cy, radius, start, end, c, false, 1);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 圆形描边 <cx> <cy> [半径] [起始角度] [结束角度] [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "圆形描边".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (cx, cy) = (f_at(d, 1), f_at(d, 2));
                let radius = v_float(d.inputs.get(3)).unwrap_or(50.0);
                let (start, end) = if d.len() >= 5 {
                    (f_at(d, 4), f_at(d, 5))
                } else {
                    (0.0, 360.0)
                };
                let c = parse_color(d.inputs.get(6)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                draw_pie(&mut g.img, cx, cy, radius, start, end, c, true, lw);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 多边形 / 多边形描边 <x,y> ... [颜色]
    for (name, stroke, min_pts) in [("多边形", false, 3usize), ("多边形描边", true, 2usize)]
    {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut num_args = d.len();
                let color = parse_color(d.inputs.get(num_args));
                let mut g = cv.lock().unwrap();
                let c = match color {
                    Some(c) => c,
                    None => g.brush(),
                };
                if color.is_some() {
                    num_args -= 1;
                }
                let mut points: Vec<(f64, f64)> = Vec::new();
                for i in 1..=num_args {
                    let s = s_at(d, i);
                    let parts: Vec<&str> = s.split(',').collect();
                    if parts.len() != 2 {
                        return Err(err(format!("参数{}格式错误，期望 x,y 格式", i)));
                    }
                    let x = parts[0]
                        .trim()
                        .parse::<f64>()
                        .map_err(|_| err(format!("参数{}坐标转换错误", i)))?;
                    let y = parts[1]
                        .trim()
                        .parse::<f64>()
                        .map_err(|_| err(format!("参数{}坐标转换错误", i)))?;
                    points.push((x, y));
                }
                if points.len() < min_pts {
                    return Err(err(format!("至少需要{}个点", min_pts)));
                }
                let lw = g.size as i64;
                draw_polygon(&mut g.img, &points, c, stroke, lw);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 图片 <源> [高] [宽] [旋转] [x] [y] [透明度] [圆角半径]
    {
        let cv = canvas.clone();
        m.insert(
            "图片".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let src_v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
                // 先解析源图（可能短暂锁定另一个画布），再锁定目标，避免自锁。
                let mut src = resolve_rgba(d, &src_v)?;
                let (ow, oh) = (src.width() as i64, src.height() as i64);
                let h = v_int(d.inputs.get(2)).filter(|v| *v > 0).unwrap_or(oh);
                let w = v_int(d.inputs.get(3)).filter(|v| *v > 0).unwrap_or(ow);
                src = resize_rgba(&src, w as u32, h as u32);
                let rot = v_float(d.inputs.get(4)).unwrap_or(0.0);
                if rot != 0.0 {
                    src = rotate_rgba(&src, rot, Rgba([0, 0, 0, 0]));
                }
                if let Some(radius) = v_int(d.inputs.get(8)) {
                    if radius > 0 {
                        src = apply_round_corners(&src, radius, Rgba([0, 0, 0, 0]));
                    }
                }
                let (x, y) = (f_at(d, 5) as i64, f_at(d, 6) as i64);
                let alpha = v_float(d.inputs.get(7)).unwrap_or(1.0);
                let mut g = cv.lock().unwrap();
                let mut base = g.img.clone();
                overlay_rgba(&mut base, &src, x, y, alpha);
                g.img = base;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 圆弧 <cx> <cy> <半径> <起始角度> <结束角度> [颜色]
    {
        let cv = canvas.clone();
        m.insert(
            "圆弧".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(6)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                let (cx, cy, r) = (f_at(d, 1), f_at(d, 2), f_at(d, 3));
                let (start, end) = (f_at(d, 4), f_at(d, 5));
                let steps = 240;
                let mut prev: Option<(f64, f64)> = None;
                for i in 0..=steps {
                    let tq = start + (end - start) * i as f64 / steps as f64;
                    let a = tq.to_radians();
                    let px = cx + r * a.cos();
                    let py = cy + r * a.sin();
                    if let Some((qx, qy)) = prev {
                        draw_thick_line(
                            &mut g.img, qx as i64, qy as i64, px as i64, py as i64, lw, c,
                        );
                    }
                    prev = Some((px, py));
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 随机点 [数量]
    {
        let cv = canvas.clone();
        m.insert(
            "随机点".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let count = v_int(d.inputs.get(1)).filter(|v| *v > 0).unwrap_or(20);
                let radius = g.size.max(1.0) as i64;
                let (w, h) = (g.img.width() as i64, g.img.height() as i64);
                if w <= 0 || h <= 0 {
                    return Ok(Value::Null);
                }
                let mut rng = rand::thread_rng();
                for _ in 0..count {
                    let c = g.brush();
                    let x = rng.gen_range(0..w);
                    let y = rng.gen_range(0..h);
                    draw_filled_circle(&mut g.img, x, y, radius, c);
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 随机线条 [数量]
    {
        let cv = canvas.clone();
        m.insert(
            "随机线条".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let count = v_int(d.inputs.get(1)).filter(|v| *v > 0).unwrap_or(20);
                let thickness = (g.size as i64).max(1);
                let (w, h) = (g.img.width() as i64, g.img.height() as i64);
                if w <= 0 || h <= 0 {
                    return Ok(Value::Null);
                }
                let mut rng = rand::thread_rng();
                for _ in 0..count {
                    let x1 = rng.gen_range(0..w);
                    let y1 = rng.gen_range(0..h);
                    let x2 = rng.gen_range(0..w);
                    let y2 = rng.gen_range(0..h);
                    let c = g.brush();
                    draw_thick_line(&mut g.img, x1, y1, x2, y2, thickness, c);
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 高斯模糊 <x> <y> <宽> <高>
    {
        let cv = canvas.clone();
        m.insert(
            "高斯模糊".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                let (w, h) = (i_at(d, 3), i_at(d, 4));
                if w <= 0 || h <= 0 {
                    return Err(err("宽度和高度必须大于0"));
                }
                let (iw, ih) = (g.img.width() as i64, g.img.height() as i64);
                let x0 = x.max(0);
                let y0 = y.max(0);
                let x1 = (x + w).min(iw);
                let y1 = (y + h).min(ih);
                if x1 <= x0 || y1 <= y0 {
                    return Ok(Value::Null);
                }
                let crop = image::imageops::crop_imm(
                    &g.img,
                    x0 as u32,
                    y0 as u32,
                    (x1 - x0) as u32,
                    (y1 - y0) as u32,
                )
                .to_image();
                let mut sigma = g.size as f32;
                if sigma <= 0.0 {
                    sigma = 3.0;
                }
                let blurred = image::imageops::blur(&crop, sigma);
                image::imageops::overlay(&mut g.img, &blurred, x0, y0);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 马赛克 <x> <y> <宽> <高>
    {
        let cv = canvas.clone();
        m.insert(
            "马赛克".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                let (w, h) = (i_at(d, 3), i_at(d, 4));
                if w <= 0 || h <= 0 {
                    return Err(err("宽度和高度必须大于0"));
                }
                let block = (g.size as i64).max(1);
                let block = if block <= 0 { 8 } else { block };
                mosaic_region(&mut g.img, x, y, w, h, block);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 取像素 <x> <y>：返回该坐标颜色 `#RRGGBB`（不透明）或 `#RRGGBBAA`；越界返回空串。
    {
        let cv = canvas.clone();
        m.insert(
            "取像素".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                if !in_bounds(&g.img, x, y) {
                    return Ok(Value::Str(String::new()));
                }
                Ok(Value::Str(rgba_to_hex(
                    *g.img.get_pixel(x as u32, y as u32),
                )))
            }) as NasFunc,
        );
    }

    // 设像素 <x> <y> [颜色]：写单个像素（缺省用当前画笔颜色）。
    {
        let cv = canvas.clone();
        m.insert(
            "设像素".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                let c = parse_color(d.inputs.get(3)).unwrap_or_else(|| g.brush());
                set_px(&mut g.img, x, y, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 裁剪 <x> <y> <宽> <高>：就地裁剪画布（越界自动收敛到画布内）。
    {
        let cv = canvas.clone();
        m.insert(
            "裁剪".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                let (w, h) = (i_at(d, 3), i_at(d, 4));
                if x < 0 || y < 0 || w <= 0 || h <= 0 {
                    return Err(err("裁剪参数不对"));
                }
                let (iw, ih) = (g.img.width() as i64, g.img.height() as i64);
                let cw = w.min(iw - x);
                let ch = h.min(ih - y);
                if cw <= 0 || ch <= 0 {
                    return Err(err("裁剪区域超出画布"));
                }
                g.img = image::imageops::crop_imm(&g.img, x as u32, y as u32, cw as u32, ch as u32)
                    .to_image();
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 尺寸：返回 `宽,高`。
    {
        let cv = canvas.clone();
        m.insert(
            "尺寸".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::error::Result<Value> {
                let g = cv.lock().unwrap();
                Ok(Value::Str(format!("{},{}", g.img.width(), g.img.height())))
            }) as NasFunc,
        );
    }

    // 绘制类方法统一加「绘制」前缀；旧名保留为别名。
    for name in [
        "文本",
        "点",
        "线",
        "喷漆",
        "波浪",
        "油漆桶",
        "方形",
        "方形描边",
        "椭圆",
        "椭圆描边",
        "圆形",
        "圆形描边",
        "多边形",
        "多边形描边",
        "图片",
        "圆弧",
        "随机点",
        "随机线条",
        "马赛克",
    ] {
        if let Some(f) = m.get(name).cloned() {
            m.insert(format!("绘制{}", name), f.clone());
        }
    }

    let local = Val::arc();
    // 画布挂到 local_value 的原生载荷：类实例（及其副本）一回收，画布即释放。
    local.set_native(canvas.clone());
    Value::Class(Arc::new(DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    }))
}

fn parse_radii(v: Option<&Value>, w: f64, h: f64) -> [f64; 4] {
    let mut radii = [0.0f64; 4];
    match v {
        Some(Value::Float(f)) => radii = [*f; 4],
        Some(Value::Int(n)) => radii = [*n as f64; 4],
        Some(Value::Str(s)) if !s.is_empty() => {
            for (i, part) in s.split(',').take(4).enumerate() {
                radii[i] = part.trim().parse::<f64>().unwrap_or(0.0);
            }
        }
        _ => {}
    }
    for r in &mut radii {
        if *r * 2.0 > w {
            *r = w / 2.0;
        }
        if *r * 2.0 > h {
            *r = h / 2.0;
        }
    }
    radii
}

fn draw_rounded_rect(
    img: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radii: [f64; 4],
    c: Rgba<u8>,
    stroke: bool,
    lw: i64,
) {
    // 用多边形近似圆角矩形（每角 12 段），再按填充/描边逐边处理。
    let (x0, y0, x1, y1) = (x, y, x + w, y + h);
    let r = radii;
    let mut pts: Vec<(f64, f64)> = Vec::new();
    let seg = 12;
    let mut arc = |cx: f64, cy: f64, radius: f64, start: f64, end: f64| {
        for i in 0..=seg {
            let a = start + (end - start) * i as f64 / seg as f64;
            pts.push((cx + radius * a.cos(), cy + radius * a.sin()));
        }
    };
    let pi = std::f64::consts::PI;
    arc(x0 + r[0], y0 + r[0], r[0], pi, pi * 1.5);
    arc(x1 - r[1], y0 + r[1], r[1], pi * 1.5, pi * 2.0);
    arc(x1 - r[2], y1 - r[2], r[2], 0.0, pi * 0.5);
    arc(x0 + r[3], y1 - r[3], r[3], pi * 0.5, pi);
    if stroke {
        draw_polygon(img, &pts, c, true, lw);
    } else {
        fill_polygon(img, &pts, c);
    }
}

fn draw_ellipse(
    img: &mut RgbaImage,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    c: Rgba<u8>,
    stroke: bool,
    lw: i64,
) {
    let cx = (x1 + x2) / 2.0;
    let cy = (y1 + y2) / 2.0;
    let rx = (x2 - x1).abs() / 2.0;
    let ry = (y2 - y1).abs() / 2.0;
    let seg = 120;
    let mut pts = Vec::with_capacity(seg + 1);
    for i in 0..=seg {
        let a = i as f64 * 2.0 * std::f64::consts::PI / seg as f64;
        pts.push((cx + rx * a.cos(), cy + ry * a.sin()));
    }
    if stroke {
        draw_polygon(img, &pts, c, true, lw);
    } else {
        fill_polygon(img, &pts, c);
    }
}

fn draw_pie(
    img: &mut RgbaImage,
    cx: f64,
    cy: f64,
    radius: f64,
    start_deg: f64,
    end_deg: f64,
    c: Rgba<u8>,
    stroke: bool,
    lw: i64,
) {
    let start = start_deg.to_radians();
    let end = end_deg.to_radians();
    let angle = end - start;
    if angle.abs() >= 2.0 * std::f64::consts::PI {
        let seg = 240;
        let mut pts = Vec::with_capacity(seg + 1);
        for i in 0..=seg {
            let a = i as f64 * 2.0 * std::f64::consts::PI / seg as f64;
            pts.push((cx + radius * a.cos(), cy + radius * a.sin()));
        }
        if stroke {
            draw_polygon(img, &pts, c, true, lw);
        } else {
            fill_polygon(img, &pts, c);
        }
        return;
    }
    let seg = 90;
    let mut pts = Vec::with_capacity(seg + 3);
    pts.push((cx, cy));
    for i in 0..=seg {
        let a = start + angle * i as f64 / seg as f64;
        pts.push((cx + radius * a.cos(), cy + radius * a.sin()));
    }
    if stroke {
        draw_polygon(img, &pts, c, true, lw);
    } else {
        fill_polygon(img, &pts, c);
    }
}

fn draw_polygon(img: &mut RgbaImage, pts: &[(f64, f64)], c: Rgba<u8>, _stroke: bool, lw: i64) {
    for i in 0..pts.len() {
        let (x1, y1) = pts[i];
        let (x2, y2) = pts[(i + 1) % pts.len()];
        draw_thick_line(
            img,
            x1 as i64,
            y1 as i64,
            x2 as i64,
            y2 as i64,
            lw.max(1),
            c,
        );
    }
}

/// 扫描线填充多边形。
fn fill_polygon(img: &mut RgbaImage, pts: &[(f64, f64)], c: Rgba<u8>) {
    if pts.len() < 3 {
        return;
    }
    let min_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f64::INFINITY, f64::min)
        .floor() as i64;
    let max_y = pts
        .iter()
        .map(|p| p.1)
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i64;
    let ih = img.height() as i64;
    for y in min_y.max(0)..=max_y.min(ih - 1) {
        let yc = y as f64 + 0.5;
        let mut xs: Vec<f64> = Vec::new();
        for i in 0..pts.len() {
            let (x1, y1) = pts[i];
            let (x2, y2) = pts[(i + 1) % pts.len()];
            let (dy, dx) = (y2 - y1, x2 - x1);
            if dy == 0.0 {
                continue;
            }
            let cond = if dy > 0.0 {
                yc >= y1 && yc < y2
            } else {
                yc >= y2 && yc < y1
            };
            if cond {
                xs.push(x1 + (yc - y1) / dy * dx);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut i = 0;
        while i + 1 < xs.len() {
            let sx = xs[i].round() as i64;
            let ex = xs[i + 1].round() as i64;
            for x in sx..=ex {
                set_px(img, x, y, c);
            }
            i += 2;
        }
    }
}

// =====================================================================================
// 注册
// =====================================================================================

pub fn register() {
    // 绘图 <JSON>
    reg("绘图", 1, false, |d| {
        let json = s_at(d, 1);
        draw_json(&json)
    });

    // 创建画布 <高> <宽> [背景色] | <画布|图片路径|图片数据> [高] [宽]
    reg("创建画布", 3, false, |d| {
        let p1 = v_int(d.inputs.get(1));
        let p2 = v_int(d.inputs.get(2));
        let img = if let (Some(a), Some(b)) = (p1, p2) {
            if a > 0 && b > 0 {
                let bg = parse_color(d.inputs.get(3)).unwrap_or(Rgba([0, 0, 0, 255]));
                // 参数为 <高> <宽>：宽=b，高=a
                RgbaImage::from_pixel(b as u32, a as u32, bg)
            } else {
                return Err(err("参数错误"));
            }
        } else {
            let src = match d.inputs.get(1) {
                Some(v) => resolve_rgba(d, v)?,
                None => return Err(err("参数错误")),
            };
            let h = v_int(d.inputs.get(2))
                .filter(|v| *v > 0)
                .unwrap_or(src.height() as i64);
            let w = v_int(d.inputs.get(3))
                .filter(|v| *v > 0)
                .unwrap_or(src.width() as i64);
            resize_rgba(&src, w as u32, h as u32)
        };
        Ok(make_canvas_class(Arc::new(Mutex::new(Canvas::new(img)))))
    });

    // 获取画笔颜色 <随机|#RRGGBB|r> [g] [b] [a]
    reg("获取画笔颜色", 4, false, |d| {
        if let Some(Value::Str(s)) = d.inputs.get(1) {
            if s == "随机" {
                let mut rng = rand::thread_rng();
                return Ok(Value::Str(rgba_to_hex(Rgba([
                    rng.gen(),
                    rng.gen(),
                    rng.gen(),
                    255,
                ]))));
            }
            if s.starts_with('#') {
                let c = hex_to_rgba(s).ok_or_else(|| err("十六进制颜色解析失败"))?;
                return Ok(Value::Str(rgba_to_hex(c)));
            }
        }
        let a = v_int(d.inputs.get(4)).unwrap_or(255) as u8;
        let c = Rgba([i_at(d, 1) as u8, i_at(d, 2) as u8, i_at(d, 3) as u8, a]);
        Ok(Value::Str(rgba_to_hex(c)))
    });

    // 写图片 <路径> <数据>：LSB 隐写写入，返回 PNG 字节
    reg("写图片", 2, false, |d| {
        let path = s_at(d, 1);
        let data = s_at(d, 2);
        let bytes = std::fs::read(&path).map_err(|e| err(format!("打开图片失败: {}", e)))?;
        let img = decode_bytes(&bytes).ok_or_else(|| err("无法打开或解码图片文件"))?;
        let stego =
            stego_embed(img, data.as_bytes()).ok_or_else(|| err("图片太小，写不下隐藏数据"))?;
        let png = encode_bytes(&stego, ImageFormat::Png).ok_or_else(|| err("PNG 编码失败"))?;
        Ok(Value::Bytes(Arc::new(png)))
    });

    // 读图片 <路径> [默认值]：读取 LSB 隐写数据
    reg("读图片", 2, false, |d| {
        let path = s_at(d, 1);
        let default = s_at(d, 2);
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(Value::Str(default));
        };
        let Some(img) = decode_bytes(&bytes) else {
            return Ok(Value::Str(default));
        };
        let data = stego_extract(&img);
        const HEADER: &[u8] = b"Nebula";
        if data.len() < HEADER.len() || &data[..HEADER.len()] != HEADER {
            return Ok(Value::Str(default));
        }
        let payload = &data[HEADER.len()..];
        Ok(Value::Str(String::from_utf8_lossy(payload).into_owned()))
    });

    // GIF拆帧 <GIF数据|路径>
    reg("GIF拆帧", 1, false, |d| {
        let v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
        let bytes = resolve_bytes(d, &v)?;
        let json = split_gif(&bytes)?;
        Ok(Value::Str(json))
    });

    // 图片相似度 <图1> <图2>
    reg("图片相似度", 2, false, |d| {
        if d.len() != 2 {
            return Err(err("参数数量错误，应为2个图片"));
        }
        let v1 = d.inputs.get(1).cloned().unwrap_or(Value::Null);
        let v2 = d.inputs.get(2).cloned().unwrap_or(Value::Null);
        let img1 = resolve_rgba(d, &v1)?;
        let img2 = resolve_rgba(d, &v2)?;
        let h1 = phash(&img1);
        let h2 = phash(&img2);
        let distance = (h1 ^ h2).count_ones();
        let similarity = 1.0 - distance as f64 / 64.0;
        Ok(Value::Str(format!("{:.4}", similarity)))
    });

    // 图片最多颜色 <图片>
    reg("图片最多颜色", 1, false, |d| {
        let v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
        let img = resolve_rgba(d, &v)?;
        let mut count: HashMap<[u8; 3], u64> = HashMap::new();
        for p in img.pixels() {
            *count.entry([p[0], p[1], p[2]]).or_insert(0) += 1;
        }
        let max = count
            .into_iter()
            .max_by_key(|(_, c)| *c)
            .ok_or_else(|| err("图片为空"))?;
        Ok(Value::Str(format!(
            "#{:02X}{:02X}{:02X}",
            max.0[0], max.0[1], max.0[2]
        )))
    });

    // 图片平均颜色 <图片>
    reg("图片平均颜色", 1, false, |d| {
        let v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
        let img = resolve_rgba(d, &v)?;
        let mut rs = 0u64;
        let mut gs = 0u64;
        let mut bs = 0u64;
        let mut n = 0u64;
        for p in img.pixels() {
            rs += p[0] as u64;
            gs += p[1] as u64;
            bs += p[2] as u64;
            n += 1;
        }
        if n == 0 {
            return Err(err("图片为空"));
        }
        Ok(Value::Str(format!(
            "#{:02X}{:02X}{:02X}",
            (rs / n) as u8,
            (gs / n) as u8,
            (bs / n) as u8
        )))
    });
}

// =====================================================================================
// LSB 隐写
// =====================================================================================

const NEBULA_HEADER: &[u8] = b"Nebula";

fn stego_embed(mut img: RgbaImage, data: &[u8]) -> Option<RgbaImage> {
    let (w, h) = img.dimensions();
    let capacity = (w as usize) * (h as usize);
    let mut payload = Vec::with_capacity(NEBULA_HEADER.len() + data.len());
    payload.extend_from_slice(NEBULA_HEADER);
    payload.extend_from_slice(data);
    let mut all = Vec::with_capacity(4 + payload.len());
    all.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    all.extend_from_slice(&payload);
    let total_bits = all.len() * 8;
    if capacity < total_bits {
        return None;
    }
    let mut idx = 0usize;
    'outer: for y in 0..h {
        for x in 0..w {
            if idx >= total_bits {
                break 'outer;
            }
            let bit = (all[idx / 8] >> (idx % 8)) & 1;
            let mut p = *img.get_pixel(x, y);
            p[0] = (p[0] & 0xFE) | bit;
            img.put_pixel(x, y, p);
            idx += 1;
        }
    }
    Some(img)
}

fn stego_extract(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let capacity = (w as usize) * (h as usize);
    if capacity < 32 {
        return Vec::new();
    }
    let bit_at = |n: usize| -> u8 {
        let x = n % w as usize;
        let y = n / w as usize;
        if y >= h as usize {
            0
        } else {
            img.get_pixel(x as u32, y as u32)[0] & 1
        }
    };
    let mut length = 0u32;
    for i in 0..32 {
        length |= (bit_at(i) as u32) << i;
    }
    let nbits = length as usize * 8;
    let mut data = vec![0u8; length as usize];
    for i in 0..nbits {
        if 32 + i >= capacity {
            break;
        }
        data[i / 8] |= bit_at(32 + i) << (i % 8);
    }
    data
}

// =====================================================================================
// GIF 拆帧
// =====================================================================================

fn resolve_bytes(d: &DicInputs, v: &Value) -> crate::error::Result<Vec<u8>> {
    match v {
        Value::Bytes(b) => Ok((**b).clone()),
        Value::Str(s) => {
            if s.starts_with("http://") || s.starts_with("https://") {
                return fetch_url(s).ok_or_else(|| err("下载失败"));
            }
            if let Ok(bytes) = std::fs::read(s) {
                return Ok(bytes);
            }
            if let Some(raw) = base64_decode(s) {
                return Ok(raw);
            }
            let _ = d;
            Ok(s.as_bytes().to_vec())
        }
        _ => Err(err("参数类型错误")),
    }
}

fn split_gif(bytes: &[u8]) -> crate::error::Result<String> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|_| err("解码图像失败"))?;
    let (w, h) = decoder.dimensions();
    let frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|_| err("解码图像失败"))?;
    if frames.is_empty() {
        return Ok("[]".to_string());
    }
    // 合成到逻辑画布（近似处理：忽略 disposal，按 source-over 叠加）。
    let mut canvas = RgbaImage::new(w, h);
    let mut arr: Vec<Json> = Vec::with_capacity(frames.len());
    for frame in &frames {
        let buf = frame.buffer();
        image::imageops::overlay(&mut canvas, buf, frame.left() as i64, frame.top() as i64);
        let png = encode_bytes(&canvas, ImageFormat::Png).ok_or_else(|| err("编码失败"))?;
        let (num, den) = frame.delay().numer_denom_ms();
        let centis = if den == 0 {
            0
        } else {
            ((num as f64 / den as f64) / 10.0).round() as i64
        };
        arr.push(serde_json::json!({
            "img": base64_encode(&png),
            "delay": centis,
        }));
    }
    Ok(serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string()))
}

// =====================================================================================
// 感知哈希（对应 goimagehash.PerceptionHash）
// =====================================================================================

fn phash(img: &RgbaImage) -> u64 {
    let n = 32usize;
    let small = image::imageops::resize(img, n as u32, n as u32, FilterType::Lanczos3);
    let mut gray = vec![0f64; n * n];
    for y in 0..n {
        for x in 0..n {
            let p = small.get_pixel(x as u32, y as u32);
            gray[y * n + x] = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
        }
    }
    // 预计算 cos 表
    let mut cos_t = vec![0f64; n * n];
    for k in 0..n {
        for i in 0..n {
            cos_t[k * n + i] =
                (std::f64::consts::PI * (i as f64 + 0.5) * k as f64 / n as f64).cos();
        }
    }
    // 2D DCT，仅取左上 8x8
    let mut vals = vec![0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0f64;
            for y in 0..n {
                let cy = cos_t[v * n + y];
                if cy == 0.0 {
                    continue;
                }
                for x in 0..n {
                    sum += gray[y * n + x] * cos_t[u * n + x] * cy;
                }
            }
            vals[v * 8 + u] = sum;
        }
    }
    let mut sorted = vals.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = (sorted[31] + sorted[32]) / 2.0;
    let mut hash = 0u64;
    for (i, v) in vals.iter().enumerate() {
        if *v > median {
            hash |= 1u64 << i;
        }
    }
    hash
}

// =====================================================================================
// JSON 绘图引擎
// =====================================================================================

fn draw_json(text: &str) -> crate::error::Result<Value> {
    let data: Vec<Json> = serde_json::from_str(text).map_err(|_| err("解析JSON失败"))?;
    let mut img: Option<RgbaImage> = None;
    let mut color = Rgba([0u8, 0, 0, 0]);
    let mut size: i64 = 1;
    let mut dx: i64 = 0;
    let mut dy: i64 = 0;
    let mut gif_frames: Vec<(RgbaImage, i32)> = Vec::new();
    // 缺省字体（`Draw` 开头读取 `private/ttf/font.ttf`）。缺失时延后到「画字」报错，
    // 以便无需字体的绘图命令仍可用。
    let mut font_data: Option<Vec<u8>> = load_default_font();

    for item in &data {
        let key = match item.get("需求").and_then(|v| v.as_str()) {
            Some(k) => k,
            None => return Err(err("缺少需求字段或类型错误")),
        };
        let value: Vec<String> = item
            .get("参数")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let vlen = value.len();

        if img.is_none() && key != "创建" && key != "二维码" {
            return Err(err("请先创建画布"));
        }

        match key {
            "创建" => match vlen {
                1 => {
                    let raw = base64_decode(&value[0]).ok_or_else(|| err("Not Base64"))?;
                    let decoded = decode_bytes(&raw).ok_or_else(|| err("Not image"))?;
                    dx = decoded.width() as i64;
                    dy = decoded.height() as i64;
                    let mut canvas = RgbaImage::from_pixel(dx as u32, dy as u32, color);
                    image::imageops::overlay(&mut canvas, &decoded, 0, 0);
                    img = Some(canvas);
                }
                2 => {
                    dx = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                    dy = value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                    img = Some(RgbaImage::from_pixel(dx as u32, dy as u32, color));
                }
                _ => return Err(err("参数不对")),
            },
            "重构" => {
                if vlen < 1 {
                    return Err(err("参数不对"));
                }
                let target = img.as_mut().unwrap();
                match value[0].as_str() {
                    "圆角矩形" => {
                        let mut radii = [0i64; 4];
                        if vlen == 5 {
                            for i in 0..4 {
                                radii[i] = value[i + 1].trim().parse::<i64>().unwrap_or(0);
                            }
                        }
                        let (w, h) = (target.width() as i64, target.height() as i64);
                        for y in 0..h {
                            for x in 0..w {
                                let mut clear = false;
                                if x < radii[0] && y < radii[0] {
                                    let dxx = x - radii[0];
                                    let dyy = y - radii[0];
                                    if dxx * dxx + dyy * dyy > radii[0] * radii[0] {
                                        clear = true;
                                    }
                                }
                                if x >= w - radii[1] && y < radii[1] {
                                    let dxx = x - (w - radii[1]);
                                    let dyy = y - radii[1];
                                    if dxx * dxx + dyy * dyy > radii[1] * radii[1] {
                                        clear = true;
                                    }
                                }
                                if x < radii[2] && y >= h - radii[2] {
                                    let dxx = x - radii[2];
                                    let dyy = y - (h - radii[2]);
                                    if dxx * dxx + dyy * dyy > radii[2] * radii[2] {
                                        clear = true;
                                    }
                                }
                                if x >= w - radii[3] && y >= h - radii[3] {
                                    let dxx = x - (w - radii[3]);
                                    let dyy = y - (h - radii[3]);
                                    if dxx * dxx + dyy * dyy > radii[3] * radii[3] {
                                        clear = true;
                                    }
                                }
                                if clear {
                                    target.put_pixel(x as u32, y as u32, color);
                                }
                            }
                        }
                    }
                    "圆形" => {
                        let (w, h) = (target.width() as i64, target.height() as i64);
                        let (cx, cy) = (w / 2, h / 2);
                        let mut r = cx;
                        if vlen == 2 {
                            if let Ok(ir) = value[1].trim().parse::<i64>() {
                                r = ir;
                            }
                        }
                        for y in 0..h {
                            for x in 0..w {
                                let dxx = (x - cx) as f64;
                                let dyy = (y - cy) as f64;
                                if dxx * dxx + dyy * dyy > (r * r) as f64 {
                                    target.put_pixel(x as u32, y as u32, color);
                                }
                            }
                        }
                    }
                    "旋转" => {
                        let mut f = 180.0;
                        if vlen == 2 {
                            if let Ok(fs) = value[1].trim().parse::<f64>() {
                                f = fs;
                            }
                        }
                        let rotated = rotate_rgba(target, f, color);
                        *target = rotated;
                    }
                    _ => {}
                }
            }
            "二维码" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                // 生成二维码并拉伸覆盖整幅画布。
                // 尚未创建画布时按模块数建图。
                let code = QrCode::new(value[0].as_bytes()).map_err(|_| err("生成失败"))?;
                let modules = code.width() as i64;
                let colors = code.to_colors();
                let (w, h) = if img.is_some() {
                    (dx.max(1), dy.max(1))
                } else {
                    (modules, modules)
                };
                if img.is_none() {
                    dx = w;
                    dy = h;
                    img = Some(RgbaImage::from_pixel(w as u32, h as u32, color));
                }
                let target = img.as_mut().unwrap();
                for yy in 0..h {
                    let sy = (yy * modules / h).min(modules - 1);
                    for xx in 0..w {
                        let sx = (xx * modules / w).min(modules - 1);
                        let dark = matches!(colors[(sy * modules + sx) as usize], QrColor::Dark);
                        target.put_pixel(
                            xx as u32,
                            yy as u32,
                            if dark {
                                Rgba([0, 0, 0, 255])
                            } else {
                                Rgba([255, 255, 255, 255])
                            },
                        );
                    }
                }
            }
            "颜色" => {
                if !(vlen == 3 || vlen == 4) {
                    return Err(err("参数不对"));
                }
                let r = value[0].trim().parse::<i32>().unwrap_or(0) as u8;
                let g = value[1].trim().parse::<i32>().unwrap_or(0) as u8;
                let b = value[2].trim().parse::<i32>().unwrap_or(0) as u8;
                let a = if vlen == 4 {
                    value[3].trim().parse::<i32>().unwrap_or(255) as u8
                } else {
                    255
                };
                color = Rgba([r, g, b, a]);
            }
            "大小" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                size = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
            }
            "画圆" => {
                if vlen != 2 {
                    return Err(err("参数不对"));
                }
                let x = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y = value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                draw_filled_circle(target, x, y, size, color);
            }
            "字体" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                // 换用指定字体。
                font_data = Some(load_font_by_name(&value[0])?);
            }
            "伽马值" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f64>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                adjust_gamma(target, f);
            }
            "模糊" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f32>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                *target = image::imageops::blur(target, f);
            }
            "锐化" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f32>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                *target = image::imageops::unsharpen(target, f, 0);
            }
            "对比度" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f64>().map_err(|_| err("非数字"))?;
                adjust_contrast(img.as_mut().unwrap(), f);
            }
            "亮度" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f64>().map_err(|_| err("非数字"))?;
                adjust_brightness(img.as_mut().unwrap(), f);
            }
            "饱和度" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                let f = value[0].trim().parse::<f64>().map_err(|_| err("非数字"))?;
                adjust_saturation(img.as_mut().unwrap(), f);
            }
            "贴图" => {
                if !(vlen == 1 || vlen == 3 || vlen == 5 || vlen == 6) {
                    return Err(err("参数不对"));
                }
                let raw = base64_decode(&value[0]).ok_or_else(|| err("Not Base64"))?;
                let mut src = decode_bytes(&raw).ok_or_else(|| err("创建失败"))?;
                let (x, y) = if vlen == 3 || vlen == 5 || vlen == 6 {
                    (
                        value[1]
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| err("x0非数字"))?,
                        value[2]
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| err("y0非数字"))?,
                    )
                } else {
                    (0i64, 0i64)
                };
                let (tw, th) = if vlen == 5 || vlen == 6 {
                    (
                        value[3]
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| err("x1非数字"))?,
                        value[4]
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| err("y2非数字"))?,
                    )
                } else {
                    (src.width() as i64, src.height() as i64)
                };
                src = resize_rgba(&src, tw as u32, th as u32);
                let opacity = if vlen == 6 {
                    value[5]
                        .trim()
                        .parse::<f64>()
                        .map_err(|_| err("透明度数值在0到1"))?
                } else {
                    1.0
                };
                let target = img.as_mut().unwrap();
                overlay_rgba(target, &src, x, y, opacity);
            }
            "插图" => match vlen {
                1 => {
                    let t = value[0].trim().parse::<i32>().map_err(|_| err("非数字"))?;
                    let target = img.as_ref().unwrap().clone();
                    gif_frames.push((target, t));
                }
                2 => {
                    let t = value[0].trim().parse::<i32>().map_err(|_| err("非数字"))?;
                    let raw = base64_decode(&value[1]).ok_or_else(|| err("Not Base64"))?;
                    let src = decode_bytes(&raw).ok_or_else(|| err("Not image"))?;
                    let scaled = resize_rgba(&src, dx as u32, dy as u32);
                    gif_frames.push((scaled, t));
                }
                _ => return Err(err("参数不对")),
            },
            "画字" => {
                if !(vlen == 1 || vlen == 3) {
                    return Err(err("参数不对"));
                }
                let (x, y) = if vlen == 3 {
                    (
                        value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?,
                        value[2].trim().parse::<i64>().map_err(|_| err("非数字"))?,
                    )
                } else {
                    (0i64, 0i64)
                };
                let font_bytes = font_data.clone().ok_or_else(|| err("加载字体错误"))?;
                let target = img.as_mut().unwrap();
                draw_json_text(target, &font_bytes, size as f32, &value[0], x, y, color)?;
            }
            "画点" => {
                if vlen < 2 {
                    return Err(err("参数不对"));
                }
                if vlen % 2 != 0 {
                    return Err(err("非双数"));
                }
                let target = img.as_mut().unwrap();
                let (w, h) = (target.width() as i64, target.height() as i64);
                let mut i = 0;
                while i < vlen {
                    let x = value[i]
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| err("参数不是整数"))?;
                    let y = value[i + 1]
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| err("参数不是整数"))?;
                    if x < 0 || x >= w || y < 0 || y >= h {
                        return Err(err("点超出图像范围"));
                    }
                    target.put_pixel(x as u32, y as u32, color);
                    i += 2;
                }
            }
            "画方" => {
                if vlen != 4 {
                    return Err(err("参数不对"));
                }
                let x = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y = value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let w = value[2].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let h = value[3].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                for yy in y..h {
                    for xx in x..w {
                        set_px(target, xx, yy, color);
                    }
                }
            }
            "画线" => {
                if vlen != 4 {
                    return Err(err("参数不对"));
                }
                let x0 = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y0 = value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let x1 = value[2].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y1 = value[3].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                draw_thick_line(target, x0, y0, x1, y1, size, color);
            }
            "画虚线" => {
                if vlen != 6 {
                    return Err(err("参数不对"));
                }
                let x0 = value[0].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y0 = value[1].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let x1 = value[2].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let y1 = value[3].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let dash = value[4].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let space = value[5].trim().parse::<i64>().map_err(|_| err("非数字"))?;
                let target = img.as_mut().unwrap();
                draw_dashed_line(target, x0, y0, x1, y1, dash, space, size, color);
            }
            "输出" => {
                if vlen != 1 {
                    return Err(err("参数不对"));
                }
                match value[0].as_str() {
                    "信息" => {
                        return Ok(Value::Str(format!("{{\"dx\":{},\"dy\":{}}}", dx, dy)));
                    }
                    "png" => {
                        let target = img.as_ref().unwrap();
                        let bytes =
                            encode_bytes(target, ImageFormat::Png).ok_or_else(|| err("null"))?;
                        return Ok(Value::Bytes(Arc::new(bytes)));
                    }
                    "jpeg" | "jpg" => {
                        let target = img.as_ref().unwrap();
                        let bytes =
                            encode_bytes(target, ImageFormat::Jpeg).ok_or_else(|| err("null"))?;
                        return Ok(Value::Bytes(Arc::new(bytes)));
                    }
                    "gif" => {
                        let bytes = encode_gif(&gif_frames)?;
                        return Ok(Value::Bytes(Arc::new(bytes)));
                    }
                    _ => return Err(err("不支持的图像类型")),
                }
            }
            _ => {}
        }
    }
    Ok(Value::Str(String::new()))
}

fn encode_gif(frames: &[(RgbaImage, i32)]) -> crate::error::Result<Vec<u8>> {
    if frames.is_empty() {
        return Err(err("null"));
    }
    let mut buf = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut buf);
        enc.set_repeat(Repeat::Infinite).map_err(|_| err("null"))?;
        for (img, centis) in frames {
            let delay = Delay::from_numer_denom_ms((*centis).max(1) as u32 * 10, 1);
            let frame = Frame::from_parts(img.clone(), 0, 0, delay);
            enc.encode_frame(frame).map_err(|_| err("null"))?;
        }
    }
    Ok(buf)
}

fn draw_dashed_line(
    img: &mut RgbaImage,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    dash: i64,
    space: i64,
    thickness: i64,
    c: Rgba<u8>,
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    let (dash, space) = (dash.max(1), space.max(1));
    let mut drawing = true;
    let mut remaining = dash;
    for i in 0..=steps {
        if drawing {
            let t = i as f64 / steps as f64;
            let x = (x0 as f64 + (x1 - x0) as f64 * t) as i64;
            let y = (y0 as f64 + (y1 - y0) as f64 * t) as i64;
            if thickness <= 1 {
                set_px(img, x, y, c);
            } else {
                let half = thickness / 2;
                for tx in -half..=half {
                    for ty in -half..=half {
                        set_px(img, x + tx, y + ty, c);
                    }
                }
            }
        }
        remaining -= 1;
        if remaining == 0 {
            drawing = !drawing;
            remaining = if drawing { dash } else { space };
        }
    }
}

// =====================================================================================
// 图像调整（近似 imaging 的 Adjust*）
// =====================================================================================

fn adjust_gamma(img: &mut RgbaImage, gamma: f64) {
    if gamma <= 0.0 {
        return;
    }
    let inv = 1.0 / gamma;
    let lut: Vec<u8> = (0..256)
        .map(|i| {
            (((i as f64 / 255.0).powf(inv)) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8
        })
        .collect();
    for p in img.pixels_mut() {
        p[0] = lut[p[0] as usize];
        p[1] = lut[p[1] as usize];
        p[2] = lut[p[2] as usize];
    }
}

fn adjust_brightness(img: &mut RgbaImage, f: f64) {
    let off = (f * 255.0 / 100.0).round() as i32;
    for p in img.pixels_mut() {
        for k in 0..3 {
            p[k] = (p[k] as i32 + off).clamp(0, 255) as u8;
        }
    }
}

fn adjust_contrast(img: &mut RgbaImage, f: f64) {
    let c = (100.0 + f) / 100.0;
    let c = c * c;
    for p in img.pixels_mut() {
        for k in 0..3 {
            let v = (p[k] as f64 / 255.0 - 0.5) * c + 0.5;
            p[k] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn adjust_saturation(img: &mut RgbaImage, f: f64) {
    let s = 1.0 + f / 100.0;
    for p in img.pixels_mut() {
        let l = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
        for k in 0..3 {
            let v = l + (p[k] as f64 - l) * s;
            p[k] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// 词库字面量参数全是字符串：`v_int`/`v_float` 必须按整数/浮点解析，
    /// 否则画布类方法的数值参数会全部退化成 0（`$创建画布 4 4$`/`$设置颜色 255 0 0$` 失效）。
    #[test]
    fn string_number_params_are_parsed() {
        assert_eq!(v_int(Some(&Value::Str("255".into()))), Some(255));
        assert_eq!(v_int(Some(&Value::Str("-3".into()))), Some(-3));
        assert_eq!(v_int(Some(&Value::Str("abc".into()))), None);
        assert_eq!(v_float(Some(&Value::Str("2.5".into()))), Some(2.5));
    }

    /// 画布薄内核原语：`取像素`/`设像素`/`裁剪`/`尺寸`，以及从词库传入数值参数的可用性。
    #[test]
    fn canvas_kernel_primitives() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let d = NebulaDic::from_text(
            "t.n",
            concat!(
                "\nMain\n",
                "$获取画笔颜色 255 0 0$|$获取画笔颜色 #123456$|\n",
                "c:$创建画布 4 4$\n",
                "_:$c.设置颜色 #FF0000$\n",
                "_:$c.设像素 1 0$\n",
                "$c.取像素 0 0$|$c.取像素 1 0$|$c.取像素 9 9$|$c.尺寸$|\n",
                "_:$c.裁剪 1 1 10 10$\n",
                "$c.尺寸$|$c.取像素 0 0$\n",
            ),
        );
        // 裁剪 (1,1,10,10) 收敛为 3x3（4-1=3）；裁剪后 (0,0) 对应原 (1,1)=黑底。
        assert_eq!(
            dic_run(&d, "Main"),
            "#FF0000|#123456|#000000|#FF0000||4,4|3,3|#000000"
        );
    }

    /// 裁剪越界/非法参数报错。
    #[test]
    fn canvas_crop_validation() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let bad = NebulaDic::from_text("t.n", "\nMain\nc:$创建画布 4 4$\n$c.裁剪 9 9 2 2$\n");
        assert!(dic_run(&bad, "Main").contains("裁剪区域超出画布"));
        let bad2 = NebulaDic::from_text("t.n", "\nMain\nc:$创建画布 4 4$\n$c.裁剪 0 0 0 2$\n");
        assert!(dic_run(&bad2, "Main").contains("裁剪参数不对"));
    }

    /// 读取 `opui-server` 插件内嵌的 `assets/font.ttf.gz` 并解压为字体字节（单元测试专用）。
    /// 引擎作为独立公开库发布时不携带该插件资源，此时返回 `None`，相关用例跳过。
    fn test_font() -> Option<Vec<u8>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/nebula-plugin-opui-server/assets/font.ttf.gz");
        let raw = std::fs::read(&path).ok()?;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&raw[..])
            .read_to_end(&mut out)
            .ok()?;
        Some(out)
    }

    #[test]
    fn canvas_text_draws_glyphs() {
        let Some(font) = test_font() else {
            eprintln!("跳过：未找到 opui-server 插件内嵌字体（独立发布包不含插件资源）");
            return;
        };
        let mut img = RgbaImage::from_pixel(200, 80, Rgba([255, 255, 255, 255]));
        draw_text_into(
            &mut img,
            &font,
            32.0,
            "Ag",
            10.0,
            50.0,
            Rgba([0, 0, 0, 255]),
        )
        .expect("画布文本绘制应成功");
        let changed = img
            .pixels()
            .filter(|p| p[0] != 255 || p[1] != 255 || p[2] != 255)
            .count();
        assert!(changed > 0, "画布文本应至少绘制出若干像素");
    }

    #[test]
    fn json_qrcode_pastes_into_canvas() {
        let out = draw_json(
            r#"[{"需求":"创建","参数":["40","40"]},{"需求":"二维码","参数":["hello"]},{"需求":"输出","参数":["信息"]}]"#,
        )
        .expect("二维码应可生成");
        assert_eq!(crate::util::any_to_string(&out), "{\"dx\":40,\"dy\":40}");
    }
}
