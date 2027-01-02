//! Go 风格上下文（Context）：跨函数、跨任务传递取消、截止时间与请求级键值。
//!
//! 结构对照 Go 的 `context.Context`：
//! - **树形派生**：`带取消` / `带超时` / `带值` 在父节点下挂子节点，父取消或父超时沿链级联；
//! - **协作式取消**：[`ContextNode::error_text`] 供 `base::cancel::check()` 等阻塞点检查；
//! - **不可变值树**：值只在派生时写入新节点，读取沿父链上溯，任何节点都不会被修改；
//! - **线程局部栈**：当前线程生效的上下文由 [`enter`] 压栈（RAII 守卫弹栈），
//!   任务与 HTTP 请求入口显式继承，`base::cancel` 的取消检查自动感知。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use crate::runtime::core::value::Value;

/// 取消状态：显式取消（带原因）/ 超时 / 外部令牌取消（任务或宿主取消）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelState {
    Explicit(String),
    Timeout,
    External,
}

/// 上下文节点：值树只增不改，取消与截止沿父链级联。
pub struct ContextNode {
    parent: Option<Arc<ContextNode>>,
    /// 本节点取消标记；`$ctx.取消$` 或共享任务令牌会置位。
    cancel: Arc<AtomicBool>,
    /// 显式取消原因；`None` 表示取消来自外部令牌（如任务取消）。
    reason: Mutex<Option<String>>,
    /// 本节点生效的截止时间（派生时并入父链上更早的截止）。
    deadline: Option<Instant>,
    /// 本节点新增的键值（只读）；查值沿父链上溯。
    values: HashMap<String, Value>,
}

impl fmt::Debug for ContextNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContextNode")
    }
}

impl ContextNode {
    fn new(
        parent: Option<Arc<ContextNode>>,
        cancel: Arc<AtomicBool>,
        deadline: Option<Instant>,
        values: HashMap<String, Value>,
    ) -> Arc<ContextNode> {
        Arc::new(ContextNode {
            parent,
            cancel,
            reason: Mutex::new(None),
            deadline,
            values,
        })
    }

    /// 新建根上下文：无父、无截止、空值表，带独立取消令牌。
    pub fn root() -> Arc<ContextNode> {
        ContextNode::new(None, Arc::new(AtomicBool::new(false)), None, HashMap::new())
    }

    /// 新建带预置键值的根上下文（HTTP 请求入口使用）。
    pub fn root_with_values(values: HashMap<String, Value>) -> Arc<ContextNode> {
        ContextNode::new(None, Arc::new(AtomicBool::new(false)), None, values)
    }

    /// `带取消`：派生一个可单独取消的子节点，继承父的截止时间。
    pub fn derive_cancel(self: &Arc<Self>) -> Arc<ContextNode> {
        ContextNode::new(
            Some(self.clone()),
            Arc::new(AtomicBool::new(false)),
            self.deadline,
            HashMap::new(),
        )
    }

    /// 带父派生一个独立取消令牌的子节点（匿名异步使用）；无父时等价于根。
    pub fn derive_isolated(parent: Option<Arc<ContextNode>>) -> Arc<ContextNode> {
        let deadline = parent.as_ref().and_then(|p| p.deadline);
        ContextNode::new(parent, Arc::new(AtomicBool::new(false)), deadline, HashMap::new())
    }

    /// 以已有取消令牌派生一个节点：任务取消令牌与任务上下文共享同一标记，
    /// 只观察取消状态；未写原因时按外部令牌取消（「执行已取消」）处理。
    pub fn derive_for_token(
        parent: Option<Arc<ContextNode>>,
        token: Arc<AtomicBool>,
    ) -> Arc<ContextNode> {
        let deadline = parent.as_ref().and_then(|p| p.deadline);
        ContextNode::new(parent, token, deadline, HashMap::new())
    }

