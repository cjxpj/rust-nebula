//! 图片、画布字体与二维码内置函数。
//!
//! 依赖 `image` / `ab_glyph` / `qrcode`，是 wasm 产物体积的大头，
//! 因此只在非 wasm 目标编译与注册（见 `funcs/mod.rs`）。
//! wasm 下这些内置函数不存在：`$图片缩放$` 之类会按未定义函数原样输出，
//! 类型方法 `.转PNG` 则报「不存在类型函数」。

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::imageops::FilterType;
use image::{
    AnimationDecoder, Delay, DynamicImage, Frame, ImageDecoder, ImageFormat, Rgba, RgbaImage,
};
use rand::Rng;
use serde_json::Value as Json;

use super::{err};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, NasFunc};
use crate::base::util::{base64_decode, base64_encode};
use crate::runtime::core::value::{Val, Value};

/// 读取 int 参数（整数 / 浮点 / 可解析为整数的字符串都接受）。
fn v_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64(n),
        Some(Value::Str(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// 读取 float 参数（浮点 / 整数 / 可解析为浮点的字符串都接受）。
fn v_float(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => Some(crate::runtime::core::value::number::to_f64(n)),
        Some(Value::Str(s)) => crate::runtime::core::value::number::parse(s)
            .map(|n| crate::runtime::core::value::number::to_f64(&n)),
        _ => None,
    }
}

/// 读取 bool 参数（布尔 / 数字非零 / true/yes/on/是 文本都接受）。
fn v_bool(v: Option<&Value>) -> Option<bool> {
    match v {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => Some(!crate::runtime::core::value::number::is_zero(n)),
        Some(Value::Str(s)) => {
            let t = s.trim().to_ascii_lowercase();
            Some(matches!(t.as_str(), "true" | "1" | "yes" | "on" | "是"))
        }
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

/// 从值中解析颜色：#RRGGBB[AA] / r,g,b(,a) 字符串，或 [r,g,b(,a)] 数组。
fn parse_color(v: Option<&Value>) -> Option<Rgba<u8>> {
    match v? {
        Value::Str(s) if s.starts_with('#') => hex_to_rgba(s),
        Value::Str(s) if s.contains(',') => {
            let mut it = s.split(',').map(|x| x.trim().parse::<u8>().ok());
            let r = it.next()??;
            let g = it.next()??;
            let b = it.next()??;
            let a = match it.next() {
                Some(Some(a)) => a,
                Some(None) => return None,
                None => 255,
            };
            Some(Rgba([r, g, b, a]))
        }
        Value::List(_) | Value::Tuple(_) => {
            let item = |i: usize| -> Option<Value> {
                match v? {
                    Value::List(l) => l.get(i),
                    Value::Tuple(l) => l.get(i).cloned(),
                    _ => None,
                }
            };
            item(2)?;
            let comp = |i: usize, d: u8| -> u8 {
                match item(i) {
                    Some(Value::Number(n)) => {
                        crate::runtime::core::value::number::to_i64_lossy(&n)
                            .unwrap_or(d as i64) as u8
                    }
                    _ => d,
                }
            };
            let a = if item(3).is_some() { comp(3, 255) } else { 255 };
            Some(Rgba([comp(0, 0), comp(1, 0), comp(2, 0), a]))
        }
        _ => None,
    }
}

/// 解析水平渐变颜色表：`#112233,#445566,...`（至少两个十六进制色值）。
fn parse_gradient(v: Option<&Value>) -> Option<Vec<Rgba<u8>>> {
    let Value::Str(s) = v? else { return None };
    if !s.contains(',') || !s.contains('#') {
        return None;
    }
    let stops: Vec<Rgba<u8>> = s.split(',').filter_map(|p| hex_to_rgba(p.trim())).collect();
    if stops.len() >= 2 {
        Some(stops)
    } else {
        None
    }
}

/// 渐变表按位置取色，t 范围 [0,1]。
fn gradient_at(stops: &[Rgba<u8>], t: f32) -> Rgba<u8> {
    if stops.len() == 1 {
        return stops[0];
    }
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (t.floor() as usize).min(stops.len() - 2);
    let f = t - i as f32;
    let a = stops[i];
    let b = stops[i + 1];
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * f).round() as u8 };
    Rgba([mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), mix(a[3], b[3])])
}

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

#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
fn fetch_url(url: &str) -> Option<Vec<u8>> {
    let agent = crate::builtins::net::download_agent(url, 30).ok()?;
    let resp = agent.get(url).call().ok()?;
    let mut buf = Vec::new();
    use std::io::Read;
    resp.into_reader().read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// wasm 目标无网络栈，或未启用 http-client：网络图片下载恒失败（调用方按「下载失败」处理）。
#[cfg(any(target_arch = "wasm32", not(feature = "http-client")))]
fn fetch_url(_url: &str) -> Option<Vec<u8>> {
    None
}

/// 把值解析为 RGBA 图像。支持：画布类；其余交给 [`resolve_image_value`]。
fn resolve_rgba(_d: &DicInputs, v: &Value) -> crate::base::error::Result<RgbaImage> {
    if let Value::Class(_) = v {
        if let Some(c) = canvas_from_value(v) {
            let img = c.lock().unwrap().img.clone();
            return Ok(img);
        }
        return Err(err("无法识别的画布对象"));
    }
    resolve_image_value(v)
}

/// 文本 / 字节解析为 RGBA 图像：文本按 HTTP、图片字节、base64、文件路径依次尝试。
pub(crate) fn resolve_image_value(v: &Value) -> crate::base::error::Result<RgbaImage> {
    match v {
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
            match std::fs::read(s) {
                Ok(bytes) => decode_bytes(&bytes).ok_or_else(|| err("解码本地图片失败")),
                Err(e) => Err(err(format!("打开图片失败: {}", e))),
            }
        }
        _ => Err(err("图片参数类型错误")),
    }
}

/// 图片转换目标格式（类型方法 `$变量.转PNG$` 等使用）。
#[derive(Clone, Copy)]
pub(crate) enum ConvertFormat {
    Png,
    Jpeg,
    Ico,
}

/// 图片格式转换：高、宽可选（0 表示保持原尺寸），返回目标格式原始字节。
pub(crate) fn convert_image(
    v: &Value,
    fmt: ConvertFormat,
    h: i64,
    w: i64,
) -> crate::base::error::Result<Value> {
    let mut img = resolve_image_value(v)?;
    let (ow, oh) = (img.width() as i64, img.height() as i64);
    let h = if h > 0 { h } else { oh };
    let w = if w > 0 { w } else { ow };
    if w != ow || h != oh {
        img = resize_rgba(&img, w as u32, h as u32);
    }
    let format = match fmt {
        ConvertFormat::Png => ImageFormat::Png,
        ConvertFormat::Jpeg => ImageFormat::Jpeg,
        ConvertFormat::Ico => {
            img = fit_ico(img);
            ImageFormat::Ico
        }
    };
    let bytes = encode_bytes(&img, format).ok_or_else(|| err("图片编码失败"))?;
    Ok(Value::Bytes(Arc::new(bytes)))
}

