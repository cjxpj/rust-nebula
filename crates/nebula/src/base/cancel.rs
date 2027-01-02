//! 协作式取消：让阻塞等待（延迟、子进程、HTTP 超时预算）在宿主取消后尽快返回。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    /// 当前线程生效的取消令牌栈；嵌套执行 push，离开时截断回原深度。
    static TOKENS: RefCell<Vec<Arc<AtomicBool>>> = const { RefCell::new(Vec::new()) };
}

/// 登记一个取消令牌，Drop 时恢复到进入前的令牌栈。
pub struct CancelGuard {
    depth: usize,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        TOKENS.with(|t| {
            let mut t = t.borrow_mut();
            t.truncate(self.depth);
        });
    }
}

/// 在当前线程登记取消令牌。宿主取消令牌置位后，本线程的取消检查立即生效。
pub fn enter(token: Arc<AtomicBool>) -> CancelGuard {
    TOKENS.with(|t| {
        let mut t = t.borrow_mut();
        let depth = t.len();
        t.push(token);
        CancelGuard { depth }
    })
}

/// 返回当前线程登记的全部令牌（从外到内），供异步线程继承完整取消链。
pub fn tokens() -> Vec<Arc<AtomicBool>> {
    TOKENS.with(|t| t.borrow().clone())
}

/// 一次登记多个令牌（异步线程继承父线程的完整取消链），Drop 时恢复原深度。
pub fn enter_tokens(tokens: Vec<Arc<AtomicBool>>) -> CancelGuard {
    TOKENS.with(|t| {
        let mut t = t.borrow_mut();
        let depth = t.len();
        t.extend(tokens);
        CancelGuard { depth }
    })
}

fn tokens_active() -> bool {
    TOKENS.with(|t| !t.borrow().is_empty())
}

fn tokens_cancelled() -> bool {
    TOKENS.with(|t| t.borrow().iter().any(|token| token.load(Ordering::Relaxed)))
}

/// 当前线程是否登记了至少一个取消令牌，或处于某个上下文作用域内。
pub fn active() -> bool {
    tokens_active() || crate::runtime::state::context::active()
}

/// 当前线程是否已被取消（任意一段嵌套执行取消，或当前上下文已取消/超时）。
pub fn is_cancelled() -> bool {
    crate::runtime::state::context::current_error_text().is_some() || tokens_cancelled()
}

/// 取消检查点：已取消时返回可被 try 捕获的错误文本。
///
/// 上下文取消/超时优先给出细分文本（`上下文已取消：…` / `上下文超时`）；
/// 其余令牌取消仍返回统一的 `执行已取消`。
pub fn check() -> Result<(), String> {
    if let Some(msg) = crate::runtime::state::context::current_error_text() {
        return Err(msg);
    }
    if tokens_cancelled() {
        Err("执行已取消".to_string())
    } else {
        Ok(())
    }
}

thread_local! {
    /// 当前线程的清理栈：后进先出执行，作用域由 [CleanupGuard] 界定。
    /// `None` 是作用域边界哨兵，保证空栈上的第一层作用域也能区分「未进入作用域」。
    #[allow(clippy::type_complexity)]
    static CLEANUPS: RefCell<Vec<Option<Box<dyn FnOnce()>>>> = const { RefCell::new(Vec::new()) };
}

/// 清理栈作用域：Drop 时把进入后登记的动作按 LIFO 依次执行。
pub struct CleanupGuard {
    depth: usize,
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let mut pending = CLEANUPS.with(|c| c.borrow_mut().split_off(self.depth));
        while let Some(entry) = pending.pop() {
            if let Some(f) = entry {
                f();
            }
        }
    }
}

/// 开启一层清理作用域；嵌套作用域只执行自己登记的动作。
pub fn enter_cleanups() -> CleanupGuard {
    CLEANUPS.with(|c| {
        let mut stack = c.borrow_mut();
        let depth = stack.len();
        stack.push(None);
        CleanupGuard { depth }
    })
}

/// 在最近一层清理作用域登记收尾动作；没有作用域时立即执行，避免动作丢失。
pub fn push_cleanup(f: impl FnOnce() + 'static) {
    CLEANUPS.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_empty() {
            drop(c);
            f();
        } else {
            c.push(Some(Box::new(f)));
        }
    })
}

/// 当前线程清理栈里待执行的动作数（不含作用域边界），测试与诊断用。
pub fn cleanup_depth() -> usize {
    CLEANUPS.with(|c| c.borrow().iter().filter(|entry| entry.is_some()).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_is_visible_only_inside_the_scope() {
        assert!(!active());
        assert!(!is_cancelled());
        let token = Arc::new(AtomicBool::new(false));
        {
            let _guard = enter(token.clone());
            assert!(active());
            assert!(!is_cancelled());
            assert!(check().is_ok());
            token.store(true, Ordering::Relaxed);
            assert!(is_cancelled());
            assert_eq!(check().unwrap_err(), "执行已取消");
        }
        assert!(!active());
        assert!(!is_cancelled());
    }

    #[test]
    fn token_chain_keeps_every_parent_and_restores_depth() {
        let outer = Arc::new(AtomicBool::new(false));
        let inner = Arc::new(AtomicBool::new(false));
        let _scope = enter(outer.clone());
        {
            let _chain = enter_tokens(vec![inner.clone()]);
            assert_eq!(tokens().len(), 2);
            inner.store(true, Ordering::Relaxed);
            assert!(is_cancelled());
            inner.store(false, Ordering::Relaxed);
            assert!(!is_cancelled());
        }
        assert_eq!(tokens().len(), 1);
        outer.store(true, Ordering::Relaxed);
        assert!(is_cancelled());
    }

    #[test]
    fn cleanups_run_lifo_and_scopes_do_not_leak() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let _scope = enter_cleanups();
            for i in 0..3 {
                let seen = seen.clone();
                push_cleanup(move || seen.lock().unwrap().push(i));
            }
            assert_eq!(cleanup_depth(), 3);
        }
        assert_eq!(*seen.lock().unwrap(), vec![2, 1, 0]);
        assert_eq!(cleanup_depth(), 0);

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let _outer = enter_cleanups();
            {
                let _inner = enter_cleanups();
                let seen2 = seen.clone();
                push_cleanup(move || seen2.lock().unwrap().push("inner"));
            }
            // 内层作用域结束时只执行自己登记的动作，外层稍后按 LIFO 执行。
            assert_eq!(*seen.lock().unwrap(), vec!["inner"]);
            let seen3 = seen.clone();
            push_cleanup(move || seen3.lock().unwrap().push("outer"));
        }
        assert_eq!(*seen.lock().unwrap(), vec!["inner", "outer"]);
    }

    #[test]
    fn nested_scope_restores_the_parent_token() {
        let parent = Arc::new(AtomicBool::new(false));
        let child = Arc::new(AtomicBool::new(true));
        let _outer = enter(parent.clone());
        {
            let _inner = enter(child.clone());
            assert!(is_cancelled());
        }
        assert!(!is_cancelled());
        parent.store(true, Ordering::Relaxed);
        assert!(is_cancelled());
    }
}
