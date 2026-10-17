//! 「进程内按 key 只执行一次」的小工具。
//!
//! 各插件里大量出现「启动时注册 / 兜底再注册一次（幂等）」的写法，
//! 统一用 [`run`] 表达，避免每处各写一遍 `OnceLock` 样板。
//!
//! 与「用集合记录已执行过的 key」不同，这里用 [`std::sync::Once`]：
//! **并发调用同一 key 时后来者会等待首次执行完成**，语义与 `OnceLock::get_or_init` 一致
//! （注册类初始化若只是「跳过」而非「等待」，并发路径可能拿到未注册状态）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once, OnceLock};

fn states() -> &'static Mutex<HashMap<String, Arc<Once>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Once>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 按 `key` 幂等执行：同一 `key` 仅执行一次 `f`，并发的后来者等待其完成。
///
/// `key` 建议用 `插件名.用途`（如 `bot-qq.funcs`），不同用途互不影响。
pub fn run(key: &str, f: impl FnOnce()) {
    // 取到该 key 的 `Once`（首次创建）后立刻放锁，避免 `f` 内再调 `run` 造成嵌套死锁。
    let once = {
        let mut g = states().lock().unwrap();
        g.entry(key.to_string())
            .or_insert_with(|| Arc::new(Once::new()))
            .clone()
    };
    once.call_once(f);
}
