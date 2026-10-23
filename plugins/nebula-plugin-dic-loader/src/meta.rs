//! 库元信息：从 `main.n` 的 `[函数]词库信息` 读取。
//!
//! 除引擎约定的 `名称` / `描述` / `价格` 外，加载器另用这几个键承载库能力：
//!   - `版本`：版本号；启动时与库目录里的版本比对，不同则整体覆盖更新；
//!   - `菜单`：`id|标题|图标|分组|顺序`（可选，并入面板左侧导航）；
//!   - `路由`：`方法 路径 词库文件 [触发词]`，多条用 `;` 分隔（登记到面板全局路由表）；
//!   - `监听`：`事件名 词库文件 [函数名]`，多条用 `;` 分隔（游戏引擎式事件订阅：面板发事件，
//!     库监听执行；优先按 `[函数]名` 调用，旧库仍是触发词时自动回退）。旧写法 `接口` 仍兼容。

use std::path::Path;

use nebula_engine::runner::NebulaDic;

/// 面板菜单声明（对应 `MenuItem`）。
#[derive(Debug, Clone, Default)]
pub struct Menu {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub group: String,
    pub order: i64,
}

/// 一条路由声明。
#[derive(Debug, Clone)]
pub struct Route {
    pub method: String,
    pub path: String,
    pub file: String,
    pub trigger: String,
    /// 附加参数（`键=值`）：命中请求时作为全局变量注入词库（如 `节=QQ官方2`）。
    pub args: Vec<(String, String)>,
}

/// 一条面板 API 声明。
#[derive(Debug, Clone)]
pub struct Api {
    pub type_name: String,
    pub file: String,
    pub trigger: String,
}

/// 库元信息。
#[derive(Debug, Clone)]
pub struct Meta {
    pub name: String,
    pub version: String,
    pub desc: String,
    pub menu: Option<Menu>,
    pub routes: Vec<Route>,
    pub apis: Vec<Api>,
}

impl Default for Meta {
    fn default() -> Self {
        Meta {
            name: String::new(),
            version: String::new(),
            desc: String::new(),
            menu: None,
            routes: Vec::new(),
            apis: Vec::new(),
        }
    }
}

/// 从库目录的 `main.n` 读取元信息（目录名作缺省名称）。
pub fn read(dir: &Path) -> Option<Meta> {
    let fallback = dir.file_name()?.to_string_lossy().into_owned();
    read_file(&dir.join("main.n"), &fallback)
}

/// 从指定 `main.n` 读取元信息；`fallback_name` 为 `名称` 缺省时的取值。
///
/// 磁盘优先；文件缺失时回退插件内嵌的库种子（内置库不落盘）。
pub fn read_file(main_n: &Path, fallback_name: &str) -> Option<Meta> {
    let text = nebula_engine::imports::read_app_text(&main_n.to_string_lossy())?;
    read_text(&text, fallback_name)
}

