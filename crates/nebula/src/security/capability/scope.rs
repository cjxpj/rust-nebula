use super::*;

// ---------------------------------------------------------------------------
// 全局策略与执行器子策略
// ---------------------------------------------------------------------------

pub(super) type SharedPolicy = Arc<CapPolicy>;

pub(super) static POLICY: OnceLock<Mutex<Option<SharedPolicy>>> = OnceLock::new();

pub(super) fn policy_slot() -> &'static Mutex<Option<SharedPolicy>> {
    POLICY.get_or_init(|| Mutex::new(None))
}

pub(super) fn lock_policy() -> std::sync::MutexGuard<'static, Option<SharedPolicy>> {
    policy_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 替换进程级能力策略。
pub fn set_policy(policy: CapPolicy) {
    *lock_policy() = Some(Arc::new(policy));
}

/// 清除进程级能力策略（回到 Legacy 行为，测试与嵌入式宿主使用）。
pub fn clear_policy() {
    *lock_policy() = None;
}

/// 读取进程级策略快照。
pub fn policy() -> Option<SharedPolicy> {
    lock_policy().clone()
}

/// 当前是否有任何 Enforce 策略（全局或子策略）生效。
pub fn enforcing() -> bool {
    if policy().map(|p| p.is_enforce()).unwrap_or(false) {
        return true;
    }
    CHILD_POLICIES.with(|stack| stack.borrow().iter().any(|p| p.is_enforce()))
}

pub(super) fn child_policies() -> Vec<SharedPolicy> {
    CHILD_POLICIES.with(|stack| stack.borrow().clone())
}

/// 能力作用域快照：在注册/派生点捕获当前子策略栈，执行时重新进入。
///
/// 快照只包含子策略，不含全局策略——执行时全局策略照样检查，
/// 因此注册时窄、执行时宽不会放大权限，注册时宽、执行时窄也不会放宽，始终取交集。
#[derive(Debug, Clone, Default)]
pub struct ScopeSnapshot {
    pub(super) policies: Vec<SharedPolicy>,
}

impl ScopeSnapshot {
    /// 捕获当前线程的子策略栈。
    pub fn capture() -> ScopeSnapshot {
        ScopeSnapshot {
            policies: child_policies(),
        }
    }

    /// 快照是否为空（常见情况，进入/退出没有额外开销）。
    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    /// 在当前线程重新进入快照，Drop 时恢复原状。
    pub fn enter(&self) -> CapScope {
        if self.policies.is_empty() {
            return CapScope { depth: 0 };
        }
        CHILD_POLICIES.with(|stack| {
            let mut stack = stack.borrow_mut();
            stack.extend(self.policies.iter().cloned());
        });
        CapScope {
            depth: self.policies.len(),
        }
    }
}

/// 捕获当前能力作用域（HTTP 路由注册、定时任务注册等跨线程入口使用）。
pub fn capture_scope() -> ScopeSnapshot {
    ScopeSnapshot::capture()
}

/// 子策略作用域：压栈若干层策略，Drop 时按层弹出。
pub struct CapScope {
    pub(super) depth: usize,
}

impl Drop for CapScope {
    fn drop(&mut self) {
        if self.depth > 0 {
            CHILD_POLICIES.with(|stack| {
                let mut stack = stack.borrow_mut();
                for _ in 0..self.depth {
                    stack.pop();
                }
            });
        }
    }
}

/// 进入子策略作用域（执行器、派生执行），子策略与全局策略取交集。
pub fn enter_child(policy: CapPolicy) -> CapScope {
    CHILD_POLICIES.with(|stack| stack.borrow_mut().push(Arc::new(policy)));
    CapScope { depth: 1 }
}

/// 供 sandbox::enter_inherit 使用：全局 Enforce 时随执行器继承同一策略。
/// 子策略与全局策略取交集，因此不会放宽父策略。
pub fn enter_inherited() -> CapScope {
    match policy() {
        Some(p) if p.is_enforce() => {
            CHILD_POLICIES.with(|stack| stack.borrow_mut().push(p));
            CapScope { depth: 1 }
        }
        _ => CapScope { depth: 0 },
    }
}
