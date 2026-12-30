//! 跨平台布局引擎：把原生组件树排成绘制指令、可点击区域与表单控件定义。
//!
//! 三个桌面平台共用同一份布局结果；按职责拆为：
//! - `mod.rs`：布局上下文、根布局、尺寸 / 样式包装与内联文本 / 按钮 / 输入等基础控件；
//! - `containers.rs`：面板内边距 / 行 / 列 / 网格 / 内联流；
//! - `data.rs`：表格 / 标签页 / 选项列表；
//! - `basic.rs`：复选框 / 下拉框 / 进度条 / 图片 / 分割线 / 多行输入。

mod basic;
mod containers;
mod data;

use std::sync::Arc;

use ab_glyph::FontRef;

use crate::builtins::ui::image::load_bundled_font;
use crate::builtins::ui::model::{
    Align, ButtonKind, InputType, PanelKind, TextKind, UiDoc, UiKind, UiWidget,
};
use crate::builtins::ui::style::{button_colors, Theme};
use crate::runtime::core::model::FuncBox;

use super::paint::{
    measure_text, text_width, AnimRef, DrawItem, DrawOp, InputOp, Rect, TextMetrics, TextOp,
};

/// 一个输入框 / 多行输入框的表单定义。
#[derive(Clone)]
pub(crate) struct InputDef {
    pub name: String,
    pub value: String,
    pub placeholder: String,
    pub input_type: InputType,
    pub readonly: bool,
    pub disabled: bool,
    pub multiline: bool,
    /// 内容坐标下的文本区矩形（窗口绘制时减滚动偏移）。
    pub rect: Rect,
    pub size: i32,
    /// 失焦 / 回车提交时触发的动作函数。
    pub action: Option<Arc<FuncBox>>,
}

#[derive(Clone)]
pub(crate) struct CheckboxDef {
    pub key: String,
    pub name: String,
    pub checked: bool,
    /// 勾选框方块（内容坐标）。
    pub box_rect: Rect,
    pub checked_fill: u32,
    pub unchecked_fill: u32,
    pub border: u32,
    pub radius: i32,
    pub check_color: u32,
}

#[derive(Clone)]
pub(crate) struct SelectBox {
    pub key: String,
    pub name: String,
    pub items: Vec<String>,
    pub selected: String,
    pub rect: Rect,
    pub text_rect: Rect,
    pub size: i32,
    pub color: u32,
    pub muted_color: u32,
    pub action: Option<Arc<FuncBox>>,
}

#[derive(Clone)]
pub(crate) enum HitKind {
    Input(String),
    Range(String),
    Click {
        action: Option<Arc<FuncBox>>,
        href: Option<String>,
        control: String,
    },
    Checkbox {
        key: String,
        control: String,
        action: Option<Arc<FuncBox>>,
        disabled: bool,
    },
    Select {
        key: String,
    },
}

#[derive(Clone)]
pub(crate) struct RangeDef {
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub value: f64,
    pub rect: Rect,
    pub action: Option<Arc<FuncBox>>,
    pub disabled: bool,
    pub track: u32,
    pub fill: u32,
    pub thumb: u32,
    pub border: u32,
}

#[derive(Clone)]
pub(crate) struct Hit {
    pub rect: Rect,
    pub kind: HitKind,
}

pub(crate) struct LayoutResult {
    pub ops: Vec<DrawItem>,
    pub hits: Vec<Hit>,
    pub inputs: Vec<InputDef>,
    pub ranges: Vec<RangeDef>,
    pub checkboxes: Vec<CheckboxDef>,
    pub selects: Vec<SelectBox>,
    pub content_h: i32,
    /// 最长动画总时长（毫秒）；0 表示无动画。
    pub max_anim_ms: u32,
    /// 实时时间文本指令：(绘制指令下标, 前缀文本, 格式串)，绘制前按当前时间刷新文本。
    pub time_ops: Vec<(usize, String, String)>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Size {
    pub w: i32,
    pub h: i32,
}

/// 布局上下文。
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub theme: Theme,
    pub fg: u32,
    pub bg: u32,
    pub hero: bool,
    pub align: Align,
}

