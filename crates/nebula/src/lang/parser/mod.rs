//! 词库源码解析：把行文本编译为 `BuildValue`，并产出预编译检测警告。

mod build;
pub(crate) mod shared;

pub(crate) use build::build_dic_with_stack;
pub use build::{build_dic, build_dic_with_tests};

pub use crate::lang::syntax::{
    first_head_like_line, parse_import_line, parse_trigger_prefix, valid_import_alias,
};
