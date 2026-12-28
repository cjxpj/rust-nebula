//! 内置函数实现：按领域分组，注册表位于 runtime::registry。

#[path = "codec/mod.rs"]
mod g_codec;
#[path = "core/mod.rs"]
mod g_core;
#[path = "data/mod.rs"]
mod g_data;
#[path = "io/mod.rs"]
mod g_io;
#[path = "math/mod.rs"]
mod g_math;
#[path = "media/mod.rs"]
mod g_media;
#[path = "net/mod.rs"]
mod g_net;
#[path = "system/mod.rs"]
mod g_system;
#[path = "text/mod.rs"]
mod g_text;

#[cfg(not(target_arch = "wasm32"))]
pub use g_core::classes;
#[cfg(not(target_arch = "wasm32"))]
pub use g_core::enums;
pub use g_core::types;
pub use g_core::type_methods;
pub use g_core::collections;
pub use g_core::flow;
pub use g_core::var;
pub use g_core::stream;
pub use g_core::sync;
pub use g_core::testing;
pub use g_core::misc;
pub use g_core::extra;
pub use g_text::string;
pub use g_text::regexp;
pub use g_text::tztext;
pub use g_codec::encode;
pub use g_codec::crypto;
pub use g_codec::auth;
pub use g_math::math;
pub use g_math::rand;
pub use g_math::array;
pub use g_io::file;
pub use g_io::path;
pub use g_io::zip;
pub use g_io::archive;
#[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
pub use g_io::watch;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::http;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::socket;
#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
pub use g_net::net;
#[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
pub use g_net::dns;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::mail;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::server;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::session;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::channel;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::bot;
#[cfg(not(target_arch = "wasm32"))]
pub use g_data::db;
#[cfg(all(feature = "mongodb", not(target_arch = "wasm32")))]
pub use g_data::mongo;
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
pub use g_data::redis;
pub use g_data::config;
pub use g_data::json;
pub use g_data::xml;
pub use g_data::toml_doc;
#[cfg(not(target_arch = "wasm32"))]
pub use g_media::audio;
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
pub use g_media::image;
pub use g_media::qr;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) use g_media::ui;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) use g_media::ui_native;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::sys;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::autostart;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::background;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::program_info;
pub use g_system::cmd;
pub use g_system::info;
pub use g_system::memory;
pub use g_system::log;
pub use g_system::monitor;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::ext;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debugrun;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debug_session;
pub use g_system::time;

pub use crate::runtime::registry::{
    call_func, catalog, catalog_owned, duplicates, entries, find_meta, generation, get_func,
    get_func_owned, has_func, has_func_owned, invoke, is_void, list_funcs, list_funcs_owned,
    mark_pure, reg_alias, reg_cap, reg_deprecated, reg_experimental, reg_internal, register,
    register_owned, register_void, unregister, unregister_owner, with_scope, Availability,
    BuiltinCategory, BuiltinMeta, CapUse, FuncDef, FuncInfo, Scope, Stability,
};

pub mod official;
pub use official::{official_compat_of, official_packages, OfficialCompat, OFFICIAL_COMPAT};

/// 原生窗口主线程泵：macOS 需要宿主主线程周期性调用（启动器主循环已自动接入）；
/// 其他平台无需调用，为空操作。
pub fn ui_pump() {
    #[cfg(all(target_os = "macos", feature = "ui"))]
    {
        crate::builtins::ui_native::pump_main_thread();
    }
}

use crate::base::error::{EngineError, Result};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

/// 注册一个内置函数（薄封装）。l 为最多参数个数，unlimited 为无上限开关。
pub(crate) fn reg(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    register(name, l, unlimited, f);
}

/// 注册「成功时没有返回值」的内置函数；lint 会提示调用处多余的 `_:`。
pub(crate) fn reg_void(
    name: &str,
    l: u32,
    unlimited: bool,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    register_void(name, l, unlimited, f);
}