impl Ctx {
    pub fn effective_align(&self, widget: &UiWidget) -> Align {
        widget.style.align.unwrap_or(self.align)
    }
}

/// 布局器：持有已产出的绘制指令与交互区域。
pub(crate) struct Lay {
    pub ops: Vec<DrawItem>,
    pub hits: Vec<Hit>,
    pub inputs: Vec<InputDef>,
    pub ranges: Vec<RangeDef>,
    pub checkboxes: Vec<CheckboxDef>,
    pub selects: Vec<SelectBox>,
    pub font: Option<FontRef<'static>>,
    pub anims: Vec<AnimRef>,
    opacity_stack: Vec<f32>,
    pub max_anim_ms: u32,
    pub time_ops: Vec<(usize, String, String)>,
}

impl Lay {
    pub(crate) fn new() -> Lay {
        Lay {
            ops: Vec::new(),
            hits: Vec::new(),
            inputs: Vec::new(),
            ranges: Vec::new(),
            checkboxes: Vec::new(),
            selects: Vec::new(),
            font: load_bundled_font(),
            anims: Vec::new(),
            opacity_stack: Vec::new(),
            max_anim_ms: 0,
            time_ops: Vec::new(),
        }
    }

    pub(crate) fn opacity(&self) -> f32 {
        self.opacity_stack.iter().copied().product::<f32>().clamp(0.0, 1.0)
    }

    pub(crate) fn push_op(&mut self, op: DrawOp) {
        self.ops.push(DrawItem {
            op,
            anims: self.anims.clone(),
            opacity: self.opacity(),
        });
    }

    pub(crate) fn push_hit(&mut self, rect: Rect, kind: HitKind) {
        self.hits.push(Hit { rect, kind });
    }

    pub(crate) fn measure(&self, size: i32, text: &str, wrap_w: i32) -> TextMetrics {
        match &self.font {
            Some(font) => measure_text(font, size, text, wrap_w),
            None => {
                let line_h = size + 4;
                let w = text.chars().count() as i32 * (size / 2).max(1);
                TextMetrics {
                    w: if wrap_w > 0 { w.min(wrap_w) } else { w },
                    h: line_h,
                    line_h,
                }
            }
        }
    }

    pub(crate) fn width_of(&self, size: i32, text: &str) -> i32 {
        match &self.font {
            Some(font) => text_width(font, size, text),
            None => text.chars().count() as i32 * (size / 2).max(1),
        }
    }

    /// 计算组件内文字颜色（应用样式覆盖与主题语义）。
    pub(crate) fn text_color(&self, widget: &UiWidget, kind: TextKind, ctx: &Ctx) -> u32 {
        let st = &widget.style;
        if ctx.hero {
            if st.muted {
                ctx.theme.hero_muted
            } else {
                st.color.unwrap_or(ctx.theme.hero_text)
            }
        } else if st.muted {
            ctx.theme.muted
        } else if let Some(c) = st.color {
            c
        } else {
            match kind {
                TextKind::Link => ctx.theme.primary,
                TextKind::Badge => ctx.theme.badge_text,
                _ => ctx.fg,
            }
        }
    }
}

