//! 程序信息：一次返回路径、名称、类型、大小、修改时间、可执行标记与图标原始字节。
//!
//! Windows 走 Shell 图标接口（exe / lnk / 文档都能取到）；macOS 解析 `.app` 的 `.icns`；
//! Linux 解析 `.desktop` 的 `Icon=` 并到常见图标目录查找。图标按路径与修改时间缓存。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use indexmap::IndexMap;

use crate::base::error::Result;
use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

pub fn register() {
    reg("程序信息", 1, false, program_info);
}

/// 程序信息：返回映射对象；`icon` 是图标原始字节；文件不存在时 exists=false、icon 为空字节。
fn program_info(d: &mut DicInputs) -> Result<Value> {
    let raw = d.inputs.string(1);
    if raw.trim().is_empty() {
        return Err(err("程序信息：路径不能为空"));
    }
    let path = resolve_path(d, &raw);
    let md = std::fs::metadata(&path).ok();
    let exists = md.is_some();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let executable = md
        .as_ref()
        .map(|m| is_executable(&path, m, &ext))
        .unwrap_or(false);
    let bytes = if exists {
        cached_icon(&path)
    } else {
        Vec::new()
    };
    let icon_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        "svg"
    } else {
        ""
    };

    let mut map = IndexMap::new();
    map.insert(
        "path".to_string(),
        Value::Str(path.to_string_lossy().into_owned()),
    );
    map.insert("name".to_string(), Value::Str(name));
    map.insert("exists".to_string(), Value::Bool(exists));
    map.insert("dir".to_string(), Value::Bool(is_dir));
    map.insert("size".to_string(), Value::number(size as f64));
    map.insert("mtime".to_string(), Value::number(mtime as f64));
    map.insert("ext".to_string(), Value::Str(ext));
    map.insert("executable".to_string(), Value::Bool(executable));
    map.insert("icon".to_string(), Value::Bytes(Arc::new(bytes)));
    map.insert("icon_type".to_string(), Value::Str(icon_type.to_string()));
    Ok(Value::map(map))
}

/// 判断文件是否可直接执行：Windows 按常见可执行后缀；Unix 看执行权限位；.app 目录视为可执行。
fn is_executable(path: &Path, md: &std::fs::Metadata, ext: &str) -> bool {
    if md.is_dir() {
        return ext == "app";
    }
    #[cfg(windows)]
    {
        let _ = path;
        matches!(
            ext,
            "exe" | "com" | "bat" | "cmd" | "lnk" | "msi" | "ps1" | "vbs" | "appref-ms"
        )
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = path;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (path, md, ext);
        false
    }
}

/// 路径解析：支持 `@/`、环境变量展开，相对路径按数据目录解析，找不到回退程序目录。
fn resolve_path(d: &DicInputs, raw: &str) -> PathBuf {
    let expanded = crate::builtins::at_path(d, raw).unwrap_or_else(|| raw.to_string());
    let s = crate::base::util::expand_env_path(&expanded);
    if s.is_empty() {
        return crate::base::paths::app_dir_path();
    }
    let p = crate::base::paths::resolve_app_path(&s);
    if p.exists() || Path::new(&s).is_absolute() {
        return p;
    }
    let alt = crate::base::paths::program_dir_path().join(&s);
    if alt.exists() {
        return alt;
    }
    p
}

#[allow(clippy::type_complexity)]
static CACHE: OnceLock<Mutex<HashMap<String, (Option<SystemTime>, Vec<u8>)>>> = OnceLock::new();

