
// ---------------------------------------------------------------------------
// 运行期环境
// ---------------------------------------------------------------------------

/// 子进程与扩展查找使用的 PATH 默认值（Windows 系统目录 / Unix 标准目录）。
pub const DEFAULT_PATH: &str = if cfg!(windows) {
    r"C:\Windows\system32;C:\Windows"
} else {
    "/usr/local/bin:/usr/bin:/bin"
};

/// Windows 系统目录默认值。
pub const DEFAULT_SYSTEM_ROOT: &str = r"C:\Windows";

/// Windows 可执行文件扩展名默认值。
pub const DEFAULT_PATHEXT: &str = ".EXE;.CMD;.BAT;.COM";

/// 文件锁记录的主机名默认值。
pub const DEFAULT_HOST_NAME: &str = "unknown";

/// 读取进程环境变量：`$环境变量` 与 `%变量%` 路径展开的唯一入口。
pub fn env_var(name: &str, default: &str) -> String {
    env_var_opt(name).unwrap_or_else(|| default.to_string())
}

/// 读取进程环境变量；未设置时返回 None，供路径展开保留原文。
pub fn env_var_opt(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// 运行环境项统一存放在全局变量：脚本用 `$全局变量 PATH 值$` 定义，缺省回退平台默认值。
pub(super) fn runtime_key(key: &str) -> String {
    let key = key.trim();
    if key.eq_ignore_ascii_case("path") {
        "PATH".to_string()
    } else if key.eq_ignore_ascii_case("systemroot") {
        "SystemRoot".to_string()
    } else if key.eq_ignore_ascii_case("windir") {
        "WINDIR".to_string()
    } else if key.eq_ignore_ascii_case("pathext") {
        "PATHEXT".to_string()
    } else if key == "主机名" || key.eq_ignore_ascii_case("hostname") {
        "主机名".to_string()
    } else {
        key.to_string()
    }
}

/// 运行环境项的默认值；WINDIR 跟随 SystemRoot。
pub(super) fn runtime_env_default(key: &str) -> String {
    match key {
        "PATH" => DEFAULT_PATH.to_string(),
        "SystemRoot" => DEFAULT_SYSTEM_ROOT.to_string(),
        "WINDIR" => runtime_env("SystemRoot", DEFAULT_SYSTEM_ROOT),
        "PATHEXT" => DEFAULT_PATHEXT.to_string(),
        _ => DEFAULT_HOST_NAME.to_string(),
    }
}

/// 读取运行环境项；全局变量未设置或为空时用调用方给的 default。
pub fn runtime_env(key: &str, default: &str) -> String {
    match crate::runtime::core::value::get_global_var(&runtime_key(key)) {
        Some(value) => {
            let text = crate::runtime::core::value::convert::any_to_string(&value);
            if text.trim().is_empty() {
                default.to_string()
            } else {
                text
            }
        }
        None => default.to_string(),
    }
}

/// 读取运行环境项的有效值（已合并平台默认值）。
pub fn effective_runtime_env(key: &str) -> String {
    let key = runtime_key(key);
    runtime_env(&key, &runtime_env_default(&key))
}

/// 子进程保留的最小环境：PATH，Windows 另加 SystemRoot / WINDIR，全部来自运行环境。
pub fn process_env_items() -> Vec<(String, String)> {
    let mut items = vec![("PATH".to_string(), runtime_env("PATH", DEFAULT_PATH))];
    if cfg!(windows) {
        let root = runtime_env("SystemRoot", DEFAULT_SYSTEM_ROOT);
        items.push(("SystemRoot".to_string(), root.clone()));
        items.push(("WINDIR".to_string(), runtime_env("WINDIR", &root)));
    }
    items.retain(|(_, v)| !v.is_empty());
    items
}

/// Windows 可执行文件扩展名列表（来自运行环境 PATHEXT）。
pub fn ext_pathex() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    runtime_env("PATHEXT", DEFAULT_PATHEXT)
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// 文件锁记录的主机名（来自运行环境「主机名」）。
pub fn host_name() -> String {
    runtime_env("主机名", DEFAULT_HOST_NAME)
}
