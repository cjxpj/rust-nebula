//! Windows 原生窗口渲染：Win32 控件 + GDI。
//!
//! 目标是把 `$创建窗口$` 的统一组件树直接画成原生窗口，不引入 WebView / HTML 引擎：
//! - 布局（页 / 容器 / 卡片 / 行 / 列 / 网格 / 居中）由本模块计算；
//! - 文本、按钮、输入框使用 Win32 原生控件，背景、卡片、徽标、图片用 GDI 绘制；
//! - 非 Windows 平台只保留同签名桩函数，提示改用 `获取` 输出网页 HTML。

#[cfg(not(windows))]
use super::ui::{UiActionHandler, UiDoc};
#[cfg(not(windows))]
use crate::base::error::Result;

#[cfg(windows)]
pub(crate) use imp::{close, show, update};

#[cfg(not(windows))]
pub(crate) fn show(
    _id: u64,
    _title: &str,
    _doc: UiDoc,
    _w: i32,
    _h: i32,
    _action: UiActionHandler,
) -> Result<()> {
    Err(crate::builtins::err(
        "原生窗口渲染仅支持 Windows；其他平台请用 $窗口.获取$ 输出网页 HTML",
    ))
}

#[cfg(not(windows))]
pub(crate) fn update(_id: u64, _title: &str, _doc: UiDoc, _action: UiActionHandler) -> Result<()> {
    Err(crate::builtins::err("原生窗口渲染仅支持 Windows"))
}

