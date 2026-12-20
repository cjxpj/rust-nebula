//! 原生窗口输入状态共享表：记录每个窗口当前按下的键、鼠标逻辑坐标与左键状态，
//! 供词库在逐帧循环里以轮询方式读取（不依赖回调线程）。

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

struct WindowInput {
    keys: HashSet<String>,
    x: i32,
    y: i32,
    down: bool,
}

impl Default for WindowInput {
    fn default() -> Self {
        WindowInput {
            keys: HashSet::new(),
            x: 0,
            y: 0,
            down: false,
        }
    }
}

static INPUT: LazyLock<Mutex<HashMap<u64, WindowInput>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 规范化按键名：中文别名与大小写统一为平台无关的规范名。
pub(crate) fn canonical_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "左" | "向左" | "左方向键" | "left" | "arrowleft" => "left".to_string(),
        "右" | "向右" | "右方向键" | "right" | "arrowright" => "right".to_string(),
        "上" | "向上" | "上方向键" | "up" | "arrowup" => "up".to_string(),
        "下" | "向下" | "下方向键" | "down" | "arrowdown" => "down".to_string(),
        "空格" | "空格键" | "空" | "space" | "spacebar" => "space".to_string(),
        "回车" | "enter" | "return" => "enter".to_string(),
        "esc" | "escape" | "退出" | "取消" => "escape".to_string(),
        "tab" | "制表" => "tab".to_string(),
        "backspace" | "退格" => "backspace".to_string(),
        "delete" | "del" | "删除" => "delete".to_string(),
        "shift" | "换档" => "shift".to_string(),
        "ctrl" | "control" | "控制" => "ctrl".to_string(),
        "alt" | "option" | "选项" => "alt".to_string(),
        other => other.to_string(),
    }
}

/// 新建 / 重建窗口时重置该窗口的输入状态。
pub(crate) fn reset(id: u64) {
    INPUT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, WindowInput::default());
}

/// 窗口销毁时移除输入状态。
pub(crate) fn remove(id: u64) {
    INPUT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

/// 记录按键按下 / 松开。
pub(crate) fn set_key(id: u64, key: &str, down: bool) {
    let key = canonical_key(key);
    if key.is_empty() {
        return;
    }
    let mut map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(id).or_default();
    if down {
        entry.keys.insert(key);
    } else {
        entry.keys.remove(&key);
    }
}

/// 窗口失焦时清空全部按键与鼠标按下状态，避免按键卡住。
pub(crate) fn clear_keys(id: u64) {
    let mut map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&id) {
        entry.keys.clear();
        entry.down = false;
    }
}

/// 更新鼠标逻辑坐标。
pub(crate) fn set_pointer(id: u64, x: i32, y: i32) {
    let mut map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(id).or_default();
    entry.x = x;
    entry.y = y;
}

/// 更新鼠标左键状态。
pub(crate) fn set_pointer_down(id: u64, down: bool) {
    let mut map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(id).or_default();
    entry.down = down;
}

/// 查询按键是否处于按下状态。
pub(crate) fn key_down(id: u64, key: &str) -> bool {
    let key = canonical_key(key);
    if key.is_empty() {
        return false;
    }
    let map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    map.get(&id).is_some_and(|entry| entry.keys.contains(&key))
}

/// 查询鼠标逻辑坐标。
pub(crate) fn pointer(id: u64) -> (i32, i32) {
    let map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    map.get(&id).map(|entry| (entry.x, entry.y)).unwrap_or((0, 0))
}

/// 查询鼠标左键是否按下。
pub(crate) fn pointer_down(id: u64) -> bool {
    let map = INPUT.lock().unwrap_or_else(|e| e.into_inner());
    map.get(&id).is_some_and(|entry| entry.down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_aliases_and_pointer_state() {
        reset(9001);
        set_key(9001, "左", true);
        assert!(key_down(9001, "left"));
        assert!(key_down(9001, "左"));
        assert!(!key_down(9001, "右"));
        clear_keys(9001);
        assert!(!key_down(9001, "left"));
        set_pointer(9001, 12, 34);
        set_pointer_down(9001, true);
        assert_eq!(pointer(9001), (12, 34));
        assert!(pointer_down(9001));
        remove(9001);
        assert_eq!(pointer(9001), (0, 0));
    }
}
