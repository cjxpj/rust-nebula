//! 机器人消息回传链路自检：纯函数（触发词清洗 / 回复标记解析）+ 沙箱端到端。
//!
//! 全部不依赖网络：QQ/NapCat 的发送动作在沙箱模式下被拦截，词库为本地临时文件。

use std::fs;
use std::path::{Path, PathBuf};

use nebula_plugin_bot_qq::config::{NapCatCfg, QqCfg};
use nebula_plugin_bot_qq::napcat::client::{normalize_raw_message, parse_mixed_text};
use nebula_plugin_bot_qq::qq::client::QqBot;
use nebula_plugin_bot_qq::qq::{run_sandbox, SandboxInput};
use nebula_plugin_bot_qq::runtime::{
    convert_at_with_mentions, ensure_groups_file, group_allowed, remove_leading_at_mentions,
    remove_leading_slash, remove_leading_space, strip_reply_tags, Sandbox,
};

/// 创建唯一临时目录。
fn tmp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "nebula_botqq_test_{}_{}",
        tag,
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

/// 在账号目录下写入词库（`<account>/dic/<name>`）。
fn write_dic(account_dir: &Path, name: &str, content: &str) {
    let dic_dir = account_dir.join("dic");
    fs::create_dir_all(&dic_dir).unwrap();
    fs::write(dic_dir.join(name), content).unwrap();
}

// ===================== 纯函数：回复标记解析 =====================

#[test]
fn strip_reply_tags_extracts_text_image_and_ref() {
    let raw = "正文±atMsg=ref_123±图±img=data:image/png;base64,AAAA±";
    let (text, imgs, at) = strip_reply_tags(raw);
    assert_eq!(text, "正文图");
    assert_eq!(imgs, vec!["data:image/png;base64,AAAA".to_string()]);
    assert_eq!(at, "ref_123");
}

#[test]
fn strip_reply_tags_plain_text_untouched() {
    let (text, imgs, at) = strip_reply_tags("普通文本");
    assert_eq!(text, "普通文本");
    assert!(imgs.is_empty());
    assert!(at.is_empty());
}

// ===================== 纯函数：NapCat 消息段解析 =====================

#[test]
fn parse_mixed_text_builds_onebot_segments() {
    let segs = parse_mixed_text("你好±at=10001±[img]±img=https://x/y.png±引用±atMsg=42±");
    let arr = segs.as_array().unwrap();
    // text / at / text / image / text / reply
    assert!(arr.iter().any(|s| s["type"] == "at" && s["data"]["qq"] == "10001"));
    assert!(arr.iter().any(|s| s["type"] == "image" && s["data"]["file"] == "https://x/y.png"));
    assert!(arr.iter().any(|s| s["type"] == "reply" && s["data"]["id"] == "42"));
    let joined: String = arr
        .iter()
        .filter(|s| s["type"] == "text")
        .map(|s| s["data"]["text"].as_str().unwrap_or(""))
        .collect();
    assert!(joined.contains("你好") && joined.contains("[img]") && joined.contains("引用"));
}

#[test]
fn normalize_raw_message_converts_cq_codes() {
    let raw = "[CQ:at,qq=12345]你好[CQ:image,summary=[动画表情],file=abc123.jpg,sub_type=1,url=https://cdn/x.jpg,file_size=100]";
    let out = normalize_raw_message(raw);
    assert!(out.contains("@12345"), "got {}", out);
    assert!(out.contains("[img=https://cdn/x.jpg]"), "got {}", out);
}

// ===================== 纯函数：触发词清洗 =====================

#[test]
fn trigger_word_cleaning_rules() {
    assert_eq!(remove_leading_space(" hello"), "hello");
    assert_eq!(remove_leading_slash("/help"), "help");
    assert_eq!(remove_leading_slash(" /help"), "help");
    assert_eq!(remove_leading_slash("help"), "help");
    // 频道 @ 提及（<@!id>）移除一次
    assert_eq!(remove_leading_at_mentions("@张三 你好 世界"), "你好 世界");
    assert_eq!(remove_leading_at_mentions("你好"), "你好");
}

