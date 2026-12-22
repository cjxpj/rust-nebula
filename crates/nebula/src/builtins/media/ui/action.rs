//! 窗口动作：网页端 POST 桥接（`/__nebula_ui`）与原生窗口点击派发。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::builder::HtmlState;
use super::model::{UiActionEvent, UiActionHandler};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::model::{BuildValue, FuncBox};
use crate::runtime::core::value::{DicVal, Value};

/// 内置动作端点：页面里的按钮 / 链接 / 表单控件 POST JSON 到这里执行注入的函数值。
const UI_ACTION_PATH: &str = "/__nebula_ui";

#[derive(Clone)]
struct WebActionTarget {
    dic: Arc<BuildValue>,
    scope: DicVal,
    actions: HashMap<usize, Arc<FuncBox>>,
    last_used: Instant,
}

static WEB_ACTIONS: std::sync::LazyLock<Mutex<HashMap<String, WebActionTarget>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static UI_ROUTE_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// 网页端桥接脚本：按钮 / 链接点击、下拉框变更时 POST 窗口令牌、动作编号、控件文本与表单值。
const UI_BRIDGE_JS: &str = r#"
(function () {
  if (window.__nebulaUiBridge || !location.host) return;
  window.__nebulaUiBridge = true;
  function values() {
    var out = {}, list = document.querySelectorAll('input[name],textarea[name],select[name]');
    for (var i = 0; i < list.length; i++) {
      var el = list[i];
      if (el.type === 'checkbox') out[el.name] = el.checked ? 'true' : 'false';
      else out[el.name] = el.value;
    }
    return out;
  }
  function controlText(el) {
    var custom = el.getAttribute('data-nb-control');
    if (custom !== null) return custom;
    if (el.tagName === 'SELECT') {
      var opt = el.options[el.selectedIndex];
      return opt ? opt.text : '';
    }
    return (el.textContent || '').trim();
  }
  function invoke(el, name) {
    var body = JSON.stringify({
      w: el.getAttribute('data-nb-window'),
      a: Number(el.getAttribute('data-nb-action')),
      c: controlText(el),
      v: values(),
      e: name
    });
    fetch('/__nebula_ui', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: body
    }).then(function (r) { return r.json(); }).then(function (r) {
      if (r && r.ok === false) console.error('[Nebula]', r.error);
      else if (r && r.output) console.log('[Nebula]', r.output);
    }).catch(function (e) { console.error('[Nebula]', e); });
  }
  document.addEventListener('click', function (ev) {
    var el = ev.target && ev.target.closest ? ev.target.closest('[data-nb-action]') : null;
    if (!el) return;
    if (el.tagName === 'SELECT' || (el.tagName === 'INPUT' && el.type === 'range')) return;
    if (el.tagName !== 'INPUT') ev.preventDefault();
    invoke(el, el.tagName === 'INPUT' && el.type === 'checkbox' ? '改变' : '点击');
  });
  document.addEventListener('change', function (ev) {
    var el = ev.target;
    if (!el || !el.getAttribute('data-nb-action')) return;
    if (el.tagName !== 'SELECT' && !(el.tagName === 'INPUT' && el.type === 'range')) return;
    invoke(el, '改变');
  });
})();
"#;

/// 网页动作桥接脚本源码。
pub(crate) fn bridge_script() -> &'static str {
    UI_BRIDGE_JS
}

/// 登记内置动作 POST 端点（进程内只登记一次）。
fn ensure_ui_route() {
    UI_ROUTE_ONCE.get_or_init(|| {
        crate::net::http::routes().register("POST", UI_ACTION_PATH, Arc::new(ui_post_handler));
    });
}

/// 渲染网页时登记窗口动作；没有动作则移除旧登记。
pub(crate) fn register_web_actions(st: &HtmlState, d: &DicInputs) {
    if st.actions.is_empty() {
        remove_web_actions(&st.token);
        return;
    }
    ensure_ui_route();
    let now = Instant::now();
    let mut map = WEB_ACTIONS.lock().unwrap();
    map.retain(|_, target| now.duration_since(target.last_used) < Duration::from_secs(3600));
    map.insert(
        st.token.clone(),
        WebActionTarget {
            dic: d.dic.clone(),
            scope: d.v.clone(),
            actions: st.actions.clone(),
            last_used: now,
        },
    );
}

pub(crate) fn remove_web_actions(token: &str) {
    WEB_ACTIONS.lock().unwrap().remove(token);
}

