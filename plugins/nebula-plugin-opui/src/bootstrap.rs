//! 启动资源释放（由 opui 插件在 `init` / `start` 两个阶段调用）。
//!
//! 启动编排（快捷登录码 / 初始密码 / 运行 `start.n`）已上移到引擎 `Engine::bootstrap`，
//! 这样 opui 外置为动态插件后，引擎仍能独立完成启动。
//!
//! 本模块只负责本插件自己的内嵌资源：
//!   - `init`：释放 `<应用目录>/start.n`（必须发生在 `$设置工作目录$` 之前）；
//!   - `start`：数据目录确定后铺 `private/system/*`、`private/websocket/*`、`public/*`。

use std::path::Path;

/// 确保启动词库 `<应用目录>/start.n` 存在（缺少时从内嵌模板写入）。
/// 这一步必须发生在 `$set_cwd$`（chdir）之前。
pub fn ensure_start_dic_once() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let app = app_dir();
        crate::assets::release("dic/system/start.n", &join_path(&app, "start.n"));
    });
}

/// 确保初始化文件齐备。
/// **必须在启动词库 `start.n` 之后调用**：此时工作目录已切换到数据目录。
/// 幂等且仅执行一次（首次会运行一次全部检查）。
pub fn ensure_assets_once() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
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

/// 关闭全部已创建的服务器（在插件 `stop` 阶段调用）。
pub fn shutdown() {
    for s in nebula_engine::httpd::all() {
        if s.is_running() {
            s.close();
        }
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
