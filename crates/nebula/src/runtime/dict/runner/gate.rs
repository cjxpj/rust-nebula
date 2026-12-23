use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::base::error::{EngineError, Result};

/// 等待单个库初始化的上限，防止异常实现让启动线程永久挂起。
const LIB_INIT_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// 等待时的轮询切片：用于及时响应取消令牌。
const WAIT_SLICE: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
enum State {
    Initializing { owner: ThreadId, body_started: bool },
    Ready,
    Failed(String),
}

#[derive(Default)]
struct GateInner {
    states: HashMap<String, State>,
    /// 等待边：线程正在初始化的库 → 它等待就绪的目标库。
    waiting: HashMap<String, String>,
}

static GATE: OnceLock<(Mutex<GateInner>, Condvar)> = OnceLock::new();

thread_local! {
    /// 本线程持有初始化权且尚未完成的库（栈底到栈顶），用于环检测与等待边归属。
    static HOLDING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn gate() -> &'static (Mutex<GateInner>, Condvar) {
    GATE.get_or_init(|| (Mutex::new(GateInner::default()), Condvar::new()))
}

fn lock_gate() -> MutexGuard<'static, GateInner> {
    gate().0.lock().unwrap_or_else(|e| e.into_inner())
}

fn current_thread() -> ThreadId {
    std::thread::current().id()
}

fn holding_snapshot() -> Vec<String> {
    HOLDING.with(|s| s.borrow().clone())
}

fn push_holding(name: &str) {
    HOLDING.with(|s| s.borrow_mut().push(name.to_string()));
}

fn pop_holding(name: &str) {
    HOLDING.with(|s| {
        let mut v = s.borrow_mut();
        if let Some(pos) = v.iter().rposition(|n| n == name) {
            v.remove(pos);
        }
    });
}

fn stack_cycle(stack: &[String], pos: usize) -> String {
    let mut parts: Vec<String> = stack[pos..].to_vec();
    parts.push(stack[pos].clone());
    parts.join(" → ")
}

fn detect_cycle(g: &GateInner, stack: &[String], target: &str) -> Option<String> {
    let cur = stack.last()?;
    let mut chain = vec![target.to_string()];
    let mut cursor = target.to_string();
    let mut seen: HashSet<String> = HashSet::new();
    while seen.insert(cursor.clone()) {
        if stack.contains(&cursor) {
            let mut parts = vec![cur.clone()];
            parts.extend(chain.iter().cloned());
            return Some(parts.join(" → "));
        }
        if !matches!(g.states.get(&cursor), Some(State::Initializing { .. })) {
            break;
        }
        let Some(next) = g.waiting.get(&cursor) else {
            break;
        };
        cursor = next.clone();
        chain.push(cursor.clone());
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 运行期 `$引入`：本线程负责编译并执行目标库初始化。
    #[cfg(not(target_arch = "wasm32"))]
    Import,
    /// 执行已有初始化词条：本线程负责执行目标库初始化体。
    Run,
}

pub struct LibGuard {
    name: String,
    pushed: bool,
    finished: bool,
}

impl LibGuard {
    fn new(name: &str, pushed: bool) -> LibGuard {
        LibGuard {
            name: name.to_string(),
            pushed,
            finished: false,
        }
    }

    fn mark_ready(&self) {
        let mut g = lock_gate();
        if matches!(
            g.states.get(&self.name),
            Some(State::Initializing { owner, .. }) if *owner == current_thread()
        ) {
            g.states.insert(self.name.clone(), State::Ready);
            gate().1.notify_all();
        }
    }

    fn mark_failed(&self, msg: &str) {
        let mut g = lock_gate();
        if matches!(
            g.states.get(&self.name),
            Some(State::Initializing { owner, .. }) if *owner == current_thread()
        ) {
            g.states.insert(self.name.clone(), State::Failed(msg.to_string()));
            gate().1.notify_all();
        }
    }

    /// 标记当前库初始化完成并唤醒等待者。
    pub fn finish(mut self) {
        self.mark_ready();
        self.finished = true;
    }

    /// 标记当前库初始化失败并唤醒等待者。
    pub fn fail(mut self, msg: &str) {
        self.mark_failed(msg);
        self.finished = true;
    }
}

impl Drop for LibGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.mark_failed("库初始化异常终止");
        }
        if self.pushed {
            pop_holding(&self.name);
        }
    }
}

