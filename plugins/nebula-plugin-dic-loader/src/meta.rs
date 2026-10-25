//! 库元信息：**目录库**（`pkg/<库名>/`）的介绍信息写在根目录 `nebula.ini` 里，
//! 菜单 / 路由 / 监听由库自己在 `[f]初始化` 里用注入函数注册；
//! **单文件库**（`pkg/<库名>.n`）才用文件内的 `[函数]词库信息`。
//!
//! ```ini
//! 名称 = 云湖机器人
//! 版本 = 0.3.0
//! 描述 = POST /yunhu 回调 → 执行用户词库 → 回复
//! 价格 = 0
//! ```
//!
//! 目录库只认 `nebula.ini`，不再从 `main.n` 读取元信息。

use std::collections::HashMap;
use std::path::Path;

use nebula_engine::runner::NebulaDic;

/// 库清单文件名（库目录根部）。
pub const MANIFEST_FILE: &str = "nebula.ini";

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

/// 一条库依赖：`名称[@版本][|owner/repo#分支]`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    /// 空表示不限定版本。
    pub version: String,
    /// 空表示只接受已安装（缺失时报错，不自动下载）。
    pub source: String,
}

/// 库元信息。
#[derive(Debug, Clone)]
pub struct Meta {
    pub name: String,
    pub version: String,
    pub desc: String,
    pub price: i64,
    pub deps: Vec<Dependency>,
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
            price: 0,
            deps: Vec::new(),
            menu: None,
            routes: Vec::new(),
            apis: Vec::new(),
        }
    }
}

/// 从库目录读取介绍信息：只认 `nebula.ini`（目录名作缺省名称）。
pub fn read(dir: &Path) -> Option<Meta> {
    let fallback = dir.file_name()?.to_string_lossy().into_owned();
    let manifest = dir.join(MANIFEST_FILE);
    let text = nebula_engine::imports::read_app_text(&manifest.to_string_lossy())?;
    Some(parse_manifest(&text, &fallback))
}

/// 从单文件库读取 `[函数]词库信息`；`fallback_name` 为 `名称` 缺省时的取值。
///
/// 磁盘优先；文件缺失时回退插件内嵌的库种子（内置库不落盘）。
pub fn read_file(main_n: &Path, fallback_name: &str) -> Option<Meta> {
    let text = nebula_engine::imports::read_app_text(&main_n.to_string_lossy())?;
    read_text(&text, fallback_name)
}

/// 从单文件库文本读取 `[函数]词库信息`（内置库内容取自内存种子，没有磁盘文件）。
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
    m.price = get("价格").parse().unwrap_or(0).max(0);
    m.deps = parse_deps(&get("依赖"));
    m.menu = parse_menu(&get("菜单"));
    m.routes = parse_routes(&get("路由"));
    m.apis = parse_apis(&get("监听"));
    Some(m)
}

/// 从内嵌库种子的文件清单读取介绍信息（只认 `nebula.ini`）。
pub fn read_files(files: &[(String, String)], fallback_name: &str) -> Option<Meta> {
    let (_, text) = files.iter().find(|(rel, _)| rel == MANIFEST_FILE)?;
    Some(parse_manifest(text, fallback_name))
}

