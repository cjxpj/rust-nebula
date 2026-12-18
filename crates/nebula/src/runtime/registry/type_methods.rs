//! 内置类型方法注册表接口：实现位于 builtins::type_methods，由启动时安装查找钩子。

use std::sync::OnceLock;

use crate::base::error::Result;
use crate::runtime::core::value::Value;

/// 一个内置类型方法的定义。
pub struct TypeMethod {
    /// 接收者类别（`文本` / `列表` / `对象` …）。
    pub kind: &'static str,
    /// 方法名（`$变量.方法$` 里的 `方法`）。
    pub name: &'static str,
    /// 最多接收的实参数（接收者不占实参位）。
    pub args: u32,
    /// 方法实现：接收者原值 + 已求值的实参。
    pub call: fn(&Value, &[Value]) -> Result<Value>,
}

type Lookup = fn(&str, &str) -> Option<&'static TypeMethod>;

static LOOKUP: OnceLock<Lookup> = OnceLock::new();

/// 安装类型方法查找钩子。
pub fn install(lookup: Lookup) {
    let _ = LOOKUP.set(lookup);
}

/// 按接收者类别与方法名查找内置类型方法。
pub fn get(kind: &str, name: &str) -> Option<&'static TypeMethod> {
    (LOOKUP.get()?)(kind, name)
}