/// ICO 单张尺寸上限 256，超出时按比例缩小。
fn fit_ico(src: RgbaImage) -> RgbaImage {
    let (w, h) = (src.width(), src.height());
    if w <= 256 && h <= 256 {
        return src;
    }
    let scale = 256.0 / w.max(h) as f64;
    resize_rgba(
        &src,
        ((w as f64 * scale).round() as u32).max(1),
        ((h as f64 * scale).round() as u32).max(1),
    )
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

struct Canvas {
    img: RgbaImage,
    color: Option<Rgba<u8>>,
    size: f64,
    font: Option<Arc<[u8]>>,
    /// 配套粗体字形（如系统微软雅黑粗体）；有则字重 ≥600 直接用粗体字形，无需重合成加粗。
    bold_font: Option<Arc<[u8]>>,
    /// 文字字重（400 常规，700 粗体，800/900 更粗）；用于合成加粗。
    weight: f32,
    /// 文字斜体开关（合成倾斜）。
    italic: bool,
    frames: Vec<(RgbaImage, i32)>,
    /// 撤销快照：每次压入当前整幅图像，撤销时弹回（上层库控制何时压栈）。
    history: Vec<RgbaImage>,
}

impl Canvas {
    fn new(img: RgbaImage) -> Canvas {
        Canvas {
            img,
            color: Some(Rgba([0, 0, 0, 255])),
            size: 1.0,
            font: None,
            bold_font: None,
            weight: 400.0,
            italic: false,
            frames: Vec::new(),
            history: Vec::new(),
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

/// 从类实例取画布：画布 Arc 挂在类实例 local_value 的原生载荷上，随其回收。
fn canvas_from_value(v: &Value) -> Option<Arc<Mutex<Canvas>>> {
    if let Value::Class(c) = v {
        return c.local_value.native_arc()?.downcast::<Mutex<Canvas>>().ok();
    }
    None
}

/// 把画布快照成窗口图像数据（RGBA → BGRA）：`$窗口.设置图像$` 直接吃画布对象。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) fn canvas_image_data(
    v: &Value,
) -> Option<Arc<crate::builtins::ui::model::ImageData>> {
    let cv = canvas_from_value(v)?;
    let g = cv.lock().unwrap();
    let (w, h) = g.img.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 24_000_000 {
        return None;
    }
    let raw = g.img.as_raw();
    let mut bgra = vec![0u8; raw.len()];
    for (dst, px) in bgra
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(raw.as_chunks::<4>().0)
    {
        dst[0] = px[2];
        dst[1] = px[1];
        dst[2] = px[0];
        dst[3] = px[3];
    }
    Some(Arc::new(crate::builtins::ui::model::ImageData {
        width: w,
        height: h,
        bgra,
    }))
}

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
    // 按到线段的距离填充，保证斜线各像素连续、不出现平行细线之间的空隙。
    let radius = thickness as f64 / 2.0;
    let (dx, dy) = ((x2 - x1) as f64, (y2 - y1) as f64);
    let len2 = dx * dx + dy * dy;
    let pad = radius.ceil() as i64;
    let min_x = (x1.min(x2) - pad).max(0);
    let max_x = (x1.max(x2) + pad).min(img.width() as i64 - 1);
    let min_y = (y1.min(y2) - pad).max(0);
    let max_y = (y1.max(y2) + pad).min(img.height() as i64 - 1);
    if min_x > max_x || min_y > max_y {
        return;
    }
    let r2 = radius * radius;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            // 投影到线段上取最近点（0~1 之间），两端形成圆头。
            let t = if len2 == 0.0 {
                0.0
            } else {
                (((x - x1) as f64 * dx + (y - y1) as f64 * dy) / len2).clamp(0.0, 1.0)
            };
            let ex = x as f64 - (x1 as f64 + t * dx);
            let ey = y as f64 - (y1 as f64 + t * dy);
            if ex * ex + ey * ey <= r2 {
                set_px(img, x, y, c);
            }
        }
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

fn flood_fill(img: &mut RgbaImage, x: i64, y: i64, fill: Rgba<u8>) -> crate::base::error::Result<()> {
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

/// 源覆盖合成（含不透明度，保留透明底上的源 alpha）。
/// 直接操作 RGBA 原始缓冲与整数运算，避免逐帧贴图时的像素访问器开销。
fn overlay_rgba(base: &mut RgbaImage, top: &RgbaImage, ox: i64, oy: i64, alpha: f64) {
    let (bw, bh) = (base.width() as i64, base.height() as i64);
    let tw = top.width() as i64;
    let th = top.height() as i64;
    let alpha_u = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    if alpha_u == 0 || tw == 0 || th == 0 {
        return;
    }
    let base_raw = base.as_mut();
    let top_raw = top.as_raw();
    let tw_usz = tw as usize;
    let in_bounds = ox >= 0 && oy >= 0 && ox + tw <= bw && oy + th <= bh;
    for y in 0..th {
        let dy = oy + y;
        if dy < 0 || dy >= bh {
            continue;
        }
        let top_row = y as usize * tw_usz * 4;
        let base_row = dy as usize * bw as usize * 4;
        // 整行快路径：完全在界内、不透明合成，且目标行仍全透明时直接整行拷贝（memcpy）。
        if alpha_u == 255 && in_bounds {
            let dst_start = base_row + ox as usize * 4;
            let dst_len = tw_usz * 4;
            let dst_row = &mut base_raw[dst_start..dst_start + dst_len];
            if dst_row.as_chunks::<4>().0.iter().all(|chunk| chunk[3] == 0) {
                dst_row.copy_from_slice(&top_raw[top_row..top_row + dst_len]);
                continue;
            }
        }
        for x in 0..tw {
            let dx = ox + x;
            if dx < 0 || dx >= bw {
                continue;
            }
            let si = top_row + x as usize * 4;
            let pa = top_raw[si + 3] as u32;
            if pa == 0 {
                continue;
            }
            let sa = if alpha_u == 255 {
                pa
            } else {
                (pa * alpha_u + 127) / 255
            };
            if sa == 0 {
                continue;
            }
            let di = base_row + dx as usize * 4;
            let da = base_raw[di + 3] as u32;
            if da == 0 || sa == 255 {
                // 目标全透明或源不透明：直接覆盖（保持直通 alpha 语义）。
                base_raw[di] = top_raw[si];
                base_raw[di + 1] = top_raw[si + 1];
                base_raw[di + 2] = top_raw[si + 2];
                base_raw[di + 3] = sa as u8;
                continue;
            }
            let inv_src = 255 - sa;
            let oa = sa + (da * inv_src + 127) / 255;
            if oa == 0 {
                continue;
            }
            let oa_scaled = oa * 255;
            let half = oa_scaled / 2;
            let bw_scaled = da * inv_src;
            for c in 0..3 {
                let num = top_raw[si + c] as u32 * sa * 255
                    + base_raw[di + c] as u32 * bw_scaled;
                base_raw[di + c] = ((num + half) / oa_scaled).min(255) as u8;
            }
            base_raw[di + 3] = oa as u8;
        }
    }
}

/// 连续缩放 / 亚像素贴图：源图按浮点矩形 (x, y, w, h) 以双线性采样叠加到目标图（保留直通 alpha）。
/// 用于 60fps 触摸挤压形变与亚像素位移；尺寸位置均为整数时走 [`overlay_rgba`] 快路径。
fn overlay_rgba_scaled(
    base: &mut RgbaImage,
    top: &RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    alpha: f64,
) {
    let (bw, bh) = (base.width() as i64, base.height() as i64);
    let tw = top.width() as i64;
    let th = top.height() as i64;
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 || tw == 0 || th == 0 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let top_raw = top.as_raw();
    let base_raw = base.as_mut();
    let twu = tw as usize;
    let sx_step = tw as f64 / w;
    let sy_step = th as f64 / h;
    let x_start = (x.floor() as i64).max(0);
    let y_start = (y.floor() as i64).max(0);
    let x_end = ((x + w).ceil() as i64).min(bw);
    let y_end = ((y + h).ceil() as i64).min(bh);
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    for dy in y_start..y_end {
        let v = (dy as f64 + 0.5 - y) * sy_step - 0.5;
        let y0 = v.floor() as i64;
        let wy = (v - y0 as f64) as f32;
        let y1 = y0 + 1;
        if (y0 < 0 || y0 >= th) && (y1 < 0 || y1 >= th) {
            continue;
        }
        for dx in x_start..x_end {
            let u = (dx as f64 + 0.5 - x) * sx_step - 0.5;
            let x0 = u.floor() as i64;
            let wx = (u - x0 as f64) as f32;
            let x1 = x0 + 1;
            let mut acc = [0f32; 4];
            let mut add = |x: i64, y: i64, w: f32| {
                if w <= 0.0 || x < 0 || y < 0 || x >= tw || y >= th {
                    return;
                }
                let i = (y as usize * twu + x as usize) * 4;
                let a = top_raw[i + 3] as f32 * w;
                if a == 0.0 {
                    return;
                }
                acc[0] += top_raw[i] as f32 * a;
                acc[1] += top_raw[i + 1] as f32 * a;
                acc[2] += top_raw[i + 2] as f32 * a;
                acc[3] += a;
            };
            add(x0, y0, (1.0 - wx) * (1.0 - wy));
            add(x1, y0, wx * (1.0 - wy));
            add(x0, y1, (1.0 - wx) * wy);
            add(x1, y1, wx * wy);
            let a = (acc[3] / 255.0) * alpha as f32;
            if a <= 0.0 {
                continue;
            }
            let di = ((dy * bw + dx) * 4) as usize;
            let da = base_raw[di + 3] as f32 / 255.0;
            let out_a = a + da * (1.0 - a);
            if out_a <= 0.0 {
                continue;
            }
            let inv = 1.0 - a;
            for c in 0..3 {
                let src_pm = acc[c] / 255.0 * alpha as f32;
                let dst_pm = base_raw[di + c] as f32 * da;
                base_raw[di + c] = ((src_pm + dst_pm * inv) / out_a)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            base_raw[di + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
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

/// 四角独立半径的圆角裁剪（顺序：左上、右上、左下、右下），返回新图。
fn apply_round_corners4(src: &RgbaImage, radii: [i64; 4], bg: Rgba<u8>) -> RgbaImage {
    let (w, h) = (src.width() as i64, src.height() as i64);
    let mut dst = RgbaImage::from_pixel(src.width(), src.height(), bg);
    let dist = |x1: i64, y1: i64, x2: i64, y2: i64| -> f64 {
        (((x1 - x2) * (x1 - x2) + (y1 - y2) * (y1 - y2)) as f64).sqrt()
    };
    for y in 0..h {
        for x in 0..w {
            let mut clear = false;
            if radii[0] > 0 && x < radii[0] && y < radii[0] {
                clear = dist(x, y, radii[0], radii[0]) > radii[0] as f64;
            } else if radii[1] > 0 && x >= w - radii[1] && y < radii[1] {
                clear = dist(x, y, w - radii[1], radii[1]) > radii[1] as f64;
            } else if radii[2] > 0 && x < radii[2] && y >= h - radii[2] {
                clear = dist(x, y, radii[2], h - radii[2]) > radii[2] as f64;
            } else if radii[3] > 0 && x >= w - radii[3] && y >= h - radii[3] {
                clear = dist(x, y, w - radii[3], h - radii[3]) > radii[3] as f64;
            }
            if !clear {
                dst.put_pixel(x as u32, y as u32, *src.get_pixel(x as u32, y as u32));
            }
        }
    }
    dst
}

/// 以画布中心裁剪为圆形：圆外像素填背景色。
fn clear_circle(img: &mut RgbaImage, radius: i64, bg: Rgba<u8>) {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (cx, cy) = (w / 2, h / 2);
    let r = if radius > 0 { radius } else { cx.max(1) };
    for y in 0..h {
        for x in 0..w {
            let dx = x - cx;
            let dy = y - cy;
            if dx * dx + dy * dy > r * r {
                img.put_pixel(x as u32, y as u32, bg);
            }
        }
    }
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

/// 引擎内置字体（构建期由 `assets/font.ttf` 压缩内嵌），随引擎编译进二进制。
#[cfg(not(target_arch = "wasm32"))]
fn bundled_font(name: &str) -> Option<&'static [u8]> {
    crate::bundled_font(name)
}

/// wasm 目标不内嵌 `assets/lib`：默认字体由宿主提供。
#[cfg(target_arch = "wasm32")]
fn bundled_font(_name: &str) -> Option<&'static [u8]> {
    None
}

/// 按优先级读取默认字体字节：优先 private/ttf/font.ttf，其次 system/ttf/font.ttf，
/// 再读已释放到数据目录 lib/font.ttf 的内置字体，最后回退内嵌压缩副本。
fn read_default_font() -> Option<Vec<u8>> {
    let base = crate::base::paths::app_dir_path();
    std::fs::read(base.join("private/ttf").join("font.ttf"))
        .or_else(|_| std::fs::read(base.join("system/ttf").join("font.ttf")))
        .or_else(|_| {
            std::fs::read(
                base.join(crate::base::paths::LIB_DIR_NAME)
                    .join("font.ttf"),
            )
        })
        .ok()
        .or_else(|| bundled_font("font.ttf").map(|b| b.to_vec()))
}

/// 缺省字体解析缓存：`FontRef` 只解析一次（自定义字体仍按画布缓存字节解析）。
fn default_font_ref() -> Option<FontRef<'static>> {
    static CACHE: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            // 文件字体泄漏一次进 'static，与内嵌静态字体一起满足 FontRef<'static> 生命周期。
            let leaked: Option<&'static [u8]> = read_default_font()
                .map(|b| &*Box::leak(b.into_boxed_slice()))
                .or_else(|| bundled_font("font.ttf"));
            leaked.and_then(|b| FontRef::try_from_slice(b).ok())
        })
        .clone()
}

/// 取画布当前字体：优先 `$画布.字体$` 设置的自定义字体，否则用缓存的默认字体。
fn canvas_font(custom: &Option<Arc<[u8]>>) -> crate::base::error::Result<FontRef<'_>> {
    match custom {
        Some(bytes) => {
            // 支持 TTC 字体集合（如系统微软雅黑 msyh.ttc），取第 0 个字面。
            FontRef::try_from_slice_and_index(bytes, 0).map_err(|_| err("解析字体失败"))
        }
        None => default_font_ref().ok_or_else(|| err("请先设置字体（$画布.字体 font.ttf$）")),
    }
}

type YaheiFonts = (Arc<[u8]>, Option<Arc<[u8]>>);

/// 系统字体对（常规 + 粗体）：缓存读取 Windows 微软雅黑 msyh.ttc / msyhbd.ttc；不存在返回 None。
fn system_yahei() -> Option<YaheiFonts> {
    static CACHE: OnceLock<Option<YaheiFonts>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let windir = std::env::var("WINDIR")
                .or_else(|_| std::env::var("SystemRoot"))
                .unwrap_or_else(|_| "C:\\Windows".to_string());
            let dir = PathBuf::from(windir).join("Fonts");
            let reg: Arc<[u8]> = Arc::from(std::fs::read(dir.join("msyh.ttc")).ok()?);
            let bold: Option<Arc<[u8]>> = std::fs::read(dir.join("msyhbd.ttc"))
                .ok()
                .map(Arc::from);
            Some((reg, bold))
        })
        .clone()
}

/// 是否请求系统微软雅黑字体族（同时加载粗体字形）。
fn is_yahei_alias(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "微软雅黑" | "microsoft yahei" | "msyh" | "msyh.ttc" | "yahei"
    )
}

