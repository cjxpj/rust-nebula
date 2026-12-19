//! 钉钉机器人面板入口：`$执行词库函数` 直调库内函数时必须能返回合法 JSON。
//!
//! 与 QQ 官方机器人一致：校验状态 / 词库列表 / 沙箱 / 群与用户开关；
//! 云库未检出时跳过（`NEBULA_CLOUD_LIBS_DIR` 可指向本地云库目录）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

const LIB: &str = "钉钉机器人";

/// 递归复制目录。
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

/// 用一次性词库调库内函数，取回返回值。
fn call_entry(panel: &Path, func: &str) -> String {
    let src = format!(
        "[函数]试\nr:$执行词库函数 {} {func}$\n%r%\n",
        panel.to_string_lossy()
    );
    let dic = nebula::NebulaDic::from_text("probe.n", &src);
    nebula::runner::dic_run(&dic, "试")
}

/// 解析入口返回值。
fn parse(func: &str, raw: &str) -> Value {
    serde_json::from_str(raw.trim()).unwrap_or_else(|e| panic!("{func} 应返回 JSON（{e}）：{raw}"))
}

/// 在面板词库上带接口数据调用函数。
fn call_panel(panel: &Path, func: &str, payload: &str) -> Value {
    let dic = nebula::NebulaDic::from_file(&panel.to_string_lossy()).expect("加载面板词库失败");
    dic.val.root().set("接口数据", nebula::Value::Str(payload.to_string()));
    let raw = nebula::runner::call_func(&dic, func, &[]);
    parse(func, &raw)
}

