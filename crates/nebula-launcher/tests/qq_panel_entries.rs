//! QQ 官方机器人面板入口：`$执行词库函数` 直调库内函数时必须拿到 JSON，不能是报错文本。
//!
//! 面板按 `$执行词库函数 <库内文件> <函数>$` 调用库代码，而被调文件的库头不会执行，
//! 顶层的 `@类型{}` 声明因此不生效。`状态` / `函数列表` 两个入口把结果拼成 JSON 返回，
//! 前端直接解析——这里断言输出仍是合法 JSON，且结构没变（空配置下 instances 为空数组）。
//!
//! 云库已拆分到各自独立仓库（`NEBULA_CLOUD_LIBS_DIR` 可指向本地检出目录）：没检出就跳过，
//! 不让裁剪过的源码树误报失败。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// 被验证的云端库目录名（位于独立仓库 / `NEBULA_CLOUD_LIBS_DIR` 指定的检出目录）。
const LIB: &str = "QQ官方机器人";

/// 递归复制目录：把云库按「已安装到 pkg/」的布局铺进临时程序目录。
///
/// 用 `file_type()` 判断类型（不跟随符号链接），链接成环时不会无限递归；
/// 任何一步失败都往上抛，由调用方决定是跳过还是失败，而不是直接 panic。
fn copy_dir(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 按「已装到 pkg/」的布局铺库。`io::Error` 只有系统错误串，补上源/目标路径才知道是哪一步炸的。
fn install_lib(src: &Path, pkg: &Path) -> io::Result<()> {
    let dst = pkg.join(LIB);
    copy_dir(src, &dst).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("复制 {} → {} 失败：{e}", src.display(), dst.display()),
        )
    })
}

/// 用一次性词库调库内函数，取回 `$执行词库函数$` 的返回值。
fn call_entry(panel: &Path, func: &str) -> String {
    let src = format!(
        "[函数]试\nr:$执行词库函数 {} {func}$\n%r%\n",
        panel.to_string_lossy()
    );
    let dic = nebula::NebulaDic::from_text("probe.n", &src);
    nebula::runner::dic_run(&dic, "试")
}

/// 解析入口返回值：不是 JSON 就说明库函数报错，或退化成了字面文本。
fn parse(func: &str, raw: &str) -> Value {
    serde_json::from_str(raw.trim()).unwrap_or_else(|e| panic!("{func} 应返回 JSON（{e}）：{raw}"))
}