/// 按当前字重选字体：有配套粗体且字重 ≥600 时用粗体字形；返回（字体字节，合成字重）。
fn pick_font(
    font: &Option<Arc<[u8]>>,
    bold_font: &Option<Arc<[u8]>>,
    weight: f32,
) -> (Option<Arc<[u8]>>, f32) {
    if weight >= 600.0 && bold_font.is_some() {
        let extra = ((weight - 700.0) / 200.0).clamp(0.0, 1.0);
        return (bold_font.clone(), 400.0 + extra * 300.0);
    }
    (font.clone(), weight)
}

/// 指定字体名（仅相对文件名）：与 $画布.字体$ 相同的目录与越界规则。
fn load_font_by_name(name: &str) -> crate::base::error::Result<Vec<u8>> {
    if name.contains("..") || PathBuf::from(name).is_absolute() {
        return Err(err("字体名不合法"));
    }
    let base = crate::base::paths::app_dir_path();
    if let Ok(bytes) = std::fs::read(base.join("private/ttf").join(name))
        .or_else(|_| std::fs::read(base.join("system/ttf").join(name)))
        .or_else(|_| {
            std::fs::read(
                base.join(crate::base::paths::LIB_DIR_NAME).join(name),
            )
        })
    {
        return Ok(bytes);
    }
    bundled_font(name)
        .map(|b| b.to_vec())
        .ok_or_else(|| err("请检查字体是否正常"))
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

/// 亚像素混合：把覆盖率按双线性权重分到四个邻近像素，用于合成加粗 / 斜体的平滑绘制。
fn blend_glyph_px_frac(img: &mut RgbaImage, x: f32, y: f32, color: Rgba<u8>, cov: f32) {
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let xi = x0 as i64;
    let yi = y0 as i64;
    blend_glyph_px(img, xi, yi, color, cov * (1.0 - fx) * (1.0 - fy));
    blend_glyph_px(img, xi + 1, yi, color, cov * fx * (1.0 - fy));
    blend_glyph_px(img, xi, yi + 1, color, cov * (1.0 - fx) * fy);
    blend_glyph_px(img, xi + 1, yi + 1, color, cov * fx * fy);
}

/// 合成加粗偏移表：按字重与字号在中心周围取 9 个亚像素偏移，等效于把笔画加粗。
fn style_offsets(size: f32, weight: f32) -> Vec<(f32, f32)> {
    if weight <= 450.0 {
        return vec![(0.0, 0.0)];
    }
    let k = ((weight - 400.0) / 300.0).clamp(0.0, 2.0);
    let r = size * 0.020 * k;
    if r <= 0.05 {
        return vec![(0.0, 0.0)];
    }
    let d = r * std::f32::consts::FRAC_1_SQRT_2;
    vec![
        (0.0, 0.0),
        (r, 0.0),
        (-r, 0.0),
        (0.0, r),
        (0.0, -r),
        (d, d),
        (d, -d),
        (-d, d),
        (-d, -d),
    ]
}

/// 合成斜体切变：以基线为轴，越靠上的像素越向右倾（约 12°）。
fn italic_dx(baseline_y: f32, py: f32, italic: bool) -> f32 {
    if italic {
        (baseline_y - py) * 0.2126
    } else {
        0.0
    }
}

/// 把文本绘制到图上：x/y 为基线起点， 逐字形按 advance 推进，\n 换行、\r 忽略。
#[allow(clippy::too_many_arguments)]
fn draw_text_into(
    img: &mut RgbaImage,
    font: &FontRef<'_>,
    size: f32,
    text: &str,
    x: f64,
    y: f64,
    color: Rgba<u8>,
    weight: f32,
    italic: bool,
) -> crate::base::error::Result<()> {
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let start_x = x as f32;
    let mut cx = start_x;
    let mut cy = y as f32;
    let line_height = scaled.height();
    let offsets = style_offsets(size, weight);
    let styled = offsets.len() > 1 || italic;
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
                let px = bounds.min.x + gx as f32;
                let py = bounds.min.y + gy as f32;
                let sx = px + italic_dx(cy, py, italic);
                if styled {
                    for &(ox, oy) in &offsets {
                        blend_glyph_px_frac(img, sx + ox, py + oy, color, cov);
                    }
                } else {
                    blend_glyph_px(
                        img,
                        bounds.min.x as i64 + gx as i64,
                        bounds.min.y as i64 + gy as i64,
                        color,
                        cov,
                    );
                }
            });
        }
        cx += scaled.h_advance(gid);
    }
    Ok(())
}

