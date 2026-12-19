//! 相对方位创建窗口：`创建窗口上` / `创建窗口下` / `创建窗口左` / `创建窗口右`。
//!
//! 在窗口对象上调用后，以当前窗口为锚点返回一个新的独立窗口对象；
//! 新窗口首次 `显示` 时自动贴靠到锚点窗口对应方向（上/下方水平居中、左/右方垂直居中）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{build_window_class, html_method, new_window_state, HtmlState};
use crate::builtins::ui::model::{WindowDirection, WindowPlacement};
use crate::runtime::core::model::NasFunc;
use crate::runtime::core::value::Value;

const RELATIVE_METHODS: [(&str, WindowDirection); 4] = [
    ("创建窗口上", WindowDirection::Up),
    ("创建窗口下", WindowDirection::Down),
    ("创建窗口左", WindowDirection::Left),
    ("创建窗口右", WindowDirection::Right),
];

pub(super) fn register(
    m: &mut HashMap<String, NasFunc>,
    state: &Arc<Mutex<HtmlState>>,
    node: Option<usize>,
) {
    for (name, direction) in RELATIVE_METHODS {
        m.insert(
            name.to_string(),
            html_method(state.clone(), node, move |st, d| {
                let title = d.inputs.string(1).trim().to_string();
                let placement = WindowPlacement {
                    anchor: st.window_id,
                    direction,
                };
                let new_state = Arc::new(Mutex::new(new_window_state(title, Some(placement))));
                Ok(Value::Class(build_window_class(new_state, None)))
            }),
        );
    }
}
