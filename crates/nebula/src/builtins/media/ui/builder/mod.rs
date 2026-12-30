//! `$创建窗口$` 的组件树构建器（HTML 目标）。
//!
//! 构建器维护一棵轻量 DOM（[`HtmlState`] / [`HtmlNode`]），方法按职责分到
//! `meta`（页面 / 布局 / 样式）、`content`（文本 / 媒体 / 数据控件）、`form`
//! （表单控件）、`view`（获取 / 显示 / 刷新 / 关闭）。同一棵树分别交给
//! `html` 模块输出网页或 `convert` 模块转成原生组件树。

mod content;
mod form;
mod meta;
mod relative;
mod view;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::base::error::Result;
use crate::builtins::err;
use crate::builtins::ui::model::{AnimationKind, UiAnimation, WindowPlacement};
use crate::builtins::ui::style::StyleSheet;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{DicClass, FuncBox, NasFunc};
use crate::runtime::core::value::{PropAccessor, Val, Value};

/// 构建器 DOM 节点。
#[derive(Clone, Debug)]
pub(crate) struct HtmlNode {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub raw: bool,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
    pub animation: Option<UiAnimation>,
    /// `设置实时时间` 的格式串：追加在节点静态文本之后实时渲染。
    pub time_format: Option<String>,
}

impl HtmlNode {
    pub fn elem(tag: &str, attrs: Vec<(String, String)>, text: impl Into<String>) -> Self {
        HtmlNode {
            tag: tag.to_string(),
            attrs,
            text: text.into(),
            raw: false,
            children: Vec::new(),
            parent: None,
            animation: None,
            time_format: None,
        }
    }

    pub fn raw(text: impl Into<String>) -> Self {
        HtmlNode {
            tag: String::new(),
            attrs: Vec::new(),
            text: text.into(),
            raw: true,
            children: Vec::new(),
            parent: None,
            animation: None,
            time_format: None,
        }
    }
}

/// 页面头 `<meta>` / `<link>`。
#[derive(Clone, Debug)]
pub(crate) struct HtmlMeta {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
}

/// 窗口构建器状态。
pub(crate) struct HtmlState {
    pub lang: String,
    pub title: String,
    pub metas: Vec<HtmlMeta>,
    pub styles: Vec<String>,
    pub stylesheet: StyleSheet,
    pub scripts: Vec<String>,
    pub nodes: Vec<HtmlNode>,
    pub body: Vec<usize>,
    pub stack: Vec<usize>,
    pub body_attrs: Vec<(String, String)>,
    /// 节点绑定的函数值（按钮 / 链接 / 标签页 / 选项 / 复选框 / 下拉框）。
    pub actions: HashMap<usize, Arc<FuncBox>>,
    /// 网页动作令牌：不可猜测，网页端凭它调用注入函数。
    pub token: String,
    pub window_id: u64,
    /// `设置图像` 设置的实时画面。
    pub image: Option<Arc<crate::builtins::ui::model::ImageData>>,
    /// `设置图标` 的原始地址（显示/转换时解析为窗口图标）。
    pub icon_src: Option<String>,
    /// 直接作用于整个窗口 / body 的入场动画（未选中布局句柄时调用 `设置动画`）。
    pub body_animation: Option<UiAnimation>,
    /// 相对某个锚点窗口在上/下/左/右创建时的贴靠信息。
    pub anchor: Option<WindowPlacement>,
    /// 窗口创建坐标（屏幕逻辑像素，左上角原点）。
    pub position: Option<(i32, i32)>,
    /// 窗口行为：无边框 / 置顶 / 透明 / 可拖动 / 窗口事件。
    pub frameless: bool,
    pub topmost: bool,
    pub transparent: bool,
    pub draggable: bool,
    pub window_action: Option<Arc<FuncBox>>,
    /// 拖动结束吸附工作区边缘开关 / 边距 / 触发区间（逻辑像素）。
    pub snap: bool,
    pub snap_margin: i32,
    pub snap_zone: i32,
}

