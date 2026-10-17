//! 引擎宿主：插件列表的持有者与启动编排。
//!
//! 宿主 `main` 依赖本库，构造 `Engine` 并 `add_plugin` 若干插件，随后调用 `run()`：
//! 按插件列表顺序遍历 —— 先 `init`（注册字典函数 / 控制面板 API / HTTP 路由），再 `start`。

use std::sync::Arc;

use crate::error::Result;
use crate::plugin::{
    ApiHandler, HttpHandler, MenuGroup, MenuItem, OpuiRegistry, Plugin, PluginContext, PluginInfo,
    PluginMeta, PluginRegistry, RouteRegistry,
};

/// 引擎运行配置。
#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    /// 数据目录（`NebulaData`）。
    pub data_dir: String,
    /// 日志目录。
    pub log_dir: String,
    /// 调试开关。
    pub debug: bool,
}

/// 引擎对外暴露给插件的注册环境（与插件列表分离，便于借用检查）。
pub struct PluginEnv {
    pub config: EngineConfig,
    pub opui: Arc<OpuiRegistry>,
    pub http: Arc<RouteRegistry>,
    /// 插件注册表（已加载插件 + 菜单贡献），启动时填充。
    pub plugins: Arc<PluginRegistry>,
}

impl PluginEnv {
    pub fn new(config: EngineConfig) -> PluginEnv {
        PluginEnv {
            config,
            opui: Arc::new(OpuiRegistry::default()),
            // 路由表为进程级全局：引擎内置的 `创建服务器` 与插件注册的路由共用同一张表。
            http: crate::httpd::routes(),
            plugins: Arc::new(PluginRegistry::default()),
        }
    }
}

/// 引擎：持有插件列表，负责按列表遍历启动。
pub struct Engine {
    env: PluginEnv,
    plugins: Vec<Box<dyn Plugin>>,
    started: bool,
}

impl Engine {
    /// 新建引擎并注册内置字典函数。
    pub fn new(config: EngineConfig) -> Engine {
        crate::init();
        Engine {
            env: PluginEnv::new(config),
            plugins: Vec::new(),
            started: false,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.env.config
    }

    pub fn opui(&self) -> &Arc<OpuiRegistry> {
        &self.env.opui
    }

    pub fn http(&self) -> &Arc<RouteRegistry> {
        &self.env.http
    }

    /// 追加一个插件（保持列表顺序）。
    pub fn add_plugin(&mut self, plugin: Box<dyn Plugin>) {
        self.plugins.push(plugin);
    }

    /// 已注册插件的元信息。
    pub fn plugin_metas(&self) -> Vec<PluginMeta> {
        self.plugins.iter().map(|p| p.meta()).collect()
    }

    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }

