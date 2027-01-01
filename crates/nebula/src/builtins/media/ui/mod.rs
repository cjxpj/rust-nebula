//! 统一 UI 子系统门面。
//!
//! 模块职责：
//! - [`model`]：与平台无关的组件树与样式模型；
//! - [`style`]：主题、颜色解析与原生可用的 CSS 子集；
//! - [`image`]：图片解码与远程图片异步缓存；
//! - [`builder`]：`$创建窗口$` 组件树构建器与全部词库方法；
//! - [`html`]：网页 HTML / 默认样式渲染；
//! - [`action`]：网页动作桥接与原生窗口动作派发；
//! - [`convert`]：构建器 DOM → 原生组件树（含 `设置原始` 片段解析）。

pub(crate) mod action;
pub(crate) mod builder;
pub(crate) mod convert;
pub(crate) mod html;
// 无原生窗口的平台上网页渲染只读取组件树的一部分，窗口侧字段与接口允许未使用。
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
pub(crate) mod image;
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
pub(crate) mod model;
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
pub(crate) mod style;

/// 内置函数「等待垂直同步」实现。
pub(crate) fn wait_vsync(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    super::ui_native::wait_vsync();
    Ok(crate::runtime::core::value::Value::Str(String::new()))
}

/// 内置函数「屏幕尺寸」实现。
pub(crate) fn screen_size(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let (w, h) = super::ui_native::screen_size().unwrap_or((1920, 1080));
    Ok(crate::runtime::core::value::Value::Str(format!(
        "{w},{h}"
    )))
}

