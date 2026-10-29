//! 多租户命名空间：租户是应用数据根下的一级目录，线程内切换后所有 `layout::app_dir*`
//! 调用都落到该租户根，文件、配置、临时目录、数据库相对路径随隔离。
//!
//! 边界：租户只提供存储与路径隔离，不是身份认证；HTTP 路由用注册时绑定的租户名，
//! 不接受客户端自带租户头。

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::value::Value;

/// 租户根目录名，位于应用数据目录下。
pub const TENANTS_DIR: &str = "tenants";

const MAX_TENANT_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// 只接受 1 到 64 个 ASCII 小写字母、数字、`-`、`_`；大写统一转小写。
    /// 拒绝空、`.`、`..`、路径分隔符、盘符、控制字符与空白。
    pub fn parse(raw: &str) -> std::result::Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("租户名不能为空".to_string());
        }
        if raw.len() > MAX_TENANT_LEN {
            return Err(format!("租户名过长：最多 {MAX_TENANT_LEN} 个字符"));
        }
        let mut out = String::with_capacity(raw.len());
        for ch in raw.chars() {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_' {
                out.push(ch);
            } else if ch.is_ascii_uppercase() {
                out.push(ch.to_ascii_lowercase());
            } else {
                return Err(format!("租户名只能包含小写字母、数字、- 和 _：{raw}"));
            }
        }
        if out.is_empty() {
            return Err("租户名不能为空".to_string());
        }
        Ok(TenantId(out))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

thread_local! {
    static CURRENT: RefCell<Option<TenantId>> = const { RefCell::new(None) };
}

/// 当前线程的租户；没有则为 None。
pub fn current() -> Option<TenantId> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 应用级根目录（不含租户），租户目录都挂在它下面。
pub fn base_root() -> PathBuf {
    crate::layout::base_app_dir_path()
}

/// 租户根目录：`<应用目录>/tenants/<名字>`。
pub fn root_path(id: &TenantId) -> PathBuf {
    base_root().join(TENANTS_DIR).join(id.as_str())
}

/// 确保租户根与私有/公开/临时目录存在。
pub fn ensure(id: &TenantId) -> std::io::Result<PathBuf> {
    let root = root_path(id);
    fs::create_dir_all(root.join("private"))?;
    fs::create_dir_all(root.join("public"))?;
    fs::create_dir_all(root.join("tmp"))?;
    Ok(root)
}

/// 进入租户作用域；Drop 时恢复进入前的租户。
pub struct TenantGuard {
    prev: Option<TenantId>,
}

impl Drop for TenantGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        CURRENT.with(|c| *c.borrow_mut() = prev);
    }
}

/// 切换到租户并返回恢复守卫；不创建目录，调用方可用 `ensure`。
pub fn enter(id: TenantId) -> TenantGuard {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(id));
    TenantGuard { prev }
}

/// 解析并创建租户目录后进入；HTTP 路由与脚本共用。
pub fn enter_name(raw: &str) -> std::result::Result<TenantGuard, String> {
    let id = TenantId::parse(raw)?;
    ensure(&id).map_err(|e| format!("创建租户目录失败：{e}"))?;
    Ok(enter(id))
}

/// 直接设置当前线程租户（不返回守卫），供 `$设置租户$` 使用。
pub fn set_current(id: TenantId) {
    CURRENT.with(|c| *c.borrow_mut() = Some(id));
}

/// 清除当前线程租户。
pub fn clear_current() {
    CURRENT.with(|c| *c.borrow_mut() = None);
}

fn tenant_arg(d: &DicInputs, name: &str) -> Result<TenantId> {
    let raw = d.inputs.string(1);
    TenantId::parse(&raw).map_err(|e| EngineError::new(format!("{name}：{e}")))
}

/// `$设置租户 <名字>$`：切换当前线程并返回名字。
fn builtin_set(d: &mut DicInputs) -> Result<Value> {
    let id = tenant_arg(d, "设置租户")?;
    ensure(&id).map_err(|e| EngineError::new(format!("设置租户：创建目录失败：{e}")))?;
    let name = id.as_str().to_string();
    set_current(id);
    Ok(Value::Str(name))
}

/// `$当前租户$`：没有租户时返回空串。
fn builtin_current(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(
        current()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default(),
    ))
}

/// `$租户目录$`：返回当前租户根；没有租户时返回应用根。
fn builtin_dir(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(crate::layout::app_dir()))
}

/// `$清除租户$`：恢复为无租户；返回空串。
fn builtin_clear(_d: &mut DicInputs) -> Result<Value> {
    clear_current();
    Ok(Value::Str(String::new()))
}

/// 注册租户相关内置函数。
pub fn register() {
    crate::funcs::register("设置租户", 1, false, builtin_set);
    crate::funcs::register("当前租户", 0, false, builtin_current);
    crate::funcs::register("租户目录", 0, false, builtin_dir);
    crate::funcs::register("清除租户", 0, false, builtin_clear);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_names_are_strict() {
        assert_eq!(TenantId::parse("Acme_01").unwrap().as_str(), "acme_01");
        assert!(TenantId::parse("").is_err());
        assert!(TenantId::parse("..").is_err());
        assert!(TenantId::parse("a/b").is_err());
        assert!(TenantId::parse("a b").is_err());
        assert!(TenantId::parse(&"a".repeat(65)).is_err());
    }

    #[test]
    fn enter_restores_previous_tenant() {
        let a = TenantId::parse("a").unwrap();
        let b = TenantId::parse("b").unwrap();
        set_current(a.clone());
        {
            let _g = enter(b.clone());
            assert_eq!(current(), Some(b));
        }
        assert_eq!(current(), Some(a));
        clear_current();
        assert!(current().is_none());
    }
}