/// 注册全部内置函数。引擎启动时调用一次。
pub fn register_all() {
    with_scope(Scope::new(BuiltinCategory::Class), type_methods::install);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Io).desktop(), archive::register);
    with_scope(Scope::new(BuiltinCategory::System), log::register);
    with_scope(Scope::new(BuiltinCategory::System), memory::register);
    with_scope(Scope::new(BuiltinCategory::System), monitor::register);
    with_scope(Scope::new(BuiltinCategory::Core), var::register);
    with_scope(Scope::new(BuiltinCategory::System), crate::security::tenant::register);
    with_scope(Scope::new(BuiltinCategory::Core), flow::register);
    with_scope(Scope::new(BuiltinCategory::Core), types::register);
    with_scope(Scope::new(BuiltinCategory::Codec), auth::register);
    with_scope(Scope::new(BuiltinCategory::Math), math::register);
    with_scope(Scope::new(BuiltinCategory::Math), array::register);
    with_scope(Scope::new(BuiltinCategory::Text), string::register);
    with_scope(Scope::new(BuiltinCategory::Core), stream::register);
    with_scope(Scope::new(BuiltinCategory::Core), testing::register);
    with_scope(Scope::new(BuiltinCategory::Text), regexp::register);
    with_scope(Scope::new(BuiltinCategory::Data), json::register);
    with_scope(Scope::new(BuiltinCategory::Codec), encode::register);
    with_scope(Scope::new(BuiltinCategory::Data), xml::register);
    with_scope(Scope::new(BuiltinCategory::Data), toml_doc::register);
    with_scope(Scope::new(BuiltinCategory::Io), file::register);
    with_scope(Scope::new(BuiltinCategory::Data), config::register);
    with_scope(Scope::new(BuiltinCategory::System), info::register);
    with_scope(Scope::new(BuiltinCategory::System), cmd::register);
    with_scope(Scope::new(BuiltinCategory::Core), collections::register);
    with_scope(Scope::new(BuiltinCategory::System), time::register);
    with_scope(Scope::new(BuiltinCategory::Text), tztext::register);
    with_scope(Scope::new(BuiltinCategory::Math), rand::register);
    with_scope(Scope::new(BuiltinCategory::Io), path::register);
    with_scope(Scope::new(BuiltinCategory::Io), zip::register);
    with_scope(Scope::new(BuiltinCategory::Codec), crypto::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Net).desktop(), bot::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Class).desktop(), classes::register);
    with_scope(Scope::new(BuiltinCategory::Core), misc::register);
    with_scope(Scope::new(BuiltinCategory::Core), sync::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), sys::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), autostart::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), background::register);
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::System).desktop(), program_info::register);
    #[cfg(all(feature = "image", not(target_arch = "wasm32")))]
    with_scope(
        Scope::new(BuiltinCategory::Media).desktop().feature("image"),
        image::register,
    );
    #[cfg(not(target_arch = "wasm32"))]
    with_scope(Scope::new(BuiltinCategory::Media).desktop(), audio::register);
    with_scope(Scope::new(BuiltinCategory::Media), qr::register);
    with_scope(Scope::new(BuiltinCategory::Core), extra::register);
    #[cfg(not(target_arch = "wasm32"))]
    {
        with_scope(Scope::new(BuiltinCategory::Core).desktop(), enums::register);
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), channel::register);
        #[cfg(feature = "http-client")]
        with_scope(
            Scope::new(BuiltinCategory::Net)
                .desktop()
                .feature("http-client"),
            net::register,
        );
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), server::register);
        with_scope(Scope::new(BuiltinCategory::Data).desktop(), db::register);
        #[cfg(feature = "mongodb")]
        with_scope(
            Scope::new(BuiltinCategory::Data)
                .desktop()
                .feature("mongodb"),
            mongo::register,
        );
        #[cfg(feature = "redis")]
        with_scope(
            Scope::new(BuiltinCategory::Data)
                .desktop()
                .feature("redis"),
            redis::register,
        );
        with_scope(Scope::new(BuiltinCategory::System).desktop(), debugrun::register);
        with_scope(
            Scope::new(BuiltinCategory::System).desktop(),
            debug_session::register,
        );
        #[cfg(feature = "dns")]
        with_scope(
            Scope::new(BuiltinCategory::Net).desktop().feature("dns"),
            dns::register,
        );
        with_scope(Scope::new(BuiltinCategory::System).desktop(), ext::register);
        #[cfg(feature = "ui")]
        with_scope(
            Scope::new(BuiltinCategory::Media).desktop().feature("ui"),
            ui::register,
        );
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), mail::register);
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), http::register);
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), session::register);
        with_scope(Scope::new(BuiltinCategory::Net).desktop(), socket::register);
        #[cfg(feature = "notify")]
        with_scope(
            Scope::new(BuiltinCategory::Io).desktop().feature("notify"),
            watch::register,
        );
    }
    publish_catalog_metadata();
}

