//! 内建错误类型词表与契约：稳定内建类别 + 开放的用户自定义类别。

/// 默认错误类型（`$报错$`、普通运行期失败）。
pub const RUNTIME: &str = "运行时";
/// 类型校验失败。
pub const TYPE: &str = "类型";
/// 参数数量 / 取值错误。
pub const ARGUMENT: &str = "参数";
/// 能力 / 沙箱 / 权限拒绝。
pub const PERMISSION: &str = "权限";
/// 网络访问失败。
pub const NETWORK: &str = "网络";
/// 文件 / 数据库等 IO 失败。
pub const IO: &str = "IO";
/// 解析失败（文本 / JSON / 语法等）。
pub const PARSE: &str = "解析";
/// 业务主动报错。
pub const BUSINESS: &str = "业务";
/// 递归 / 调用深度超限。
pub const RECURSION: &str = "递归";

/// 全部内建错误类型（稳定契约）。
pub const BUILTIN_KINDS: &[&str] = &[
    RUNTIME, TYPE, ARGUMENT, PERMISSION, NETWORK, IO, PARSE, BUSINESS, RECURSION,
];

/// 归一化内建错误类型：空值与常见别名映射到标准中文词，未知的用户自定义类型保持原样。
pub fn normalize(kind: &str) -> String {
    let k = kind.trim();
    if k.is_empty() {
        return RUNTIME.to_string();
    }
    let mapped = match k.to_ascii_lowercase().as_str() {
        "runtime" | "error" => Some(RUNTIME),
        "type" | "typeerror" => Some(TYPE),
        "argument" | "args" | "param" => Some(ARGUMENT),
        "permission" | "denied" | "forbidden" | "sandbox" => Some(PERMISSION),
        "network" | "net" => Some(NETWORK),
        "io" | "ioerror" => Some(IO),
        "parse" | "syntax" => Some(PARSE),
        "business" => Some(BUSINESS),
        "recursion" | "recursive" => Some(RECURSION),
        _ => None,
    };
    match mapped {
        Some(v) => v.to_string(),
        None => k.to_string(),
    }
}
