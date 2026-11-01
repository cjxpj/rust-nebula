//! 严格模式：把“静默通过”的写法提前变成错误。
//!
//! 运行期只负责两件动态语义：
//! - 禁止通过裸名写入引入库的模块变量；
//! - 隐式赋值未命中已定义变量时，落到当前块 / 当前帧，而不是漂到模块或外层帧。
//!
//! 静态名称检查由 `runner::check_dic_strict` 完成（未定义变量 / 函数等告警提升为错误）。
//! 开关默认关闭，`NEBULA_STRICT=1` 或宿主 `--strict` 打开；线程级覆盖供测试使用。

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU8, Ordering};

const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

static GLOBAL: AtomicU8 = AtomicU8::new(UNSET);

thread_local! {
    static LOCAL: Cell<Option<bool>> = const { Cell::new(None) };
    static VIOLATION: RefCell<Option<String>> = const { RefCell::new(None) };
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

/// 记录一次“本应写入引入库模块变量”的严格模式违规。
pub fn note_scope_violation(key: &str) {
    VIOLATION.with(|v| {
        let mut slot = v.borrow_mut();
        if slot.is_none() {
            *slot = Some(key.to_string());
        }
    });
}

/// 取出并清空违规记录。
pub fn take_scope_violation() -> Option<String> {
    VIOLATION.with(|v| v.borrow_mut().take())
}

/// 赋值成功后清除本轮残留的违规记录。
pub fn clear_scope_violation() {
    VIOLATION.with(|v| {
        let mut slot = v.borrow_mut();
        if slot.is_some() {
            *slot = None;
        }
    });
}
