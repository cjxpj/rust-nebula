//! 云工具独立插件（自 `nebula-plugin-opui-server` 的 `net.rs` 拆出）。
//!
//! 云工具**服务端**（账号库/会话/商城/图床/审核）与
//! 控制面板「云工具」**客户端代理** API。
//!
//!   - `server`：内置云工具服务端（全局数据库 + WS 协议 + 图床 HTTP）。
//!   - `client`：面板 → 后端 → NebulaCloudTool 的代理（WS 客户端 + 云函数注入）。
//!   - 本模块：配置读写、白名单、插件装配。
//!
//! 菜单：`云工具`（顶级）与 `云工具服务端`（`basic` 分组，分组由 opui-server 声明）。

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};

use nebula_engine::{ApiRequest, ApiResponse, MenuItem, Plugin, PluginContext, PluginMeta, Result};

/// 插件自带的静态资源树（`assets/`）：其中 `lib/**` 会在启动时预编译并自动并入任何词库。
static ASSETS: include_dir::Dir<'static> = include_dir::include_dir!("$CARGO_MANIFEST_DIR/assets");

pub mod client;
pub mod server;

// ===================== 公共工具（对齐 opui-server/src/common.rs） =====================

/// 注册一组控制面板 API 类型（多个别名共用一个处理函数）。
pub(crate) fn reg(
    ctx: &PluginContext,
    types: &[&str],
    f: impl Fn(&ApiRequest) -> ApiResponse + Send + Sync + 'static,
) {
    ctx.register_opui_api(types, std::sync::Arc::new(f));
}

/// 成功响应（`{"status":"ok", ...}`）。
pub(crate) fn ok(data: Value) -> ApiResponse {
    let mut obj = serde_json::Map::new();
    obj.insert("status".to_string(), json!("ok"));
    if let Value::Object(m) = data {
        for (k, v) in m {
            obj.insert(k, v);
        }
    } else if !data.is_null() {
        obj.insert("data".to_string(), data);
    }
    ApiResponse::ok(Value::Object(obj))
}

/// 失败响应（`{"status":"error","error":"..."}`）。
pub(crate) fn err(msg: impl Into<String>) -> ApiResponse {
    ApiResponse::ok(json!({ "status": "error", "error": msg.into() }))
}

