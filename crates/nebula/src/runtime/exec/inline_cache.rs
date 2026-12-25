//! 解释器内联缓存（Tier 1）：调用解析缓存与命中统计。
//!
//! 缓存只保存已验证的 `Arc<BuildDic>` 与版本/归属信息，命中前必须重新校验
//! 词库实例、函数表代次、注册表代次与调用点实参个数；任何不匹配都按未命中处理。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::runtime::core::model::{BuildDic, ExecCtx};

static CALL_HITS: AtomicU64 = AtomicU64::new(0);
static CALL_MISSES: AtomicU64 = AtomicU64::new(0);
static CALL_INVALIDATIONS: AtomicU64 = AtomicU64::new(0);
static OUT_HITS: AtomicU64 = AtomicU64::new(0);
static OUT_MISSES: AtomicU64 = AtomicU64::new(0);

/// 内联缓存统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InlineCacheStats {
    pub call_hits: u64,
    pub call_misses: u64,
    pub call_invalidations: u64,
    pub out_hits: u64,
    pub out_misses: u64,
}

/// 读取内联缓存统计。
pub fn stats() -> InlineCacheStats {
    InlineCacheStats {
        call_hits: CALL_HITS.load(Ordering::Relaxed),
        call_misses: CALL_MISSES.load(Ordering::Relaxed),
        call_invalidations: CALL_INVALIDATIONS.load(Ordering::Relaxed),
        out_hits: OUT_HITS.load(Ordering::Relaxed),
        out_misses: OUT_MISSES.load(Ordering::Relaxed),
    }
}

/// 清空统计（测试使用；不影响缓存内容）。
pub fn reset_stats() {
    CALL_HITS.store(0, Ordering::Relaxed);
    CALL_MISSES.store(0, Ordering::Relaxed);
    CALL_INVALIDATIONS.store(0, Ordering::Relaxed);
    OUT_HITS.store(0, Ordering::Relaxed);
    OUT_MISSES.store(0, Ordering::Relaxed);
}

pub(crate) fn record_out_hit() {
    OUT_HITS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_out_miss() {
    OUT_MISSES.fetch_add(1, Ordering::Relaxed);
}

struct CallCacheEntry {
    name: String,
    argc: usize,
    owner: Option<Arc<str>>,
    dic_ptr: usize,
    registry_gen: u64,
    func_gen: u64,
    entry: Arc<BuildDic>,
}

/// 单个调用站点（`CallFast` / `AssignCallFast`）的内联缓存。
#[derive(Default)]
pub struct InlineCache {
    call: Mutex<Option<CallCacheEntry>>,
}

impl std::fmt::Debug for InlineCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InlineCache")
    }
}

fn same_owner(a: &Option<Arc<str>>, b: &Option<Arc<str>>) -> bool {
    match (a.as_deref(), b.as_deref()) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

impl InlineCache {
    /// 命中时返回缓存的本地函数词条；任何守卫不满足都返回 None。
    pub fn lookup_call(&self, ctx: &ExecCtx, name: &str, argc: usize) -> Option<Arc<BuildDic>> {
        let g = self.call.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = g.as_ref() else {
            CALL_MISSES.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let valid = c.name == name
            && c.argc == argc
            && same_owner(&c.owner, &ctx.owner)
            && c.dic_ptr == Arc::as_ptr(&ctx.dic) as usize
            && c.registry_gen == crate::runtime::registry::generation()
            && c.func_gen == ctx.dic.func_generation();
        if valid {
            CALL_HITS.fetch_add(1, Ordering::Relaxed);
            Some(c.entry.clone())
        } else {
            CALL_MISSES.fetch_add(1, Ordering::Relaxed);
            CALL_INVALIDATIONS.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    /// 记录一次成功解析的本地函数词条。
    pub fn store_call(&self, ctx: &ExecCtx, name: &str, argc: usize, entry: Arc<BuildDic>) {
        let mut g = self.call.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(CallCacheEntry {
            name: name.to_string(),
            argc,
            owner: ctx.owner.clone(),
            dic_ptr: Arc::as_ptr(&ctx.dic) as usize,
            registry_gen: crate::runtime::registry::generation(),
            func_gen: ctx.dic.func_generation(),
            entry,
        });
    }
}
