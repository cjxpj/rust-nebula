//! 软件光栅绘制：把布局产出的绘制指令画进 BGRA 帧缓冲。
//!
//! 三个桌面原生后端（Windows GDI 上屏 / Linux X11 `XPutImage` / macOS `CGImage`）
//! 全部共用这一套渲染，保证样式、动画、字体在各平台一致。

use std::collections::HashMap;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};

use crate::builtins::ui::image::load_bundled_font;
use crate::builtins::ui::model::{Align, AnimationKind, Background, ImageData, InputType};
use crate::builtins::ui::style::Theme;

use super::InputState;

/// 逻辑像素矩形（布局单位，Painter 负责按 `scale` 映射到物理像素）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// 填充色或双色渐变。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fill {
    Solid(u32),
    Gradient(u32, u32),
}

#[derive(Clone)]
pub(crate) enum DrawOp {
    Round {
        rect: Rect,
        fill: Option<Fill>,
        border: Option<u32>,
        border_width: i32,
        radius: i32,
    },
    Line {
        rect: Rect,
        color: u32,
    },
    Image {
        rect: Rect,
        data: std::sync::Arc<ImageData>,
    },
    Text(TextOp),
    Input(InputOp),
    Chevron {
        rect: Rect,
        color: u32,
    },
}

#[derive(Clone)]
pub(crate) struct TextOp {
    pub rect: Rect,
    pub text: String,
    pub size: i32,
    pub color: u32,
    pub bold: bool,
    pub underline: bool,
    pub align: Align,
    pub wrap: bool,
    pub vcenter: bool,
    pub clip: bool,
}

#[derive(Clone)]
pub(crate) struct InputOp {
    pub rect: Rect,
    pub name: String,
    pub placeholder: String,
    pub password: bool,
    pub multiline: bool,
    pub size: i32,
    pub color: u32,
    pub placeholder_color: u32,
}

#[derive(Clone)]
pub(crate) struct AnimRef {
    pub kind: AnimationKind,
    pub delay_ms: u32,
    pub duration_ms: u32,
}

#[derive(Clone)]
pub(crate) struct DrawItem {
    pub op: DrawOp,
    pub anims: Vec<AnimRef>,
    pub opacity: f32,
}

/// 逻辑尺寸文本度量。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TextMetrics {
    pub w: i32,
    pub h: i32,
    pub line_h: i32,
}