impl HtmlState {
    /// 构造一个临时构建器状态，用于把 `设置原始` 的 HTML 片段解析成组件子树。
    pub(crate) fn fragment() -> HtmlState {
        HtmlState {
            lang: String::new(),
            title: String::new(),
            metas: Vec::new(),
            styles: Vec::new(),
            stylesheet: StyleSheet::default(),
            scripts: Vec::new(),
            nodes: Vec::new(),
            body: Vec::new(),
            stack: Vec::new(),
            body_attrs: Vec::new(),
            actions: HashMap::new(),
            token: String::new(),
            window_id: 0,
            image: None,
            icon_src: None,
            body_animation: None,
            anchor: None,
            position: None,
            frameless: false,
            topmost: false,
            transparent: false,
            draggable: false,
            window_action: None,
            snap: false,
            snap_margin: 0,
            snap_zone: 48,
        }
    }
}

/// 新建一份窗口构建器状态。
pub(crate) fn new_window_state(title: String, anchor: Option<WindowPlacement>) -> HtmlState {
    HtmlState {
        lang: "zh-CN".to_string(),
        title,
        metas: Vec::new(),
        styles: Vec::new(),
        stylesheet: StyleSheet::default(),
        scripts: Vec::new(),
        nodes: Vec::new(),
        body: Vec::new(),
        stack: Vec::new(),
        body_attrs: Vec::new(),
        actions: HashMap::new(),
        token: new_window_token(),
        window_id: NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed),
        image: None,
        icon_src: None,
        body_animation: None,
        anchor,
        position: None,
        frameless: true,
        topmost: false,
        transparent: false,
        draggable: false,
        window_action: None,
        snap: false,
        snap_margin: 0,
        snap_zone: 48,
    }
}

static NEXT_WINDOW_ID: AtomicU64 = AtomicU64::new(1);

fn new_window_token() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(32);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `$创建窗口$` 内置函数入口。
pub(crate) fn window_new(d: &mut DicInputs) -> Result<Value> {
    let title = d.inputs.string(1).trim().to_string();
    let state = Arc::new(Mutex::new(new_window_state(title, None)));
    Ok(Value::Class(build_window_class(state, None)))
}

/// 构造窗口对象（或布局句柄）的方法表。
pub(crate) fn build_window_class(state: Arc<Mutex<HtmlState>>, node: Option<usize>) -> Arc<DicClass> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();
    meta::register(&mut m, &state, node);
    content::register(&mut m, &state, node);
    form::register(&mut m, &state, node);
    view::register(&mut m, &state, node);
    relative::register(&mut m, &state, node);

    let inst = Arc::new(DicClass {
        local_value: Val::arc(),
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(m),
    });
    // 布局句柄支持 `a.id:#名称` / `a.class:类名` 直接写节点属性。
    if node.is_some() {
        let mut props = HashMap::new();
        for name in ["id", "class"] {
            props.insert(
                name.to_string(),
                PropAccessor {
                    read: None,
                    write: Some(vec![format!(
                        "${}.{name} %值%$",
                        crate::runtime::core::model::SELF
                    )]),
                    write_lines: vec![0],
                },
            );
        }
        inst.local_value.set_props(Arc::new(props));
    }
    inst
}

/// 把依赖构建器的自由函数包装为对象方法：先把插入位置切回该布局分支（若有），再执行。
pub(crate) fn html_method(
    state: Arc<Mutex<HtmlState>>,
    node: Option<usize>,
    f: impl Fn(&mut HtmlState, &mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        let mut g = state.lock().unwrap();
        if let Some(n) = node {
            let ns = chain(&g, n);
            g.stack = ns;
        }
        f(&mut g, d)
    })
}

pub(crate) fn chain(st: &HtmlState, node: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut cur = Some(node);
    while let Some(n) = cur {
        out.push(n);
        cur = st.nodes[n].parent;
    }
    out.reverse();
    out
}

