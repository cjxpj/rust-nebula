//! 面板「设置」分组的菜单登记回归。
//!
//! 管理面板自己的头部 `$引入` 一旦被空行截断（删库时很容易手滑留一行空行），
//! 导航 / WS / 四个机器人库都不会加载：面板 WS 挂不上，机器人的菜单项也不会登记。
//! 这里直接从 `管理面板/main.n` 起，跑完头部与各库初始化后取菜单，钉住 14 项。
//!
//! 其中 `file-manager` 是**故意不进菜单**的：资源管理器已经是它的入口，
//! 重复登记会让「设置」分组多出点不开对应页面的死项；它保留在 pageLoaders 里供移动端使用。
//! `dic-debug` 页面已彻底移除，菜单与前端都不再有这个入口。

use std::path::PathBuf;
use std::sync::Mutex;

/// 两个用例都会改写进程级布局与菜单系统变量，串行执行避免互相覆盖。
static SERIAL: Mutex<()> = Mutex::new(());

fn field(v: &serde_json::Value, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    collect(v, key, &mut out);
    out
}

/// 只取 items 数组里的 id（不含分组 id）。
fn item_ids(v: &serde_json::Value) -> Vec<String> {
    v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| i["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn collect(v: &serde_json::Value, key: &str, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Array(items) => {
            for it in items {
                collect(it, key, out);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, val) in map {
                if k == key {
                    if let Some(s) = val.as_str() {
                        out.push(s.to_string());
                    }
                }
                collect(val, key, out);
            }
        }
        _ => {}
    }
}

/// 准备临时数据目录与仓库资源目录，并清空进程级的菜单 / 初始化状态。
fn prepare(tag: &str) -> (PathBuf, PathBuf) {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = std::env::temp_dir().join(format!("nebula-panel-menu-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();

    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::value::system_var().set_raw("面板菜单项", nebula::Value::Str("[]".into()));
    nebula::runner::clear_lib_init_done();
    (assets, app)
}

fn dic_of(path: &std::path::Path) -> nebula::runner::NebulaDic {
    nebula::NebulaDic::from_file(&path.to_string_lossy())
        .unwrap_or_else(|e| panic!("加载 {} 失败：{e}", path.display()))
}

fn panel_dic(assets: &std::path::Path) -> nebula::runner::NebulaDic {
    dic_of(&assets.join("pkg").join("管理面板").join("main.n"))
}

/// 取 导航菜单 的 JSON（并校验数量，失败时把原始输出带进断言）。
fn nav(d: &nebula::runner::NebulaDic, want: usize) -> serde_json::Value {
    let out = nebula::runner::call_func(d, "导航菜单", &[]);
    let v: serde_json::Value = serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("导航菜单 返回的不是合法 JSON（{e}）：{out}"));
    assert_eq!(item_ids(&v).len(), want, "「设置」分组项数不对：{out}");
    v
}

#[test]
fn panel_settings_menu_registers_all_items() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("all");

    let d = panel_dic(&assets);
    // 头部 + 各库 [f]初始化：管理面板与机器人库在这里登记「设置」分组菜单。
    nebula::runner::dic_run(&d, "main");
    let v = nav(&d, 14);

    let ids = field(&v, "id");
    for want in [
        "basic-ai",
        "opui-panel",
        "package-manager",
        "adapter-qq",
        "adapter-yunhu",
        "adapter-feishu",
        "adapter-secluded",
        "sys-status",
        "doc-view",
        "rt-terminal",
        "ngrok-panel",
        "beerfrp-panel",
        "vscode-plugin",
        "rt-security",
    ] {
        assert!(
            ids.iter().any(|id| id == want),
            "「设置」分组缺少 {want}（管理面板头部被空行截断时会出现这种掉项）：{v}"
        );
    }
    // 定时任务 / WebSocket 两个入口没有后端接口，菜单与前端页面已一并删除。
    for unwanted in ["file-manager", "dic-debug", "rt-tasks", "rt-ws"] {
        assert!(
            !ids.iter().any(|id| id == unwanted),
            "「设置」分组多出了 {unwanted}：它的入口不在这里：{v}"
        );
    }

    // 四个 IM 适配器必须收进「对接机器人」折叠子分组，并且统一机器人图标。
    for want in ["adapter-qq", "adapter-yunhu", "adapter-feishu", "adapter-secluded"] {
        let it = v["items"]
            .as_array()
            .and_then(|a| a.iter().find(|i| i["id"].as_str() == Some(want)))
            .unwrap_or_else(|| panic!("「设置」分组缺少 {want}：{v}"));
        assert_eq!(
            it["parent"].as_str(),
            Some("对接机器人"),
            "{want} 没有挂进「对接机器人」子分组（前端会把它平铺回分组里）：{it}"
        );
        assert_eq!(
            it["icon"].as_str(),
            Some("Robot"),
            "{want} 的图标不是 Robot（前端 ICONS 里没有对应键就不显示图标）：{it}"
        );
    }

    let _ = std::fs::remove_dir_all(&app);
}

