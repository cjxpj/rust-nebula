//! 预编译检测（NEB 诊断）：按变量 / 调用 / 流程 / 数据 / 书写形式分类。

mod calls;
mod data;
mod flow;
mod syntax;
mod vars;

pub(crate) use calls::*;
pub(crate) use data::*;
pub(crate) use flow::*;
pub(crate) use syntax::*;
pub(crate) use vars::*;
