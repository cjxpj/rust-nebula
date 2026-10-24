//! 库的登记：菜单 / 路由 / 接口。
//!
//! **库** = `<应用数据目录>/pkg/<库名>/` 里的一组词库（`.n`），入口 `main.n`（缺失回退 `index.n`）。
//! 库**不自动加载**：词库侧写 `$引入 <库名>$` 才生效 —— 引擎在引入时执行库入口的 `[f]初始化`
//! （把库自己跑起来，如创建 WS / 读配置），并记录「已引入的库」
//! （[`nebula_engine::imports::imported_libs`]）。
//!
//! 本模块在启动后按这份记录，读库入口 `[函数]词库信息` 里的 菜单 / 路由 / 监听 完成登记：
//!   - `路由:` → 控制面板全局路由表（命中时执行该词库文件的触发词，输出即响应体）；
//!   - `监听:` → 事件订阅（游戏引擎式 `on` / `emit`：面板发事件，库监听执行，输出即结果）；
//!   - `菜单:` → 面板左侧导航（随 [`list_json`] 输出，与 Rust 插件的菜单同形）。
//!
//! 库目录内容由本插件内嵌的机器人库资产 `assets/pkg/<库名>/**` 在启动时按**版本号**释放而来
//! （见 [`crate::assets`]）。
//!
//! 与另外两者的分工：`lib/`（与 `private/` 同级）是**全局自动引入**的库；`private/dic_plugins/`
//! 已下线 —— 原来做成「词库插件」的东西统一改为「库 + `$引入 <库名>$`」。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nebula_engine::runner::NebulaDic;
use nebula_engine::value::PtrRef;
use nebula_engine::{HttpRequest, HttpResponse, Value};

use crate::meta::{self, Meta};

/// 库根目录：`<应用数据目录>/pkg`（与私有目录 `private/` 同级，**绝对路径**）。
///
/// 应用数据目录由 [`nebula_engine::layout::app_dir`] 给出：宿主下发或 `$set_cwd$` 冻结后的
/// **绝对路径**，故这里拼出的路径不受后续工作目录变化影响。
pub fn root() -> PathBuf {
    nebula_engine::layout::app_dir_path().join(nebula_engine::layout::PACKAGE_DIR_NAME)
}

/// 一个库（由「已引入的库」记录还原）。
#[derive(Debug, Clone)]
pub struct Lib {
    /// 库名（= 目录名 = `$引入 <库名>$` 里写的名字）。
    pub name: String,
    /// 库目录（**绝对路径**，可长期复用；库初始化时引擎也会注入为 `%库目录%`）。
    pub dir: PathBuf,
    /// 入口词库（`main.n`，缺失回退 `index.n`）。
    pub entry: PathBuf,
    pub meta: Meta,
}

/// **已引入的库**（按引入顺序）：库只有被 `$引入 <库名>$` 后才生效，引擎会记录；
/// 读不到 `[函数]词库信息` 的库跳过（仍可用，只是不登记菜单 / 路由 / 接口）。
pub fn imported() -> Vec<Lib> {
    let mut out: Vec<Lib> = Vec::new();
    for (name, entry) in nebula_engine::imports::imported_libs() {
        let entry_pb = PathBuf::from(&entry);
        let Some(dir) = entry_pb.parent().map(|d| d.to_path_buf()) else {
            continue;
        };
        let Some(meta) = meta::read(&dir) else {
            continue;
        };
        out.push(Lib {
            name,
            dir,
            entry: entry_pb,
            meta,
        });
    }
    out
}

/// 登记一个库：按入口 `词库信息` 登记 `路由`（全局路由表）与 `监听`（事件订阅）。
pub fn register_lib(dir: &std::path::Path) -> Result<(), String> {
    let meta = meta::read(dir).ok_or_else(|| {
        format!(
            "库缺少入口词库信息（main.n 的 [函数]词库信息）：{}",
            dir.display()
        )
    })?;
    for r in &meta.routes {
        register_route(dir, r);
    }
    for a in &meta.apis {
        register_api_listener(&a.type_name, dir, &a.file, &a.trigger);
    }
    Ok(())
}

/// 把一条路由登记到控制面板的全局路由表：命中请求时执行该词库文件的触发词，输出即响应体。
fn register_route(dir: &std::path::Path, r: &meta::Route) {
    let routes = nebula_engine::httpd::routes();
    routes.unregister(&r.method, &r.path);
    let dir = dir.to_path_buf();
    let file = r.file.clone();
    let trigger = r.trigger.clone();
    let args = r.args.clone();
    routes.register(
        &r.method,
        &r.path,
        std::sync::Arc::new(move |req: &HttpRequest| -> HttpResponse {
            dispatch(&dir, &file, &trigger, &args, req)
        }),
    );
}

/// 执行「路由词库」：请求上下文以全局变量注入（`%请求方法% / %请求路径% / %请求体% / %请求参数% / %请求头% / %远端地址%`），
/// 另注入该路由声明的附加参数（`键=值`，如 `节=QQ2`）。
///
/// 约定：触发词输出即响应体；输出以 `{` / `[` 开头视为 JSON，否则按纯文本。
pub(crate) fn dispatch(
    dir: &std::path::Path,
    file: &str,
    trigger: &str,
    args: &[(String, String)],
    req: &HttpRequest,
) -> HttpResponse {
    let path = dir.join(file);
    // 磁盘优先，缺失时回退内嵌库种子（内置库不落盘，见 `nebula_engine::imports::read_app_bytes`）。
    let Ok(dic) = NebulaDic::from_file(&path.to_string_lossy()) else {
        return HttpResponse::text(format!("词库文件缺失：{}", path.display()));
    };
    let g = &dic.val.root();
    g.set("请求方法", Value::Str(req.method.clone()));
    g.set("请求路径", Value::Str(req.path.clone()));
    g.set(
        "请求体",
        Value::Str(String::from_utf8_lossy(&req.body).into_owned()),
    );
    g.set("远端地址", Value::Str(req.remote_addr.clone()));
    g.set("请求参数", Value::Str(json_map(&req.query)));
    g.set("请求头", Value::Str(json_map(&req.headers)));
    for (k, v) in args {
        g.set(k, Value::Str(v.clone()));
    }
    let out = nebula_engine::dic_run(&dic, trigger);
    // 词库侧可经 `$响应状态 <码>$` 指定状态码（未设置按 200）；本链路不消费响应头，取走丢弃以免线程残留。
    let st = nebula_engine::httpd::take_response_status();
    let _ = nebula_engine::httpd::take_response_headers();
    let status = if st == 0 { 200 } else { st };
    let head = out.trim_start();
    if head.starts_with('{') || head.starts_with('[') {
        HttpResponse {
            status,
            content_type: "application/json; charset=utf-8".to_string(),
            body: out.into_bytes(),
        }
    } else {
        HttpResponse {
            status,
            content_type: "text/plain; charset=utf-8".to_string(),
            body: out.into_bytes(),
        }
    }
}

fn json_map(m: &std::collections::HashMap<String, String>) -> String {
    serde_json::to_string(m).unwrap_or_else(|_| "{}".to_string())
}

// ===================== 事件订阅（`监听` 声明，游戏引擎式 on / emit） =====================

/// 把**全部已引入的库**登记好：路由 + 事件监听 + 菜单（库只有在被 `$引入 <库名>$` 后才生效）。
///
/// 返回 `(成功数, 失败说明列表)`。应在启动词库执行之后调用（此时「已引入的库」已记录齐全）。
pub fn register_imported() -> (usize, Vec<String>) {
    let mut ok = 0usize;
    let mut errs: Vec<String> = Vec::new();
    for lib in imported() {
        match register_lib(&lib.dir) {
            Ok(()) => ok += 1,
            Err(e) => {
                let m = format!("{}：{}", lib.name, e);
                nebula_engine::log_plugin("dic-loader", &format!("库登记失败 {}", m));
                errs.push(m);
            }
        }
    }
    (ok, errs)
}

/// 为一个库事件注册监听器（`监听:` 声明）。
///
/// 内部把「词库文件 + 函数」构造成语言级指针后订阅：事件触发时走
/// [`nebula_engine::runner::ptr_run_event_vars`]，与 `$事.监听 事件 %指%$` 是同一条执行链路，
/// 因而复用指针的编译缓存（文件 mtime / 大小变化时自动重编译）。
/// 同时保留旧的错误回传（文件缺失 / 输出非法 JSON）与 `%接口类型%` / `%接口数据%` 兼容变量。
fn register_api_listener(type_name: &str, dir: &std::path::Path, file: &str, trigger: &str) {
    let path = dir.join(file);
    let ptr = PtrRef::Func {
        file: path.to_string_lossy().into_owned(),
        trigger: trigger.to_string(),
        cache: Arc::new(Mutex::new(None)),
    };
    let name = type_name.to_string();
    let listener: nebula_engine::runtime_bus::EventListener =
        Arc::new(move |data: &serde_json::Value| {
            let raw = data.to_string();
            let extra = [("接口类型", name.as_str()), ("接口数据", raw.as_str())];
            match nebula_engine::runner::ptr_run_event_vars(&ptr, &name, data, &extra) {
                Ok(out) => listener_result(&out),
                Err(e) => Some(serde_json::json!({ "status": "error", "error": e })),
            }
        });
    nebula_engine::runtime_bus::on(type_name, listener);
}

/// 监听器输出 → 事件结果：空输出视为成功；非 JSON 文本按错误回传（与旧 `监听:` 语义一致）。
fn listener_result(out: &str) -> Option<serde_json::Value> {
    let out = out.trim();
    if out.is_empty() {
        return Some(serde_json::json!({ "status": "ok" }));
    }
    match serde_json::from_str::<serde_json::Value>(out) {
        Ok(v) => Some(v),
        Err(_) => Some(serde_json::json!({
            "status": "error",
            "error": "监听输出不是合法 JSON",
            "raw": out,
        })),
    }
}


/// 面板列表 JSON（`pkg_imported`：列出**已引入的库**；字段名沿用旧约定，前端据
/// `menuId` / `menuTitle` / ... 并入左侧导航，故保持不变）。
pub fn list_json() -> serde_json::Value {
    let plugins: Vec<serde_json::Value> = imported().iter().map(lib_json).collect();
    serde_json::json!({
        "status": "ok",
        "root": root().to_string_lossy(),
        "count": plugins.len(),
        "plugins": plugins,
    })
}

