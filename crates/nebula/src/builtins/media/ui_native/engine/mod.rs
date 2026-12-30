//! 跨平台原生窗口共享引擎：布局、自绘、输入编辑、表单状态与事件派发。
//!
//! Windows / Linux / macOS 三个平台后端只负责「系统窗口 + 事件转发 + 帧上屏」，
//! 其余逻辑全部由本引擎在 CPU 帧缓冲上完成，保证三端界面与行为一致。

mod layout;
mod paint;

use std::collections::HashMap;
use std::time::Instant;

use crate::builtins::ui::image::{self, load_bundled_font};
use crate::builtins::ui::model::{
    Align, Background, InputType, UiActionEvent, UiActionHandler, UiDoc, UiWidget,
};
use crate::builtins::ui::style::Theme;

use layout::{
    build_layout, CheckboxDef, Hit, HitKind, InputDef, LayoutResult, RangeDef, SelectBox,
};
use paint::{prefix_width, DrawOp, Fill, Painter, Rect, TextOp};

/// 输入框 / 多行输入框的编辑状态。
#[derive(Clone)]
pub(crate) struct InputState {
    pub value: String,
    pub caret: usize,
    pub multiline: bool,
    pub password: bool,
    pub input_type: InputType,
    pub readonly: bool,
    pub disabled: bool,
    pub placeholder: String,
}

/// 无边框窗口右上角内置窗口控制按钮动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WindowCommand {
    Minimize,
    Maximize,
    Close,
}

/// 键盘特殊键。
#[cfg_attr(windows, allow(dead_code))] // Backspace/Delete/Enter/Left/Right 由 Windows 原生 Edit 覆盖层处理。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Key {
    Backspace,
    Delete,
    Enter,
    Tab,
    Escape,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
}

/// 焦点输入框的信息（供 Windows Edit 覆盖层定位与同步）。
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct FocusedInput {
    pub name: String,
    /// 窗口逻辑坐标（已减滚动偏移）。
    pub rect: Rect,
    pub multiline: bool,
    pub password: bool,
    pub input_type: InputType,
    pub readonly: bool,
    pub disabled: bool,
    pub value: String,
    pub placeholder: String,
    pub size: i32,
}

const SELECT_ROW_H: i32 = 30;

pub(crate) struct SoftUi {
    doc: UiDoc,
    width: i32,
    height: i32,
    scale: f32,
    theme: Theme,
    layout: LayoutResult,
    inputs: HashMap<String, InputState>,
    range_values: HashMap<String, f64>,
    checks: HashMap<String, bool>,
    selects: HashMap<String, String>,
    focus: Option<String>,
    focus_base: Option<String>,
    pressed: Option<Hit>,
    open_select: Option<String>,
    pressed_select: Option<(String, String, String)>,
    dragging_range: Option<String>,
    dragging_scroll: Option<i32>,
    scroll_y: i32,
    anim_start: Instant,
    image_gen: u64,
    /// 界面里是否存在实时时间文本框；存在时每秒触发一次重绘。
    has_time: bool,
    time_tick_sec: i64,
    frame: Vec<u8>,
    dirty: bool,
    window_buttons: Vec<(Rect, WindowCommand)>,
    pointer: Option<(i32, i32)>,
    hover_button: Option<WindowCommand>,
    pressed_button: Option<WindowCommand>,
    pending_command: Option<WindowCommand>,
    window_maximized: bool,
}

/// 计算无边框不透明窗口右上角内置的三个窗口控制按钮（Windows 标题栏按钮）。
fn window_buttons_for(doc: &UiDoc, width: i32) -> Vec<(Rect, WindowCommand)> {
    if !cfg!(target_os = "windows")
        || !doc.frameless
        || doc.transparent
        || width < 160
    {
        return Vec::new();
    }
    let w = 40;
    let h = 28;
    let gap = 2;
    let right = 6;
    let top = 4;
    let total = w * 3 + gap * 2;
    let x = (width - right - total).max(0);
    let kinds = [
        WindowCommand::Minimize,
        WindowCommand::Maximize,
        WindowCommand::Close,
    ];
    kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
            (
                Rect {
                    x: x + i as i32 * (w + gap),
                    y: top,
                    w,
                    h,
                },
                *kind,
            )
        })
        .collect()
}

