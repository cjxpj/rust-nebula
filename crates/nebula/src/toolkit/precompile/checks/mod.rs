//! 预编译检测：按变量 / 调用 / 流程 / 数据 / 书写形式分类的 NEB 诊断规则。

mod callbacks;
mod calls;
mod consts;
mod data;
mod flow;
mod syntax;
mod vars;

pub(crate) use callbacks::*;
pub(crate) use calls::*;
pub(crate) use consts::*;
pub(crate) use data::*;
pub(crate) use flow::*;
pub(crate) use syntax::*;
pub(crate) use vars::*;