    /// `带超时`：派生带截止时间的子节点，截止取自身与父链较早者（子不会比父活得更久）。
    pub fn derive_timeout(self: &Arc<Self>, ms: u64) -> Arc<ContextNode> {
        let now = Instant::now();
        let own = now.checked_add(Duration::from_millis(ms));
        let deadline = match (self.deadline, own) {
            (Some(parent), Some(own)) => Some(parent.min(own)),
            (Some(parent), None) => Some(parent),
            (None, other) => other,
        };
        ContextNode::new(Some(self.clone()), Arc::new(AtomicBool::new(false)), deadline, HashMap::new())
    }

    /// `带值`：派生携带一个新键值的子节点（值只读，不改写父节点）。
    pub fn derive_value(self: &Arc<Self>, key: String, value: Value) -> Arc<ContextNode> {
        let mut values = HashMap::new();
        values.insert(key, value);
        ContextNode::new(
            Some(self.clone()),
            Arc::new(AtomicBool::new(false)),
            self.deadline,
            values,
        )
    }

    /// 置位本节点取消标记并记录显式原因；已取消返回 false（幂等）。
    pub fn cancel(&self, reason: Option<String>) -> bool {
        // 在锁内完成「查重 → 写原因 → 置位」：并发取消只有一个胜出，
        // 且任何线程看到标记置位时原因已经写入。
        let Ok(mut slot) = self.reason.lock() else {
            return !self.cancel.swap(true, Ordering::SeqCst);
        };
        if self.cancel.load(Ordering::SeqCst) {
            return false;
        }
        *slot = Some(reason.unwrap_or_default());
        self.cancel.store(true, Ordering::SeqCst);
        true
    }

    /// 沿自身到祖先检查取消状态；最先命中的节点生效。
    pub fn cancel_state(&self) -> Option<CancelState> {
        let mut cur: Option<&ContextNode> = Some(self);
        while let Some(node) = cur {
            if node.cancel.load(Ordering::Relaxed) {
                let reason = node.reason.lock().ok().and_then(|slot| slot.clone());
                return Some(match reason {
                    Some(text) => CancelState::Explicit(text),
                    None => CancelState::External,
                });
            }
            if let Some(deadline) = node.deadline {
                if Instant::now() >= deadline {
                    return Some(CancelState::Timeout);
                }
            }
            cur = node.parent.as_deref();
        }
        None
    }

    /// 是否已取消（含父链取消与超时）。
    pub fn is_cancelled(&self) -> bool {
        self.cancel_state().is_some()
    }

    /// 取消/超时的展示文本；未取消返回 None。
    pub fn error_text(&self) -> Option<String> {
        match self.cancel_state()? {
            CancelState::Explicit(text) if text.is_empty() => Some("上下文已取消".to_string()),
            CancelState::Explicit(text) => Some(format!("上下文已取消：{text}")),
            CancelState::Timeout => Some("上下文超时".to_string()),
            CancelState::External => Some("执行已取消".to_string()),
        }
    }

    /// 沿父链读取键值：子节点覆盖父节点。
    pub fn value(&self, key: &str) -> Option<Value> {
        let mut cur: Option<&ContextNode> = Some(self);
        while let Some(node) = cur {
            if let Some(v) = node.values.get(key) {
                return Some(v.clone());
            }
            cur = node.parent.as_deref();
        }
        None
    }

