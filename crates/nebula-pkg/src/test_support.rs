//! 测试辅助：环境探测与跨模块的全局状态串行化。

use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// 目录内「创建 → 删除 → 确认不存在」是否正常。
///
/// 某些沙箱会虚拟化删除：`DeleteFile` 返回成功但文件仍在、`RemoveDirectory`
/// 报「目录不是空的」，依赖删除的安装 / 卸载 / 打包用例在这种环境下无法完成。
fn deletion_is_reliable(dir: &Path) -> bool {
    let probe = dir.join(format!(".nebula_pkg_unlink_probe_{}", std::process::id()));
    let ok = std::fs::write(&probe, b"probe").is_ok()
        && std::fs::remove_file(&probe).is_ok()
        && !probe.exists();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// 当前环境下删除是否被虚拟化（删除看起来成功但文件仍在）。
pub(crate) fn deletes_are_virtualized() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| !deletion_is_reliable(&std::env::temp_dir()))
}

/// 审计日志的文件句柄是进程级全局状态，读写审计的用例需串行执行。
pub(crate) fn audit_guard() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
