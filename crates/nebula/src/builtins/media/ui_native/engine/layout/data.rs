//! 数据展示类控件布局：表格、标签页、选项列表。

use crate::builtins::ui::model::{Align, UiWidget};

use super::super::paint::{DrawOp, Fill, Rect, TextOp};
use super::{Ctx, HitKind, Lay, Size};

impl Lay {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_table(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let Some(table) = widget.table.as_ref() else {
            return Size::default();
        };
        let cols = table.columns.len();
        if cols == 0 {
            return Size::default();
        }
        let st = &widget.style;
        let font_size = st.font_size.unwrap_or(13);
        let line_h = self.measure(font_size, "中", 0).line_h;
        let width = avail_w.max(80);
        let pad_x = 12;
        let mut intrinsic = vec![60i32; cols];
        for (i, col) in table.columns.iter().enumerate() {
            intrinsic[i] = intrinsic[i].max(self.width_of(font_size, col) + pad_x * 2);
        }
        for row in &table.rows {
            for (i, slot) in intrinsic.iter_mut().enumerate() {
                let text = row.get(i).map(String::as_str).unwrap_or("");
                *slot = (*slot).max(self.width_of(font_size, text) + pad_x * 2);
            }
        }
        let total: i32 = intrinsic.iter().sum::<i32>().max(1);
        let mut widths = vec![40i32; cols];
        let mut acc = 0;
        for i in 0..cols {
            if i + 1 == cols {
                widths[i] = (width - acc).max(40);
            } else {
                let w = ((intrinsic[i] as f64) * (width as f64) / (total as f64)).round() as i32;
                widths[i] = w.max(40);
                acc += widths[i];
            }
        }
        let header_h = (line_h + 18).max(34);
        let row_h = (line_h + 16).max(32);
        let total_h = header_h + table.rows.len() as i32 * row_h;
        if emit {
            let border = st.border_color.unwrap_or(ctx.theme.border);
            let header_fill = st.background.unwrap_or(ctx.theme.surface);
            let header_color = ctx.theme.muted;
            let body_color = st.color.unwrap_or(ctx.fg);
            let radius = st.radius.unwrap_or(0);
            self.push_op(DrawOp::Round {
                rect: Rect {
                    x,
                    y,
                    w: width,
                    h: header_h,
                },
                fill: Some(Fill::Solid(header_fill)),
                border: None,
                border_width: 0,
                radius,
            });
            self.push_op(DrawOp::Line {
                rect: Rect {
                    x,
                    y: y + header_h - 1,
                    w: width,
                    h: 1,
                },
                color: border,
            });
            for r in 0..table.rows.len() {
                if r + 1 < table.rows.len() {
                    let ly = y + header_h + (r as i32 + 1) * row_h - 1;
                    self.push_op(DrawOp::Line {
                        rect: Rect {
                            x,
                            y: ly,
                            w: width,
                            h: 1,
                        },
                        color: border,
                    });
                }
            }
            self.push_op(DrawOp::Line {
                rect: Rect {
                    x,
                    y: y + total_h - 1,
                    w: width,
                    h: 1,
                },
                color: border,
            });
            let mut cx = x;
            for (i, col) in table.columns.iter().enumerate() {
                let w = widths[i];
                self.push_op(DrawOp::Text(TextOp {
                    rect: Rect {
                        x: cx + pad_x,
                        y,
                        w: (w - pad_x * 2).max(10),
                        h: header_h,
                    },
                    text: col.clone(),
                    size: font_size,
                    color: header_color,
                    bold: true,
                    underline: false,
                    align: Align::Left,
                    wrap: false,
                    vcenter: true,
                    clip: true,
                }));
                cx += w;
            }
            for (r, row) in table.rows.iter().enumerate() {
                let ry = y + header_h + r as i32 * row_h;
                let mut cx = x;
                for (i, &w) in widths.iter().enumerate() {
                    let raw = row.get(i).map(String::as_str).unwrap_or("");
                    if !raw.is_empty() {
                        let is_null = raw.trim().eq_ignore_ascii_case("NULL");
                        self.push_op(DrawOp::Text(TextOp {
                            rect: Rect {
                                x: cx + pad_x,
                                y: ry,
                                w: (w - pad_x * 2).max(10),
                                h: row_h,
                            },
                            text: raw.to_string(),
                            size: font_size,
                            color: if is_null { ctx.theme.muted } else { body_color },
                            bold: false,
                            underline: false,
                            align: Align::Left,
                            wrap: false,
                            vcenter: true,
                            clip: true,
                        }));
                    }
                    cx += w;
                }
            }
        }
        Size {
            w: width,
            h: total_h,
        }
    }