#[test]
fn dingtalk_panel_entries_work() {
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
    let base = std::env::temp_dir().join(format!("nebula-dingtalk-panel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let pkg = base.join("pkg");
    let app = base.join("data");
    fs::create_dir_all(app.join("private")).unwrap();
    copy_dir(&src, &pkg.join(LIB)).expect("复制钉钉机器人到临时 pkg 失败");

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();

    let panel = pkg.join(LIB).join("注册管理面板.n");

    // 空配置下状态与函数列表都是合法 JSON。
    let status = call_entry(&panel, "状态");
    let v = parse("状态", &status);
    assert!(
        v.get("instances").and_then(Value::as_array).is_some(),
        "状态 缺 instances 数组：{status}"
    );
    let list = call_entry(&panel, "函数列表");
    let v = parse("函数列表", &list);
    assert!(
        v.as_array().map(|a| a.is_empty()).unwrap_or(false),
        "未配词库时函数列表应为空数组：{list}"
    );

    // 准备账号配置与默认词库；不启用避免测试联网建连。
    fs::create_dir_all(app.join("private/bot/dingtalk/dic")).unwrap();
    fs::write(
        app.join("private/bot/dingtalk/dic/dic.n"),
        fs::read_to_string(pkg.join(LIB).join("资源/钉钉默认词库.n")).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(app.join("private/system/config")).unwrap();
    fs::write(
        app.join("private/system/config/钉钉.yaml"),
        "钉钉:\n  启用: false\n  ClientID: testclient\n  ClientSecret: testsecret\n  词库: private/bot/dingtalk\n",
    )
    .unwrap();

    // 按真实启动流程先执行库入口初始化（登记事件与机器人实例）。
    let main = pkg.join(LIB).join("main.n");
    let main_dic = nebula::NebulaDic::from_file(&main.to_string_lossy()).expect("加载库入口失败");
    let _ = nebula::runner::dic_run(&main_dic, "无此触发");

    // 面板事件已在事件总线注册。
    let outs = nebula::runtime_bus::emit("dingtalk_status", &serde_json::json!({}));
    assert_eq!(outs.len(), 1, "dingtalk_status 应已注册：{outs:?}");
    assert_eq!(
        outs[0]["instances"][0]["section"],
        Value::String("钉钉".into()),
        "状态应包含账号节：{}",
        outs[0]
    );

    // 沙箱执行默认词库：发送内容被拦截并回传。
    let payload = r#"{"dic":"private/bot/dingtalk","dic_file":"private/bot/dingtalk/dic/dic.n","msg":"菜单","private":false,"group_id":"cid123","user_id":"staff456","images":[],"user":{"id":"staff456","name":"测试"}}"#;
    let sandbox = call_panel(&panel, "沙箱", payload);
    let messages = sandbox
        .get("messages")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("沙箱缺 messages 数组：{sandbox}"));
    assert!(
        !messages.is_empty() && messages[0]["content"].as_str().unwrap_or("").contains("功能菜单"),
        "沙箱应捕获默认词库输出：{sandbox}"
    );

    // 词库列表与开关。
    let list = call_entry(&panel, "词库列表");
    let v = parse("词库列表", &list);
    assert_eq!(v["groups"][0]["section"], "钉钉");
    assert_eq!(
        v["groups"][0]["files"][0]["name"], "dic.n",
        "词库列表应包含 dic.n：{list}"
    );
    let off = call_panel(
        &panel,
        "词库开关",
        r#"{"section":"钉钉","file":"dic.n","enabled":false}"#,
    );
    assert_eq!(off["status"], "ok", "关闭词库失败：{off}");
    let off_payload = r#"{"dic":"private/bot/dingtalk","msg":"菜单","private":false,"group_id":"cid123","user_id":"staff456","images":[],"user":{"id":"staff456","name":"测试"}}"#;
    let sandbox = call_panel(&panel, "沙箱", off_payload);
    assert!(
        sandbox["messages"].as_array().map(|a| a.is_empty()).unwrap_or(false),
        "关闭词库后沙箱不应执行 dic.n：{sandbox}"
    );
    let on = call_panel(
        &panel,
        "词库开关",
        r#"{"section":"钉钉","file":"dic.n","enabled":true}"#,
    );
    assert_eq!(on["status"], "ok", "启用词库失败：{on}");

    // 群列表 / 开关 / 添加 / 删除。
    fs::write(
        app.join("private/bot/dingtalk/群开关.json"),
        r#"{"cid_a":true,"cid_b":true}"#,
    )
    .unwrap();
    fs::write(
        app.join("private/bot/dingtalk/群信息.json"),
        r#"{"cid_a":{"name":"测试群"}}"#,
    )
    .unwrap();
    let list = call_entry(&panel, "群列表");
    let v = parse("群列表", &list);
    let groups = v["sections"][0]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "群列表应包含两个群：{list}");
    assert_eq!(groups[0]["name"], "测试群");
    let off = call_panel(
        &panel,
        "群开关",
        r#"{"section":"钉钉","group":"cid_a","enabled":false}"#,
    );
    assert_eq!(off["status"], "ok", "关闭群失败：{off}");
    let all_off = call_panel(&panel, "群开关全部", r#"{"section":"钉钉","enabled":false}"#);
    assert_eq!(all_off["status"], "ok", "一键关闭群失败：{all_off}");
    let add = call_panel(&panel, "群添加", r#"{"section":"钉钉","group":"cid_c"}"#);
    assert_eq!(add["status"], "ok", "添加群失败：{add}");
    let dup = call_panel(&panel, "群添加", r#"{"section":"钉钉","group":"cid_c"}"#);
    assert_eq!(dup["status"], "error", "重复添加群应报错：{dup}");
    let del = call_panel(&panel, "群删除", r#"{"section":"钉钉","group":"cid_c"}"#);
    assert_eq!(del["status"], "ok", "删除群失败：{del}");
    let default_set = call_panel(&panel, "群默认开关", r#"{"section":"钉钉","enabled":false}"#);
    assert_eq!(default_set["status"], "ok", "设置默认群开关失败：{default_set}");

    // 用户列表 / 开关 / 添加 / 删除。
    fs::write(
        app.join("private/bot/dingtalk/用户开关.json"),
        r#"{"staff_a":true}"#,
    )
    .unwrap();
    fs::write(
        app.join("private/bot/dingtalk/用户信息.json"),
        r#"{"staff_a":{"name":"张三"}}"#,
    )
    .unwrap();
    let list = call_entry(&panel, "用户列表");
    let v = parse("用户列表", &list);
    let users = v["sections"][0]["users"].as_array().unwrap();
    assert_eq!(users[0]["name"], "张三", "用户列表应带昵称：{list}");
    let toggle = call_panel(
        &panel,
        "用户开关",
        r#"{"section":"钉钉","user":"staff_a","enabled":false}"#,
    );
    assert_eq!(toggle["status"], "ok", "关闭用户失败：{toggle}");
    let add = call_panel(&panel, "用户添加", r#"{"section":"钉钉","user":"staff_b"}"#);
    assert_eq!(add["status"], "ok", "添加用户失败：{add}");
    let del = call_panel(&panel, "用户删除", r#"{"section":"钉钉","user":"staff_b"}"#);
    assert_eq!(del["status"], "ok", "删除用户失败：{del}");
    let all_on = call_panel(&panel, "用户开关全部", r#"{"section":"钉钉","enabled":true}"#);
    assert_eq!(all_on["status"], "ok", "一键启用用户失败：{all_on}");

    // Stream 系统 ping：WS 会话入口应返回带 opaque 的 ACK。
    let proto_path = pkg.join(LIB).join("协议").join("main.n");
    let proto =
        nebula::NebulaDic::from_file(&proto_path.to_string_lossy()).expect("加载协议词库失败");
    proto.val.root().set("节", nebula::Value::Str("钉钉".into()));
    proto.val.root().set("事件", nebula::Value::Str("消息".into()));
    let frame = r#"{"specVersion":"1.0","type":"SYSTEM","headers":{"topic":"ping","messageId":"m1","contentType":"application/json"},"data":"{\"opaque\":\"abc\"}"}"#;
    let ack = nebula::runner::call_func(&proto, "WS会话", &[frame.to_string()]);
    let v = parse("WS会话", &ack);
    assert_eq!(v["code"], 200, "ping ACK code 不对：{ack}");
    assert_eq!(v["headers"]["messageId"], "m1", "ping ACK messageId 不对：{ack}");
    assert_eq!(v["headers"]["contentType"], "application/json", "ping ACK 缺 contentType：{ack}");
    let data: Value = serde_json::from_str(v["data"].as_str().unwrap_or("")).unwrap_or(Value::Null);
    assert_eq!(data["opaque"], "abc", "ping ACK data 应带 opaque：{ack}");

    // 机器人消息回调（未启用账号）：仍应返回标准 ACK，不因状态表未初始化而报错。
    let cb = r#"{"specVersion":"1.0","type":"CALLBACK","headers":{"topic":"/v1.0/im/bot/messages/get","messageId":"m2","contentType":"application/json"},"data":"{\"conversationType\":\"1\",\"senderStaffId\":\"s1\",\"senderNick\":\"测试\",\"msgId\":\"msg1\",\"msgtype\":\"text\",\"text\":{\"content\":\"你好\"}}"}"#;
    let ack = nebula::runner::call_func(&proto, "WS会话", &[cb.to_string()]);
    let v = parse("WS会话", &ack);
    assert_eq!(v["code"], 200, "消息回调 ACK code 不对：{ack}");
    assert_eq!(v["headers"]["messageId"], "m2", "消息回调 ACK messageId 不对：{ack}");
    let data: Value = serde_json::from_str(v["data"].as_str().unwrap_or("")).unwrap_or(Value::Null);
    assert!(data.get("response").is_some(), "消息回调 ACK data 应为 response 结构：{ack}");

    let _ = fs::remove_dir_all(&base);
}