pub(crate) fn push_node(st: &mut HtmlState, node: HtmlNode) -> usize {
    st.nodes.push(node);
    st.nodes.len() - 1
}

/// 推送一个子节点并挂到 `parent` 下。
pub(crate) fn push_child(st: &mut HtmlState, parent: usize, mut node: HtmlNode) -> usize {
    node.parent = Some(parent);
    let id = push_node(st, node);
    st.nodes[parent].children.push(id);
    id
}

/// 把节点挂到当前栈顶（句柄分支或 body）。
pub(crate) fn append_node(st: &mut HtmlState, id: usize) {
    match st.stack.last().copied() {
        Some(parent) => {
            st.nodes[id].parent = Some(parent);
            st.nodes[parent].children.push(id);
        }
        None => {
            st.nodes[id].parent = None;
            st.body.push(id);
        }
    }
}

/// 给当前布局节点追加属性：class 合并去重、style 以分号拼接，其它同名覆盖。
pub(crate) fn add_node_attr(st: &mut HtmlState, key: &str, val: &str) {
    let Some(top) = st.stack.last().copied() else {
        add_body_attr(st, key, val);
        return;
    };
    add_node_attr_at(st, top, key, val);
}

/// 给指定节点追加属性：class 合并去重、style 以分号拼接，其它同名覆盖。
fn add_node_attr_at(st: &mut HtmlState, node: usize, key: &str, val: &str) {
    let attrs = &mut st.nodes[node].attrs;
    if let Some(entry) = attrs.iter_mut().find(|(k, _)| k == key) {
        let old = entry.1.trim().to_string();
        if old.is_empty() {
            entry.1 = val.to_string();
        } else if key == "class" {
            if !format!(" {} ", old).contains(&format!(" {} ", val)) {
                entry.1 = format!("{} {}", old, val);
            }
        } else if key == "style" {
            entry.1 = format!("{};{}", old.trim_end_matches(';'), val);
        } else {
            entry.1 = val.to_string();
        }
        return;
    }
    attrs.push((key.to_string(), val.to_string()));
}

/// 动画名解析：返回动画类型与 CSS 类名后缀，未识别的按上浮处理。
pub(super) fn animation_kind(name: &str) -> (AnimationKind, &'static str) {
    match name.trim() {
        "淡入" | "fade" => (AnimationKind::Fade, "fade"),
        "缩放" | "zoom" => (AnimationKind::Zoom, "zoom"),
        "逐字" | "打字" | "type" | "typewriter" => (AnimationKind::Typewriter, "type"),
        "渐变" | "流光" | "gradient" => (AnimationKind::Gradient, "gradient"),
        _ => (AnimationKind::Up, "up"),
    }
}

/// 统计节点子树的文本字符数（逐字动画按字符数决定时长）。
fn node_char_len(st: &HtmlState, id: usize) -> usize {
    let n = &st.nodes[id];
    let mut total = n.text.chars().count();
    for &c in &n.children {
        total += node_char_len(st, c);
    }
    total
}

/// 逐字动画时长：至少 650ms，按每字 24ms 估算。
fn typewriter_duration_ms(chars: usize) -> u32 {
    (chars as u32).saturating_mul(24).max(650)
}

/// 给指定节点应用动画：写入 CSS 类 / 延迟并记录原生动画配置。
pub(super) fn apply_node_animation(
    st: &mut HtmlState,
    id: usize,
    kind: AnimationKind,
    class: &str,
    delay: f64,
) {
    let delay = delay.max(0.0);
    add_node_attr_at(st, id, "class", "nebula-animate");
    add_node_attr_at(st, id, "class", &format!("nebula-animate-{}", class));
    if delay > 0.0 {
        add_node_attr_at(st, id, "style", &format!("animation-delay:{}s", delay));
    }
    let duration_ms = match kind {
        AnimationKind::Typewriter => typewriter_duration_ms(node_char_len(st, id)),
        AnimationKind::Gradient => 1200,
        _ => 650,
    };
    st.nodes[id].animation = Some(UiAnimation {
        kind,
        delay_ms: (delay * 1000.0).round() as u32,
        duration_ms,
    });
}

