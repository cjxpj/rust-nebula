//! 飞书机器人词库函数注册。
//!
//! Rust 引擎未暴露按词库注入，这里改为注册到进程级函数表（全局可用）。同时向引擎登记
//! `FeiShu` 引入组，使 `$引入 @FeiShu$` / `#引入=@FeiShu` 生效。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::{InjectableFunc, NasFunc};
use nebula_engine::{EngineError, PluginContext, Value};

use crate::config;
use crate::lark;

fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

/// 构造 `NasFunc`（与 bot-qq 插件的 `runtime::nas` 等价）。
fn nas<F>(f: F) -> NasFunc
where
    F: Fn(&mut DicInputs) -> nebula_engine::Result<Value> + Send + Sync + 'static,
{
    Arc::new(f)
}

/// 接收函数输出中的 `\r` 转义。
fn unescape_cr(s: &str) -> String {
    s.replace("\\r", "\n")
}

/// 取参数：优先字节（`$图片$` 的产出），否则按文本解析图片数据。
fn arg_image_bytes(d: &DicInputs, i: usize) -> std::result::Result<Vec<u8>, String> {
    match d.inputs.get(i) {
        Some(Value::Bytes(b)) => Ok((**b).clone()),
        _ => lark::parse_image_data(&d.string(i)),
    }
}

/// 构建飞书词库函数表。
fn build() -> HashMap<String, InjectableFunc> {
    let mut m: HashMap<String, InjectableFunc> = HashMap::new();

    // 获取图片消息原始内容（二进制）
    m.insert(
        "图片".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::get_message_resource(&cfg, &d.string(1), &d.string(2)) {
                    Ok(data) => Ok(Value::Bytes(Arc::new(data))),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 群单发
    m.insert(
        "群单发".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let rmsg = unescape_cr(&d.string(2));
                if !rmsg.is_empty() {
                    let cfg = config::load();
                    let _ = lark::send_group_text(&cfg, &d.string(1), &rmsg);
                }
                Ok(Value::Str(String::new()))
            }),
        ),
    );

    // 私聊
    m.insert(
        "私聊".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let rmsg = unescape_cr(&d.string(2));
                if !rmsg.is_empty() {
                    let cfg = config::load();
                    let _ = lark::send_private_text(&cfg, &d.string(1), &rmsg);
                }
                Ok(Value::Str(String::new()))
            }),
        ),
    );

    // 回复
    m.insert(
        "回复".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let rmsg = unescape_cr(&d.string(2));
                if !rmsg.is_empty() {
                    let cfg = config::load();
                    let _ = lark::reply_message(&cfg, &d.string(1), &rmsg);
                }
                Ok(Value::Str(String::new()))
            }),
        ),
    );

    // 撤回
    m.insert(
        "撤回".to_string(),
        InjectableFunc::new(1, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                let _ = lark::delete_message(&cfg, &d.string(1));
                Ok(Value::Str(String::new()))
            }),
        ),
    );

    // 表情回复
    m.insert(
        "表情回复".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::add_reaction(&cfg, &d.string(1), &d.string(2)) {
                    Ok(id) => Ok(Value::Str(id)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 上传图片
    m.insert(
        "上传图片".to_string(),
        InjectableFunc::new(1, false,
            nas(|d: &mut DicInputs| {
                let data = arg_image_bytes(d, 1).map_err(|e| EngineError::new(e))?;
                let cfg = config::load();
                match lark::upload_image(&cfg, &data) {
                    Ok(key) => Ok(Value::Str(key)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 发送图片（群）
    m.insert(
        "发送图片".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::send_group_image(&cfg, &d.string(1), &d.string(2)) {
                    Ok(id) => Ok(Value::Str(id)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 私聊图片
    m.insert(
        "私聊图片".to_string(),
        InjectableFunc::new(2, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::send_private_image(&cfg, &d.string(1), &d.string(2)) {
                    Ok(id) => Ok(Value::Str(id)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 获取群信息
    m.insert(
        "获取群信息".to_string(),
        InjectableFunc::new(1, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::get_chat_info(&cfg, &d.string(1)) {
                    Ok(s) => Ok(Value::Str(s)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    // 获取群成员列表
    m.insert(
        "获取群成员列表".to_string(),
        InjectableFunc::new(1, false,
            nas(|d: &mut DicInputs| {
                let cfg = config::load();
                match lark::get_chat_members(&cfg, &d.string(1)) {
                    Ok(s) => Ok(Value::Str(s)),
                    Err(e) => Err(err(e)),
                }
            }),
        ),
    );

    m
}

/// 注册全部飞书词库函数：逐条注册到进程级函数表（全局可用），并向引擎登记 `FeiShu` 引入组
/// （使 `$引入 @FeiShu$` 生效）。
pub fn register(ctx: &PluginContext) {
    let funcs = build();
    for (name, f) in &funcs {
        let inner = f.f.clone();
        ctx.register_dic_func(name, f.l, f.unlimited, move |d| inner(d));
    }
    let map: HashMap<String, NasFunc> = funcs.into_iter().map(|(k, v)| (k, v.into_nas())).collect();
    nebula_engine::imports::register_bot_funcs("FeiShu", map);
}
