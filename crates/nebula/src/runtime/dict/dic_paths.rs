//! 词库资源根与 `@/` 路径展开辅助。

use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

/// 词库路径（虚拟路径 / 绝对路径）→ 资源根目录：属于某个库（`pkg/<库名>/...`，
/// 含子包与子文件）时取库根，其余取该 .n 所在目录。
pub(crate) fn dic_dir_of_raw(raw: &str) -> Option<std::path::PathBuf> {
    if raw.trim().is_empty() {
        return None;
    }
    if let Some(lib) = crate::runtime::dict::imports::lib_owner_from_path(raw) {
        return Some(crate::base::paths::lib_dir(&lib));
    }
    crate::runtime::dict::imports::abs_path_of(raw)
        .parent()
        .map(|p| p.to_path_buf())
}

/// 引擎自动并入的 `lib/*.n` 函数没有自己的资源根：它们被调用时 `@/`
/// 应穿透到调用方词库，而不是落到 `<数据目录>/<私有目录>/lib`。
pub(crate) fn is_auto_lib_source(raw: &str) -> bool {
    let lib_root = crate::base::paths::app_dir_path()
        .join(crate::base::paths::private_dir_name())
        .join(crate::base::paths::LIB_DIR_NAME);
    crate::runtime::dict::imports::abs_path_of(raw).starts_with(lib_root)
}

/// 按当前执行词条的来源文件取资源根；宿主直接调用（无执行上下文）时返回 None。
pub(crate) fn source_dic_dir() -> Option<std::path::PathBuf> {
    for raw in crate::runtime::dict::runner::source_paths().into_iter().rev() {
        if raw.trim().is_empty() || is_auto_lib_source(&raw) {
            continue;
        }
        if let Some(dir) = dic_dir_of_raw(&raw) {
            return Some(dir);
        }
    }
    None
}

/// 当前执行词库的资源根：属于某个库（`pkg/<库名>/...`，含子包与子文件）时取库根，
/// 其余（启动词库、`private/`、`lib/` 等）取当前 .n 所在目录。
/// 优先按当前执行词条的来源文件判断，库函数被主词库调用时仍指向该库自己的 .n；
/// 取不到时回退到 `_词库路径_`。
pub(crate) fn current_dic_dir(d: &DicInputs) -> Option<std::path::PathBuf> {
    if let Some(dir) = source_dic_dir() {
        return Some(dir);
    }
    match d.v.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => dic_dir_of_raw(&s),
        _ => None,
    }
}

/// 把 `@/` 后的相对路径拼到资源根上，返回绝对路径文本。
pub(crate) fn at_join(dir: std::path::PathBuf, rest: &str) -> String {
    let rest = rest.trim_start_matches(['/', '\\']);
    let p = if rest.is_empty() { dir } else { dir.join(rest) };
    p.to_string_lossy().into_owned()
}

/// 解析 `@/` 前缀：相对当前词库的资源根（库根 / 词库文件目录），返回绝对路径文本。
/// 没有 `@/` 前缀时返回 None，由调用方按原有规则解析；取不到当前词库
/// （如宿主直接调用内置函数）时退化为数据目录。
pub(crate) fn at_path(d: &DicInputs, raw: &str) -> Option<String> {
    let rest = raw.trim_start().strip_prefix("@/")?;
    Some(at_join(
        current_dic_dir(d).unwrap_or_else(crate::base::paths::app_dir_path),
        rest,
    ))
}

/// 把 `@/` 前缀展开成绝对路径文本；非 `@/` 路径原样返回。
///
/// 给「加载词库 / 证书 / 静态目录」等不是文件读写函数、但同样吃路径的参数用：
/// 这些地方在注册时就要拿到真实路径（可能跨线程、跨进程加载），不能等到执行期再解析。
pub(crate) fn expand_at_path(raw: &str) -> String {
    let Some(rest) = raw.trim_start().strip_prefix("@/") else {
        return raw.to_string();
    };
    let dir = source_dic_dir().unwrap_or_else(crate::base::paths::app_dir_path);
    at_join(dir, rest)
}
