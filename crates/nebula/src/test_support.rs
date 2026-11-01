//! 单元测试共享辅助：识别把删除虚拟化的受限运行环境。
//!
//! 某些受限运行环境（IDE 沙箱、安全审计驱动）会把删除类系统调用替换成
//! 「返回成功但不真正删除」。这类环境里，依赖物理删除的断言无法成立。
//! 这里复用 `db_pool` 的目录级删除探测：探测到不可靠时，测试跳过物理清理
//! 断言，但仍校验业务返回值；正常环境保持严格断言。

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