/// 别名表：`(别名, 主名称)`，文档只写主名称，补全默认折叠到主名。
const CATALOG_ALIASES: &[(&str, &str)] = &[
    ("SinDeg", "正弦度"),
    ("CosDeg", "余弦度"),
    ("TanDeg", "正切度"),
    ("SinGon", "正弦百分度"),
    ("CosGon", "余弦百分度"),
    ("TanGon", "正切百分度"),
    ("SinMil", "正弦密位"),
    ("CosMil", "余弦密位"),
    ("TanMil", "正切密位"),
    ("abs", "绝对值"),
    ("acos", "反余弦"),
    ("asin", "反正弦"),
    ("atan", "反正切"),
    ("atan2", "反正切2"),
    ("cbrt", "立方根"),
    ("ceil", "向上取整"),
    ("cos", "余弦"),
    ("count", "计数"),
    ("deg2rad", "角度转弧度"),
    ("exp", "指数"),
    ("expdist", "指数分布"),
    ("floor", "向下取整"),
    ("gon2rad", "百分度转弧度"),
    ("ln", "自然对数"),
    ("log", "自然对数"),
    ("log10", "常用对数"),
    ("log2", "二进制对数"),
    ("mean", "平均值"),
    ("median", "中位数"),
    ("mil2rad", "密位转弧度"),
    ("normal", "正态分布"),
    ("pow", "幂运算"),
    ("rad2deg", "弧度转角度"),
    ("rad2gon", "弧度转百分度"),
    ("rad2mil", "弧度转密位"),
    ("randfloat", "随机小数"),
    ("seed", "随机种子"),
    ("sin", "正弦"),
    ("sqrt", "平方根"),
    ("stddev", "标准差"),
    ("sum", "求和"),
    ("tan", "正切"),
    ("variance", "方差"),
    ("IRR", "内部收益率"),
    ("NPV", "净现值"),
    ("HTML文本", "HTML解析"),
    ("json解析", "JSON解析"),
    ("随机种子", "设置随机种子"),
];

/// 内部 / 历史函数基线：目录标为 Internal，不进补全与文档漂移。
const CATALOG_INTERNAL: &[&str] = &[
    "STOP",
    "判断",
    "匹配数字",
    "匹配整数",
    "回调",
    "执行PHP网页词库",
    "执行PHP网页词库文件",
    "执行网页词库",
    "执行网页词库文件",
    "抛出",
    "报错",
    "断言",
    "机器人状态",
    "机器人移除",
    "注册机器人",
    "程序目录",
    "全局变量",
    "继续执行",
    "跳行",
    "重启",
    "重定向触发词",
];

/// 发布目录补充元数据：别名、内部标记、能力需求、官方包归属与纯函数标记。
pub fn publish_catalog_metadata() {
    for (alias, canonical) in CATALOG_ALIASES {
        reg_alias(alias, canonical);
    }
    for name in CATALOG_INTERNAL {
        reg_internal(name);
    }
    crate::security::capability::publish_catalog();
    for item in OFFICIAL_COMPAT {
        crate::runtime::registry::reg_package(item.builtin, item.package);
    }
    publish_pure_flags();
}

/// 为无能力需求的函数打上纯函数标记（审计要求每个全局函数都有明确归属）。
fn publish_pure_flags() {
    let mut names: Vec<(String, BuiltinCategory, Stability)> = catalog()
        .into_iter()
        .map(|m| (m.name, m.category, m.stability))
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, category, stability) in names {
        if matches!(stability, Stability::Internal) {
            continue;
        }
        let Some(meta) = find_meta(&name) else {
            continue;
        };
        if !meta.caps.is_empty() {
            continue;
        }
        if is_pure_builtin(category, &name) {
            mark_pure(&name);
        }
    }
}

/// 纯函数判定：文本 / 数学 / 编解码 / 数据 / 核心分组默认无宿主资源，其余分组按显式白名单。
fn is_pure_builtin(category: BuiltinCategory, name: &str) -> bool {
    matches!(
        category,
        BuiltinCategory::Text
            | BuiltinCategory::Math
            | BuiltinCategory::Codec
            | BuiltinCategory::Data
            | BuiltinCategory::Core
    ) || PURE_OTHER.contains(&name)
}