/// 水平渐变文字：按文本整体宽度把渐变表铺在字上（参考跑马灯渐变文字）。
#[allow(clippy::too_many_arguments)]
fn draw_text_gradient_into(
    img: &mut RgbaImage,
    font: &FontRef<'_>,
    size: f32,
    text: &str,
    x: f64,
    y: f64,
    stops: &[Rgba<u8>],
    weight: f32,
    italic: bool,
) -> crate::base::error::Result<()> {
    let total_w = measure_text(font, size, text)?.0.max(1.0) as f64;
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let start_x = x as f32;
    let mut cx = start_x;
    let mut cy = y as f32;
    let line_height = scaled.height();
    let offsets = style_offsets(size, weight);
    let styled = offsets.len() > 1 || italic;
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
                let px = bounds.min.x as f64 + gx as f64;
                let py = bounds.min.y + gy as f32;
                let sx = px as f32 + italic_dx(cy, py, italic);
                let t = ((sx as f64 - x) / total_w) as f32;
                let col = gradient_at(stops, t);
                if styled {
                    for &(ox, oy) in &offsets {
                        blend_glyph_px_frac(img, sx + ox, py + oy, col, cov);
                    }
                } else {
                    blend_glyph_px(
                        img,
                        bounds.min.x as i64 + gx as i64,
                        bounds.min.y as i64 + gy as i64,
                        col,
                        cov,
                    );
                }
            });
        }
        cx += scaled.h_advance(gid);
    }
    Ok(())
}

/// 测量文本尺寸（宽 x 高，像素）。
fn measure_text(font: &FontRef<'_>, size: f32, text: &str) -> crate::base::error::Result<(f32, f32)> {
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
fn font_ascent(font: &FontRef<'_>, size: f32) -> crate::base::error::Result<f32> {
    Ok(font.as_scaled(PxScale::from(size)).ascent())
}

/// 自动换行文本：逐字形绘制，超出右边界时换行（$画布.文本换行$）。
#[allow(clippy::too_many_arguments)]
fn draw_wrapped_text(
    img: &mut RgbaImage,
    font: &FontRef<'_>,
    size: f32,
    text: &str,
    x: i64,
    y: i64,
    color: Rgba<u8>,
    weight: f32,
    italic: bool,
) -> crate::base::error::Result<()> {
    let scale = PxScale::from(size);
    let scaled = font.as_scaled(scale);
    let max_width = img.width() as i64;
    let line_height = scaled.height().ceil() as i64;
    let ascent = scaled.ascent();
    let offsets = style_offsets(size, weight);
    let styled = offsets.len() > 1 || italic;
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
            let baseline = cy as f32 + ascent;
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x + gx as f32;
                let py = bounds.min.y + gy as f32;
                let sx = px + italic_dx(baseline, py, italic);
                if styled {
                    for &(ox, oy) in &offsets {
                        blend_glyph_px_frac(img, sx + ox, py + oy, color, cov);
                    }
                } else {
                    blend_glyph_px(
                        img,
                        bounds.min.x as i64 + gx as i64,
                        bounds.min.y as i64 + gy as i64,
                        color,
                        cov,
                    );
                }
            });
        }
        cx += advance;
    }
    Ok(())
}