fn claim_new(g: &mut GateInner, name: &str, me: ThreadId, mode: Mode) -> Option<LibGuard> {
    g.states.insert(
        name.to_string(),
        State::Initializing {
            owner: me,
            body_started: matches!(mode, Mode::Run),
        },
    );
    push_holding(name);
    Some(LibGuard::new(name, true))
}

fn acquire(name: &str, mode: Mode) -> Result<Option<LibGuard>> {
    let me = current_thread();
    let (lock, cvar) = gate();
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let stack = holding_snapshot();
        match g.states.get(name).cloned() {
            None => return Ok(claim_new(&mut g, name, me, mode)),
            Some(State::Ready) => return Ok(None),
            // 失败状态允许新的显式调用重试；正在等待的线程在等待循环内直接拿到失败原因。
            Some(State::Failed(_)) => return Ok(claim_new(&mut g, name, me, mode)),
            Some(State::Initializing { owner, body_started }) => {
                if owner == me {
                    match mode {
                        #[cfg(not(target_arch = "wasm32"))]
                        Mode::Import => {
                            if let Some(pos) = stack.iter().position(|n| n == name) {
                                if pos + 1 == stack.len() {
                                    return Ok(None);
                                }
                                return Err(EngineError::new(format!(
                                    "库初始化循环依赖：{}",
                                    stack_cycle(&stack, pos)
                                )));
                            }
                            return Ok(None);
                        }
                        Mode::Run => {
                            if !body_started {
                                if stack.last().map(|s| s.as_str()) != Some(name) {
                                    if let Some(pos) = stack.iter().position(|n| n == name) {
                                        return Err(EngineError::new(format!(
                                            "库初始化循环依赖：{}",
                                            stack_cycle(&stack, pos)
                                        )));
                                    }
                                }
                                g.states.insert(
                                    name.to_string(),
                                    State::Initializing {
                                        owner: me,
                                        body_started: true,
                                    },
                                );
                                return Ok(Some(LibGuard::new(name, false)));
                            }
                            if stack.last().map(|s| s.as_str()) == Some(name) {
                                return Ok(None);
                            }
                            if let Some(pos) = stack.iter().position(|n| n == name) {
                                return Err(EngineError::new(format!(
                                    "库初始化循环依赖：{}",
                                    stack_cycle(&stack, pos)
                                )));
                            }
                            return Ok(None);
                        }
                    }
                }
                if let Some(cycle) = detect_cycle(&g, &stack, name) {
                    return Err(EngineError::new(format!("库初始化循环依赖：{cycle}")));
                }
                let waiter = stack.last().cloned();
                if let Some(w) = &waiter {
                    g.waiting.insert(w.clone(), name.to_string());
                }
                let deadline = Instant::now() + LIB_INIT_WAIT_TIMEOUT;
                let mut outcome: Result<()> = Ok(());
                loop {
                    if crate::base::cancel::is_cancelled() {
                        outcome = Err(EngineError::new("等待库初始化已取消"));
                        break;
                    }
                    match g.states.get(name) {
                        Some(State::Initializing { owner, .. }) if *owner != me => {}
                        Some(State::Failed(msg)) => {
                            outcome = Err(EngineError::new(msg.clone()));
                            break;
                        }
                        _ => break,
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        outcome = Err(EngineError::new(format!(
                            "等待库「{name}」初始化超时（{} 秒）",
                            LIB_INIT_WAIT_TIMEOUT.as_secs()
                        )));
                        break;
                    }
                    let slice = (deadline - now).min(WAIT_SLICE);
                    let (next, _) = cvar.wait_timeout(g, slice).unwrap_or_else(|e| e.into_inner());
                    g = next;
                }
                if let Some(w) = &waiter {
                    if g.waiting.get(w).map(|s| s.as_str()) == Some(name) {
                        g.waiting.remove(w);
                    }
                }
                if let Err(e) = outcome {
                    return Err(e);
                }
                continue;
            }
        }
    }
}

