//! 插件注入的原生类 `面板`：词库侧管理控制面板左侧菜单 / 自定义页面。
//!
//! 由 opui 插件在 `init` 时经 [`nebula_engine::imports::register_injected_class`] 登记，
//! **任何词库无需 `$引入`** 即可：
//! ```text
//! P:$new 面板$
//! $P.添加菜单 {"id":"my-page","title":"我的页面","url":"https://example.com"}$
//! $P.删除菜单 my-page$
//! ```
//!
//! 动态菜单只在**当前进程**有效（重启后由库的 `[f]_初始化` 重新注册）；每次增删改都会
//! 向控制面板广播 `menu_update`，前端随即重新拉取 `list_plugins` 刷新左侧导航。
//!
//! 菜单项 JSON 字段：`id`（必填，页面标识）、`title`（必填）、`icon`、`group`（分组 id，
//! 空串为顶级）、`order`、`when`、`url`（自定义页面地址：设置后该菜单打开 iframe 页面）。
//! 分组 JSON 字段：`id`（必填）、`title`、`icon`、`order`。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{EngineError, PluginRegistry, Value};

#[derive(Clone, Default)]
struct Group {
    id: String,
    title: String,
    icon: String,
    order: i64,
}

#[derive(Clone, Default)]
struct Item {
    id: String,
    title: String,
    icon: String,
    group: String,
    order: i64,
    when: String,
    url: String,
}

static GROUPS: LazyLock<Mutex<Vec<Group>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static ITEMS: LazyLock<Mutex<Vec<Item>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static PLUGINS: LazyLock<Mutex<Option<Arc<PluginRegistry>>>> = LazyLock::new(|| Mutex::new(None));

fn text(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn order(v: &serde_json::Value, key: &str, def: i64) -> i64 {
    match v.get(key) {
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(def),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(def),
        _ => def,
    }
}

fn parse_object(raw: &str, what: &str) -> Result<serde_json::Value, EngineError> {
    let v: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| EngineError::new(format!("{}：JSON 解析失败：{}", what, e)))?;
    if !v.is_object() {
        return Err(EngineError::new(format!("{}：参数必须是 JSON 对象", what)));
    }
    Ok(v)
}

fn group_from(v: &serde_json::Value) -> Result<Group, EngineError> {
    let id = text(v, "id");
    if id.trim().is_empty() {
        return Err(EngineError::new("添加分组：缺少 id"));
    }
    Ok(Group {
        title: text(v, "title"),
        icon: text(v, "icon"),
        order: order(v, "order", 99),
        id,
    })
}

fn item_from(v: &serde_json::Value) -> Result<Item, EngineError> {
    let id = text(v, "id");
    if id.trim().is_empty() {
        return Err(EngineError::new("添加菜单：缺少 id"));
    }
    Ok(Item {
        title: text(v, "title"),
        icon: text(v, "icon"),
        group: text(v, "group"),
        order: order(v, "order", 99),
        when: text(v, "when"),
        url: text(v, "url"),
        id,
    })
}

/// 通知前端重新拉取菜单。
fn notify() {
    nebula_engine::runtime_bus::broadcast("menu_update", &serde_json::json!({}));
}

fn group_json(g: &Group) -> serde_json::Value {
    serde_json::json!({
        "id": g.id,
        "title": g.title,
        "icon": g.icon,
        "order": g.order,
    })
}

fn item_json(i: &Item) -> serde_json::Value {
    serde_json::json!({
        "id": i.id,
        "title": i.title,
        "icon": i.icon,
        "group": i.group,
        "order": i.order,
        "when": i.when,
        "url": i.url,
    })
}

/// 新增或覆盖一个菜单项（按 id）。
fn upsert_item(v: &serde_json::Value) -> Result<(), EngineError> {
    let item = item_from(v)?;
    let mut items = ITEMS.lock().unwrap();
    match items.iter_mut().find(|x| x.id == item.id) {
        Some(slot) => *slot = item,
        None => items.push(item),
    }
    Ok(())
}

/// 删除一个菜单项。
fn remove_item(id: &str) -> Result<(), EngineError> {
    if id.trim().is_empty() {
        return Err(EngineError::new("删除菜单：缺少 id"));
    }
    ITEMS.lock().unwrap().retain(|x| x.id != id);
    Ok(())
}

/// 新增或覆盖一个分组（按 id）。
fn upsert_group(v: &serde_json::Value) -> Result<(), EngineError> {
    let group = group_from(v)?;
    let mut groups = GROUPS.lock().unwrap();
    match groups.iter_mut().find(|x| x.id == group.id) {
        Some(slot) => *slot = group,
        None => groups.push(group),
    }
    Ok(())
}

/// 删除一个分组。
fn remove_group(id: &str) -> Result<(), EngineError> {
    if id.trim().is_empty() {
        return Err(EngineError::new("删除分组：缺少 id"));
    }
    GROUPS.lock().unwrap().retain(|x| x.id != id);
    Ok(())
}

