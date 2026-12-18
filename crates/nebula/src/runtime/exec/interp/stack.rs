use super::*;

pub(crate) struct CallDepthGuard;

impl Drop for CallDepthGuard {
    fn drop(&mut self) {
        CALL_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

pub(super) fn current_call_depth() -> usize {
    CALL_DEPTH.with(|d| d.get())
}

pub(crate) fn enter_call_depth() -> std::result::Result<CallDepthGuard, usize> {
    let limit = crate::security::quota::effective_max_call_depth();
    CALL_DEPTH.with(|d| {
        let cur = d.get();
        if cur >= limit {
            Err(limit)
        } else {
            d.set(cur + 1);
            Ok(CallDepthGuard)
        }
    })
}

pub(super) struct CallStackGuard;

impl Drop for CallStackGuard {
    fn drop(&mut self) {
        CALL_STACK.with(|s| {
            let mut frames = s.borrow_mut();
            frames.pop();
            // 极深递归后不留大缓冲。
            if frames.capacity() > 256 {
                frames.shrink_to(64);
            }
        });
    }
}

/// 压入一帧调用栈。`line` 是调用点行号：先回填到调用方那一帧，
/// 新帧的行号等它自己报错或继续向下调用时再确定。
pub(super) fn push_call_frame(name: &str, path: &str, line: i64) -> CallStackGuard {
    CALL_STACK.with(|s| {
        let mut frames = s.borrow_mut();
        if let Some(caller) = frames.last_mut() {
            caller.line = line;
        }
        frames.push(crate::runtime::core::value::StackFrame {
            name: name.to_string(),
            path: path.to_string(),
            line: 0,
        });
    });
    CallStackGuard
}

/// 当前线程的调用栈快照；最深一帧的行号替换成出错行，空栈时补一帧「顶层」。
pub(super) fn capture_stack(ctx: &ExecCtx) -> Vec<crate::runtime::core::value::StackFrame> {
    let mut frames = CALL_STACK.with(|s| s.borrow().clone());
    match frames.last_mut() {
        Some(last) => {
            last.line = ctx.line();
        }
        None => frames.push(crate::runtime::core::value::StackFrame {
            name: String::new(),
            path: current_dic_path(ctx),
            line: ctx.line(),
        }),
    }
    frames
}

/// 当前线程调用栈最内层帧名（空栈返回空串）：调试器用它给函数作用域分组。
pub(crate) fn current_frame_name() -> String {
    CALL_STACK.with(|s| {
        s.borrow()
            .last()
            .map(|frame| frame.name.clone())
            .unwrap_or_default()
    })
}

pub(super) struct FeFrame {
    pub(super) v1: String,
    pub(super) v2: String,
    pub(super) items: Vec<(Value, String)>,
}

pub struct Interp<'a> {
    pub(super) ctx: &'a ExecCtx,
    pub(super) fe_frames: Vec<FeFrame>,
}

/// 嵌套 `vm::run` 时登记的调试帧；离开作用域（含异常/提前返回）自动回收。
///
/// 只在调试器已挂载时登记，未挂载时 `enter` 只做一次原子读。
pub(super) struct DebugFrameGuard {
    pub(super) pushed: bool,
}

impl DebugFrameGuard {
    pub(super) fn enter(name: &str) -> DebugFrameGuard {
        if !crate::toolkit::debug::attached() {
            return DebugFrameGuard { pushed: false };
        }
        let depth = crate::toolkit::debug::frame_depth() + 1;
        crate::toolkit::debug::push_frame(crate::toolkit::debug::FrameInfo {
            id: crate::toolkit::debug::next_frame_id(),
            name: name.to_string(),
            depth,
        });
        DebugFrameGuard { pushed: true }
    }
}

impl Drop for DebugFrameGuard {
    fn drop(&mut self) {
        if self.pushed {
            crate::toolkit::debug::pop_frame();
        }
    }
}

pub(super) const FRAME_POOL_CAP: usize = 8;

pub(super) struct FramePool {
    pub(super) vals: Vec<Arc<Val>>,
    pub(super) sys: Vec<Arc<SysState>>,
    pub(super) outs: Vec<Arc<SingleValue>>,
}

/// 取一个可复用的空变量表（池为空时新建）。
pub(super) fn pooled_val() -> Arc<Val> {
    FRAME_POOL
        .with(|c| c.borrow_mut().vals.pop())
        .unwrap_or_else(Val::arc)
}

/// 归还一个未执行的函数帧（JIT 直接求值后调用）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(super) fn recycle_val(v: Arc<Val>) {
    if Arc::strong_count(&v) == 1 && Arc::weak_count(&v) == 0 {
        if let Ok(v) = Arc::try_unwrap(v) {
            v.reset_for_reuse();
            FRAME_POOL.with(|c| {
                let mut pool = c.borrow_mut();
                if pool.vals.len() < FRAME_POOL_CAP {
                    pool.vals.push(Arc::new(v));
                }
            });
        }
    }
}

pub(super) struct PooledFrame(Option<ExecCtx>);

impl PooledFrame {
    pub(super) fn new(
        dic: Arc<crate::runtime::core::model::BuildValue>,
        g: Arc<Val>,
        p: Arc<Val>,
        owner: Option<Arc<str>>,
    ) -> PooledFrame {
        p.set_call_frame(true);
        if p.parent().is_none() {
            p.set_parent(Some(g));
        }
        let (sys, output) = FRAME_POOL.with(|c| {
            let mut pool = c.borrow_mut();
            (
                pool.sys.pop().unwrap_or_else(SysState::new),
                pool.outs.pop().unwrap_or_else(SingleValue::arc),
            )
        });
        PooledFrame(Some(ExecCtx {
            dic,
            val: DicVal { scope: p },
            sys,
            output,
            trigger: false,
            cur_line: std::sync::atomic::AtomicI64::new(0),
            owner,
            caller_p: None,
        }))
    }
}

impl std::ops::Deref for PooledFrame {
    type Target = ExecCtx;
    fn deref(&self) -> &ExecCtx {
        self.0.as_ref().expect("函数帧在析构后不可访问")
    }
}

impl std::ops::DerefMut for PooledFrame {
    fn deref_mut(&mut self) -> &mut ExecCtx {
        self.0.as_mut().expect("函数帧在析构后不可访问")
    }
}

impl Drop for PooledFrame {
    fn drop(&mut self) {
        let Some(ctx) = self.0.take() else {
            return;
        };
        let ExecCtx {
            dic,
            val,
            sys,
            output,
            ..
        } = ctx;
        let DicVal { scope: p } = val;
        drop(dic);
        FRAME_POOL.with(|c| {
            let mut pool = c.borrow_mut();
            if pool.vals.len() < FRAME_POOL_CAP
                && Arc::strong_count(&p) == 1
                && Arc::weak_count(&p) == 0
            {
                if let Ok(v) = Arc::try_unwrap(p) {
                    v.reset_for_reuse();
                    pool.vals.push(Arc::new(v));
                }
            }
            if pool.sys.len() < FRAME_POOL_CAP
                && Arc::strong_count(&sys) == 1
                && Arc::weak_count(&sys) == 0
            {
                if let Ok(s) = Arc::try_unwrap(sys) {
                    s.reset_for_reuse();
                    pool.sys.push(Arc::new(s));
                }
            }
            if pool.outs.len() < FRAME_POOL_CAP
                && Arc::strong_count(&output) == 1
                && Arc::weak_count(&output) == 0
            {
                if let Ok(o) = Arc::try_unwrap(output) {
                    o.reset_for_reuse();
                    pool.outs.push(Arc::new(o));
                }
            }
        });
    }
}
