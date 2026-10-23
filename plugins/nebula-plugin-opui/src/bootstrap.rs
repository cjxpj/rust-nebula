//! 启动词库引导。
//!
//! 服务器族内置函数（`创建服务器` / `创建WS`）由引擎 `nebula_engine::builtins::server` 注册；
//! 面板 / 穿透能力（`opui.核心服务器` / `opui.设置Ngrok`）本插件经「插件变量」通道暴露，
//! 词库侧直接 `$插件变量 opui.…$` 调用。本模块只负责**启动编排**：
//!   - 释放启动所需的内嵌模板（本插件 `assets/`）；
//!   - 运行启动词库 `start.n`（经 `$create_server$ + $服务器.启动$` 拉起监听）。
//!
//! 面板服务器完全由启动词库 `start.n` 决定（`$create_server$` 的端口即面板端口），
//! 本模块不再额外兜底拉起默认端口，避免多出一台与词库无关的服务器。

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use nebula_engine::httpd;
use nebula_engine::runner::dic_run;
use nebula_engine::value::{global_var, set_thread_var_raw, Value};
use nebula_engine::{ApiRequest, NebulaDic, PluginContext};

/// 启动引导：释放内嵌的启动文件、运行启动词库 `start.n`。
pub fn run(ctx: &PluginContext) {
    // 0) 生成本次启动的管理面板快捷登录码：bcrypt 哈希由 `opui` 写入全局数据库
    //    `opui_auth` 表，明文同步到引擎侧；须在运行启动词库之前完成，
    //    `start.n` 打印的 `%webui%` 才能带上 `?key=` 直接登录。
    ensure_panel_quick_token(ctx);

    // 0b) 首次启动生成管理面板初始登录密码，并写入线程变量
    //     （写入线程变量 `_管理面板初始密码_`），
    //     供 `start.n` 的 `%?__管理面板初始密码__%` 打印初始密码。
    ensure_panel_initial_password(ctx);

    // 1) 启动词库 `<应用目录>/start.n`（此时尚未 `$set_cwd$`，位于程序/应用目录）。
    ensure_start_dic_once();

    // 2) 运行启动词库 `start.n`（触发词 main）。
    //    注意顺序：其中的 `[f]初始化` 会 `$设置工作目录 NebulaData$` 切换进程工作目录，
    //    之后「数据目录」才是用户的根。
    let app = app_dir();
    run_start_dic(&app);

    // 3) 数据目录确定后再铺初始文件（在 `$设置核心服务器$` 之后执行）。
    //    若提前铺，文件会落在切换前的旧目录，导致控制面板「文件管理」看不到。
    ensure_assets_once();
}

/// 关闭全部已创建的服务器（在插件 `stop` 阶段调用）。
pub fn shutdown() {
    for s in httpd::all() {
        if s.is_running() {
            s.close();
        }
    }
}

/// 调用 `opui` 注册的内部 API，返回响应体（未注册时返回 `None`）。
fn call_opui_api(ctx: &PluginContext, type_name: &str) -> Option<serde_json::Value> {
    let reg = ctx.opui_registry();
    let Some(handler) = reg.get(type_name) else {
        nebula_engine::log_plugin("opui", &format!("未找到 {}（跳过）", type_name));
        return None;
    };
    let req = ApiRequest {
        type_name: type_name.to_string(),
        data: serde_json::json!({}),
        remote_addr: String::new(),
        headers: HashMap::new(),
    };
    Some(handler(&req).body)
}

/// 启动时刷新管理面板快捷登录码：哈希存入全局数据库 `opui_auth`（由 `opui` 负责），
/// 明文同步到引擎侧供 WebUI 链接拼 `?key=`。
fn ensure_panel_quick_token(ctx: &PluginContext) {
    let Some(body) = call_opui_api(ctx, "ensure_opui_quick_init") else {
        return;
    };
    let ok = body
        .get("token")
        .and_then(|v| v.as_str())
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    if ok {
        nebula_engine::log_plugin(
            "opui",
            "已生成本次启动的管理面板快捷登录码（bcrypt 哈希存入全局数据库 opui_auth）",
        );
    } else {
        nebula_engine::log_plugin(
            "opui",
            &format!("ensure_opui_quick_init 返回异常：{}", body),
        );
    }
}