    /// 合并父链上的全部键值（父在前、子覆盖），每个节点内按键名排序。
    pub fn all_values(&self) -> IndexMap<String, Value> {
        let mut chain: Vec<&ContextNode> = Vec::new();
        let mut cur: Option<&ContextNode> = Some(self);
        while let Some(node) = cur {
            chain.push(node);
            cur = node.parent.as_deref();
        }
        let mut out = IndexMap::new();
        for node in chain.into_iter().rev() {
            let mut keys: Vec<&String> = node.values.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(v) = node.values.get(k) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        out
    }

    /// 生效截止时间的毫秒时间戳（Unix epoch）；无截止返回 None。
    pub fn deadline_ms(&self) -> Option<i64> {
        let deadline = self.deadline?;
        let remain = deadline.saturating_duration_since(Instant::now());
        let base = chrono::Local::now().timestamp_millis();
        Some(base.saturating_add(remain.as_millis() as i64))
    }

    /// 剩余时长；无截止返回 None，已过期返回 0。
    pub fn remaining_duration(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    /// 剩余毫秒数；无截止返回 None，已过期返回 0。
    pub fn remaining_ms(&self) -> Option<i64> {
        self.remaining_duration().map(|left| left.as_millis() as i64)
    }
}

thread_local! {
    /// 当前线程生效的上下文栈；嵌套进入压栈，离开时截断回原深度。
    static STACK: RefCell<Vec<Arc<ContextNode>>> = const { RefCell::new(Vec::new()) };
}

/// 上下文作用域守卫：Drop 时恢复到进入前的栈深度。
pub struct ContextGuard {
    depth: usize,
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        STACK.with(|s| s.borrow_mut().truncate(self.depth));
    }
}

/// 在当前线程安装上下文；返回的守卫离开作用域时恢复进入前的栈。
pub fn enter(node: Arc<ContextNode>) -> ContextGuard {
    STACK.with(|s| {
        let mut s = s.borrow_mut();
        let depth = s.len();
        s.push(node);
        ContextGuard { depth }
    })
}

/// 当前线程栈顶上下文；没有时返回 None。
pub fn current() -> Option<Arc<ContextNode>> {
    STACK.with(|s| s.borrow().last().cloned())
}

/// 当前线程栈顶上下文；没有时返回一个临时根上下文（不压栈）。
pub fn current_or_root() -> Arc<ContextNode> {
    current().unwrap_or_else(ContextNode::root)
}

/// 当前线程是否有上下文生效。
pub fn active() -> bool {
    STACK.with(|s| !s.borrow().is_empty())
}

/// 当前线程上下文的取消文本；未取消或没有上下文返回 None。
pub fn current_error_text() -> Option<String> {
    current().and_then(|node| node.error_text())
}

/// 当前线程上下文的剩余时间：没有上下文或无截止返回 None，已过期返回 0。
///
/// 供网络客户端等阻塞操作按上下文截止时间收紧自身超时（`$访问$` / `创建访问`）。
pub fn remaining() -> Option<Duration> {
    STACK.with(|s| s.borrow().last().and_then(|node| node.remaining_duration()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_cancel_cascades_and_keeps_reason() {
        let root = ContextNode::root();
        let child = root.derive_cancel();
        let grand = child.derive_timeout(10_000);
        assert!(!grand.is_cancelled());
        assert!(root.cancel(Some("手动停止".to_string())));
        assert!(!root.cancel(None));
        let text = grand.error_text().expect("应级联取消");
        assert!(text.contains("手动停止"), "文本应带原因：{text}");
    }

    #[test]
    fn timeout_cancels_descendants() {
        let root = ContextNode::root();
        let child = root.derive_timeout(0);
        assert_eq!(child.error_text().as_deref(), Some("上下文超时"));
        let grand = child.derive_value("k".to_string(), Value::Bool(true));
        assert_eq!(grand.error_text().as_deref(), Some("上下文超时"));
        assert!(!root.is_cancelled());
    }

    #[test]
    fn values_are_immutable_and_child_overrides() {
        let root = ContextNode::root();
        let child = root.derive_value("用户".to_string(), Value::Str("甲".to_string()));
        let grand = child.derive_value("用户".to_string(), Value::Str("乙".to_string()));
        assert!(matches!(child.value("用户"), Some(Value::Str(s)) if s == "甲"));
        assert!(matches!(grand.value("用户"), Some(Value::Str(s)) if s == "乙"));
        let all = grand.all_values();
        assert!(matches!(all.get("用户"), Some(Value::Str(s)) if s == "乙"));
    }

    #[test]
    fn external_token_cancel_reads_as_task_cancel() {
        let token = Arc::new(AtomicBool::new(false));
        let node = ContextNode::derive_for_token(None, token.clone());
        assert!(!node.is_cancelled());
        token.store(true, Ordering::SeqCst);
        assert_eq!(node.error_text().as_deref(), Some("执行已取消"));
    }

    #[test]
    fn stack_restores_on_drop() {
        assert!(!active());
        let node = ContextNode::root();
        {
            let _guard = enter(node.clone());
            assert!(active());
            assert!(current().is_some());
        }
        assert!(!active());
        assert!(current().is_none());
    }
}