fn make_canvas_class(canvas: Arc<Mutex<Canvas>>) -> Value {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    {
        let cv = canvas.clone();
        m.insert(
            "获取".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let fmt = s_at(d, 1).to_lowercase();
                let g = cv.lock().unwrap();
                if fmt == "gif" {
                    let frames = if g.frames.is_empty() {
                        vec![(g.img.clone(), 10)]
                    } else {
                        g.frames.clone()
                    };
                    let bytes = encode_gif(&frames).map_err(|_| err("null"))?;
                    return Ok(Value::Bytes(Arc::new(bytes)));
                }
                let format = match fmt.as_str() {
                    "jpg" | "jpeg" => ImageFormat::Jpeg,
                    _ => ImageFormat::Png,
                };
                let bytes = encode_bytes(&g.img, format).ok_or_else(|| err("不支持的图片格式"))?;
                Ok(Value::Bytes(Arc::new(bytes)))
            }) as NasFunc,
        );
    }

    // 原始：返回画布像素，前 8 字节为宽、高（小端 u32），之后是 BGRA；
    // 供 $窗口.设置原始图像$ 逐帧刷新，省去 PNG 编解码。
    {
        let cv = canvas.clone();
        m.insert(
            "原始".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let g = cv.lock().unwrap();
                let (w, h) = g.img.dimensions();
                let mut out = vec![0u8; 8 + (w as usize) * (h as usize) * 4];
                out[0..4].copy_from_slice(&w.to_le_bytes());
                out[4..8].copy_from_slice(&h.to_le_bytes());
                for (dst, px) in out[8..]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(g.img.as_raw().as_chunks::<4>().0)
                {
                    dst[0] = px[2];
                    dst[1] = px[1];
                    dst[2] = px[0];
                    dst[3] = px[3];
                }
                Ok(Value::Bytes(Arc::new(out)))
            }) as NasFunc,
        );
    }

    // 测量文本：按当前字体与字号返回 `宽,高`，供上层做对齐 / 移动排版。
    {
        let cv = canvas.clone();
        m.insert(
            "测量文本".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let text = s_at(d, 1);
                let g = cv.lock().unwrap();
                let (pick, _) = pick_font(&g.font, &g.bold_font, g.weight);
                let font = canvas_font(&pick)?;
                let size = if g.size > 0.0 { g.size as f32 } else { 1.0 };
                let (w, h) = measure_text(&font, size, &text)?;
                Ok(Value::Str(format!(
                    "{},{}",
                    w.ceil() as i64,
                    h.ceil() as i64
                )))
            }) as NasFunc,
        );
    }

    // 压入历史：保存当前整幅图像，供上层实现撤销（最多保留 20 步）。
    {
        let cv = canvas.clone();
        m.insert(
            "压入历史".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let snap = g.img.clone();
                if g.history.len() >= 20 {
                    g.history.remove(0);
                }
                g.history.push(snap);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    // 撤销：弹回上一份快照；没有可撤销内容时返回 false。
    {
        let cv = canvas.clone();
        m.insert(
            "撤销".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                match g.history.pop() {
                    Some(img) => {
                        g.img = img;
                        Ok(Value::Bool(true))
                    }
                    None => Ok(Value::Bool(false)),
                }
            }) as NasFunc,
        );
    }

    // 填满：用指定颜色覆盖整幅画布（换底色 / 清空）。
    {
        let cv = canvas.clone();
        m.insert(
            "填满".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let color = parse_color(d.inputs.get(1)).unwrap_or_else(|| g.brush());
                let raw = g.img.as_mut();
                if color[0] == 0 && color[1] == 0 && color[2] == 0 && color[3] == 0 {
                    raw.fill(0);
                } else if color[0] == color[1] && color[1] == color[2] && color[2] == color[3] {
                    raw.fill(color[0]);
                } else {
                    for px in raw.as_chunks_mut::<4>().0.iter_mut() {
                        px.copy_from_slice(&color.0);
                    }
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "旋转".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "圆角".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(2)).unwrap_or_else(|| g.brush());
                if let Some(Value::Str(s)) = d.inputs.get(1) {
                    if s.contains(',') {
                        let (w, h) = (g.img.width() as f64, g.img.height() as f64);
                        let radii = parse_radii(d.inputs.get(1), w, h).map(|r| r as i64);
                        g.img = apply_round_corners4(&g.img, radii, c);
                        return Ok(Value::Null);
                    }
                }
                let radius = i_at(d, 1);
                if radius <= 0 {
                    return Ok(Value::Null);
                }
                g.img = apply_round_corners(&g.img, radius, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "灰度".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                grayscale(&mut g.img);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "全图马赛克".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "字体".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let name = s_at(d, 1);
                if is_yahei_alias(&name) {
                    if let Some((reg, bold)) = system_yahei() {
                        let mut g = cv.lock().unwrap();
                        g.font = Some(reg);
                        g.bold_font = bold;
                        return Ok(Value::Null);
                    }
                    // 非 Windows / 缺少微软雅黑：保持当前内置字体，字重由合成加粗兜底。
                    return Ok(Value::Null);
                }
                let bytes = load_font_by_name(&name)?;
                let mut g = cv.lock().unwrap();
                g.font = Some(Arc::from(bytes));
                g.bold_font = None;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "大小".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let size = f_at(d, 1);
                if size <= 0.0 {
                    return Err(err("线条宽度必须大于0"));
                }
                cv.lock().unwrap().size = size;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "字重".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let w = match d.inputs.get(1) {
                    Some(Value::Str(s)) => match s.trim().to_ascii_lowercase().as_str() {
                        "normal" | "常规" => 400.0,
                        "bold" | "粗体" => 700.0,
                        _ => s.trim().parse::<f32>().unwrap_or(400.0),
                    },
                    other => v_float(other).unwrap_or(400.0) as f32,
                };
                cv.lock().unwrap().weight = w.clamp(100.0, 900.0);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "粗体".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let on = v_bool(d.inputs.get(1)).unwrap_or(true);
                let mut g = cv.lock().unwrap();
                g.weight = if on { 700.0 } else { 400.0 };
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "斜体".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let on = v_bool(d.inputs.get(1)).unwrap_or(false);
                cv.lock().unwrap().italic = on;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "设置颜色".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "文本".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let x = f_at(d, 1).trunc();
                let y = f_at(d, 2).trunc();
                let text = s_at(d, 3);
                let rotate = v_float(d.inputs.get(4)).unwrap_or(0.0);
                let mut g = cv.lock().unwrap();
                let grad = parse_gradient(d.inputs.get(5));
                let color = grad
                    .as_ref()
                    .map(|s| s[0])
                    .or_else(|| parse_color(d.inputs.get(5)))
                    .unwrap_or_else(|| g.brush());
                let stroke = parse_color(d.inputs.get(6));
                let stroke_width = v_float(d.inputs.get(7)).unwrap_or(2.0);
                let (pick, weight) = pick_font(&g.font, &g.bold_font, g.weight);
                let font = canvas_font(&pick)?;
                let size = if g.size > 0.0 { g.size as f32 } else { 1.0 };
                let italic = g.italic;
                if rotate == 0.0 {
                    if stroke.is_none() {
                        if let Some(stops) = &grad {
                            draw_text_gradient_into(
                                &mut g.img, &font, size, &text, x, y, stops, weight, italic,
                            )?;
                            return Ok(Value::Null);
                        }
                    }
                    if let Some(sc) = stroke {
                        for dx in [-1i64, 0, 1] {
                            for dy in [-1i64, 0, 1] {
                                if dx == 0 && dy == 0 {
                                    continue;
                                }
                                draw_text_into(
                                    &mut g.img,
                                    &font,
                                    size,
                                    &text,
                                    x + dx as f64 * stroke_width,
                                    y + dy as f64 * stroke_width,
                                    sc,
                                    weight,
                                    italic,
                                )?;
                            }
                        }
                    }
                    draw_text_into(&mut g.img, &font, size, &text, x, y, color, weight, italic)?;
                } else {
                    let (tw, th) = measure_text(&font, size, &text)?;
                    let ascent = font_ascent(&font, size)?;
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
                                    &font,
                                    size,
                                    &text,
                                    pad + dx as f64 * stroke_width,
                                    pad + ascent as f64 + dy as f64 * stroke_width,
                                    sc,
                                    weight,
                                    italic,
                                )?;
                            }
                        }
                    }
                    draw_text_into(
                        &mut layer,
                        &font,
                        size,
                        &text,
                        pad,
                        pad + ascent as f64,
                        color,
                        weight,
                        italic,
                    )?;
                    let rotated = rotate_rgba(&layer, rotate, Rgba([0, 0, 0, 0]));
                    overlay_rgba(&mut g.img, &rotated, x as i64, y as i64, 1.0);
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "文本换行".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let x = f_at(d, 1).trunc() as i64;
                let y = f_at(d, 2).trunc() as i64;
                let text = s_at(d, 3);
                let mut g = cv.lock().unwrap();
                let color = parse_color(d.inputs.get(4)).unwrap_or_else(|| g.brush());
                let (pick, weight) = pick_font(&g.font, &g.bold_font, g.weight);
                let font = canvas_font(&pick)?;
                let size = if g.size > 0.0 { g.size as f32 } else { 1.0 };
                let italic = g.italic;
                draw_wrapped_text(&mut g.img, &font, size, &text, x, y, color, weight, italic)?;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "点".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let x = f_at(d, 1) as i64;
                let y = f_at(d, 2) as i64;
                let c = parse_color(d.inputs.get(3)).unwrap_or_else(|| g.brush());
                set_px(&mut g.img, x, y, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "线".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "喷漆".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "波浪".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "油漆桶".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let c = parse_color(d.inputs.get(3));
                let (x, y) = (f_at(d, 1) as i64, f_at(d, 2) as i64);
                let mut g = cv.lock().unwrap();
                let fill = c.unwrap_or_else(|| g.brush());
                flood_fill(&mut g.img, x, y, fill)?;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    for (name, stroke) in [("方形", false), ("方形描边", true)] {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (f_at(d, 1), f_at(d, 2));
                let (w, h) = (f_at(d, 3), f_at(d, 4));
                let radii = parse_radii(d.inputs.get(5), w, h);
                if !stroke {
                    if let Some(stops) = parse_gradient(d.inputs.get(6)) {
                        draw_rounded_rect_gradient(&mut g.img, x, y, w, h, radii, &stops);
                        return Ok(Value::Null);
                    }
                }
                let c = parse_color(d.inputs.get(6)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                draw_rounded_rect(&mut g.img, x, y, w, h, radii, c, stroke, lw);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    for (name, stroke) in [("椭圆", false), ("椭圆描边", true)] {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "圆形".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "圆形描边".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    for (name, stroke, min_pts) in [("多边形", false, 3usize), ("多边形描边", true, 2usize)]
    {
        let cv = canvas.clone();
        m.insert(
            name.into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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
                // 点也支持一次性传 JSON 数组 [[x,y],...]（$画布.多边形 点数组 颜色$）。
                let mut from_json = false;
                if num_args == 1 {
                    let first = s_at(d, 1);
                    let text = first.trim();
                    if text.starts_with('[') {
                        from_json = true;
                        if let Ok(Json::Array(items)) = serde_json::from_str::<Json>(text) {
                            for item in items {
                                if let Json::Array(pair) = item {
                                    if let (Some(x), Some(y)) = (
                                        pair.first().and_then(Json::as_f64),
                                        pair.get(1).and_then(Json::as_f64),
                                    ) {
                                        points.push((x, y));
                                    }
                                }
                            }
                        }
                    }
                }
                if !from_json {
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

    {
        let cv = canvas.clone();
        m.insert(
            "图片".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let src_v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
                let h_req = v_float(d.inputs.get(2)).filter(|v| *v > 0.0);
                let w_req = v_float(d.inputs.get(3)).filter(|v| *v > 0.0);
                let rot = v_float(d.inputs.get(4)).unwrap_or(0.0);
                let radius = v_int(d.inputs.get(8)).unwrap_or(0);
                let xf = f_at(d, 5);
                let yf = f_at(d, 6);
                let x = xf.floor() as i64;
                let y = yf.floor() as i64;
                let subpixel = (xf - x as f64).abs() > 1e-9 || (yf - y as f64).abs() > 1e-9;
                let alpha = v_float(d.inputs.get(7)).unwrap_or(1.0);
                // 画布来源且无需旋转 / 圆角：直接借用源图叠加（支持浮点缩放 / 亚像素位移，免克隆与逐帧重采样）
                if rot == 0.0 && radius <= 0 {
                    if let Some(src_canvas) = canvas_from_value(&src_v) {
                        if !Arc::ptr_eq(&src_canvas, &cv) {
                            let sg = src_canvas.lock().unwrap();
                            let (ow, oh) = (sg.img.width() as i64, sg.img.height() as i64);
                            let h = h_req.unwrap_or(oh as f64);
                            let w = w_req.unwrap_or(ow as f64);
                            let same_size = (w - ow as f64).abs() < 1e-9
                                && (h - oh as f64).abs() < 1e-9;
                            let mut g = cv.lock().unwrap();
                            if same_size && !subpixel {
                                overlay_rgba(&mut g.img, &sg.img, x, y, alpha);
                            } else {
                                overlay_rgba_scaled(&mut g.img, &sg.img, xf, yf, w, h, alpha);
                            }
                            return Ok(Value::Null);
                        }
                    }
                }
                let mut src = resolve_rgba(d, &src_v)?;
                let (ow, oh) = (src.width() as i64, src.height() as i64);
                let h_f = h_req.unwrap_or(oh as f64);
                let w_f = w_req.unwrap_or(ow as f64);
                let riw = (w_f.round() as i64).max(1);
                let rih = (h_f.round() as i64).max(1);
                // 目标尺寸与源图一致时跳过重采样；运行时缩放用双线性，避免逐帧 Lanczos3 卡顿。
                if riw != ow || rih != oh {
                    src = image::imageops::resize(&src, riw as u32, rih as u32, FilterType::Triangle);
                }
                if rot != 0.0 {
                    src = rotate_rgba(&src, rot, Rgba([0, 0, 0, 0]));
                }
                if radius > 0 {
                    src = apply_round_corners(&src, radius, Rgba([0, 0, 0, 0]));
                }
                let (sw, sh) = (src.width() as i64, src.height() as i64);
                let mut g = cv.lock().unwrap();
                if !subpixel && sw == ow && sh == oh && sw == riw && sh == rih {
                    overlay_rgba(&mut g.img, &src, x, y, alpha);
                } else {
                    overlay_rgba_scaled(&mut g.img, &src, xf, yf, sw as f64, sh as f64, alpha);
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "圆弧".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "随机点".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "随机线条".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "高斯模糊".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "马赛克".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "取像素".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "设像素".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let (x, y) = (i_at(d, 1), i_at(d, 2));
                let c = parse_color(d.inputs.get(3)).unwrap_or_else(|| g.brush());
                set_px(&mut g.img, x, y, c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "渐变着色".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let stops = parse_gradient(d.inputs.get(1)).ok_or_else(|| err("渐变颜色格式不对"))?;
                let phase = v_float(d.inputs.get(2)).unwrap_or(0.0) as f32;
                let mut g = cv.lock().unwrap();
                let w = g.img.width() as f32;
                if w <= 0.0 {
                    return Ok(Value::Null);
                }
                for (x, _y, px) in g.img.enumerate_pixels_mut() {
                    if px[3] == 0 {
                        continue;
                    }
                    let t = (phase + (x as f32 + 0.5) / w * 0.5).rem_euclid(1.0);
                    let col = gradient_at(&stops, t);
                    px[0] = col[0];
                    px[1] = col[1];
                    px[2] = col[2];
                }
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "裁剪".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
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

    {
        let cv = canvas.clone();
        m.insert(
            "水平翻转".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                image::imageops::flip_horizontal_in_place(&mut g.img);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "尺寸".into(),
            Arc::new(move |_d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let g = cv.lock().unwrap();
                Ok(Value::Str(format!("{},{}", g.img.width(), g.img.height())))
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "虚线".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(7)).unwrap_or_else(|| g.brush());
                let lw = g.size as i64;
                draw_dashed_line(
                    &mut g.img,
                    i_at(d, 1),
                    i_at(d, 2),
                    i_at(d, 3),
                    i_at(d, 4),
                    i_at(d, 5),
                    i_at(d, 6),
                    lw,
                    c,
                );
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "二维码".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let text = s_at(d, 1);
                let mut g = cv.lock().unwrap();
                crate::builtins::qr::draw_qr(&mut g.img, &text)?;
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "插图".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let delay = i_at(d, 1) as i32;
                let src = match d.inputs.get(2) {
                    Some(v) => Some(resolve_rgba(d, v)?),
                    None => None,
                };
                let mut g = cv.lock().unwrap();
                let frame = match src {
                    Some(img) => resize_rgba(&img, g.img.width(), g.img.height()),
                    None => g.img.clone(),
                };
                g.frames.push((frame, delay));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "圆形裁剪".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                let c = parse_color(d.inputs.get(2)).unwrap_or_else(|| g.brush());
                clear_circle(&mut g.img, i_at(d, 1), c);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    {
        let cv = canvas.clone();
        m.insert(
            "伽马值".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                adjust_gamma(&mut g.img, f_at(d, 1));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }
    {
        let cv = canvas.clone();
        m.insert(
            "模糊".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                g.img = image::imageops::blur(&g.img, f_at(d, 1) as f32);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }
    {
        let cv = canvas.clone();
        m.insert(
            "锐化".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                g.img = image::imageops::unsharpen(&g.img, f_at(d, 1) as f32, 0);
                Ok(Value::Null)
            }) as NasFunc,
        );
    }
    {
        let cv = canvas.clone();
        m.insert(
            "对比度".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                adjust_contrast(&mut g.img, f_at(d, 1));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }
    {
        let cv = canvas.clone();
        m.insert(
            "亮度".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                adjust_brightness(&mut g.img, f_at(d, 1));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }
    {
        let cv = canvas.clone();
        m.insert(
            "饱和度".into(),
            Arc::new(move |d: &mut DicInputs| -> crate::base::error::Result<Value> {
                let mut g = cv.lock().unwrap();
                adjust_saturation(&mut g.img, f_at(d, 1));
                Ok(Value::Null)
            }) as NasFunc,
        );
    }

    for name in [
        "文本",
        "文本换行",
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
        "虚线",
        "二维码",
    ] {
        if let Some(f) = m.get(name).cloned() {
            m.insert(format!("绘制{}", name), f.clone());
        }
    }

    let local = Val::arc();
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
        Some(Value::Number(n)) => radii = [crate::runtime::core::value::number::to_f64(n); 4],
        Some(Value::Str(s)) if !s.is_empty() => {
            let parts: Vec<&str> = s.split(',').map(|p| p.trim()).collect();
            if parts.len() == 1 {
                radii = [parts[0].parse::<f64>().unwrap_or(0.0); 4];
            } else {
                for (i, part) in parts.iter().take(4).enumerate() {
                    radii[i] = part.parse::<f64>().unwrap_or(0.0);
                }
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

fn rounded_rect_points(x: f64, y: f64, w: f64, h: f64, radii: [f64; 4]) -> Vec<(f64, f64)> {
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
    pts
}

#[allow(clippy::too_many_arguments)]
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
    let pts = rounded_rect_points(x, y, w, h, radii);
    if stroke {
        draw_polygon(img, &pts, c, true, lw);
    } else {
        fill_polygon(img, &pts, c);
    }
}

/// 圆角矩形水平渐变填充（参考泡泡模块的渐变底色块）。
fn draw_rounded_rect_gradient(
    img: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radii: [f64; 4],
    stops: &[Rgba<u8>],
) {
    let pts = rounded_rect_points(x, y, w, h, radii);
    fill_polygon_gradient(img, &pts, x, x + w, stops);
}

#[allow(clippy::too_many_arguments)]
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

#[allow(clippy::too_many_arguments)]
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

fn draw_polygon(img: &mut RgbaImage, pts: &[(f64, f64)], c: Rgba<u8>, stroke: bool, lw: i64) {
    if !stroke {
        fill_polygon(img, pts, c);
        return;
    }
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
    fill_polygon_with(img, pts, |_, _| c);
}

fn fill_polygon_gradient(
    img: &mut RgbaImage,
    pts: &[(f64, f64)],
    x0: f64,
    x1: f64,
    stops: &[Rgba<u8>],
) {
    let span = (x1 - x0).max(1e-6);
    fill_polygon_with(img, pts, |x, _| gradient_at(stops, ((x as f64 + 0.5 - x0) / span) as f32));
}

fn fill_polygon_with(
    img: &mut RgbaImage,
    pts: &[(f64, f64)],
    color_at: impl Fn(i64, i64) -> Rgba<u8>,
) {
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
                set_px(img, x, y, color_at(x, y));
            }
            i += 2;
        }
    }
}

/// 内置函数「创建画布」实现。
pub(crate) fn create_canvas(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let p1 = v_int(d.inputs.get(1));
    let p2 = v_int(d.inputs.get(2));
    let img = if let (Some(a), Some(b)) = (p1, p2) {
        if a > 0 && b > 0 {
            let bg = parse_color(d.inputs.get(3)).unwrap_or(Rgba([0, 0, 0, 255]));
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
        let resized = resize_rgba(&src, w as u32, h as u32);
        let bg = parse_color(d.inputs.get(4)).unwrap_or(Rgba([0, 0, 0, 0]));
        let mut base = RgbaImage::from_pixel(w as u32, h as u32, bg);
        image::imageops::overlay(&mut base, &resized, 0, 0);
        base
    };
    Ok(make_canvas_class(Arc::new(Mutex::new(Canvas::new(img)))))
}

/// 内置函数「获取画笔颜色」实现。
pub(crate) fn get_brush_color(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「写图片」实现。
pub(crate) fn write_image(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = s_at(d, 1);
    let data = s_at(d, 2);
    let bytes = std::fs::read(&path).map_err(|e| err(format!("打开图片失败: {}", e)))?;
    let img = decode_bytes(&bytes).ok_or_else(|| err("无法打开或解码图片文件"))?;
    let stego =
        stego_embed(img, data.as_bytes()).ok_or_else(|| err("图片太小，写不下隐藏数据"))?;
    let png = encode_bytes(&stego, ImageFormat::Png).ok_or_else(|| err("PNG 编码失败"))?;
    Ok(Value::Bytes(Arc::new(png)))
}

/// 内置函数「读图片」实现。
pub(crate) fn read_image(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「GIF拆帧」实现。
pub(crate) fn gif_split_frames(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let v = d.inputs.get(1).cloned().unwrap_or(Value::Null);
    let bytes = resolve_bytes(d, &v)?;
    let json = split_gif(&bytes)?;
    Ok(Value::Str(json))
}

/// 内置函数「图片相似度」实现。
pub(crate) fn image_similarity(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
    Ok(Value::number(similarity))
}

/// 内置函数「图片最多颜色」实现。
pub(crate) fn image_dominant_color(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

/// 内置函数「图片平均颜色」实现。
pub(crate) fn image_average_color(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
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
}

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

fn resolve_bytes(d: &DicInputs, v: &Value) -> crate::base::error::Result<Vec<u8>> {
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

fn split_gif(bytes: &[u8]) -> crate::base::error::Result<String> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|_| err("解码图像失败"))?;
    let (w, h) = decoder.dimensions();
    let frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|_| err("解码图像失败"))?;
    if frames.is_empty() {
        return Ok("[]".to_string());
    }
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
    let mut cos_t = vec![0f64; n * n];
    for k in 0..n {
        for i in 0..n {
            cos_t[k * n + i] =
                (std::f64::consts::PI * (i as f64 + 0.5) * k as f64 / n as f64).cos();
        }
    }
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

fn encode_gif(frames: &[(RgbaImage, i32)]) -> crate::base::error::Result<Vec<u8>> {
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

#[allow(clippy::too_many_arguments)]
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

    /// 词库字面量参数全是字符串：v_int/v_float 必须按整数/浮点解析， 否则画布类方法的数值参数会全部退化成 0（$创建画布 4 4$/$设置颜色 255 0 0$ 失效）。
    #[test]
    fn string_number_params_are_parsed() {
        assert_eq!(v_int(Some(&Value::Str("255".into()))), Some(255));
        assert_eq!(v_int(Some(&Value::Str("-3".into()))), Some(-3));
        assert_eq!(v_int(Some(&Value::Str("abc".into()))), None);
        assert_eq!(v_float(Some(&Value::Str("2.5".into()))), Some(2.5));
    }

    /// 画布薄内核原语：取像素/设像素/裁剪/尺寸，以及从词库传入数值参数的可用性。
    #[test]
    fn canvas_kernel_primitives() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let d = NebulaDic::from_text(
            "t.n",
            concat!(
                "\n[f]main\n",
                "$获取画笔颜色 255 0 0$|$获取画笔颜色 #123456$|\n",
                "c:$创建画布 4 4$\n",
                "_:$c.设置颜色 #FF0000$\n",
                "_:$c.设像素 1 0$\n",
                "$c.取像素 0 0$|$c.取像素 1 0$|$c.取像素 9 9$|$c.尺寸$|\n",
                "_:$c.裁剪 1 1 10 10$\n",
                "$c.尺寸$|$c.取像素 0 0$\n",
            ),
        );
        assert_eq!(
            dic_run(&d, "main"),
            "#FF0000|#123456|#000000|#FF0000||4,4|3,3|#000000"
        );
    }

    /// 裁剪越界/非法参数报错。
    #[test]
    fn canvas_crop_validation() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let bad = NebulaDic::from_text("t.n", "\n[f]main\nc:$创建画布 4 4$\n$c.裁剪 9 9 2 2$\n");
        assert!(dic_run(&bad, "main").contains("裁剪区域超出画布"));
        let bad2 = NebulaDic::from_text("t.n", "\n[f]main\nc:$创建画布 4 4$\n$c.裁剪 0 0 0 2$\n");
        assert!(dic_run(&bad2, "main").contains("裁剪参数不对"));
    }

    /// 画布历史：压入快照后填满，撤销应恢复原图像。
    #[test]
    fn canvas_history_undo_restores_pixels() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let d = NebulaDic::from_text(
            "t.n",
            "\n[f]main\nc:$创建画布 4 4 #ffffff$\n$c.压入历史$\n$c.填满 #ff0000$\n好:$c.撤销$\n%好%|$c.取像素 0 0$\n",
        );
        let out = dic_run(&d, "main");
        assert!(out.starts_with("true|"), "撤销应返回 true：{out}");
        assert!(out.contains("#FFFFFF"), "撤销后应恢复白色像素：{out}");
    }

    /// 测量文本：按当前字号返回正的宽高。
    #[test]
    fn canvas_measure_text_returns_size() {
        use crate::{dic_run, init, NebulaDic};
        init();
        let d = NebulaDic::from_text(
            "t.n",
            "\n[f]main\nc:$创建画布 100 50 #ffffff$\n$c.大小 16$\n尺:$c.测量文本 Ag$\n%尺%\n",
        );
        let out = dic_run(&d, "main");
        let (w, h) = out.split_once(',').expect("测量文本应返回 宽,高");
        assert!(w.parse::<i64>().unwrap() > 0, "文本宽度应大于 0：{out}");
        assert!(h.parse::<i64>().unwrap() > 0, "文本高度应大于 0：{out}");
    }

    /// 读取并解析引擎内置字体（单元测试专用）。
    fn test_font() -> Option<FontRef<'static>> {
        bundled_font("font.ttf").and_then(|b| FontRef::try_from_slice(b).ok())
    }

    #[test]
    fn canvas_text_draws_glyphs() {
        let Some(font) = test_font() else {
            eprintln!("跳过：未找到引擎内置字体");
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
            400.0,
            false,
        )
        .expect("画布文本绘制应成功");
        let changed = img
            .pixels()
            .filter(|p| p[0] != 255 || p[1] != 255 || p[2] != 255)
            .count();
        assert!(changed > 0, "画布文本应至少绘制出若干像素");
    }

    #[test]
    fn rounded_rect_single_string_radius_rounds_all_corners() {
        let mut img = RgbaImage::from_pixel(20, 12, Rgba([0, 0, 0, 0]));
        let radii = parse_radii(Some(&Value::Str("4".into())), 20.0, 12.0);
        assert_eq!(radii, [4.0; 4]);
        draw_rounded_rect(
            &mut img,
            0.0,
            0.0,
            20.0,
            12.0,
            radii,
            Rgba([0, 255, 0, 255]),
            false,
            1,
        );
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        assert_eq!(img.get_pixel(19, 0)[3], 0);
        assert_eq!(img.get_pixel(0, 11)[3], 0);
        assert_eq!(img.get_pixel(19, 11)[3], 0);
        assert!(img.get_pixel(10, 6)[3] > 0);
    }

    /// 画布图片字节直接输出：文本信封 ±img=…± 解开后应是真实的 8×8 PNG。
    #[test]
    fn canvas_bytes_output_become_img_marker() {
        use crate::{dic_run, init, NebulaDic};
        use base64::Engine as _;
        init();
        let d = NebulaDic::from_text(
            "t.n",
            "\n[f]main\n画布:$创建画布 8 8$\n$画布.绘制方形 0 0 4 4 0 #ff0000$\n图:$画布.获取 png$\n%图%\n",
        );
        let out = dic_run(&d, "main");
        let b64 = out
            .strip_prefix("±img=")
            .and_then(|s| s.strip_suffix('±'))
            .expect("应输出 ±img=…± 文本信封");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("图片 base64 解码失败");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "解码结果不是 PNG");
        assert_eq!(
            u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
            8,
            "PNG 宽度应为 8"
        );
        assert_eq!(
            u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
            8,
            "PNG 高度应为 8"
        );
    }

    /// 图片格式转换：PNG / JPG / ICO 目标格式与高宽参数（高在前、宽在后）。
    #[test]
    fn image_convert_formats_and_size() {
        let img = RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 255]));
        let src = Value::Bytes(Arc::new(encode_bytes(&img, ImageFormat::Png).unwrap()));

        let Value::Bytes(p) = convert_image(&src, ConvertFormat::Png, 0, 0).unwrap() else {
            panic!("转PNG 应返回字节");
        };
        assert_eq!(
            decode_bytes(&p).unwrap().dimensions(),
            (4, 2),
            "默认保持原尺寸"
        );

        let Value::Bytes(p) = convert_image(&src, ConvertFormat::Png, 8, 6).unwrap() else {
            panic!("转PNG 应返回字节");
        };
        assert_eq!(
            decode_bytes(&p).unwrap().dimensions(),
            (6, 8),
            "应按高8宽6缩放"
        );

        let Value::Bytes(j) = convert_image(&src, ConvertFormat::Jpeg, 0, 0).unwrap() else {
            panic!("转JPG 应返回字节");
        };
        assert!(j.starts_with(b"\xff\xd8\xff"), "JPG 魔数不对");

        let Value::Bytes(i) = convert_image(&src, ConvertFormat::Ico, 0, 0).unwrap() else {
            panic!("转ICO 应返回字节");
        };
        assert_eq!(&i[..6], &[0, 0, 1, 0, 1, 0], "ICO 头不对");
        assert_eq!((i[6], i[7]), (4, 2), "ICO 宽高不对");

        let big = RgbaImage::from_pixel(512, 128, Rgba([0, 0, 0, 255]));
        let big_src = Value::Bytes(Arc::new(encode_bytes(&big, ImageFormat::Png).unwrap()));
        let Value::Bytes(bi) = convert_image(&big_src, ConvertFormat::Ico, 0, 0).unwrap() else {
            panic!("转ICO 应返回字节");
        };
        assert_eq!(
            (bi[6], bi[7]),
            (0, 64),
            "512x128 应缩为 256x64（宽 256 记 0）"
        );
    }

    /// 画布上原先由独立 JSON 绘图引擎完成的能力：二维码、GIF 帧、四角圆角、圆形裁剪。
    #[test]
    fn canvas_json_drawing_capabilities() {
        let mut img = RgbaImage::from_pixel(40, 40, Rgba([255, 255, 255, 255]));
        crate::builtins::qr::draw_qr(&mut img, "hello").expect("二维码应可生成");
        assert_eq!(img.get_pixel(0, 0)[0], 0, "二维码左上角应为深色模块");

        let gif = encode_gif(&[(img.clone(), 10)]).expect("单帧 GIF 应可编码");
        assert!(gif.starts_with(b"GIF8"), "GIF 魔数不对");

        let rounded = apply_round_corners4(&img, [10, 0, 0, 10], Rgba([0, 0, 0, 0]));
        assert_eq!(rounded.get_pixel(0, 0)[3], 0, "左上角应被裁掉");
        assert_eq!(rounded.get_pixel(39, 0)[3], 255, "右上角不应被裁掉");

        let mut circle = RgbaImage::from_pixel(41, 41, Rgba([1, 2, 3, 255]));
        clear_circle(&mut circle, 5, Rgba([0, 0, 0, 255]));
        assert_eq!(circle.get_pixel(0, 0), &Rgba([0, 0, 0, 255]));
        assert_eq!(circle.get_pixel(20, 20), &Rgba([1, 2, 3, 255]));
    }
}
