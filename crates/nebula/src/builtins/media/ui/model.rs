//! 统一 UI 的中立数据模型：Html 构建器与三个原生窗口后端都消费同一棵组件树。

use std::sync::Arc;

use crate::runtime::core::model::FuncBox;

/// 主题：深色 / 浅色。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ThemeKind {
    #[default]
    Light,
    Dark,
}

/// 水平对齐方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// 布局方向（CSS `flex-direction` 可覆盖内置面板方向）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Axis {
    Row,
    Col,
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
    /// `设置原始` 解析出来的片段容器：零内边距、零间距、透明背景。
    Fragment,
}

/// 按钮样式。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ButtonKind {
    #[default]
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
    Textarea,
    Checkbox,
    Select,
    Progress,
    Table,
    Tabs,
    Options,
    Image,
    Divider,
}

impl Default for UiKind {
    fn default() -> Self {
        UiKind::Panel(PanelKind::Plain)
    }
}

/// 四边尺寸（像素）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Edges {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Edges {
    pub fn all(v: i32) -> Self {
        Edges {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }
    pub fn horizontal(&self) -> i32 {
        self.left + self.right
    }
    pub fn vertical(&self) -> i32 {
        self.top + self.bottom
    }
}

/// 控件解析后的最终样式（内置类名默认值 + `设置样式` 规则 + 行内 `style`）。
#[derive(Clone, Debug)]
pub(crate) struct UiStyle {
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub min_width: Option<i32>,
    pub min_height: Option<i32>,
    pub max_width: Option<i32>,
    pub max_height: Option<i32>,
    /// 弹性伸展权重（列方向占剩余高度、行方向占剩余宽度）。
    pub grow: f32,
    pub padding: Option<Edges>,
    pub margin: Edges,
    pub gap: Option<i32>,
    pub background: Option<u32>,
    pub background_gradient: Option<(u32, u32)>,
    pub color: Option<u32>,
    pub border_color: Option<u32>,
    pub border_width: Option<i32>,
    pub radius: Option<i32>,
    pub font_size: Option<i32>,
    pub bold: Option<bool>,
    pub underline: Option<bool>,
    pub align: Option<Align>,
    pub muted: bool,
    pub flat: bool,
    pub space_between: bool,
    pub hero: bool,
    pub hidden: bool,
    pub opacity: f32,
    pub direction: Option<Axis>,
}

impl Default for UiStyle {
    fn default() -> Self {
        UiStyle {
            width: None,
            height: None,
            min_width: None,
            min_height: None,
            max_width: None,
            max_height: None,
            grow: 0.0,
            padding: None,
            margin: Edges::default(),
            gap: None,
            background: None,
            background_gradient: None,
            color: None,
            border_color: None,
            border_width: None,
            radius: None,
            font_size: None,
            bold: None,
            underline: None,
            align: None,
            muted: false,
            flat: false,
            space_between: false,
            hero: false,
            hidden: false,
            opacity: 1.0,
            direction: None,
        }
    }
}

/// 输入框类型（HTML `<input type>` 的常用子集）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum InputType {
    #[default]
    Text,
    Password,
    Number,
    Email,
    Tel,
    Url,
    Search,
    Range,
}

impl InputType {
    pub fn parse(raw: &str) -> InputType {
        match raw.trim().to_ascii_lowercase().as_str() {
            "password" => InputType::Password,
            "number" => InputType::Number,
            "email" => InputType::Email,
            "tel" => InputType::Tel,
            "url" => InputType::Url,
            "search" => InputType::Search,
            "range" => InputType::Range,
            _ => InputType::Text,
        }
    }
}

/// 输入框描述。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiInput {
    pub name: String,
    pub placeholder: String,
    pub value: String,
    pub input_type: InputType,
    pub readonly: bool,
    pub disabled: bool,
    /// 滑块输入的最小值 / 最大值 / 步长。
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
}

impl UiInput {
    pub fn password(&self) -> bool {
        self.input_type == InputType::Password
    }
}

/// 复选框状态描述。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiCheckbox {
    pub name: String,
    pub checked: bool,
    pub disabled: bool,
    /// 稳定状态键（名称优先，缺省用标签文本）。
    pub key: String,
}

/// 表格描述：表头与按列排列的单元格文本。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiTable {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// 标签页 / 选项列表描述。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiItems {
    pub items: Vec<String>,
    pub selected: String,
}

/// 下拉框描述。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiSelect {
    pub name: String,
    pub items: Vec<String>,
    pub selected: String,
    pub key: String,
}

/// 进度条描述。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct UiProgress {
    pub value: f64,
    pub max: f64,
}

/// 已解码的图片（BGRA 直通，自绘 / Win32 均可直接用）。
#[derive(Debug)]
pub(crate) struct ImageData {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 图片描述；`data` 为空表示加载中或失败，原生窗口显示替代文字。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiImage {
    pub src: String,
    pub alt: String,
    pub data: Option<Arc<ImageData>>,
}

/// 入场动画类型。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AnimationKind {
    Up,
    Fade,
    Zoom,
    /// 逐字加载：文本按字符依次显现。
    Typewriter,
    /// 渐变：文字颜色 / 渐变流动。
    Gradient,
}

