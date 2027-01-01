//! `结束执行`：延迟执行。
//!
//! 单行语句 `结束执行 <语句>` 把语句登记到当前函数 / 词条 / 函数框的执行边界，
//! 在边界结束（正常返回或报错退出）时按 LIFO 依次执行；没有边界时立即执行，避免动作丢失。

use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicI64;
use std::sync::Arc;

use crate::runtime::core::model::{BuildValue, ExecCtx, SingleValue, SysState};
use crate::runtime::core::value::{DicVal, Val};

/// 一条待执行的 defer 语句。
struct Entry {
    text: String,
    line: i64,
    dic: Arc<BuildValue>,
    val: DicVal,
    owner: Option<Arc<str>>,
}

thread_local! {
    /// 当前线程的 defer 栈；作用域边界由 [Scope] 界定。
    static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    /// 当前生效的边界层数；为 0 时 `结束执行` 立即执行。
    static SCOPES: Cell<usize> = const { Cell::new(0) };
}

impl Entry {
    fn capture(ctx: &ExecCtx, text: String, line: i64) -> Entry {
        // 值捕获：保存登记时的变量快照，块内局部变量在函数结束时仍能读到。
        let (locals, anchor) = ctx.val.scope.snapshot_locals_and_anchor();
        let scope = Val::arc();
        scope.set_call_frame(true);
        scope.reset(locals);
        scope.set_parent(Some(anchor));
        Entry {
            text,
            line,
            dic: ctx.dic.clone(),
            val: DicVal { scope },
            owner: ctx.owner.clone(),
        }
    }
    /// 在登记时的变量作用域里执行语句，返回输出。
    fn run(&self) -> String {
        // 独立的 SysState：外层的返回 / 报错状态不能阻止清理语句执行。
        let ctx = ExecCtx {
            dic: self.dic.clone(),
            val: self.val.clone(),
            sys: SysState::new(),
            output: SingleValue::arc(),
            trigger: false,
            cur_line: AtomicI64::new(self.line),
            owner: self.owner.clone(),
            caller_p: None,
        };
        crate::runtime::exec::interp::dic_run_line(&ctx, std::slice::from_ref(&self.text), &[self.line])
    }
}

/// 执行边界：进入时开启一层作用域，结束时按 LIFO 执行登记的 defer。
pub struct Scope {
    depth: usize,
    active: bool,
}

impl Scope {
    /// 结束边界并执行全部 defer，返回 defer 的输出。
    pub fn finish(mut self) -> String {
        self.run_entries()
    }

    fn run_entries(&mut self) -> String {
        if !self.active {
            return String::new();
        }
        self.active = false;
        SCOPES.with(|s| s.set(s.get().saturating_sub(1)));
        let pending = ENTRIES.with(|entries| {
            let mut entries = entries.borrow_mut();
            if entries.len() > self.depth {
                entries.split_off(self.depth)
            } else {
                Vec::new()
            }
        });
        let mut out = String::new();
        for entry in pending.into_iter().rev() {
            out.push_str(&entry.run());
        }
        out
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        // 没有显式 finish（提前 return / 异常路径）时兜底执行，避免清理动作丢失。
        let _ = self.run_entries();
    }
}

/// 开启一层 defer 作用域。
pub fn enter() -> Scope {
    SCOPES.with(|s| s.set(s.get() + 1));
    let depth = ENTRIES.with(|entries| entries.borrow().len());
    Scope {
        depth,
        active: true,
    }
}

/// 登记一条 `结束执行` 语句；没有边界作用域时立即执行并写入当前输出。
pub fn push(ctx: &ExecCtx, text: String, line: i64) {
    if SCOPES.with(|s| s.get()) == 0 {
        let out = Entry::capture(ctx, text, line).run();
        ctx.output.add(&out);
        return;
    }
    ENTRIES.with(|entries| entries.borrow_mut().push(Entry::capture(ctx, text, line)));
}
