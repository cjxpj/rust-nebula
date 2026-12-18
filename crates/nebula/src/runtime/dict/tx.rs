//! 事务块与数据库内置实现的桥接：具体实现由 builtins::db 在注册时安装。

use std::sync::OnceLock;

use crate::base::error::Result;
use crate::runtime::core::value::Value;

type TxFn = fn(&Value) -> Result<()>;

struct TxHooks {
    begin: TxFn,
    commit: TxFn,
    rollback: TxFn,
}

static HOOKS: OnceLock<TxHooks> = OnceLock::new();

/// 安装事务块钩子。
pub fn install(begin: TxFn, commit: TxFn, rollback: TxFn) {
    let _ = HOOKS.set(TxHooks { begin, commit, rollback });
}

fn missing() -> crate::base::error::EngineError {
    crate::base::error::EngineError::new("数据库事务实现尚未初始化")
}

pub fn begin(v: &Value) -> Result<()> {
    (HOOKS.get().map(|h| h.begin).ok_or_else(missing)?)(v)
}

pub fn commit(v: &Value) -> Result<()> {
    (HOOKS.get().map(|h| h.commit).ok_or_else(missing)?)(v)
}

pub fn rollback(v: &Value) -> Result<()> {
    (HOOKS.get().map(|h| h.rollback).ok_or_else(missing)?)(v)
}
