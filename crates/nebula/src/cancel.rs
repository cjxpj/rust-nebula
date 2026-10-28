//! 协作式取消：让阻塞等待（延迟、子进程、HTTP 超时预算）在宿主取消后尽快返回。
//!
//! 取消令牌由 Runner 的 SysState 持有，执行入口通过 thread-local 栈登记当前生效的令牌。
//! 嵌套执行（执行器、函数调用、异步 #:）会叠加令牌，任意一层被取消都视为已取消；
//! 这不是抢占式中断，已经进入的内核调用只能依赖自身超时收敛。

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

/// 当前线程是否登记了至少一个取消令牌。
pub fn active() -> bool {
    TOKENS.with(|t| !t.borrow().is_empty())
}

/// 当前线程是否已被取消（任意一段嵌套执行取消即返回 true）。
pub fn is_cancelled() -> bool {
    TOKENS.with(|t| t.borrow().iter().any(|token| token.load(Ordering::Relaxed)))
}

/// 取消检查点：已取消时返回可被 try 捕获的错误文本。
pub fn check() -> Result<(), String> {
    if is_cancelled() {
        Err("执行已取消".to_string())
    } else {
        Ok(())
    }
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