#[cfg(not(windows))]
pub(crate) fn close(_id: u64) -> Result<()> {
    Err(crate::builtins::err("原生窗口渲染仅支持 Windows"))
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        GetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, RECT,
        WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        AlphaBlend, BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, GetStockObject,
        GetTextExtentPoint32W, GetTextMetricsW, InvalidateRect, RoundRect, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, StretchDIBits, UpdateWindow, BITMAPINFO,
        BITMAPINFOHEADER, BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
        DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_BOLD, FW_NORMAL, HBRUSH, HDC, HFONT, HGDIOBJ,
        HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TEXTMETRICW,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::{
        SetScrollInfo, DRAWITEMSTRUCT, EM_SETCUEBANNER, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED,
    };
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetFocus, VK_END, VK_HOME, VK_NEXT, VK_PRIOR,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
        GetMessageW, GetParent, GetWindowLongPtrW, GetWindowTextW, IsWindow, LoadCursorW,
        PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW,
        TranslateMessage, BS_OWNERDRAW, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, ES_AUTOHSCROLL,
        ES_PASSWORD, GWLP_USERDATA, HTCLIENT, IDC_ARROW, IDC_HAND, MINMAXINFO, MSG, SB_BOTTOM,
        SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBPOSITION, SB_THUMBTRACK, SB_TOP,
        SB_VERT, SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SPI_GETWORKAREA, SWP_NOACTIVATE,
        SWP_NOZORDER, SW_SHOW, SW_SHOWNORMAL, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE,
        WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM,
        WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN,
        WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SIZE,
        WM_VSCROLL, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_TABSTOP,
        WS_VISIBLE, WS_VSCROLL,
    };

    // STATIC 控件样式（属于 SystemServices 特性，这里直接写稳定值，避免额外特性）。
    const SS_LEFT: u32 = 0x0000;
    const SS_CENTER: u32 = 0x0001;
    const SS_RIGHT: u32 = 0x0002;
    const SS_NOPREFIX: u32 = 0x0080;
    const SS_NOTIFY: u32 = 0x0100;

    use crate::base::error::Result;
    use crate::builtins::err;
    use crate::runtime::core::model::FuncBox;

    use super::super::ui::{
        Align, ButtonKind, ImageData, PanelKind, TextKind, ThemeKind, UiActionEvent,
        UiActionHandler, UiDoc, UiKind, UiWidget,
    };

    // ---------------------------------------------------------------------
    // 窗口注册表：句柄用 isize 跨线程保存（HWND 自身不是 Send）。
    // ---------------------------------------------------------------------

    struct Entry {
        hwnd: Arc<Mutex<isize>>,
        doc: Arc<Mutex<Option<UiDoc>>>,
        title: Arc<Mutex<String>>,
        action: Arc<Mutex<UiActionHandler>>,
        alive: Arc<AtomicBool>,
    }

    fn registry() -> &'static Mutex<HashMap<u64, Entry>> {
        static REG: OnceLock<Mutex<HashMap<u64, Entry>>> = OnceLock::new();
        REG.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 显示窗口：已存在则更新内容并置前，否则新开一个原生窗口线程。
    pub(crate) fn show(
        id: u64,
        title: &str,
        doc: UiDoc,
        width: i32,
        height: i32,
        action: UiActionHandler,
    ) -> Result<()> {
        let mut reg = registry().lock().unwrap();
        // 用户点右上角关闭的窗口不会主动注销，句柄变多时清理死窗口。
        if reg.len() >= 64 {
            reg.retain(|_, entry| entry.alive.load(Ordering::SeqCst));
        }
        if let Some(entry) = reg.get(&id) {
            let hwnd = *entry.hwnd.lock().unwrap();
            if entry.alive.load(Ordering::SeqCst)
                && hwnd != 0
                && unsafe { IsWindow(hwnd as HWND) } != 0
            {
                *entry.doc.lock().unwrap() = Some(doc);
                *entry.title.lock().unwrap() = title.to_string();
                *entry.action.lock().unwrap() = action;
                let wide_title = wide(title);
                unsafe {
                    SetWindowTextW(hwnd as HWND, wide_title.as_ptr());
                    PostMessageW(hwnd as HWND, WM_APP_UPDATE, 0, 0);
                    ShowWindow(hwnd as HWND, SW_SHOW);
                    SetForegroundWindow(hwnd as HWND);
                }
                return Ok(());
            }
            reg.remove(&id);
        }

        let doc_slot = Arc::new(Mutex::new(Some(doc)));
        let title_slot = Arc::new(Mutex::new(title.to_string()));
        let action_slot = Arc::new(Mutex::new(action));
        let alive = Arc::new(AtomicBool::new(false));
        let hwnd_slot = Arc::new(Mutex::new(0isize));
        let (tx, rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let doc_thread = doc_slot.clone();
        let title_thread = title_slot.clone();
        let action_thread = action_slot.clone();
        let alive_thread = alive.clone();
        let hwnd_thread = hwnd_slot.clone();
        std::thread::Builder::new()
            .name(format!("nebula-window-{id}"))
            .spawn(move || {
                match create_window(&title_thread, &doc_thread, width, height, action_thread) {
                    Ok(hwnd) => {
                        *hwnd_thread.lock().unwrap() = hwnd as isize;
                        alive_thread.store(true, Ordering::SeqCst);
                        let _ = tx.send(Ok(hwnd as isize));
                        message_loop();
                        alive_thread.store(false, Ordering::SeqCst);
                        *hwnd_thread.lock().unwrap() = 0;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| err(format!("创建窗口线程失败: {e}")))?;

        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(hwnd)) => {
                reg.insert(
                    id,
                    Entry {
                        hwnd: hwnd_slot,
                        doc: doc_slot,
                        title: title_slot,
                        action: action_slot,
                        alive,
                    },
                );
                let _ = hwnd;
                Ok(())
            }
            Ok(Err(e)) => Err(err(e)),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(err("创建原生窗口超时")),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(err("创建原生窗口失败：窗口线程已退出"))
            }
        }
    }

    /// 更新已显示窗口的内容；窗口不存在时报错。
    pub(crate) fn update(id: u64, title: &str, doc: UiDoc, action: UiActionHandler) -> Result<()> {
        let reg = registry().lock().unwrap();
        let Some(entry) = reg.get(&id) else {
            return Err(err("窗口未显示，请先调用 $窗口.显示$"));
        };
        let hwnd = *entry.hwnd.lock().unwrap();
        if !entry.alive.load(Ordering::SeqCst)
            || hwnd == 0
            || unsafe { IsWindow(hwnd as HWND) } == 0
        {
            return Err(err("窗口已关闭，请重新调用 $窗口.显示$"));
        }
        *entry.doc.lock().unwrap() = Some(doc);
        *entry.title.lock().unwrap() = title.to_string();
        *entry.action.lock().unwrap() = action;
        let wide_title = wide(title);
        unsafe {
            SetWindowTextW(hwnd as HWND, wide_title.as_ptr());
            PostMessageW(hwnd as HWND, WM_APP_UPDATE, 0, 0);
        }
        Ok(())
    }

    /// 关闭窗口（幂等）。
    pub(crate) fn close(id: u64) -> Result<()> {
        let mut reg = registry().lock().unwrap();
        if let Some(entry) = reg.remove(&id) {
            let hwnd = *entry.hwnd.lock().unwrap();
            if hwnd != 0 && unsafe { IsWindow(hwnd as HWND) } != 0 {
                unsafe {
                    PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0);
                }
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------------
    // 基础类型
    // ---------------------------------------------------------------------

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct FontKey {
        px: i32,
        bold: bool,
        underline: bool,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Rect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }

    impl Rect {
        fn right(self) -> i32 {
            self.x + self.w
        }

        fn bottom(self) -> i32 {
            self.y + self.h
        }
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct Size {
        w: i32,
        h: i32,
    }

    #[derive(Clone, Copy)]
    struct Theme {
        bg: u32,
        surface: u32,
        text: u32,
        muted: u32,
        border: u32,
        primary: u32,
        primary_text: u32,
        badge_bg: u32,
        badge_text: u32,
        hero_bg: u32,
        hero_text: u32,
        hero_muted: u32,
    }

    impl Theme {
        /// 按 `设置背景` 生成主题；自定义纯色背景覆盖窗口底色。
        fn for_doc(doc: &UiDoc) -> Theme {
            let mut theme = match doc.theme {
                ThemeKind::Light => Theme {
                    bg: 0xF5F6FA,
                    surface: 0xFFFFFF,
                    text: 0x1F2937,
                    muted: 0x6B7280,
                    border: 0xE5E7EB,
                    primary: 0x4F46E5,
                    primary_text: 0xFFFFFF,
                    badge_bg: 0xEEF2FF,
                    badge_text: 0x4338CA,
                    hero_bg: 0x4F46E5,
                    hero_text: 0xFFFFFF,
                    hero_muted: 0xE0E7FF,
                },
                ThemeKind::Dark => Theme {
                    bg: 0x0B1220,
                    surface: 0x111827,
                    text: 0xE5E7EB,
                    muted: 0x9CA3AF,
                    border: 0x1F2937,
                    primary: 0x6366F1,
                    primary_text: 0xFFFFFF,
                    badge_bg: 0x312E81,
                    badge_text: 0xC7D2FE,
                    hero_bg: 0x4338CA,
                    hero_text: 0xFFFFFF,
                    hero_muted: 0xE0E7FF,
                },
            };
            if let Some(bg) = doc.background {
                theme.bg = bg;
            }
            theme
        }
    }

    #[derive(Clone, Copy)]
    struct Ctx {
        theme: Theme,
        fg: u32,
        bg: u32,
        hero: bool,
        align: Align,
    }

    #[derive(Clone)]
    enum Draw {
        Round {
            rect: Rect,
            fill: u32,
            border: Option<u32>,
            radius: i32,
        },
        Line {
            rect: Rect,
            color: u32,
        },
        Image {
            rect: Rect,
            data: Arc<ImageData>,
        },
    }

    struct Control {
        hwnd: isize,
        rect: Rect,
    }

    struct ControlStyle {
        fg: u32,
        bg: u32,
        href: Option<String>,
        action: Option<Arc<FuncBox>>,
        input_name: Option<String>,
        button: Option<ButtonKind>,
        font: HFONT,
        text: String,
    }

    struct Dib {
        bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
        dc: HDC,
        bmi: BITMAPINFO,
    }

    struct WindowState {
        doc_slot: Arc<Mutex<Option<UiDoc>>>,
        title_slot: Arc<Mutex<String>>,
        action: Arc<Mutex<UiActionHandler>>,
        doc: Option<UiDoc>,
        theme: Theme,
        bg: u32,
        mem_dc: Option<HDC>,
        dpi: u32,
        fonts: HashMap<FontKey, HFONT>,
        brushes: HashMap<u32, HBRUSH>,
        pens: HashMap<u32, HPEN>,
        dibs: HashMap<usize, Dib>,
        draws: Vec<Draw>,
        controls: Vec<Control>,
        styles: HashMap<isize, ControlStyle>,
        scroll_y: i32,
        content_h: i32,
        in_size_move: bool,
        rebuilding: bool,
    }

    impl WindowState {
        fn new(
            doc_slot: Arc<Mutex<Option<UiDoc>>>,
            title_slot: Arc<Mutex<String>>,
            action: Arc<Mutex<UiActionHandler>>,
        ) -> Self {
            WindowState {
                doc_slot,
                title_slot,
                action,
                doc: None,
                theme: Theme::for_doc(&UiDoc::default()),
                bg: 0xF5F6FA,
                mem_dc: None,
                dpi: 96,
                fonts: HashMap::new(),
                brushes: HashMap::new(),
                pens: HashMap::new(),
                dibs: HashMap::new(),
                draws: Vec::new(),
                controls: Vec::new(),
                styles: HashMap::new(),
                scroll_y: 0,
                content_h: 0,
                in_size_move: false,
                rebuilding: false,
            }
        }

        // -----------------------------------------------------------------
        // 字体 / 度量
        // -----------------------------------------------------------------

        fn ensure_metrics(&mut self, hwnd: HWND) {
            let dpi = unsafe {
                let dpi = GetDpiForWindow(hwnd);
                if dpi == 0 {
                    GetDpiForSystem().max(96)
                } else {
                    dpi
                }
            };
            if self.mem_dc.is_some() && self.dpi == dpi {
                return;
            }
            self.cleanup_metrics();
            self.dpi = dpi;
            self.mem_dc = Some(unsafe { CreateCompatibleDC(std::ptr::null_mut()) });
        }

        fn cleanup_metrics(&mut self) {
            for (_, font) in self.fonts.drain() {
                unsafe {
                    DeleteObject(font as HGDIOBJ);
                }
            }
            if let Some(dc) = self.mem_dc.take() {
                unsafe {
                    DeleteDC(dc);
                }
            }
        }

        fn font(&mut self, px: i32, bold: bool, underline: bool) -> HFONT {
            let scaled = ((px as f64) * (self.dpi.max(96) as f64) / 96.0).round() as i32;
            let key = FontKey {
                px: scaled,
                bold,
                underline,
            };
            if let Some(font) = self.fonts.get(&key) {
                return *font;
            }
            let face = wide("Microsoft YaHei UI");
            let font = unsafe {
                CreateFontW(
                    -scaled.max(8),
                    0,
                    0,
                    0,
                    if bold {
                        FW_BOLD as i32
                    } else {
                        FW_NORMAL as i32
                    },
                    0,
                    if underline { 1 } else { 0 },
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    (DEFAULT_PITCH | FF_DONTCARE) as u32,
                    face.as_ptr(),
                )
            };
            self.fonts.insert(key, font);
            font
        }

        /// 量文本：`wrap` 为真时按 `max_w` 自动换行。
        fn text_size(&mut self, text: &str, font: HFONT, max_w: i32, wrap: bool) -> Size {
            let Some(dc) = self.mem_dc else {
                return Size { w: 0, h: 0 };
            };
            let units: Vec<u16> = text.encode_utf16().collect();
            unsafe {
                let old = SelectObject(dc, font as HGDIOBJ);
                let mut tm = TEXTMETRICW::default();
                GetTextMetricsW(dc, &mut tm);
                let line_h = (tm.tmHeight + tm.tmExternalLeading.max(0)).max(1);
                if units.is_empty() {
                    SelectObject(dc, old);
                    return Size { w: 0, h: line_h };
                }
                let size = if wrap && max_w > 0 {
                    let mut rc = RECT {
                        left: 0,
                        top: 0,
                        right: max_w.max(1),
                        bottom: 0,
                    };
                    DrawTextW(
                        dc,
                        units.as_ptr(),
                        units.len() as i32,
                        &mut rc,
                        DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
                    );
                    Size {
                        w: (rc.right - rc.left).max(0),
                        h: (rc.bottom - rc.top).max(line_h),
                    }
                } else {
                    let mut sz = windows_sys::Win32::Foundation::SIZE::default();
                    GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut sz);
                    Size {
                        w: sz.cx.max(0),
                        h: line_h,
                    }
                };
                SelectObject(dc, old);
                size
            }
        }

        fn text_font(&mut self, kind: TextKind) -> (HFONT, i32) {
            let (px, bold, underline) = match kind {
                TextKind::H1 => (30, true, false),
                TextKind::H2 => (24, true, false),
                TextKind::H3 => (20, true, false),
                TextKind::H4 => (18, true, false),
                TextKind::H5 => (16, true, false),
                TextKind::H6 => (14, true, false),
                TextKind::Paragraph => (14, false, false),
                TextKind::Link => (14, false, true),
                TextKind::Brand => (18, true, false),
                TextKind::Badge => (12, false, false),
                TextKind::Lead => (16, false, false),
                TextKind::Icon => (22, false, false),
            };
            (self.font(px, bold, underline), px)
        }

        // -----------------------------------------------------------------
        // 绘制资源缓存
        // -----------------------------------------------------------------

        fn brush(&mut self, color: u32) -> HBRUSH {
            if let Some(brush) = self.brushes.get(&color) {
                return *brush;
            }
            let brush = unsafe { CreateSolidBrush(colorref(color)) };
            self.brushes.insert(color, brush);
            brush
        }

        fn pen(&mut self, color: u32) -> HPEN {
            if let Some(pen) = self.pens.get(&color) {
                return *pen;
            }
            let pen = unsafe { CreatePen(PS_SOLID, 1, colorref(color)) };
            self.pens.insert(color, pen);
            pen
        }

        fn fill_round(
            &mut self,
            hdc: HDC,
            rect: Rect,
            fill: u32,
            border: Option<u32>,
            radius: i32,
        ) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let brush = self.brush(fill);
            let pen = match border {
                Some(color) => self.pen(color),
                None => unsafe {
                    GetStockObject(windows_sys::Win32::Graphics::Gdi::NULL_PEN) as HPEN
                },
            };
            unsafe {
                let old_brush = SelectObject(hdc, brush as HGDIOBJ);
                let old_pen = SelectObject(hdc, pen as HGDIOBJ);
                RoundRect(
                    hdc,
                    rect.x,
                    rect.y,
                    rect.right(),
                    rect.bottom(),
                    radius.max(0) * 2,
                    radius.max(0) * 2,
                );
                SelectObject(hdc, old_brush);
                SelectObject(hdc, old_pen);
            }
        }

        fn draw_line(&mut self, hdc: HDC, rect: Rect, color: u32) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let brush = self.brush(color);
            let rc = RECT {
                left: rect.x,
                top: rect.y,
                right: rect.right(),
                bottom: rect.bottom(),
            };
            unsafe {
                windows_sys::Win32::Graphics::Gdi::FillRect(hdc, &rc, brush);
            }
        }

        fn draw_image(&mut self, hdc: HDC, rect: Rect, data: &Arc<ImageData>) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let key = Arc::as_ptr(data) as usize;
            if !self.dibs.contains_key(&key) {
                let mut bmi = BITMAPINFO::default();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: data.width as i32,
                    biHeight: -(data.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: windows_sys::Win32::Graphics::Gdi::BI_RGB,
                    ..Default::default()
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bmp = unsafe {
                    CreateDIBSection(
                        std::ptr::null_mut(),
                        &bmi,
                        DIB_RGB_COLORS,
                        &mut bits,
                        std::ptr::null_mut(),
                        0,
                    )
                };
                if bmp.is_null() || bits.is_null() {
                    return;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        data.bgra.as_ptr(),
                        bits as *mut u8,
                        data.bgra.len(),
                    );
                }
                let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
                if dc.is_null() {
                    unsafe {
                        DeleteObject(bmp as HGDIOBJ);
                    }
                    return;
                }
                unsafe {
                    SelectObject(dc, bmp as HGDIOBJ);
                }
                self.dibs.insert(key, Dib { bmp, dc, bmi });
            }
            let Some(dib) = self.dibs.get(&key) else {
                return;
            };
            let blend = BLENDFUNCTION {
                BlendOp: windows_sys::Win32::Graphics::Gdi::AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: windows_sys::Win32::Graphics::Gdi::AC_SRC_ALPHA as u8,
            };
            let ok = unsafe {
                AlphaBlend(
                    hdc,
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    dib.dc,
                    0,
                    0,
                    data.width as i32,
                    data.height as i32,
                    blend,
                )
            };
            if ok == 0 {
                unsafe {
                    StretchDIBits(
                        hdc,
                        rect.x,
                        rect.y,
                        rect.w,
                        rect.h,
                        0,
                        0,
                        data.width as i32,
                        data.height as i32,
                        data.bgra.as_ptr() as *const c_void,
                        &dib.bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
            }
        }

        // -----------------------------------------------------------------
        // 布局
        // -----------------------------------------------------------------

        fn intrinsic_width(&mut self, widget: &UiWidget, ctx: &Ctx) -> i32 {
            match widget.kind {
                UiKind::Text(kind) => {
                    let (font, _) = self.text_font(kind);
                    let size = self.text_size(&widget.text, font, i32::MAX, false);
                    if kind == TextKind::Badge {
                        size.w + 20
                    } else {
                        size.w.max(20)
                    }
                }
                UiKind::Button(_) => {
                    let font = self.font(14, false, false);
                    let size = self.text_size(&widget.text, font, i32::MAX, false);
                    (size.w + 36).max(88)
                }
                UiKind::Input => 320,
                UiKind::Image => widget
                    .image
                    .as_ref()
                    .and_then(|image| image.data.as_ref())
                    .map(|data| (data.width as i32).min(480))
                    .unwrap_or(240),
                UiKind::Divider => 1,
                UiKind::Panel(kind) => {
                    let (pad_x, _, gap, max_w) = panel_metrics(kind);
                    let has_hero = widget.hero;
                    match kind {
                        PanelKind::Row => {
                            let total: i32 = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child, ctx))
                                .sum();
                            total
                                + gap * (widget.children.len().saturating_sub(1) as i32)
                                + pad_x * 2
                        }
                        PanelKind::Grid => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child, ctx))
                                .max()
                                .unwrap_or(120);
                            (max_child * 3 + gap * 2 + pad_x * 2).min(960)
                        }
                        PanelKind::Center | PanelKind::CenterCard => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child, ctx))
                                .max()
                                .unwrap_or(160);
                            (max_child + pad_x * 2).min(max_w.max(160))
                        }
                        _ => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child, ctx))
                                .max()
                                .unwrap_or(80);
                            let mut width = max_child + pad_x * 2;
                            if kind == PanelKind::Aside && max_w > 0 {
                                width = max_w.max(width.min(max_w));
                            }
                            if kind == PanelKind::Container && max_w > 0 {
                                width = width.min(max_w);
                            }
                            if has_hero {
                                width = width.max(240);
                            }
                            width
                        }
                    }
                }
            }
        }

        fn layout(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            x: i32,
            y: i32,
            avail_w: i32,
            avail_h: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            if avail_w <= 0 {
                return Size { w: 0, h: 0 };
            }
            match widget.kind {
                UiKind::Text(kind) => {
                    self.layout_text(hwnd, widget, kind, x, y, avail_w, ctx, emit)
                }
                UiKind::Button(kind) => {
                    self.layout_button(hwnd, widget, kind, x, y, avail_w, ctx, emit)
                }
                UiKind::Input => self.layout_input(hwnd, widget, x, y, avail_w, ctx, emit),
                UiKind::Image => self.layout_image(hwnd, widget, x, y, avail_w, ctx, emit),
                UiKind::Divider => {
                    if emit {
                        self.draws.push(Draw::Line {
                            rect: Rect {
                                x,
                                y,
                                w: avail_w,
                                h: 1,
                            },
                            color: ctx.theme.border,
                        });
                    }
                    Size { w: avail_w, h: 1 }
                }
                UiKind::Panel(kind) => {
                    self.layout_panel(hwnd, widget, kind, x, y, avail_w, avail_h, ctx, emit)
                }
            }
        }

        fn layout_text(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            kind: TextKind,
            x: i32,
            y: i32,
            avail_w: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            let (font, _) = self.text_font(kind);
            let align = if widget.align != Align::Left {
                widget.align
            } else {
                ctx.align
            };
            let color = if ctx.hero {
                if widget.muted {
                    ctx.theme.hero_muted
                } else {
                    ctx.theme.hero_text
                }
            } else if widget.muted {
                ctx.theme.muted
            } else {
                match kind {
                    TextKind::Link => ctx.theme.primary,
                    TextKind::Badge => ctx.theme.badge_text,
                    _ => ctx.fg,
                }
            };

            if kind == TextKind::Badge {
                let text = self.text_size(&widget.text, font, i32::MAX, false);
                let pad_x = 10;
                let pad_y = 4;
                let width = (text.w + pad_x * 2).min(avail_w);
                let height = text.h + pad_y * 2;
                let left = match align {
                    Align::Center => x + ((avail_w - width).max(0)) / 2,
                    Align::Right => x + (avail_w - width).max(0),
                    Align::Left => x,
                };
                let rect = Rect {
                    x: left,
                    y,
                    w: width,
                    h: height,
                };
                if emit {
                    let fill = if ctx.hero {
                        ctx.theme.hero_bg
                    } else {
                        ctx.theme.badge_bg
                    };
                    self.draws.push(Draw::Round {
                        rect,
                        fill,
                        border: None,
                        radius: height / 2,
                    });
                    self.add_static(
                        hwnd,
                        Rect {
                            x: left + pad_x,
                            y: y + pad_y,
                            w: text.w,
                            h: text.h,
                        },
                        &widget.text,
                        font,
                        color,
                        Align::Left,
                        None,
                        None,
                    );
                }
                return Size {
                    w: width,
                    h: height,
                };
            }

            if kind == TextKind::Link {
                let text = self.text_size(&widget.text, font, i32::MAX, false);
                let width = text.w.min(avail_w);
                let left = match align {
                    Align::Center => x + ((avail_w - width).max(0)) / 2,
                    Align::Right => x + (avail_w - width).max(0),
                    Align::Left => x,
                };
                if emit {
                    self.add_static(
                        hwnd,
                        Rect {
                            x: left,
                            y,
                            w: width.max(8),
                            h: text.h,
                        },
                        &widget.text,
                        font,
                        color,
                        Align::Left,
                        widget.href.clone(),
                        widget.action.clone(),
                    );
                }
                return Size {
                    w: width,
                    h: text.h,
                };
            }

            let text = self.text_size(&widget.text, font, avail_w, true);
            if emit {
                self.add_static(
                    hwnd,
                    Rect {
                        x,
                        y,
                        w: avail_w,
                        h: text.h,
                    },
                    &widget.text,
                    font,
                    color,
                    align,
                    None,
                    None,
                );
            }
            Size {
                w: text.w.min(avail_w),
                h: text.h,
            }
        }

        fn layout_button(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            kind: ButtonKind,
            x: i32,
            y: i32,
            avail_w: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            let font = self.font(14, false, false);
            let text = self.text_size(&widget.text, font, i32::MAX, false);
            let width = (text.w + 36).max(88).min(avail_w);
            let height = (text.h + 18).max(38);
            let left = match ctx.align {
                Align::Center => x + ((avail_w - width).max(0)) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                self.add_button(
                    hwnd,
                    Rect {
                        x: left,
                        y,
                        w: width,
                        h: height,
                    },
                    &widget.text,
                    font,
                    kind,
                    ctx,
                    widget.href.clone(),
                    widget.action.clone(),
                );
            }
            Size {
                w: width,
                h: height,
            }
        }

        fn layout_input(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            x: i32,
            y: i32,
            avail_w: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            let font = self.font(14, false, false);
            let line = self.text_size("中", font, i32::MAX, false).h;
            let width = avail_w.min(320).max(120);
            let height = (line + 18).max(36);
            let left = match ctx.align {
                Align::Center => x + ((avail_w - width).max(0)) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                self.draws.push(Draw::Round {
                    rect: Rect {
                        x: left,
                        y,
                        w: width,
                        h: height,
                    },
                    fill: ctx.theme.surface,
                    border: Some(ctx.theme.border),
                    radius: 8,
                });
                let input = widget.input.clone().unwrap_or_default();
                self.add_edit(
                    hwnd,
                    Rect {
                        x: left + 10,
                        y: y + (height - line) / 2 - 1,
                        w: (width - 20).max(10),
                        h: line + 4,
                    },
                    &input.name,
                    &input.placeholder,
                    input.password,
                    font,
                    ctx,
                );
            }
            Size {
                w: width,
                h: height,
            }
        }

        fn layout_image(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            x: i32,
            y: i32,
            avail_w: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            let Some(image) = widget.image.as_ref() else {
                return Size { w: 0, h: 0 };
            };
            // 实时画面是一整幅图（海龟绘图这类画布窗口）：默认居中，
            // 窗口比画布大时靠左会留下左右不对称的空白。
            let align = if ctx.align == Align::Left {
                Align::Center
            } else {
                ctx.align
            };
            let Some(data) = image.data.as_ref() else {
                let font = self.font(14, false, false);
                let text = self.text_size(&image.alt, font, avail_w, true);
                let width = text.w.min(avail_w);
                let left = match align {
                    Align::Center => x + ((avail_w - width).max(0)) / 2,
                    Align::Right => x + (avail_w - width).max(0),
                    Align::Left => x,
                };
                if emit {
                    self.add_static(
                        hwnd,
                        Rect {
                            x: left,
                            y,
                            w: width.max(8),
                            h: text.h,
                        },
                        &image.alt,
                        font,
                        ctx.theme.muted,
                        Align::Left,
                        None,
                        None,
                    );
                }
                return Size {
                    w: width,
                    h: text.h,
                };
            };
            let mut width = (data.width as i32).min(avail_w);
            let mut height = if data.width > 0 {
                ((data.height as i32) as f64 * width as f64 / data.width as f64).round() as i32
            } else {
                data.height as i32
            };
            if height > 640 {
                width = (width as f64 * 640.0 / height as f64).round() as i32;
                height = 640;
            }
            let left = match align {
                Align::Center => x + ((avail_w - width).max(0)) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                self.draws.push(Draw::Image {
                    rect: Rect {
                        x: left,
                        y,
                        w: width,
                        h: height,
                    },
                    data: data.clone(),
                });
            }
            Size {
                w: width,
                h: height,
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn layout_panel(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            kind: PanelKind,
            x: i32,
            y: i32,
            avail_w: i32,
            avail_h: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> Size {
            let hero = ctx.hero || (kind == PanelKind::Card && widget.hero);
            let (mut pad_x, mut pad_y, gap, max_w) = panel_metrics(kind);
            if kind == PanelKind::Card && hero {
                pad_x = 28;
                pad_y = 24;
            }
            let mut outer_x = x;
            let mut outer_w = avail_w;
            if kind == PanelKind::Aside && max_w > 0 {
                outer_w = outer_w.min(max_w);
            }
            if kind == PanelKind::Container && max_w > 0 {
                let width = max_w.min(avail_w);
                outer_x = x + ((avail_w - width).max(0)) / 2;
                outer_w = width;
            }

            let is_center = matches!(kind, PanelKind::Center | PanelKind::CenterCard);
            let mut panel_x = outer_x;
            let mut panel_w = outer_w;
            let mut inner_x = panel_x + pad_x;
            let mut inner_w = (panel_w - pad_x * 2).max(10);
            if is_center {
                let width = if kind == PanelKind::CenterCard {
                    max_w.min((avail_w - pad_x * 2).max(120))
                } else {
                    max_w.min((avail_w - pad_x * 2).max(160))
                };
                panel_w = width + pad_x * 2;
                panel_x = x + ((avail_w - panel_w).max(0)) / 2;
                inner_x = panel_x + pad_x;
                inner_w = width.max(40);
            }

            let fill = panel_fill(kind, widget.flat, hero, ctx.theme);
            let border = panel_border(kind, widget.flat, hero, ctx.theme);
            let radius = panel_radius(kind, widget.flat, hero);

            let child_align = if widget.align != Align::Left {
                widget.align
            } else {
                ctx.align
            };
            let child_ctx = Ctx {
                theme: ctx.theme,
                fg: if hero { ctx.theme.hero_text } else { ctx.fg },
                bg: fill.unwrap_or(ctx.bg),
                hero,
                align: child_align,
            };

            // 先干跑一次得到内容高度（居中 / 撑满 / 卡片尺寸都需要）。
            let mut panel_y = y;
            let mut inner_y = y + pad_y;
            let content_h = self.layout_children(
                hwnd, widget, kind, inner_x, inner_y, inner_w, gap, &child_ctx, false,
            );
            if is_center && avail_h > 0 {
                let extra = (avail_h - (content_h + pad_y * 2)).max(0);
                panel_y = y + extra / 2;
                inner_y = panel_y + pad_y;
            }
            let mut panel_h = content_h + pad_y * 2;
            if matches!(
                kind,
                PanelKind::Page | PanelKind::Fullscreen | PanelKind::Card | PanelKind::Aside
            ) && avail_h > 0
            {
                panel_h = panel_h.max(avail_h);
            }

            if emit {
                if let Some(fill) = fill {
                    self.draws.push(Draw::Round {
                        rect: Rect {
                            x: panel_x,
                            y: panel_y,
                            w: panel_w,
                            h: panel_h,
                        },
                        fill,
                        border,
                        radius,
                    });
                }
                if kind == PanelKind::Header {
                    self.draws.push(Draw::Line {
                        rect: Rect {
                            x: panel_x,
                            y: panel_y + panel_h - 1,
                            w: panel_w,
                            h: 1,
                        },
                        color: ctx.theme.border,
                    });
                } else if kind == PanelKind::Footer {
                    self.draws.push(Draw::Line {
                        rect: Rect {
                            x: panel_x,
                            y: panel_y,
                            w: panel_w,
                            h: 1,
                        },
                        color: ctx.theme.border,
                    });
                }
            }

            self.layout_children(
                hwnd, widget, kind, inner_x, inner_y, inner_w, gap, &child_ctx, emit,
            );

            Size {
                w: panel_w,
                h: panel_h,
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn layout_children(
            &mut self,
            hwnd: HWND,
            widget: &UiWidget,
            kind: PanelKind,
            x: i32,
            y: i32,
            width: i32,
            gap: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> i32 {
            match kind {
                PanelKind::Row => self.layout_row(
                    hwnd,
                    &widget.children,
                    x,
                    y,
                    width,
                    gap,
                    widget.space_between,
                    ctx,
                    emit,
                ),
                PanelKind::Grid => {
                    self.layout_grid(hwnd, &widget.children, x, y, width, gap, ctx, emit)
                }
                _ => self.layout_column(hwnd, &widget.children, x, y, width, gap, ctx, emit),
            }
        }

        /// 纵向布局：块组件占满宽度，连续的按钮 / 链接 / 输入框 / 图片按内联流排布。
        fn layout_column(
            &mut self,
            hwnd: HWND,
            children: &[UiWidget],
            x: i32,
            y: i32,
            width: i32,
            gap: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> i32 {
            let mut cy = y;
            let mut index = 0;
            while index < children.len() {
                if children[index].is_inline() {
                    let start = index;
                    while index < children.len() && children[index].is_inline() {
                        index += 1;
                    }
                    let used = self.layout_inline(
                        hwnd,
                        &children[start..index],
                        x,
                        cy,
                        width,
                        gap,
                        ctx,
                        emit,
                    );
                    cy += used + gap;
                } else {
                    let size = self.layout(hwnd, &children[index], x, cy, width, 0, ctx, emit);
                    cy += size.h + gap;
                    index += 1;
                }
            }
            if cy > y {
                cy -= gap;
            }
            cy - y
        }

        #[allow(clippy::too_many_arguments)]
        fn layout_inline(
            &mut self,
            hwnd: HWND,
            group: &[UiWidget],
            x: i32,
            y: i32,
            width: i32,
            gap: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> i32 {
            let widths: Vec<i32> = group
                .iter()
                .map(|item| self.intrinsic_width(item, ctx).min(width).max(20))
                .collect();
            let sizes: Vec<Size> = group
                .iter()
                .zip(widths.iter())
                .map(|(item, w)| self.layout(hwnd, item, 0, 0, *w, 0, ctx, false))
                .collect();

            let mut lines: Vec<Vec<usize>> = Vec::new();
            let mut line: Vec<usize> = Vec::new();
            let mut line_w = 0;
            for (i, w) in widths.iter().enumerate() {
                let next = if line.is_empty() {
                    *w
                } else {
                    line_w + gap + *w
                };
                if !line.is_empty() && next > width {
                    lines.push(std::mem::take(&mut line));
                    line_w = 0;
                }
                line_w = if line.is_empty() {
                    *w
                } else {
                    line_w + gap + *w
                };
                line.push(i);
            }
            if !line.is_empty() {
                lines.push(line);
            }

            let mut cy = y;
            for line in lines {
                let total: i32 = line.iter().map(|&i| widths[i]).sum::<i32>()
                    + gap * (line.len().saturating_sub(1) as i32);
                let start = match ctx.align {
                    Align::Center => x + ((width - total).max(0)) / 2,
                    Align::Right => x + (width - total).max(0),
                    Align::Left => x,
                };
                let line_h = line.iter().map(|&i| sizes[i].h).max().unwrap_or(0);
                let mut cx = start;
                for &i in &line {
                    let size = sizes[i];
                    let ty = cy + (line_h - size.h) / 2;
                    self.layout(hwnd, &group[i], cx, ty, widths[i], line_h, ctx, emit);
                    cx += widths[i] + gap;
                }
                cy += line_h + gap;
            }
            if cy > y {
                cy -= gap;
            }
            cy - y
        }

        #[allow(clippy::too_many_arguments)]
        fn layout_row(
            &mut self,
            hwnd: HWND,
            children: &[UiWidget],
            x: i32,
            y: i32,
            width: i32,
            gap: i32,
            space_between: bool,
            ctx: &Ctx,
            emit: bool,
        ) -> i32 {
            if children.is_empty() {
                return 0;
            }
            let intrinsic: Vec<i32> = children
                .iter()
                .map(|child| self.intrinsic_width(child, ctx).min(width).max(28))
                .collect();
            let mut total: i32 =
                intrinsic.iter().sum::<i32>() + gap * (children.len().saturating_sub(1) as i32);
            let mut widths = intrinsic.clone();
            if total > width {
                let available = (width - gap * (children.len().saturating_sub(1) as i32)).max(28);
                let scale = available as f64 / intrinsic.iter().sum::<i32>().max(1) as f64;
                for item in &mut widths {
                    *item = ((*item as f64) * scale).round().max(28.0) as i32;
                }
                total =
                    widths.iter().sum::<i32>() + gap * (children.len().saturating_sub(1) as i32);
            }
            let sizes: Vec<Size> = children
                .iter()
                .zip(widths.iter())
                .map(|(child, w)| self.layout(hwnd, child, 0, 0, *w, 0, ctx, false))
                .collect();
            let row_h = sizes.iter().map(|size| size.h).max().unwrap_or(0);

            let extra = (width - total).max(0);
            let (start, gap_eff) = if extra > 0 && space_between {
                let gap_eff = if children.len() > 1 {
                    gap + extra / (children.len() as i32 - 1)
                } else {
                    gap
                };
                (x, gap_eff)
            } else if extra > 0 {
                let start = match ctx.align {
                    Align::Center => x + extra / 2,
                    Align::Right => x + extra,
                    Align::Left => x,
                };
                (start, gap)
            } else {
                (x, gap)
            };
            let mut cx = start;
            for ((child, w), size) in children.iter().zip(widths.iter()).zip(sizes.iter()) {
                let ty = y + (row_h - size.h).max(0) / 2;
                self.layout(hwnd, child, cx, ty, *w, row_h, ctx, emit);
                cx += *w + gap_eff;
            }
            row_h
        }

        #[allow(clippy::too_many_arguments)]
        fn layout_grid(
            &mut self,
            hwnd: HWND,
            children: &[UiWidget],
            x: i32,
            y: i32,
            width: i32,
            gap: i32,
            ctx: &Ctx,
            emit: bool,
        ) -> i32 {
            if children.is_empty() {
                return 0;
            }
            let cols: usize = if width >= 720 {
                3
            } else if width >= 460 {
                2
            } else {
                1
            };
            let cell_w = ((width - gap * (cols as i32 - 1)) / cols as i32).max(80);
            let mut cy = y;
            for chunk in children.chunks(cols) {
                let sizes: Vec<Size> = chunk
                    .iter()
                    .map(|child| self.layout(hwnd, child, 0, 0, cell_w, 0, ctx, false))
                    .collect();
                let row_h = sizes.iter().map(|size| size.h).max().unwrap_or(0);
                for (col, child) in chunk.iter().enumerate() {
                    let cx = x + col as i32 * (cell_w + gap);
                    self.layout(hwnd, child, cx, cy, cell_w, row_h, ctx, emit);
                }
                cy += row_h + gap;
            }
            cy - y - gap
        }

        // -----------------------------------------------------------------
        // 原生控件
        // -----------------------------------------------------------------

        #[allow(clippy::too_many_arguments)]
        fn add_static(
            &mut self,
            hwnd: HWND,
            rect: Rect,
            text: &str,
            font: HFONT,
            fg: u32,
            align: Align,
            href: Option<String>,
            action: Option<Arc<FuncBox>>,
        ) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let mut style = WS_CHILD | WS_VISIBLE | SS_NOPREFIX;
            style |= match align {
                Align::Center => SS_CENTER,
                Align::Right => SS_RIGHT,
                Align::Left => SS_LEFT,
            };
            if href.is_some() || action.is_some() {
                style |= SS_NOTIFY;
            }
            let class = wide("Static");
            let body = wide(text);
            let ctl = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    body.as_ptr(),
                    style,
                    rect.x,
                    rect.y - self.scroll_y,
                    rect.w.max(1),
                    rect.h.max(1),
                    hwnd,
                    std::ptr::null_mut(),
                    instance(),
                    std::ptr::null(),
                )
            };
            if ctl.is_null() {
                return;
            }
            unsafe {
                SendMessageW(ctl, WM_SETFONT, font as usize, 1);
                SetWindowSubclass(
                    ctl,
                    Some(child_proc),
                    1,
                    if href.is_some() || action.is_some() {
                        1
                    } else {
                        0
                    },
                );
            }
            self.styles.insert(
                ctl as isize,
                ControlStyle {
                    fg,
                    bg: 0,
                    href,
                    action,
                    input_name: None,
                    button: None,
                    font,
                    text: text.to_string(),
                },
            );
            self.controls.push(Control {
                hwnd: ctl as isize,
                rect,
            });
            // 控件创建时 style 还没入表，首帧可能用默认颜色；补一次重绘。
            unsafe {
                InvalidateRect(ctl, std::ptr::null(), 1);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn add_button(
            &mut self,
            hwnd: HWND,
            rect: Rect,
            text: &str,
            font: HFONT,
            kind: ButtonKind,
            ctx: &Ctx,
            href: Option<String>,
            action: Option<Arc<FuncBox>>,
        ) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32;
            let class = wide("Button");
            let body = wide(text);
            let ctl = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    body.as_ptr(),
                    style,
                    rect.x,
                    rect.y - self.scroll_y,
                    rect.w.max(1),
                    rect.h.max(1),
                    hwnd,
                    std::ptr::null_mut(),
                    instance(),
                    std::ptr::null(),
                )
            };
            if ctl.is_null() {
                return;
            }
            unsafe {
                SendMessageW(ctl, WM_SETFONT, font as usize, 1);
                SetWindowSubclass(ctl, Some(child_proc), 1, 0);
            }
            self.styles.insert(
                ctl as isize,
                ControlStyle {
                    fg: ctx.fg,
                    bg: ctx.bg,
                    href,
                    action,
                    input_name: None,
                    button: Some(kind),
                    font,
                    text: text.to_string(),
                },
            );
            self.controls.push(Control {
                hwnd: ctl as isize,
                rect,
            });
            // 控件创建时 style 还没入表，首帧可能用默认颜色；补一次重绘。
            unsafe {
                InvalidateRect(ctl, std::ptr::null(), 1);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn add_edit(
            &mut self,
            hwnd: HWND,
            rect: Rect,
            name: &str,
            placeholder: &str,
            password: bool,
            font: HFONT,
            ctx: &Ctx,
        ) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32;
            if password {
                style |= ES_PASSWORD as u32;
            }
            let class = wide("Edit");
            let empty = wide("");
            let ctl = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    empty.as_ptr(),
                    style,
                    rect.x,
                    rect.y - self.scroll_y,
                    rect.w.max(1),
                    rect.h.max(1),
                    hwnd,
                    std::ptr::null_mut(),
                    instance(),
                    std::ptr::null(),
                )
            };
            if ctl.is_null() {
                return;
            }
            unsafe {
                SendMessageW(ctl, WM_SETFONT, font as usize, 1);
                if !placeholder.is_empty() {
                    let hint = wide(placeholder);
                    SendMessageW(ctl, EM_SETCUEBANNER, 1, hint.as_ptr() as isize);
                }
                SetWindowSubclass(ctl, Some(child_proc), 1, 0);
            }
            self.styles.insert(
                ctl as isize,
                ControlStyle {
                    fg: ctx.theme.text,
                    bg: ctx.theme.surface,
                    href: None,
                    action: None,
                    input_name: Some(name.to_string()),
                    button: None,
                    font,
                    text: placeholder.to_string(),
                },
            );
            self.controls.push(Control {
                hwnd: ctl as isize,
                rect,
            });
            // 控件创建时 style 还没入表，首帧可能用默认颜色；补一次重绘。
            unsafe {
                InvalidateRect(ctl, std::ptr::null(), 1);
            }
        }

        /// 汇总窗口内全部输入框的值（名称 → 文本），供动作函数读取。
        fn collect_input_values(&self) -> String {
            let mut map = serde_json::Map::new();
            for (hwnd, style) in &self.styles {
                let Some(name) = style.input_name.as_ref() else {
                    continue;
                };
                let mut buf = [0u16; 4096];
                let len =
                    unsafe { GetWindowTextW(*hwnd as HWND, buf.as_mut_ptr(), buf.len() as i32) };
                let text = if len > 0 {
                    String::from_utf16_lossy(&buf[..len as usize])
                } else {
                    String::new()
                };
                map.insert(name.clone(), serde_json::Value::String(text));
            }
            serde_json::Value::Object(map).to_string()
        }

        fn destroy_controls(&mut self) {
            for control in self.controls.drain(..) {
                unsafe {
                    DestroyWindow(control.hwnd as HWND);
                }
            }
            self.styles.clear();
        }

        // -----------------------------------------------------------------
        // 重建 / 滚动 / 绘制
        // -----------------------------------------------------------------

        fn rebuild(&mut self, hwnd: HWND) {
            // Win32 在滚动条 / 尺寸变化时可能同步回调 WM_SIZE；重入直接忽略，
            // 由外层这次重建一次性完成布局。
            if self.rebuilding {
                return;
            }
            self.rebuilding = true;
            self.rebuild_inner(hwnd);
            self.rebuilding = false;
        }

        fn rebuild_inner(&mut self, hwnd: HWND) {
            self.destroy_controls();
            self.draws.clear();
            self.clear_dibs();
            self.ensure_metrics(hwnd);
            let Some(doc) = self.doc.take() else {
                return;
            };
            self.theme = Theme::for_doc(&doc);
            self.bg = self.theme.bg;
            let client = client_rect(hwnd);
            let (cw, ch) = (client.w.max(1), client.h.max(1));
            let ctx = Ctx {
                theme: self.theme,
                fg: self.theme.text,
                bg: self.theme.bg,
                hero: false,
                align: Align::Left,
            };
            let used_h = if doc.widgets.len() == 1 {
                let root = &doc.widgets[0];
                let margin = if matches!(
                    root.kind,
                    UiKind::Panel(
                        PanelKind::Page
                            | PanelKind::Fullscreen
                            | PanelKind::Center
                            | PanelKind::CenterCard
                    )
                ) {
                    0
                } else {
                    20
                };
                let size = self.layout(
                    hwnd,
                    root,
                    margin,
                    margin,
                    (cw - margin * 2).max(10),
                    ch,
                    &ctx,
                    true,
                );
                size.h + margin * 2
            } else if doc.widgets.is_empty() {
                0
            } else {
                let pad = 20;
                let mut bottom = pad;
                for widget in &doc.widgets {
                    let size = self.layout(
                        hwnd,
                        widget,
                        pad,
                        bottom,
                        (cw - pad * 2).max(10),
                        0,
                        &ctx,
                        true,
                    );
                    bottom += size.h + 16;
                }
                bottom - 16 + pad
            };
            self.content_h = used_h.max(ch);
            let max_scroll = (self.content_h - ch).max(0);
            let old_scroll = self.scroll_y;
            self.scroll_y = self.scroll_y.clamp(0, max_scroll);
            if self.scroll_y != old_scroll {
                self.move_controls();
            }
            self.update_scrollbar(hwnd, cw, ch);
            self.doc = Some(doc);
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }

        fn clear_dibs(&mut self) {
            for (_, dib) in self.dibs.drain() {
                unsafe {
                    // 先释放内存 DC（解除位图选中），再删除位图。
                    DeleteDC(dib.dc);
                    DeleteObject(dib.bmp as HGDIOBJ);
                }
            }
        }

        fn move_controls(&mut self) {
            for control in &self.controls {
                unsafe {
                    SetWindowPos(
                        control.hwnd as HWND,
                        std::ptr::null_mut(),
                        control.rect.x,
                        control.rect.y - self.scroll_y,
                        control.rect.w,
                        control.rect.h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }

        fn set_scroll(&mut self, hwnd: HWND, next: i32) {
            let client = client_rect(hwnd);
            let max_scroll = (self.content_h - client.h).max(0);
            let next = next.clamp(0, max_scroll);
            if next == self.scroll_y {
                return;
            }
            self.scroll_y = next;
            self.move_controls();
            self.update_scrollbar(hwnd, client.w, client.h);
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }

        fn update_scrollbar(&mut self, hwnd: HWND, cw: i32, ch: i32) {
            let info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: (self.content_h - 1).max(0),
                nPage: ch.max(1) as u32,
                nPos: self.scroll_y,
                nTrackPos: 0,
            };
            unsafe {
                SetScrollInfo(hwnd, SB_VERT, &info, 1);
                let _ = cw;
            }
        }

        fn paint(&mut self, hwnd: HWND) {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if hdc.is_null() {
                return;
            }
            let client = client_rect(hwnd);
            let bg_brush = self.brush(self.bg);
            let rc = RECT {
                left: 0,
                top: 0,
                right: client.w.max(1),
                bottom: client.h.max(1),
            };
            unsafe {
                windows_sys::Win32::Graphics::Gdi::FillRect(hdc, &rc, bg_brush);
                SetBkMode(hdc, windows_sys::Win32::Graphics::Gdi::TRANSPARENT as i32);
            }
            let scroll = self.scroll_y;
            for index in 0..self.draws.len() {
                let draw = self.draws[index].clone();
                match draw {
                    Draw::Round {
                        mut rect,
                        fill,
                        border,
                        radius,
                    } => {
                        rect.y -= scroll;
                        if rect.bottom() < 0 || rect.y > client.h {
                            continue;
                        }
                        self.fill_round(hdc, rect, fill, border, radius);
                    }
                    Draw::Line { mut rect, color } => {
                        rect.y -= scroll;
                        if rect.bottom() < 0 || rect.y > client.h {
                            continue;
                        }
                        self.draw_line(hdc, rect, color);
                    }
                    Draw::Image { mut rect, data } => {
                        rect.y -= scroll;
                        if rect.bottom() < 0 || rect.y > client.h {
                            continue;
                        }
                        self.draw_image(hdc, rect, &data);
                    }
                }
            }
            unsafe {
                EndPaint(hwnd, &ps);
            }
        }

        fn cleanup(&mut self) {
            self.destroy_controls();
            self.clear_dibs();
            self.cleanup_metrics();
            for (_, brush) in self.brushes.drain() {
                unsafe {
                    DeleteObject(brush as HGDIOBJ);
                }
            }
            for (_, pen) in self.pens.drain() {
                unsafe {
                    DeleteObject(pen as HGDIOBJ);
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // 面板参数 / 主题色
    // ---------------------------------------------------------------------

    fn panel_metrics(kind: PanelKind) -> (i32, i32, i32, i32) {
        match kind {
            PanelKind::Page | PanelKind::Fullscreen => (0, 0, 0, 0),
            PanelKind::Container => (24, 20, 16, 1040),
            PanelKind::Header => (24, 16, 8, 0),
            PanelKind::Footer => (24, 16, 8, 0),
            PanelKind::Main => (24, 20, 20, 0),
            PanelKind::Nav => (16, 12, 12, 0),
            PanelKind::Aside => (16, 16, 8, 240),
            PanelKind::Section => (0, 0, 16, 0),
            PanelKind::Card => (20, 20, 12, 0),
            PanelKind::Row => (0, 0, 12, 0),
            PanelKind::Col => (0, 0, 8, 0),
            PanelKind::Grid => (0, 0, 16, 0),
            PanelKind::Form => (0, 0, 12, 0),
            PanelKind::Center => (24, 24, 16, 760),
            PanelKind::CenterCard => (28, 28, 12, 480),
            PanelKind::Plain => (0, 0, 8, 0),
        }
    }

    fn panel_fill(kind: PanelKind, flat: bool, hero: bool, theme: Theme) -> Option<u32> {
        match kind {
            PanelKind::Card => {
                if hero {
                    Some(theme.hero_bg)
                } else if flat {
                    None
                } else {
                    Some(theme.surface)
                }
            }
            PanelKind::Aside | PanelKind::CenterCard => Some(theme.surface),
            _ => None,
        }
    }

    fn panel_border(kind: PanelKind, flat: bool, hero: bool, theme: Theme) -> Option<u32> {
        match kind {
            PanelKind::Card => {
                if flat || hero {
                    None
                } else {
                    Some(theme.border)
                }
            }
            PanelKind::Aside | PanelKind::CenterCard => Some(theme.border),
            _ => None,
        }
    }

    fn panel_radius(kind: PanelKind, flat: bool, hero: bool) -> i32 {
        match kind {
            PanelKind::Card => {
                if flat {
                    0
                } else if hero {
                    14
                } else {
                    12
                }
            }
            PanelKind::CenterCard => 16,
            _ => 0,
        }
    }

    fn button_colors(
        kind: ButtonKind,
        theme: Theme,
        pressed: bool,
        disabled: bool,
        parent_bg: u32,
    ) -> (u32, u32, Option<u32>) {
        if disabled {
            return (0xE5E7EB, 0x9CA3AF, None);
        }
        let (bg, fg, border) = match kind {
            ButtonKind::Primary => (theme.primary, theme.primary_text, None),
            ButtonKind::Secondary => (theme.surface, theme.primary, Some(theme.primary)),
            ButtonKind::Success => (0x16A34A, 0xFFFFFF, None),
            ButtonKind::Warning => (0xD97706, 0xFFFFFF, None),
            ButtonKind::Danger => (0xDC2626, 0xFFFFFF, None),
            ButtonKind::Ghost => (parent_bg, theme.primary, Some(theme.border)),
            ButtonKind::Default => (theme.surface, theme.text, Some(theme.border)),
        };
        if pressed {
            (darken(bg), fg, border)
        } else {
            (bg, fg, border)
        }
    }

    fn darken(color: u32) -> u32 {
        let r = ((color >> 16) & 0xFF) as u32;
        let g = ((color >> 8) & 0xFF) as u32;
        let b = (color & 0xFF) as u32;
        ((r * 9 / 10) << 16) | ((g * 9 / 10) << 8) | (b * 9 / 10)
    }

    // ---------------------------------------------------------------------
    // Win32 辅助
    // ---------------------------------------------------------------------

    fn wide(text: &str) -> Vec<u16> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        units
    }

    fn colorref(color: u32) -> COLORREF {
        ((color & 0x0000FF) << 16) | (color & 0x00FF00) | ((color >> 16) & 0x0000FF)
    }

    fn instance() -> HINSTANCE {
        unsafe { GetModuleHandleW(std::ptr::null()) }
    }

    fn client_rect(hwnd: HWND) -> Rect {
        let mut rc = RECT::default();
        unsafe {
            GetClientRect(hwnd, &mut rc);
        }
        Rect {
            x: rc.left,
            y: rc.top,
            w: rc.right - rc.left,
            h: rc.bottom - rc.top,
        }
    }

    fn ensure_class() -> std::result::Result<(), String> {
        static ONCE: OnceLock<std::result::Result<(), String>> = OnceLock::new();
        ONCE.get_or_init(|| unsafe {
            let name = wide("NebulaUiWindow");
            let mut wc = WNDCLASSEXW::default();
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.style = CS_HREDRAW | CS_VREDRAW;
            wc.lpfnWndProc = Some(wnd_proc);
            wc.hInstance = instance();
            wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            wc.lpszClassName = name.as_ptr();
            let atom = RegisterClassExW(&wc);
            if atom == 0 {
                let code = GetLastError();
                if code != ERROR_CLASS_ALREADY_EXISTS {
                    return Err(format!("注册窗口类失败: {code}"));
                }
            }
            Ok(())
        })
        .clone()
    }

    fn create_window(
        title_slot: &Arc<Mutex<String>>,
        doc_slot: &Arc<Mutex<Option<UiDoc>>>,
        width: i32,
        height: i32,
        action: Arc<Mutex<UiActionHandler>>,
    ) -> std::result::Result<HWND, String> {
        ensure_class()?;
        let state = Box::new(WindowState::new(
            doc_slot.clone(),
            title_slot.clone(),
            action,
        ));
        let state_ptr = Box::into_raw(state);
        let title = title_slot.lock().unwrap().clone();
        let title = wide(&title);
        let class = wide("NebulaUiWindow");

        let style = WS_OVERLAPPEDWINDOW | WS_VSCROLL | WS_CLIPCHILDREN;
        let dpi = unsafe { GetDpiForSystem().max(96) };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: width.max(320),
            bottom: height.max(240),
        };
        unsafe {
            AdjustWindowRectExForDpi(&mut rc, style, 0, 0, dpi);
        }
        let win_w = (rc.right - rc.left).max(320);
        let win_h = (rc.bottom - rc.top).max(240);
        let mut work = RECT::default();
        unsafe {
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
        }
        let x = work.left + ((work.right - work.left - win_w) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - win_h) / 2).max(0);

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                style,
                x,
                y,
                win_w,
                win_h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance(),
                state_ptr as *const c_void,
            )
        };
        if hwnd.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!("创建窗口失败: {code}"));
        }
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        Ok(hwnd)
    }

    fn message_loop() {
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // 自定义消息：文档已更新。
    const WM_APP_UPDATE: u32 = WM_APP + 1;

    unsafe extern "system" fn child_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        if msg == WM_MOUSEWHEEL {
            let parent = GetParent(hwnd);
            if !parent.is_null() {
                return SendMessageW(parent, WM_MOUSEWHEEL, wparam, lparam);
            }
        }
        if msg == WM_SETCURSOR && data == 1 {
            // 链接显示手型光标。
            if (lparam as u32) & 0xFFFF == HTCLIENT {
                let hand = LoadCursorW(std::ptr::null_mut(), IDC_HAND);
                if !hand.is_null() {
                    windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(hand);
                    return 1;
                }
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            // WM_NCCREATE 的 lParam 是 CREATESTRUCTW，创建参数在 lpCreateParams 里。
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;
        match msg {
            WM_CREATE => {
                state.doc = state.doc_slot.lock().unwrap().take();
                state.ensure_metrics(hwnd);
                let title = state.title_slot.lock().unwrap().clone();
                let wide_title = wide(&title);
                SetWindowTextW(hwnd, wide_title.as_ptr());
                state.rebuild(hwnd);
                0
            }
            WM_SIZE => {
                if !state.in_size_move {
                    state.rebuild(hwnd);
                }
                0
            }
            WM_ENTERSIZEMOVE => {
                state.in_size_move = true;
                0
            }
            WM_EXITSIZEMOVE => {
                state.in_size_move = false;
                state.rebuild(hwnd);
                0
            }
            WM_DPICHANGED => {
                let suggested = &*(lparam as *const RECT);
                state.in_size_move = true;
                state.cleanup_metrics();
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                state.in_size_move = false;
                state.rebuild(hwnd);
                0
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lparam as *mut MINMAXINFO);
                info.ptMinTrackSize.x = 360;
                info.ptMinTrackSize.y = 240;
                0
            }
            WM_PAINT => {
                state.paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
                let hdc = wparam as HDC;
                let ctl = lparam as HWND;
                let Some(style) = state.styles.get(&(ctl as isize)) else {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                };
                let (fg, bg) = (style.fg, style.bg);
                match msg {
                    WM_CTLCOLORSTATIC => {
                        SetTextColor(hdc, colorref(fg));
                        SetBkMode(hdc, windows_sys::Win32::Graphics::Gdi::TRANSPARENT as i32);
                        GetStockObject(windows_sys::Win32::Graphics::Gdi::NULL_BRUSH) as LRESULT
                    }
                    WM_CTLCOLOREDIT => {
                        SetTextColor(hdc, colorref(fg));
                        SetBkColor(hdc, colorref(bg));
                        state.brush(bg) as LRESULT
                    }
                    _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }
            WM_DRAWITEM => {
                let item = &*(lparam as *const DRAWITEMSTRUCT);
                if item.CtlType == windows_sys::Win32::UI::Controls::ODT_BUTTON {
                    let Some(style) = state.styles.get(&(item.hwndItem as isize)) else {
                        return 0;
                    };
                    let kind = style.button.unwrap_or(ButtonKind::Default);
                    let (fg_parent, text, font) = (style.bg, style.text.clone(), style.font);
                    let pressed = item.itemState & ODS_SELECTED != 0;
                    let disabled = item.itemState & ODS_DISABLED != 0;
                    let (fill, fg, border) =
                        button_colors(kind, state.theme, pressed, disabled, fg_parent);
                    let rect = Rect {
                        x: item.rcItem.left,
                        y: item.rcItem.top,
                        w: item.rcItem.right - item.rcItem.left,
                        h: item.rcItem.bottom - item.rcItem.top,
                    };
                    state.fill_round(item.hDC, rect, fill, border, 8);
                    let text = wide(&text);
                    let old = SelectObject(item.hDC, font as HGDIOBJ);
                    SetBkMode(
                        item.hDC,
                        windows_sys::Win32::Graphics::Gdi::TRANSPARENT as i32,
                    );
                    SetTextColor(item.hDC, colorref(fg));
                    let mut rc = item.rcItem;
                    DrawTextW(
                        item.hDC,
                        text.as_ptr(),
                        -1,
                        &mut rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(item.hDC, old);
                    if item.itemState & ODS_FOCUS != 0 {
                        // 焦点状态用轻量下划线提示，避免额外 GDI 调用。
                        let underline = Rect {
                            x: rect.x + 10,
                            y: rect.y + rect.h - 5,
                            w: (rect.w - 20).max(1),
                            h: 1,
                        };
                        state.draw_line(item.hDC, underline, fg);
                    }
                }
                0
            }
            WM_COMMAND => {
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                let ctl = lparam as HWND;
                if code == windows_sys::Win32::UI::WindowsAndMessaging::BN_CLICKED && !ctl.is_null()
                {
                    if let Some(style) = state.styles.get(&(ctl as isize)) {
                        let action = style.action.clone();
                        let control = style.text.clone();
                        let href = style.href.clone();
                        if let Some(function) = action {
                            let event = UiActionEvent {
                                function,
                                event: "点击".to_string(),
                                control,
                                values: state.collect_input_values(),
                            };
                            if let Ok(handler) = state.action.lock() {
                                handler(event);
                            }
                        } else if let Some(href) = href {
                            open_url(&href);
                        }
                    }
                }
                0
            }
            WM_VSCROLL => {
                let code = (wparam & 0xFFFF) as i32;
                let client = client_rect(hwnd);
                let page = (client.h - 48).max(40);
                let next = match code {
                    SB_LINEUP => state.scroll_y - 48,
                    SB_LINEDOWN => state.scroll_y + 48,
                    SB_PAGEUP => state.scroll_y - page,
                    SB_PAGEDOWN => state.scroll_y + page,
                    SB_THUMBTRACK | SB_THUMBPOSITION => ((wparam >> 16) as i16) as i32,
                    SB_TOP => 0,
                    SB_BOTTOM => state.content_h,
                    _ => state.scroll_y,
                };
                state.set_scroll(hwnd, next);
                0
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) as i16) as i32;
                let step = -delta / 120 * 60;
                state.set_scroll(hwnd, state.scroll_y + step);
                0
            }
            WM_KEYDOWN => {
                if GetFocus() == hwnd {
                    let client = client_rect(hwnd);
                    let page = (client.h - 48).max(40);
                    let key = wparam as u16;
                    let next = match key {
                        VK_PRIOR => state.scroll_y - page,
                        VK_NEXT => state.scroll_y + page,
                        VK_HOME => 0,
                        VK_END => state.content_h,
                        _ => state.scroll_y,
                    };
                    state.set_scroll(hwnd, next);
                }
                0
            }
            WM_APP_UPDATE => {
                if let Some(doc) = state.doc_slot.lock().unwrap().take() {
                    state.doc = Some(doc);
                }
                let title = state.title_slot.lock().unwrap().clone();
                let wide_title = wide(&title);
                SetWindowTextW(hwnd, wide_title.as_ptr());
                state.rebuild(hwnd);
                // 逐帧刷新（$窗口.刷新$）不能抢焦点：这里只重绘，不调用 SetForegroundWindow。
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                state.cleanup();
                PostQuitMessage(0);
                0
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn open_url(url: &str) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        let allowed = url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("mailto:")
            || url.starts_with("file://")
            || std::path::Path::new(url).is_absolute();
        if !allowed {
            return;
        }
        if url.starts_with("http://") || url.starts_with("https://") {
            if crate::security::capability::check(crate::security::capability::Cap::UiBrowser, url, "创建窗口.显示")
                .is_err()
            {
                return;
            }
        }
        let op = wide("open");
        let file = wide(url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}
