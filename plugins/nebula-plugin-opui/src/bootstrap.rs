use std::path::Path;

/// 确保启动词库 <应用目录>/start.n 存在（缺少时从内嵌模板写入）。
pub fn ensure_start_dic_once() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let app = app_dir();
        crate::assets::release("dic/system/start.n", &join_path(&app, "start.n"));
    });
}

/// 确保初始化文件齐备。
pub fn ensure_assets_once() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let cwd = app_dir();

        for name in ["router.n", "terminal.n", "config.yaml"] {
            crate::assets::release(
                &format!("dic/system/{}", name),
                &join_path(&join_path(&cwd, "private/system"), name),
            );
        }
        crate::filelock::ensure_defaults();

        crate::assets::release(
            "dic/websocket/server.n",
            &join_path(&join_path(&cwd, "private/websocket"), "server.n"),
        );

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

/// 关闭全部已创建的服务器（在插件 stop 阶段调用）。
pub fn shutdown() {
    for s in nebula_engine::httpd::all() {
        if s.is_running() {
            s.close();
        }
    }
}

/// 应用目录：统一走引擎的 [nebula_engine::layout::app_dir]（宿主下发 / $set_cwd$ 冻结…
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