/// 入场动画配置（挂在触发动画的组件及其子树上）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct UiAnimation {
    pub kind: AnimationKind,
    pub delay_ms: u32,
    pub duration_ms: u32,
}

/// 一个统一 UI 组件。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiWidget {
    pub kind: UiKind,
    pub text: String,
    pub children: Vec<UiWidget>,
    pub style: UiStyle,
    pub href: Option<String>,
    /// 绑定的函数值（`%函数@名%`）：网页端按动作编号 POST，原生窗口直接调用。
    pub action: Option<Arc<FuncBox>>,
    pub input: Option<UiInput>,
    pub checkbox: Option<UiCheckbox>,
    pub select: Option<UiSelect>,
    pub progress: Option<UiProgress>,
    pub table: Option<UiTable>,
    pub items: Option<UiItems>,
    pub image: Option<UiImage>,
    pub animation: Option<UiAnimation>,
    /// `设置实时时间` 的格式串；原生绘制时按当前时间实时求值。
    pub time_format: Option<String>,
}

impl UiWidget {
    pub fn panel(kind: PanelKind) -> Self {
        UiWidget {
            kind: UiKind::Panel(kind),
            ..Default::default()
        }
    }

    pub fn text(kind: TextKind, text: impl Into<String>) -> Self {
        UiWidget {
            kind: UiKind::Text(kind),
            text: text.into(),
            ..Default::default()
        }
    }

    /// 组件显示文本：实时时间节点在前缀文本后拼接当前格式化时间。
    pub fn live_text(&self) -> String {
        match &self.time_format {
            Some(fmt) => format!("{}{}", self.text, crate::builtins::time::format_time_now(fmt)),
            None => self.text.clone(),
        }
    }

    /// 该组件在列布局里是否按内联流排布（按钮 / 链接 / 图片）。
    pub fn is_inline(&self) -> bool {
        matches!(
            self.kind,
            UiKind::Button(_) | UiKind::Image | UiKind::Text(TextKind::Link)
        )
    }
}

/// 原生窗口控件或窗口本身触发的动作。
#[derive(Clone)]
pub(crate) struct UiActionEvent {
    /// 要执行的词库函数值。
    pub function: Arc<FuncBox>,
    /// 事件名：`点击` / `改变` / 窗口事件（`按下` / `松开` / `右键` / `拖动开始` / `拖动结束`）。
    pub event: String,
    /// 触发控件文本（按钮 / 链接 / 选项 / 标签文本）；窗口事件为空串。
    pub control: String,
    /// 窗口内全部表单控件的值，JSON 对象（名称 → 值）。
    pub values: String,
    /// 事件横坐标（控件事件为窗口内逻辑像素；拖动结束为窗口左上角屏幕逻辑像素）。
    pub x: i32,
    /// 事件纵坐标（控件事件为窗口内逻辑像素；拖动结束为窗口左上角屏幕逻辑像素）。
    pub y: i32,
}

/// 原生窗口动作处理器：在窗口线程里被调用，负责派发到词库执行。
pub(crate) type UiActionHandler = Arc<dyn Fn(UiActionEvent) + Send + Sync>;

/// 窗口背景。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Background {
    Solid(u32),
    Gradient(u32, u32),
}

/// 相对窗口创建的方向。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WindowDirection {
    Up,
    Down,
    Left,
    Right,
}

/// 新窗口相对锚点窗口的贴靠位置。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct WindowPlacement {
    /// 锚点窗口 id（`创建窗口` 返回对象所属窗口）。
    pub anchor: u64,
    pub direction: WindowDirection,
}

/// 一份完整界面。
#[derive(Clone, Debug, Default)]
pub(crate) struct UiDoc {
    pub theme: ThemeKind,
    pub background: Option<Background>,
    /// 窗口创建时的左上角屏幕坐标（逻辑像素，优先级高于 `placement`）。
    pub position: Option<(i32, i32)>,
    /// 相对窗口创建时的贴靠信息（仅首次显示定位使用）。
    pub placement: Option<WindowPlacement>,
    /// CSS `body { color: ... }` 或行内 body 样式给出的默认前景色。
    pub foreground: Option<u32>,
    /// `设置图标` 解码后的窗口图标。
    pub icon: Option<Arc<ImageData>>,
    /// `设置图标` 的原始地址（远程图标异步加载完成后据此补全）。
    pub icon_src: Option<String>,
    /// 无边框窗口（去掉标题栏与缩放边框，按弹出式窗口创建）。
    pub frameless: bool,
    /// 始终置顶。
    pub topmost: bool,
    /// 逐像素透明背景（窗口帧带 alpha 通道，一般搭配无边框）。
    pub transparent: bool,
    /// 按住窗口空白处可直接拖动窗口。
    pub draggable: bool,
    /// 窗口级事件绑定的函数值（`设置窗口事件`）。
    pub window_action: Option<Arc<FuncBox>>,
    /// 拖动结束自动吸附屏幕工作区边缘（`设置吸附`；仅 Windows 壳使用）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub snap: bool,
    /// 吸附后与工作区边缘的留白（逻辑像素）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub snap_margin: i32,
    /// 距工作区边缘多少逻辑像素内触发吸附。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub snap_zone: i32,
    pub widgets: Vec<UiWidget>,
}
