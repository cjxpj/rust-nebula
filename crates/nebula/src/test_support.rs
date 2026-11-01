//! 单元测试共享辅助：识别把删除虚拟化的受限运行环境。

use std::path::Path;
use std::sync::OnceLock;

/// 当前环境是否把删除虚拟化（删除返回成功但路径仍存在）。
pub(crate) fn deletes_are_virtualized() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| !crate::db_pool::deletion_is_reliable(&std::env::temp_dir()))
}

/// 断言路径已被删除；当前环境把删除虚拟化时打印提示并跳过。
pub(crate) fn assert_removed(path: &Path, what: &str) {
    if !path.exists() {
        return;
    }
    if deletes_are_virtualized() {
        eprintln!(
            "[测试跳过] 当前环境的删除被系统虚拟化（返回成功但不生效），无法验证{}已删除：{}",
            what,
            path.display()
        );
        return;
    }
    panic!("{}应已删除，但路径仍存在：{}", what, path.display());
}

/// 断言没有临时残留；当前环境把删除虚拟化时打印提示并跳过。
pub(crate) fn assert_no_leftovers(clean: bool, what: &str) {
    if clean {
        return;
    }
    if deletes_are_virtualized() {
        eprintln!("[测试跳过] 当前环境的删除被系统虚拟化，无法验证{}", what);
        return;
    }
    panic!("{}", what);
}
