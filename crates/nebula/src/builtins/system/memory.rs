//! 累计内存配额查询：`$内存用量$` 与 `$内存上限$`。

use super::reg;
use crate::runtime::core::value::Value;

pub fn register() {
    reg("内存用量", 0, false, |_d| {
        Ok(Value::number(crate::security::quota::memory_used() as f64))
    });

    reg("内存上限", 0, false, |_d| {
        Ok(Value::number(crate::security::quota::memory_limit() as f64))
    });
}
