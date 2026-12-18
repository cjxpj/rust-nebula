//! 编译期块上下文（循环 / 遍历 / 条件分支的跳转回填信息）。

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockKindCtx {
    If,
    For,
    ForEach,
}

#[allow(dead_code)]
pub(super) struct BlockCtx {
    pub(super) kind: BlockKindCtx,
    pub(super) body_start: usize,
    pub(super) end_pc: usize,
    pub(super) pop_pc: usize,
    pub(super) if_end: usize,
    pub(super) frame_idx: usize,
    pub(super) breaks: Vec<usize>,
    pub(super) continues: Vec<usize>,
    pub(super) skips: Vec<usize>,
}