/// 按路径与修改时间缓存图标原始字节，避免面板每次刷新都重复提取。
fn cached_icon(path: &Path) -> Vec<u8> {
    let key = path.to_string_lossy().to_string();
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = mutex.lock() {
        if let Some((t, bytes)) = guard.get(&key) {
            if *t == mtime {
                return bytes.clone();
            }
        }
    }
    let bytes = imp::extract(path).unwrap_or_default();
    if let Ok(mut guard) = mutex.lock() {
        guard.insert(key, (mtime, bytes.clone()));
    }
    bytes
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO, HICON};

    /// Windows：向 Shell 要路径对应的 32px 图标并转成 PNG 字节。
    pub(super) fn extract(path: &Path) -> Option<Vec<u8>> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            SHGetFileInfoW(
                wide.as_ptr(),
                0,
                &mut sfi,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            )
        };
        if ok == 0 || sfi.hIcon.is_null() {
            return None;
        }
        let png = unsafe { hicon_to_png(sfi.hIcon) };
        unsafe { DestroyIcon(sfi.hIcon) };
        png
    }

    /// 把 HICON 转成 32 位 RGBA 并编码成 PNG。
    unsafe fn hicon_to_png(hicon: HICON) -> Option<Vec<u8>> {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hicon, &mut ii) == 0 {
            return None;
        }
        let result = (|| {
            if ii.hbmColor.is_null() {
                return None;
            }
            let mut bm: BITMAP = std::mem::zeroed();
            let got = GetObjectW(
                ii.hbmColor as HGDIOBJ,
                std::mem::size_of::<BITMAP>() as i32,
                &mut bm as *mut _ as *mut c_void,
            );
            if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
                return None;
            }
            let w = bm.bmWidth;
            let h = bm.bmHeight;
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            if hdc.is_null() {
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = 0;
            let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                hdc,
                ii.hbmColor,
                0,
                h as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bi,
                DIB_RGB_COLORS,
            );
            DeleteDC(hdc);
            if lines == 0 {
                return None;
            }
            // BGRA -> RGBA，并检查颜色位图是否自带 alpha。
            let mut has_alpha = false;
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                if px[3] != 0 {
                    has_alpha = true;
                }
            }
            if !has_alpha {
                apply_mask(&mut pixels, w, h, ii.hbmMask);
            }
            encode_png(w as u32, h as u32, pixels)
        })();
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor as HGDIOBJ);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask as HGDIOBJ);
        }
        result
    }

    /// 老式图标颜色位图没有 alpha 时，用 AND 掩码补透明度（掩码位为 1 表示透明）。
    unsafe fn apply_mask(pixels: &mut [u8], w: i32, h: i32, hbm_mask: windows_sys::Win32::Graphics::Gdi::HBITMAP) {
        if !hbm_mask.is_null() {
            let stride = (((w + 31) / 32) * 4) as usize;
            let mut mask = vec![0u8; stride * h as usize];
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 1;
            bi.bmiHeader.biCompression = 0;
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            let lines = if hdc.is_null() {
                0
            } else {
                let n = GetDIBits(
                    hdc,
                    hbm_mask,
                    0,
                    h as u32,
                    mask.as_mut_ptr() as *mut c_void,
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                DeleteDC(hdc);
                n
            };
            if lines != 0 {
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let bit = (mask[y * stride + x / 8] >> (7 - (x % 8))) & 1;
                        pixels[(y * w as usize + x) * 4 + 3] = if bit == 1 { 0 } else { 255 };
                    }
                }
                return;
            }
        }
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    /// 把 RGBA 像素编码成 PNG 字节。
    #[cfg(feature = "image")]
    fn encode_png(w: u32, h: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
        let img = image::RgbaImage::from_raw(w, h, rgba)?;
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .ok()?;
        Some(out)
    }

    /// 未启用 `image`：不把系统图标位图编码为 PNG，调用方按空图标处理。
    #[cfg(not(feature = "image"))]
    fn encode_png(_w: u32, _h: u32, _rgba: Vec<u8>) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};

    /// macOS：直接图片取原字节；`.app` 包（或包内可执行文件的祖先 `.app`）解析 Info.plist 找图标文件。
    pub(super) fn extract(path: &Path) -> Option<Vec<u8>> {
        let ext = ext_lower(path);
        if ext == "icns" {
            return read_icns_png(path);
        }
        if ext == "png" || ext == "svg" {
            return read_image(path);
        }
        let bundle = find_bundle(path)?;
        let icon = bundle_icon(&bundle)?;
        if ext_lower(&icon) == "icns" {
            read_icns_png(&icon)
        } else {
            read_image(&icon)
        }
    }

    /// 扩展名小写；无扩展名返回空串。
    fn ext_lower(path: &Path) -> String {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// 读取 PNG / SVG 图片字节。
    fn read_image(path: &Path) -> Option<Vec<u8>> {
        let bytes = std::fs::read(path).ok()?;
        let ok = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            || bytes.starts_with(b"<svg")
            || bytes.starts_with(b"<?xml");
        ok.then_some(bytes)
    }

    /// 找到路径所属的 `.app` 包（自身是 `.app` 或向上查找）。
    fn find_bundle(path: &Path) -> Option<PathBuf> {
        let mut cur = Some(path);
        while let Some(p) = cur {
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("app"))
                .unwrap_or(false)
                && p.is_dir()
            {
                return Some(p.to_path_buf());
            }
            cur = p.parent();
        }
        None
    }

    /// 解析 `Contents/Info.plist` 的 `CFBundleIconFile`，返回图标文件路径。
    fn bundle_icon(bundle: &Path) -> Option<PathBuf> {
        let resources = bundle.join("Contents").join("Resources");
        let plist = bundle.join("Contents").join("Info.plist");
        if let Ok(text) = std::fs::read_to_string(&plist) {
            if let Some(start) = text.find("CFBundleIconFile") {
                let rest = &text[start..];
                if let (Some(a), Some(b)) = (rest.find("<string>"), rest.find("</string>")) {
                    if b > a + 8 {
                        let mut name = rest[a + 8..b].trim().to_string();
                        if !name.is_empty() {
                            if !name.contains('.') {
                                name.push_str(".icns");
                            }
                            let p = resources.join(&name);
                            if p.is_file() {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
        // 兜底：Resources 下名字带 icon 的 .icns / .png，再退回第一个 .icns。
        let mut first_icns: Option<PathBuf> = None;
        let rd = std::fs::read_dir(&resources).ok()?;
        for e in rd.flatten() {
            let p = e.path();
            let ext = ext_lower(&p);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if name.contains("icon") && (ext == "icns" || ext == "png") {
                return Some(p);
            }
            if ext == "icns" && first_icns.is_none() {
                first_icns = Some(p);
            }
        }
        first_icns
    }

    /// ICNS 里取最大的内嵌 PNG 块（ic07 / ic08 / ic09 / ic10 等）。
    fn read_icns_png(path: &Path) -> Option<Vec<u8>> {
        let data = std::fs::read(path).ok()?;
        if data.len() < 8 || &data[0..4] != b"icns" {
            return None;
        }
        let mut best: Option<Vec<u8>> = None;
        let mut i = 8usize;
        while i + 8 <= data.len() {
            let len =
                u32::from_be_bytes([data[i + 4], data[i + 5], data[i + 6], data[i + 7]]) as usize;
            if len < 8 || i + len > data.len() {
                break;
            }
            let chunk = &data[i + 8..i + len];
            if chunk.starts_with(b"\x89PNG\r\n\x1a\n") {
                if best.as_ref().map(|b| chunk.len() > b.len()).unwrap_or(true) {
                    best = Some(chunk.to_vec());
                }
            }
            i += len;
        }
        best
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "ios")))]
mod imp {
    use std::path::{Path, PathBuf};

    /// Linux / Android / 其它 Unix：图片直接读取；`.desktop` 解析 Icon=；可执行程序按文件名或 Exec 找对应的 `.desktop`。
    pub(super) fn extract(path: &Path) -> Option<Vec<u8>> {
        let ext = ext_lower(path);
        if ext == "png" || ext == "svg" {
            return read_image(path);
        }
        let icon_file = if ext == "desktop" && path.is_file() {
            let name = desktop_field(path, "Icon=")?;
            resolve_icon(&name)?
        } else if path.is_file() {
            let desktop = find_program_desktop(path)?;
            let name = desktop_field(&desktop, "Icon=")?;
            resolve_icon(&name)?
        } else {
            return None;
        };
        read_image(&icon_file)
    }

    /// 扩展名小写；无扩展名返回空串。
    fn ext_lower(path: &Path) -> String {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// 读取 PNG / SVG 图片字节。
    fn read_image(path: &Path) -> Option<Vec<u8>> {
        let bytes = std::fs::read(path).ok()?;
        let ok = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            || bytes.starts_with(b"<svg")
            || bytes.starts_with(b"<?xml");
        ok.then_some(bytes)
    }

    /// 读取 .desktop 文件 `[Desktop Entry]` 里指定前缀（如 `Icon=` / `Exec=`）的字段值。
    fn desktop_field(path: &Path, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut in_entry = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if !in_entry {
                continue;
            }
            if let Some(v) = line.strip_prefix(key) {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    /// 数据目录列表（XDG_DATA_HOME / 各 XDG_DATA_DIRS）。
    fn data_dirs() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            let base = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| PathBuf::from(&home).join(".local/share"));
            dirs.push(base);
        }
        let raw = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        for d in raw.split(':').filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(d));
        }
        for extra in [
            "/usr/local/share",
            "/usr/share",
            "/var/lib/flatpak/exports/share",
        ] {
            let p = PathBuf::from(extra);
            if !dirs.iter().any(|x| x == &p) {
                dirs.push(p);
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let p = PathBuf::from(&home).join(".local/share/flatpak/exports/share");
            if !dirs.iter().any(|x| x == &p) {
                dirs.push(p);
            }
        }
        dirs
    }

    /// 所有 applications 目录（放 .desktop 文件的地方）。
    fn app_dirs() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = data_dirs()
            .into_iter()
            .map(|d| d.join("applications"))
            .filter(|d| d.is_dir())
            .collect();
        for extra in ["/var/lib/snapd/desktop/applications"] {
            let p = PathBuf::from(extra);
            if p.is_dir() && !dirs.iter().any(|x| x == &p) {
                dirs.push(p);
            }
        }
        dirs
    }

    /// 按可执行文件名直接命中 `<name>.desktop`，否则扫描 applications 目录按 Exec 匹配。
    fn find_program_desktop(program: &Path) -> Option<PathBuf> {
        let target = program
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if target.is_empty() {
            return None;
        }
        let dirs = app_dirs();
        // 1) 直接同名：foo → foo.desktop；Foo.AppImage → foo.desktop
        let mut stems = vec![target.clone()];
        if let Some(stem) = target.rsplit_once('.').map(|(a, _)| a) {
            if !stem.is_empty() {
                stems.push(stem.to_string());
            }
        }
        for dir in &dirs {
            for stem in &stems {
                let p = dir.join(format!("{stem}.desktop"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        // 2) 扫描 Exec=，按命令基名或完整路径匹配。
        let target_path = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
        for dir in &dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if ext_lower(&p) != "desktop" {
                    continue;
                }
                let Some(exec) = desktop_field(&p, "Exec=") else {
                    continue;
                };
                let prog = exec_program(&exec);
                if prog.is_empty() {
                    continue;
                }
                let prog_path = PathBuf::from(&prog);
                let base = prog_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if base == target {
                    return Some(p);
                }
                if prog_path.is_absolute() {
                    let canon = std::fs::canonicalize(&prog_path).unwrap_or(prog_path);
                    if canon == target_path {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    /// 从 Exec= 行取出真正的可执行文件路径（跳过 env 与 KEY=VALUE 环境变量、去掉引号）。
    fn exec_program(exec: &str) -> String {
        let mut parts = exec.split_whitespace();
        while let Some(tok) = parts.next() {
            let t = tok.trim_matches('"').trim_matches('\'');
            if t == "env" || t.contains('=') {
                continue;
            }
            return t.to_string();
        }
        String::new()
    }

    /// 把 Icon= 的值解析成图标文件路径：绝对路径直接用，图标名到主题目录里找。
    fn resolve_icon(icon: &str) -> Option<PathBuf> {
        let p = PathBuf::from(icon);
        if p.is_absolute() {
            if p.is_file() {
                return Some(p);
            }
            return None;
        }
        find_theme_icon(icon)
    }

    /// 按常见图标主题目录查找 PNG / SVG 图标，优先大尺寸 PNG。
    fn find_theme_icon(name: &str) -> Option<PathBuf> {
        let ext = ext_lower(Path::new(name));
        let bare = if ext == "png" || ext == "svg" {
            name.rsplit_once('.').map(|(a, _)| a).unwrap_or(name)
        } else {
            name
        };
        let mut roots: Vec<PathBuf> = data_dirs().into_iter().map(|d| d.join("icons")).collect();
        for extra in ["/usr/share/pixmaps", "/usr/local/share/pixmaps"] {
            let p = PathBuf::from(extra);
            if !roots.iter().any(|x| x == &p) {
                roots.push(p);
            }
        }
        let sizes = [
            "256x256", "128x128", "96x96", "64x64", "48x48", "32x32", "24x24", "16x16",
        ];
        // 1) hicolor 标准路径（最快、最通用）。
        for root in &roots {
            if ext == "png" || ext == "svg" {
                let direct = root.join(name);
                if direct.is_file() {
                    return Some(direct);
                }
            }
            for size in sizes {
                let p = root
                    .join("hicolor")
                    .join(size)
                    .join("apps")
                    .join(format!("{bare}.png"));
                if p.is_file() {
                    return Some(p);
                }
            }
            let svg = root
                .join("hicolor")
                .join("scalable")
                .join("apps")
                .join(format!("{bare}.svg"));
            if svg.is_file() {
                return Some(svg);
            }
            for direct in [root.join(format!("{bare}.png")), root.join(format!("{bare}.svg"))] {
                if direct.is_file() {
                    return Some(direct);
                }
            }
        }
        // 2) 其它主题：遍历 <icons>/<主题>/<尺寸>/apps/。
        for root in &roots {
            let Ok(rd) = std::fs::read_dir(root) else {
                continue;
            };
            for theme in rd.flatten() {
                let theme_dir = theme.path();
                if !theme_dir.is_dir() {
                    continue;
                }
                for size in sizes {
                    let p = theme_dir
                        .join(size)
                        .join("apps")
                        .join(format!("{bare}.png"));
                    if p.is_file() {
                        return Some(p);
                    }
                }
                let svg = theme_dir
                    .join("scalable")
                    .join("apps")
                    .join(format!("{bare}.svg"));
                if svg.is_file() {
                    return Some(svg);
                }
            }
        }
        None
    }
}

#[cfg(any(target_os = "ios", target_arch = "wasm32"))]
mod imp {
    use std::path::Path;

    pub(super) fn extract(_path: &Path) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(all(test, windows, feature = "image"))]
mod tests {
    use super::*;

    /// 程序信息应包含文件元信息与 PNG 图标原始字节。
    #[cfg(feature = "image")]
    #[test]
    fn program_info_contains_icon() {
        let exe = std::env::current_exe().expect("缺少当前可执行文件路径");
        let bytes = cached_icon(&exe);
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "未提取到 PNG 图标");
        let md = std::fs::metadata(&exe).unwrap();
        assert!(is_executable(&exe, &md, "exe"));
    }
}