/// 面板会话词库与机器人重载会再次执行 `[f]初始化`：菜单不能跟着重复登记。
#[test]
fn panel_menu_registers_once_across_sessions_and_reloads() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("once");

    let d = panel_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    nav(&d, 14);

    // 面板 WS 会话词库：另一份 dic，会再次带入并初始化 导航 / 配置。
    let ws = assets.join("pkg").join("管理面板").join("WS").join("main.n");
    let d2 = dic_of(&ws);
    nebula::runner::dic_run(&d2, "main");

    // 机器人重载：宿主直接执行库入口 main.n，入口初始化不应再执行。
    let yunhu = assets.join("pkg").join("云湖机器人").join("main.n");
    let d3 = dic_of(&yunhu);
    nebula::runner::dic_run(&d3, "main");

    let v = nav(&d2, 14);
    let ids = item_ids(&v);
    let mut uniq = ids.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(ids.len(), uniq.len(), "面板菜单出现重复项：{v}");

    let _ = std::fs::remove_dir_all(&app);
}

/// 自定义 HTML 页面：`htmlFile` / `html` 必须原样穿过 `导航菜单` → `list_plugins` 到前端。
/// 字段被吞掉时前端 `findCustomPage` 判空，点菜单只会得到一个空标签页。
#[test]
fn panel_html_page_menu_keeps_content_fields() {
    let _guard = SERIAL.lock().unwrap();
    nebula::init();
    let (assets, app) = prepare("html");

    let d = panel_dic(&assets);
    nebula::runner::dic_run(&d, "main");
    nav(&d, 14);

    // 走 配置 库的公开函数登记，与各库在自己的 [f]初始化 里的用法一致
    let cfg = assets.join("pkg").join("管理面板").join("配置").join("main.n");
    let dc = dic_of(&cfg);
    let out = nebula::runner::call_func(
        &dc,
        "加分组HTML页面",
        &[
            "custom-html".to_string(),
            "自定义页面".to_string(),
            "pkg/演示/页面.html".to_string(),
            "80".to_string(),
            "Document".to_string(),
            "设置".to_string(),
        ],
    );
    assert!(out.is_empty(), "加分组HTML页面 不应有输出：{out}");

    let v = nav(&d, 15);
    let item = v["items"]
        .as_array()
        .and_then(|a| a.iter().find(|i| i["id"].as_str() == Some("custom-html")))
        .unwrap_or_else(|| panic!("菜单里没有 custom-html：{v}"));
    assert_eq!(
        item["htmlFile"].as_str(),
        Some("pkg/演示/页面.html"),
        "htmlFile 没有透传到菜单：{item}"
    );
    assert_eq!(item["group"].as_str(), Some("设置"), "分组字段丢了：{item}");
    assert_eq!(item["order"].as_u64(), Some(80), "排序应是数字：{item}");

    let _ = std::fs::remove_dir_all(&app);
}