/// 根布局入口。
pub(crate) fn build_layout(doc: &UiDoc, width: i32, height: i32) -> LayoutResult {
    let theme = Theme::for_kind(doc.theme);
    let mut lay = Lay::new();
    let ctx = Ctx {
        theme,
        fg: doc.foreground.unwrap_or(theme.text),
        bg: theme.bg,
        hero: false,
        align: Align::Left,
    };
    let (w, h) = (width.max(1), height.max(1));
    let used_h = if doc.widgets.len() == 1 {
        let root = &doc.widgets[0];
        let margin = if matches!(
            root.kind,
            UiKind::Panel(
                PanelKind::Page
                    | PanelKind::Fullscreen
                    | PanelKind::Center
                    | PanelKind::CenterCard
                    | PanelKind::Fragment
            ) | UiKind::Image
        ) {
            0
        } else {
            20
        };
        let avail_h = if margin > 0 {
            (h - margin * 2).max(1)
        } else {
            h
        };
        let size = lay.layout(
            root,
            margin,
            margin,
            (w - margin * 2).max(10),
            avail_h,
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
            let size = lay.layout(widget, pad, bottom, (w - pad * 2).max(10), 0, &ctx, true);
            bottom += size.h + 16;
        }
        bottom - 16 + pad
    };
    LayoutResult {
        ops: lay.ops,
        hits: lay.hits,
        inputs: lay.inputs,
        ranges: lay.ranges,
        checkboxes: lay.checkboxes,
        selects: lay.selects,
        content_h: used_h.max(h),
        max_anim_ms: lay.max_anim_ms,
        time_ops: lay.time_ops,
    }
}