/// 文件 / 系统 / 网络 / 媒体分组里无能力声明的函数白名单（与旧表未管控范围一致）。
const PURE_OTHER: &[&str] = &[
    // 文件与路径。
    "B64写文件",
    "创建临时目录",
    "创建文件夹",
    "打开压缩文件",
    "父路径",
    "绝对路径",
    "临时写文件",
    "路径规范",
    "路径合并",
    "路径后缀",
    "路径目录",
    "路径文件名",
    "目录条目",
    "释放文件锁",
    "搜索文件",
    "随机文件夹名",
    "随机文件名",
    "文件后缀",
    "文件名",
    "相对路径",
    "压缩包列表",
    "追加文件",
    // 系统信息、日志与时间。
    "HTML编码",
    "HTML解码",
    "HTML解析",
    "HTML文本",
    "MC终端颜色",
    "MD转HTML",
    "SHA256",
    "比较最新版本号",
    "捕获输出",
    "测试词库",
    "程序参数",
    "词库规则检查",
    "词库信息",
    "打印",
    "当前日期",
    "当前时间",
    "当前时间戳",
    "读参数",
    "高精度时间",
    "格式化词库",
    "格式化网页词库",
    "工作日加减",
    "关闭日志文件",
    "函数签名",
    "环境变量",
    "结束Span",
    "结束追踪",
    "开始Span",
    "开始追踪",
    "控制台日志",
    "库已加载",
    "库已启用",
    "拦截输出",
    "内存上限",
    "内存用量",
    "清空控制台日志",
    "取自后台",
    "取自启动",
    "日志",
    "日志级别",
    "设置日志格式",
    "设置日志级别",
    "设置日志文件",
    "时间比较",
    "时间差",
    "时间戳加减",
    "时间戳转时间",
    "时间格式化",
    "时间加减",
    "时间间隔",
    "时间解析",
    "时间转时间戳",
    "是否周末",
    "系统状态",
    "相对时间",
    "写日志",
    "延迟",
    "预编译检查",
    "月初",
    "月末",
    "运行监听数据",
    "运行监听状态",
    "主机",
    "追踪编号",
    // 租户与进程级辅助。
    "当前租户",
    "租户目录",
    "设置租户",
    "清除租户",
    "租户密钥",
    "程序目录",
    "程序文件",
    "工作目录",
    "类型检查",
    // 网络会话 / 通道 / 机器人辅助。
    "cookie",
    "CSRF令牌",
    "CSRF校验",
    "CSRF校验请求",
    "get",
    "post",
    "WS广播",
    "编译词库",
    "创建TCP服务",
    "创建TCP连接",
    "创建TLS连接",
    "创建通道",
    "创建邮件",
    "登录成功",
    "登录检查",
    "登录失败",
    "读取会话",
    "机器人状态",
    "解析域名",
    "轮换会话",
    "取机器人状态",
    "删除会话",
    "设置cookie",
    "设置会话",
    "设置头部",
    "输出片段",
    "响应状态",
    "选择通道",
    "域名解析",
    // 媒体辅助。
    "GIF拆帧",
    "播放声音",
    "创建窗口",
    "创建画布",
    "等待垂直同步",
    "二维码矩阵",
    "获取画笔颜色",
    "屏幕尺寸",
    "屏幕列表",
    "停止声音",
    "图片平均颜色",
    "图片相似度",
    "图片最多颜色",
];

/// 导出目录 JSON：引擎版本、适配号、构建特性与排序后的条目。
pub fn catalog_json() -> serde_json::Value {
    serde_json::json!({
        "engine_version": crate::VERSION,
        "adapter_version": crate::LIB_ADAPTER_VERSION,
        "build_features": crate::runtime::registry::catalog::build_features(),
        "entries": catalog().iter().map(BuiltinMeta::to_json).collect::<Vec<_>>(),
    })
}


/// 便捷：构造错误。
pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

/// 当前执行上下文所属的库名：按根帧 `_词库路径_` 的归属推断，非库词条（启动词库 / 测试）为 None。
/// 异步任务帧直接挂在库模块上，模块根帧没有 `_词库路径_`，再按模块登记的 `库目录` 兜底归属。
/// 路由、事件监听、窗口、机器人等注册处记下归属，运行期 `$回收库$` 时按 owner 自动回收。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn current_lib_owner(d: &crate::runtime::core::inputs::DicInputs) -> Option<String> {
    let root = d.v.root();
    if let Some(Value::Str(p)) = root.get_raw("_词库路径_") {
        if let Some(lib) = crate::runtime::dict::runner::lib_name_of_path(&p) {
            return Some(lib);
        }
    }
    match root.get_raw("库目录") {
        Some(Value::Str(dir)) => crate::runtime::dict::runner::lib_name_of_path(&dir),
        _ => None,
    }
}

/// 回调真值：布尔 / 数值按值判断，文本按 `false` / `0` / `null` / 空串为假。
///
/// 注意这与表达式 `[...]` 的真值（`count.rs::truthy`，PHP 风格、文本不 trim）不同：
/// 这里服务的是「回调返回值当条件」的数组 / 流式高阶函数，两套语义各有历史约定，勿合并。
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => !crate::runtime::core::value::number::is_zero(n),
        Value::Null => false,
        other => {
            let t = crate::runtime::core::value::convert::any_to_string(other);
            !matches!(
                t.trim(),
                "" | "false" | "False" | "FALSE" | "0" | "null" | "NULL" | "Null"
            )
        }
    }
}









pub(crate) use crate::runtime::dict::dic_paths::{at_path, expand_at_path};
