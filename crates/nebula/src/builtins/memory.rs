//! 累计内存配额查询：`$内存用量$` 与 `$内存上限$`。
//!
//! 两个函数都只读线程局部的执行计数；默认上限为 0（不限制）时用量恒为 0。
//! 统计口径见 docs/8-安全与运维/05-内存配额.md：只累计分配、不追踪释放。

use super::reg;
use crate::value::Value;

pub fn register() {
    reg("内存用量", 0, false, |_d| {
        Ok(Value::Str(crate::quota::memory_used().to_string()))
    });

    reg("内存上限", 0, false, |_d| {
        Ok(Value::Str(crate::quota::memory_limit().to_string()))
    });
}