impl Lay {
    /// 组件内在宽度（行布局分配用）。
    pub(crate) fn intrinsic_width(&self, widget: &UiWidget) -> i32 {
        let st = &widget.style;
        if st.hidden {
            return 0;
        }
        let mut width = if let Some(w) = st.width {
            w
        } else {
            match widget.kind {
                UiKind::Text(kind) => {
                    let (default_size, _, _) = text_font(kind);
                    let size = st.font_size.unwrap_or(default_size);
                    let w = self.width_of(size, &widget.text);
                    if kind == TextKind::Badge {
                        w + 20
                    } else {
                        w.max(20)
                    }
                }
                UiKind::Button(_) => {
                    let size = st.font_size.unwrap_or(14);
                    (self.width_of(size, &widget.text) + 36).max(88)
                }
                UiKind::Input
                    if widget
                        .input
                        .as_ref()
                        .map(|i| i.input_type == InputType::Range)
                        .unwrap_or(false) =>
                {
                    240
                }
                UiKind::Input | UiKind::Textarea | UiKind::Select => 320,
                UiKind::Checkbox => {
                    let size = st.font_size.unwrap_or(14);
                    24 + self.width_of(size, &widget.text)
                }
                UiKind::Progress => 240,
                UiKind::Table => widget
                    .table
                    .as_ref()
                    .map(|t| t.columns.len().max(1) as i32 * 120)
                    .unwrap_or(120)
                    .min(720),
                UiKind::Tabs => widget
                    .items
                    .as_ref()
                    .map(|it| {
                        let size = st.font_size.unwrap_or(13);
                        it.items
                            .iter()
                            .map(|t| (self.width_of(size, t) + 32).max(72))
                            .sum::<i32>()
                            + 6 * (it.items.len().saturating_sub(1) as i32)
                    })
                    .unwrap_or(160),
                UiKind::Options => widget
                    .items
                    .as_ref()
                    .map(|it| {
                        let size = st.font_size.unwrap_or(14);
                        it.items
                            .iter()
                            .map(|t| self.width_of(size, t) + 24)
                            .max()
                            .unwrap_or(120)
                    })
                    .unwrap_or(120),
                UiKind::Image => widget
                    .image
                    .as_ref()
                    .and_then(|image| image.data.as_ref())
                    .map(|data| (data.width as i32).min(480))
                    .unwrap_or(240),
                UiKind::Divider => 1,
                UiKind::Panel(kind) => {
                    let (pad_x, _, gap, max_w) = containers::panel_metrics(kind);
                    match kind {
                        PanelKind::Row => {
                            let total: i32 = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child))
                                .sum();
                            total
                                + gap * (widget.children.len().saturating_sub(1) as i32)
                                + pad_x * 2
                        }
                        PanelKind::Grid => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child))
                                .max()
                                .unwrap_or(120);
                            (max_child * 3 + gap * 2 + pad_x * 2).min(960)
                        }
                        PanelKind::Center | PanelKind::CenterCard => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child))
                                .max()
                                .unwrap_or(160);
                            (max_child + pad_x * 2).min(max_w.max(160))
                        }
                        _ => {
                            let max_child = widget
                                .children
                                .iter()
                                .map(|child| self.intrinsic_width(child))
                                .max()
                                .unwrap_or(80);
                            let mut w = max_child + pad_x * 2;
                            if kind == PanelKind::Aside && max_w > 0 {
                                w = max_w.max(w.min(max_w));
                            }
                            if kind == PanelKind::Container && max_w > 0 {
                                w = w.min(max_w);
                            }
                            if st.hero {
                                w = w.max(240);
                            }
                            w
                        }
                    }
                }
            }
        };
        if let Some(max_w) = st.max_width {
            width = width.min(max_w);
        }
        if let Some(min_w) = st.min_width {
            width = width.max(min_w);
        }
        width + st.margin.horizontal()
    }

    /// 通用布局入口：处理隐藏 / 外边距 / 宽高约束 / 动画与透明度上下文。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        avail_h: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        if st.hidden {
            return Size::default();
        }
        let m = st.margin;
        let x = x + m.left;
        let y = y + m.top;
        let parent_w = (avail_w - m.horizontal()).max(0);
        let parent_h = (avail_h - m.vertical()).max(0);
        let mut aw = parent_w;
        let mut ah = parent_h;
        if let Some(w) = st.width {
            aw = aw.min(w.max(1));
        }
        if let Some(w) = st.max_width {
            aw = aw.min(w.max(1));
        }
        if let Some(w) = st.min_width {
            aw = aw.max(w.min(parent_w));
        }
        if let Some(h) = st.height {
            ah = ah.min(h.max(1));
        }
        if let Some(h) = st.max_height {
            ah = ah.min(h.max(1));
        }
        if let Some(h) = st.min_height {
            ah = ah.max(h.min(parent_h));
        }
        if aw <= 0 {
            return Size {
                w: m.horizontal(),
                h: m.vertical(),
            };
        }
        // 动画 / 透明度上下文：挂到整个子树。
        let mut pushed_anim = false;
        if let Some(a) = &widget.animation {
            if emit {
                let base_delay: u32 = self.anims.iter().map(|x| x.delay_ms).sum();
                let end = base_delay.saturating_add(a.delay_ms).saturating_add(a.duration_ms);
                self.max_anim_ms = self.max_anim_ms.max(end);
            }
            self.anims.push(AnimRef {
                kind: a.kind,
                delay_ms: a.delay_ms,
                duration_ms: a.duration_ms,
            });
            pushed_anim = true;
        }
        let pushed_opacity = (st.opacity < 0.999).then(|| {
            self.opacity_stack.push(st.opacity.clamp(0.0, 1.0));
        });
        let _ = &pushed_opacity;
        let size = match widget.kind {
            UiKind::Text(kind) => self.layout_text(widget, kind, x, y, aw, ctx, emit),
            UiKind::Button(kind) => self.layout_button(widget, kind, x, y, aw, ctx, emit),
            UiKind::Input => self.layout_input(widget, x, y, aw, ctx, emit),
            UiKind::Textarea => self.layout_textarea(widget, x, y, aw, ctx, emit),
            UiKind::Checkbox => self.layout_checkbox(widget, x, y, aw, ctx, emit),
            UiKind::Select => self.layout_select(widget, x, y, aw, ctx, emit),
            UiKind::Progress => self.layout_progress(widget, x, y, aw, ctx, emit),
            UiKind::Table => self.layout_table(widget, x, y, aw, ctx, emit),
            UiKind::Tabs => self.layout_tabs(widget, x, y, aw, ctx, emit),
            UiKind::Options => self.layout_options(widget, x, y, aw, ctx, emit),
            UiKind::Image => self.layout_image(widget, x, y, aw, ctx, emit),
            UiKind::Divider => {
                let color = st.border_color.unwrap_or(ctx.theme.border);
                let thickness = st.border_width.unwrap_or(1).max(1);
                if emit {
                    self.push_op(DrawOp::Line {
                        rect: Rect {
                            x,
                            y,
                            w: aw,
                            h: thickness,
                        },
                        color,
                    });
                }
                Size {
                    w: aw,
                    h: thickness,
                }
            }
            UiKind::Panel(kind) => self.layout_panel(widget, kind, x, y, aw, ah, ctx, emit),
        };
        if pushed_opacity.is_some() {
            self.opacity_stack.pop();
        }
        if pushed_anim {
            self.anims.pop();
        }
        Size {
            w: size.w + m.horizontal(),
            h: size.h + m.vertical(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_text(
        &mut self,
        widget: &UiWidget,
        kind: TextKind,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let (default_size, default_bold, default_underline) = text_font(kind);
        let size = st.font_size.unwrap_or(default_size);
        let bold = st.bold.unwrap_or(default_bold);
        let underline = st.underline.unwrap_or(default_underline);
        let align = ctx.effective_align(widget);
        let color = self.text_color(widget, kind, ctx);
        let text = widget.live_text();

        if kind == TextKind::Badge {
            let m = self.measure(size, &text, 0);
            let pad_x = 10;
            let pad_y = 4;
            let width = (m.w + pad_x * 2).min(avail_w);
            let height = m.h + pad_y * 2;
            let left = match align {
                Align::Center => x + (avail_w - width).max(0) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                let fill = if ctx.hero {
                    ctx.theme.hero_bg
                } else {
                    ctx.theme.badge_bg
                };
                let rect = Rect {
                    x: left,
                    y,
                    w: width,
                    h: height,
                };
                self.push_op(DrawOp::Round {
                    rect,
                    fill: Some(crate::builtins::ui_native::engine::paint::Fill::Solid(fill)),
                    border: None,
                    border_width: 0,
                    radius: height / 2,
                });
                self.push_op(DrawOp::Text(TextOp {
                    rect: Rect {
                        x: left + pad_x,
                        y,
                        w: (width - pad_x * 2).max(10),
                        h: height,
                    },
                    text: text.clone(),
                    size,
                    color,
                    bold,
                    underline,
                    align: Align::Left,
                    wrap: false,
                    vcenter: true,
                    clip: false,
                }));
                if let Some(fmt) = &widget.time_format {
                    self.time_ops
                        .push((self.ops.len() - 1, widget.text.clone(), fmt.clone()));
                }
            }
            return Size {
                w: width,
                h: height,
            };
        }

        if kind == TextKind::Link {
            let m = self.measure(size, &text, 0);
            let width = m.w.min(avail_w);
            let left = match align {
                Align::Center => x + (avail_w - width).max(0) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                self.push_op(DrawOp::Text(TextOp {
                    rect: Rect {
                        x: left,
                        y,
                        w: width.max(8),
                        h: m.h,
                    },
                    text: text.clone(),
                    size,
                    color,
                    bold,
                    underline,
                    align: Align::Left,
                    wrap: false,
                    vcenter: false,
                    clip: false,
                }));
                if let Some(fmt) = &widget.time_format {
                    self.time_ops
                        .push((self.ops.len() - 1, widget.text.clone(), fmt.clone()));
                }
                if widget.action.is_some() || widget.href.is_some() {
                    self.push_hit(
                        Rect {
                            x: left,
                            y,
                            w: width.max(8),
                            h: m.h,
                        },
                        HitKind::Click {
                            action: widget.action.clone(),
                            href: widget.href.clone(),
                            control: text.clone(),
                        },
                    );
                }
            }
            return Size {
                w: width,
                h: m.h,
            };
        }

        let m = self.measure(size, &text, avail_w);
        if emit {
            self.push_op(DrawOp::Text(TextOp {
                rect: Rect {
                    x,
                    y,
                    w: avail_w,
                    h: m.h,
                },
                text: text.clone(),
                size,
                color,
                bold,
                underline,
                align,
                wrap: true,
                vcenter: false,
                clip: false,
            }));
            if let Some(fmt) = &widget.time_format {
                self.time_ops
                    .push((self.ops.len() - 1, widget.text.clone(), fmt.clone()));
            }
        }
        Size {
            w: m.w.min(avail_w),
            h: m.h,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_button(
        &mut self,
        widget: &UiWidget,
        kind: ButtonKind,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let size = st.font_size.unwrap_or(14);
        let m = self.measure(size, &widget.text, 0);
        let width = if st.grow > 0.0 || st.width.is_some() {
            avail_w.max(1)
        } else {
            (m.w + 36).max(88).min(avail_w)
        };
        let height = st.height.unwrap_or((m.h + 18).max(38));
        let align = ctx.effective_align(widget);
        let left = match align {
            Align::Center => x + (avail_w - width).max(0) / 2,
            Align::Right => x + (avail_w - width).max(0),
            Align::Left => x,
        };
        if emit {
            let (default_fill, default_fg, default_border) =
                button_colors(kind, ctx.theme, ctx.bg);
            let fill = match st.background_gradient {
                Some((a, b)) => crate::builtins::ui_native::engine::paint::Fill::Gradient(a, b),
                None => crate::builtins::ui_native::engine::paint::Fill::Solid(
                    st.background.unwrap_or(default_fill),
                ),
            };
            let fg = st.color.unwrap_or(default_fg);
            let border = match st.border_width {
                Some(0) => None,
                Some(_) => Some(st.border_color.unwrap_or(ctx.theme.border)),
                None => st.border_color.or(default_border),
            };
            let rect = Rect {
                x: left,
                y,
                w: width,
                h: height,
            };
            self.push_op(DrawOp::Round {
                rect,
                fill: Some(fill),
                border,
                border_width: edge_border_width(st.border_width, border.is_some()),
                radius: st.radius.unwrap_or(8),
            });
            self.push_op(DrawOp::Text(TextOp {
                rect,
                text: widget.text.clone(),
                size,
                color: fg,
                bold: st.bold.unwrap_or(false),
                underline: st.underline.unwrap_or(false),
                align: Align::Center,
                wrap: false,
                vcenter: true,
                clip: false,
            }));
            if widget.action.is_some() || widget.href.is_some() {
                self.push_hit(
                    rect,
                    HitKind::Click {
                        action: widget.action.clone(),
                        href: widget.href.clone(),
                        control: widget.text.clone(),
                    },
                );
            }
        }
        Size {
            w: width,
            h: height,
        }
    }

    pub(crate) fn layout_input(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let input = widget.input.clone().unwrap_or_default();
        if input.input_type == InputType::Range {
            return self.layout_range(widget, x, y, avail_w, ctx, emit);
        }
        let size = st.font_size.unwrap_or(14);
        let m = self.measure(size, "中", 0);
        let width = if st.grow > 0.0 || st.width.is_some() {
            avail_w.max(20)
        } else {
            avail_w.clamp(120, 320)
        };
        let height = st.height.unwrap_or((m.line_h + 18).max(36));
        let left = match ctx.effective_align(widget) {
            Align::Center => x + (avail_w - width).max(0) / 2,
            Align::Right => x + (avail_w - width).max(0),
            Align::Left => x,
        };
        if emit {
            let outer = Rect {
                x: left,
                y,
                w: width,
                h: height,
            };
            self.push_op(DrawOp::Round {
                rect: outer,
                fill: Some(crate::builtins::ui_native::engine::paint::Fill::Solid(
                    st.background.unwrap_or(ctx.theme.surface),
                )),
                border: Some(st.border_color.unwrap_or(ctx.theme.border)),
                border_width: edge_border_width(st.border_width.or(Some(1)), true),
                radius: st.radius.unwrap_or(8),
            });
            let inner = Rect {
                x: left + 10,
                y: y + (height - m.line_h) / 2 - 1,
                w: (width - 20).max(10),
                h: m.line_h + 4,
            };
            self.push_op(DrawOp::Input(InputOp {
                rect: inner,
                name: input.name.clone(),
                placeholder: input.placeholder.clone(),
                password: input.password(),
                multiline: false,
                size,
                color: st.color.unwrap_or(ctx.fg),
                placeholder_color: ctx.theme.muted,
            }));
            self.inputs.push(InputDef {
                name: input.name.clone(),
                value: input.value.clone(),
                placeholder: input.placeholder.clone(),
                input_type: input.input_type,
                readonly: input.readonly,
                disabled: input.disabled,
                multiline: false,
                rect: inner,
                size,
                action: widget.action.clone(),
            });
            if !input.disabled {
                self.push_hit(outer, HitKind::Input(input.name));
            }
        }
        Size {
            w: width,
            h: height,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_range(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let input = widget.input.clone().unwrap_or_default();
        let width = if st.grow > 0.0 || st.width.is_some() {
            avail_w.max(20)
        } else {
            avail_w.clamp(120, 320)
        };
        let height = st.height.unwrap_or(24).clamp(12, 80);
        let left = match ctx.effective_align(widget) {
            Align::Center => x + (avail_w - width).max(0) / 2,
            Align::Right => x + (avail_w - width).max(0),
            Align::Left => x,
        };
        let min = input.min.unwrap_or(0.0);
        let max = input.max.unwrap_or(100.0);
        let max = if max > min { max } else { min + 1.0 };
        let step = input.step.filter(|s| *s > 0.0).unwrap_or(1.0);
        let value = input.value.trim().parse::<f64>().unwrap_or(min).clamp(min, max);
        if emit {
            self.ranges.push(RangeDef {
                name: input.name.clone(),
                min,
                max,
                step,
                value,
                rect: Rect {
                    x: left,
                    y,
                    w: width,
                    h: height,
                },
                action: widget.action.clone(),
                disabled: input.disabled,
                track: st.background.unwrap_or(ctx.theme.border),
                fill: st.color.unwrap_or(ctx.theme.primary),
                thumb: ctx.theme.surface,
                border: st.border_color.unwrap_or(ctx.theme.primary),
            });
            if !input.disabled {
                self.push_hit(
                    Rect {
                        x: left,
                        y,
                        w: width,
                        h: height,
                    },
                    HitKind::Range(input.name.clone()),
                );
            }
        }
        Size {
            w: width,
            h: height,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_image(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let Some(image) = widget.image.as_ref() else {
            return Size::default();
        };
        let align = match ctx.effective_align(widget) {
            Align::Left => Align::Center,
            other => other,
        };
        let Some(data) = image.data.as_ref() else {
            let m = self.measure(14, &image.alt, avail_w);
            let width = m.w.min(avail_w);
            let left = match align {
                Align::Center => x + (avail_w - width).max(0) / 2,
                Align::Right => x + (avail_w - width).max(0),
                Align::Left => x,
            };
            if emit {
                self.push_op(DrawOp::Text(TextOp {
                    rect: Rect {
                        x: left,
                        y,
                        w: width.max(8),
                        h: m.h,
                    },
                    text: image.alt.clone(),
                    size: 14,
                    color: ctx.theme.muted,
                    bold: false,
                    underline: false,
                    align: Align::Left,
                    wrap: true,
                    vcenter: false,
                    clip: false,
                }));
            }
            return Size {
                w: width,
                h: m.h,
            };
        };
        let mut width = (data.width as i32).min(avail_w);
        let mut height = if data.width > 0 {
            ((data.height as i32) as f64 * width as f64 / data.width as f64).round() as i32
        } else {
            data.height as i32
        };
        let max_h = widget.style.height.unwrap_or(640);
        if height > max_h {
            width = (width as f64 * max_h as f64 / height as f64).round() as i32;
            height = max_h;
        }
        let left = match align {
            Align::Center => x + (avail_w - width).max(0) / 2,
            Align::Right => x + (avail_w - width).max(0),
            Align::Left => x,
        };
        if emit {
            self.push_op(DrawOp::Image {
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
}

pub(crate) fn text_font(kind: TextKind) -> (i32, bool, bool) {
    match kind {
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
    }
}

pub(crate) fn edge_border_width(explicit: Option<i32>, has_border: bool) -> i32 {
    if !has_border {
        0
    } else {
        explicit.unwrap_or(1).max(1)
    }
}
