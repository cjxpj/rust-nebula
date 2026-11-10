//! 面板「设置」分组的菜单登记回归。
//!
//! 管理面板自己的头部 `$引入` 一旦被空行截断（删库时很容易手滑留一行空行），
//! 导航 / WS / 四个机器人库都不会加载：面板 WS 挂不上，机器人的菜单项也不会登记。
//! 这里直接从 `管理面板/main.n` 起，跑完头部与各库初始化后取菜单，钉住 9 项。

use std::path::PathBuf;

fn field(v: &serde_json::Value, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    collect(v, key, &mut out);
    out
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

#[test]
fn panel_settings_menu_registers_all_items() {
    nebula::init();

    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    let app = std::env::temp_dir().join(format!("nebula-panel-menu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();

    nebula::layout::set_program_dir(&assets.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());

    let entry = assets.join("pkg").join("管理面板").join("main.n");
    let d = nebula::NebulaDic::from_file(&entry.to_string_lossy()).expect("加载 管理面板/main.n 失败");
    // 头部 + 各库 [f]初始化：机器人库在这里往 `系统变量 面板菜单项` 追加自己的条目。
    nebula::runner::dic_run(&d, "main");

    let out = nebula::runner::call_func(&d, "导航菜单", &[]);
    eprintln!("MENU={out}");
    let v: serde_json::Value = serde_json::from_str(&out)
        .unwrap_or_else(|e| panic!("导航菜单 返回的不是合法 JSON（{e}）：{out}"));

    let ids = field(&v, "id");
    eprintln!("IDS={ids:?}");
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
    ] {
        assert!(
            ids.iter().any(|id| id == want),
            "「设置」分组缺少 {want}（管理面板头部被空行截断时会出现这种掉项）：{out}"
        );
    }

    let _ = std::fs::remove_dir_all(&app);
}
