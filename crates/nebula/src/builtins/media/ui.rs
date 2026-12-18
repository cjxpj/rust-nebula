//! 统一 UI 的中立组件树。
//!
//! `$创建窗口$` 只负责把界面描述成一棵与渲染目标无关的组件树：
//! - `获取` 把同一棵树渲染成网页 HTML（见 `ext.rs` 的 HTML 构建器）；
//! - `显示` 把同一棵树交给 Windows 原生窗口渲染（见 `ui_native.rs`，Win32 控件 / GDI）。
//!
//! 本模块不依赖任何窗口 API，可安全用于非 Windows 构建。

use std::sync::Arc;

use crate::runtime::core::model::FuncBox;

/// 主题：深色 / 浅色。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ThemeKind {
    Light,
    Dark,
}

/// 水平对齐方式。
#[allow(dead_code)] // `Right` 预留给自定义对齐类名。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

/// 布局容器类型，与 `创建布局` 的名称一一对应。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PanelKind {
    Page,
    Fullscreen,
    Container,
    Header,
    Footer,
    Main,
    Nav,
    Aside,
    Section,
    Card,
    Row,
    Col,
    Grid,
    Form,
    Center,
    CenterCard,
    Plain,
}

/// 按钮样式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ButtonKind {
    Default,
    Primary,
    Secondary,
    Success,
    Warning,
    Danger,
    Ghost,
}

/// 文本语义。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TextKind {
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    Paragraph,
    Link,
    Brand,
    Badge,
    Lead,
    Icon,
}

/// 组件类型。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UiKind {
    Panel(PanelKind),
    Text(TextKind),
    Button(ButtonKind),
    Input,
    Image,
    Divider,
}

/// 输入框描述。
#[cfg_attr(not(windows), allow(dead_code))] // 字段仅由 Windows 原生窗口渲染读取。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiInput {
    pub name: String,
    pub placeholder: String,
    pub password: bool,
}

/// 已解码的图片（BGRA，供 Win32 `CreateDIBSection` / `AlphaBlend` 直接使用）。
#[cfg_attr(not(windows), allow(dead_code))] // 字段仅由 Windows 原生窗口渲染读取。
#[derive(Debug)]
pub(crate) struct ImageData {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 图片描述；`data` 为空表示解码失败或远程地址，原生窗口退化为替代文字。
#[cfg_attr(not(windows), allow(dead_code))] // 字段仅由 Windows 原生窗口渲染读取。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiImage {
    pub alt: String,
    pub data: Option<Arc<ImageData>>,
}

/// 一个统一 UI 组件。
#[cfg_attr(not(windows), allow(dead_code))] // 文本 / 链接 / 输入 / 图片字段仅由 Windows 原生窗口渲染读取。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiWidget {
    pub kind: UiKind,
    pub text: String,
    pub children: Vec<UiWidget>,
    pub align: Align,
    pub muted: bool,
    pub flat: bool,
    pub space_between: bool,
    pub hero: bool,
    pub href: Option<String>,
    /// 绑定的函数值（`%函数@名%`）：网页端按函数名写 `onclick`，
    /// 原生窗口点击时直接调用该函数值。
    pub action: Option<Arc<FuncBox>>,
    pub input: Option<UiInput>,
    pub image: Option<UiImage>,
}

/// 原生窗口控件触发的动作。
#[derive(Clone)]
pub(crate) struct UiActionEvent {
    /// 要执行的词库函数值。
    pub function: Arc<FuncBox>,
    /// 事件名：目前只有 `点击`。
    pub event: String,
    /// 触发控件文本（按钮 / 链接文本）。
    pub control: String,
    /// 窗口内全部输入框的值，JSON 对象（名称 → 值）。
    pub values: String,
}

/// 原生窗口动作处理器：在窗口线程里被调用，负责派发到词库执行。
pub(crate) type UiActionHandler = Arc<dyn Fn(UiActionEvent) + Send + Sync>;

impl Default for UiKind {
    fn default() -> Self {
        UiKind::Panel(PanelKind::Plain)
    }
}

impl UiWidget {
    /// 新建一个空容器。
    pub fn panel(kind: PanelKind) -> Self {
        UiWidget {
            kind: UiKind::Panel(kind),
            ..Default::default()
        }
    }

    /// 新建一个文本组件。
    pub fn text(kind: TextKind, text: impl Into<String>) -> Self {
        UiWidget {
            kind: UiKind::Text(kind),
            text: text.into(),
            ..Default::default()
        }
    }

    /// 该组件在行布局里是否按内联元素排布（按钮 / 链接 / 图片）。
    #[cfg_attr(not(windows), allow(dead_code))] // 仅 Windows 原生窗口布局调用。
    pub fn is_inline(&self) -> bool {
        matches!(
            self.kind,
            UiKind::Button(_) | UiKind::Image | UiKind::Text(TextKind::Link)
        )
    }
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

/// 一份完整界面。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiDoc {
    pub theme: ThemeKind,
    /// `设置背景 <颜色>` 写入的 body 背景色（0xRRGGBB）；渐变等无法解析时为空。
    pub background: Option<u32>,
    pub widgets: Vec<UiWidget>,
}

impl Default for ThemeKind {
    fn default() -> Self {
        ThemeKind::Light
    }
}

impl Default for Align {
    fn default() -> Self {
        Align::Left
    }
}

/// 解析图片地址并解码为 BGRA。
///
/// 支持本地文件、`file://` 与 `data:image/...;base64,...`；远程 http(s) 图片
/// 交给网页端渲染，原生窗口显示替代文字（避免窗口线程阻塞在网络上）。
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
    } else if let Some(rest) = src
        .strip_prefix("http://")
        .or_else(|| src.strip_prefix("https://"))
    {
        let _ = rest;
        return None;
    } else {
        let path = src.strip_prefix("file://").unwrap_or(src);
        std::fs::read(path).ok()?
    };
    decode_image_bytes(&bytes)
}

/// 把图片字节解码成 BGRA（PNG / JPG / GIF 等，格式交给 image 识别）。
///
/// 供 `$窗口.设置图像$` 直接使用内存里的画面，免去落盘与 base64 往返。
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
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(Arc::new(ImageData {
        width: w,
        height: h,
        bgra,
    }))
}
