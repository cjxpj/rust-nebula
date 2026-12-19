//! 微信机器人面板入口：`$执行词库函数` 直调库内函数时必须拿到 JSON，不能是报错文本。
//!
//! 覆盖：无配置时列表为空、默认词库沙箱执行与发送捕获、词库开关落盘、联系人增删开关。
//! 云库未检出（`cloud-pkg/微信机器人` 不存在）时跳过。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

const LIB: &str = "微信机器人";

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

fn call_entry(panel: &Path, func: &str) -> String {
    let src = format!(
        "[函数]试\nr:$执行词库函数 {} {func}$\n%r%\n",
        panel.to_string_lossy()
    );
    let dic = nebula::NebulaDic::from_text("probe.n", &src);
    nebula::runner::dic_run(&dic, "试")
}

fn parse(func: &str, raw: &str) -> Value {
    serde_json::from_str(raw.trim()).unwrap_or_else(|e| panic!("{func} 应返回 JSON（{e}）：{raw}"))
}

#[test]
fn wechat_panel_entries_work() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let src = cloud_dir.join(LIB);
    if !src.is_dir() {
        eprintln!("跳过：未找到 {}", src.display());
        return;
    }

    nebula::init();
    let base = std::env::temp_dir().join(format!("nebula-wechat-panel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let pkg = base.join("pkg");
    let app = base.join("data");
    fs::create_dir_all(app.join("private")).unwrap();
    copy_dir(&src, &pkg.join(LIB)).expect("铺设 微信机器人 到临时 pkg 失败");

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();

    let panel = pkg.join(LIB).join("注册管理面板.n");

    // 没有配置节时也必须返回空实例数组。
    let list = call_entry(&panel, "列表");
    let v = parse("列表", &list);
    let instances = v
        .get("instances")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("列表缺 instances 数组：{list}"));
    assert!(instances.is_empty(), "临时目录没有配置，instances 应为空：{list}");

    // 配置一个禁用账号 + 默认词库，供沙箱与词库 / 联系人接口使用。
    let dic_dir = app.join("private/bot/wechat/dic");
    fs::create_dir_all(&dic_dir).unwrap();
    let default_dic = fs::read_to_string(pkg.join(LIB).join("资源/微信默认词库.n")).unwrap();
    fs::write(dic_dir.join("dic.n"), &default_dic).unwrap();
    fs::create_dir_all(app.join("private/system/config")).unwrap();
    fs::write(
        app.join("private/system/config/微信.yaml"),
        "微信:\n  启用: false\n  词库: private/bot/wechat\n  令牌: test-token\n  机器人ID: bot_test\n  接口地址: https://ilinkai.weixin.qq.com\n",
    )
    .unwrap();

    // 先跑一遍库入口初始化，建立模块状态。
    let main = pkg.join(LIB).join("main.n");
    let main_dic = nebula::NebulaDic::from_file(&main.to_string_lossy()).expect("加载库入口失败");
    let _ = nebula::runner::dic_run(&main_dic, "无此触发");

    // 广播服务器启动：注册面板事件并应用账号（禁用账号只登记、不发起网络请求）。
    let seed = nebula::value::Val::arc();
    let _ = nebula::runner::call_broadcast_func_value(
        &main_dic,
        "服务器启动",
        &nebula::Value::Null,
        seed,
    );
    let event_outs = nebula::runtime_bus::emit("wechat_contact_list", &serde_json::json!({}));
    assert_eq!(event_outs.len(), 1, "广播后应已监听 wechat_contact_list");
    assert!(
        event_outs[0]["sections"].is_array(),
        "事件总线返回的联系人列表不对：{}",
        event_outs[0]
    );

    // 沙箱：合成消息执行默认词库，输出必须被发送沙箱捕获。
    let sandbox_dic =
        nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载面板词库失败");
    let payload = r#"{"section":"微信","dic":"private/bot/wechat","dic_file":"","msg":"你好","private":true,"user_id":"wx_test","images":[],"user":{"id":"wx_test","name":"测试"}}"#;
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
    assert!(!messages.is_empty(), "沙箱没有捕获到回复：{sandbox}");
    let content = messages[0].get("content").and_then(Value::as_str).unwrap_or("");
    assert!(content.contains("微信机器人"), "沙箱回复内容不对：{sandbox}");
    assert!(content.contains("wx_test"), "执行器注入变量未生效：{sandbox}");

    // 词库调用注入的裸名发送函数（`$发送文件`）也应被沙箱拦截。
    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(
            r#"{"section":"微信","dic":"private/bot/wechat","dic_file":"","msg":"文件","private":true,"user_id":"wx_test","images":[],"user":{"id":"wx_test","name":"测试"}}"#.into(),
        ));
    let sandbox2 = nebula::runner::call_func(&sandbox_dic, "沙箱", &[]);
    let v = parse("沙箱", &sandbox2);
    let messages = v
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("沙箱缺 messages 数组：{sandbox2}"));
    assert!(!messages.is_empty(), "裸名发送函数未被沙箱拦截：{sandbox2}");

    // 词库列表与开关。
    let list = call_entry(&panel, "词库列表");
    let v = parse("词库列表", &list);
    let groups = v
        .get("groups")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("词库列表缺 groups：{list}"));
    assert_eq!(groups[0]["section"], "微信");
    let files = groups[0]["files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["name"] == "dic.n" && f["enabled"] == true));

    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(r#"{"section":"微信","file":"dic.n","enabled":false}"#.into()));
    let off = nebula::runner::call_func(&sandbox_dic, "词库开关", &[]);
    let v = parse("词库开关", &off);
    assert_eq!(v["status"], "ok", "关闭词库失败：{off}");

    // 联系人：手动添加后列表可见，支持开关与删除。
    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(r#"{"section":"微信","friend":"wx_user_1"}"#.into()));
    let added = nebula::runner::call_func(&sandbox_dic, "联系人添加", &[]);
    let v = parse("联系人添加", &added);
    assert_eq!(v["status"], "ok", "添加联系人失败：{added}");
    let list = call_entry(&panel, "联系人列表");
    let v = parse("联系人列表", &list);
    let contacts = v["sections"][0]["contacts"].as_array().unwrap();
    assert!(contacts.iter().any(|c| c["id"] == "wx_user_1" && c["enabled"] == true));

    sandbox_dic.val.root().set(
        "接口数据",
        nebula::Value::Str(r#"{"section":"微信","friend":"wx_user_1","enabled":false}"#.into()),
    );
    let off = nebula::runner::call_func(&sandbox_dic, "联系人开关", &[]);
    let v = parse("联系人开关", &off);
    assert_eq!(v["status"], "ok", "关闭联系人失败：{off}");
    let list = call_entry(&panel, "联系人列表");
    let v = parse("联系人列表", &list);
    let contacts = v["sections"][0]["contacts"].as_array().unwrap();
    assert!(contacts.iter().any(|c| c["id"] == "wx_user_1" && c["enabled"] == false));

    sandbox_dic
        .val
        .root()
        .set("接口数据", nebula::Value::Str(r#"{"section":"微信","friend":"wx_user_1"}"#.into()));
    let deleted = nebula::runner::call_func(&sandbox_dic, "联系人删除", &[]);
    let v = parse("联系人删除", &deleted);
    assert_eq!(v["status"], "ok", "删除联系人失败：{deleted}");

    let _ = fs::remove_dir_all(&base);
}