/// 从入口词库文本读取元信息（内置库内容取自内存种子，没有磁盘文件）。
pub fn read_text(text: &str, fallback_name: &str) -> Option<Meta> {
    let dic = NebulaDic::from_text("main.n", text);
    let info = dic.read_info_all().ok()?;
    let get = |k: &str| {
        info.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let mut m = Meta::default();
    m.name = {
        let n = get("名称");
        if n.is_empty() {
            fallback_name.to_string()
        } else {
            n
        }
    };
    m.version = get("版本");
    m.desc = get("描述");
    m.menu = parse_menu(&get("菜单"));
    m.routes = parse_routes(&get("路由"));
    // 优先读新写法 `监听`；旧库仍写 `接口` 时兼容。
    let listeners = {
        let v = get("监听");
        if v.is_empty() {
            get("接口")
        } else {
            v
        }
    };
    m.apis = parse_apis(&listeners);
    Some(m)
}

/// 解析 `菜单`：`id|标题|图标|分组|顺序`；只给 4 段时按 `分组|标题|图标|顺序`（id 取标题）。
fn parse_menu(val: &str) -> Option<Menu> {
    let v = val.trim();
    if v.is_empty() {
        return None;
    }
    let p: Vec<&str> = v.split('|').map(|s| s.trim()).collect();
    let order = p.last().and_then(|s| s.parse::<i64>().ok()).unwrap_or(99);
    let (id, title, icon, group) = if p.len() >= 5 {
        (p[0], p[1], p[2], p[3])
    } else {
        let title = p.get(1).copied().unwrap_or(p[0]);
        (title, title, p.get(2).copied().unwrap_or(""), p[0])
    };
    Some(Menu {
        id: id.to_string(),
        title: title.to_string(),
        icon: icon.to_string(),
        group: group.to_string(),
        order,
    })
}

/// 解析 `路由`：多条以 `;` 分隔，每条 `方法 路径 词库文件 [触发词] [键=值 …]`。
fn parse_routes(val: &str) -> Vec<Route> {
    val.split(';')
        .filter_map(|one| {
            let parts: Vec<&str> = one.split_whitespace().collect();
            if parts.len() < 3 {
                return None;
            }
            // 第 4 段不是 `键=值` 时视为触发词。
            let (trigger, rest) = match parts.get(3) {
                Some(s) if s.contains('=') => ("事件".to_string(), &parts[3..]),
                Some(s) => ((*s).to_string(), &parts[4..]),
                None => ("事件".to_string(), &parts[3..]),
            };
            let args = rest
                .iter()
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            Some(Route {
                method: parts[0].to_uppercase(),
                path: parts[1].to_string(),
                file: parts[2].to_string(),
                trigger,
                args,
            })
        })
        .collect()
}

/// 解析 `接口`：多条以 `;` 分隔，每条 `类型名 词库文件 [函数名(默认 接口)]`。
/// 第三字段优先作为函数名（`[函数]名`）调用；词库中无同名函数时回退为触发词（兼容旧库）。
fn parse_apis(val: &str) -> Vec<Api> {
    val.split(';')
        .filter_map(|one| {
            let parts: Vec<&str> = one.split_whitespace().collect();
            if parts.len() < 2 {
                return None;
            }
            Some(Api {
                type_name: parts[0].to_string(),
                file: parts[1].to_string(),
                trigger: parts
                    .get(2)
                    .map(|s| (*s).to_string())
                    .unwrap_or_else(|| "接口".to_string()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从磁盘上的 `main.n` 读取元信息（含自定义键）。
    #[test]
    fn read_meta_from_main_n() {
        let base = std::env::temp_dir().join(format!("nebula_meta_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let p = base.join("main.n");
        std::fs::write(
            &p,
            "\n[函数]词库信息\n名称:云湖机器人\n描述:云湖（纯词库）\n价格:0\n版本:0.1.0\n菜单:adapter-yunhu|云湖|Connection|adapter|3\n路由:POST /yunhu webhook.n 事件;GET /yunhu/ping ping.n\n接口:yunhu_status api.n 状态\n",
        )
        .unwrap();
        let m = read_file(&p, "bot-yunhu").expect("应读到元信息");
        assert_eq!(m.name, "云湖机器人");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.desc, "云湖（纯词库）");
        let menu = m.menu.expect("应有菜单");
        assert_eq!(menu.id, "adapter-yunhu");
        assert_eq!(menu.group, "adapter");
        assert_eq!(menu.order, 3);
        assert_eq!(m.routes.len(), 2);
        assert_eq!(m.routes[0].method, "POST");
        assert_eq!(m.routes[0].path, "/yunhu");
        assert_eq!(m.routes[1].trigger, "事件", "触发词缺省为 事件");
        assert_eq!(m.apis.len(), 1);
        assert_eq!(m.apis[0].type_name, "yunhu_status");
        assert_eq!(m.apis[0].trigger, "状态");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 缺少 `词库信息` 时读不到（返回 None）。
    #[test]
    fn read_meta_without_info_is_none() {
        let base = std::env::temp_dir().join(format!("nebula_meta2_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let p = base.join("main.n");
        std::fs::write(&p, "\n[f]main\n无信息\n").unwrap();
        assert!(read_file(&p, "x").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