/// 解析 `nebula.ini` 文本（`键 = 值`，无节名）。
pub fn parse_manifest(text: &str, fallback_name: &str) -> Meta {
    let m = parse_ini_map(text);
    let pick = |k: &str| {
        m.get(k)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let name = pick("名称");
    Meta {
        name: if name.is_empty() {
            fallback_name.to_string()
        } else {
            name
        },
        version: pick("版本"),
        desc: pick("描述"),
        price: pick("价格").parse().unwrap_or(0).max(0),
        deps: parse_deps(&pick("依赖")),
        ..Meta::default()
    }
}

/// 解析 `依赖`：多项以 `;` 分隔；每项 `名称[@版本][|owner/repo#分支]`。
pub fn parse_deps(text: &str) -> Vec<Dependency> {
    let mut out = Vec::new();
    for one in text.split(';') {
        let one = one.trim();
        if one.is_empty() {
            continue;
        }
        let (spec, source) = match one.split_once('|') {
            Some((s, src)) => (s.trim(), src.trim()),
            None => (one, ""),
        };
        let (name, version) = match spec.rsplit_once('@') {
            Some((n, v)) => (n.trim(), v.trim()),
            None => (spec, ""),
        };
        if name.is_empty() {
            continue;
        }
        out.push(Dependency {
            name: name.to_string(),
            version: version.to_string(),
            source: source.to_string(),
        });
    }
    out
}

/// `nebula.ini` 里的 `版本`（空视为无版本），供资产版本比对。
pub fn manifest_version(text: &str) -> Option<String> {
    let v = parse_ini_map(text).remove("版本")?.trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 极简 INI 解析：`键 = 值`，忽略空行 / `#` `;` 注释 / `[节]`。
fn parse_ini_map(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty() {
            continue;
        }
        m.insert(k.to_string(), v.trim().to_string());
    }
    m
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
/// 第三字段优先作为函数名（`[函数]名`）调用；词库中无同名函数时回退为触发词。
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

    /// 依赖声明：`名称[@版本][|来源]`，多项以 `;` 分隔。
    #[test]
    fn parse_deps_forms() {
        let d = parse_deps("基础工具@0.3; 颜色库@1.0|someone/colorlib#main; 纯名称");
        assert_eq!(d.len(), 3);
        assert_eq!(
            d[0],
            Dependency {
                name: "基础工具".to_string(),
                version: "0.3".to_string(),
                source: String::new(),
            }
        );
        assert_eq!(d[1].name, "颜色库");
        assert_eq!(d[1].version, "1.0");
        assert_eq!(d[1].source, "someone/colorlib#main");
        assert_eq!(d[2].name, "纯名称");
        assert!(d[2].version.is_empty());
        assert!(d[2].source.is_empty());
    }

    /// 目录库只认 `nebula.ini`，`main.n` 里的 `词库信息` 不再参与。
    #[test]
    fn read_meta_from_manifest() {
        let base = std::env::temp_dir().join(format!("nebula_manifest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join("main.n"),
            "\n[函数]词库信息\n名称:旧名称\n版本:9.9.9\n菜单:old|旧菜单||old|99\n",
        )
        .unwrap();
        std::fs::write(
            base.join(MANIFEST_FILE),
            "\n名称 = 云湖机器人\n版本 = 0.3.0\n描述 = 云湖（纯词库）\n价格 = 0\n",
        )
        .unwrap();

        let m = read(&base).expect("应读到 nebula.ini");
        assert_eq!(m.name, "云湖机器人");
        assert_eq!(m.version, "0.3.0");
        assert_eq!(m.desc, "云湖（纯词库）");
        // 能力声明由库自己在 `[f]初始化` 里用注入函数注册，不来自配置文件。
        assert!(m.menu.is_none());
        assert!(m.routes.is_empty());
        assert!(m.apis.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 单文件库用文件内的 `[函数]词库信息`；同目录没有 `nebula.ini` 时目录库读不到。
    #[test]
    fn read_meta_from_main_n() {
        let base = std::env::temp_dir().join(format!("nebula_meta_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let p = base.join("main.n");
        std::fs::write(
            &p,
            "\n[函数]词库信息\n名称:云湖机器人\n描述:云湖（纯词库）\n价格:0\n版本:0.1.0\n菜单:adapter-yunhu|云湖|Connection|adapter|3\n路由:POST /yunhu 网络回调.n 事件;GET /yunhu/ping ping.n\n监听:yunhu_status api.n 状态\n",
        )
        .unwrap();
        assert!(read(&base).is_none(), "目录库没有 nebula.ini 时不应回退 main.n");
        let m = read_file(&p, "云湖机器人").expect("应读到元信息");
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
