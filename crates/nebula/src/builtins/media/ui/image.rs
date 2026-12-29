//! 图片解码与远程图片异步缓存。
//!
//! - 本地文件、`file://`、`data:image/...;base64,...` 同步解码为 BGRA；
//! - `http(s)://` 交给后台线程下载解码，缓存完成后通过 `generation()` 通知窗口刷新。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::model::ImageData;

/// 加载引擎内置字体（用于原生窗口自绘文字）。
pub(crate) fn load_bundled_font() -> Option<ab_glyph::FontRef<'static>> {
    static CACHE: std::sync::OnceLock<Option<ab_glyph::FontRef<'static>>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                // 优先使用首次启动释放到数据目录 lib/font.ttf 的文件，缺失时回退内嵌压缩字体。
                let base = crate::base::paths::app_dir_path();
                let released = std::fs::read(
                    base.join(crate::base::paths::LIB_DIR_NAME).join("font.ttf"),
                )
                .ok()
                .map(|b| Box::leak(b.into_boxed_slice()) as &'static [u8]);
                let bytes: &'static [u8] = match released {
                    Some(b) => b,
                    None => crate::bundled_font("font.ttf")?,
                };
                ab_glyph::FontRef::try_from_slice(bytes).ok()
            }
            #[cfg(target_arch = "wasm32")]
            {
                None
            }
        })
        .clone()
}

/// 解码后的 BGRA 图片数据。
pub(crate) fn decode_image_bytes(bytes: &[u8]) -> Option<Arc<ImageData>> {
    if bytes.len() > 24 * 1024 * 1024 {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 24_000_000 {
        return None;
    }
    let mut bgra = img.into_raw();
    for px in bgra.as_chunks_mut::<4>().0.iter_mut() {
        px.swap(0, 2);
    }
    Some(Arc::new(ImageData {
        width: w,
        height: h,
        bgra,
    }))
}

/// 解析图片地址并同步解码（本地 / file:// / data URL）；远程地址返回 None。
pub(crate) fn decode_image(src: &str) -> Option<Arc<ImageData>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    let bytes = if let Some(rest) = src.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(',')?;
        if !meta.contains(";base64") {
            return None;
        }
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .ok()?
    } else if src.starts_with("http://") || src.starts_with("https://") {
        return None;
    } else {
        let path = src.strip_prefix("file://").unwrap_or(src);
        std::fs::read(path).ok()?
    };
    decode_image_bytes(&bytes)
}

/// 解析原始像素：前 8 字节宽 / 高（小端 u32），之后是 BGRA 字节。
///
/// 与 `$画布.原始$` 对应，供 `$窗口.设置原始图像$` 逐帧刷新，不经过图片编解码。
pub(crate) fn raw_image_data(bytes: &[u8]) -> Option<Arc<ImageData>> {
    if bytes.len() < 8 {
        return None;
    }
    let width = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 24_000_000 {
        return None;
    }
    let need = 8 + width as usize * height as usize * 4;
    if bytes.len() != need {
        return None;
    }
    Some(Arc::new(ImageData {
        width,
        height,
        bgra: bytes[8..].to_vec(),
    }))
}

enum CacheEntry {
    Pending,
    Ready(Option<Arc<ImageData>>),
}

static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
static GENERATION: AtomicU64 = AtomicU64::new(1);

fn cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 资源缓存版本号：远程图片加载完成时递增，窗口循环据此重建布局。
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// 统一图片解析入口：本地 / data 同步返回；远程地址命中缓存或触发后台下载。
pub(crate) fn resolve_image(src: &str) -> Option<Arc<ImageData>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    if !(src.starts_with("http://") || src.starts_with("https://")) {
        return decode_image(src);
    }
    let mut map = cache().lock().unwrap();
    match map.get(src) {
        Some(CacheEntry::Ready(data)) => return data.clone(),
        Some(CacheEntry::Pending) => return None,
        None => {}
    }
    map.insert(src.to_string(), CacheEntry::Pending);
    drop(map);
    let url = src.to_string();
    let _ = std::thread::Builder::new()
        .name("nebula-ui-image".to_string())
        .spawn(move || {
            let data = fetch_remote_image(&url);
            cache()
                .lock()
                .unwrap()
                .insert(url, CacheEntry::Ready(data));
            GENERATION.fetch_add(1, Ordering::Relaxed);
        });
    None
}

#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
fn fetch_remote_image(url: &str) -> Option<Arc<ImageData>> {
    let agent = crate::builtins::net::download_agent(url, 8).ok()?;
    let resp = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    use std::io::Read as _;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = reader.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > 12 * 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    decode_image_bytes(&bytes)
}

#[cfg(any(target_arch = "wasm32", not(feature = "http-client")))]
fn fetch_remote_image(_url: &str) -> Option<Arc<ImageData>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_data_url_and_raw_image() {
        let data = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let img = decode_image(data).expect("png");
        assert_eq!((img.width, img.height), (1, 1));
        let mut raw = Vec::new();
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&[1, 2, 3, 255, 4, 5, 6, 255]);
        let img = raw_image_data(&raw).expect("raw");
        assert_eq!(img.bgra, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn resolve_local_data_url() {
        let data = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        assert!(resolve_image(data).is_some());
        assert!(resolve_image("").is_none());
    }
}
