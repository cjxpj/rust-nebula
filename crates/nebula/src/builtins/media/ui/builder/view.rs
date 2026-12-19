//! 窗口视图方法：获取网页 HTML、显示 / 刷新 / 关闭原生窗口。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{html_method, value_to_int, HtmlState};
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
            let width = d
                .inputs
                .get(1)
                .and_then(value_to_int)
                .unwrap_or(960)
                .clamp(320, 7680) as i32;
            let height = d
                .inputs
                .get(2)
                .and_then(value_to_int)
                .unwrap_or(720)
                .clamp(240, 4320) as i32;
            if d.len() >= 3 {
                if d.len() < 4 {
                    return Err(err("窗口坐标需要同时提供 X 和 Y"));
                }
                st.position = Some(parse_xy(d, 3, 4)?);
            }
            let doc = build_ui_doc(st);
            let title = window_title(st);
            crate::builtins::ui_native::show(
                st.window_id,
                title,
                doc,
                width,
                height,
                window_action_handler(d.dic.clone(), d.v.clone()),
            )?;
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