/// 测量文本尺寸（逻辑像素）；`wrap_w > 0` 时按字符宽度自动换行。
pub(crate) fn measure_text(font: &FontRef<'static>, size: i32, text: &str, wrap_w: i32) -> TextMetrics {
    let scale = PxScale::from(size.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let line_h = scaled.height().ceil().max(1.0) as i32;
    let mut lines = 1i32;
    let mut line_w = 0.0f32;
    let mut max_w = 0.0f32;
    for ch in text.chars() {
        if ch == '\n' {
            max_w = max_w.max(line_w);
            line_w = 0.0;
            lines += 1;
            continue;
        }
        if ch == '\r' {
            continue;
        }
        let gid = scaled.glyph_id(ch);
        let adv = scaled.h_advance(gid);
        if wrap_w > 0 && line_w > 0.0 && line_w + adv > wrap_w as f32 {
            max_w = max_w.max(line_w);
            line_w = adv;
            lines += 1;
        } else {
            line_w += adv;
        }
    }
    max_w = max_w.max(line_w);
    TextMetrics {
        w: max_w.ceil().max(0.0) as i32,
        h: lines * line_h,
        line_h,
    }
}

pub(crate) fn text_width(font: &FontRef<'static>, size: i32, text: &str) -> i32 {
    measure_text(font, size, text, 0).w
}

pub(crate) fn prefix_width(font: &FontRef<'static>, size: i32, text: &str, chars: usize) -> i32 {
    let scale = PxScale::from(size.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let mut w = 0.0f32;
    for ch in text.chars().take(chars) {
        w += scaled.h_advance(scaled.glyph_id(ch));
    }
    w.ceil() as i32
}

/// 软件光栅画布。
pub(crate) struct Painter {
    pub width_px: i32,
    pub height_px: i32,
    pub scale: f32,
    pub pixels: Vec<u8>,
    font: Option<FontRef<'static>>,
    alpha: f32,
    /// 主题主色，供渐变动画混合文字颜色。
    accent: u32,
    /// 画布是否仍为「全透明初始状态」（未绘制任何内容）；用于整幅原始帧直通拷贝快路径。
    blank: bool,
}

impl Painter {
    pub fn canvas(
        width_logical: i32,
        height_logical: i32,
        scale: f32,
        background: Option<Background>,
        theme: Theme,
        transparent: bool,
        reuse: Vec<u8>,
    ) -> Painter {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let width_px = ((width_logical.max(1) as f32) * scale).round().max(1.0) as i32;
        let height_px = ((height_logical.max(1) as f32) * scale).round().max(1.0) as i32;
        let need = (width_px * height_px * 4) as usize;
        // 复用上一帧缓冲：尺寸一致时直接清零 / 覆盖，省去逐帧整帧分配。
        let mut pixels = if reuse.len() == need {
            reuse
        } else {
            vec![0u8; need]
        };
        let bg = match background {
            Some(Background::Solid(c)) => Background::Solid(c),
            Some(Background::Gradient(a, b)) => Background::Gradient(a, b),
            None => Background::Solid(theme.bg),
        };
        if transparent {
            pixels.fill(0);
            return Painter {
                width_px,
                height_px,
                scale,
                pixels,
                font: load_bundled_font(),
                alpha: 1.0,
                accent: theme.primary,
                blank: true,
            };
        }
        match bg {
            Background::Solid(color) => {
                let (r, g, b) = split_rgb(color);
                for px in pixels.as_chunks_mut::<4>().0.iter_mut() {
                    px[0] = b;
                    px[1] = g;
                    px[2] = r;
                    px[3] = 255;
                }
            }
            Background::Gradient(from, to) => {
                let (r0, g0, b0) = split_rgb(from);
                let (r1, g1, b1) = split_rgb(to);
                let denom = (width_px + height_px).max(1) as f32;
                for y in 0..height_px {
                    for x in 0..width_px {
                        let t = (x + y) as f32 / denom;
                        let idx = ((y * width_px + x) * 4) as usize;
                        pixels[idx] = lerp_u8(b0, b1, t);
                        pixels[idx + 1] = lerp_u8(g0, g1, t);
                        pixels[idx + 2] = lerp_u8(r0, r1, t);
                        pixels[idx + 3] = 255;
                    }
                }
            }
        }
        Painter {
            width_px,
            height_px,
            scale,
            pixels,
            font: load_bundled_font(),
            alpha: 1.0,
            accent: theme.primary,
            blank: false,
        }
    }

    pub fn draw_item(
        &mut self,
        item: &DrawItem,
        scroll_y: i32,
        elapsed_ms: u64,
        inputs: &HashMap<String, InputState>,
        focus: Option<&str>,
    ) {
        let (dy, zoom, alpha, reveal, gradient) =
            anim_transform(&item.anims, elapsed_ms, item.opacity);
        if alpha <= 0.004 {
            return;
        }
        self.alpha = alpha;
        let op = transform_op(&item.op, dy, zoom, scroll_y);
        self.draw_op(&op, inputs, focus, reveal, gradient);
        self.blank = false;
        self.alpha = 1.0;
    }

    fn draw_op(
        &mut self,
        op: &DrawOp,
        inputs: &HashMap<String, InputState>,
        focus: Option<&str>,
        reveal: f32,
        gradient: f32,
    ) {
        match op {
            DrawOp::Round {
                rect,
                fill,
                border,
                border_width,
                radius,
            } => self.fill_round(*rect, *fill, *border, *border_width, *radius, self.alpha),
            DrawOp::Line { rect, color } => self.fill_rect(*rect, *color, self.alpha),
            DrawOp::Image { rect, data } => self.draw_image(*rect, data, self.alpha),
            DrawOp::Text(text) => {
                if gradient > 0.001 {
                    let mut t = text.clone();
                    t.color = mix_color(text.color, self.accent, gradient.clamp(0.0, 1.0) * 0.85);
                    self.draw_text_reveal(&t, self.alpha, reveal);
                } else {
                    self.draw_text_reveal(text, self.alpha, reveal);
                }
            }
            DrawOp::Input(input) => {
                let state = inputs.get(&input.name);
                let focused = focus == Some(input.name.as_str());
                self.draw_input(input, state, focused, self.alpha);
            }
            DrawOp::Chevron { rect, color } => self.draw_chevron(*rect, *color, self.alpha),
        }
    }

    fn px_rect(&self, rect: Rect) -> (i32, i32, i32, i32) {
        let s = self.scale;
        let x = (rect.x as f32 * s).round() as i32;
        let y = (rect.y as f32 * s).round() as i32;
        let w = (rect.w as f32 * s).round().max(1.0) as i32;
        let h = (rect.h as f32 * s).round().max(1.0) as i32;
        (x, y, w.max(1), h.max(1))
    }

    fn blend(&mut self, x: i32, y: i32, color: u32, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width_px || y >= self.height_px {
            return;
        }
        let cov = coverage.clamp(0.0, 1.0);
        if cov <= 0.0 {
            return;
        }
        let idx = ((y * self.width_px + x) * 4) as usize;
        let (sr, sg, sb) = split_rgb(color);
        let src = [sb as f32, sg as f32, sr as f32];
        let dst = [
            self.pixels[idx] as f32,
            self.pixels[idx + 1] as f32,
            self.pixels[idx + 2] as f32,
        ];
        // 直通 alpha 的 source-over 合成：不透明底（dst alpha = 1）与旧算法等价，
        // 透明窗口（初始 alpha = 0）保留逐像素透明度。
        let da = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = cov + da * (1.0 - cov);
        if out_a <= 0.0 {
            return;
        }
        for i in 0..3 {
            let v = (src[i] * cov + dst[i] * da * (1.0 - cov)) / out_a;
            self.pixels[idx + i] = v.round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    pub fn fill_rect(&mut self, rect: Rect, color: u32, alpha: f32) {
        let (x, y, w, h) = self.px_rect(rect);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width_px);
        let y1 = (y + h).min(self.height_px);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if alpha >= 0.999 {
            let (r, g, b) = split_rgb(color);
            for py in y0..y1 {
                let row = (py * self.width_px) as usize * 4;
                for px in x0..x1 {
                    let idx = row + px as usize * 4;
                    self.pixels[idx] = b;
                    self.pixels[idx + 1] = g;
                    self.pixels[idx + 2] = r;
                    self.pixels[idx + 3] = 255;
                }
            }
        } else {
            for py in y0..y1 {
                for px in x0..x1 {
                    self.blend(px, py, color, alpha);
                }
            }
        }
    }

    pub fn fill_round(
        &mut self,
        rect: Rect,
        fill: Option<Fill>,
        border: Option<u32>,
        border_width: i32,
        radius: i32,
        alpha: f32,
    ) {
        if rect.w <= 0 || rect.h <= 0 {
            return;
        }
        let (x, y, w, h) = self.px_rect(rect);
        if fill.is_none() && border.is_none() {
            return;
        }
        let r = (radius as f32 * self.scale).clamp(0.0, (w.min(h) as f32) / 2.0);
        let bw = (border_width as f32 * self.scale).max(0.0);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width_px);
        let y1 = (y + h).min(self.height_px);
        let cx = x as f32 + w as f32 / 2.0;
        let cy = y as f32 + h as f32 / 2.0;
        let hw = w as f32 / 2.0 - r;
        let hh = h as f32 / 2.0 - r;
        let denom = (w + h).max(1) as f32;
        for py in y0..y1 {
            for px in x0..x1 {
                let sx = px as f32 + 0.5;
                let sy = py as f32 + 0.5;
                let dx = (sx - cx).abs() - hw;
                let dy = (sy - cy).abs() - hh;
                let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt()
                    + dx.max(dy).min(0.0)
                    - r;
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                if outer <= 0.0 {
                    continue;
                }
                let inner = if bw > 0.0 {
                    (0.5 - (dist + bw)).clamp(0.0, 1.0)
                } else {
                    outer
                };
                if let Some(fill) = fill {
                    if inner > 0.0 {
                        let color = match fill {
                            Fill::Solid(c) => c,
                            Fill::Gradient(a, b) => {
                                let t = (sx - x as f32 + sy - y as f32) / denom;
                                mix_color(a, b, t.clamp(0.0, 1.0))
                            }
                        };
                        self.blend(px, py, color, inner * alpha);
                    }
                }
                if let Some(border_color) = border {
                    let cov = (outer - inner).max(0.0);
                    if cov > 0.0 {
                        self.blend(px, py, border_color, cov * alpha);
                    }
                }
            }
        }
    }

    pub fn draw_image(&mut self, rect: Rect, data: &std::sync::Arc<ImageData>, alpha: f32) {
        if rect.w <= 0 || rect.h <= 0 || data.width == 0 || data.height == 0 {
            return;
        }
        let (x, y, w, h) = self.px_rect(rect);
        // 整幅直通快路径：整窗覆盖且画布仍是全透明初始状态时，source-over 到透明底等价于直接拷源像素；
        // 尺寸与画布不一致（HiDPI 缩放）时用最近邻整像素拷贝，避免逐帧逐像素浮点混合。
        if alpha >= 0.999
            && x == 0
            && y == 0
            && w == self.width_px
            && h == self.height_px
            && self.blank
            && data.bgra.len() == data.width as usize * data.height as usize * 4
        {
            let dw = w as usize;
            let dh = h as usize;
            if data.width as i32 == w && data.height as i32 == h {
                self.pixels.copy_from_slice(&data.bgra);
                return;
            }
            let sw = data.width as usize;
            let sh = data.height as usize;
            let mut sx_map = vec![0usize; dw];
            for (px, slot) in sx_map.iter_mut().enumerate() {
                *slot = ((px as u64 * sw as u64) / dw as u64).min(sw as u64 - 1) as usize;
            }
            for py in 0..dh {
                let sy = ((py as u64 * sh as u64) / dh as u64).min(sh as u64 - 1) as usize;
                let src_row = sy * sw * 4;
                let dst_row = py * dw * 4;
                for (px, sx) in sx_map.iter().enumerate() {
                    let si = src_row + sx * 4;
                    if data.bgra[si + 3] == 0 {
                        continue;
                    }
                    let di = dst_row + px * 4;
                    self.pixels[di..di + 4].copy_from_slice(&data.bgra[si..si + 4]);
                }
            }
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width_px);
        let y1 = (y + h).min(self.height_px);
        for py in y0..y1 {
            let sy = (((py - y) as u64 * data.height as u64) / h.max(1) as u64)
                .min(data.height as u64 - 1) as u32;
            for px in x0..x1 {
                let sx = (((px - x) as u64 * data.width as u64) / w.max(1) as u64)
                    .min(data.width as u64 - 1) as u32;
                let si = ((sy * data.width + sx) * 4) as usize;
                if si + 3 >= data.bgra.len() {
                    continue;
                }
                let a = data.bgra[si + 3] as f32 / 255.0 * alpha;
                if a <= 0.0 {
                    continue;
                }
                let idx = ((py * self.width_px + px) * 4) as usize;
                let da = self.pixels[idx + 3] as f32 / 255.0;
                let out_a = a + da * (1.0 - a);
                if out_a <= 0.0 {
                    continue;
                }
                for c in 0..3 {
                    let v = (data.bgra[si + c] as f32 * a
                        + self.pixels[idx + c] as f32 * da * (1.0 - a))
                        / out_a;
                    self.pixels[idx + c] = v.round().clamp(0.0, 255.0) as u8;
                }
                self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    pub fn draw_text(&mut self, op: &TextOp, alpha: f32) {
        self.draw_text_reveal(op, alpha, 1.0);
    }

    fn draw_text_reveal(&mut self, op: &TextOp, alpha: f32, reveal: f32) {
        let Some(font) = self.font.clone() else {
            return;
        };
        let (rx, ry, rw, rh) = self.px_rect(op.rect);
        let size_px = ((op.size.max(1) as f32) * self.scale).round().max(1.0) as i32;
        let scale = PxScale::from(size_px as f32);
        let scaled = font.as_scaled(scale);
        let line_h = scaled.height().ceil().max(1.0) as i32;
        let ascent = scaled.ascent().round() as i32;
        let clip = if op.clip {
            Some(Rect {
                x: rx,
                y: ry,
                w: rw,
                h: rh,
            })
        } else {
            None
        };
        let wrap_w = if op.wrap { rw.max(1) } else { 0 };
        let lines = wrap_lines(&font, size_px, &op.text, wrap_w);
        let total_h = lines.len() as i32 * line_h;
        let mut y = if op.vcenter && lines.len() == 1 {
            ry + (rh - line_h) / 2
        } else if op.vcenter {
            ry + (rh - total_h).max(0) / 2
        } else {
            ry
        };
        let total_chars = op.text.chars().count();
        let mut remaining = if reveal >= 0.999 {
            usize::MAX
        } else {
            ((total_chars as f32) * reveal.clamp(0.0, 1.0)).ceil() as usize
        };
        for line in &lines {
            let lw = text_width(&font, size_px, line);
            let x = match op.align {
                Align::Center => rx + (rw - lw).max(0) / 2,
                Align::Right => rx + (rw - lw).max(0),
                Align::Left => rx,
            };
            let baseline = y + ascent;
            let line_chars = line.chars().count();
            let visible = if remaining >= line_chars {
                line.as_str()
            } else if remaining == 0 {
                ""
            } else {
                let end = line
                    .char_indices()
                    .nth(remaining)
                    .map(|(i, _)| i)
                    .unwrap_or(line.len());
                &line[..end]
            };
            if !visible.is_empty() {
                self.draw_line_of_text(
                    &font, size_px, visible, x, baseline, op.color, op.bold, alpha, clip,
                );
                if op.underline && remaining >= line_chars {
                    self.fill_px_rect(
                        x,
                        baseline + 2,
                        lw,
                        (self.scale.ceil() as i32).max(1),
                        op.color,
                        alpha,
                    );
                }
            }
            remaining = remaining.saturating_sub(line_chars);
            y += line_h;
        }
    }

    fn fill_px_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: f32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width_px);
        let y1 = (y + h).min(self.height_px);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if alpha >= 0.999 {
            let (r, g, b) = split_rgb(color);
            for py in y0..y1 {
                let row = (py * self.width_px) as usize * 4;
                for px in x0..x1 {
                    let idx = row + px as usize * 4;
                    self.pixels[idx] = b;
                    self.pixels[idx + 1] = g;
                    self.pixels[idx + 2] = r;
                    self.pixels[idx + 3] = 255;
                }
            }
        } else {
            for py in y0..y1 {
                for px in x0..x1 {
                    self.blend(px, py, color, alpha);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line_of_text(
        &mut self,
        font: &FontRef<'static>,
        size_px: i32,
        text: &str,
        x: i32,
        baseline: i32,
        color: u32,
        bold: bool,
        alpha: f32,
        clip: Option<Rect>,
    ) {
        let scale = PxScale::from(size_px.max(1) as f32);
        let scaled = font.as_scaled(scale);
        let mut cx = x as f32;
        let mut cy = baseline as f32;
        let line_h = scaled.height();
        for ch in text.chars() {
            if ch == '\n' {
                cx = x as f32;
                cy += line_h;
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
                    let px = bounds.min.x.round() as i32 + gx as i32;
                    let py = bounds.min.y.round() as i32 + gy as i32;
                    if let Some(c) = clip {
                        if px < c.x || px >= c.right() || py < c.y || py >= c.bottom() {
                            return;
                        }
                    }
                    self.blend(px, py, color, cov * alpha);
                });
            }
            if bold {
                let glyph = gid.with_scale_and_position(scale, ab_glyph::point(cx + 1.0, cy));
                if let Some(outlined) = scaled.outline_glyph(glyph) {
                    let bounds = outlined.px_bounds();
                    outlined.draw(|gx, gy, cov| {
                        let px = bounds.min.x.round() as i32 + gx as i32;
                        let py = bounds.min.y.round() as i32 + gy as i32;
                        if let Some(c) = clip {
                            if px < c.x || px >= c.right() || py < c.y || py >= c.bottom() {
                                return;
                            }
                        }
                        self.blend(px, py, color, cov * alpha * 0.8);
                    });
                }
            }
            cx += scaled.h_advance(gid);
        }
    }

    fn draw_input(
        &mut self,
        op: &InputOp,
        state: Option<&InputState>,
        focused: bool,
        alpha: f32,
    ) {
        let Some(font) = self.font.clone() else {
            return;
        };
        let (rx, ry, rw, rh) = self.px_rect(op.rect);
        let size_px = ((op.size.max(1) as f32) * self.scale).round().max(1.0) as i32;
        let scale = PxScale::from(size_px as f32);
        let scaled = font.as_scaled(scale);
        let line_h = scaled.height().ceil().max(1.0) as i32;
        let ascent = scaled.ascent().round() as i32;
        let value = state.map(|s| s.value.as_str()).unwrap_or("");
        let caret = state.map(|s| s.caret).unwrap_or(0);
        let disabled = state.map(|s| s.disabled).unwrap_or(false);
        let text_color = if disabled { op.placeholder_color } else { op.color };
        let clip = Some(Rect {
            x: rx,
            y: ry,
            w: rw,
            h: rh,
        });
        if value.is_empty() && !op.placeholder.is_empty() {
            let baseline = if op.multiline {
                ry + ascent
            } else {
                ry + (rh - line_h) / 2 + ascent
            };
            self.draw_line_of_text(
                &font,
                size_px,
                &op.placeholder,
                rx,
                baseline,
                op.placeholder_color,
                false,
                alpha,
                clip,
            );
        }
        let display = if op.password {
            "*".repeat(value.chars().count())
        } else {
            value.to_string()
        };
        if op.multiline {
            let lines = wrap_lines(&font, size_px, &display, rw.max(1));
            let mut y = ry;
            for line in &lines {
                let baseline = y + ascent;
                self.draw_line_of_text(
                    &font, size_px, line, rx, baseline, text_color, false, alpha, clip,
                );
                y += line_h;
            }
            if focused {
                let (cx, cy) = caret_pos_multiline(&font, size_px, &display, rx, ry, rw, caret);
                let x = cx.max(rx).min(rx + rw - 1);
                self.fill_px_rect(
                    x,
                    cy,
                    (self.scale.ceil() as i32).max(1),
                    line_h.min(rh).max(4),
                    text_color,
                    alpha,
                );
            }
        } else {
            let baseline = ry + (rh - line_h) / 2 + ascent;
            let prefix = prefix_width(&font, size_px, &display, caret);
            let mut offset = 0;
            if focused && prefix > rw - 2 {
                offset = prefix - (rw - 2);
            }
            self.draw_line_of_text(
                &font,
                size_px,
                &display,
                rx - offset,
                baseline,
                text_color,
                false,
                alpha,
                clip,
            );
            if focused {
                let cx = (rx + (prefix - offset).max(0)).clamp(rx, rx + rw - 1);
                let cy = ry + (rh - line_h).max(0) / 2;
                self.fill_px_rect(
                    cx,
                    cy,
                    (self.scale.ceil() as i32).max(1),
                    (line_h - 2).max(4),
                    text_color,
                    alpha,
                );
            }
        }
    }

    pub fn draw_check(&mut self, rect: Rect, color: u32, alpha: f32) {
        let (x, y, w, h) = self.px_rect(rect);
        let t = (w as f32 / 8.0).max(1.5);
        let p1 = (x as f32 + w as f32 * 0.22, y as f32 + h as f32 * 0.52);
        let p2 = (x as f32 + w as f32 * 0.42, y as f32 + h as f32 * 0.72);
        let p3 = (x as f32 + w as f32 * 0.78, y as f32 + h as f32 * 0.30);
        self.stroke_line(p1.0, p1.1, p2.0, p2.1, t, color, alpha);
        self.stroke_line(p2.0, p2.1, p3.0, p3.1, t, color, alpha);
    }

    pub fn draw_chevron(&mut self, rect: Rect, color: u32, alpha: f32) {
        let (x, y, w, h) = self.px_rect(rect);
        let t = (w as f32 / 7.0).max(1.2);
        let p1 = (x as f32 + w as f32 * 0.22, y as f32 + h as f32 * 0.38);
        let p2 = (x as f32 + w as f32 * 0.5, y as f32 + h as f32 * 0.66);
        let p3 = (x as f32 + w as f32 * 0.78, y as f32 + h as f32 * 0.38);
        self.stroke_line(p1.0, p1.1, p2.0, p2.1, t, color, alpha);
        self.stroke_line(p2.0, p2.1, p3.0, p3.1, t, color, alpha);
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, color: u32, alpha: f32) {
        let half = thickness / 2.0;
        let min_x = (x0.min(x1) - half).floor() as i32;
        let max_x = (x0.max(x1) + half).ceil() as i32;
        let min_y = (y0.min(y1) - half).floor() as i32;
        let max_y = (y0.max(y1) + half).ceil() as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = (dx * dx + dy * dy).max(0.0001);
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let sx = px as f32 + 0.5;
                let sy = py as f32 + 0.5;
                let t = (((sx - x0) * dx + (sy - y0) * dy) / len2).clamp(0.0, 1.0);
                let qx = x0 + dx * t;
                let qy = y0 + dy * t;
                let d = ((sx - qx).powi(2) + (sy - qy).powi(2)).sqrt();
                let cov = (half + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(px, py, color, cov * alpha);
                }
            }
        }
    }
}

/// 动画进度变换：返回 (整体 y 偏移, 缩放, 透明度乘数, 文本显现比例, 渐变混合比例)。
fn anim_transform(
    anims: &[AnimRef],
    elapsed_ms: u64,
    base_opacity: f32,
) -> (f32, f32, f32, f32, f32) {
    let mut dy = 0.0f32;
    let mut zoom = 1.0f32;
    let mut alpha = base_opacity.clamp(0.0, 1.0);
    let mut reveal = 1.0f32;
    let mut gradient = 0.0f32;
    for a in anims {
        let progress = (elapsed_ms.saturating_sub(a.delay_ms as u64) as f32
            / a.duration_ms.max(1) as f32)
            .clamp(0.0, 1.0);
        let t = progress;
        let e = 1.0 - (1.0 - t).powi(3);
        match a.kind {
            AnimationKind::Fade => alpha *= e,
            AnimationKind::Up => dy += 16.0 * (1.0 - e),
            AnimationKind::Zoom => zoom *= 0.96 + 0.04 * e,
            // 逐字：前段延迟期间不显示文本，随后按比例逐渐显现。
            AnimationKind::Typewriter => reveal *= progress,
            // 渐变：颜色从主题主色平滑过渡回文字原色。
            AnimationKind::Gradient => gradient = gradient.max(1.0 - progress),
        }
    }
    (dy, zoom, alpha, reveal, gradient)
}

fn transform_op(op: &DrawOp, dy: f32, zoom: f32, scroll_y: i32) -> DrawOp {
    let tf = |rect: Rect| -> Rect {
        let cx = rect.x as f32 + rect.w as f32 / 2.0;
        let cy = rect.y as f32 + rect.h as f32 / 2.0;
        let w = ((rect.w as f32 * zoom).round() as i32).max(1);
        let h = ((rect.h as f32 * zoom).round() as i32).max(1);
        let x = (cx - w as f32 / 2.0).round() as i32;
        let y = (cy - h as f32 / 2.0 + dy).round() as i32 - scroll_y;
        Rect { x, y, w, h }
    };
    match op {
        DrawOp::Round {
            rect,
            fill,
            border,
            border_width,
            radius,
        } => DrawOp::Round {
            rect: tf(*rect),
            fill: *fill,
            border: *border,
            border_width: ((*border_width as f32) * zoom).round().max(0.0) as i32,
            radius: ((*radius as f32) * zoom).round() as i32,
        },
        DrawOp::Line { rect, color } => DrawOp::Line {
            rect: tf(*rect),
            color: *color,
        },
        DrawOp::Image { rect, data } => DrawOp::Image {
            rect: tf(*rect),
            data: data.clone(),
        },
        DrawOp::Text(t) => {
            let mut t = t.clone();
            t.rect = tf(t.rect);
            t.size = ((t.size as f32 * zoom).round() as i32).max(1);
            DrawOp::Text(t)
        }
        DrawOp::Input(i) => {
            let mut i = i.clone();
            i.rect = tf(i.rect);
            i.size = ((i.size as f32 * zoom).round() as i32).max(1);
            DrawOp::Input(i)
        }
        DrawOp::Chevron { rect, color } => DrawOp::Chevron {
            rect: tf(*rect),
            color: *color,
        },
    }
}

fn caret_pos_multiline(
    font: &FontRef<'static>,
    size_px: i32,
    text: &str,
    x: i32,
    y: i32,
    width: i32,
    caret_chars: usize,
) -> (i32, i32) {
    let lines = wrap_lines(font, size_px, text, width.max(1));
    let scale = PxScale::from(size_px.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let line_h = scaled.height().ceil().max(1.0) as i32;
    let mut remaining = caret_chars;
    let mut cy = y;
    for line in &lines {
        let count = line.chars().count();
        if remaining <= count {
            return (x + prefix_width(font, size_px, line, remaining), cy);
        }
        remaining -= count;
        cy += line_h;
    }
    (x, cy)
}

fn wrap_lines(font: &FontRef<'static>, size_px: i32, text: &str, wrap_w: i32) -> Vec<String> {
    let scale = PxScale::from(size_px.max(1) as f32);
    let scaled = font.as_scaled(scale);
    let mut lines: Vec<String> = Vec::new();
    if wrap_w <= 0 {
        for line in text.split('\n') {
            lines.push(line.trim_end_matches('\r').to_string());
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        return lines;
    }
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r');
        let mut line = String::new();
        let mut line_w = 0.0f32;
        for ch in raw.chars() {
            let adv = scaled.h_advance(scaled.glyph_id(ch));
            if !line.is_empty() && line_w + adv > wrap_w as f32 {
                lines.push(std::mem::take(&mut line));
                line_w = 0.0;
            }
            line.push(ch);
            line_w += adv;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub(crate) fn split_rgb(color: u32) -> (u8, u8, u8) {
    (
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
    )
}

fn mix_color(a: u32, b: u32, t: f32) -> u32 {
    let (ar, ag, ab) = split_rgb(a);
    let (br, bg, bb) = split_rgb(b);
    let lerp = |x: u8, y: u8| -> u32 { (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u32 };
    (lerp(ar, br) << 16) | (lerp(ag, bg) << 8) | lerp(ab, bb)
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

/// 检测输入类型是否允许输入该字符。
#[cfg_attr(windows, allow(dead_code))] // Windows 输入由原生 Edit 覆盖层过滤。
pub(crate) fn input_allows(input_type: InputType, ch: char) -> bool {
    match input_type {
        InputType::Number => ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+'),
        InputType::Email
        | InputType::Url
        | InputType::Tel
        | InputType::Search
        | InputType::Text
        | InputType::Password
        | InputType::Range => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::builtins::ui::model::ThemeKind;

    // 整窗缩放快路径：空白画布上整幅覆盖的源图按最近邻直拷，结果与透明底 source-over 一致
    #[test]
    fn full_canvas_scaled_image_copies_nearest_without_blending() {
        let mut p = Painter::canvas(
            2,
            2,
            2.0,
            None,
            Theme::for_kind(ThemeKind::Light),
            true,
            Vec::new(),
        );
        let data = Arc::new(ImageData {
            width: 2,
            height: 2,
            bgra: vec![
                1, 2, 3, 255, 4, 5, 6, 128, 7, 8, 9, 255, 10, 11, 12, 0,
            ],
        });
        p.draw_image(Rect { x: 0, y: 0, w: 2, h: 2 }, &data, 1.0);
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 4 + x) * 4;
            [
                p.pixels[i],
                p.pixels[i + 1],
                p.pixels[i + 2],
                p.pixels[i + 3],
            ]
        };
        assert_eq!(px(0, 0), [1, 2, 3, 255]);
        assert_eq!(px(1, 1), [1, 2, 3, 255]);
        assert_eq!(px(2, 0), [4, 5, 6, 128]);
        assert_eq!(px(0, 2), [7, 8, 9, 255]);
        assert_eq!(px(3, 3), [0, 0, 0, 0]);
    }
}