/// 生成快捷登录码之后、运行启动词库之前：确保管理面板存在初始登录密码，
/// 并把新生成的初始密码写入线程变量 `_管理面板初始密码_`。
/// 面板鉴权存储由 `opui` 负责，这里通过其注册的内部 API `ensure_opui_init` 调用。
fn ensure_panel_initial_password(ctx: &PluginContext) {
    let Some(body) = call_opui_api(ctx, "ensure_opui_init") else {
        return;
    };
    if let Some(pwd) = body.get("password").and_then(|v| v.as_str()) {
        if !pwd.is_empty() {
            set_thread_var_raw("_管理面板初始密码_", Value::Str(pwd.to_string()));
            nebula_engine::log_plugin(
                "opui",
                &format!(
                    "已生成管理面板初始登录密码（写入线程变量 _管理面板初始密码_，长度 {}）",
                    pwd.len()
                ),
            );
        } else {
            nebula_engine::log_plugin("opui", "管理面板登录密码已存在，跳过初始化");
        }
    } else {
        nebula_engine::log_plugin("opui", &format!("ensure_opui_init 返回异常：{}", body));
    }
}

/// 确保启动词库 `<应用目录>/start.n` 存在（缺少时从内嵌模板写入）。
/// 这一步必须发生在 `$set_cwd$`（chdir）之前。
fn ensure_start_dic_once() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let app = app_dir();
        crate::assets::release("dic/system/start.n", &join_path(&app, "start.n"));
    });
}

/// 确保初始化文件齐备。
/// **必须在启动词库 `start.n` 之后调用**：此时工作目录已切换到数据目录。
/// 幂等且仅执行一次（首次会运行一次全部检查）。
fn ensure_assets_once() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let cwd = app_dir();

        // 2) private/system/{router.n, terminal.n, config.yaml}
        //    `router.n` / `terminal.n` / `config.yaml` 均未标注资源版本 → 「缺失才释放」，保留用户自定义。
        for name in ["router.n", "terminal.n", "config.yaml"] {
            crate::assets::release(
                &format!("dic/system/{}", name),
                &join_path(&join_path(&cwd, "private/system"), name),
            );
        }
        // 2b) 文件锁：首次启动给 `system/config.yaml` 写入默认锁定项（未设锁密码时用面板密码）。
        crate::filelock::ensure_defaults();

        // 3) private/websocket/server.n（标注了 `//@资源版本` → 按版本更新，避免旧「.* 兜底」版残留）
        crate::assets::release(
            "dic/websocket/server.n",
            &join_path(&join_path(&cwd, "private/websocket"), "server.n"),
        );

        // 4) public/：目录整体缺失时初始化整套。
        if !Path::new(&join_path(&cwd, "public")).is_dir() {
            for name in ["index.wn", "favicon.ico", "api.n", "404.wn"] {
                crate::assets::release(
                    &format!("dic/public/{}", name),
                    &join_path(&join_path(&cwd, "public"), name),
                );
            }
        }
    });
}

/// 执行启动词库 `start.n`（触发词 `main`），输出写入日志。
fn run_start_dic(cwd: &str) {
    let start_path = join_path(cwd, "start.n");
    let Ok(dic) = NebulaDic::from_file(&start_path) else {
        nebula_engine::log_plugin("opui", &format!("启动词库不存在：{}", start_path));
        return;
    };
    // 注入版本与终端词库路径。
    global_var().set_raw("版本", Value::Str(nebula_engine::VERSION.to_string()));
    set_thread_var_raw(
        "_终端词库路径_",
        Value::Str("private/system/terminal.n".to_string()),
    );
    let out = dic_run(&dic, "main");
    if !out.trim().is_empty() {
        nebula_engine::log_plugin("opui", out.trim_end());
    }
}

// ===================== 辅助 =====================

/// 应用目录：统一走引擎的 [`nebula_engine::layout::app_dir`]（宿主下发 / `$set_cwd$` 冻结，
/// 规范化绝对路径）。启动词库 `start.n` 在 `$set_cwd$` **之前**加载，故此时取到的仍是程序/应用目录。
fn app_dir() -> String {
    nebula_engine::layout::app_dir()
}

fn join_path(base: &str, rel: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches(['/', '\\']),
        rel.trim_start_matches(['/', '\\'])
    )
}