/// 把动态菜单合并进 `list_plugins` 的响应体（同名 id 覆盖静态项）。
pub fn apply(body: &mut serde_json::Value) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    for key in ["groups", "items"] {
        if !obj.get(key).map(|v| v.is_array()).unwrap_or(false) {
            obj.insert(key.to_string(), serde_json::json!([]));
        }
    }
    let groups = GROUPS.lock().unwrap().clone();
    let items = ITEMS.lock().unwrap().clone();
    if let Some(arr) = obj.get_mut("groups").and_then(|v| v.as_array_mut()) {
        for g in &groups {
            let val = group_json(g);
            match arr
                .iter_mut()
                .find(|x| x.get("id").and_then(|i| i.as_str()) == Some(g.id.as_str()))
            {
                Some(slot) => *slot = val,
                None => arr.push(val),
            }
        }
    }
    if let Some(arr) = obj.get_mut("items").and_then(|v| v.as_array_mut()) {
        for i in &items {
            let val = item_json(i);
            match arr
                .iter_mut()
                .find(|x| x.get("id").and_then(|v| v.as_str()) == Some(i.id.as_str()))
            {
                Some(slot) => *slot = val,
                None => arr.push(val),
            }
        }
    }
}

/// 完整菜单（静态插件菜单 + 动态菜单），字段与 `list_plugins` 一致（不含 `plugins`）。
fn full_menu_json() -> serde_json::Value {
    let mut body = match PLUGINS.lock().unwrap().as_ref() {
        Some(p) => p.to_json(),
        None => serde_json::json!({ "groups": [], "items": [] }),
    };
    apply(&mut body);
    if let Some(obj) = body.as_object_mut() {
        obj.remove("plugins");
    }
    body
}

/// 注册注入类 `面板`（幂等：重复调用覆盖同名方法表）。
pub fn register(plugins: Arc<PluginRegistry>) {
    *PLUGINS.lock().unwrap() = Some(plugins);
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 添加菜单 <菜单JSON>：按 id 新增或覆盖。
    methods.insert(
        "添加菜单".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let v = parse_object(&d.inputs.string(1), "添加菜单")?;
            upsert_item(&v)?;
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 删除菜单 <id>
    methods.insert(
        "删除菜单".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            remove_item(&d.inputs.string(1))?;
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 清空菜单
    methods.insert(
        "清空菜单".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value, EngineError> {
            ITEMS.lock().unwrap().clear();
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 获取菜单：静态插件菜单 + 动态菜单（`{groups, items}` JSON）
    methods.insert(
        "获取菜单".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value, EngineError> {
            Ok(Value::Str(
                serde_json::to_string(&full_menu_json()).unwrap_or_else(|_| "{}".to_string()),
            ))
        }) as NasFunc,
    );

    // 添加分组 <分组JSON>：按 id 新增或覆盖。
    methods.insert(
        "添加分组".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            let v = parse_object(&d.inputs.string(1), "添加分组")?;
            upsert_group(&v)?;
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 删除分组 <id>
    methods.insert(
        "删除分组".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            remove_group(&d.inputs.string(1))?;
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 清空分组
    methods.insert(
        "清空分组".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value, EngineError> {
            GROUPS.lock().unwrap().clear();
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    // 刷新：广播 menu_update（动态菜单未变时也可强制前端重载）
    methods.insert(
        "刷新".to_string(),
        Arc::new(|_d: &mut DicInputs| -> Result<Value, EngineError> {
            notify();
            Ok(Value::Str(String::new()))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("面板", methods);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        ITEMS.lock().unwrap().clear();
        GROUPS.lock().unwrap().clear();
    }

    /// 动态菜单 / 分组并入 `list_plugins`：同名 id 覆盖静态项，删除后不再出现。
    #[test]
    fn dynamic_menu_merges_and_removes() {
        reset();

        // 同名 id 覆盖静态菜单项。
        upsert_item(&serde_json::json!({"id":"p1","title":"动态","order":5})).unwrap();
        let mut body = serde_json::json!({
            "groups": [],
            "items": [{"id":"p1","title":"静态","group":"","order":1}],
        });
        apply(&mut body);
        assert_eq!(body["items"][0]["title"], "动态");
        assert_eq!(body["items"][0]["order"], 5);

        // 新菜单项带自定义页面地址。
        upsert_item(&serde_json::json!({"id":"p2","title":"自定义","url":"https://example.com","group":"g1"}))
            .unwrap();
        apply(&mut body);
        let item = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == "p2")
            .expect("应并入新菜单项");
        assert_eq!(item["url"], "https://example.com");

        // 删除后不再并入。
        remove_item("p1").unwrap();
        let mut body2 = serde_json::json!({"groups": [], "items": []});
        apply(&mut body2);
        assert!(body2["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["id"] != "p1"));

        // 分组并入。
        upsert_group(&serde_json::json!({"id":"g","title":"我的分组","icon":"Box","order":9}))
            .unwrap();
        let mut body3 = serde_json::json!({"groups": [], "items": []});
        apply(&mut body3);
        assert_eq!(body3["groups"][0]["title"], "我的分组");
        remove_group("g").unwrap();

        reset();
    }
}