    pub(crate) fn layout_tabs(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let Some(items) = widget.items.as_ref() else {
            return Size::default();
        };
        if items.items.is_empty() {
            return Size::default();
        }
        let st = &widget.style;
        let font_size = st.font_size.unwrap_or(13);
        let line_h = self.measure(font_size, "中", 0).line_h;
        let gap = 6;
        let tab_h = (line_h + 18).max(34);
        let mut widths: Vec<i32> = items
            .items
            .iter()
            .map(|t| (self.width_of(font_size, t) + 32).max(72))
            .collect();
        let total = widths.iter().sum::<i32>() + gap * (widths.len().saturating_sub(1) as i32);
        if total > avail_w && total > 0 {
            let scale = avail_w.max(80) as f64 / total as f64;
            for w in &mut widths {
                *w = ((*w as f64) * scale).round().max(40.0) as i32;
            }
        }
        let used_w = widths.iter().sum::<i32>() + gap * (widths.len().saturating_sub(1) as i32);
        if emit {
            let fill = st.background.unwrap_or(ctx.theme.surface);
            let radius = st.radius.unwrap_or(8);
            let mut cx = x;
            for (i, item) in items.items.iter().enumerate() {
                let w = widths[i];
                let active = item == &items.selected;
                let rect = Rect {
                    x: cx,
                    y,
                    w,
                    h: tab_h,
                };
                let border = if active {
                    st.border_color.unwrap_or(ctx.theme.primary)
                } else {
                    ctx.theme.border
                };
                self.push_op(DrawOp::Round {
                    rect,
                    fill: Some(Fill::Solid(fill)),
                    border: Some(border),
                    border_width: 1,
                    radius,
                });
                self.push_op(DrawOp::Text(TextOp {
                    rect,
                    text: item.clone(),
                    size: font_size,
                    color: if active {
                        st.color.unwrap_or(ctx.fg)
                    } else {
                        ctx.theme.muted
                    },
                    bold: false,
                    underline: false,
                    align: Align::Center,
                    wrap: false,
                    vcenter: true,
                    clip: true,
                }));
                if widget.action.is_some() {
                    self.push_hit(
                        rect,
                        HitKind::Click {
                            action: widget.action.clone(),
                            href: None,
                            control: item.clone(),
                        },
                    );
                }
                cx += w + gap;
            }
        }
        Size {
            w: used_w.min(avail_w.max(80)),
            h: tab_h,
        }
    }

    pub(crate) fn layout_options(
        &mut self,
        widget: &UiWidget,
        x: i32,
        y: i32,
        avail_w: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let Some(items) = widget.items.as_ref() else {
            return Size::default();
        };
        if items.items.is_empty() {
            return Size::default();
        }
        let st = &widget.style;
        let font_size = st.font_size.unwrap_or(14);
        let line_h = self.measure(font_size, "中", 0).line_h;
        let row_h = (line_h + 16).max(32);
        let gap = 4;
        let width = avail_w.max(60);
        let total_h = items.items.len() as i32 * row_h
            + gap * (items.items.len().saturating_sub(1) as i32);
        if emit {
            let radius = st.radius.unwrap_or(6);
            let mut cy = y;
            for item in &items.items {
                let active = item == &items.selected;
                let rect = Rect {
                    x,
                    y: cy,
                    w: width,
                    h: row_h,
                };
                if active {
                    let fill = st.background.unwrap_or(ctx.theme.primary);
                    self.push_op(DrawOp::Round {
                        rect,
                        fill: Some(Fill::Solid(fill)),
                        border: None,
                        border_width: 0,
                        radius,
                    });
                } else if let Some(bg) = st.background {
                    self.push_op(DrawOp::Round {
                        rect,
                        fill: Some(Fill::Solid(bg)),
                        border: None,
                        border_width: 0,
                        radius,
                    });
                }
                self.push_op(DrawOp::Text(TextOp {
                    rect: Rect {
                        x: x + 12,
                        y: cy,
                        w: (width - 24).max(10),
                        h: row_h,
                    },
                    text: item.clone(),
                    size: font_size,
                    color: if active {
                        ctx.theme.primary_text
                    } else {
                        st.color.unwrap_or(ctx.fg)
                    },
                    bold: false,
                    underline: false,
                    align: Align::Left,
                    wrap: false,
                    vcenter: true,
                    clip: true,
                }));
                if widget.action.is_some() {
                    self.push_hit(
                        rect,
                        HitKind::Click {
                            action: widget.action.clone(),
                            href: None,
                            control: item.clone(),
                        },
                    );
                }
                cy += row_h + gap;
            }
        }
        Size {
            w: width,
            h: total_h,
        }
    }
}
