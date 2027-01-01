//! 严格模式：把“静默通过”的写法提前变成错误。
//!
//! 两个互相独立的开关：
//! - [enabled]：既有 `NEBULA_STRICT` 行为开关（赋值落点 / 块作用域语义收紧）；
//! - [types_strict]：类型转换策略严格档（T2：`数值` / `布尔` / `null` / 容器不接受隐式文本转换）。

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

static GLOBAL: AtomicU8 = AtomicU8::new(UNSET);

thread_local! {
    static LOCAL: Cell<Option<bool>> = const { Cell::new(None) };
}

fn env_enabled() -> bool {
    matches!(
        std::env::var("NEBULA_STRICT")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "on" | "yes"
    )
}

fn global_enabled() -> bool {
    match GLOBAL.load(Ordering::Relaxed) {
        ON => true,
        OFF => false,
        _ => {
            let on = env_enabled();
            let _ = GLOBAL.compare_exchange(
                UNSET,
                if on { ON } else { OFF },
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            on
        }
    }
}

/// 当前线程是否处于严格模式（线程级覆盖优先）。
pub fn enabled() -> bool {
    LOCAL.with(|l| l.get()).unwrap_or_else(global_enabled)
}

/// 进程级开关；新线程同样生效。
pub fn set_enabled(on: bool) {
    GLOBAL.store(if on { ON } else { OFF }, Ordering::Relaxed);
}

/// 仅当前线程临时切换严格模式，返回后恢复。
pub fn with_thread_enabled<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let prev = LOCAL.with(|l| l.replace(Some(on)));
    let out = f();
    LOCAL.with(|l| l.set(prev));
    out
}

// ---- 类型转换策略严格档（T2） ----

static TYPES_GLOBAL: AtomicU8 = AtomicU8::new(UNSET);

thread_local! {
    /// 当前执行文件是否启用严格类型转换（由 `//@严格类型` / 清单策略解析结果写入）。
    static FILE_TYPES: Cell<bool> = const { Cell::new(false) };
    /// 线程级严格类型转换覆盖（测试 / 迁移审计用）。
    static LOCAL_TYPES: Cell<Option<bool>> = const { Cell::new(None) };
}

/// 当前线程是否按严格档校验类型转换（宽松档为默认）。
pub fn types_strict() -> bool {
    if let Some(on) = LOCAL_TYPES.with(|l| l.get()) {
        return on;
    }
    if TYPES_GLOBAL.load(Ordering::Relaxed) == ON {
        return true;
    }
    FILE_TYPES.with(|l| l.get())
}

/// 是否显式启用了严格类型转换（线程覆盖或进程开关；不含文件级 pragma 状态）。
pub fn explicit_types_strict() -> bool {
    LOCAL_TYPES.with(|l| l.get()) == Some(true) || TYPES_GLOBAL.load(Ordering::Relaxed) == ON
}

/// 进程级严格类型转换开关（清单策略 / 宿主设置用）。
pub fn set_types_strict(on: bool) {
    TYPES_GLOBAL.store(if on { ON } else { OFF }, Ordering::Relaxed);
}

/// 写入当前执行文件的严格类型转换状态（执行词库行前同步）。
pub fn set_file_types_strict(on: bool) {
    FILE_TYPES.with(|l| l.set(on));
}

/// 仅当前线程临时切换严格类型转换，返回后恢复（测试 / `--strict-types` 审计用）。
pub fn with_types_strict<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let prev = LOCAL_TYPES.with(|l| l.replace(Some(on)));
    let out = f();
    LOCAL_TYPES.with(|l| l.set(prev));
    out
}

/// 规范化类型策略文本：`lenient` / `strict`（兼容中文写法）。
pub fn parse_types_policy(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "strict" | "严格" => Some(true),
        "lenient" | "宽松" | "loose" => Some(false),
        _ => None,
    }
}

/// 读取目录清单里的类型策略：`nebula.toml` 的 `[types] policy` 优先，其次旧 `nebula.ini` 的 `类型策略`。
pub fn manifest_types_policy(dir: &Path) -> Option<bool> {
    let toml_path = dir.join("nebula.toml");
    if let Ok(text) = std::fs::read_to_string(&toml_path) {
        if let Ok(value) = toml::from_str::<toml::Value>(&text) {
            if let Some(policy) = value
                .get("types")
                .and_then(|t| t.get("policy"))
                .and_then(|p| p.as_str())
            {
                return parse_types_policy(policy);
            }
        }
    }
    let ini_path = dir.join("nebula.ini");
    if let Ok(text) = std::fs::read_to_string(&ini_path) {
        for line in text.lines() {
            let line = line.trim();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if k.trim() == "类型策略" {
                return parse_types_policy(v);
            }
        }
    }
    None
}

/// 词库源码里是否带 `//@严格类型` 文件级 pragma（任意一行顶格声明即可）。
pub fn source_has_strict_pragma(lines: &[String]) -> bool {
    lines.iter().any(|l| l.trim() == "//@严格类型")
}
