//! 内置函数实现：按领域分组，统一注册表位于 [`register`]，运行时注册表位于 runtime::registry。

#![allow(non_snake_case)]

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

pub use g_codec::auth;
pub use g_codec::crypto;
pub use g_codec::encode;
#[cfg(not(target_arch = "wasm32"))]
pub use g_core::classes;
pub use g_core::collections;
#[cfg(not(target_arch = "wasm32"))]
pub use g_core::enums;
pub use g_core::extra;
pub use g_core::flow;
pub use g_core::misc;
pub use g_core::stream;
pub use g_core::sync;
pub use g_core::type_methods;
pub use g_core::var;
pub use g_data::config;
#[cfg(not(target_arch = "wasm32"))]
pub use g_data::db;
pub use g_data::json;
pub use g_data::toml_doc;
pub use g_data::xml;
#[cfg(not(target_arch = "wasm32"))]
pub use g_io::archive;
pub use g_io::file;
pub use g_io::path;
#[cfg(all(feature = "notify", not(target_arch = "wasm32")))]
pub use g_io::watch;
pub use g_io::zip;
pub use g_math::array;
pub use g_math::math;
pub use g_math::rand;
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
pub use g_net::bot;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::channel;
#[cfg(all(feature = "dns", not(target_arch = "wasm32")))]
pub use g_net::dns;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::http;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::mail;
#[cfg(all(feature = "http-client", not(target_arch = "wasm32")))]
pub use g_net::net;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::server;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::session;
#[cfg(not(target_arch = "wasm32"))]
pub use g_net::socket;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::autostart;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::background;
pub use g_system::cmd;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debug_session;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::debugrun;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::ext;
pub use g_system::info;
pub use g_system::log;
pub use g_system::memory;
pub use g_system::monitor;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::program_info;
#[cfg(not(target_arch = "wasm32"))]
pub use g_system::sys;
pub use g_system::time;
pub use g_text::regexp;
pub use g_text::string;
pub use g_text::tztext;

pub use crate::runtime::registry::{
    call_func, catalog, catalog_owned, duplicates, entries, find_meta, generation, get_func,
    get_func_owned, has_func, has_func_owned, invoke, is_void, list_funcs, list_funcs_owned,
    mark_pure, reg_alias, reg_cap, reg_deprecated, reg_experimental, reg_internal, reg_signature,
    register, register_owned, register_void, unregister, unregister_owner, with_scope,
    Availability,
    BuiltinCategory, BuiltinMeta, CapUse, FuncDef, FuncInfo, Scope, Stability,
};

pub mod official;
pub use official::{official_compat_of, official_packages, OfficialCompat, OFFICIAL_COMPAT};

mod register;
pub use register::register_all;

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

/// 解析词库风格的内置函数签名：`[函数]名 参数1 参数2=类型 ...其余`。
///
/// 参数语法与词库 `[函数]` 头一致（空格分隔）：`名`、`名=类型`、`名:默认值`、
/// `名=类型:默认值`、指针参数 `*名`；末尾 `...名称` 表示变长参数。
/// `[f]` 是 `[函数]` 的缩写。返回（函数名，参数规则串，参数上限 l，是否变长）。
fn split_reg_signature(sig: &'static str) -> (&'static str, &'static str, u32, bool) {
    let body = sig.trim();
    let rest = body
        .strip_prefix("[函数]")
        .or_else(|| body.strip_prefix("[f]"))
        .unwrap_or_else(|| {
            panic!("内置函数签名缺少 [函数] 前缀：{sig:?}（应为 \"[函数]名 参数1 参数2 ...其余\"）")
        });
    let mut tokens = rest.split_whitespace();
    let name = tokens.next().unwrap_or_else(|| {
        panic!("内置函数签名缺少函数名：{sig:?}")
    });
    let params: Vec<&str> = tokens.collect();
    let unlimited = params
        .last()
        .is_some_and(|last| last.starts_with("..."));
    if unlimited && params.iter().take(params.len() - 1).any(|p| p.starts_with("...")) {
        panic!("内置函数签名只允许末尾一个变长参数：{sig:?}");
    }
    let l = (params.len() - usize::from(unlimited)) as u32;
    (name, rest.trim(), l, unlimited)
}

/// 注册一个内置函数。签名用词库 `[函数]` 头语法（三合一）：
/// `reg("[函数]全局变量 变量名 值=任意", f)`，参数名同时写入 LSP hover 用的签名元数据。
pub(crate) fn reg(
    sig: &'static str,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    let (name, params, l, unlimited) = split_reg_signature(sig);
    reg_signature(name, params);
    register(name, l, unlimited, f);
}

/// 注册「成功时没有返回值」的内置函数；lint 会提示调用处多余的 `_:`。
/// 签名语法见 [`reg`]。
pub(crate) fn reg_void(
    sig: &'static str,
    f: impl Fn(&mut DicInputs) -> Result<Value> + Send + Sync + 'static,
) {
    let (name, params, l, unlimited) = split_reg_signature(sig);
    reg_signature(name, params);
    register_void(name, l, unlimited, f);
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

#[cfg(test)]
mod signature_tests {
    use super::split_reg_signature;

    #[test]
    fn 解析固定参数签名() {
        assert_eq!(
            split_reg_signature("[函数]全局变量 变量名 值=任意"),
            ("全局变量", "变量名 值=任意", 2, false)
        );
        assert_eq!(split_reg_signature("[函数]STOP"), ("STOP", "", 0, false));
        assert_eq!(split_reg_signature("[函数]是空 值"), ("是空", "值", 1, false));
    }

    #[test]
    fn 解析变长与缩写前缀() {
        assert_eq!(
            split_reg_signature("[函数]判断 条件 ...其余"),
            ("判断", "条件 ...其余", 1, true)
        );
        assert_eq!(split_reg_signature("[f]报错 信息 ...附加"), ("报错", "信息 ...附加", 1, true));
        assert_eq!(
            split_reg_signature("[函数]JSON追加 容器=任意 键=文本 值=任意"),
            ("JSON追加", "容器=任意 键=文本 值=任意", 3, false)
        );
    }

    #[test]
    fn 带默认值与指针参数() {
        assert_eq!(
            split_reg_signature("[函数]写文件 路径=文本 内容=文本 编码=文本:UTF-8"),
            ("写文件", "路径=文本 内容=文本 编码=文本:UTF-8", 3, false)
        );
        assert_eq!(
            split_reg_signature("[函数]交换 *甲 *乙"),
            ("交换", "*甲 *乙", 2, false)
        );
    }

    #[test]
    #[should_panic(expected = "[函数]")]
    fn 缺前缀签名报错() {
        split_reg_signature("全局变量 变量名 值");
    }

    #[test]
    #[should_panic(expected = "变长参数")]
    fn 中间变长参数报错() {
        split_reg_signature("[函数]坏例子 甲 ...其余 乙");
    }
}