/// 单个库的列表项。
fn lib_json(l: &Lib) -> serde_json::Value {
    let menu = l.meta.menu.as_ref();
    serde_json::json!({
        "name": l.name,
        "title": l.meta.name,
        "version": l.meta.version,
        "desc": l.meta.desc,
        "entry": l.entry.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        // 引入方式：在词库里写这一行即启用该库。
        "import": format!("$引入 {}$", l.name),
        "menu": menu.map(|m| format!("{}|{}|{}|{}|{}", m.id, m.title, m.icon, m.group, m.order)).unwrap_or_default(),
        "menuId": menu.map(|m| m.id.clone()).unwrap_or_default(),
        "menuTitle": menu.map(|m| m.title.clone()).unwrap_or_default(),
        "menuIcon": menu.map(|m| m.icon.clone()).unwrap_or_default(),
        "menuGroup": menu.map(|m| m.group.clone()).unwrap_or_default(),
        "menuOrder": menu.map(|m| m.order).unwrap_or(99),
        "routes": l.meta.routes.iter().map(|r| format!("{} {}", r.method, r.path)).collect::<Vec<_>>(),
        "apis": l.meta.apis.iter().map(|a| a.type_name.clone()).collect::<Vec<_>>(),
        "open": true,
        "dir": l.dir.to_string_lossy(),
        "loaded": true,
    })
}