impl SoftUi {
    pub fn new(doc: UiDoc, width: i32, height: i32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let theme = Theme::for_kind(doc.theme);
        let layout = build_layout(&doc, width, height);
        let window_buttons = window_buttons_for(&doc, width);
        let mut ui = SoftUi {
            doc,
            width,
            height,
            scale: 1.0,
            theme,
            layout,
            inputs: HashMap::new(),
            range_values: HashMap::new(),
            checks: HashMap::new(),
            selects: HashMap::new(),
            focus: None,
            focus_base: None,
            pressed: None,
            open_select: None,
            pressed_select: None,
            dragging_range: None,
            dragging_scroll: None,
            scroll_y: 0,
            anim_start: Instant::now(),
            image_gen: image::generation(),
            has_time: false,
            time_tick_sec: chrono::Local::now().timestamp(),
            frame: Vec::new(),
            dirty: true,
            window_buttons,
            pointer: None,
            hover_button: None,
            pressed_button: None,
            pending_command: None,
            window_maximized: false,
        };
        ui.sync_states(false);
        ui.render();
        ui
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// 像素缩放（HiDPI）：仅影响绘制像素密度，布局仍使用逻辑像素。
    #[cfg_attr(all(not(windows), not(target_os = "macos")), allow(dead_code))]
    pub fn set_scale(&mut self, scale: f32) {
        let next = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        if (next - self.scale).abs() > 0.001 {
            self.scale = next;
            self.dirty = true;
        }
    }

    pub fn pixel_size(&self) -> (i32, i32) {
        (
            ((self.width as f32) * self.scale).round().max(1.0) as i32,
            ((self.height as f32) * self.scale).round().max(1.0) as i32,
        )
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn animating(&self) -> bool {
        self.layout.max_anim_ms > 0
            && self.anim_start.elapsed().as_millis() < self.layout.max_anim_ms as u128
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn doc_icon(&self) -> Option<std::sync::Arc<crate::builtins::ui::model::ImageData>> {
        self.doc.icon.clone()
    }

    /// 窗口行为开关：无边框 / 置顶 / 透明 / 可拖动。
    #[allow(dead_code)]
    pub fn window_options(&self) -> (bool, bool, bool, bool) {
        (
            self.doc.frameless,
            self.doc.topmost,
            self.doc.transparent,
            self.doc.draggable,
        )
    }

    /// 派发窗口级事件（`设置窗口事件` 绑定的函数）；未绑定时直接忽略。
    pub fn emit_window_event(
        &self,
        event: &str,
        x: i32,
        y: i32,
        handler: Option<&UiActionHandler>,
    ) -> bool {
        let Some(function) = self.doc.window_action.clone() else {
            return false;
        };
        if let Some(handler) = handler {
            handler(UiActionEvent {
                function,
                event: event.to_string(),
                control: String::new(),
                values: self.collect_values(),
                x,
                y,
            });
            true
        } else {
            false
        }
    }

    /// 拿当前帧（按需重绘）；像素格式为 BGRA，尺寸见 `pixel_size()`。
    pub fn frame(&mut self) -> &[u8] {
        if self.dirty || self.animating() {
            self.render();
        }
        &self.frame
    }

    pub fn set_doc(&mut self, doc: UiDoc) {
        self.doc = doc;
        self.theme = Theme::for_kind(self.doc.theme);
        self.rebuild(false);
        self.anim_start = Instant::now();
    }

    pub fn resize(&mut self, width: i32, height: i32) {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.rebuild(true);
    }

    /// 检查远程图片 / 远程图标是否加载完成；有变化时刷新并返回是否重绘。
    pub fn poll_async(&mut self) -> bool {
        let gen = image::generation();
        if gen == self.image_gen {
            return false;
        }
        self.image_gen = gen;
        let mut changed = false;
        if doc_has_remote_image(&self.doc) {
            self.rebuild(true);
            changed = true;
        }
        if self.doc.icon.is_none() {
            if let Some(src) = self.doc.icon_src.clone() {
                if src.starts_with("http://") || src.starts_with("https://") {
                    if let Some(data) = image::resolve_image(&src) {
                        self.doc.icon = Some(data);
                        self.dirty = true;
                        changed = true;
                    }
                }
            }
        }
        let now_sec = chrono::Local::now().timestamp();
        if self.has_time && now_sec != self.time_tick_sec {
            self.time_tick_sec = now_sec;
            self.dirty = true;
            changed = true;
        }
        changed
    }

    fn rebuild(&mut self, preserve: bool) {
        self.layout = build_layout(&self.doc, self.width, self.height);
        self.has_time = !self.layout.time_ops.is_empty();
        self.window_buttons = window_buttons_for(&self.doc, self.width);
        self.hover_button = None;
        self.pressed_button = None;
        self.pending_command = None;
        self.sync_states(preserve);
        self.clamp_scroll();
        self.dirty = true;
    }

    /// 取出待执行的窗口控制命令（最小化 / 最大化切换 / 关闭）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn take_window_command(&mut self) -> Option<WindowCommand> {
        self.pending_command.take()
    }

    /// 同步窗口最大化状态，用于切换右上角最大化 / 还原按钮图标。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_window_maximized(&mut self, on: bool) {
        if self.window_maximized != on {
            self.window_maximized = on;
            self.dirty = true;
        }
    }

    /// 坐标是否落在内置窗口控制按钮上（用于阻止拖动窗口抢占按钮点击）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn window_button_at(&self, x: i32, y: i32) -> bool {
        self.window_buttons.iter().any(|(rect, _)| rect.contains(x, y))
    }

    fn sync_states(&mut self, preserve: bool) {
        let old_inputs = std::mem::take(&mut self.inputs);
        for def in &self.layout.inputs {
            let mut state = if preserve {
                old_inputs.get(&def.name).cloned()
            } else {
                None
            }
            .unwrap_or(InputState {
                value: def.value.clone(),
                caret: def.value.chars().count(),
                multiline: def.multiline,
                password: def.input_type == InputType::Password,
                input_type: def.input_type,
                readonly: def.readonly,
                disabled: def.disabled,
                placeholder: def.placeholder.clone(),
            });
            state.multiline = def.multiline;
            state.password = def.input_type == InputType::Password;
            state.input_type = def.input_type;
            state.readonly = def.readonly;
            state.disabled = def.disabled;
            state.placeholder = def.placeholder.clone();
            let count = state.value.chars().count();
            if state.caret > count {
                state.caret = count;
            }
            self.inputs.insert(def.name.clone(), state);
        }
        let old_checks = std::mem::take(&mut self.checks);
        let old_ranges = std::mem::take(&mut self.range_values);
        for def in &self.layout.ranges {
            let value = if preserve {
                old_ranges
                    .get(&def.name)
                    .copied()
                    .unwrap_or(def.value)
                    .clamp(def.min, def.max)
            } else {
                def.value.clamp(def.min, def.max)
            };
            self.range_values.insert(def.name.clone(), value);
        }
        if let Some(name) = &self.dragging_range {
            if !self.layout.ranges.iter().any(|r| &r.name == name) {
                self.dragging_range = None;
            }
        }
        for def in &self.layout.checkboxes {
            let checked = if preserve {
                old_checks.get(&def.key).copied().unwrap_or(def.checked)
            } else {
                def.checked
            };
            self.checks.insert(def.key.clone(), checked);
        }
        let old_selects = std::mem::take(&mut self.selects);
        for def in &self.layout.selects {
            let selected = if preserve {
                old_selects
                    .get(&def.key)
                    .cloned()
                    .unwrap_or_else(|| def.selected.clone())
            } else {
                def.selected.clone()
            };
            self.selects.insert(def.key.clone(), selected);
        }
        if let Some(name) = &self.focus {
            if !self.inputs.contains_key(name) {
                self.focus = None;
            }
        }
        if let Some(key) = &self.open_select {
            if !self.layout.selects.iter().any(|s| &s.key == key) {
                self.open_select = None;
            }
        }
    }

    fn max_scroll(&self) -> i32 {
        (self.layout.content_h - self.height).max(0)
    }

    fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        self.scroll_y = self.scroll_y.clamp(0, max);
    }

    fn render(&mut self) {
        let elapsed = self.anim_start.elapsed().as_millis() as u64;
        for (idx, prefix, fmt) in std::mem::take(&mut self.layout.time_ops) {
            if let Some(item) = self.layout.ops.get_mut(idx) {
                if let DrawOp::Text(text) = &mut item.op {
                    text.text = format!("{}{}", prefix, crate::builtins::time::format_time_now(&fmt));
                }
            }
            self.layout.time_ops.push((idx, prefix, fmt));
        }
        let reuse = std::mem::take(&mut self.frame);
        let mut painter = Painter::canvas(
            self.width,
            self.height,
            self.scale,
            self.doc.background,
            self.theme,
            self.doc.transparent,
            reuse,
        );
        let scroll = self.scroll_y;
        for item in &self.layout.ops {
            painter.draw_item(item, scroll, elapsed, &self.inputs, self.focus.as_deref());
        }
        // 复选框勾选状态：随交互实时变化，绘制在静态指令之后。
        for cb in &self.layout.checkboxes {
            self.draw_checkbox(&mut painter, cb, scroll);
        }
        // 下拉框当前值文本：随选择实时变化。
        for sel in &self.layout.selects {
            self.draw_select_value(&mut painter, sel, scroll);
        }
        // 滑块轨道与滑块头：随拖动实时变化。
        for rg in &self.layout.ranges {
            self.draw_range(&mut painter, rg, scroll);
        }
        self.draw_scrollbar(&mut painter);
        if let Some(key) = self.open_select.clone() {
            self.draw_select_popup(&mut painter, &key);
        }
        self.draw_window_buttons(&mut painter);
        self.frame = painter.pixels;
        self.dirty = self.animating();
    }

    fn draw_window_buttons(&self, painter: &mut Painter) {
        let page_bg = match &self.doc.background {
            Some(Background::Solid(c)) => *c,
            _ => self.theme.bg,
        };
        for (rect, kind) in &self.window_buttons {
            let hovered = self.pointer.is_some_and(|(x, y)| rect.contains(x, y));
            let pressed = hovered && self.pressed_button == Some(*kind);
            let btn_bg = if *kind == WindowCommand::Close {
                if pressed { 0xD93B4A } else { 0xF7DDE0 }
            } else if pressed {
                0xDDE1EC
            } else {
                0xEEF0F6
            };
            if hovered || pressed {
                painter.fill_round(*rect, Some(Fill::Solid(btn_bg)), None, 0, 6, 1.0);
            }
            let color = if *kind == WindowCommand::Close && (hovered || pressed) {
                0xFFFFFF
            } else {
                self.theme.text
            };
            let cx = rect.x + rect.w / 2;
            let cy = rect.y + rect.h / 2;
            match kind {
                WindowCommand::Minimize => {
                    painter.fill_rect(
                        Rect {
                            x: cx - 5,
                            y: cy,
                            w: 10,
                            h: 1,
                        },
                        color,
                        1.0,
                    );
                }
                WindowCommand::Maximize => {
                    if self.window_maximized {
                        // 还原图标：两个错位的方框
                        let front_bg = if hovered || pressed { btn_bg } else { page_bg };
                        painter.fill_round(
                            Rect {
                                x: cx - 4,
                                y: cy - 5,
                                w: 7,
                                h: 7,
                            },
                            None,
                            Some(color),
                            1,
                            0,
                            1.0,
                        );
                        painter.fill_round(
                            Rect {
                                x: cx - 4,
                                y: cy - 2,
                                w: 7,
                                h: 7,
                            },
                            Some(Fill::Solid(front_bg)),
                            Some(color),
                            1,
                            0,
                            1.0,
                        );
                    } else {
                        painter.fill_round(
                            Rect {
                                x: cx - 4,
                                y: cy - 4,
                                w: 8,
                                h: 8,
                            },
                            None,
                            Some(color),
                            1,
                            0,
                            1.0,
                        );
                    }
                }
                WindowCommand::Close => {
                    let op = TextOp {
                        rect: *rect,
                        text: "×".to_string(),
                        size: 17,
                        color,
                        bold: false,
                        underline: false,
                        align: Align::Center,
                        wrap: false,
                        vcenter: true,
                        clip: false,
                    };
                    painter.draw_text(&op, 1.0);
                }
            }
        }
    }

    fn draw_checkbox(&self, painter: &mut Painter, cb: &CheckboxDef, scroll: i32) {
        let mut rect = cb.box_rect;
        rect.y -= scroll;
        let checked = self.checks.get(&cb.key).copied().unwrap_or(cb.checked);
        let fill = if checked {
            cb.checked_fill
        } else {
            cb.unchecked_fill
        };
        painter.fill_round(
            rect,
            Some(Fill::Solid(fill)),
            Some(cb.border),
            1,
            cb.radius,
            1.0,
        );
        if checked {
            painter.draw_check(rect, cb.check_color, 1.0);
        }
    }

    fn draw_range(&self, painter: &mut Painter, rg: &RangeDef, scroll: i32) {
        let mut rect = rg.rect;
        rect.y -= scroll;
        let value = self
            .range_values
            .get(&rg.name)
            .copied()
            .unwrap_or(rg.value)
            .clamp(rg.min, rg.max);
        let span = (rg.max - rg.min).max(f64::EPSILON);
        let ratio = ((value - rg.min) / span).clamp(0.0, 1.0) as f32;
        let thumb_w = 14;
        let travel = (rect.w - thumb_w).max(1);
        let thumb_x = rect.x + (travel as f32 * ratio).round() as i32;
        let track_x = rect.x + thumb_w / 2;
        let track_w = (rect.w - thumb_w).max(2);
        let track = Rect {
            x: track_x,
            y: rect.y + rect.h / 2 - 2,
            w: track_w,
            h: 4,
        };
        painter.fill_round(track, Some(Fill::Solid(rg.track)), None, 0, 2, 1.0);
        let fill_w = ((track_w as f32) * ratio).round() as i32;
        if fill_w > 0 {
            painter.fill_round(
                Rect {
                    x: track.x,
                    y: track.y,
                    w: fill_w.max(2),
                    h: 4,
                },
                Some(Fill::Solid(rg.fill)),
                None,
                0,
                2,
                1.0,
            );
        }
        let thumb = Rect {
            x: thumb_x,
            y: rect.y + (rect.h - thumb_w) / 2,
            w: thumb_w,
            h: thumb_w,
        };
        painter.fill_round(
            thumb,
            Some(Fill::Solid(rg.thumb)),
            Some(rg.border),
            2,
            thumb_w / 2,
            if rg.disabled { 0.5 } else { 1.0 },
        );
    }

    fn range_value_at(&self, rg: &RangeDef, x: i32) -> f64 {
        let thumb_w = 14;
        let travel = (rg.rect.w - thumb_w).max(1);
        let ratio = ((x - rg.rect.x - thumb_w / 2) as f64 / travel as f64).clamp(0.0, 1.0);
        let raw = rg.min + ratio * (rg.max - rg.min);
        let step = if rg.step > 0.0 { rg.step } else { 1.0 };
        let snapped = ((raw - rg.min) / step).round() * step + rg.min;
        snapped.clamp(rg.min, rg.max)
    }

    fn update_range_from_x(&mut self, name: &str, x: i32) -> bool {
        let Some(rg) = self.layout.ranges.iter().find(|r| r.name == name).cloned() else {
            return false;
        };
        let next = self.range_value_at(&rg, x);
        let current = self.range_values.get(name).copied().unwrap_or(rg.value);
        if (next - current).abs() < 1e-9 {
            return false;
        }
        self.range_values.insert(name.to_string(), next);
        self.dirty = true;
        true
    }

    fn draw_select_value(&self, painter: &mut Painter, sel: &SelectBox, scroll: i32) {
        let mut rect = sel.text_rect;
        rect.y -= scroll;
        let selected = self
            .selects
            .get(&sel.key)
            .cloned()
            .unwrap_or_else(|| sel.selected.clone());
        let (text, color) = if selected.is_empty() {
            ("请选择".to_string(), sel.muted_color)
        } else {
            (selected, sel.color)
        };
        painter.draw_text(
            &TextOp {
                rect,
                text,
                size: sel.size,
                color,
                bold: false,
                underline: false,
                align: Align::Left,
                wrap: false,
                vcenter: true,
                clip: true,
            },
            1.0,
        );
    }

    fn scrollbar_metrics(&self) -> Option<(i32, i32, i32)> {
        let max = self.max_scroll();
        if max <= 0 {
            return None;
        }
        let ratio = self.height as f32 / self.layout.content_h.max(1) as f32;
        let thumb_h = ((self.height as f32) * ratio).max(24.0).round() as i32;
        let thumb_h = thumb_h.min(self.height);
        let travel = (self.height - thumb_h).max(1);
        let thumb_y = ((self.scroll_y as f32 / max as f32) * travel as f32).round() as i32;
        Some((thumb_h, travel, thumb_y))
    }

    fn draw_scrollbar(&self, painter: &mut Painter) {
        let Some((thumb_h, _, thumb_y)) = self.scrollbar_metrics() else {
            return;
        };
        let track = Rect {
            x: self.width - 8,
            y: 0,
            w: 8,
            h: self.height,
        };
        painter.fill_rect(track, self.theme.border, 0.75);
        painter.fill_round(
            Rect {
                x: track.x + 1,
                y: thumb_y,
                w: 6,
                h: thumb_h,
            },
            Some(Fill::Solid(self.theme.muted)),
            None,
            0,
            3,
            0.85,
        );
    }

    fn select_item_rects(&self, sel: &SelectBox) -> Vec<(Rect, String)> {
        let mut out = Vec::new();
        let mut y = sel.rect.bottom() + 2;
        for item in &sel.items {
            out.push((
                Rect {
                    x: sel.rect.x,
                    y,
                    w: sel.rect.w,
                    h: SELECT_ROW_H,
                },
                item.clone(),
            ));
            y += SELECT_ROW_H;
        }
        out
    }

    fn draw_select_popup(&self, painter: &mut Painter, key: &str) {
        let Some(sel) = self.layout.selects.iter().find(|s| s.key == key) else {
            return;
        };
        let scroll = self.scroll_y;
        let items = self.select_item_rects(sel);
        if items.is_empty() {
            return;
        }
        let top = sel.rect.bottom() + 2 - scroll;
        let popup = Rect {
            x: sel.rect.x,
            y: top,
            w: sel.rect.w,
            h: items.len() as i32 * SELECT_ROW_H + 8,
        };
        painter.fill_round(
            popup,
            Some(Fill::Solid(self.theme.surface)),
            Some(self.theme.border),
            1,
            8,
            1.0,
        );
        let selected = self
            .selects
            .get(key)
            .cloned()
            .unwrap_or_else(|| sel.selected.clone());
        let mut y = top + 4;
        for item in &sel.items {
            let rect = Rect {
                x: popup.x + 4,
                y,
                w: popup.w - 8,
                h: SELECT_ROW_H,
            };
            if item == &selected {
                painter.fill_round(rect, Some(Fill::Solid(self.theme.badge_bg)), None, 0, 6, 1.0);
            }
            painter.draw_text(
                &TextOp {
                    rect: Rect {
                        x: rect.x + 8,
                        y,
                        w: (rect.w - 16).max(8),
                        h: rect.h,
                    },
                    text: item.clone(),
                    size: sel.size,
                    color: if item == &selected {
                        self.theme.badge_text
                    } else {
                        self.theme.text
                    },
                    bold: false,
                    underline: false,
                    align: Align::Left,
                    wrap: false,
                    vcenter: true,
                    clip: true,
                },
                1.0,
            );
            y += SELECT_ROW_H;
        }
    }

    /// 滚轮 / 程序滚动（逻辑像素，正数向下）。
    pub fn scroll_by(&mut self, px: i32) -> bool {
        let next = (self.scroll_y + px).clamp(0, self.max_scroll());
        if next == self.scroll_y {
            return false;
        }
        self.scroll_y = next;
        self.dirty = true;
        true
    }

    /// 提交当前输入框（失焦 / 回车）：值有变化且绑定动作时派发 `改变` 事件。
    pub fn commit_focus(&mut self, handler: Option<&UiActionHandler>, x: i32, y: i32) -> bool {
        let Some(name) = self.focus.clone() else {
            return false;
        };
        let Some(state) = self.inputs.get(&name) else {
            return false;
        };
        let value = state.value.clone();
        let changed = self.focus_base.as_deref() != Some(value.as_str());
        self.focus_base = Some(value.clone());
        if !changed {
            return false;
        }
        let Some(function) = self
            .layout
            .inputs
            .iter()
            .find(|d| d.name == name)
            .and_then(|d| d.action.clone())
        else {
            return false;
        };
        let event = UiActionEvent {
            function,
            event: "改变".to_string(),
            control: value,
            values: self.collect_values(),
            x,
            y,
        };
        if let Some(handler) = handler {
            handler(event);
            true
        } else {
            false
        }
    }

    /// 鼠标按下；返回是否改变了界面状态。
    pub fn mouse_down(&mut self, x: i32, y: i32, handler: Option<&UiActionHandler>) -> bool {
        self.pointer = Some((x, y));
        let hovered = self
            .window_buttons
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, kind)| *kind);
        self.hover_button = hovered;
        if let Some(kind) = hovered {
            self.open_select = None;
            self.pressed = None;
            self.pressed_button = Some(kind);
            self.pending_command = None;
            self.dirty = true;
            return true;
        }
        let cy = y + self.scroll_y;
        // 下拉框弹层优先。
        if let Some(key) = self.open_select.clone() {
            if let Some(sel) = self.layout.selects.iter().find(|s| s.key == key) {
                for (rect, item) in self.select_item_rects(sel) {
                    if rect.contains(x, cy) {
                        self.pressed_select = Some((key, item.clone(), item));
                        self.dirty = true;
                        return true;
                    }
                }
            }
            self.open_select = None;
            self.dirty = true;
            return true;
        }
        // 滚动条点击 / 拖拽。
        if self.max_scroll() > 0 && x >= self.width - 8 {
            if let Some((thumb_h, travel, thumb_y)) = self.scrollbar_metrics() {
                let grab = if y >= thumb_y && y < thumb_y + thumb_h {
                    y - thumb_y
                } else {
                    let next = (y - thumb_h / 2).clamp(0, travel);
                    self.scroll_y = ((next as f32 / travel as f32) * self.max_scroll() as f32)
                        .round() as i32;
                    thumb_h / 2
                };
                self.dragging_scroll = Some(grab);
                self.dirty = true;
                return true;
            }
        }
        self.pressed = None;
        let hits = self.layout.hits.clone();
        for hit in hits.iter().rev() {
            if !hit.rect.contains(x, cy) {
                continue;
            }
            match &hit.kind {
                HitKind::Input(name) => {
                    let def = self.layout.inputs.iter().find(|d| &d.name == name).cloned();
                    let Some(def) = def else { continue };
                    if def.disabled {
                        return true;
                    }
                    if self.focus.as_deref() != Some(name.as_str()) {
                        self.commit_focus(handler, x, y);
                    }
                    self.focus = Some(name.clone());
                    self.focus_base = self.inputs.get(name).map(|state| state.value.clone());
                    let caret = self.caret_from_click(&def, x);
                    if let Some(state) = self.inputs.get_mut(name) {
                        state.caret = caret;
                    }
                    self.dirty = true;
                    return true;
                }
                HitKind::Range(name) => {
                    let disabled = self
                        .layout
                        .ranges
                        .iter()
                        .find(|r| &r.name == name)
                        .map(|r| r.disabled)
                        .unwrap_or(true);
                    if disabled {
                        return true;
                    }
                    self.commit_focus(handler, x, y);
                    self.focus = None;
                    self.dragging_range = Some(name.clone());
                    self.update_range_from_x(name, x);
                    self.dirty = true;
                    return true;
                }
                HitKind::Click { .. } => {
                    self.commit_focus(handler, x, y);
                    self.focus = None;
                    self.pressed = Some(hit.clone());
                    self.dirty = true;
                    return true;
                }
                HitKind::Checkbox { disabled, .. } => {
                    if *disabled {
                        return true;
                    }
                    self.commit_focus(handler, x, y);
                    self.focus = None;
                    self.pressed = Some(hit.clone());
                    self.dirty = true;
                    return true;
                }
                HitKind::Select { key } => {
                    self.commit_focus(handler, x, y);
                    self.focus = None;
                    self.open_select = if self.open_select.as_deref() == Some(key.as_str()) {
                        None
                    } else {
                        Some(key.clone())
                    };
                    self.dirty = true;
                    return true;
                }
            }
        }
        self.commit_focus(handler, x, y);
        let changed = self.focus.is_some() || self.open_select.is_some();
        self.focus = None;
        self.open_select = None;
        if changed {
            self.dirty = true;
        }
        changed
    }

    /// 鼠标松开：派发点击 / 切换复选框 / 选中下拉项。
    pub fn mouse_up(&mut self, x: i32, y: i32, handler: Option<&UiActionHandler>) -> bool {
        self.pointer = Some((x, y));
        if let Some(kind) = self.pressed_button.take() {
            self.dirty = true;
            let inside = self
                .window_buttons
                .iter()
                .any(|(rect, k)| *k == kind && rect.contains(x, y));
            if inside {
                self.pending_command = Some(kind);
            }
            return true;
        }
        let cy = y + self.scroll_y;
        if self.dragging_scroll.take().is_some() {
            return true;
        }
        if let Some(name) = self.dragging_range.take() {
            self.update_range_from_x(&name, x);
            if let Some(rg) = self.layout.ranges.iter().find(|r| r.name == name).cloned() {
                if let Some(function) = rg.action.clone() {
                    let value = self.range_values.get(&name).copied().unwrap_or(rg.value);
                    let event = UiActionEvent {
                        function,
                        event: "改变".to_string(),
                        control: format_range_value(value, &rg),
                        values: self.collect_values(),
                        x,
                        y,
                    };
                    if let Some(handler) = handler {
                        handler(event);
                    }
                }
            }
            return true;
        }
        if let Some((key, value, control)) = self.pressed_select.take() {
            let Some(sel) = self.layout.selects.iter().find(|s| s.key == key).cloned() else {
                self.open_select = None;
                return true;
            };
            let hit_item = self
                .select_item_rects(&sel)
                .into_iter()
                .any(|(rect, item)| rect.contains(x, cy) && item == value);
            if hit_item {
                self.selects.insert(key.clone(), value.clone());
                self.open_select = None;
                self.dirty = true;
                if let Some(function) = sel.action.clone() {
                    let event = UiActionEvent {
                        function,
                        event: "改变".to_string(),
                        control,
                        values: self.collect_values(),
                        x,
                        y,
                    };
                    if let Some(handler) = handler {
                        handler(event);
                    }
                }
                return true;
            }
            if !sel.rect.contains(x, cy) {
                self.open_select = None;
                self.dirty = true;
                return true;
            }
            return false;
        }
        let Some(hit) = self.pressed.take() else {
            return false;
        };
        self.dirty = true;
        if !hit.rect.contains(x, cy) {
            return false;
        }
        match hit.kind {
            HitKind::Click {
                action,
                href,
                control,
            } => {
                if let Some(function) = action {
                    let event = UiActionEvent {
                        function,
                        event: "点击".to_string(),
                        control,
                        values: self.collect_values(),
                        x,
                        y,
                    };
                    if let Some(handler) = handler {
                        handler(event);
                    }
                    return true;
                }
                if let Some(url) = href {
                    open_url(&url);
                    return true;
                }
                false
            }
            HitKind::Checkbox {
                key,
                control,
                action,
                disabled,
            } => {
                if disabled {
                    return true;
                }
                let next = !self.checks.get(&key).copied().unwrap_or(false);
                self.checks.insert(key, next);
                self.dirty = true;
                if let Some(function) = action {
                    let event = UiActionEvent {
                        function,
                        event: "改变".to_string(),
                        control,
                        values: self.collect_values(),
                        x,
                        y,
                    };
                    if let Some(handler) = handler {
                        handler(event);
                    }
                }
                true
            }
            HitKind::Input(_) | HitKind::Range(_) | HitKind::Select { .. } => false,
        }
    }

    /// 鼠标移动（滑块 / 滚动条拖拽 / 窗口按钮悬停）；返回是否重绘。
    pub fn mouse_move(&mut self, x: i32, y: i32) -> bool {
        self.pointer = Some((x, y));
        let hovered = self
            .window_buttons
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, kind)| *kind);
        let hover_changed = hovered != self.hover_button;
        if hover_changed {
            self.hover_button = hovered;
            self.dirty = true;
        }
        if let Some(name) = self.dragging_range.clone() {
            let _ = y;
            return self.update_range_from_x(&name, x) || hover_changed;
        }
        let Some(grab) = self.dragging_scroll else {
            return hover_changed;
        };
        let _ = x;
        let max = self.max_scroll();
        if max <= 0 {
            self.dragging_scroll = None;
            return hover_changed;
        }
        let (thumb_h, travel, _) = match self.scrollbar_metrics() {
            Some(v) => v,
            None => return hover_changed,
        };
        let _ = thumb_h;
        let thumb_y = (y - grab).clamp(0, travel);
        let next = ((thumb_y as f32 / travel as f32) * max as f32).round() as i32;
        if next != self.scroll_y {
            self.scroll_y = next;
            self.dirty = true;
            return true;
        }
        hover_changed
    }

    /// 当前坐标是否悬停在可点击控件上（用于手型光标）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn hand_at(&self, x: i32, y: i32) -> bool {
        if self.window_buttons.iter().any(|(rect, _)| rect.contains(x, y)) {
            return true;
        }
        let cy = y + self.scroll_y;
        for hit in self.layout.hits.iter().rev() {
            if !hit.rect.contains(x, cy) {
                continue;
            }
            return match &hit.kind {
                HitKind::Input(_) => false,
                HitKind::Click { .. } | HitKind::Range(_) | HitKind::Select { .. } => true,
                HitKind::Checkbox { disabled, .. } => !disabled,
            };
        }
        false
    }

    /// 向焦点输入框插入文本（平台字符事件）。
    #[cfg_attr(windows, allow(dead_code))]
    pub fn input_text(&mut self, text: &str) -> bool {
        let Some(name) = self.focus.clone() else {
            return false;
        };
        let Some(state) = self.inputs.get_mut(&name) else {
            return false;
        };
        if state.disabled || state.readonly {
            return false;
        }
        let multiline = state.multiline;
        let input_type = state.input_type;
        let mut chars: Vec<char> = state.value.chars().collect();
        let mut caret = state.caret.min(chars.len());
        let mut inserted = 0usize;
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                if !multiline {
                    continue;
                }
            } else if !paint::input_allows(input_type, ch) {
                continue;
            }
            chars.insert(caret, ch);
            caret += 1;
            inserted += 1;
        }
        if inserted == 0 {
            return false;
        }
        state.value = chars.into_iter().collect();
        state.caret = caret;
        self.dirty = true;
        true
    }

    /// 同步外部编辑控件（Windows Edit 覆盖层）的文本值。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_input_value(&mut self, name: &str, value: &str) -> bool {
        let Some(state) = self.inputs.get_mut(name) else {
            return false;
        };
        if state.value == value {
            return false;
        }
        state.value = value.to_string();
        state.caret = value.chars().count();
        self.dirty = true;
        true
    }

    /// 处理特殊键；返回是否消耗了按键。
    pub fn key(&mut self, key: Key) -> bool {
        if key == Key::Escape {
            let had = self.open_select.take().is_some() | self.focus.take().is_some();
            if had {
                self.dirty = true;
            }
            return had;
        }
        if key == Key::Tab {
            return self.focus_next();
        }
        let Some(name) = self.focus.clone() else {
            return false;
        };
        let Some(state) = self.inputs.get_mut(&name) else {
            return false;
        };
        let mut chars: Vec<char> = state.value.chars().collect();
        let mut caret = state.caret.min(chars.len());
        match key {
            Key::Backspace => {
                if state.readonly || state.disabled || caret == 0 {
                    return false;
                }
                chars.remove(caret - 1);
                caret -= 1;
            }
            Key::Delete => {
                if state.readonly || state.disabled || caret >= chars.len() {
                    return false;
                }
                chars.remove(caret);
            }
            Key::Enter => {
                if state.readonly || state.disabled || !state.multiline {
                    return false;
                }
                chars.insert(caret, '\n');
                caret += 1;
            }
            Key::Left => {
                if caret == 0 {
                    return false;
                }
                caret -= 1;
            }
            Key::Right => {
                if caret >= chars.len() {
                    return false;
                }
                caret += 1;
            }
            Key::Home => caret = 0,
            Key::End => caret = chars.len(),
            Key::Up | Key::Down => return false,
            Key::Tab | Key::Escape => unreachable!(),
        }
        state.value = chars.into_iter().collect();
        state.caret = caret;
        self.dirty = true;
        true
    }

    fn focus_next(&mut self) -> bool {
        let names: Vec<String> = self
            .layout
            .inputs
            .iter()
            .filter(|d| !d.disabled)
            .map(|d| d.name.clone())
            .collect();
        if names.is_empty() {
            return false;
        }
        let next = match &self.focus {
            None => Some(names[0].clone()),
            Some(cur) => {
                let idx = names.iter().position(|n| n == cur);
                match idx {
                    Some(i) if i + 1 < names.len() => Some(names[i + 1].clone()),
                    _ => None,
                }
            }
        };
        self.focus = next;
        if let Some(name) = &self.focus {
            if let Some(state) = self.inputs.get_mut(name) {
                state.caret = state.value.chars().count();
            }
        }
        self.dirty = true;
        true
    }

    fn caret_from_click(&self, def: &InputDef, x: i32) -> usize {
        let Some(state) = self.inputs.get(&def.name) else {
            return 0;
        };
        let Some(font) = load_bundled_font() else {
            return state.value.chars().count();
        };
        let rel = (x - def.rect.x).max(0);
        let chars: Vec<char> = state.value.chars().collect();
        let mut best = chars.len();
        for i in 0..=chars.len() {
            let prefix: String = chars[..i].iter().collect();
            let w = prefix_width(&font, def.size, &prefix, i);
            if w >= rel {
                best = i;
                break;
            }
        }
        best
    }

    /// 焦点输入框信息（Windows 覆盖层同步 / 平台定位用）。
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn focused_input(&self) -> Option<FocusedInput> {
        let name = self.focus.as_deref()?;
        let def = self.layout.inputs.iter().find(|d| d.name == name)?;
        let state = self.inputs.get(name)?;
        let mut rect = def.rect;
        rect.y -= self.scroll_y;
        Some(FocusedInput {
            name: def.name.clone(),
            rect,
            multiline: def.multiline,
            password: def.input_type == InputType::Password,
            input_type: def.input_type,
            readonly: def.readonly,
            disabled: def.disabled,
            value: state.value.clone(),
            placeholder: def.placeholder.clone(),
            size: def.size,
        })
    }

    /// 汇总全部表单控件的值（名称 → 文本 JSON），供动作函数读取 `%值%`。
    pub fn collect_values(&self) -> String {
        let mut map = serde_json::Map::new();
        for def in &self.layout.inputs {
            if let Some(state) = self.inputs.get(&def.name) {
                map.insert(
                    def.name.clone(),
                    serde_json::Value::String(state.value.clone()),
                );
            }
        }
        for def in &self.layout.ranges {
            if def.name.is_empty() {
                continue;
            }
            let value = self.range_values.get(&def.name).copied().unwrap_or(def.value);
            map.insert(
                def.name.clone(),
                serde_json::Value::String(format_range_value(value, def)),
            );
        }
        for def in &self.layout.checkboxes {
            if def.name.is_empty() {
                continue;
            }
            let checked = self.checks.get(&def.key).copied().unwrap_or(def.checked);
            map.insert(
                def.name.clone(),
                serde_json::Value::String(if checked { "true" } else { "false" }.to_string()),
            );
        }
        for def in &self.layout.selects {
            if def.name.is_empty() {
                continue;
            }
            let selected = self
                .selects
                .get(&def.key)
                .cloned()
                .unwrap_or_else(|| def.selected.clone());
            map.insert(def.name.clone(), serde_json::Value::String(selected));
        }
        serde_json::Value::Object(map).to_string()
    }
}

