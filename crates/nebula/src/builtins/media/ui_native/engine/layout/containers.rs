//! 面板与流式布局：面板内边距 / 填充 / 边框 / 圆角，以及行 / 列 / 网格 / 内联流。

use crate::builtins::ui::model::{Align, Axis, Edges, PanelKind, UiKind, UiWidget};
use crate::builtins::ui::style::Theme;

use super::super::paint::{DrawOp, Fill, Rect};
use super::{Ctx, Lay, Size};

pub(crate) fn panel_metrics(kind: PanelKind) -> (i32, i32, i32, i32) {
    match kind {
        PanelKind::Page | PanelKind::Fullscreen | PanelKind::Fragment => (0, 0, 0, 0),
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

impl Lay {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_panel(
        &mut self,
        widget: &UiWidget,
        kind: PanelKind,
        x: i32,
        y: i32,
        avail_w: i32,
        avail_h: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> Size {
        let st = &widget.style;
        let hero = ctx.hero || (kind == PanelKind::Card && st.hero);
        let (default_pad_x, default_pad_y, default_gap, max_w) = panel_metrics(kind);
        let (pad_x, pad_y) = if kind == PanelKind::Card && hero {
            (28, 24)
        } else {
            (default_pad_x, default_pad_y)
        };
        let pad = st.padding.unwrap_or(Edges {
            top: pad_y,
            right: pad_x,
            bottom: pad_y,
            left: pad_x,
        });
        let gap = st.gap.unwrap_or(default_gap);

        let mut outer_x = x;
        let mut outer_w = avail_w;
        if kind == PanelKind::Aside && max_w > 0 {
            outer_w = outer_w.min(max_w);
        }
        if kind == PanelKind::Container && max_w > 0 {
            let width = max_w.min(avail_w);
            outer_x = x + (avail_w - width).max(0) / 2;
            outer_w = width;
        }
        let is_center = matches!(kind, PanelKind::Center | PanelKind::CenterCard);
        let mut panel_x = outer_x;
        let mut panel_w = outer_w;
        let mut inner_x = panel_x + pad.left;
        let mut inner_w = (panel_w - pad.horizontal()).max(10);
        if is_center {
            let width = if kind == PanelKind::CenterCard {
                max_w.min((avail_w - pad_x * 2).max(120))
            } else {
                max_w.min((avail_w - pad_x * 2).max(160))
            };
            panel_w = width + pad.horizontal();
            panel_x = x + (avail_w - panel_w).max(0) / 2;
            inner_x = panel_x + pad.left;
            inner_w = width.max(40);
        }

        // 背景 / 边框 / 圆角：内置语义 -> 样式覆盖。
        let fill = if let Some((a, b)) = st.background_gradient {
            Some(Fill::Gradient(a, b))
        } else if let Some(c) = st.background {
            Some(Fill::Solid(c))
        } else if hero && kind == PanelKind::Card {
            Some(Fill::Gradient(ctx.theme.hero_from, ctx.theme.hero_to))
        } else {
            panel_fill(kind, st.flat, hero, ctx.theme).map(Fill::Solid)
        };
        let mut border_color = if st.border_width.is_some() || st.border_color.is_some() {
            Some(st.border_color.unwrap_or(ctx.theme.border))
        } else {
            panel_border(kind, st.flat, hero, ctx.theme)
        };
        let border_width = st
            .border_width
            .map(|w| w.max(0))
            .unwrap_or(if border_color.is_some() { 1 } else { 0 });
        if border_width == 0 {
            border_color = None;
        }
        let radius = st.radius.unwrap_or_else(|| panel_radius(kind, st.flat, hero));

        let child_align = st.align.unwrap_or(ctx.align);
        let child_ctx = Ctx {
            theme: ctx.theme,
            fg: if hero { ctx.theme.hero_text } else { ctx.fg },
            bg: fill
                .map(|f| match f {
                    Fill::Solid(c) => c,
                    Fill::Gradient(a, _) => a,
                })
                .unwrap_or(ctx.bg),
            hero,
            align: child_align,
        };

        let mut panel_y = y;
        let mut inner_y = y + pad.top;
        let content_h = self.layout_children(
            widget,
            kind,
            inner_x,
            inner_y,
            inner_w,
            0,
            gap,
            &child_ctx,
            false,
        );
        if is_center && avail_h > 0 {
            let extra = (avail_h - (content_h + pad.vertical())).max(0);
            panel_y = y + extra / 2;
            inner_y = panel_y + pad.top;
        }
        let mut panel_h = content_h + pad.vertical();
        if st.height.is_some() {
            panel_h = avail_h.max(pad.vertical() + 1);
        } else if avail_h > 0
            && (st.grow > 0.0
                || matches!(
                    kind,
                    PanelKind::Page
                        | PanelKind::Fullscreen
                        | PanelKind::Card
                        | PanelKind::Aside
                        | PanelKind::Col
                        | PanelKind::Plain
                        | PanelKind::Fragment
                        | PanelKind::Main
                        | PanelKind::Nav
                        | PanelKind::Section
                        | PanelKind::Form
                        | PanelKind::Row
                ))
        {
            panel_h = panel_h.max(avail_h);
        }
        let inner_avail_h = (panel_h - pad.vertical()).max(0);
        if emit {
            if fill.is_some() || border_color.is_some() {
                self.push_op(DrawOp::Round {
                    rect: Rect {
                        x: panel_x,
                        y: panel_y,
                        w: panel_w,
                        h: panel_h,
                    },
                    fill,
                    border: border_color,
                    border_width,
                    radius,
                });
            }
            if kind == PanelKind::Header || kind == PanelKind::Footer {
                let ly = if kind == PanelKind::Header {
                    panel_y + panel_h - 1
                } else {
                    panel_y
                };
                self.push_op(DrawOp::Line {
                    rect: Rect {
                        x: panel_x,
                        y: ly,
                        w: panel_w,
                        h: 1,
                    },
                    color: ctx.theme.border,
                });
            }
        }
        self.layout_children(
            widget,
            kind,
            inner_x,
            inner_y,
            inner_w,
            inner_avail_h,
            gap,
            &child_ctx,
            emit,
        );
        Size {
            w: panel_w,
            h: panel_h,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_children(
        &mut self,
        widget: &UiWidget,
        kind: PanelKind,
        x: i32,
        y: i32,
        width: i32,
        avail_h: i32,
        gap: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> i32 {
        let effective = if kind == PanelKind::Grid {
            PanelKind::Grid
        } else {
            match widget.style.direction {
                Some(Axis::Row) => PanelKind::Row,
                Some(Axis::Col) if kind == PanelKind::Row => PanelKind::Col,
                _ => kind,
            }
        };
        match effective {
            PanelKind::Row => self.layout_row(
                &widget.children,
                x,
                y,
                width,
                avail_h,
                gap,
                widget.style.space_between,
                ctx,
                emit,
            ),
            PanelKind::Grid => self.layout_grid(&widget.children, x, y, width, gap, ctx, emit),
            _ => self.layout_column(&widget.children, x, y, width, avail_h, gap, ctx, emit),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_column(
        &mut self,
        children: &[UiWidget],
        x: i32,
        y: i32,
        width: i32,
        avail_h: i32,
        gap: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> i32 {
        if children.is_empty() {
            return 0;
        }
        enum Unit {
            Inline(usize, usize),
            Block(usize),
        }
        let mut units: Vec<Unit> = Vec::new();
        let mut index = 0;
        while index < children.len() {
            if children[index].style.hidden {
                index += 1;
                continue;
            }
            if children[index].is_inline() {
                let start = index;
                while index < children.len()
                    && children[index].is_inline()
                    && !children[index].style.hidden
                {
                    index += 1;
                }
                units.push(Unit::Inline(start, index));
            } else {
                units.push(Unit::Block(index));
                index += 1;
            }
        }
        if units.is_empty() {
            return 0;
        }
        let mut natural: Vec<i32> = Vec::with_capacity(units.len());
        for unit in &units {
            let h = match *unit {
                Unit::Inline(start, end) => {
                    self.layout_inline(&children[start..end], x, 0, width, gap, ctx, false)
                }
                Unit::Block(i) => self.layout(&children[i], x, 0, width, 0, ctx, false).h,
            };
            natural.push(h);
        }
        let total_natural: i32 =
            natural.iter().sum::<i32>() + gap * (units.len().saturating_sub(1) as i32);
        let mut allocated = natural.clone();
        let weights: Vec<f32> = units
            .iter()
            .map(|unit| match *unit {
                Unit::Block(i) => children[i].style.grow.max(0.0),
                Unit::Inline(_, _) => 0.0,
            })
            .collect();
        let weight_sum: f32 = weights.iter().sum();
        if avail_h > 0 && weight_sum > 0.0 {
            let extra = (avail_h - total_natural).max(0);
            if extra > 0 {
                for (i, h) in allocated.iter_mut().enumerate() {
                    if weights[i] > 0.0 {
                        *h += (extra as f32 * weights[i] / weight_sum).round() as i32;
                    }
                }
            }
        }
        let mut cy = y;
        for (i, unit) in units.iter().enumerate() {
            match *unit {
                Unit::Inline(start, end) => {
                    let used = if emit {
                        self.layout_inline(&children[start..end], x, cy, width, gap, ctx, true)
                    } else {
                        allocated[i]
                    };
                    cy += used + gap;
                }
                Unit::Block(child_index) => {
                    let grow = weights[i] > 0.0 && avail_h > 0;
                    let child_avail = if grow { allocated[i] } else { 0 };
                    let size =
                        self.layout(&children[child_index], x, cy, width, child_avail, ctx, emit);
                    let used = if grow {
                        size.h.max(allocated[i])
                    } else {
                        size.h
                    };
                    cy += used + gap;
                }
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
        group: &[UiWidget],
        x: i32,
        y: i32,
        width: i32,
        gap: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> i32 {
        let visible: Vec<&UiWidget> = group.iter().filter(|w| !w.style.hidden).collect();
        if visible.is_empty() {
            return 0;
        }
        let widths: Vec<i32> = visible
            .iter()
            .map(|item| self.intrinsic_width(item).min(width).max(20))
            .collect();
        let sizes: Vec<Size> = visible
            .iter()
            .zip(widths.iter())
            .map(|(item, w)| self.layout(item, 0, 0, *w, 0, ctx, false))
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
                Align::Center => x + (width - total).max(0) / 2,
                Align::Right => x + (width - total).max(0),
                Align::Left => x,
            };
            let line_h = line.iter().map(|&i| sizes[i].h).max().unwrap_or(0);
            let mut cx = start;
            for &i in &line {
                let size = sizes[i];
                let ty = cy + (line_h - size.h) / 2;
                self.layout(visible[i], cx, ty, widths[i], line_h, ctx, emit);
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
        children: &[UiWidget],
        x: i32,
        y: i32,
        width: i32,
        avail_h: i32,
        gap: i32,
        space_between: bool,
        ctx: &Ctx,
        emit: bool,
    ) -> i32 {
        let items: Vec<&UiWidget> = children.iter().filter(|w| !w.style.hidden).collect();
        if items.is_empty() {
            return 0;
        }
        let n = items.len();
        let gaps = gap * (n.saturating_sub(1) as i32);
        let mut widths = vec![0i32; n];
        let mut fixed_total = 0i32;
        let mut auto_total = 0i32;
        let mut autos: Vec<usize> = Vec::new();
        let mut grows: Vec<usize> = Vec::new();
        let mut grow_total = 0.0f32;
        for (i, child) in items.iter().enumerate() {
            if let Some(w) = child.style.width {
                widths[i] = w.clamp(1, width);
                fixed_total += widths[i];
            } else if child.style.grow > 0.0 {
                grows.push(i);
                grow_total += child.style.grow;
            } else {
                widths[i] = self.intrinsic_width(child).min(width).max(28);
                auto_total += widths[i];
                autos.push(i);
            }
        }
        if grows.is_empty() {
            let total = fixed_total + auto_total + gaps;
            if total > width {
                let available = (width - gaps - fixed_total).max(28 * autos.len() as i32);
                let scale = available as f64 / auto_total.max(1) as f64;
                for &i in &autos {
                    widths[i] = ((widths[i] as f64) * scale).round().max(28.0) as i32;
                }
            }
        } else {
            let used = fixed_total + auto_total + gaps;
            let remain = (width - used).max(28 * grows.len() as i32);
            for &i in &grows {
                widths[i] = ((remain as f32) * items[i].style.grow / grow_total)
                    .round()
                    .max(28.0) as i32;
            }
        }
        let total: i32 = widths.iter().sum::<i32>() + gaps;
        let sizes: Vec<Size> = items
            .iter()
            .zip(widths.iter())
            .map(|(child, w)| self.layout(child, 0, 0, *w, 0, ctx, false))
            .collect();
        let natural_h = sizes.iter().map(|s| s.h).max().unwrap_or(0);
        let bounded = avail_h > 0;
        let row_h = if bounded {
            natural_h.max(avail_h)
        } else {
            natural_h
        };
        let extra = (width - total).max(0);
        let (start, gap_eff) = if extra > 0 && space_between {
            let gap_eff = if n > 1 {
                gap + extra / (n as i32 - 1)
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
        for ((child, w), size) in items.iter().zip(widths.iter()).zip(sizes.iter()) {
            let stretches = bounded && matches!(child.kind, UiKind::Panel(_));
            let child_avail_h = if bounded { row_h } else { 0 };
            let ty = if stretches {
                y
            } else {
                y + (row_h - size.h).max(0) / 2
            };
            self.layout(child, cx, ty, *w, child_avail_h, ctx, emit);
            cx += *w + gap_eff;
        }
        row_h
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_grid(
        &mut self,
        children: &[UiWidget],
        x: i32,
        y: i32,
        width: i32,
        gap: i32,
        ctx: &Ctx,
        emit: bool,
    ) -> i32 {
        let items: Vec<&UiWidget> = children.iter().filter(|w| !w.style.hidden).collect();
        if items.is_empty() {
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
        for chunk in items.chunks(cols) {
            let sizes: Vec<Size> = chunk
                .iter()
                .map(|child| self.layout(child, 0, 0, cell_w, 0, ctx, false))
                .collect();
            let row_h = sizes.iter().map(|s| s.h).max().unwrap_or(0);
            for (col, child) in chunk.iter().enumerate() {
                let cx = x + col as i32 * (cell_w + gap);
                self.layout(child, cx, cy, cell_w, row_h, ctx, emit);
            }
            cy += row_h + gap;
        }
        cy - y - gap
    }
}
