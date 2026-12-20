//! DeepSeek记账：核心函数冒烟（金额定点、峰谷、账本观测、配置读取）。
//!
//! 云库未检出时跳过（`NEBULA_CLOUD_LIBS_DIR` 可指向本地云库目录）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

const LIB: &str = "DeepSeek记账";
static SERIAL: Mutex<()> = Mutex::new(());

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

fn call(dic: &nebula::NebulaDic, func: &str, args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    nebula::runner::call_func(dic, func, &args)
}

#[test]
fn deepseek_pet_core_works() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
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
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "nebula-deepseek-pet-{}-{stamp}",
        std::process::id()
    ));
    let pkg = base.join("pkg");
    let app = base.join("data");
    fs::create_dir_all(app.join("private")).unwrap();
    copy_dir(&src, &pkg.join(LIB)).expect("复制 DeepSeek记账 到临时 pkg 失败");

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();
    fs::create_dir_all(app.join("private").join(LIB)).unwrap();
    fs::write(app.join("private").join(LIB).join("配置.json"), r#"{"启用":false}"#).unwrap();

    let host_src = format!("*:$引入 {LIB}$\n\n[f]main\nok\n");
    let dic = nebula::NebulaDic::from_text("host.n", &host_src);
    let _ = nebula::runner::dic_run(&dic, "main");

    // 定点金额：1e-8 单位，避免浮点误差。
    assert_eq!(call(&dic, "金额转微", &["110.00"]).trim(), "11000000000");
    assert_eq!(call(&dic, "金额转微", &["0.00123456"]).trim(), "123456");
    assert_eq!(call(&dic, "金额转微", &["-1.5"]).trim(), "-150000000");
    assert_eq!(call(&dic, "微转文", &["11000000000"]).trim(), "110");
    assert_eq!(call(&dic, "微转文", &["123456"]).trim(), "0.00123456");
    assert_eq!(call(&dic, "微转文", &["-150000000"]).trim(), "-1.5");
    assert_eq!(call(&dic, "微转显示", &["123456789"]).trim(), "1.23");
    assert_eq!(call(&dic, "微转显示", &["125000000"]).trim(), "1.25");

    // 峰谷信息：北京时间的状态与倒计时文本可读。
    let peak = call(&dic, "峰谷信息", &[]);
    let peak_v: Value = serde_json::from_str(peak.trim()).unwrap_or_else(|e| {
        panic!("峰谷信息 不是合法 JSON（{e}）：{peak}");
    });
    let state = peak_v["状态"].as_str().unwrap_or("");
    assert!(state == "高峰" || state == "空闲", "峰谷状态异常：{peak}");
    assert!(
        peak_v["倒计时文"].as_str().unwrap_or("").contains('分'),
        "倒计时文应包含分钟：{peak}"
    );
    let peak_text = call(&dic, "峰谷文案", &["标准"]);
    assert!(peak_text.contains("后"), "峰谷文案异常：{peak_text}");
    // 峰谷时段：工作日 9-12、14-18 为高峰；周末（周六/周日）全天谷价。
    assert_eq!(call(&dic, "峰时态", &["0", "32400"]).trim(), "false");
    assert_eq!(call(&dic, "峰时态", &["6", "32400"]).trim(), "false");
    assert_eq!(call(&dic, "峰时态", &["1", "32400"]).trim(), "true");
    assert_eq!(call(&dic, "峰时态", &["5", "64800"]).trim(), "false");

    // 右键菜单辅助：大小级换算、角色列表与样式表生成。
    assert_eq!(call(&dic, "大小转级", &["100"]).trim(), "10");
    assert_eq!(call(&dic, "级转大小", &["10"]).trim(), "100");
    assert_eq!(call(&dic, "级转大小", &["8"]).trim(), "87");
    let roles = call(&dic, "角色名列表", &[]);
    assert!(roles.contains("小鲸鱼"), "角色列表应包含默认角色：{roles}");
    let menu_css = call(&dic, "菜单样式", &[]);
    assert!(menu_css.contains(".mk-panel"), "菜单样式表生成失败：{menu_css}");
    assert!(menu_css.contains(".mk-btn2"), "弹窗样式应包含次级按钮：{menu_css}");

    // 吸附配置：默认比例档、修复越界值与拖后吸附（翻转线 / 贴边）。
    let snap_cfg = call(&dic, "吸附读配置", &[]);
    let snap_v: Value = serde_json::from_str(snap_cfg.trim()).expect("吸附读配置不是 JSON");
    assert_eq!(snap_v["模式"], Value::String("比例吸附".into()), "{snap_cfg}");
    assert_eq!(snap_v["比例左"], Value::from(10), "{snap_cfg}");
    assert_eq!(snap_v["比例下"], Value::from(15), "{snap_cfg}");
    let fixed = call(
        &dic,
        "吸附修复",
        &[r#"{"模式":"比例吸附","比例左":80,"比例上":0,"比例右":10,"比例下":15,"比例翻转":50,"像素左":80,"像素上":0,"像素右":80,"像素下":80,"像素翻转":-1}"#],
    );
    let fixed_v: Value = serde_json::from_str(fixed.trim()).expect("吸附修复不是 JSON");
    assert!(fixed_v["比例左"].as_f64().unwrap_or(99.0) <= 50.0, "{fixed}");
    let screen = call(&dic, "屏幕宽高", &[]);
    let screen_v: Value = serde_json::from_str(screen.trim()).expect("屏幕宽高不是 JSON");
    let sw = screen_v["宽"].as_i64().unwrap_or(1920);
    let sh = screen_v["高"].as_i64().unwrap_or(1080);
    let right_snap = call(
        &dic,
        "拖后吸附",
        &[&(sw - 300).to_string(), &(sh - 460).to_string(), "300", "460"],
    );
    let right_v: Value = serde_json::from_str(right_snap.trim()).expect("拖后吸附不是 JSON");
    assert_eq!(right_v["x"], Value::from(sw - 300), "{right_snap}");
    assert_eq!(right_v["贴左"], Value::Bool(false), "{right_snap}");
    let left_snap = call(&dic, "拖后吸附", &["-150", "100", "300", "460"]);
    let left_v: Value = serde_json::from_str(left_snap.trim()).expect("拖后吸附不是 JSON");
    assert_eq!(left_v["x"], Value::from(0), "{left_snap}");
    assert_eq!(left_v["贴左"], Value::Bool(true), "{left_snap}");

    // 音效设置：草稿提取与表单合并（含布尔 / 数值 / 文本）。
    let snd = call(&dic, "音效转草稿", &["{\"音量\":70,\"任务结束音\":\"经验球\"}"]);
    let snd_v: Value = serde_json::from_str(snd.trim()).expect("音效转草稿不是 JSON");
    assert_eq!(snd_v["按压音效开关"], Value::Bool(true), "{snd}");
    assert_eq!(snd_v["音量"], Value::from(70), "{snd}");
    let merged = call(
        &dic,
        "音效合并",
        &[
            snd.trim(),
            r#"{"按压音效开关":"false","音量":"55","音效组":"音效1","任务结束音":"提问默认"}"#,
        ],
    );
    let merged_v: Value = serde_json::from_str(merged.trim()).expect("音效合并不是 JSON");
    assert_eq!(merged_v["按压音效开关"], Value::Bool(false), "{merged}");
    assert_eq!(merged_v["音量"], Value::from(55), "{merged}");
    assert_eq!(merged_v["音效组"], Value::String("音效1".into()), "{merged}");
    assert_eq!(merged_v["任务结束音"], Value::String("提问默认".into()), "{merged}");

    // 泡泡：草稿规范化为 首次 + 再次，模块列表可读出。
    let bubble_draft = call(&dic, "泡泡读草稿", &[]);
    let bubble_draft_v: Value = serde_json::from_str(bubble_draft.trim()).expect("泡泡读草稿不是 JSON");
    assert!(bubble_draft_v["首次"]["rows"].is_array(), "{bubble_draft}");
    assert!(bubble_draft_v["再次"].is_array(), "{bubble_draft}");
    let mods = call(&dic, "泡泡模块列", &[bubble_draft.trim(), "首次", "-1"]);
    let mods_v: Value = serde_json::from_str(mods.trim()).expect("泡泡模块列不是 JSON");
    assert!(mods_v.as_array().map(|a| !a.is_empty()).unwrap_or(false), "{mods}");
    let mods_more = call(&dic, "泡泡模块列", &[bubble_draft.trim(), "再次", "0"]);
    assert!(serde_json::from_str::<Value>(mods_more.trim()).is_ok(), "{mods_more}");

    // 资源辅助：不存在的目录返回空列表，自定义片段列表可读。
    let empty_dir = call(&dic, "列目录绝对", &["Z:/__nebula_missing_dir__"]);
    assert_eq!(empty_dir.trim(), "[]", "{empty_dir}");
    let frags = call(&dic, "自定义片段列表", &[]);
    assert!(serde_json::from_str::<Value>(frags.trim()).is_ok(), "{frags}");

    call(&dic, "弹出文字泡泡", &["hello", "每轮", "0", "{}"]);
    // 菜单按钮命中判定：默认 80%（300px 逻辑）时按钮固定 26×26、右边距 4px、顶部 40.55%+4px。
    assert_eq!(call(&dic, "菜单按钮内", &["283", "138"]).trim(), "true");
    assert_eq!(call(&dic, "菜单按钮内", &["100", "100"]).trim(), "false");

    // 右键菜单与各设置弹窗可正常创建 / 关闭。
    for (open_fn, close_fn) in [
        ("打开菜单", "关闭菜单"),
        ("打开音效窗口", "音效窗口关闭"),
        ("打开泡泡窗口", "泡泡窗口关闭"),
        ("打开吸附窗口", "吸附窗口关闭"),
        ("打开资源窗口", "资源窗口关闭"),
        ("打开关于窗口", "关于窗口关闭"),
        ("打开音效组窗口", "音效组窗口关闭"),
        ("显示用量窗口", "用量关闭"),
    ] {
        let opened = call(&dic, open_fn, &[]);
        assert_eq!(opened.trim(), "", "{open_fn} 应无错误输出：{opened}");
        std::thread::sleep(std::time::Duration::from_millis(120));
        let closed = call(&dic, close_fn, &[]);
        assert_eq!(closed.trim(), "", "{close_fn} 应无错误输出：{closed}");
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    for (open_fn, open_args, close_fn) in [
        ("打开泡泡模块窗口", vec!["首次", "-1"], "泡泡模块关闭"),
        ("打开提示编辑窗口", vec!["消耗"], "提示编辑关闭"),
        ("打开提示编辑窗口", vec!["泡泡框"], "提示编辑关闭"),
    ] {
        let opened = call(&dic, open_fn, &open_args);
        assert_eq!(opened.trim(), "", "{open_fn} 应无错误输出：{opened}");
        std::thread::sleep(std::time::Duration::from_millis(120));
        let closed = call(&dic, close_fn, &[]);
        assert_eq!(closed.trim(), "", "{close_fn} 应无错误输出：{closed}");
        std::thread::sleep(std::time::Duration::from_millis(80));
    }

    // 默认泡泡资源可读。
    let bubble_raw = call(&dic, "读泡泡配置", &[]);
    let bubble: Value = serde_json::from_str(bubble_raw.trim()).expect("默认泡泡不是 JSON");
    assert!(bubble["首次"]["rows"].is_array(), "{bubble_raw}");

    // 路径取值：支持点路径（数组下标写 .0）。
    let data = r#"{"data":{"balance_infos":[{"total_balance":"12.34"}]}}"#;
    assert_eq!(
        call(
            &dic,
            "取路径值",
            &[data, "data.balance_infos.0.total_balance"]
        )
        .trim(),
        "12.34"
    );
    assert_eq!(call(&dic, "取路径值", &[data, "data.missing"]).trim(), "");

    // 账本观测：首次只记基准，下降计消费，上升记充值并待核对，校正后清除。
    let first = call(&dic, "观测余额", &["deepseek", "110.00", "DeepSeek"]);
    let first_v: Value = serde_json::from_str(first.trim()).unwrap_or_else(|e| panic!("观测结果不是 JSON（{e}）：{first}"));
    assert_eq!(first_v["成功"], Value::Bool(true), "{first}");
    assert_eq!(first_v["类型"], Value::String("首次".into()), "{first}");
    let second = call(&dic, "观测余额", &["deepseek", "109.50", "DeepSeek"]);
    let second_v: Value = serde_json::from_str(second.trim()).expect("观测结果不是 JSON");
    assert_eq!(second_v["类型"], Value::String("消费".into()), "{second}");
    assert_eq!(second_v["变动微"], Value::from(50000000i64), "{second}");
    let third = call(&dic, "观测余额", &["deepseek", "120.00", "DeepSeek"]);
    let third_v: Value = serde_json::from_str(third.trim()).expect("观测结果不是 JSON");
    assert_eq!(third_v["类型"], Value::String("充值".into()), "{third}");
    assert_eq!(third_v["待核对"], Value::Bool(true), "{third}");
    let corrected = call(&dic, "校正今日", &["deepseek", "2.50"]);
    assert_eq!(corrected.trim(), "成功", "{corrected}");
    let snapshot = call(&dic, "账本快照", &[]);
    let snap_v: Value = serde_json::from_str(snapshot.trim()).expect("账本快照不是 JSON");
    assert_eq!(snap_v["账户"]["deepseek"]["今日已用微"], Value::from(250000000i64), "{snapshot}");
    assert_eq!(snap_v["账户"]["deepseek"]["待核对"], Value::Bool(false), "{snapshot}");

    // 配置 / 状态公开接口可读。
    let status = call(&dic, "状态", &[]);
    let status_v: Value = serde_json::from_str(status.trim()).unwrap_or_else(|e| {
        panic!("状态不是 JSON（{e}）：{status}");
    });
    assert_eq!(status_v["运行中"], Value::Bool(false), "{status}");

    // 面板事件：触发启动广播登记事件后，状态 / 泡泡 / 用量 / 保存配置 / 凭据均可调用。
    nebula::broadcast::clear();
    let reg = nebula::broadcast::register_from_dic(&dic);
    assert!(reg > 0, "应登记广播函数");
    let sent = nebula::broadcast::emit("服务器启动", &nebula::Value::Str("测试".into()));
    assert!(sent > 0, "服务器启动 应触发库广播");
    for _ in 0..60 {
        if !nebula::runtime_bus::emit("pet_status", &serde_json::json!({})).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let ev = |name: &str, data: serde_json::Value| -> Value {
        let outs = nebula::runtime_bus::emit(name, &data);
        assert_eq!(outs.len(), 1, "{name} 应返回一个响应：{outs:?}");
        outs[0].clone()
    };
    let ps = ev("pet_status", serde_json::json!({}));
    assert_eq!(ps["status"], Value::String("ok".into()), "{ps}");
    assert_eq!(ps["配置"]["启用"], Value::Bool(false), "{ps}");
    let bg = ev("pet_bubble_get", serde_json::json!({}));
    assert!(bg["泡泡"]["首次"]["rows"].is_array(), "{bg}");
    let us = ev("pet_usage", serde_json::json!({}));
    assert!(us["快照"]["账户"].is_object(), "{us}");
    let sv = ev(
        "pet_save_config",
        serde_json::json!({"补丁": {"每轮自动关闭秒": 12, "显示菜单按钮": true}}),
    );
    assert_eq!(sv["status"], Value::String("ok".into()), "{sv}");
    let ps2 = ev("pet_status", serde_json::json!({}));
    assert_eq!(ps2["配置"]["每轮自动关闭秒"], Value::from(12), "{ps2}");
    assert_eq!(ps2["配置"]["显示菜单按钮"], Value::Bool(true), "{ps2}");
    let svc = ev(
        "pet_save_credentials",
        serde_json::json!({"凭据": {"DEEPSEEK_API_KEY": "sk-test"}}),
    );
    assert_eq!(svc["status"], Value::String("ok".into()), "{svc}");
    let ps3 = ev("pet_status", serde_json::json!({}));
    assert_eq!(ps3["凭据存在"]["DEEPSEEK_API_KEY"], Value::Bool(true), "{ps3}");
    let bb = ev(
        "pet_bubble_save",
        serde_json::json!({"泡泡": {"首次": {"id": "首次", "rows": [[{"type":"text","text":"你好"}]]}, "再次": []}}),
    );
    assert_eq!(bb["status"], Value::String("ok".into()), "{bb}");
    let bg2 = ev("pet_bubble_get", serde_json::json!({}));
    assert_eq!(bg2["泡泡"]["首次"]["rows"][0][0]["text"], Value::String("你好".into()), "{bg2}");

    // 桌宠窗口：启动后进入运行状态，停止后退出（用于验证透明窗口与渲染循环不报错）。
    let st = ev("pet_start", serde_json::json!({}));
    assert_eq!(st["status"], Value::String("ok".into()), "{st}");
    let mut running = false;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let raw = call(&dic, "状态", &[]);
        if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
            if v["运行中"] == Value::Bool(true) {
                running = true;
                break;
            }
        }
    }
    assert!(running, "桌宠窗口应进入运行中状态");
    // 弹出带文本与图片模块的泡泡，渲染一帧后桌宠仍应保持运行（渲染循环无报错）。
    let bjson = r##"{"id":"t","rows":[[{"type":"text","text":"余额 {balance}","size":14,"color":"#334155","bold":true}],[{"type":"image","src":"资源/泡泡图/钱.gif","width":150,"height":96}]]}"##;
    let pop = call(&dic, "弹出泡泡", &[bjson, "首次", "0", "{}"]);
    assert_eq!(pop.trim(), "true", "弹出泡泡 应返回 true：{pop}");
    std::thread::sleep(std::time::Duration::from_millis(600));
    let raw = call(&dic, "状态", &[]);
    let sv: Value = serde_json::from_str(raw.trim()).expect("状态不是 JSON");
    assert_eq!(sv["运行中"], Value::Bool(true), "渲染泡泡后桌宠应保持运行：{raw}");
    let st2 = ev("pet_stop", serde_json::json!({}));
    assert_eq!(st2["status"], Value::String("ok".into()), "{st2}");
    let mut stopped = false;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let raw = call(&dic, "状态", &[]);
        if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
            if v["运行中"] == Value::Bool(false) {
                stopped = true;
                break;
            }
        }
    }
    assert!(stopped, "桌宠窗口应能停止");

    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    let _ = fs::remove_dir_all(&base);
}