#[test]
fn qq_panel_entries_return_json() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let src = cloud_dir.join(LIB);
    if !src.is_dir() {
        eprintln!(
            "跳过：未找到 {}（设置 NEBULA_CLOUD_LIBS_DIR 指向云库检出目录后可运行）",
            src.display()
        );
        return;
    }

    nebula::init();
    let base = std::env::temp_dir().join(format!("nebula-qq-panel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let pkg = base.join("pkg");
    let app = base.join("data");
    fs::create_dir_all(app.join("private")).unwrap();
    install_lib(&src, &pkg).expect("铺设 QQ官方机器人 到临时 pkg 失败");

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();

    let panel = pkg.join(LIB).join("注册管理面板.n");

    // 状态：没有 QQ 配置节时也必须回 `{"instances":[]}`，而不是空串 / 错误文本。
    let status = call_entry(&panel, "状态");
    let v = parse("状态", &status);
    let instances = v
        .get("instances")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("状态 缺 instances 数组：{status}"));
    assert!(
        instances.is_empty(),
        "临时程序目录没有 QQ 配置，instances 应为空：{status}"
    );

    // 函数列表：未配词库时回空数组，前端按数组遍历不报错。
    let list = call_entry(&panel, "函数列表");
    let v = parse("函数列表", &list);
    assert!(
        v.as_array().map(|a| a.is_empty()).unwrap_or(false),
        "未配 QQ.词库 时函数列表应为空数组：{list}"
    );

    // 沙箱：合成消息执行默认词库，发送内容必须被拦截并回传，而不是真的发出去。
    // 面板构造 QQ协议 时必须传入真实节名，否则沙箱状态写到字面量键上，
    // records 永远为空（前端表现为测试消息没有回复）。
    let dict_dir = app.join("private/bot/qq/dic");
    fs::create_dir_all(&dict_dir).unwrap();
    fs::write(
        dict_dir.join("dic.n"),
        fs::read_to_string(pkg.join(LIB).join("资源/QQ默认词库.n")).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(app.join("private/system/config")).unwrap();
    fs::write(
        app.join("private/system/config/QQ.yaml"),
        "QQ:\n  APPID: testapp\n  Robot: testrobot\n  词库: private/bot/qq\n",
    )
    .unwrap();

    // 沙箱依赖库模块状态（状态表 / qq当前节），按真实启动流程先跑一遍库入口初始化。
    let main = pkg.join(LIB).join("main.n");
    let main_dic =
        nebula::NebulaDic::from_file(&main.to_string_lossy()).expect("加载库入口失败");
    let _ = nebula::runner::dic_run(&main_dic, "无此触发");

    let sandbox_dic =
        nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载面板词库失败");
    let payload = r#"{"dic":"private/bot/qq","dic_file":"private/bot/qq/dic/dic.n","msg":"菜单","private":false,"group_id":"123","user_id":"456","images":[],"user":{"id":"456","name":"测试"}}"#;
    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(payload.to_string()));
    let sandbox = nebula::runner::call_func(&sandbox_dic, "沙箱", &[]);
    let v = parse("沙箱", &sandbox);
    let messages = v
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("沙箱缺 messages 数组：{sandbox}"));
    assert!(
        !messages.is_empty(),
        "沙箱没有拦截到发送内容（测试消息会真的发出去）：{sandbox}"
    );
    let content = messages[0]
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(
        content.contains("功能菜单"),
        "沙箱记录内容不对：{sandbox}"
    );

    // 词库列表：账号词库目录与 dic 下的 .n 文件，默认全部启用。
    let list = call_entry(&panel, "词库列表");
    let v = parse("词库列表", &list);
    let groups = v
        .get("groups")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("词库列表缺 groups 数组：{list}"));
    assert_eq!(groups[0].get("section").and_then(Value::as_str), Some("QQ"));
    assert_eq!(
        groups[0].get("dic").and_then(Value::as_str),
        Some("private/bot/qq")
    );
    let files = groups[0]
        .get("files")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("词库列表缺 files 数组：{list}"));
    assert!(
        files.iter().any(|f| f["name"] == "dic.n" && f["enabled"] == true),
        "词库列表应包含启用的 dic.n：{list}"
    );

    // 关闭词库文件：落盘词库开关.json，列表变为关闭，沙箱遍历默认词库时跳过该文件。
    let panel_dic =
        nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载面板词库失败");
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","file":"dic.n","enabled":false}"#.into()),
    );
    let off = nebula::runner::call_func(&panel_dic, "词库开关", &[]);
    let v = parse("词库开关", &off);
    assert_eq!(v["status"], "ok", "关闭词库失败：{off}");
    assert!(
        app.join("private/bot/qq/词库开关.json").is_file(),
        "词库开关应落盘到词库目录"
    );

    let list = call_entry(&panel, "词库列表");
    let v = parse("词库列表", &list);
    let files = v["groups"][0]["files"].as_array().unwrap();
    assert!(
        files.iter().any(|f| f["name"] == "dic.n" && f["enabled"] == false),
        "关闭后词库列表应显示未启用：{list}"
    );

    let payload = r#"{"dic":"private/bot/qq","msg":"菜单","private":false,"group_id":"123","user_id":"456","images":[],"user":{"id":"456","name":"测试"}}"#;
    let sandbox_dic =
        nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载面板词库失败");
    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(payload.to_string()));
    let sandbox = nebula::runner::call_func(&sandbox_dic, "沙箱", &[]);
    let v = parse("沙箱", &sandbox);
    let messages = v
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("沙箱缺 messages 数组：{sandbox}"));
    assert!(
        messages.is_empty(),
        "关闭词库后沙箱不应再执行 dic.n：{sandbox}"
    );

    // 重新启用：沙箱恢复执行默认词库。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","file":"dic.n","enabled":true}"#.into()),
    );
    let on = nebula::runner::call_func(&panel_dic, "词库开关", &[]);
    let v = parse("词库开关", &on);
    assert_eq!(v["status"], "ok", "启用词库失败：{on}");
    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(payload.to_string()));
    let sandbox = nebula::runner::call_func(&sandbox_dic, "沙箱", &[]);
    let v = parse("沙箱", &sandbox);
    let messages = v["messages"].as_array().unwrap();
    assert!(
        !messages.is_empty(),
        "重新启用词库后沙箱应恢复执行：{sandbox}"
    );

    // 群列表：记录到的群聊及启用状态，支持单个切换与一键启用 / 一键关闭。
    fs::write(
        app.join("private/bot/qq/群开关.json"),
        r#"{"group_a":true,"group_b":true}"#,
    )
    .unwrap();
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let sections = v
        .get("sections")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("群列表缺 sections 数组：{list}"));
    assert_eq!(sections[0]["section"], "QQ");
    let groups = sections[0]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "群列表应包含两个群：{list}");
    assert!(groups.iter().all(|g| g["enabled"] == true));

    // 关闭单个群：只影响该群，其余群保持启用。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","group":"group_a","enabled":false}"#.into()),
    );
    let off = nebula::runner::call_func(&panel_dic, "群开关", &[]);
    let v = parse("群开关", &off);
    assert_eq!(v["status"], "ok", "关闭群失败：{off}");
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert!(
        groups.iter().any(|g| g["id"] == "group_a" && g["enabled"] == false)
            && groups.iter().any(|g| g["id"] == "group_b" && g["enabled"] == true),
        "单个群开关状态不对：{list}"
    );

    // 一键关闭全部群。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","enabled":false}"#.into()),
    );
    let off_all = nebula::runner::call_func(&panel_dic, "群开关全部", &[]);
    let v = parse("群开关全部", &off_all);
    assert_eq!(v["status"], "ok", "一键关闭全部群失败：{off_all}");
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert!(groups.iter().all(|g| g["enabled"] == false), "一键关闭后仍有群启用：{list}");

    // 一键启用全部群。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","enabled":true}"#.into()),
    );
    let on_all = nebula::runner::call_func(&panel_dic, "群开关全部", &[]);
    let v = parse("群开关全部", &on_all);
    assert_eq!(v["status"], "ok", "一键启用全部群失败：{on_all}");
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert!(groups.iter().all(|g| g["enabled"] == true), "一键启用后仍有群关闭：{list}");

    // 手动添加群：新增群默认启用，重复添加报错。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","group":"group_c"}"#.into()),
    );
    let added = nebula::runner::call_func(&panel_dic, "群添加", &[]);
    let v = parse("群添加", &added);
    assert_eq!(v["status"], "ok", "添加群失败：{added}");
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert!(
        groups.iter().any(|g| g["id"] == "group_c" && g["enabled"] == true),
        "手动添加的群应出现在列表中：{list}"
    );
    let dup = nebula::runner::call_func(&panel_dic, "群添加", &[]);
    let v = parse("群添加", &dup);
    assert_eq!(v["status"], "error", "重复添加群应报错：{dup}");

    // 删除群：从列表和群开关表中移除。
    panel_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"QQ","group":"group_a"}"#.into()),
    );
    let deleted = nebula::runner::call_func(&panel_dic, "群删除", &[]);
    let v = parse("群删除", &deleted);
    assert_eq!(v["status"], "ok", "删除群失败：{deleted}");
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert!(
        groups.iter().all(|g| g["id"] != "group_a") && groups.len() == 2,
        "删除后群列表不对：{list}"
    );

    // 面板事件总线：库初始化后 qq_group_list 必须有监听者并返回群列表（不能落到「未知的接口类型」）。
    let outs = nebula::runtime_bus::emit("qq_group_list", &serde_json::json!({}));
    assert_eq!(outs.len(), 1, "qq_group_list 应已注册面板事件：{outs:?}");
    let groups = outs[0]["sections"][0]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "事件总线返回的群列表不对：{}", outs[0]);

    let _ = fs::remove_dir_all(&base);
}