    /// 按插件列表顺序遍历启动：先全部 `init`，再全部 `start`。
    pub fn run(&mut self) -> Result<()> {
        // 0) 释放引擎自带库（`assets/lib/*.n`）到应用数据目录的 `lib/`（与私有目录同级，仅缺失时写入），
        //    并按其磁盘内容登记 / 覆盖为自动引入库 —— 库以 `<数据目录>/lib/**` 为准，用户可查看与修改。
        //    数据目录为宿主下发的绝对路径，不随启动词库 `$设置工作目录$` 变化。
        let base = if self.env.config.data_dir.trim().is_empty() {
            std::path::PathBuf::from(crate::layout::app_dir())
        } else {
            std::path::PathBuf::from(self.env.config.data_dir.trim())
        };
        // 宿主下发的数据目录即「应用数据目录」：宿主未用 `NEBULA_APP_DIR` 下发时，这里提前冻结一次，
        // 让启动词库在 `$设置工作目录$` **之前**编译时就能按数据目录解析 `$引入` / 库目录
        // （否则它会按程序目录解析，而库种子释放到数据目录，两边对不上）。
        if !self.env.config.data_dir.trim().is_empty() {
            crate::layout::freeze_app_dir(&base.to_string_lossy());
        }
        let lib_root = base.join(crate::layout::LIB_DIR_NAME);
        let released = crate::release_builtin_lib(&base);
        if released > 0 {
            log_line(&format!("[库] 已释放内嵌库到 {}", lib_root.display()));
        }
        if let Err(e) = crate::imports::add_auto_import_dir(&lib_root, "lib") {
            log_line(&format!("[库] 自动引入库登记失败：{}", e));
        }
        let ctx = PluginContext { env: &self.env };
        // 1) 加载原生扩展（private/plugins 下的 .dll/.so 与含 plugin.json 的 IPC 目录），并注册其字典函数。
        let plugins_dir = if self.env.config.data_dir.is_empty() {
            "private/plugins".to_string()
        } else {
            format!(
                "{}/private/plugins",
                self.env.config.data_dir.trim_end_matches(['/', '\\'])
            )
        };
        match crate::extloader::init_all(&plugins_dir) {
            Ok(()) => {
                let n = crate::extloader::list_loaded().len();
                if n > 0 {
                    log_line(&format!("[扩展] 已加载 {} 个原生扩展", n));
                }
            }
            Err(e) => log_line(&format!("[扩展] 初始化失败：{}", e)),
        }
        // 2) 解析插件依赖：拓扑排序（被依赖者先执行），缺失依赖或成环直接报错。
        let order = resolve_plugin_order(&self.plugins)?;
        // 填充插件注册表（供插件在 init/start 中读取，前端据此渲染左侧菜单）。
        self.env.plugins.set_plugins(
            order
                .iter()
                .map(|&i| {
                    let m = self.plugins[i].meta();
                    PluginInfo {
                        name: m.name.to_string(),
                        version: m.version.to_string(),
                        description: m.description.to_string(),
                        dependencies: self.plugins[i]
                            .dependencies()
                            .iter()
                            .map(|s| s.to_string())
                            .collect(),
                    }
                })
                .collect(),
        );
        let mut groups: Vec<MenuGroup> = Vec::new();
        let mut seen_groups = std::collections::HashSet::new();
        let mut items: Vec<MenuItem> = Vec::new();
        for &i in &order {
            for g in self.plugins[i].menu_groups() {
                if seen_groups.insert(g.id) {
                    groups.push(*g);
                }
            }
            items.extend_from_slice(self.plugins[i].menu_items());
        }
        self.env.plugins.set_menus(groups, items);

        log_line(&format!(
            "[插件] 依赖解析完成，启动顺序：{}",
            order
                .iter()
                .map(|&i| self.plugins[i].meta().name)
                .collect::<Vec<_>>()
                .join(" → ")
        ));

        // 3) 初始化：注册字典函数 / 控制面板 API / HTTP 路由。
        for &i in &order {
            let p = &self.plugins[i];
            let meta = p.meta();
            log_line(&format!("[插件] 初始化 {} v{}", meta.name, meta.version));
            p.init(&ctx)?;
        }
        // 4) 启动：监听端口 / 建立连接等。
        for &i in &order {
            let p = &self.plugins[i];
            let meta = p.meta();
            log_line(&format!("[插件] 启动 {} v{}", meta.name, meta.version));
            p.start(&ctx)?;
        }
        self.started = true;
        Ok(())
    }

    /// 逆序停止全部插件。
    pub fn stop(&mut self) -> Result<()> {
        if !self.started {
            return Ok(());
        }
        let ctx = PluginContext { env: &self.env };
        for p in self.plugins.iter().rev() {
            let meta = p.meta();
            log_line(&format!("[插件] 停止 {}", meta.name));
            p.stop(&ctx)?;
        }
        self.started = false;
        // 关闭全部原生扩展。
        crate::extloader::close_all();
        Ok(())
    }

    /// 控制面板 API 分派。
    pub fn dispatch_opui(&self, req: &crate::plugin::ApiRequest) -> crate::plugin::ApiResponse {
        match self.env.opui.get(&req.type_name) {
            Some(h) => h(req),
            None => crate::plugin::ApiResponse::error(400, "invalid type"),
        }
    }