/// 重新登记全部已引入的库（面板「重载」）：改过库文件 / 词库信息后刷新路由与接口映射。
///
/// 注意：**新**引入的库所声明的事件监听（`监听:`）需要下次启动才登记到事件总线
/// （库监听器在插件 `init`/`start` 阶段登记），这里刷新的是路由、监听映射与列表。
pub fn reload_all() -> serde_json::Value {
    let mut ok = 0usize;
    let mut errs: Vec<String> = Vec::new();
    for lib in imported() {
        match register_lib(&lib.dir) {
            Ok(_) => ok += 1,
            Err(e) => errs.push(format!("{}：{}", lib.name, e)),
        }
    }
    serde_json::json!({
        "status": "ok",
        "loaded": ok,
        "errors": errs,
        "plugins": list_json()["plugins"].clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试串行锁：库测试会安装进程级 stub（`读配置` / `访问POST` / 自动引入库），
    /// 必须串行，避免互相干扰。
    static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        let g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // 用例间隔离：清零各机器人库的模块级状态。多数用例是**直接执行子包**（不会跑库入口
        // `[f]初始化`），这里按各库入口同样的契约预置模块变量，保证断言不受其它用例影响。
        let seed = |lib: &str, vars: &[&str]| {
            let m = nebula_engine::runner::lib_module(lib);
            for name in vars {
                m.set(name, nebula_engine::Value::Str(String::new()));
            }
        };
        seed("bot-qq", &["状态表"]);
        seed(
            "bot-napcat",
            &["在线", "最近事件", "事件数", "沙箱", "沙箱记录"],
        );
        seed(
            "bot-secluded",
            &[
                "连接句柄",
                "连接中",
                "连接账号",
                "已启动",
                "启动群列表",
                "启动群序号",
                "报文序号",
                "沙箱",
                "沙箱记录",
                "最近事件",
            ],
        );
        seed("bot-yunhu", &["沙箱", "沙箱记录"]);
        seed(
            "bot-feishu",
            &["沙箱", "沙箱记录", "状态表"],
        );
        g
    }

    /// 运行期注册表里某账号是否在线（机器人库经 `$机.状态`（注入类 `机器人`）写入 `runtime_bus`）。
    fn bot_online(platform: &str, account: &str) -> bool {
        nebula_engine::runtime_bus::bot_statuses()
            .into_iter()
            .any(|s| s.platform == platform && s.account == account && s.online)
    }

    /// 进程级测试环境：应用数据目录 + 各插件库种子登记 + 一次库释放。
    ///
    /// `layout::set_app_dir` **只允许生效一次**，库目录因此是进程级共享的：
    /// `<应用数据目录>/pkg/<库名>/`（必须位于应用数据目录之下，相对引入才会被越界校验放行）。
    /// 释放**进程内只做一次**并缓存结果：同步源是进程级注册表，且 `sync` 按版本号跳过已最新的库
    /// （第二次调用会返回空列表）。
    ///
    /// 返回 `(库根目录, 被更新的库名)`。各用例只负责放文件，之后直接用 `dir` 调 [`dispatch`]。
    fn sync_libs() -> &'static (std::path::PathBuf, Vec<String>) {
        static R: std::sync::OnceLock<(std::path::PathBuf, Vec<String>)> =
            std::sync::OnceLock::new();
        R.get_or_init(|| {
            let app =
                std::env::temp_dir().join(format!("nebula_diclib_app_{}", std::process::id()));
            // 先清掉上一次同 pid 残留的库目录：否则 `sync` 按版本号判定「已是最新」，
            // 返回空的 `updated`，让依赖它的断言偶发失败（进程号会被系统复用）。
            let _ = std::fs::remove_dir_all(&app);
            let _ = std::fs::create_dir_all(&app);
            nebula_engine::layout::set_app_dir(&app.to_string_lossy());
            nebula_engine::init();
            // 生产里由库加载器 `init`（`register_packages`）登记内嵌机器人库资产 + 注入原生类 `机器人`；
            // 测试里显式补上（同一进程内只需一次，后续用例共享）。
            crate::register_packages();
            let libs = app.join(nebula_engine::layout::PACKAGE_DIR_NAME);
            let updated = crate::assets::sync(&libs);
            (libs, updated)
        })
    }

    /// 端到端：`bot-yunhu` 库资产 `assets/pkg/bot-yunhu/` → 同步到库目录 → `路由` 命中 → 用户词库 → 回复。
    ///
    /// 覆盖「纯词库」的完整链路：`main.n` 词库信息声明路由/接口 → `dispatch` 注入 `%请求体%`
    /// → webhook.n 解析并 `$执行词库文件 … 继承` → 用同包模块 `client/` 的类发送。
    #[test]
    fn yunhu_dic_plugin_handles_webhook() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_dicp_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();

        // 同步内嵌库种子（库名 = 插件名），并读取其元信息。
        let (libs, updated) = sync_libs();
        assert!(
            updated.contains(&"bot-yunhu".to_string()),
            "应同步 bot-yunhu"
        );
        let dir = libs.join("bot-yunhu");
        let m = meta::read(&dir).expect("应读到词库信息");
        assert_eq!(m.name, "云湖机器人");
        assert_eq!(m.routes.len(), 1);
        assert_eq!(m.routes[0].path, "/yunhu");
        assert_eq!(m.apis.len(), 2);
        assert!(m.apis.iter().any(|a| a.type_name == "yunhu_status"));
        assert!(m.apis.iter().any(|a| a.type_name == "yunhu_sandbox_run"));
        assert_eq!(m.menu.map(|x| x.id).unwrap_or_default(), "adapter-yunhu");

        nebula_engine::init();
        assert!(nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS) >= 1);
        // 机器人库内部模块（`client/` 等）由各库入口按需 `$引入`。

        // 用户词库（内容 = 触发词 + 正文）。
        let user = base.join("user.n");
        std::fs::write(&user, "\n你好\n收到=%QQ%@%群号%\n").unwrap();
        let user_path = user.to_string_lossy().to_string();

        // 桩掉配置读取与网络发送。
        nebula_engine::funcs::register(
            "读配置",
            3,
            false,
            move |d: &mut nebula_engine::inputs::DicInputs| {
                let node = d.inputs.string(2);
                let v = match node.as_str() {
                    "云湖.启用" => "true".to_string(),
                    "云湖.密钥" => "SEC".to_string(),
                    "云湖.词库" => user_path.clone(),
                    _ => String::new(),
                };
                Ok(Value::Str(v))
            },
        );
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            POSTS
                .lock()
                .unwrap()
                .push((d.inputs.string(1), d.inputs.string(2)));
            Ok(Value::Str(r#"{"code":0}"#.to_string()))
        });

        // 构造云湖回调请求（明文 JSON 事件）。
        let body = r#"{"header":{"eventType":"message.receive.normal"},"event":{"sender":{"senderId":"u1","senderNickname":"小明"},"chat":{"chatId":"g1"},"message":{"content":{"text":"你好"}}}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/yunhu".to_string(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: body.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };

        let resp = dispatch(&dir, "webhook.n", "事件", &[], &req);
        assert_eq!(
            String::from_utf8_lossy(&resp.body),
            "Bot Message",
            "响应体应为路由词库的输出"
        );

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        assert_eq!(posts.len(), 1, "应发一次回复：{posts:?}");
        assert_eq!(
            posts[0].0,
            "https://chat-go.jwzhd.com/open-apis/v1/bot/send?token=SEC"
        );
        let v: serde_json::Value = serde_json::from_str(&posts[0].1).unwrap();
        assert_eq!(v["recvId"], "g1");
        assert_eq!(v["content"]["text"], "收到=u1@g1");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 注入类 `事件`：游戏引擎式 `监听` / `发送`（on / emit）。
    #[test]
    fn event_class_listen_and_emit() {
        let _g = serial();
        nebula_engine::init();
        crate::register_packages();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_event_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        let listener = base.join("listener.n");
        std::fs::write(&listener, "\n[函数]处理\n{\"n\":%事件数据%}\n").unwrap();

        let listen_src = format!(
            "事件监听\n事:$new 事件$\n$事.监听 probe.event {} 处理$\n",
            listener.to_string_lossy()
        );
        let listen_dic = NebulaDic::from_text("probe_event_listen.n", &listen_src);
        let listen_out = nebula_engine::runner::dic_run(&listen_dic, "事件监听");
        assert!(
            nebula_engine::runtime_bus::has_listener("probe.event"),
            "事件监听未注册，输出：{listen_out}"
        );

        let send_src = "事件发送\n事:$new 事件$\n结:$事.发送 probe.event 42$\n%结%\n";
        let send_dic = NebulaDic::from_text("probe_event_send.n", send_src);
        let out = nebula_engine::runner::dic_run(&send_dic, "事件发送");
        assert!(
            out.contains("\"n\":42"),
            "监听器输出应包含事件数据，实际：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 语言级指针：`$指针` 创建、可调用、可传给 `事件.监听`。
    #[test]
    fn pointer_listen_and_call() {
        let _g = serial();
        nebula_engine::init();
        crate::register_packages();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_ptr_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        let listener = base.join("listener.n");
        std::fs::write(
            &listener,
            "\n[函数]处理\n{\"arg\":\"%参数1%\"}\n\n[函数]事件处理\n{\"ev\":\"%事件名%\",\"n\":%事件数据%}\n",
        )
        .unwrap();
        let listener_path = listener.to_string_lossy().to_string();

        // 直接调用指针：`$指 你好$`
        let call_src = format!("指针调用\n指:$指针 {listener_path} 处理$\n$指 你好$\n");
        let call_dic = NebulaDic::from_text("ptr_call.n", &call_src);
        let out = nebula_engine::runner::dic_run(&call_dic, "指针调用");
        assert!(out.contains("\"arg\":\"你好\""), "指针调用输出异常：{out}");

        // 把指针传给事件监听：`$事.监听 事件 %指%$`
        let listen_src = format!(
            "事件监听\n事:$new 事件$\n指:$指针 {listener_path} 事件处理$\n$事.监听 probe.ptr %指%$\n"
        );
        let listen_dic = NebulaDic::from_text("ptr_listen.n", &listen_src);
        let _ = nebula_engine::runner::dic_run(&listen_dic, "事件监听");
        assert!(
            nebula_engine::runtime_bus::has_listener("probe.ptr"),
            "指针监听未注册"
        );

        let send_src = "事件发送\n事:$new 事件$\n结:$事.发送 probe.ptr 42$\n%结%\n";
        let send_dic = NebulaDic::from_text("ptr_send.n", send_src);
        let out = nebula_engine::runner::dic_run(&send_dic, "事件发送");
        assert!(
            out.contains("\"ev\":\"probe.ptr\"") && out.contains("\"n\":42"),
            "指针监听输出异常：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 版本号未变则不覆盖用户改动；版本号变化则整体更新。
    #[test]
    fn sync_is_version_gated() {
        // 同步来源是进程级注册表（内嵌库资产），须与其它用例串行。
        let _g = serial();
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_sync_{}_{}", std::process::id(), uniq));

        let (libs, updated) = sync_libs();
        assert!(updated.contains(&"bot-yunhu".to_string()));
        let target = libs.join("bot-yunhu").join("main.n");
        let original = std::fs::read_to_string(&target).unwrap();
        // 内嵌版本号（随库资产更新而变，不写死）
        let version = meta::read(&libs.join("bot-yunhu"))
            .map(|m| m.version)
            .unwrap_or_default();
        assert!(original.contains(&format!("版本:{version}")));

        // 用户改动（保留词库信息与版本号）→ 不覆盖。
        std::fs::write(&target, format!("{original}// 我的改动\n")).unwrap();
        assert!(
            crate::assets::sync(&libs).is_empty(),
            "版本号未变且文件齐全时不应更新"
        );
        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains("// 我的改动"),
            "用户改动应被保留"
        );

        // 版本号变化（目标高于内嵌）→ 覆盖更新为内嵌版本。
        std::fs::write(
            &target,
            original.replace(&format!("版本:{version}"), "版本:9.9.9"),
        )
        .unwrap();
        assert!(
            crate::assets::sync(&libs).contains(&"bot-yunhu".to_string()),
            "版本号不同时应更新"
        );
        assert_eq!(
            meta::read(&libs.join("bot-yunhu"))
                .map(|m| m.version)
                .unwrap_or_default(),
            version,
            "应被还原为内嵌版本"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 端到端：`bot-qq` 库资产 `assets/pkg/bot-qq/` → 同步到库目录 → 路由词库 → ed25519 校验
    /// → 执行用户词库 → 回复；沙箱命中时不真发（记录进库模块变量）。
    #[test]
    fn qq_webhook_op13_and_group_message() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!("nebula_qq_{}_{}", std::process::id(), uniq));

        // bot-qq 的库资产内嵌在本插件 `assets/pkg/bot-qq/`：先按加载器启动时的做法登记一次。
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);

        let (libs, updated) = sync_libs();
        assert!(updated.contains(&"bot-qq".to_string()), "应同步 bot-qq");
        let dir = libs.join("bot-qq");
        let m = meta::read(&dir).expect("应读到 QQ 词库信息");
        assert_eq!(m.routes.len(), 3, "三个 QQ 回调");
        assert_eq!(m.routes[1].args.len(), 1, "第二条路由带 节=QQ2");
        assert_eq!(m.apis.len(), 4, "沙箱 / 状态 / 重载 / 函数列表");

        // 账号目录（`<词库>/dic/**.n`）+ 密钥/APPID 桩。
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("user.n"),
            "\n你好\nQ收到=%QQ%@%群号%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ.启用" => "true",
                "QQ.APPID" => "102000001",
                "QQ.密钥" => "0123456789abcdef0123456789abcdef",
                "QQ.词库" => return Ok(Value::Str(acc_s.clone())),
                _ => "",
            };
            Ok(Value::Str(v.to_string()))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m1"}"#.to_string()))
        });

        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ".to_string())];

        // ① op=13 校验回执：返回 plain_token + 64 字节（128 hex）签名。
        let op13 = r#"{"op":13,"d":{"plain_token":"pt-1","event_ts":"170"}}"#;
        let req13 = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: op13.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let resp13 = dispatch(&dir, "webhook.n", "事件", &args, &req13);
        let v13: serde_json::Value = serde_json::from_slice(&resp13.body).unwrap_or_else(|e| {
            panic!(
                "op=13 应返回 JSON: {e}; body={:?}",
                String::from_utf8_lossy(&resp13.body)
            )
        });
        assert_eq!(v13["plain_token"], serde_json::json!("pt-1"));
        let sig = v13["signature"].as_str().unwrap_or_default();
        assert_eq!(sig.len(), 128, "ed25519 签名为 64 字节 hex：{sig}");

        // ② 群@消息：用词库自身「签名」生成请求签名（同时验证 签名/验签 互逆）。
        let body = r#"{"op":0,"t":"GROUP_AT_MESSAGE_CREATE","d":{"group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"你好"}}"#;
        let ts = "1700000000";
        let sign_dic = NebulaDic::from_text(
            "sign.n",
            "$引入 bot-qq/protocol$\n\n签名\nQ:$new QQ协议 QQ$\n$.Q 签名 %原文%$\n",
        );
        sign_dic
            .val
            .scope
            .set("原文", Value::Str(format!("{}{}", ts, body)));
        let sig = nebula_engine::dic_run(&sign_dic, "签名").trim().to_string();
        assert_eq!(sig.len(), 128);

        let mut headers = HashMap::new();
        headers.insert("x-signature-timestamp".to_string(), ts.to_string());
        headers.insert("x-signature-ed25519".to_string(), sig);
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers,
            body: body.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let resp = dispatch(&dir, "webhook.n", "事件", &args, &req);
        assert_eq!(String::from_utf8_lossy(&resp.body), "Bot Message");

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        assert_eq!(posts.len(), 2, "应先取令牌再发消息：{posts:?}");
        assert!(posts[0].0.contains("getAppAccessToken"));
        assert_eq!(
            posts[1].0,
            "https://api.sgroup.qq.com/v2/groups/g1/messages"
        );
        assert!(
            posts[1].2.contains("QQBot TOK"),
            "应带 Authorization：{}",
            posts[1].2
        );
        assert_eq!(
            posts[1].1.contains("Q收到=u1@g1"),
            true,
            "正文应来自用户词库：{}",
            posts[1].1
        );

        // ③ 沙箱：置沙箱状态后不再真发（沙箱在取令牌之前拦截），记录进**库模块变量**。
        nebula_engine::runner::lib_module("bot-qq")
            .set("状态表", Value::Str("{\"沙箱::QQ\":\"true\"}".to_string()));
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);
        assert_eq!(
            POSTS.lock().unwrap().len(),
            0,
            "沙箱命中时不应再真发（沙箱拦截发生在取令牌之前）"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 生成 QQ Webhook 的验签请求头（`x-signature-*`）：用词库自身的 `QQ协议.签名` 签 `时间戳+正文`。
    /// 依赖已注册的 `读配置` 桩（提供该账号的 `密钥`）。
    fn qq_signed_headers(
        section: &str,
        ts: &str,
        body: &str,
    ) -> std::collections::HashMap<String, String> {
        let sign_dic = NebulaDic::from_text(
            "sign.n",
            &format!(
                "$引入 bot-qq/protocol$\n\n签名\nQ:$new QQ协议 {section}$\n$.Q 签名 %原文%$\n"
            ),
        );
        sign_dic
            .val
            .scope
            .set("原文", nebula_engine::Value::Str(format!("{ts}{body}")));
        let sig = nebula_engine::dic_run(&sign_dic, "签名").trim().to_string();
        let mut h = std::collections::HashMap::new();
        h.insert("x-signature-timestamp".to_string(), ts.to_string());
        h.insert("x-signature-ed25519".to_string(), sig);
        h
    }

    /// 注册 `读配置` 桩：给定账号节（`<节>.启用` / `.APPID` / `.密钥` / `.词库` / `.全量艾特兼容` / `.过滤开头斜杠`）。
    fn qq_test_config_stub(section: &str, acc: &str, at_compat: &str) {
        let section = section.to_string();
        let acc = acc.to_string();
        let at_compat = at_compat.to_string();
        nebula_engine::funcs::register(
            "读配置",
            3,
            false,
            move |d: &mut nebula_engine::inputs::DicInputs| {
                let key = d.inputs.string(2);
                let v = if key == format!("{}.启用", section) {
                    "true".to_string()
                } else if key == format!("{}.APPID", section) {
                    "102000001".to_string()
                } else if key == format!("{}.密钥", section) {
                    "0123456789abcdef0123456789abcdef".to_string()
                } else if key == format!("{}.词库", section) {
                    acc.clone()
                } else if key == format!("{}.全量艾特兼容", section) {
                    at_compat.clone()
                } else if key == format!("{}.过滤开头斜杠", section) {
                    "true".to_string()
                } else {
                    String::new()
                };
                Ok(nebula_engine::value::Value::Str(v))
            },
        );
    }

    /// 递归收集目录下的 `.n` 文件。
    fn collect_n(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_n(&p, out);
            } else if p.extension().map(|x| x == "n").unwrap_or(false) {
                out.push(p);
            }
        }
    }

    /// 库种子自检：`bot-qq` / `bot-napcat` / `bot-yunhu` 的全部 `.n` 编译无 error 级诊断。
    ///
    /// 未闭合的 `$…$`（漏结尾 `$`）会被当普通文本输出、块不配对等都属于**静默失效**，
    /// 引擎编译期已给出 error 级诊断，这里逐个文件挡住。
    #[test]
    fn shipped_dic_sources_have_no_compile_errors() {
        let _g = serial();
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        // 云湖库入口用同包模块（`client/`）的类 `云湖`（库入口 `$引入 bot-yunhu/client$`）。

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_selfcheck_{}_{}", std::process::id(), uniq));
        let (libs, _) = sync_libs();

        for name in [
            "bot-qq",
            "bot-napcat",
            "bot-feishu",
            "bot-secluded",
            "bot-yunhu",
        ] {
            let dir = libs.join(name);
            let mut files: Vec<std::path::PathBuf> = Vec::new();
            collect_n(&dir, &mut files);
            assert!(!files.is_empty(), "{}：应同步出库文件", name);
            for f in files {
                let text = std::fs::read_to_string(&f).unwrap();
                let ws = nebula_engine::runner::check_dic(&f.to_string_lossy(), &text)
                    .unwrap_or_else(|e| panic!("{} 编译失败：{}", f.display(), e.message));
                let errs: Vec<String> = ws
                    .iter()
                    .filter(|w| w.level == "error")
                    .map(|w| format!("第 {} 行：{}", w.line, w.text))
                    .collect();
                assert!(
                    errs.is_empty(),
                    "{} 编译报错：{}",
                    f.display(),
                    errs.join("；")
                );
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 端到端：`bot-qq` 的 **QQ 官方 WS 长连接** —— 用引擎 `$创建WS` 冒充网关。
    ///
    /// 覆盖：取网关 → 鉴权帧 `op=2`（identify）→ 网关回 Hello `op=10` / READY → 心跳 `op=1`（引擎心跳钩子）
    /// → 网关借心跳回事件帧 → 词库编排（账号词库目录）→ 被动回复带 `msg_id` / `event_id`。
    #[test]
    fn qq_ws_gateway_long_connection() {
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqws_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();

        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        // 面板运行期表：连接状态由库侧 `$机.状态 qq QQ3`（注入类 `机器人`）写入 runtime_bus，需先登记该账号。
        nebula_engine::runtime_bus::register_bot(
            "qq",
            "QQ3",
            true,
            std::sync::Arc::new(|_: &serde_json::Value| Ok::<(), String>(())),
            std::sync::Arc::new(|| {}),
            None,
        );
        let _ = sync_libs();
        // 假网关：`[内部]连接成功` 发 Hello(op=10)；`[函数]消息` 按收到的 op 回 READY / 事件帧，并记录收到的 op。
        let gw = base.join("gw.n");
        let gw_base = base.to_string_lossy().replace('\\', "/");
        std::fs::write(
            &gw,
            format!(
                "//@Nebula\n\n[内部]连接成功\n{{\"op\":10,\"d\":{{\"heartbeat_interval\":41250}}}}\n\n[函数]消息\n令:$JSON解析 %参数1% op$\n忽:$写文件 {gw_base}/recv_%令%.txt 1$\n果:\n如果>%令%==2\n    果:{{\"op\":0,\"t\":\"READY\",\"s\":1,\"d\":{{\"session_id\":\"S1\"}}}}\n<如果\n如果>%令%==10\n    果:\n<如果\n如果>%令%==1\n    果:{{\"op\":0,\"t\":\"GROUP_AT_MESSAGE_CREATE\",\"s\":2,\"id\":\"E1\",\"d\":{{\"id\":\"M1\",\"group_openid\":\"g1\",\"author\":{{\"member_openid\":\"u1\",\"username\":\"小明\"}},\"content\":\"你好\"}}}}\n<如果\n%果%\n"
            ),
        )
        .unwrap();
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let p = l.local_addr().unwrap().port();
            drop(l);
            p
        };
        let start_gw = NebulaDic::from_text(
            "gwstart.n",
            &format!("\n[f]main\n$创建WS /gw {}$\n", gw.to_string_lossy()),
        );
        let _ = nebula_engine::dic_run(&start_gw, "main");
        let srv = nebula_engine::httpd::create(
            &format!("127.0.0.1:{}", port),
            nebula_engine::httpd::routes(),
        );
        srv.start().unwrap();

        // 账号目录 + 配置桩（WS 开着、心跳 200ms、会话词库落临时目录）。
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("user.n"),
            "\n你好\nQ收到=%QQ%@%群号%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();
        let ws_dic = base.join("qq_ws.n").to_string_lossy().to_string();
        let ws_file = ws_dic.clone();
        let gw_url = format!("ws://127.0.0.1:{}/gw", port);
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ3.启用" => "true".to_string(),
                "QQ3.WebSocket" => "true".to_string(),
                "QQ3.WS心跳" => "200".to_string(),
                "QQ3.WS词库" => ws_dic.clone(),
                "QQ3.APPID" => "102000001".to_string(),
                "QQ3.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ3.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问", 2, false, move |_d: &mut DicInputs| {
            Ok(Value::Str(format!("{{\"url\":\"{}\"}}", gw_url)))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m1"}"#.to_string()))
        });

        // 启动：`QQ协议.启动WS QQ3`（写会话词库 + 自动重连 + 200ms 心跳）。
        let start = NebulaDic::from_text(
            "start.n",
            "$引入 bot-qq/protocol$\n\n[f]main\nQ:$new QQ协议$\n$Q.启动WS QQ3$\n",
        );
        let _ = nebula_engine::dic_run(&start, "main");

        // 生成的会话词库也要能干净编译（`$…$` 配对 / 词条空行分隔）。
        let text = std::fs::read_to_string(&ws_file).expect("应写出会话词库");
        let errs: Vec<String> = nebula_engine::runner::check_dic(&ws_file, &text)
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.level == "error")
            .map(|w| format!("第 {} 行（{}）：{}", w.line, w.file, w.text))
            .collect();
        assert!(errs.is_empty(), "生成的会话词库编译报错：{errs:?}\n{text}");

        // Hello 帧（op=10）下发 `heartbeat_interval` → 会话词库回报给引擎（`[内部]心跳间隔`）。
        let sess = NebulaDic::from_text(&ws_file, &text);
        let hello = r#"{"op":10,"d":{"heartbeat_interval":41250}}"#;
        let _ = nebula_engine::runner::call_func(&sess, "消息", &[hello.to_string()]);
        assert_eq!(
            nebula_engine::runner::dic_run_private(&sess, "心跳间隔").trim(),
            "41250",
            "会话词库应回报 Hello 下发的 `heartbeat_interval`"
        );

        // 等事件经「心跳回包」送达并触发回复。
        let mut posts = Vec::new();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            posts = POSTS.lock().unwrap().clone();
            if posts.len() >= 2 {
                break;
            }
        }
        let mut recv: Vec<String> = std::fs::read_dir(&base)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("recv_"))
                    .collect()
            })
            .unwrap_or_default();
        recv.sort();
        assert_eq!(
            posts.len(),
            2,
            "应取令牌 + 回一条消息：{posts:?}；网关收到 {recv:?}"
        );
        assert!(posts[0].0.contains("getAppAccessToken"), "{posts:?}");
        assert_eq!(
            posts[1].0,
            "https://api.sgroup.qq.com/v2/groups/g1/messages"
        );
        assert!(
            posts[1].2.contains("QQBot TOK"),
            "应带 Authorization：{}",
            posts[1].2
        );
        assert!(
            posts[1].1.contains("Q收到=u1@g1"),
            "正文应来自用户词库：{}",
            posts[1].1
        );
        assert!(
            posts[1].1.contains("\"msg_id\":\"M1\""),
            "群消息应带被动 msg_id：{}",
            posts[1].1
        );
        assert!(
            posts[1].1.contains("\"event_id\":\"E1\""),
            "群消息应带 event_id：{}",
            posts[1].1
        );

        // 连接状态经库侧 `$机.状态 qq QQ3`（注入类 `机器人`）回报到运行期注册表（取代原生 `qq.连接` 插件变量）。
        assert!(bot_online("qq", "QQ3"), "WS 就绪后应回报已连接");

        let _ = std::fs::remove_dir_all(&base);
        srv.close();
    }

    /// 回复标签与外部词库：`±img=` → 富媒体（上传后 msg_type=7）、`±atMsg=` → 引用；
    /// 宿主下发的外部词库也参与遍历。
    #[test]
    fn qq_reply_tags_and_extra_dic() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqtag_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        // 账号词库：`图文` 触发词输出带 `±img=`；外部词库：`外部` 触发词。
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("图文.n"),
            "\n图文\n正文±img=data:image/png;base64,QUJD±±atMsg=参考1±\n",
        )
        .unwrap();
        let ext_real = base.join("云词库.n");
        std::fs::write(&ext_real, "\n外部\n外部=%QQ%\n").unwrap();
        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::runtime_bus::set_extra_dics(
            &acc_s,
            vec![(
                acc.join("dic")
                    .join("云词库.n")
                    .to_string_lossy()
                    .into_owned(),
                ext_real.to_string_lossy().into_owned(),
            )],
        );
        let acc_cfg = acc_s.clone();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ2.启用" => "true".to_string(),
                "QQ2.APPID" => "102000001".to_string(),
                "QQ2.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ2.词库" => acc_cfg.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            if url.ends_with("/files") {
                return Ok(Value::Str(r#"{"file_uuid":"FU1"}"#.to_string()));
            }
            Ok(Value::Str(r#"{"id":"m1"}"#.to_string()))
        });

        // 群事件：图文回复（`±img=` + `±atMsg=`）
        let ev = r#"{"op":0,"t":"GROUP_AT_MESSAGE_CREATE","d":{"group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"图文"}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ2", "1700000000", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ2".to_string())];
        let resp = dispatch(&dir, "webhook.n", "事件", &args, &req);
        assert_eq!(String::from_utf8_lossy(&resp.body), "Bot Message");

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        assert_eq!(posts.len(), 3, "令牌 + 上传 + 发送：{posts:?}");
        assert!(posts[0].0.contains("getAppAccessToken"));
        assert!(
            posts[1].0.ends_with("/v2/groups/g1/files"),
            "{}",
            posts[1].0
        );
        assert!(
            posts[1].1.contains("QUJD") && posts[1].1.contains("file_data"),
            "上传体应带 data: URL 解出的 base64：{}",
            posts[1].1
        );
        assert_eq!(
            posts[2].0,
            "https://api.sgroup.qq.com/v2/groups/g1/messages"
        );
        assert!(
            posts[2].1.contains("\"msg_type\":7"),
            "图片应走富媒体：{}",
            posts[2].1
        );
        assert!(
            posts[2].1.contains("file_uuid"),
            "发送体应引用上传得到的 media：{}",
            posts[2].1
        );
        assert!(
            posts[2].1.contains("\"content\":\"正文\""),
            "正文应已去掉标记：{}",
            posts[2].1
        );
        assert!(
            posts[2].1.contains("\"message_id\":\"参考1\""),
            "±atMsg= 应转为引用：{}",
            posts[2].1
        );

        // 外部词库触发词同样被遍历执行。
        let ev2 = r#"{"op":0,"t":"GROUP_AT_MESSAGE_CREATE","d":{"group_openid":"g1","author":{"member_openid":"u2","username":"小红"},"content":"外部"}}"#;
        let req2 = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ2", "1700000001", ev2),
            body: ev2.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req2);
        let posts2 = std::mem::take(&mut *POSTS.lock().unwrap());
        assert!(
            posts2
                .iter()
                .any(|p| p.1.contains("外部=u2") && p.0.ends_with("/messages")),
            "外部词库应被遍历执行：{posts2:?}"
        );
        nebula_engine::runtime_bus::set_extra_dics(&acc_s, Vec::new());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 延迟回调（`$调用 延迟毫秒 触发词`）与本地文件图片源（`±img=本地路径±` → `读字节` + 上传）。
    #[test]
    fn qq_async_call_and_local_image() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqasync_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        // 账号词库：`你好` 立即回复 + 120ms 后延迟回调 `[内部]打招呼`；`图文2` 用本地文件图片源。
        let img = base.join("pic.png");
        std::fs::write(&img, b"ABC").unwrap();
        let img_s = img.to_string_lossy().replace('\\', "/");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("晚点.n"),
            format!(
                "$引入 bot-qq/client$\n\n你好\n你好！\n$调用 120 打招呼$\n\n图文2\n正文±img={img_s}±\n\n[内部]打招呼\n迟到的问候\n"
            ),
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ4.启用" => "true".to_string(),
                "QQ4.APPID" => "102000001".to_string(),
                "QQ4.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ4.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            if url.ends_with("/files") {
                return Ok(Value::Str(r#"{"file_uuid":"FU2"}"#.to_string()));
            }
            Ok(Value::Str(r#"{"id":"m9"}"#.to_string()))
        });

        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ4".to_string())];
        let ev = r#"{"op":0,"t":"GROUP_AT_MESSAGE_CREATE","d":{"id":"M9","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"你好"}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ4", "1700000009", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let resp = dispatch(&dir, "webhook.n", "事件", &args, &req);
        assert_eq!(String::from_utf8_lossy(&resp.body), "Bot Message");

        // 等延迟回调送达（120ms + 余量）。
        let mut posts = Vec::new();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            posts = POSTS.lock().unwrap().clone();
            if posts.iter().any(|p| p.1.contains("迟到的问候")) {
                break;
            }
        }
        assert!(
            posts.iter().any(|p| p.1.contains("你好！")),
            "应立即回复：{posts:?}"
        );
        let late = posts
            .iter()
            .find(|p| p.1.contains("迟到的问候"))
            .unwrap_or_else(|| panic!("应收到延迟回调回复：{posts:?}"));
        assert_eq!(late.0, "https://api.sgroup.qq.com/v2/groups/g1/messages");
        assert!(
            late.1.contains("\"msg_id\":\"M9\""),
            "延迟回调应复用被动回复上下文：{}",
            late.1
        );

        // 本地文件图片源：`读字节` + `B64编码字节` → 上传后按富媒体发送。
        let _ = std::mem::take(&mut *POSTS.lock().unwrap());
        let ev2 = r#"{"op":0,"t":"GROUP_AT_MESSAGE_CREATE","d":{"id":"M10","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"图文2"}}"#;
        let req2 = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ4", "1700000010", ev2),
            body: ev2.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req2);
        let posts2 = std::mem::take(&mut *POSTS.lock().unwrap());
        let up = posts2
            .iter()
            .find(|p| p.0.ends_with("/files"))
            .unwrap_or_else(|| panic!("本地图片应上传：{posts2:?}"));
        assert!(
            up.1.contains("QUJD"),
            "应上传本地文件内容（ABC → QUJD）：{}",
            up.1
        );
        assert!(
            posts2.iter().any(|p| p.1.contains("\"msg_type\":7")),
            "应走富媒体：{posts2:?}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// `±atMsg=` 引用索引映射：事件 `message_scene.ext` 里的 `msg_idx=` 记为「消息ID → 引用索引」，
    /// 回复里写 `±atMsg=<消息ID>±` 时自动还原为 `msg_idx`（对齐原生）。
    #[test]
    fn qq_at_msg_ref_idx_mapping() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqref_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        // 用户词库：图文回复带 `±atMsg=消息ID±`。
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("引用.n"),
            "\n引用我\n回复±img=data:image/png;base64,QUJD±±atMsg=M20±\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ5.启用" => "true".to_string(),
                "QQ5.APPID" => "102000001".to_string(),
                "QQ5.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ5.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            if url.ends_with("/files") {
                return Ok(Value::Str(r#"{"file_uuid":"FU3"}"#.to_string()));
            }
            Ok(Value::Str(r#"{"id":"m20"}"#.to_string()))
        });

        // 全量群消息：`message_scene.ext` 带 `msg_idx=IDX9`，消息 ID 为 `M20`。
        let ev = r#"{"op":0,"t":"GROUP_MESSAGE_CREATE","d":{"id":"M20","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"引用我","message_scene":{"source":"default","ext":["other=1","msg_idx=IDX9"]}}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ5", "1700000020", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ5".to_string())];
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应有发送请求：{posts:?}"));
        assert!(
            msg.1.contains("\"message_id\":\"IDX9\""),
            "±atMsg=消息ID 应还原为 msg_idx：{}",
            msg.1
        );
        assert!(
            !msg.1.contains("\"message_id\":\"M20\""),
            "不应把消息ID 直接当引用索引：{}",
            msg.1
        );
        assert!(
            msg.1.contains("\"msg_id\":\"M20\""),
            "被动回复仍带本消息 msg_id：{}",
            msg.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 群-全量消息的 AT 处理：`<@id>` → `@昵称`、`全量艾特兼容` 去开头 `@昵称`、AT 列表反转。
    #[test]
    fn qq_group_at_convert_and_list() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqat_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("艾特.n"),
            "\n你好\nAT0=%AT0% N0=%AtName0%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ7.启用" => "true".to_string(),
                "QQ7.APPID" => "102000001".to_string(),
                "QQ7.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ7.词库" => acc_s.clone(),
                "QQ7.全量艾特兼容" => "true".to_string(),
                "QQ7.过滤开头斜杠" => "true".to_string(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m30"}"#.to_string()))
        });

        // 全量群消息：`<@u2> 你好` + mentions（兼容开启 → 去开头 @昵称，触发词为 `你好`）。
        let ev = r#"{"op":0,"t":"GROUP_MESSAGE_CREATE","d":{"id":"M30","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"<@u2> 你好","mentions":[{"id":"u2","username":"小红"}]}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ7", "1700000030", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ7".to_string())];
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应命中 `你好` 并回复：{posts:?}"));
        assert!(
            msg.1.contains("AT0=u2"),
            "AT 列表应记录被 @ 的用户：{}",
            msg.1
        );
        assert!(msg.1.contains("N0=小红"), "AT 列表应记录昵称：{}", msg.1);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 库初始化生成默认词库：账号已启用且目录不存在时，用本库 `res/QQBot.n` 写
    /// `<词库>/dic/dic.n` 与空 `admin.txt`；目录已存在时不再改动（不覆盖用户词库）。
    #[test]
    fn qq_lib_init_creates_default_dic_from_res() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let acc =
            std::env::temp_dir().join(format!("nebula_qqinit_{}_{}", std::process::id(), uniq));
        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ.启用" => "true".to_string(),
                "QQ.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        let entry = dir.join("main.n");
        let text = std::fs::read_to_string(&entry).unwrap();
        let dic = NebulaDic::from_text(&entry.to_string_lossy(), &text);
        dic.val
            .scope
            .set("库目录", Value::Str(dir.to_string_lossy().to_string()));
        let _ = nebula_engine::dic_run(&dic, nebula_engine::model::INIT_TRIGGER);

        let dic_file = acc.join("dic").join("dic.n");
        let got = std::fs::read_to_string(&dic_file).expect("应生成默认词库");
        let res = std::fs::read_to_string(dir.join("res").join("QQBot.n")).unwrap();
        assert_eq!(got, res, "默认词库应取自 res/QQBot.n");
        assert!(acc.join("admin.txt").is_file(), "应创建 admin.txt");

        // 账号目录已存在时不再覆盖用户词库。
        std::fs::write(&dic_file, "用户词库").unwrap();
        let _ = nebula_engine::dic_run(&dic, nebula_engine::model::INIT_TRIGGER);
        assert_eq!(
            std::fs::read_to_string(&dic_file).unwrap(),
            "用户词库",
            "已有目录不应被覆盖"
        );

        let _ = std::fs::remove_dir_all(&acc);
    }

    /// 交互事件（按钮）：`c2c` 场景以**私聊**回复；回复后 `PUT /interactions/{id}` 回执
    /// （码由用户词库 `$机.设置状态 <码>$` 提供，写入库模块状态）。
    #[test]
    fn qq_interaction_c2c_and_ack() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqitr_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        // 登记内嵌机器人库资产：库种子 + 资源词库（用户侧类在各自库目录的子库内）。
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("按钮.n"),
            "$引入 bot-qq/client$\n\n[按钮事件]确认操作\n收到\n机:$new QQ官方$\n$机.设置状态 4$\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "QQ6.启用" => "true".to_string(),
                "QQ6.APPID" => "102000001".to_string(),
                "QQ6.密钥" => "0123456789abcdef0123456789abcdef".to_string(),
                "QQ6.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m40"}"#.to_string()))
        });
        nebula_engine::funcs::register("访问方法", 4, false, |d: &mut DicInputs| {
            POSTS.lock().unwrap().push((
                d.inputs.string(2),
                d.inputs.string(3),
                d.inputs.string(4),
            ));
            Ok(Value::Str("{}".to_string()))
        });

        // 交互事件（按钮，type=11，scene=c2c）：button_data 带 `/` 前缀。
        let ev = r#"{"op":0,"t":"INTERACTION_CREATE","id":"IT1","d":{"id":"IT1","type":11,"scene":"c2c","user_openid":"u9","data":{"resolved":{"button_data":"/确认操作"}}}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ6", "1700000040", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ6".to_string())];
        let resp = dispatch(&dir, "webhook.n", "事件", &args, &req);
        assert_eq!(String::from_utf8_lossy(&resp.body), "Bot Message");

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let reply = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts:?}"));
        assert_eq!(
            reply.0, "https://api.sgroup.qq.com/v2/users/u9/messages",
            "c2c 交互事件应以私聊回复：{posts:?}"
        );
        assert!(reply.1.contains("收到"), "正文应来自用户词库：{}", reply.1);
        let ack = posts
            .iter()
            .find(|p| p.0.ends_with("/interactions/IT1"))
            .unwrap_or_else(|| panic!("应交回执：{posts:?}"));
        assert!(
            ack.1.contains("\"code\":4"),
            "回执码应取自 `$机.设置状态`：{}",
            ack.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// AT 兼容的两个分支：关闭时**不**剥离开头 `@昵称`（触发词照原样给词库）、开启时剥离并**反转** AT 列表。
    ///
    /// 断言用 `%触发词%`（子词库收到的触发词文本）回显，避免依赖「触发词里带 `@`」这类边界写法。
    #[test]
    fn qq_at_compat_off_and_reversed_list() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqat2_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("艾特2.n"),
            "\n.*你好\nT=%触发词%|AT0=%AT0%|N0=%AtName0%|AT1=%AT1%|N1=%AtName1%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        // 兼容开关由 `读配置` 桩决定：先关（不剥离），再开（剥离 + 反转）。
        qq_test_config_stub("QQ8", &acc_s, "false");
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m50"}"#.to_string()))
        });

        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ8".to_string())];
        let send = |ev: &str, ts: &str| {
            let req = HttpRequest {
                method: "POST".to_string(),
                path: "/qq".to_string(),
                query: HashMap::new(),
                headers: qq_signed_headers("QQ8", ts, ev),
                body: ev.as_bytes().to_vec(),
                remote_addr: "127.0.0.1".to_string(),
            };
            let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);
        };

        // ① 兼容关闭：`<@u2> 你好` → `@小红 你好`，开头 `@昵称` 保留（触发词原样）。
        let ev1 = r#"{"op":0,"t":"GROUP_MESSAGE_CREATE","d":{"id":"M50","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"<@u2> 你好","mentions":[{"id":"u2","username":"小红"}]}}"#;
        send(ev1, "1700000050");
        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts:?}"));
        assert!(
            msg.1.contains("T=@小红 你好|"),
            "兼容关闭时不应剥离开头 @昵称：{}",
            msg.1
        );

        // ② 兼容开启：两个 @ → 去开头提及后触发词为 `你好`，AT 列表反转（AT0 指向最后一个 @）。
        qq_test_config_stub("QQ8", &acc_s, "true");
        let ev2 = r#"{"op":0,"t":"GROUP_MESSAGE_CREATE","d":{"id":"M51","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"<@u1> <@u2> 你好","mentions":[{"id":"u1","username":"甲"},{"id":"u2","username":"乙"}]}}"#;
        send(ev2, "1700000051");
        let posts2 = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg2 = posts2
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts2:?}"));
        assert!(
            msg2.1.contains("T=你好|"),
            "兼容开启时应剥离开头 @昵称：{}",
            msg2.1
        );
        assert!(
            msg2.1.contains("AT0=u2"),
            "AT0 应指向最后一个 @：{}",
            msg2.1
        );
        assert!(
            msg2.1.contains("N0=乙"),
            "AT0 昵称应取最后一个 @：{}",
            msg2.1
        );
        assert!(
            msg2.1.contains("AT1=u1"),
            "AT1 应为倒数第二个 @：{}",
            msg2.1
        );
        assert!(
            msg2.1.contains("N1=甲"),
            "AT1 昵称应为倒数第二个 @：{}",
            msg2.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// AT 替换：`<@id>` 与 `<@!id>` 两种写法都会换成 `@昵称`；频道消息去掉开头 `<@!数字>` 提及。
    #[test]
    fn qq_at_variants_and_channel_mention() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqat3_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(acc.join("dic").join("变体.n"), "\n.*你好\nT=%触发词%\n").unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        qq_test_config_stub("QQ9", &acc_s, "false");
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m60"}"#.to_string()))
        });

        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ9".to_string())];
        let send = |ev: &str, ts: &str| {
            let req = HttpRequest {
                method: "POST".to_string(),
                path: "/qq".to_string(),
                query: HashMap::new(),
                headers: qq_signed_headers("QQ9", ts, ev),
                body: ev.as_bytes().to_vec(),
                remote_addr: "127.0.0.1".to_string(),
            };
            let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);
        };

        // ① `<@!id>` 形式（带感叹号）同样替换成 `@昵称`（兼容关闭 → 触发词保留）。
        let ev1 = r#"{"op":0,"t":"GROUP_MESSAGE_CREATE","d":{"id":"M60","group_openid":"g1","author":{"member_openid":"u1","username":"小明"},"content":"<@!u2> 你好","mentions":[{"id":"u2","username":"小红"}]}}"#;
        send(ev1, "1700000060");
        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts:?}"));
        assert!(
            msg.1.contains("T=@小红 你好"),
            "`<@!id>` 应替换为 `@昵称`：{}",
            msg.1
        );

        // ② 频道消息：去掉开头 `<@!数字>` 提及（`<@!abc>` 非数字则不剥离）。
        let ev2 = r#"{"op":0,"t":"MESSAGE_CREATE","d":{"id":"M61","channel_id":"c1","guild_id":"gy1","author":{"id":"u3","username":"丙"},"content":"<@!123> 你好"}}"#;
        send(ev2, "1700000061");
        let posts2 = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg2 = posts2
            .iter()
            .find(|p| p.0.ends_with("/channels/c1/messages"))
            .unwrap_or_else(|| panic!("频道消息应回频道：{posts2:?}"));
        assert!(
            msg2.1.contains("T=你好"),
            "频道消息应去掉开头 `<@!数字>` 提及：{}",
            msg2.1
        );

        let ev3 = r#"{"op":0,"t":"MESSAGE_CREATE","d":{"id":"M62","channel_id":"c1","guild_id":"gy1","author":{"id":"u3","username":"丙"},"content":"<@!abc> 你好"}}"#;
        send(ev3, "1700000062");
        let posts3 = std::mem::take(&mut *POSTS.lock().unwrap());
        let msg3 = posts3
            .iter()
            .find(|p| p.0.ends_with("/channels/c1/messages"))
            .unwrap_or_else(|| panic!("频道消息应回频道：{posts3:?}"));
        assert!(
            msg3.1.contains("T=<@!abc> 你好"),
            "非数字提及不应剥离：{}",
            msg3.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 交互事件的两个分支：快捷菜单（type=12 → `[菜单事件]<功能ID>`）与**未调用** `$机.设置状态` 时回执码默认 `0`。
    #[test]
    fn qq_interaction_menu_event_and_default_code() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqitr2_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        // 注意：本词库**不**调用 `$机.设置状态`，用于验证回执码默认 `0`。
        std::fs::write(
            acc.join("dic").join("菜单.n"),
            "\n[菜单事件]帮助\n来源=%来源% 功能=%功能ID%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        qq_test_config_stub("QQ10", &acc_s, "true");
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m70"}"#.to_string()))
        });
        nebula_engine::funcs::register("访问方法", 4, false, |d: &mut DicInputs| {
            POSTS.lock().unwrap().push((
                d.inputs.string(2),
                d.inputs.string(3),
                d.inputs.string(4),
            ));
            Ok(Value::Str("{}".to_string()))
        });

        let ev = r#"{"op":0,"t":"INTERACTION_CREATE","id":"IT2","d":{"id":"IT2","type":12,"group_openid":"g2","user_openid":"u9","data":{"resolved":{"feature_id":"帮助"}}}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ10", "1700000070", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ10".to_string())];
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let reply = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts:?}"));
        assert_eq!(
            reply.0, "https://api.sgroup.qq.com/v2/groups/g2/messages",
            "快捷菜单无 c2c 场景应以群聊回复：{posts:?}"
        );
        assert!(
            reply.1.contains("来源=快捷菜单"),
            "`%来源%` 应为快捷菜单：{}",
            reply.1
        );
        assert!(
            reply.1.contains("功能=帮助"),
            "`%功能ID%` 应为 feature_id：{}",
            reply.1
        );
        let ack = posts
            .iter()
            .find(|p| p.0.ends_with("/interactions/IT2"))
            .unwrap_or_else(|| panic!("应交回执：{posts:?}"));
        assert!(
            ack.1.contains("\"code\":0"),
            "未设置状态时回执码应为 0：{}",
            ack.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 回归：**群/交互事件注入 `%功能ID%`**（快捷菜单 `feature_id`）。
    ///
    /// 曾经的缺陷：`群事件` 漏注入全局变量 `功能ID`，词库里的 `%功能ID%` 不被替换、原样输出。
    /// 本用例同时盯住同批注入的 `%来源%` / `%群号%` / `%QQ%`，防止整段注入被误删。
    #[test]
    fn qq_interaction_feature_id_injected() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_qqfid_{}_{}", std::process::id(), uniq));
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);
        let (libs, _) = sync_libs();
        let dir = libs.join("bot-qq");
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("功能.n"),
            "\n[菜单事件]菜单帮助\n来源=%来源% 功能ID=%功能ID% 群号=%群号% QQ=%QQ%\n",
        )
        .unwrap();
        let acc_s = acc.to_string_lossy().to_string();

        qq_test_config_stub("QQ11", &acc_s, "true");
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            let url = d.inputs.string(1);
            POSTS
                .lock()
                .unwrap()
                .push((url.clone(), d.inputs.string(2), d.inputs.string(3)));
            if url.contains("getAppAccessToken") {
                return Ok(Value::Str(
                    r#"{"access_token":"TOK","expires_in":"7200"}"#.to_string(),
                ));
            }
            Ok(Value::Str(r#"{"id":"m80"}"#.to_string()))
        });
        nebula_engine::funcs::register("访问方法", 4, false, |d: &mut DicInputs| {
            POSTS.lock().unwrap().push((
                d.inputs.string(2),
                d.inputs.string(3),
                d.inputs.string(4),
            ));
            Ok(Value::Str("{}".to_string()))
        });

        // 快捷菜单回调：type=12 + `data.resolved.feature_id`。
        let ev = r#"{"op":0,"t":"INTERACTION_CREATE","id":"IT3","d":{"id":"IT3","type":12,"group_openid":"g3","user_openid":"u8","data":{"resolved":{"feature_id":"菜单帮助"}}}}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/qq".to_string(),
            query: HashMap::new(),
            headers: qq_signed_headers("QQ11", "1700000080", ev),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };
        let args: Vec<(String, String)> = vec![("节".to_string(), "QQ11".to_string())];
        let _ = dispatch(&dir, "webhook.n", "事件", &args, &req);

        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        let reply = posts
            .iter()
            .find(|p| p.0.ends_with("/messages"))
            .unwrap_or_else(|| panic!("应回复：{posts:?}"));
        assert!(
            reply.1.contains("功能ID=菜单帮助"),
            "`%功能ID%` 应注入 feature_id：{}",
            reply.1
        );
        assert!(
            !reply.1.contains("%功能ID%"),
            "`%功能ID%` 不应原样输出（漏注入即回归）：{}",
            reply.1
        );
        assert!(
            reply.1.contains("来源=快捷菜单"),
            "`%来源%` 应注入：{}",
            reply.1
        );
        assert!(reply.1.contains("群号=g3"), "`%群号%` 应注入：{}", reply.1);
        assert!(
            reply.1.contains("QQ=u8"),
            "`%QQ%` 应注入交互用户：{}",
            reply.1
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 端到端：`bot-napcat` 插件的 NapCat 库 —— HTTP 回调（`POST /napcat`）与反向 WS 会话词库。
    ///
    /// 覆盖：事件解析 → 白名单（`groups.txt`）→ 执行账号词库（`<词库>/dic/*.n`）→ 经用户侧 `NapCat` 类
    /// 走 HTTP API 回复；`main` 按 `NapCat.访问路径` 用 `$创建WS` 挂载反向 WS；`[内部]连接成功` 回报连接状态。
    #[test]
    fn napcat_callback_and_reverse_ws() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        static POSTS: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
        let _g = serial();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_napcat_{}_{}", std::process::id(), uniq));

        // 登记内嵌机器人库资产（库种子 + 资源词库；用户侧类在各自库目录的子库内）。
        nebula_engine::init();
        nebula_engine::imports::register_lib_packages(&crate::assets::ASSETS);

        let (libs, updated) = sync_libs();
        assert!(
            updated.contains(&"bot-napcat".to_string()),
            "应同步 bot-napcat"
        );
        let dir = libs.join("bot-napcat");
        let m = meta::read(&dir).expect("应读到 NapCat 词库信息");
        assert_eq!(m.routes.len(), 1, "一个 NapCat 回调");
        assert!(
            m.routes.iter().any(|r| r.path == "/napcat"),
            "应声明 POST /napcat"
        );
        // 账号目录：白名单放行全部、空主人表、一个用户词库。
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(acc.join("groups.txt"), "all").unwrap();
        std::fs::write(acc.join("admin.txt"), "").unwrap();
        std::fs::write(acc.join("dic").join("user.n"), "\n你好\n收到=%QQ%@%群号%\n").unwrap();
        let acc_s = acc.to_string_lossy().to_string();
        let acc_cfg = acc_s.clone();

        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "NapCat.词库" => acc_cfg.clone(),
                "NapCat.发送消息接口" => "http://127.0.0.1:3000".to_string(),
                "NapCat.密钥" => "SEC".to_string(),
                "NapCat.访问路径" => "/napcat".to_string(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });
        nebula_engine::funcs::register("访问POST", 3, false, |d: &mut DicInputs| {
            POSTS.lock().unwrap().push((
                d.inputs.string(1),
                d.inputs.string(2),
                d.inputs.string(3),
            ));
            Ok(Value::Str(
                r#"{"status":"ok","data":{"message_id":1}}"#.to_string(),
            ))
        });

        let ev = r#"{"post_type":"message","message_type":"group","sub_type":"normal","self_id":10000,"user_id":1,"group_id":123456,"message_id":9,"raw_message":"你好","group_name":"测试群","sender":{"user_id":"1","nickname":"小明","card":"","role":"member"},"message":[{"type":"text","data":{"text":"你好"}}]}"#;
        let req = HttpRequest {
            method: "POST".to_string(),
            path: "/napcat".to_string(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: ev.as_bytes().to_vec(),
            remote_addr: "127.0.0.1".to_string(),
        };

        // ① HTTP 回调：群消息 → 执行用户词库 → 经 HTTP API 回复；响应固定 `{}`。
        let resp = dispatch(&dir, "webhook.n", "事件", &[], &req);
        assert_eq!(
            String::from_utf8_lossy(&resp.body),
            "{}",
            "回调响应应固定为 {{}}"
        );
        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        assert_eq!(posts.len(), 1, "应发一次回复：{posts:?}");
        assert_eq!(posts[0].0, "http://127.0.0.1:3000/send_group_msg");
        assert!(
            posts[0].2.contains("Bearer SEC"),
            "应带 Authorization：{}",
            posts[0].2
        );
        assert!(
            posts[0].1.contains("\"group_id\":123456"),
            "应发到群：{}",
            posts[0].1
        );
        assert!(
            posts[0].1.contains("收到=1@123456"),
            "正文应来自用户词库：{}",
            posts[0].1
        );

        // ② 白名单：群不在 `groups.txt` 时拦截，不执行也不回复。
        std::fs::write(acc.join("groups.txt"), "999").unwrap();
        let _ = dispatch(&dir, "webhook.n", "事件", &[], &req);
        assert_eq!(POSTS.lock().unwrap().len(), 0, "白名单未命中时不应回复");
        std::fs::write(acc.join("groups.txt"), "all").unwrap();

        // ②' 外部词库（宿主下发：虚拟路径为执行上下文、真实路径为内容来源）也会被遍历执行。
        let ext_real = base.join("云词库.n");
        std::fs::write(&ext_real, "\n你好\n外部=%QQ%\n").unwrap();
        let ext_virtual = acc
            .join("dic")
            .join("云词库.n")
            .to_string_lossy()
            .into_owned();
        nebula_engine::runtime_bus::set_extra_dics(
            &acc_s,
            vec![(ext_virtual, ext_real.to_string_lossy().into_owned())],
        );
        let _ = dispatch(&dir, "webhook.n", "事件", &[], &req);
        let posts = std::mem::take(&mut *POSTS.lock().unwrap());
        assert_eq!(posts.len(), 2, "账号词库 + 外部词库各回一条：{posts:?}");
        assert!(
            posts.iter().any(|p| p.1.contains("收到=1@123456")),
            "本地词库输出：{posts:?}"
        );
        assert!(
            posts.iter().any(|p| p.1.contains("外部=1")),
            "外部词库输出：{posts:?}"
        );
        nebula_engine::runtime_bus::set_extra_dics(&acc_s, Vec::new());

        // ③ 反向 WS：库入口的 `[f]初始化` 按 `NapCat.访问路径` 挂载会话词库
        // （等价于词库里写 `$引入 bot-napcat$`；引擎会注入 `库名` / `库目录`）。
        let entry = dir.join("main.n");
        let entry_text = std::fs::read_to_string(&entry).unwrap();
        let entry_dic = NebulaDic::from_text(&entry.to_string_lossy(), &entry_text);
        entry_dic
            .val
            .scope
            .set("库名", nebula_engine::Value::Str("bot-napcat".to_string()));
        entry_dic.val.scope.set(
            "库目录",
            nebula_engine::Value::Str(dir.to_string_lossy().into_owned()),
        );
        nebula_engine::dic_run(&entry_dic, nebula_engine::model::INIT_TRIGGER);
        assert!(
            nebula_engine::httpd::routes().find_ws("/napcat").is_some(),
            "应挂载 /napcat 反向 WS"
        );

        let ws_path = dir.join("ws.n");
        let ws_text = std::fs::read_to_string(&ws_path).unwrap();
        let ws_dic = NebulaDic::from_text(&ws_path.to_string_lossy(), &ws_text);
        nebula_engine::runner::dic_run_private(&ws_dic, "连接成功");
        assert!(bot_online("napcat", "NapCat"), "连接成功应回报已连接");
        // 会话词库的 `[函数]消息` 收到消息原文（实参）→ 分发事件 → 回复。
        let _ = nebula_engine::runner::call_func(&ws_dic, "消息", &[ev.to_string()]);
        assert_eq!(POSTS.lock().unwrap().len(), 1, "反向 WS 消息应触发回复");
        nebula_engine::runner::dic_run_private(&ws_dic, "断开连接");
        assert!(!bot_online("napcat", "NapCat"), "断开连接应回报未连接");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 事件订阅链路：`监听:` 声明的词库文件被事件触发，输出 JSON 即事件结果。
    #[test]
    fn dic_plugin_event_listener() {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_dicapi_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join("api.n"),
            "\n接口\n{\"status\":\"ok\",\"echo\":\"%事件名%\",\"n\":%事件数据%}\n",
        )
        .unwrap();

        nebula_engine::init();
        register_api_listener("probe_api", &base, "api.n", "接口");

        let outs = nebula_engine::runtime_bus::emit("probe_api", &serde_json::json!(7));
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0]["echo"], serde_json::json!("probe_api"));
        assert_eq!(outs[0]["n"], serde_json::json!(7));
        assert_eq!(outs[0]["status"], serde_json::json!("ok"));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// `监听:` 内部统一走指针后仍保留旧语义：
    /// `%接口数据%` 兼容变量、非 JSON 输出与文件缺失都按错误回传。
    #[test]
    fn dic_plugin_event_listener_keeps_legacy_semantics() {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_dicapi2_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join("api.n"),
            "\n接口\n{\"ok\":true,\"n\":%接口数据%}\n",
        )
        .unwrap();

        nebula_engine::init();
        register_api_listener("probe_legacy", &base, "api.n", "接口");

        let outs = nebula_engine::runtime_bus::emit("probe_legacy", &serde_json::json!(9));
        assert_eq!(outs[0]["n"], serde_json::json!(9), "旧变量 %接口数据% 应可用");

        // 非 JSON 输出 → 错误回传。
        std::fs::write(base.join("api.n"), "\n接口\n纯文本\n").unwrap();
        let outs = nebula_engine::runtime_bus::emit("probe_legacy", &serde_json::json!(9));
        assert_eq!(outs[0]["status"], serde_json::json!("error"));
        assert_eq!(
            outs[0]["error"],
            serde_json::json!("监听输出不是合法 JSON")
        );

        // 文件缺失 → 错误回传。
        std::fs::remove_file(base.join("api.n")).unwrap();
        let outs = nebula_engine::runtime_bus::emit("probe_legacy", &serde_json::json!(9));
        let err = outs[0]["error"].as_str().unwrap_or("");
        assert!(err.contains("词库文件缺失"), "应回传文件缺失：{err}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 注入类 `词库函数.列表`：读目标词库并返回其 `函数` / `公开函数` 清单（`[{"name","rule"}]`）。
    #[test]
    fn func_list_class_lists_target_functions() {
        let _g = serial();
        nebula_engine::init();
        crate::register_packages();

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_funclist_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        let target = base.join("user.n");
        std::fs::write(
            &target,
            "\n[函数]打招呼(参数1)\n你好%参数1%\n\n[公开函数]相减(参数1,参数2)\n差=%参数1%-%参数2%\n",
        )
        .unwrap();

        let src = format!(
            "\n[f]main\nP:$new 词库函数$\n$P.列表 {}$\n",
            target.to_string_lossy()
        );
        let d = NebulaDic::from_text("api.n", &src);
        let out = nebula_engine::dic_run(&d, "main");
        let v: serde_json::Value = serde_json::from_str(out.trim()).expect("应为 JSON 数组");
        let arr = v.as_array().expect("应为数组");
        assert!(
            arr.iter()
                .any(|x| x["name"] == "打招呼" && x["rule"] == "参数1"),
            "应含私有函数：{out}"
        );
        assert!(
            arr.iter().any(|x| x["name"] == "相减" && x["rule"] == "参数1,参数2"),
            "应含公开函数：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 沙箱按 `func`/`args` 调用：`NapCat协议.沙箱运行` 读 func+args → `$执行词库函数` 调用目标函数，
    /// 输出包装为文本回复记录。
    #[test]
    fn napcat_sandbox_calls_function_by_name_and_args() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, updated) = sync_libs();
        assert!(
            updated.contains(&"bot-napcat".to_string()),
            "应同步 bot-napcat"
        );
        let dir = libs.join("bot-napcat");
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_ncsandbox_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        let user = base.join("user.n");
        std::fs::write(&user, "\n[函数]测试(参数1)\n你好%参数1%\n").unwrap();

        let acc = base.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "NapCat.词库" => acc.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        // 数据 JSON：dic_file 指定目标文件、func 指定函数、args 为实参数组。
        // 用 serde_json 生成以保证 Windows 路径的反斜杠被正确转义。
        let data = serde_json::json!({
            "dic": base.to_string_lossy(),
            "dic_file": user.to_string_lossy(),
            "func": "测试",
            "args": ["世界"],
        })
        .to_string();
        let lib_path = dir.join("protocol/main.n");
        let mut txt = std::fs::read_to_string(&lib_path).unwrap();
        // 协议库的发送依赖同包模块 `client`：按生产里的用法先引入（注入全局变量 `数据`）。
        txt = format!("$引入 bot-napcat/client$\n\n{txt}");
        // 追加一个触发词，调用类的 `沙箱运行` 方法（注入全局变量 `数据`）。
        txt.push_str("\n沙箱测试\nN:$new NapCat协议$\n$N.沙箱运行 %数据%$\n");
        let d = NebulaDic::from_text(&lib_path.to_string_lossy(), &txt);
        d.val.scope.set("数据", Value::Str(data));
        let out = nebula_engine::dic_run(&d, "沙箱测试");

        let v: serde_json::Value = serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("沙箱输出应为 JSON：{e}，原文 {out}"));
        assert_eq!(v["status"], serde_json::json!("ok"));
        let msgs = v["messages"].as_array().expect("messages 应为数组");
        assert!(
            msgs.iter()
                .any(|m| m["type"] == "text" && m["content"] == "你好世界"),
            "函数输出应包装为文本回复：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 面板沙箱「模拟消息分发」路径（不给 `func` 时）：`创建执行` + 逐个注入上下文 + `执行文件`
    /// 跑账号词库，命中触发词后把回复记入沙箱记录（不真发）。
    #[test]
    fn napcat_sandbox_message_dispatch_injects_context() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, _updated) = sync_libs();
        let dir = libs.join("bot-napcat");
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!(
            "nebula_ncsandboxmsg_{}_{}",
            std::process::id(),
            uniq
        ));
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("测试.n"),
            "\nping\npong（群号=%群号%）\n",
        )
        .unwrap();

        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "NapCat.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        let data = serde_json::json!({
            "dic": acc.to_string_lossy().replace('\\', "/"),
            "dic_file": acc.join("dic").join("测试.n").to_string_lossy().replace('\\', "/"),
            "msg": "ping",
            "group_id": 123456,
            "user_id": 10001,
        })
        .to_string();
        let lib_path = dir.join("protocol/main.n");
        let mut txt = std::fs::read_to_string(&lib_path).unwrap();
        // 协议库的发送依赖同包模块 `client`：按生产里的用法先引入（注入全局变量 `数据`）。
        txt = format!("$引入 bot-napcat/client$\n\n{txt}");
        txt.push_str("\n沙箱测试\nN:$new NapCat协议$\n$N.沙箱运行 %数据%$\n");
        let d = NebulaDic::from_text(&lib_path.to_string_lossy(), &txt);
        d.val.scope.set("数据", Value::Str(data));
        let out = nebula_engine::dic_run(&d, "沙箱测试");

        let v: serde_json::Value = serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("沙箱输出应为 JSON：{e}，原文 {out}"));
        let msgs = v["messages"].as_array().expect("messages 应为数组");
        assert!(
            msgs.iter().any(|m| m["content"]
                .as_str()
                .unwrap_or("")
                .contains("pong（群号=123456）")),
            "应逐项注入上下文并跑账号词库：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    fn collect_n_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_n_files(&p, out);
            } else if p.extension().and_then(|x| x.to_str()) == Some("n") {
                out.push(p);
            }
        }
    }

    /// 机器人库语法守卫：全部 `.n` 使用默认的 Nebula2 缩进语法，
    /// 不得残留 `如果>` / `<如果` / `>否则`，且编译不产生缩进诊断（NEB0011）。
    #[test]
    fn bot_libs_use_indent_if_syntax() {
        let _g = serial();
        let (libs, _updated) = sync_libs();
        let mut files = Vec::new();
        for e in std::fs::read_dir(libs).unwrap().flatten() {
            let p = e.path();
            if p.is_dir()
                && p.file_name()
                    .and_then(|x| x.to_str())
                    .is_some_and(|n| n.starts_with("bot-"))
            {
                collect_n_files(&p, &mut files);
            }
        }
        assert!(files.len() >= 20, "机器人库文件过少：{}", files.len());
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("如果>"), "{} 残留 `如果>`", path.display());
            assert!(!text.contains("<如果"), "{} 残留 `<如果`", path.display());
            assert!(!text.contains(">否则"), "{} 残留 `>否则`", path.display());
            let lines = nebula_engine::util::split_lines(text.as_bytes());
            let bv = nebula_engine::parser::build_dic(&path.to_string_lossy(), &lines);
            let bad: Vec<&nebula_engine::model::BuildWarning> =
                bv.warnings.iter().filter(|w| w.code == "NEB0011").collect();
            assert!(
                bad.is_empty(),
                "{} 存在缩进诊断：{:?}",
                path.display(),
                bad.iter()
                    .map(|w| (w.line, w.text.clone()))
                    .collect::<Vec<_>>()
            );
            assert!(bv.indent_if, "{} 未按默认 Nebula2 语法编译", path.display());
        }
    }

    /// 面板沙箱（`secluded_sandbox_run`，消息分发路径）：`创建执行` + 逐个注入 + `执行文件`，
    /// 发送经 `Secluded` 类的 `发报` 拦截记录。
    #[test]
    fn secluded_sandbox_message_dispatch_injects_context() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, _updated) = sync_libs();
        let dir = libs.join("bot-secluded");
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_secsandbox_{}_{}", std::process::id(), uniq));
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("测试.n"),
            "\nping\npong-secluded（群号=%群号%）\n",
        )
        .unwrap();

        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "Secluded.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        let data = serde_json::json!({
            "dic": acc.to_string_lossy().replace('\\', "/"),
            "msg": "ping",
            "group_id": 123456,
            "user_id": 10001,
        })
        .to_string();
        let api = dir.join("panel.n");
        let d = NebulaDic::from_file(&api.to_string_lossy()).unwrap();
        d.val.scope.set("接口数据", Value::Str(data));
        let out = nebula_engine::runner::call_func(&d, "沙箱", &[]);

        let v: serde_json::Value = serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("沙箱输出应为 JSON：{e}，原文 {out}"));
        let msgs = v["messages"].as_array().expect("messages 应为数组");
        assert!(
            msgs.iter().any(|m| m["content"]
                .as_str()
                .unwrap_or("")
                .contains("pong-secluded（群号=123456）")),
            "应逐项注入上下文并跑账号词库：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 面板沙箱（`yunhu_sandbox_run`）：`创建执行` + 逐个注入 + `执行文件`（`dic` 为 `.nv` 单文件），
    /// 发送经 `云湖` 类的 `发送` 拦截记录。
    #[test]
    fn yunhu_sandbox_message_dispatch_injects_context() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, _updated) = sync_libs();
        let dir = libs.join("bot-yunhu");

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_yhsandbox_{}_{}", std::process::id(), uniq));
        std::fs::create_dir_all(&base).unwrap();
        let user = base.join("dic.nv");
        std::fs::write(&user, "\nping\npong-yunhu（群号=%群号%）\n").unwrap();

        let user_s = user.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "云湖.词库" => user_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        let data = serde_json::json!({
            "dic": user.to_string_lossy().replace('\\', "/"),
            "msg": "ping",
            "group_id": 123456,
            "user_id": 10001,
        })
        .to_string();
        let api = dir.join("panel.n");
        let d = NebulaDic::from_file(&api.to_string_lossy()).unwrap();
        d.val.scope.set("接口数据", Value::Str(data));
        let out = nebula_engine::runner::call_func(&d, "沙箱", &[]);

        let v: serde_json::Value = serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("沙箱输出应为 JSON：{e}，原文 {out}"));
        let msgs = v["messages"].as_array().expect("messages 应为数组");
        assert!(
            msgs.iter().any(|m| m["content"]
                .as_str()
                .unwrap_or("")
                .contains("pong-yunhu（群号=123456）")),
            "应逐项注入上下文并跑用户词库：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 面板沙箱（`feishu_sandbox_run`）：`创建执行` + 逐个注入 + `执行文件`，
    /// 发送经 `飞书` 类的 `发送`（`/im/v1/messages`）拦截记录。
    #[test]
    fn feishu_sandbox_message_dispatch_injects_context() {
        use nebula_engine::inputs::DicInputs;
        use nebula_engine::Value;

        let _g = serial();
        nebula_engine::init();
        let (libs, _updated) = sync_libs();
        let dir = libs.join("bot-feishu");

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base =
            std::env::temp_dir().join(format!("nebula_fssandbox_{}_{}", std::process::id(), uniq));
        let acc = base.join("acc");
        std::fs::create_dir_all(acc.join("dic")).unwrap();
        std::fs::write(
            acc.join("dic").join("测试.n"),
            "\nping\npong-feishu（群号=%群号%）\n",
        )
        .unwrap();

        let acc_s = acc.to_string_lossy().to_string();
        nebula_engine::funcs::register("读配置", 3, false, move |d: &mut DicInputs| {
            let v = match d.inputs.string(2).as_str() {
                "飞书.词库" => acc_s.clone(),
                _ => String::new(),
            };
            Ok(Value::Str(v))
        });

        let data = serde_json::json!({
            "dic": acc.to_string_lossy().replace('\\', "/"),
            "msg": "ping",
            "group_id": "oc_sandbox_test",
            "user_id": "ou_sandbox_test",
        })
        .to_string();
        let api = dir.join("panel.n");
        let d = NebulaDic::from_file(&api.to_string_lossy()).unwrap();
        d.val.scope.set("接口数据", Value::Str(data));
        let out = nebula_engine::runner::call_func(&d, "沙箱", &[]);

        let v: serde_json::Value = serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("沙箱输出应为 JSON：{e}，原文 {out}"));
        let msgs = v["messages"].as_array().expect("messages 应为数组");
        assert!(
            msgs.iter().any(|m| m["content"]
                .as_str()
                .unwrap_or("")
                .contains("pong-feishu（群号=oc_sandbox_test）")),
            "应逐项注入上下文并跑用户词库：{out}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