/// 运行期 `$引入 <库名>$` 认领初始化权：返回 Some 表示本线程负责编译并初始化。
#[cfg(not(target_arch = "wasm32"))]
pub fn acquire_for_import(name: &str) -> Result<Option<LibGuard>> {
    acquire(name, Mode::Import)
}

/// 执行已编译的库初始化词条：返回 Some 表示本线程负责执行初始化体，None 表示已就绪或重入。
pub fn acquire_for_run(name: &str) -> Result<Option<LibGuard>> {
    acquire(name, Mode::Run)
}

/// 库的 `[f]初始化` 是否已完成。
pub fn is_ready(name: &str) -> bool {
    matches!(lock_gate().states.get(name), Some(State::Ready))
}

/// 读取库初始化失败原因（未失败返回 None）。
#[cfg(not(target_arch = "wasm32"))]
pub fn failure_of(name: &str) -> Option<String> {
    match lock_gate().states.get(name) {
        Some(State::Failed(msg)) => Some(msg.clone()),
        _ => None,
    }
}

/// 清空库生命周期状态（热重载 / 测试复位）。
pub fn reset() {
    let mut g = lock_gate();
    g.states.clear();
    g.waiting.clear();
    drop(g);
    HOLDING.with(|s| s.borrow_mut().clear());
}

/// 移除单个库的生命周期状态（运行期卸载库用），使下次引入可重新初始化。
pub fn remove(name: &str) {
    let mut g = lock_gate();
    g.states.remove(name);
    // 其它库若正等待本库，清掉对应的等待边，避免悬挂引用。
    g.waiting.retain(|_, target| target != name);
}

/// 异步任务创建时的初始化栈快照：任务里运行期 `$引入` 要能识别它代表哪个库。
pub fn task_holding_snapshot() -> Vec<String> {
    holding_snapshot()
}

pub struct TaskHoldingGuard {
    prev: Vec<String>,
}

impl Drop for TaskHoldingGuard {
    fn drop(&mut self) {
        HOLDING.with(|s| *s.borrow_mut() = std::mem::take(&mut self.prev));
    }
}

/// 在异步任务线程恢复创建方的初始化栈。
pub fn enter_task_holding(stack: Vec<String>) -> TaskHoldingGuard {
    let prev = HOLDING.with(|s| s.replace(stack));
    TaskHoldingGuard { prev }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cross_thread_cycle_is_detected() {
        reset();
        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        let a = std::thread::spawn(move || {
            let guard = acquire_for_import("GateA").expect("认领 A").expect("应执行 A");
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(80));
            match acquire_for_import("GateB") {
                Err(e) => {
                    guard.fail(&e.message);
                    e.message
                }
                Ok(_) => {
                    guard.finish();
                    panic!("A 等待 B 应检测到循环依赖");
                }
            }
        });
        rx.recv().unwrap();
        let b = std::thread::spawn(move || {
            let guard = acquire_for_import("GateB").expect("认领 B").expect("应执行 B");
            tx2.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(80));
            match acquire_for_import("GateA") {
                Err(e) => {
                    guard.fail(&e.message);
                    e.message
                }
                Ok(_) => {
                    guard.finish();
                    panic!("B 等待 A 应检测到循环依赖");
                }
            }
        });
        let ea = a.join().expect("A 线程异常");
        let eb = b.join().expect("B 线程异常");
        assert!(ea.contains("循环依赖"), "A 错误应说明循环依赖：{ea}");
        assert!(eb.contains("循环依赖"), "B 错误应说明循环依赖：{eb}");
        reset();
    }
}