#[test]
fn convert_at_with_mentions_replaces_and_collects() {
    let mentions = vec![("123".to_string(), "张三".to_string())];
    let (msg, ids, names) = convert_at_with_mentions("<@123> 你好", &mentions);
    assert_eq!(msg, "@张三 你好");
    assert_eq!(ids, vec!["123".to_string()]);
    assert_eq!(names, vec!["张三".to_string()]);
}

// ===================== 端到端：QQ 沙箱（文本 + 图片） =====================

#[test]
fn qq_sandbox_end_to_end_text_and_image() {
    let acct = tmp_dir("qq");
    // 触发词 Main → 输出文本与 ±img= 标记（避免行首「名称:值」被当作变量赋值）
    write_dic(
        &acct,
        "main.n",
        "\nMain\n收到=%QQ%\n图片±img=data:image/png;base64,iVBORw0KGgo=±\n",
    );

    let cfg = QqCfg {
        section: "Test".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "group_openid_1".to_string(),
        user_id: "user_openid_1".to_string(),
        user_name: "测试用户".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    let text: Vec<&str> = msgs.iter().filter(|m| m.kind == "text").map(|m| m.content.as_str()).collect();
    let imgs: Vec<&str> = msgs.iter().filter(|m| m.kind == "image").map(|m| m.content.as_str()).collect();
    assert!(
        text.iter().any(|t| t.contains("收到=user_openid_1")),
        "未捕获到文本回复: {:?}",
        msgs.iter().map(|m| (&m.kind, &m.content)).collect::<Vec<_>>()
    );
    assert!(text.iter().any(|t| t.contains("图片")), "文本段应含“图片”: {:?}", text);
    assert_eq!(imgs.len(), 1, "应捕获 1 张图片: {:?}", imgs);
    assert!(imgs[0].starts_with("data:image/png;base64,"));
}

// ===================== 端到端：QQ 沙箱单文件模式 =====================

#[test]
fn qq_sandbox_single_file_mode() {
    let acct = tmp_dir("qq_file");
    write_dic(&acct, "only.n", "\nMain\n单文件命中\n");

    let cfg = QqCfg {
        section: "TestFile".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        dic_file: acct.join("dic").join("only.n").to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);
    assert!(
        msgs.iter().any(|m| m.kind == "text" && m.content.contains("单文件命中")),
        "单文件沙箱未命中: {:?}",
        msgs.iter().map(|m| (&m.kind, &m.content)).collect::<Vec<_>>()
    );
}

// ===================== 端到端：NapCat 沙箱 =====================

#[test]
fn napcat_sandbox_end_to_end() {
    let acct = tmp_dir("napcat");
    write_dic(&acct, "main.n", "\nMain\n收到=%QQ%\n");
    // 群白名单：NapCat 群消息需账号目录下存在 groups.txt（对齐 Go）。
    fs::write(acct.join("groups.txt"), "all").unwrap();

    // NapCat 沙箱：发送动作被拦截，不做网络请求。
    let out = nebula_plugin_bot_qq::napcat::sandbox_run(&serde_json::json!({
        "msg": "Main",
        "group_id": 100200,
        "user_id": 10001,
        "dic": acct.to_string_lossy(),
    }))
    .expect("napcat sandbox 运行失败");
    let msgs = out.get("messages").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    assert!(
        msgs.iter().any(|m| {
            m.get("type").and_then(|x| x.as_str()) == Some("text")
                && m.get("content").and_then(|x| x.as_str()).unwrap_or("").contains("收到=10001")
        }),
        "NapCat 沙箱未捕获到预期文本: {}",
        serde_json::to_string(&msgs).unwrap_or_default()
    );
}

/// 沙箱下**主动发送**同样被拦截：`$拿.群单发 …$` 只把消息段记进沙箱，不做网络请求。
#[test]
fn napcat_sandbox_intercepts_active_send() {
    let acct = tmp_dir("napcat_active");
    write_dic(
        &acct,
        "main.n",
        "\nMain\n拿:$new NapCat$\n$拿.群单发 100200 沙箱主动发送$\n",
    );
    fs::write(acct.join("groups.txt"), "all").unwrap();

    let out = nebula_plugin_bot_qq::napcat::sandbox_run(&serde_json::json!({
        "msg": "Main",
        "group_id": 100200,
        "user_id": 10001,
        "dic": acct.to_string_lossy(),
    }))
    .expect("napcat sandbox 运行失败");
    let msgs = out.get("messages").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    assert!(
        msgs.iter().any(|m| {
            m.get("type").and_then(|x| x.as_str()) == Some("text")
                && m.get("content").and_then(|x| x.as_str()).unwrap_or("").contains("沙箱主动发送")
        }),
        "主动发送应在沙箱内被捕获: {}",
        serde_json::to_string(&msgs).unwrap_or_default()
    );
}

// ===================== 端到端：注入函数参数规则 L（对齐 Go） =====================

/// `发送MD` 无上限（旧规则 `1..`）：`$发送MD 含 空格 的内容$` 应按空格拆成 3 个参数原样传入
/// （不合并为 1 个），函数被正常调用、不报「参数数量错误」。
#[test]
fn qq_send_md_l_accepts_multi_word_args() {
    let acct = tmp_dir("qq_md_l");
    write_dic(&acct, "main.n", "\nMain\n机:$new QQ官方$\n$机.发送MD 含 空格 的内容$\n");

    let cfg = QqCfg {
        section: "MdL".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    let md: Vec<&str> = msgs.iter().filter(|m| m.kind == "markdown").map(|m| m.content.as_str()).collect();
    let joined_all: String = msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("|");

    assert!(!joined_all.contains("参数数量错误"), "无上限不应报参数数量错误: {joined_all}");
    assert_eq!(md.len(), 1, "应捕获 1 条 markdown: {:?}", msgs.iter().map(|m| (&m.kind, &m.content)).collect::<Vec<_>>());
    // 参数被正确拆分（3 个）时进入 key-value 分支，markdown 正文为空；
    // 若被错误合并为 1 个参数，正文会是「含 空格 的内容」。
    assert_ne!(md[0], "含 空格 的内容", "参数不应被合并，而应按空格拆分");
}

/// `NapCat.发送语音` 最多 2 个参数：超出上限（3 个）应报「参数数量错误」，证明上限生效。
#[test]
fn qq_send_voice_l_caps_args() {
    let acct = tmp_dir("qq_l_err");
    write_dic(&acct, "main.n", "\nMain\n拿:$new NapCat$\n$拿.发送语音 甲 乙 丙$\n");

    let cfg = QqCfg {
        section: "ErrL".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);
    let joined_all: String = msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("|");
    assert!(
        joined_all.contains("参数数量错误(需要2，实际3)"),
        "上限=2 的超限调用应报参数数量错误，实际捕获: {joined_all}"
    );
}

// ===================== 端到端：`$调用$` 延迟回调（走 [内部]） =====================

/// `$调用 延迟毫秒 触发词$`：异步等待后以 `[内部]触发词` 执行并回发平台。
/// 覆盖「注入原生函数 `调用` + `dic_run_private` 私有运行」链路。
#[test]
fn qq_async_call_delivers_internal_output() {
    let acct = tmp_dir("qq_async");
    write_dic(
        &acct,
        "main.n",
        "\nMain\n$调用 20 延迟$\n\n[内部]延迟\n迟到的消息\n",
    );

    let cfg = QqCfg {
        section: "Async".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, _msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    // 延迟回调在后台线程执行，轮询等待其回发（最长 2 秒）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let joined: String = sandbox
            .list()
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("|");
        if joined.contains("迟到的消息") {
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("未捕获到延迟回调输出，实际: {joined}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

// ===================== 校验：配置启动前校验 =====================

#[test]
fn qq_config_validation_reports_missing_fields() {
    let cfg = QqCfg {
        section: "QQ3".to_string(),
        open: true,
        ws: true,
        ..Default::default()
    };
    let errs = cfg.validate();
    assert!(errs.iter().any(|e| e.contains("APPID")), "{:?}", errs);
    assert!(errs.iter().any(|e| e.contains("密钥")), "{:?}", errs);
    assert!(errs.iter().any(|e| e.contains("词库")), "{:?}", errs);
    // WS 模式无需访问路径
    assert!(!errs.iter().any(|e| e.contains("访问路径")), "{:?}", errs);
}

#[test]
fn napcat_config_validation_reports_missing_api() {
    let cfg = NapCatCfg {
        open: true,
        dic: "private/bot/napcat".to_string(),
        ..Default::default()
    };
    let errs = cfg.validate();
    assert!(errs.iter().any(|e| e.contains("发送消息接口")), "{:?}", errs);
}

// ===================== 群白名单判定（NapCat，对齐 Go） =====================

#[test]
fn napcat_group_whitelist_semantics() {
    let dir = tmp_dir("nap_groups");
    let d = dir.to_string_lossy().to_string();
    // 文件缺失 → 拦截（对齐 Go 读取失败即 return）
    assert!(!group_allowed(&d, "123"));
    // all → 全部放行
    fs::write(dir.join("groups.txt"), "all").unwrap();
    assert!(group_allowed(&d, "123"));
    // 具体列表：命中放行、未命中拦截（含空格与零填充数字）
    fs::write(dir.join("groups.txt"), "111, 00222\n").unwrap();
    assert!(group_allowed(&d, "222"), "数值比较应命中 00222");
    assert!(!group_allowed(&d, "333"));
    // 空文件 → 拦截
    fs::write(dir.join("groups.txt"), "").unwrap();
    assert!(!group_allowed(&d, "123"));
    // ensure_groups_file 兜底创建默认 all
    fs::remove_file(dir.join("groups.txt")).unwrap();
    ensure_groups_file(&d);
    assert!(group_allowed(&d, "999"));
}

// ===================== 群-全量消息：全量艾特兼容的 AT 反转 =====================

#[test]
fn qq_group_at_compat_reverses_at_lists() {
    let acct = tmp_dir("qq_at_compat");
    // 触发词为「你好」；输出 AT0/AtName0 供断言反转后的顺序。
    write_dic(&acct, "main.n", "\n你好\nAT0=%AT0%|AtName0=%AtName0%\n");

    let cfg = QqCfg {
        section: "AtCompat".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: true,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let ev = serde_json::json!({
        "id": "m_at_1",
        "content": "<@1> <@2> 你好",
        "author": { "member_openid": "u1", "username": "用户" },
        "mentions": [
            { "id": "1", "username": "甲" },
            { "id": "2", "username": "乙" }
        ],
        "group_openid": "g1"
    });
    nebula_plugin_bot_qq::qq::event::dispatch_ws(&qq, &cfg, "GROUP_MESSAGE_CREATE", &ev, "");

    let joined = sandbox
        .list()
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("|");
    // 反转后 AT0 = 最后一个 @（id=2/乙），触发词去掉开头 @ 后为「你好」。
    assert!(joined.contains("AT0=2") && joined.contains("AtName0=乙"), "AT 列表应反转，实际: {joined}");
}

// ===================== 送达：`\r` 转义还原为换行 =====================

#[test]
fn qq_deliver_replaces_backslash_r() {
    let acct = tmp_dir("qq_crlf");
    // 词库正文里的字面量 \r 应在送达时被还原为换行。
    write_dic(&acct, "main.n", "\nMain\n第一行\\r第二行\n");

    let cfg = QqCfg {
        section: "Crlf".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    let joined: String = msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("|");
    assert!(joined.contains("第一行\n第二行"), "\\r 应还原为换行，实际: {joined:?}");
}

// ===================== 频道私信（DIRECT_MESSAGE_CREATE）走私信回复 =====================

#[test]
fn qq_channel_private_dispatch_smoke() {
    let acct = tmp_dir("qq_dm");
    write_dic(&acct, "main.n", "\nMain\n频道私信回复\n");

    let cfg = QqCfg {
        section: "Dm".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let ev = serde_json::json!({
        "id": "dm_1",
        "channel_id": "ch1",
        "guild_id": "guild1",
        "content": "Main",
        "author": { "id": "user1", "username": "U" },
        "seq": 1
    });
    nebula_plugin_bot_qq::qq::event::dispatch_ws(&qq, &cfg, "DIRECT_MESSAGE_CREATE", &ev, "");

    let joined = sandbox
        .list()
        .iter()
        .map(|m| m.content.clone())
        .collect::<Vec<_>>()
        .join("|");
    assert!(joined.contains("频道私信回复"), "频道私信应产生回复: {joined}");
}

// ===================== 沙箱：视频捕获为 data URL（对齐 Go） =====================

#[test]
fn qq_sandbox_video_captured_as_data_url() {
    let acct = tmp_dir("qq_video");
    write_dic(&acct, "main.n", "\nMain\n机:$new QQ官方$\n$机.发送视频 test$\n");

    let cfg = QqCfg {
        section: "Video".to_string(),
        open: true,
        dic: acct.to_string_lossy().to_string(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    let videos: Vec<&str> = msgs.iter().filter(|m| m.kind == "video").map(|m| m.content.as_str()).collect();
    assert_eq!(videos.len(), 1, "应捕获 1 条视频: {:?}", msgs.iter().map(|m| (&m.kind, &m.content)).collect::<Vec<_>>());
    assert!(videos[0].starts_with("data:video/mp4;base64,"), "视频应记录为 data URL: {}", videos[0]);
}

// ===================== 端到端：外部词库（宿主下发，内容在账号目录之外） =====================

/// 账号 `dic/` 下没有任何本地词库，仅由 `set_extra_dics` 下发一个「外部词库」：
/// 内容取自 `real`（账号目录之外），执行路径用 `virtual`（账号目录内）。对应 Go `botdic.listSources` extras。
#[test]
fn qq_sandbox_runs_extra_dic() {
    let acct = tmp_dir("qq_extra_acct");
    fs::create_dir_all(acct.join("dic")).unwrap(); // 账号词库目录存在但为空
    let real_dir = tmp_dir("qq_extra_real");
    let real = real_dir.join("extra.n");
    fs::write(&real, "\nMain\n外部词库命中\n").unwrap();

    let acct_s = acct.to_string_lossy().to_string();
    let virtual_path = acct.join("dic").join("extra.n").to_string_lossy().to_string();
    nebula_engine::runtime_bus::set_extra_dics(
        &acct_s,
        vec![(virtual_path, real.to_string_lossy().to_string())],
    );

    let cfg = QqCfg {
        section: "Extra".to_string(),
        open: true,
        dic: acct_s.clone(),
        at_compat: false,
        filter_slash: false,
        ..Default::default()
    };
    let sandbox = Sandbox::new();
    let qq = QqBot::new("appid", "secret", false, Some(sandbox.clone()));
    let input = SandboxInput {
        msg: "Main".to_string(),
        group_id: "g".to_string(),
        user_id: "u".to_string(),
        ..Default::default()
    };
    let (_mid, msgs) = run_sandbox(&qq, &cfg, &sandbox, &input);

    // 清理，避免影响其它用例
    nebula_engine::runtime_bus::set_extra_dics(&acct_s, Vec::new());

    assert!(
        msgs.iter().any(|m| m.kind == "text" && m.content.contains("外部词库命中")),
        "外部词库未被执行: {:?}",
        msgs.iter().map(|m| (&m.kind, &m.content)).collect::<Vec<_>>()
    );
}
