use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("shared_state.n", src);
    dic_run(&dic, "main")
}

/// 1. 原子整数在并发单元之间共享，累加不丢。
#[test]
fn atomic_counter_is_shared_between_units() {
    let out = run(r#"[f]main
计数:$创建原子 0$
并发 全部:
    循环:4
        循环:25
            加:$原子加 %计数%$
        结束
    结束
    循环:4
        循环:25
            加:$原子加 %计数%$
        结束
    结束
结束
合计:$原子读 %计数%$
合计%合计%
"#);
    assert!(out.contains("合计200"), "{out}");
}

/// 2. 尝试加锁 / 0 超时都不等待，解锁后可以再次拿到。
#[test]
fn try_lock_and_zero_timeout_do_not_wait() {
    let out = run(r#"[f]main
锁:$创建锁$
一:$尝试加锁 %锁%$
二:$尝试加锁 %锁%$
零:$加锁 %锁% 0$
$解锁 %锁%$
三:$尝试加锁 %锁%$
一%一% 二%二% 零%零% 三%三%
"#);
    assert!(out.contains("一true 二false 零false 三true"), "{out}");
}

/// 3. 加锁会阻塞到另一个任务解锁。
#[test]
fn blocked_lock_wakes_up_after_release() {
    let out = run(r#"[f]main
锁:$创建锁$
$加锁 %锁%$
异步=后台:$加锁 %锁%$
$解锁 %锁%$
拿到:$等待任务 %后台% 3000$
拿到%拿到%
"#);
    assert!(out.contains("拿到true"), "{out}");
}

/// 4. 等待加锁期间被取消，任务状态是取消。
#[test]
fn waiting_lock_respects_cancellation() {
    let out = run(r#"[f]main
锁:$创建锁$
$加锁 %锁%$
异步=等待:$加锁 %锁% 10000$
$延迟 60$
$取消任务 %等待%$
try=错:
    $等待任务 %等待% 3000$
结束
状态:$任务状态 %等待%$
状态%状态%
"#);
    assert!(out.contains("状态取消"), "{out}");
}

/// 5. 原子读 / 加 / 写 / 交换 / 比较并交换。
#[test]
fn atomic_operations_roundtrip() {
    let out = run(r#"[f]main
原子:$创建原子 5$
甲:$原子读 %原子%$
$原子加 %原子% 3$
乙:$原子读 %原子%$
旧:$原子交换 %原子% 10$
丙:$原子读 %原子%$
命中:$原子比较并交换 %原子% 10 12$
未中:$原子比较并交换 %原子% 10 99$
末:$原子读 %原子%$
甲%甲% 乙%乙% 旧%旧% 丙%丙% 命中%命中% 未中%未中% 末%末%
"#);
    assert!(
        out.contains("甲5 乙8 旧8 丙10 命中true 未中false 末12"),
        "{out}"
    );
}

/// 6. 句柄类型不匹配、未持有锁都给出清晰错误。
#[test]
fn shared_state_errors_are_explicit() {
    let out = run(r#"[f]main
锁:$创建锁$
try=错1:
    $解锁 %锁%$
结束
一:%错1.信息%
try=错2:
    $原子加 通道#1$
结束
二:%错2.信息%
一%一%|二%二%
"#);
    assert!(out.contains("一锁未被持有"), "{out}");
    assert!(out.contains("需要原子句柄（形如 原子#1）"), "{out}");
}

/// 7. 原子溢出返回可捕获的错误，值保持不变。
#[test]
fn atomic_overflow_is_reported() {
    let out = run(r#"[f]main
原子:$创建原子 9223372036854775807$
try=错:
    $原子加 %原子%$
结束
信息:%错.信息%
值:$原子读 %原子%$
信息%信息% 值%值%
"#);
    assert!(out.contains("信息原子加法溢出"), "{out}");
    assert!(out.contains("值9223372036854775807"), "{out}");
}