/// POST 端点：解析请求体 JSON 并执行对应动作。
fn ui_post_handler(
    req: &crate::net::http::types::HttpRequest,
) -> crate::net::http::types::HttpResponse {
    let text = String::from_utf8_lossy(&req.body);
    crate::net::http::types::HttpResponse::json(ui_action_dispatch(&text))
}

/// 执行一条网页动作：
/// `{"w":窗口令牌,"a":动作编号,"c":控件文本,"v":{表单值},"e":事件名}`。
pub(crate) fn ui_action_dispatch(text: &str) -> serde_json::Value {
    fn fail(msg: &str) -> serde_json::Value {
        serde_json::json!({ "ok": false, "error": msg })
    }
    let Ok(msg) = serde_json::from_str::<serde_json::Value>(text) else {
        return fail("请求体不是合法 JSON");
    };
    let Some(window) = msg.get("w").and_then(serde_json::Value::as_str) else {
        return fail("缺少窗口令牌");
    };
    let Some(action) = msg.get("a").and_then(serde_json::Value::as_u64) else {
        return fail("缺少动作编号");
    };
    let control = msg
        .get("c")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let event = msg
        .get("e")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("点击")
        .to_string();
    let values = msg
        .get("v")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
        .to_string();
    let target = {
        let mut map = WEB_ACTIONS.lock().unwrap();
        let Some(target) = map.get_mut(window) else {
            return fail("窗口已失效，请刷新页面");
        };
        target.last_used = Instant::now();
        target.clone()
    };
    let Some(func) = target.actions.get(&(action as usize)).cloned() else {
        return fail("动作不存在，请刷新页面");
    };
    let frame = DicVal::new();
    for (k, v) in target.scope.scope.get_all_chain() {
        frame.scope.set_raw(&k, v);
    }
    frame.scope.set("事件", Value::Str(event));
    frame.scope.set("控件", Value::Str(control));
    frame.scope.set("值", Value::Str(values));
    frame.scope.set_parent(Some(target.scope.scope.clone()));
    let _depth = match crate::runtime::exec::interp::enter_call_depth() {
        Ok(guard) => guard,
        Err(_) => return fail("函数调用层级已达上限"),
    };
    match crate::runtime::exec::interp::call_func_value(&target.dic, &frame, &func, Vec::new()) {
        Ok(value) => serde_json::json!({
            "ok": true,
            "output": crate::runtime::core::value::convert::any_to_string(&value)
        }),
        Err(e) => fail(&e),
    }
}

/// 原生窗口动作处理器：点击 / 变更时直接调用绑定的函数值。
///
/// 窗口线程不能复用当前执行帧，所以每次动作新建一个以原作用域为父的帧，
/// 事件信息通过 `%事件%` / `%控件%` / `%值%` 注入。
pub(crate) fn window_action_handler(dic: Arc<BuildValue>, scope: DicVal) -> UiActionHandler {
    Arc::new(move |ev: UiActionEvent| {
        let dic = dic.clone();
        let scope = scope.clone();
        let _ = std::thread::Builder::new()
            .name("nebula-window-action".to_string())
            .spawn(move || {
                let frame = DicVal::new();
                for (k, v) in scope.scope.get_all_chain() {
                    frame.scope.set_raw(&k, v);
                }
                frame.scope.set("事件", Value::Str(ev.event));
                frame.scope.set("控件", Value::Str(ev.control));
                frame.scope.set("值", Value::Str(ev.values));
                frame
                    .scope
                    .set("横坐标", Value::number(ev.x as f64));
                frame
                    .scope
                    .set("纵坐标", Value::number(ev.y as f64));
                frame.scope.set_parent(Some(scope.scope.clone()));
                let _depth = match crate::runtime::exec::interp::enter_call_depth() {
                    Ok(guard) => guard,
                    Err(_) => {
                        eprintln!("窗口动作执行失败：函数调用层级已达上限");
                        return;
                    }
                };
                match crate::runtime::exec::interp::call_func_value(
                    &dic,
                    &frame,
                    &ev.function,
                    Vec::new(),
                ) {
                    Ok(value) => {
                        let text = crate::runtime::core::value::convert::any_to_string(&value);
                        if !text.is_empty() {
                            println!("{text}");
                        }
                    }
                    Err(e) => eprintln!("窗口动作执行失败：{e}"),
                }
            });
    })
}