pub(crate) fn s(req: &ApiRequest, key: &str) -> String {
    req.data
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub(crate) fn i(req: &ApiRequest, key: &str) -> i64 {
    req.data.get(key).and_then(|v| v.as_i64()).unwrap_or(0)
}

pub(crate) fn b(req: &ApiRequest, key: &str) -> bool {
    req.data.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

// ===================== 配置（private/system/config.yaml） =====================
//
// 配置视为「节 → 键 → 值」的扁平 YAML。为不破坏文件其它节/键，
// 这里采用「按行定位节 + 替换/追加键行」的就地更新（与 opui-server 实现一致）。

const CONFIG_PATH: &str = "private/system/config.yaml";

/// 应用数据目录：统一走引擎的 [`nebula_engine::layout::app_dir`]（宿主下发 / `$设置工作目录$` 冻结，
/// 规范化绝对路径），不随工作目录漂移。
fn app_dir() -> PathBuf {
    nebula_engine::layout::app_dir_path()
}

fn config_file() -> PathBuf {
    app_dir().join(CONFIG_PATH)
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        let inner = &s[1..s.len() - 1];
        return inner.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    s.to_string()
}

fn yaml_value(v: &str) -> String {
    let needs = v.is_empty()
        || v.trim() != v
        || v.contains(": ")
        || v.starts_with('#')
        || v.contains(" #")
        || v.starts_with('"')
        || v.starts_with('\'')
        || v.starts_with('[')
        || v.starts_with('{')
        || v.starts_with('-')
        || v.starts_with('@');
    if needs {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

/// 读取指定节的键值；不存在返回 `None`。
fn cfg_get(section: &str, key: &str) -> Option<String> {
    let text = fs::read_to_string(config_file()).ok()?;
    let sec_header = format!("{}:", section);
    let mut in_section = false;
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if indent == 0 {
            in_section = trimmed.trim_end() == sec_header;
            continue;
        }
        if in_section {
            if let Some(colon) = trimmed.find(':') {
                if trimmed[..colon].trim() == key {
                    return Some(unquote(&trimmed[colon + 1..]));
                }
            }
        }
    }
    None
}

pub(crate) fn cfg_get_str(section: &str, key: &str) -> String {
    cfg_get(section, key).unwrap_or_default()
}

pub(crate) fn cfg_get_bool(section: &str, key: &str, default: bool) -> bool {
    match cfg_get(section, key) {
        Some(v) => {
            let lv = v.trim().to_lowercase();
            matches!(lv.as_str(), "true" | "1" | "yes" | "on")
        }
        None => default,
    }
}

pub(crate) fn cfg_get_int(section: &str, key: &str, default: i64) -> i64 {
    cfg_get(section, key)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

/// 写入指定节的键值（就地更新，保留文件其它内容）。
pub(crate) fn cfg_set(section: &str, key: &str, value: &str) -> std::result::Result<(), String> {
    let path = config_file();
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let sec_header = format!("{}:", section);
    let kv_line = format!("  {}: {}", key, yaml_value(value));

    let sec_start = lines.iter().position(|l| l.trim_end() == sec_header);
    match sec_start {
        Some(start) => {
            // 节体结束：下一个缩进为 0 的非空行
            let mut sec_end = lines.len();
            for idx in (start + 1)..lines.len() {
                let l = &lines[idx];
                if l.trim().is_empty() {
                    continue;
                }
                if l.len() - l.trim_start().len() == 0 {
                    sec_end = idx;
                    break;
                }
            }
            let mut found = false;
            for idx in (start + 1)..sec_end {
                let t = lines[idx].trim_start();
                if let Some(colon) = t.find(':') {
                    if t[..colon].trim() == key {
                        lines[idx] = kv_line.clone();
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                lines.insert(sec_end, kv_line);
            }
        }
        None => {
            while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(sec_header);
            lines.push(kv_line);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&path, out).map_err(|e| e.to_string())
}

pub(crate) fn ok_status() -> ApiResponse {
    ok(json!({}))
}

/// 按分隔符拆分白名单字符串（逗号/分号/换行/空格/制表符）。
pub(crate) fn split_whitelist(s: &str) -> Vec<String> {
    s.split(|c: char| matches!(c, ',' | ';' | '\n' | '\r' | ' ' | '\t'))
        .map(|x| x.trim())
        .filter(|x| !x.is_empty())
        .map(|x| x.to_string())
        .collect()
}

// ===================== 云工具服务端配置 API =====================

fn cts_get(_req: &ApiRequest) -> ApiResponse {
    let addr = {
        let v = cfg_get_str("云工具服务端", "访问路径");
        if v.trim().is_empty() {
            "cloudtool".to_string()
        } else {
            v
        }
    };
    let dic_dir = {
        let v = cfg_get_str("云工具服务端", "词库目录");
        if v.trim().is_empty() {
            "cloudtool".to_string()
        } else {
            v
        }
    };
    ApiResponse::ok(json!({
        "open": cfg_get_bool("云工具服务端", "启用", false),
        "addr": addr,
        "allow_register": cfg_get_bool("云工具服务端", "任意账号注册", true),
        "dic_dir": dic_dir,
        "logout_sec": cfg_get_int("云工具服务端", "断开注销时长", 30),
        "debug": cfg_get_bool("云工具服务端", "调试", false),
        "shop_open": cfg_get_bool("云工具服务端", "词库商城", false),
        "image_host": cfg_get_bool("云工具服务端", "图床", false),
        "shop_review": cfg_get_bool("云工具服务端", "词库审核", true),
        "image_review": cfg_get_bool("云工具服务端", "图床审核", true),
    }))
}

fn cts_save(req: &ApiRequest) -> ApiResponse {
    let open = b(req, "open");
    let mut addr = s(req, "addr").trim().to_string();
    addr = addr.trim_start_matches('/').to_string();
    if addr.is_empty() {
        addr = "cloudtool".to_string();
    }
    let mut dic_dir = s(req, "dic_dir").trim().to_string();
    if dic_dir.is_empty() {
        dic_dir = "cloudtool".to_string();
    }
    let allow_register = b(req, "allow_register");
    let mut logout_sec = i(req, "logout_sec");
    if logout_sec < 0 {
        logout_sec = 0;
    }
    let debug = b(req, "debug");
    let shop_open = b(req, "shop_open");
    let image_host = b(req, "image_host");
    let shop_review = b(req, "shop_review");
    let image_review = b(req, "image_review");

    let writes: [(&str, String); 10] = [
        ("启用", if open { "true".into() } else { "false".into() }),
        ("访问路径", addr),
        (
            "任意账号注册",
            if allow_register {
                "true".into()
            } else {
                "false".into()
            },
        ),
        ("词库目录", dic_dir),
        ("断开注销时长", logout_sec.to_string()),
        ("调试", if debug { "true".into() } else { "false".into() }),
        (
            "词库商城",
            if shop_open {
                "true".into()
            } else {
                "false".into()
            },
        ),
        (
            "图床",
            if image_host {
                "true".into()
            } else {
                "false".into()
            },
        ),
        (
            "词库审核",
            if shop_review {
                "true".into()
            } else {
                "false".into()
            },
        ),
        (
            "图床审核",
            if image_review {
                "true".into()
            } else {
                "false".into()
            },
        ),
    ];
    for (k, v) in writes.iter() {
        if let Err(e) = cfg_set("云工具服务端", k, v) {
            return err(format!("保存失败: {}", e));
        }
    }
    // 立即生效：更新路由并（重新）初始化服务端。
    server::register_routes();
    server::start();
    server::notify_toggle(open);
    ok_status()
}

// ===================== 注册 =====================

fn register_apis(ctx: &PluginContext) {
    // --- 云工具服务端：配置 ---
    reg(ctx, &["get_cloudtool_server"], cts_get);
    reg(ctx, &["save_cloudtool_server"], cts_save);

    // --- 云工具服务端：账号 / 资源 / 审核 / 白名单 ---
    reg(ctx, &["reload_cloudtool_dic"], server::api_reload_dic);
    reg(ctx, &["get_cloudtool_accounts"], server::api_list_accounts);
    reg(
        ctx,
        &["disconnect_cloudtool_account"],
        server::api_disconnect_account,
    );
    reg(
        ctx,
        &["delete_cloudtool_account"],
        server::api_delete_account,
    );
    reg(
        ctx,
        &["rename_cloudtool_account"],
        server::api_rename_account,
    );
    reg(
        ctx,
        &["reset_cloudtool_password"],
        server::api_reset_password,
    );
    reg(ctx, &["set_cloudtool_balance"], server::api_set_balance);
    reg(ctx, &["set_cloudtool_reviewer"], server::api_set_reviewer);
    reg(
        ctx,
        &["clear_cloudtool_accounts"],
        server::api_clear_accounts,
    );
    reg(ctx, &["cloud_list_resources"], server::api_list_resources);
    reg(ctx, &["cloud_review_resource"], server::api_review_resource);
    reg(
        ctx,
        &["cloud_resource_content"],
        server::api_resource_content,
    );
    reg(
        ctx,
        &["get_cloudtool_whitelist"],
        server::api_list_whitelist,
    );
    reg(ctx, &["add_cloudtool_whitelist"], server::api_add_whitelist);
    reg(
        ctx,
        &["remove_cloudtool_whitelist"],
        server::api_remove_whitelist,
    );

    // --- 云工具：客户端代理 ---
    reg(ctx, &["get_cloud_tool"], client::api_get);
    reg(ctx, &["save_cloud_tool"], client::api_save);
    reg(ctx, &["get_cloud_funcs"], client::api_get_funcs);
    reg(ctx, &["cloud_account_info"], client::api_account_info);
    reg(ctx, &["cloud_connect"], client::api_connect);
    reg(ctx, &["cloud_resume"], client::api_resume);
    reg(ctx, &["cloud_disconnect"], client::api_disconnect);
    reg(
        ctx,
        &["cloud_cancel_reconnect"],
        client::api_cancel_reconnect,
    );
    reg(ctx, &["cloud_exec"], client::api_exec);
    reg(ctx, &["cloud_shop_list"], client::api_shop_list);
    reg(ctx, &["cloud_review_list"], client::api_review_list);
    reg(ctx, &["cloud_review_action"], client::api_review_action);
    reg(ctx, &["cloud_shop_buy"], client::api_shop_buy);
    reg(ctx, &["cloud_shop_download"], client::api_shop_download);
    reg(ctx, &["cloud_shop_publish"], client::api_shop_publish);
    reg(ctx, &["cloud_image_upload"], client::api_image_upload);
    reg(ctx, &["cloud_change_password"], client::api_change_password);
    reg(ctx, &["cloud_change_username"], client::api_change_username);
    reg(
        ctx,
        &["cloud_set_offline_notify"],
        client::api_set_offline_notify,
    );
    reg(ctx, &["cloud_set_max_devices"], client::api_set_max_devices);
    reg(ctx, &["cloud_bind_email"], client::api_bind_email);
    reg(ctx, &["cloud_confirm_email"], client::api_confirm_email);
    reg(ctx, &["cloud_delete_account"], client::api_delete_account);
    reg(ctx, &["cloud_logout"], client::api_logout);
}

// ===================== 插件 =====================

/// 云工具左侧导航菜单项（`云工具服务端` 归入 opui-server 声明的 `basic` 分组）。
const MENU_ITEMS: &[MenuItem] = &[
    MenuItem::new("cloud-tool", "云工具", "Cloudy", "", 25, ""),
    MenuItem::new("basic-cloudtool-server", "云工具服务端", "", "basic", 6, ""),
];

/// 云工具插件（客户端代理 + 服务端）。
pub struct CloudToolPlugin;

impl CloudToolPlugin {
    pub fn new() -> Self {
        CloudToolPlugin
    }
}

impl Default for CloudToolPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CloudToolPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta::new(
            "cloudtool",
            "0.1.0",
            "云工具（控制面板客户端代理 + 云工具服务端）",
        )
    }

    fn dependencies(&self) -> &[&'static str] {
        // 依赖 opui（控制面板 API 注册表 / 前端基座）。
        &["opui"]
    }

    fn menu_items(&self) -> &[MenuItem] {
        MENU_ITEMS
    }

    fn init(&self, ctx: &PluginContext) -> Result<()> {
        // 插件库（`assets/lib/**`）：启动时预编译好，之后编译的任何词库直接并入（无需 `$引入`）。
        nebula_engine::imports::register_plugin_lib(self.meta().name, &ASSETS);
        // 词库入口（`assets/src/main.n`）：启动时执行一次（`lib/` 放可调用的库，`src/` 放要跑的词库）。
        nebula_engine::imports::run_plugin_src(self.meta().name, &ASSETS);
        register_apis(ctx);
        // 词库侧运行期数据经引擎「插件变量」通道暴露（词库侧由 `assets/lib/云工具.n` 的类封装）。
        register_dic_values();
        // 注入「云工具是否已连接」探测函数（引擎的 `云工具状态` 用）。
        nebula_engine::builtins::net::set_cloud_tool_connected(client::is_connected);
        // 按当前配置注册云工具服务端路由（WS + 图床）。
        server::register_routes();
        Ok(())
    }

    fn start(&self, ctx: &PluginContext) -> Result<()> {
        // 工作目录已在 opui bootstrap（start.n）确定，此处启动服务端并恢复客户端连接。
        server::start();
        client::start();
        ctx.log("cloudtool", "云工具插件已加载（客户端代理 + 服务端）");
        Ok(())
    }

    fn stop(&self, _ctx: &PluginContext) -> Result<()> {
        client::shutdown();
        Ok(())
    }
}

/// 登记词库侧「插件变量」键（词库侧由 `assets/lib/云工具.n` 的类封装）。
///
/// 云函数本身已按各自函数名直接注入词库，可直接 `$函数名 参数…$` 调用，无需经通道。
fn register_dic_values() {
    use nebula_engine::funcs::register_value;
    use std::sync::Arc;

    register_value(
        "cloudtool.已连接",
        Arc::new(|_d, _a| {
            Ok(nebula_engine::Value::Str(
                if client::is_connected() {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            ))
        }),
    );
    register_value(
        "cloudtool.账号",
        Arc::new(|_d, _a| Ok(nebula_engine::Value::Str(client::account()))),
    );
    register_value(
        "cloudtool.函数列表",
        Arc::new(|_d, _a| {
            Ok(nebula_engine::Value::Str(
                serde_json::to_string(&client::injected_names())
                    .unwrap_or_else(|_| "[]".to_string()),
            ))
        }),
    );
}