fn format_range_value(value: f64, _rg: &RangeDef) -> String {
    if (value - value.round()).abs() < 1e-6 {
        format!("{}", value.round() as i64)
    } else {
        let text = format!("{:.2}", value);
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn doc_has_remote_image(doc: &UiDoc) -> bool {
    fn walk(w: &UiWidget) -> bool {
        if let Some(img) = &w.image {
            if img.src.starts_with("http://") || img.src.starts_with("https://") {
                return true;
            }
        }
        w.children.iter().any(walk)
    }
    doc.widgets.iter().any(walk)
}

/// 用系统默认程序打开链接（允许 http/https/mailto/file 与绝对路径）。
pub(crate) fn open_url(url: &str) {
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
    if (url.starts_with("http://") || url.starts_with("https://"))
        && crate::security::capability::check(
            crate::security::capability::Cap::UiBrowser,
            url,
            "创建窗口.显示",
        )
        .is_err()
    {
        return;
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let file: Vec<u16> = OsStr::new(url).encode_wide().chain(Some(0)).collect();
        unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = url;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::ui::model::{
        AnimationKind, Background, ButtonKind, InputType, PanelKind, TextKind, ThemeKind,
        UiAnimation, UiCheckbox, UiInput, UiItems, UiKind, UiSelect, UiTable, UiWidget,
    };

    fn node(kind: UiKind) -> UiWidget {
        UiWidget {
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn soft_ui_input_edit_and_collect() {
        let input = UiInput {
            name: "主机".to_string(),
            placeholder: "请输入".to_string(),
            ..Default::default()
        };
        let _ = InputType::Text;
        let doc = UiDoc {
            theme: ThemeKind::Dark,
            background: None,
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![UiWidget {
                kind: UiKind::Input,
                input: Some(input),
                ..Default::default()
            }],
        };
        let mut ui = SoftUi::new(doc, 600, 320);
        let frame = ui.frame();
        assert_eq!(frame.len(), 600 * 320 * 4);
        assert!(ui.mouse_down(60, 30, None));
        assert!(ui.input_text("127.0.0.1"));
        assert!(ui.collect_values().contains("127.0.0.1"));
        assert!(ui.key(Key::Backspace));
        assert!(ui.collect_values().contains("127.0.0."));
        ui.mouse_down(500, 250, None);
        assert!(!ui.input_text("x"));
    }

    #[test]
    fn soft_ui_textarea_multiline() {
        let input = UiInput {
            name: "查询".to_string(),
            ..Default::default()
        };
        let mut ta = node(UiKind::Textarea);
        ta.input = Some(input);
        ta.style.height = Some(140);
        let doc = UiDoc {
            theme: ThemeKind::Dark,
            background: None,
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![ta],
        };
        let mut ui = SoftUi::new(doc, 600, 320);
        assert!(ui.mouse_down(80, 40, None));
        assert!(ui.input_text("SELECT 1"));
        assert!(ui.key(Key::Enter));
        assert!(ui.input_text("FROM demo"));
        assert!(ui.collect_values().contains("SELECT 1\\nFROM demo"));
    }

    #[test]
    fn soft_ui_desktop_layout_renders_without_overflow() {
        let mut side = UiWidget::panel(PanelKind::Nav);
        side.style.width = Some(150);
        side.children.push(UiWidget::text(TextKind::Paragraph, "工具分类"));
        side.children.push(UiWidget {
            kind: UiKind::Options,
            items: Some(UiItems {
                items: vec!["My".to_string(), "MySQL".to_string()],
                selected: "MySQL".to_string(),
            }),
            ..Default::default()
        });
        let mut main = UiWidget::panel(PanelKind::Col);
        main.style.grow = 1.0;
        let mut query = UiWidget {
            kind: UiKind::Textarea,
            input: Some(UiInput {
                name: "查询".to_string(),
                placeholder: "SQL".to_string(),
                value: "SELECT id, name FROM demo".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        query.style.height = Some(140);
        main.children.push(query);
        main.children.push(UiWidget {
            kind: UiKind::Tabs,
            items: Some(UiItems {
                items: vec!["查询 1".to_string(), "查询 2".to_string()],
                selected: "查询 1".to_string(),
            }),
            ..Default::default()
        });
        main.children.push(UiWidget {
            kind: UiKind::Table,
            table: Some(UiTable {
                columns: vec!["id".to_string(), "name".to_string()],
                rows: vec![
                    vec!["1".to_string(), "Alice".to_string()],
                    vec!["2".to_string(), "NULL".to_string()],
                ],
            }),
            ..Default::default()
        });
        main.children.push(UiWidget {
            kind: UiKind::Button(ButtonKind::Primary),
            text: "运行".to_string(),
            ..Default::default()
        });
        let mut row = UiWidget::panel(PanelKind::Row);
        row.style.grow = 1.0;
        row.children.push(side);
        row.children.push(main);
        let mut root = UiWidget::panel(PanelKind::Row);
        root.style.grow = 1.0;
        root.children.push(row);
        let doc = UiDoc {
            theme: ThemeKind::Dark,
            background: None,
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![root],
        };
        let mut ui = SoftUi::new(doc, 1000, 680);
        assert_eq!(ui.frame().len(), 1000 * 680 * 4);
        assert!(!ui.scroll_by(1));
    }

    #[test]
    fn soft_ui_scrolls_long_content() {
        let mut col = UiWidget::panel(PanelKind::Col);
        for i in 0..60 {
            col.children.push(UiWidget::text(
                TextKind::Paragraph,
                format!("第 {i} 行内容，用来撑高页面"),
            ));
        }
        let doc = UiDoc {
            theme: ThemeKind::Light,
            background: None,
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![col],
        };
        let mut ui = SoftUi::new(doc, 480, 240);
        let before = ui.frame().to_vec();
        assert!(ui.scroll_by(120));
        assert_ne!(before, ui.frame().to_vec());
    }

    #[test]
    fn soft_ui_checkbox_and_select_state() {
        let mut cb = node(UiKind::Checkbox);
        cb.text = "自动更新".to_string();
        cb.checkbox = Some(UiCheckbox {
            key: "自动更新".to_string(),
            name: "自动更新".to_string(),
            checked: false,
            disabled: false,
        });
        let mut sel = node(UiKind::Select);
        sel.select = Some(UiSelect {
            key: "引擎".to_string(),
            name: "引擎".to_string(),
            items: vec!["MySQL".to_string(), "PostgreSQL".to_string()],
            selected: "MySQL".to_string(),
        });
        let mut col = UiWidget::panel(PanelKind::Col);
        col.children.push(cb);
        col.children.push(sel);
        let doc = UiDoc {
            theme: ThemeKind::Dark,
            background: None,
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![col],
        };
        let mut ui = SoftUi::new(doc, 420, 320);
        let _ = ui.frame();
        // 复选框：点击切换状态并进入 %值%。
        let cb_def = ui.layout.checkboxes[0].clone();
        let hit = ui.layout.hits.iter().find(|h| matches!(h.kind, HitKind::Checkbox { .. })).cloned().unwrap();
        assert!(ui.mouse_down(hit.rect.x + 4, hit.rect.y + 4, None));
        assert!(ui.mouse_up(hit.rect.x + 4, hit.rect.y + 4, None));
        assert!(ui.collect_values().contains("\"自动更新\":\"true\""));
        let _ = cb_def;
        // 下拉框：点开弹层并选择第二项。
        let sel_def = ui.layout.selects[0].clone();
        assert!(ui.mouse_down(sel_def.rect.x + 4, sel_def.rect.y + 4, None));
        let item_rect = ui.select_item_rects(&sel_def)[1].0;
        assert!(ui.mouse_down(item_rect.x + 4, item_rect.y + 4, None));
        assert!(ui.mouse_up(item_rect.x + 4, item_rect.y + 4, None));
        assert!(ui.collect_values().contains("\"引擎\":\"PostgreSQL\""));
    }

    #[test]
    fn soft_ui_style_background_and_animation() {
        let mut card = UiWidget::panel(PanelKind::Plain);
        card.style.height = Some(120);
        card.style.background = Some(0x112233);
        card.style.padding = Some(crate::builtins::ui::model::Edges::all(8));
        card.animation = Some(UiAnimation {
            kind: AnimationKind::Fade,
            delay_ms: 0,
            duration_ms: 30,
        });
        let doc = UiDoc {
            theme: ThemeKind::Light,
            background: Some(Background::Solid(0x0A0B0C)),
            foreground: None,
            position: None,
            placement: None,
            icon: None,
            icon_src: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
            widgets: vec![card],
        };
        let mut ui = SoftUi::new(doc, 320, 200);
        // 动画进行中 dirty 保持 true；结束后自动落回 false。
        std::thread::sleep(std::time::Duration::from_millis(80));
        let _ = ui.frame();
        assert!(!ui.dirty(), "动画结束后不应继续标脏");
        let frame = ui.frame();
        // 中心点落在卡片（#112233）内。
        let idx = ((100 * 320 + 100) * 4) as usize;
        assert_eq!(&frame[idx..idx + 3], &[0x33, 0x22, 0x11]);
    }
}