    /// HTTP 路由分派。
    pub fn dispatch_http(&self, req: &crate::plugin::HttpRequest) -> crate::plugin::HttpResponse {
        match self.env.http.find(&req.method, &req.path) {
            Some(h) => h(req),
            None => crate::plugin::HttpResponse::not_found(),
        }
    }
}

impl PluginContext<'_> {
    /// 注册字典函数。`l` 为最多参数个数，`unlimited` 为无上限开关。
    pub fn register_dic_func(
        &self,
        name: &str,
        l: u32,
        unlimited: bool,
        f: impl Fn(&mut crate::inputs::DicInputs) -> Result<crate::value::Value> + Send + Sync + 'static,
    ) {
        crate::funcs::register(name, l, unlimited, f);
    }

    /// 注册控制面板 API。
    pub fn register_opui_api(&self, types: &[&str], handler: ApiHandler) {
        self.env.opui.register(types, handler);
    }

    /// 注册 HTTP 路由。
    pub fn register_route(&self, method: &str, path: &str, handler: HttpHandler) {
        self.env.http.register(method, path, handler);
    }

    /// 注册 WebSocket 路由（HTTP 插件在收到升级请求时调用）。
    pub fn register_ws(&self, path: &str, handler: crate::plugin::WsHandler) {
        self.env.http.register_ws(path, handler);
    }

    /// 读取运行配置。
    pub fn config(&self) -> &EngineConfig {
        &self.env.config
    }

    /// 控制面板 API 注册表（供长驻插件在独立线程中分派）。
    pub fn opui_registry(&self) -> Arc<OpuiRegistry> {
        self.env.opui.clone()
    }

    /// HTTP 路由注册表（供长驻插件在独立线程中分派）。
    pub fn http_registry(&self) -> Arc<RouteRegistry> {
        self.env.http.clone()
    }

    /// 插件注册表（已加载插件 + 菜单贡献）。
    pub fn plugin_registry(&self) -> Arc<PluginRegistry> {
        self.env.plugins.clone()
    }

    /// 输出一条插件日志，统一格式 `[插件名] 信息`。
    pub fn log(&self, plugin: &str, msg: &str) {
        log_plugin(plugin, msg);
    }
}

/// 依据插件声明的依赖做稳定拓扑排序（Kahn 算法，同优先级保持原有列表顺序）。
///
/// - 缺失依赖（依赖的插件名不在列表中）→ 返回错误；
/// - 依赖成环 → 返回错误。
fn resolve_plugin_order(plugins: &[Box<dyn Plugin>]) -> Result<Vec<usize>> {
    use std::collections::{BTreeSet, HashMap};

    let n = plugins.len();
    let names: Vec<String> = plugins.iter().map(|p| p.meta().name.to_string()).collect();
    let index_of: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    // adj[dep] = 依赖它的插件下标集合；indeg[i] = i 的依赖数量。
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for (i, p) in plugins.iter().enumerate() {
        for dep in p.dependencies() {
            match index_of.get(dep) {
                Some(&d) => {
                    adj[d].push(i);
                    indeg[i] += 1;
                }
                None => {
                    return Err(crate::error::EngineError::new(format!(
                        "插件 {} 依赖的插件 {} 未加载",
                        names[i], dep
                    )));
                }
            }
        }
    }

    let mut ready: BTreeSet<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut order: Vec<usize> = Vec::with_capacity(n);
    while let Some(&i) = ready.iter().next() {
        ready.remove(&i);
        order.push(i);
        for &j in &adj[i] {
            indeg[j] -= 1;
            if indeg[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if order.len() != n {
        return Err(crate::error::EngineError::new(
            "插件依赖存在循环，无法确定启动顺序".to_string(),
        ));
    }
    Ok(order)
}

/// 插件统一日志入口：输出 `[插件名] 信息`（插件的全部打印都应经此函数）。
pub fn log_plugin(name: &str, msg: &str) {
    println!("[{}] {}", name, msg);
}

/// 插件统一错误入口：输出 `[插件名] 信息` 到 stderr。
pub fn log_plugin_err(name: &str, msg: &str) {
    eprintln!("[{}] {}", name, msg);
}

fn log_line(msg: &str) {
    println!("{}", msg);
}