/// 给整个窗口 / body 应用动画（未选中布局句柄时）。
pub(super) fn apply_body_animation(
    st: &mut HtmlState,
    kind: AnimationKind,
    class: &str,
    delay: f64,
) {
    let delay = delay.max(0.0);
    add_body_attr(st, "class", "nebula-animate");
    add_body_attr(st, "class", &format!("nebula-animate-{}", class));
    if delay > 0.0 {
        add_body_attr(st, "style", &format!("animation-delay:{}s", delay));
    }
    let duration_ms = match kind {
        AnimationKind::Typewriter => {
            let chars: usize = st.body.iter().map(|&id| node_char_len(st, id)).sum();
            typewriter_duration_ms(chars)
        }
        AnimationKind::Gradient => 1200,
        _ => 650,
    };
    st.body_animation = Some(UiAnimation {
        kind,
        delay_ms: (delay * 1000.0).round() as u32,
        duration_ms,
    });
}

pub(crate) fn add_body_attr(st: &mut HtmlState, key: &str, val: &str) {
    if let Some(entry) = st.body_attrs.iter_mut().find(|(k, _)| k == key) {
        let old = entry.1.trim().to_string();
        if old.is_empty() {
            entry.1 = val.to_string();
        } else if key == "class" {
            if !format!(" {} ", old).contains(&format!(" {} ", val)) {
                entry.1 = format!("{} {}", old, val);
            }
        } else if key == "style" {
            entry.1 = format!("{};{}", old.trim_end_matches(';'), val);
        } else {
            entry.1 = val.to_string();
        }
        return;
    }
    st.body_attrs.push((key.to_string(), val.to_string()));
}

pub(crate) fn node_attr<'a>(node: &'a HtmlNode, key: &str) -> Option<&'a str> {
    node.attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn node_classes(node: &HtmlNode) -> Vec<&str> {
    node_attr(node, "class")
        .map(|s| s.split_whitespace().collect())
        .unwrap_or_default()
}

pub(crate) fn value_to_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(_) => crate::runtime::core::value::number::to_i64_checked(
            v,
            i64::MIN,
            i64::MAX,
        )
        .ok(),
        Value::Str(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(crate) fn parse_number(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => Some(crate::runtime::core::value::number::to_f64(n)),
        Some(Value::Str(s)) => crate::runtime::core::value::number::parse(s)
            .map(|n| crate::runtime::core::value::number::to_f64(&n)),
        _ => None,
    }
}

pub(crate) fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" | "是" | "选中" | "checked" => Some(true),
        "false" | "0" | "no" | "off" | "否" | "未选中" | "" => Some(false),
        _ => None,
    }
}

/// 读取第 i 个参数作为绑定函数值；空或 `-` 表示不绑定。
pub(crate) fn bind_action(d: &DicInputs, i: usize) -> Result<Option<Arc<FuncBox>>> {
    match d.inputs.get_cloned(i) {
        Value::Null => Ok(None),
        Value::Func(func) => Ok(Some(func)),
        Value::Str(s) if s.trim().is_empty() || s.trim() == "-" => Ok(None),
        other => Err(err(format!(
            "绑定函数需要函数值：请写 %函数@函数名%，实际为 {}",
            crate::runtime::core::value::convert::any_to_string(&other)
        ))),
    }
}

/// 解析节点样式类文本：返回类名列表与 id（`#name`）。
pub(crate) fn parse_layout_classes(raw: &str) -> (Vec<String>, String) {
    let mut classes = Vec::new();
    let mut id = String::new();
    for tok in raw.split_whitespace() {
        if let Some(v) = tok.strip_prefix('#') {
            if id.is_empty() {
                id = v.to_string();
            }
        } else {
            let cls = crate::builtins::ui::style::html_style_class(tok);
            if !cls.is_empty() {
                classes.push(cls);
            }
        }
    }
    (classes, id)
}
