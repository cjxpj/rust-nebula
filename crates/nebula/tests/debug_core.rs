//! T4.0 内部调试面集成测试：断点、继续、单步与帧栈。
//!
//! 调试状态是进程级单例，所有用例用 TEST_LOCK 串行；每个用例结束 disable + reset。

use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use nebula::{debug, dic_run, NebulaDic};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const PATH: &str = "debug_core.n";

/// 1 空（首行需空行分隔块头）/ 2 [函数]内层 / 3 甲 / 4 乙 / 5 空 /
/// 6 [函数]外层 / 7 丙 / 8 $内层$ / 9 丁 / 10 空 / 11 [f]main / 12 $外层$。
/// 输出应为 丙甲乙丁。
const SRC: &str = "
[函数]内层
甲
乙

[函数]外层
丙
$内层$
丁

[f]main
$外层$
";

fn line_of(needle: &str) -> i64 {
    SRC.lines()
        .position(|l| l == needle)
        .map(|i| i as i64 + 1)
        .unwrap_or_else(|| panic!("源码里没有 {needle:?}"))
}

fn spawn_run() -> thread::JoinHandle<String> {
    thread::spawn(|| dic_run(&NebulaDic::from_text(PATH, SRC), "main"))
}

#[test]
fn detached_run_ignores_breakpoints() {
    let _g = lock();
    debug::reset();

    let d = NebulaDic::from_text(PATH, SRC);
    let ids = debug::set_breakpoints(PATH, &[line_of("甲")]);
    assert_eq!(ids.len(), 1, "应登记一个断点");
    assert!(!debug::attached(), "未 enable 时不应挂载");

    let out = dic_run(&d, "main");
    assert_eq!(out, "丙甲乙丁");

    let st = debug::stats();
    assert_eq!(st.hits, 0, "未挂载时不应产生行事件");
    assert_eq!(st.stops, 0);
    assert_eq!(st.frames_pushed, 0);

    debug::disable();
    debug::reset();
}

#[test]
fn breakpoint_stops_and_continue() {
    let _g = lock();
    debug::reset();
    debug::enable();

    let bp_line = line_of("乙");
    assert_eq!(debug::set_breakpoints(PATH, &[bp_line]).len(), 1);
    let h = spawn_run();

    let ev = debug::wait_stopped(Duration::from_secs(5)).expect("断点未命中");
    assert_eq!(ev.reason, debug::StoppedReason::Breakpoint);
    assert_eq!(ev.path, PATH);
    assert_eq!(ev.line, bp_line);
    assert_eq!(ev.depth, 2, "乙 在内层，帧深度应为 2");
    assert_eq!(ev.frames.len(), 2);
    assert_eq!(ev.frames[0].name, "外层");
    assert_eq!(ev.frames[1].name, "内层");
    assert_eq!(ev.frames[1].depth, 2);
    assert!(debug::is_stopped());
    assert_eq!(debug::run_state(), debug::RunState::Stopped);

    assert!(debug::resume(), "暂停中 resume 应返回 true");
    assert_eq!(debug::run_state(), debug::RunState::Running);

    let out = h.join().expect("执行线程 panic");
    assert_eq!(out, "丙甲乙丁");

    let st = debug::stats();
    assert_eq!(st.stops, 1);
    assert_eq!(st.frames_pushed, 2);
    assert_eq!(st.frames_popped, 2);
    assert_eq!(st.max_frame_depth, 2);

    debug::disable();
    debug::reset();
}

#[test]
fn step_over_skips_callee() {
    let _g = lock();
    debug::reset();
    debug::enable();

    let call_line = line_of("$内层$");
    let after_line = line_of("丁");
    assert_eq!(debug::set_breakpoints(PATH, &[call_line]).len(), 1);
    let h = spawn_run();

    let ev = debug::wait_stopped(Duration::from_secs(5)).expect("断点未命中");
    assert_eq!((ev.line, ev.depth, ev.frames.len()), (call_line, 1, 1));

    assert!(debug::step_over(), "暂停中 step_over 应被接受");
    let ev = debug::wait_stopped(Duration::from_secs(5)).expect("step_over 未停下");
    assert_eq!(ev.reason, debug::StoppedReason::Step);
    assert_eq!(ev.line, after_line, "step_over 不应进入内层，应停在 丁");
    assert_eq!(ev.depth, 1);
    assert_eq!(ev.frames.len(), 1, "step_over 期间内层帧应已回收");

    assert!(debug::resume());
    assert_eq!(h.join().expect("执行线程 panic"), "丙甲乙丁");
    assert_eq!(debug::stats().steps, 1);

    debug::disable();
    debug::reset();
}

#[test]
fn nested_frame_depth() {
    let _g = lock();
    debug::reset();
    debug::enable();

    let outer_line = line_of("丙");
    let inner_line = line_of("甲");
    assert_eq!(
        debug::set_breakpoints(PATH, &[outer_line, inner_line]).len(),
        2
    );
    let h = spawn_run();

    let ev = debug::wait_stopped(Duration::from_secs(5)).expect("丙 未命中");
    assert_eq!((ev.line, ev.depth, ev.frames.len()), (outer_line, 1, 1));
    assert_eq!(ev.frames[0].name, "外层");
    assert!(debug::resume());

    let ev = debug::wait_stopped(Duration::from_secs(5)).expect("甲 未命中");
    assert_eq!((ev.line, ev.depth, ev.frames.len()), (inner_line, 2, 2));
    let names: Vec<&str> = ev.frames.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["外层", "内层"]);
    assert_eq!(ev.frames[0].depth, 1);
    assert_eq!(ev.frames[1].depth, 2);
    assert_ne!(ev.frames[0].id, ev.frames[1].id, "帧 id 应唯一");
    assert!(debug::resume());

    assert_eq!(h.join().expect("执行线程 panic"), "丙甲乙丁");
    let st = debug::stats();
    assert_eq!(st.frames_pushed, 2);
    assert_eq!(st.frames_popped, 2);
    assert_eq!(st.max_frame_depth, 2);
    assert!(debug::frames().is_empty(), "主线程不应有残留帧");

    debug::disable();
    debug::reset();
}

#[test]
fn empty_breakpoints_run_normally() {
    let _g = lock();
    debug::reset();
    debug::enable();
    assert!(debug::breakpoints().is_empty());

    let out = dic_run(&NebulaDic::from_text(PATH, SRC), "main");
    assert_eq!(out, "丙甲乙丁");

    let st = debug::stats();
    assert_eq!(st.stops, 0, "空断点表不应停下");
    assert!(st.hits > 0, "挂载后应经过行事件");
    assert!(debug::breakpoints().is_empty());

    debug::disable();
    debug::reset();
}
