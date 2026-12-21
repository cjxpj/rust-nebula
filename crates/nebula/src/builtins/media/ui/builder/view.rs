//! 窗口视图方法：获取网页 HTML、显示 / 刷新 / 关闭原生窗口。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{bind_action, html_method, parse_bool, value_to_int, HtmlState};
use crate::base::error::Result;
use crate::builtins::err;
use crate::builtins::ui::action::{
    register_web_actions, remove_web_actions, window_action_handler,
};
use crate::builtins::ui::convert::build_ui_doc;
use crate::builtins::ui::html::{render_body, render_full, render_head};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

fn parse_xy(d: &DicInputs, xi: usize, yi: usize) -> Result<(i32, i32)> {
    let x = d
        .inputs
        .get(xi)
        .and_then(value_to_int)
        .ok_or_else(|| err("窗口坐标需要整数"))?;
    let y = d
        .inputs
        .get(yi)
        .and_then(value_to_int)
        .ok_or_else(|| err("窗口坐标需要整数"))?;
    Ok((x as i32, y as i32))
}

/// 无参开关方法解析：空参视为开启，显式 false / 0 / 否 视为关闭。
fn flag_arg(d: &DicInputs) -> bool {
    let raw = d.inputs.string(1);
    if raw.trim().is_empty() {
        true
    } else {
        parse_bool(&raw).unwrap_or(true)
    }
}

pub(super) fn register(
    m: &mut HashMap<String, NasFunc>,
    state: &Arc<Mutex<HtmlState>>,
    node: Option<usize>,
) {
    m.insert(
        "获取".into(),
        html_method(state.clone(), node, |st, d| {
            register_web_actions(st, d);
            match d.inputs.string(1).trim() {
                "片段" | "主体" => Ok(Value::Str(render_body(st))),
                "头部" => Ok(Value::Str(render_head(st).trim_end_matches('\n').to_string())),
                _ => Ok(Value::Str(render_full(st))),
            }
        }),
    );
    m.insert(
        "显示".into(),
        html_method(state.clone(), node, |st, d| {
            let small = st.frameless || st.transparent;
            let min_w = if small { 16 } else { 320 };
            let min_h = if small { 16 } else { 240 };
            let width = d
                .inputs
                .get(1)
                .and_then(value_to_int)
                .unwrap_or(if small { 240 } else { 960 })
                .clamp(min_w, 7680) as i32;
            let height = d
                .inputs
                .get(2)
                .and_then(value_to_int)
                .unwrap_or(if small { 240 } else { 720 })
                .clamp(min_h, 4320) as i32;
            if d.len() >= 3 {
                if d.len() < 4 {
                    return Err(err("窗口坐标需要同时提供 X 和 Y"));
                }
                st.position = Some(parse_xy(d, 3, 4)?);
            }
            let doc = build_ui_doc(st);
            let title = window_title(st);
            let owner = crate::builtins::current_lib_owner(d);
            crate::builtins::ui_native::show(
                st.window_id,
                title,
                doc,
                width,
                height,
                window_action_handler(d.dic.clone(), d.v.clone()),
            )?;
            crate::builtins::ui_native::set_window_owner(st.window_id, owner.as_deref());
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置位置".into(),
        html_method(state.clone(), node, |st, d| {
            st.position = Some(parse_xy(d, 1, 2)?);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "移动".into(),
        html_method(state.clone(), node, |st, d| {
            let (x, y) = parse_xy(d, 1, 2)?;
            crate::builtins::ui_native::move_window(st.window_id, x, y)?;
            st.position = Some((x, y));
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "刷新".into(),
        html_method(state.clone(), node, |st, d| {
            let doc = build_ui_doc(st);
            let title = window_title(st);
            crate::builtins::ui_native::update(
                st.window_id,
                title,
                doc,
                window_action_handler(d.dic.clone(), d.v.clone()),
            )?;
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "关闭".into(),
        html_method(state.clone(), node, |st, _d| {
            remove_web_actions(&st.token);
            crate::builtins::ui_native::close(st.window_id)?;
            crate::builtins::ui_native::clear_window_owner(st.window_id);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置无边框".into(),
        html_method(state.clone(), node, |st, d| {
            st.frameless = flag_arg(d);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置置顶".into(),
        html_method(state.clone(), node, |st, d| {
            st.topmost = flag_arg(d);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置透明".into(),
        html_method(state.clone(), node, |st, d| {
            st.transparent = flag_arg(d);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置可拖动".into(),
        html_method(state.clone(), node, |st, d| {
            st.draggable = flag_arg(d);
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "设置窗口事件".into(),
        html_method(state.clone(), node, |st, d| {
            st.window_action = bind_action(d, 1)?;
            Ok(Value::Str(String::new()))
        }),
    );
    m.insert(
        "按键".into(),
        html_method(state.clone(), node, |st, d| {
            Ok(Value::Bool(crate::builtins::ui_native::key_down(
                st.window_id,
                &d.inputs.string(1),
            )))
        }),
    );
    m.insert(
        "鼠标位置".into(),
        html_method(state.clone(), node, |st, _d| {
            let (x, y) = crate::builtins::ui_native::pointer_position(st.window_id);
            Ok(Value::Str(format!("{x},{y}")))
        }),
    );
    m.insert(
        "鼠标按下".into(),
        html_method(state.clone(), node, |st, _d| {
            Ok(Value::Bool(crate::builtins::ui_native::pointer_down(
                st.window_id,
            )))
        }),
    );
    m.insert(
        "是否打开".into(),
        html_method(state.clone(), node, |st, _d| {
            Ok(Value::Bool(crate::builtins::ui_native::is_open(
                st.window_id,
            )))
        }),
    );
    m.insert(
        "设置吸附".into(),
        html_method(state.clone(), node, |st, d| {
            st.snap = flag_arg(d);
            st.snap_margin = d
                .inputs
                .get(2)
                .and_then(value_to_int)
                .unwrap_or(0)
                .clamp(0, 4096) as i32;
            st.snap_zone = d
                .inputs
                .get(3)
                .and_then(value_to_int)
                .unwrap_or(48)
                .clamp(0, 4096) as i32;
            Ok(Value::Str(String::new()))
        }),
    );
}

/// 原生窗口标题：页面标题为空时用默认名。
pub(crate) fn window_title(st: &HtmlState) -> &str {
    let title = st.title.trim();
    if title.is_empty() {
        "Nebula"
    } else {
        title
    }
}