/// 内置函数「屏幕列表」实现。
pub(crate) fn screen_list(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let list = super::ui_native::screens();
    let arr: Vec<serde_json::Value> = list
        .iter()
        .map(|s| {
            serde_json::json!({
                "x": s.x,
                "y": s.y,
                "w": s.w,
                "h": s.h,
                "primary": s.primary,
            })
        })
        .collect();
    Ok(crate::runtime::core::value::Value::Str(
        serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string()),
    ))
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[test]
    fn screen_list_is_json_array() {
        let out = run("\n[f]main\n$屏幕列表$\n");
        let v: serde_json::Value =
            serde_json::from_str(out.trim()).expect("屏幕列表应返回合法 JSON");
        let arr = v.as_array().expect("屏幕列表应为 JSON 数组");
        for item in arr {
            assert!(item.get("x").is_some());
            assert!(item.get("y").is_some());
            assert!(item.get("w").is_some());
            assert!(item.get("h").is_some());
            assert!(item.get("primary").is_some());
        }
    }

    #[test]
    fn layout_takes_exactly_one_arg() {
        let out = run("\n[f]main\nH:$创建窗口$\n$H.创建布局 a b$\n$H.获取 片段$\n");
        assert!(out.contains("只接受一个参数"), "got {:?}", out);

        let out =
            run("\n[f]main\nH:$创建窗口$\n$H.创建布局 \"nebula-card 主视觉\"$\n$H.获取 片段$\n");
        assert!(
            out.contains("class=\"nebula-card nebula-hero\""),
            "got {:?}",
            out
        );
    }

    #[test]
    fn window_button_binding_injects_bridge() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 %函数@登录%$\n$H.获取 片段$\n\n[函数]登录\nok\n",
        );
        assert!(out.contains("<button"), "{out}");
        assert!(out.contains("data-nb-window=\""), "{out}");
        assert!(out.contains("data-nb-action=\""), "{out}");
        assert!(out.contains("/__nebula_ui"), "{out}");
        assert!(!out.contains("onclick="), "{out}");
    }

    #[test]
    fn window_link_binding_injects_bridge() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置链接 文档 /docs 外部 %函数@打开文档%$\n$H.获取 片段$\n\n[函数]打开文档\nok\n",
        );
        assert!(out.contains("href=\"/docs\""), "{out}");
        assert!(out.contains("data-nb-action=\""), "{out}");
    }

    #[test]
    fn window_bridge_executes_bound_function() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 %函数@登录%$\n$H.获取 片段$\n\n[函数]登录\n你好 %值%\n",
        );
        let pick = |name: &str| -> String {
            let marker = format!("{name}=\"");
            let start = out
                .find(&marker)
                .unwrap_or_else(|| panic!("缺少 {name}：{out}"))
                + marker.len();
            let end = out[start..].find('"').unwrap();
            out[start..start + end].to_string()
        };
        let window = pick("data-nb-window");
        let action = pick("data-nb-action");
        let reply = super::action::ui_action_dispatch(&format!(
            r#"{{"w":"{window}","a":{action},"c":"登录","v":{{"用户名":"张三"}}}}"#
        ));
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(
            reply["output"].as_str().unwrap_or("").contains("张三"),
            "{reply}"
        );
    }

    #[test]
    fn window_binding_rejects_plain_name() {
        let out =
            run("\n[f]main\nH:$创建窗口$\n$H.设置按钮 登录 - 主要 靠右 登录$\n$H.获取 片段$\n");
        assert!(out.contains("绑定函数需要函数值"), "{out}");
    }

    #[test]
    fn window_layout_sizing_styles() {
        let out = run(
            "\n[f]main\nH:$创建窗口 测试$\n根:$H.创建布局 nebula-row$\n$根.设置伸展 1$\n侧:$根.创建布局 nebula-col$\n$侧.设置宽度 152$\n$侧.设置高度 300$\n$H.获取 片段$\n",
        );
        assert!(out.contains("flex:1 1 0"), "{out}");
        assert!(out.contains("width:152px"), "{out}");
        assert!(out.contains("height:300px"), "{out}");
    }

    #[test]
    fn window_extended_widgets_html() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置多行输入框 查询 \"输入 SQL\" \"SELECT 1\" 编辑区 220$\n$H.设置表格 \"id|name\" \"1|Alice\" \"2|NULL\"$\n$H.设置标签页 \"查询 1\" - \"查询 1\" \"查询 2\"$\n$H.设置选项 MySQL - My MySQL$\n$H.设置输入框 用户名 请输入 text - 张三$\n$H.获取 片段$\n",
        );
        assert!(out.contains("<textarea"), "{out}");
        assert!(out.contains("name=\"查询\""), "{out}");
        assert!(out.contains("SELECT 1</textarea>"), "{out}");
        assert!(out.contains("height:220px"), "{out}");
        assert!(out.contains("class=\"nebula-table\""), "{out}");
        assert!(out.contains("class=\"nebula-null\""), "{out}");
        assert!(out.contains("nebula-tab nebula-tab-active"), "{out}");
        assert!(out.contains("nebula-option nebula-option-active"), "{out}");
        assert!(out.contains("value=\"张三\""), "{out}");
    }

    #[test]
    fn window_extended_widgets_bind_actions() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置标签页 \"查询 1\" %函数@切换标签% \"查询 1\" \"查询 2\"$\n$H.设置选项 MySQL %函数@选择分类% My MySQL$\n$H.获取 片段$\n\n[函数]切换标签\nok\n\n[函数]选择分类\nok\n",
        );
        assert_eq!(out.matches("data-nb-action=\"").count(), 4, "{out}");
        assert!(out.contains("/__nebula_ui"), "{out}");
    }

    #[test]
    fn window_clear_resets_tree() {
        let out = run(
            "\n[f]main\nH:$创建窗口 测试$\n$H.设置标题 旧标题$\n$H.清空$\n$H.设置文本 新内容$\n$H.获取 片段$\n",
        );
        assert!(!out.contains("旧标题"), "{out}");
        assert!(out.contains("新内容"), "{out}");
    }

    #[test]
    fn window_can_build_desktop_workspace_layout() {
        let out = run(
            "\n[f]main\nH:$创建窗口 \"Far Deck\"$\n$H.设置背景 深色$\n根:$H.创建布局 nebula-row$\n$根.设置伸展 1$\n分类:$根.创建布局 nebula-nav$\n$分类.设置宽度 152$\n$分类.设置文本 工具分类 弱化$\n$分类.设置选项 MySQL %函数@选择分类% My MySQL$\n主区:$根.创建布局 nebula-col$\n$主区.设置伸展 1$\n$主区.设置标签页 \"查询 1\" %函数@切换标签% \"查询 1\" \"查询 2\"$\n$主区.设置多行输入框 查询 \"输入 SQL\" \"SELECT id, name FROM demo\" 编辑区 220$\n$主区.设置表格 \"id|name\" \"1|Alice\" \"2|NULL\"$\n$主区.设置按钮 运行 - 主要 - %函数@运行查询%$\n$H.获取 片段$\n\n[函数]选择分类\nok\n\n[函数]切换标签\nok\n\n[函数]运行查询\nok\n",
        );
        assert!(out.contains("width:152px"), "{out}");
        assert!(out.contains("flex:1 1 0"), "{out}");
        assert!(out.contains("<textarea"), "{out}");
        assert!(out.contains("SELECT id, name FROM demo"), "{out}");
        assert!(out.contains("class=\"nebula-table\""), "{out}");
        assert!(out.contains("class=\"nebula-null\""), "{out}");
    }

    #[test]
    fn relative_window_methods_create_independent_windows() {
        let out = run(
            "\n[f]main\nH:$创建窗口 主窗口$\n$H.设置文本 主内容$\n上:$H.创建窗口上 上方窗口$\n$上.设置文本 上方内容$\n右:$H.创建窗口右$\n$右.设置文本 右侧内容$\n左:$H.创建窗口左$\n$左.设置文本 左侧内容$\n下:$H.创建窗口下$\n$下.设置文本 下方内容$\n$上.获取 片段$\n",
        );
        assert!(out.contains("上方内容"), "{out}");
        assert!(!out.contains("主内容"), "{out}");
        assert!(!out.contains("右侧内容"), "{out}");
    }

    #[test]
    fn window_position_and_move_validation() {
        let ok = run("\n[f]main\nH:$创建窗口$\n$H.设置位置 120 80$\nok\n");
        assert_eq!(ok.trim(), "ok", "{ok}");
        let moved = run("\n[f]main\nH:$创建窗口$\n$H.移动 10 20$\n");
        assert!(moved.contains("窗口未显示"), "{moved}");
        let partial = run("\n[f]main\nH:$创建窗口$\n$H.显示 400 300 100$\n");
        assert!(partial.contains("窗口坐标需要同时提供"), "{partial}");
    }

    #[test]
    fn window_polling_methods_default_on_unshown_window() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n开:$H.是否打开$\n左:$H.按键 左$\n位:$H.鼠标位置$\n按:$H.鼠标按下$\n%开%|%左%|%位%|%按%\n",
        );
        assert_eq!(out.trim(), "false|false|0,0|false");
    }

    #[test]
    fn window_accepts_canvas_frame() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\nc:$创建画布 4 4 #ff0000$\n_:$H.设置图像 %c%$\nok\n",
        );
        assert_eq!(out.trim(), "ok", "{out}");
    }

    #[test]
    fn window_html_mobile_adaptation() {
        let out = run("\n[f]main\nH:$创建窗口$\n$H.获取$\n");
        assert!(out.contains("viewport-fit=cover"), "{out}");
        assert!(out.contains("@media (max-width:768px)"), "{out}");
        assert!(out.contains("min-height:100dvh"), "{out}");
        assert!(out.contains("flex-direction:column"), "{out}");
        assert!(
            out.contains(".nebula-header .nebula-row,.nebula-row.nebula-space-between{flex-direction:row;align-items:center}"),
            "{out}"
        );
        assert!(out.contains("[style*=\"width:\"][style*=\"flex:0 0 auto\"]"), "{out}");
        assert!(out.contains("flex-basis:auto!important"), "{out}");
        assert!(out.contains("font-size:16px"), "{out}");
        assert!(out.contains("overflow-x:auto"), "{out}");
    }

    #[test]
    fn window_realtime_time_renders_live_node() {
        let attr = |tmpl: &str| super::html::html_escape(tmpl);
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置文本 \"Nebula v%版本% · \" 弱化$\n$H.设置实时时间 \"yyyy-MM\"$\n$H.获取 片段$\n",
        );
        assert!(
            out.contains(&format!(
                "<p class=\"nebula-muted\">Nebula v0.13.0 · <span data-nebula-time=\"{}\">",
                attr("[0,\"-\",2]")
            )),
            "{out}"
        );
        assert!(out.contains("setInterval(tick,1000)"), "{out}");
        let out = run("\n[f]main\nH:$创建窗口$\n$H.设置实时时间$\n$H.获取 片段$\n");
        assert!(
            out.contains(&format!(
                "<span data-nebula-time=\"{}\">",
                attr("[0,\"-\",2,\"-\",3,\" \",5,\":\",7,\":\",8]")
            )),
            "{out}"
        );
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置实时时间 \"yyyy-MM-dd Monday hh:mm\"$\n$H.获取 片段$\n",
        );
        assert!(
            out.contains(&format!(
                "data-nebula-time=\"{}\"",
                attr("[0,\"-\",2,\"-\",3,\" \",12,\" \",6,\":\",7]")
            )),
            "{out}"
        );
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置实时时间 \"%Y-%m-%d %H:%M:%S%.3f\"$\n$H.获取 片段$\n",
        );
        assert!(
            out.contains(&format!(
                "data-nebula-time=\"{}\"",
                attr("[0,\"-\",2,\"-\",3,\" \",5,\":\",7,\":\",8,\".\",17]")
            )),
            "{out}"
        );
        assert!(out.contains("requestAnimationFrame(loop)"), "{out}");
    }

    #[test]
    fn scripts_merged_into_single_block() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置脚本 \"window.__a=1\"$\n$H.设置动画 逐字$\n$H.设置实时时间$\n$H.获取$\n",
        );
        assert_eq!(out.matches("<script>").count(), 1, "{out}");
        assert!(out.contains("window.__a=1"), "{out}");
        assert!(out.contains("data-nebula-time"), "{out}");
        assert!(out.contains("nb-type-char"), "{out}");
    }

    #[test]
    fn window_typewriter_animation_renders_script() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n区域:$H.创建行布局$\n$区域.设置文本 \"逐字副标题\" 引导$\n$区域.设置动画 逐字 0.1$\n$H.获取$\n",
        );
        assert!(
            out.contains("class=\"nebula-animate nebula-animate-type\""),
            "{out}"
        );
        assert!(out.contains("<p class=\"nebula-lead\">逐字副标题</p>"), "{out}");
        assert!(out.contains("animation-delay:0.1s"), "{out}");
        assert!(out.contains("nb-type-char"), "{out}");
        assert!(out.contains("requestAnimationFrame"), "{out}");
        let out = run("\n[f]main\nH:$创建窗口$\n$H.设置动画 逐字 0.2$\n$H.获取$\n");
        assert!(
            out.contains("class=\"nebula-animate nebula-animate-type\""),
            "{out}"
        );
        assert!(out.contains("nb-type-char"), "{out}");
    }

    #[test]
    fn window_title_gradient_animation_renders() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n标题:$H.创建行布局$\n$标题.设置标题 标题 1$\n$标题.设置动画 渐变 0.1$\n$H.获取$\n",
        );
        assert!(
            out.contains("class=\"nebula-animate nebula-animate-gradient\""),
            "{out}"
        );
        assert!(out.contains("<h1>标题</h1>"), "{out}");
        assert!(out.contains("animation-delay:0.1s"), "{out}");
        assert!(out.contains("@keyframes nebula-gradient"), "{out}");
        let hero_rule = out
            .lines()
            .find(|l| l.starts_with(".nebula-hero .nebula-animate-gradient,"))
            .expect("hero gradient rule");
        assert!(hero_rule.contains("-webkit-background-clip:text"), "{hero_rule}");
        assert!(hero_rule.contains("background-clip:text"), "{hero_rule}");
    }

    #[test]
    fn new_controls_html() {
        let out = run(
            "\n[f]main\nH:$创建窗口$\n$H.设置复选框 \"自动更新\" 自动更新 true %函数@切换%$\n$H.设置下拉框 引擎 MySQL %函数@选库% MySQL PostgreSQL$\n$H.设置进度条 60 100$\n$H.获取 片段$\n\n[函数]切换\nok\n\n[函数]选库\nok\n",
        );
        assert!(out.contains("nebula-checkbox"), "{out}");
        assert!(out.contains("name=\"自动更新\""), "{out}");
        assert!(out.contains("checked=\"checked\""), "{out}");
        assert!(out.contains("nebula-select"), "{out}");
        assert!(out.contains("<option value=\"MySQL\" selected=\"selected\">MySQL</option>"), "{out}");
        assert!(out.contains("nebula-progress"), "{out}");
        assert!(out.contains("width:60%"), "{out}");
    }
}
