//! 表单与展示控件布局：多行输入框、复选框、下拉框、进度条。

use crate::builtins::ui::model::{Align, UiWidget};

use super::super::paint::{DrawOp, Fill, InputOp, Rect, TextOp};
use super::{
    edge_border_width, CheckboxDef, Ctx, HitKind, InputDef, Lay, SelectBox, Size,
};

impl Lay {
    pub(crate) fn layout_textarea(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let size = st.font_size.unwrap_or(13);
        let width = avail_w.max(80);
        let height = st.height.unwrap_or(160).clamp(40, 4000);
        if emit {
            let outer = Rect {
                x,
                y,
                w: width,
                h: height,
            };
            self.push_op(DrawOp::Round {
                rect: outer,
                fill: Some(Fill::Solid(st.background.unwrap_or(ctx.theme.surface))),
                border: Some(st.border_color.unwrap_or(ctx.theme.border)),
                border_width: edge_border_width(st.border_width.or(Some(1)), true),
                radius: st.radius.unwrap_or(8),
            });
            let input = widget.input.clone().unwrap_or_default();
            let inner = Rect {
                x: x + 8,
                y: y + 6,
                w: (width - 16).max(10),
                h: (height - 12).max(10),
            };
            self.push_op(DrawOp::Input(InputOp {
                rect: inner,
                name: input.name.clone(),
                placeholder: input.placeholder.clone(),
                password: false,
                multiline: true,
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
                multiline: true,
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

    pub(crate) fn layout_checkbox(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let cb = widget.checkbox.clone().unwrap_or_default();
        let size = st.font_size.unwrap_or(14);
        let m = self.measure(size, &widget.text, 0);
        let box_size = 18;
        let gap = 8;
        let content_w = (box_size + gap + m.w).min(avail_w);
        let height = m.h.max(box_size).max(20);
        let left = match ctx.effective_align(widget) {
            Align::Center => x + (avail_w - content_w).max(0) / 2,
            Align::Right => x + (avail_w - content_w).max(0),
            Align::Left => x,
        };
        let box_rect = Rect {
            x: left,
            y: y + (height - box_size) / 2,
            w: box_size,
            h: box_size,
        };
        let box_top = y;
        let outer = Rect {
            x: left,
            y: box_top,
            w: content_w,
            h: height,
        };
        let checked_fill = st.background.unwrap_or(ctx.theme.primary);
        let unchecked_fill = ctx.theme.surface;
        let border = st.border_color.unwrap_or(ctx.theme.border);
        let radius = st.radius.unwrap_or(4);
        let check_color = ctx.theme.primary_text;
        if emit {
            let text_color = if cb.disabled {
                ctx.theme.muted
            } else {
                st.color.unwrap_or(ctx.fg)
            };
            self.push_op(DrawOp::Text(TextOp {
                rect: Rect {
                    x: left + box_size + gap,
                    y,
                    w: (content_w - box_size - gap).max(8),
                    h: height,
                },
                text: widget.text.clone(),
                size,
                color: text_color,
                bold: st.bold.unwrap_or(false),
                underline: st.underline.unwrap_or(false),
                align: Align::Left,
                wrap: false,
                vcenter: true,
                clip: true,
            }));
            self.checkboxes.push(CheckboxDef {
                key: cb.key.clone(),
                name: cb.name.clone(),
                checked: cb.checked,
                box_rect,
                checked_fill,
                unchecked_fill,
                border,
                radius,
                check_color,
            });
            self.push_hit(
                outer,
                HitKind::Checkbox {
                    key: cb.key.clone(),
                    control: widget.text.clone(),
                    action: widget.action.clone(),
                    disabled: cb.disabled,
                },
            );
        }
        Size {
            w: content_w,
            h: height,
        }
    }

    pub(crate) fn layout_select(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let sel = widget.select.clone().unwrap_or_default();
        let size = st.font_size.unwrap_or(14);
        let m = self.measure(size, "中", 0);
        let width = if st.grow > 0.0 || st.width.is_some() {
            avail_w.max(30)
        } else {
            avail_w.min(320).max(120)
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
            let border = st.border_color.unwrap_or(ctx.theme.border);
            self.push_op(DrawOp::Round {
                rect: outer,
                fill: Some(Fill::Solid(st.background.unwrap_or(ctx.theme.surface))),
                border: Some(border),
                border_width: edge_border_width(st.border_width.or(Some(1)), true),
                radius: st.radius.unwrap_or(8),
            });
            let arrow = Rect {
                x: left + width - 24,
                y: y + (height - 12) / 2,
                w: 12,
                h: 12,
            };
            self.push_op(DrawOp::Chevron {
                rect: arrow,
                color: ctx.theme.muted,
            });
            let text_rect = Rect {
                x: left + 10,
                y: y + (height - m.line_h) / 2 - 1,
                w: (width - 44).max(10),
                h: m.line_h + 4,
            };
            self.selects.push(SelectBox {
                key: sel.key.clone(),
                name: sel.name.clone(),
                items: sel.items.clone(),
                selected: sel.selected.clone(),
                rect: outer,
                text_rect,
                size,
                color: st.color.unwrap_or(ctx.fg),
                muted_color: ctx.theme.muted,
                action: widget.action.clone(),
            });
            self.push_hit(outer, HitKind::Select { key: sel.key });
        }
        Size {
            w: width,
            h: height,
        }
    }

    pub(crate) fn layout_progress(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let width = avail_w.max(40);
        let height = st.height.unwrap_or(12).clamp(4, 120);
        let progress = widget.progress.unwrap_or_default();
        let max = if progress.max > 0.0 {
            progress.max
        } else {
            100.0
        };
        let ratio = (progress.value / max).clamp(0.0, 1.0);
        if emit {
            let track = st.background.unwrap_or(ctx.theme.border);
            self.push_op(DrawOp::Round {
                rect: Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                },
                fill: Some(Fill::Solid(track)),
                border: None,
                border_width: 0,
                radius: height / 2,
            });
            let fill_w = ((width as f64) * ratio).round() as i32;
            if fill_w > 0 {
                self.push_op(DrawOp::Round {
                    rect: Rect {
                        x,
                        y,
                        w: fill_w.max(height.min(width)),
                        h: height,
                    },
                    fill: Some(Fill::Solid(st.color.unwrap_or(ctx.theme.primary))),
                    border: None,
                    border_width: 0,
                    radius: height / 2,
                });
            }
        }
        Size {
            w: width,
            h: height,
        }
    }
}
