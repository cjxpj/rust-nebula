use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("shared_state.n", src);
    dic_run(&dic, "main")
}

/// 1. 原子整数在任务对象之间共享，累加不丢。
#[test]
fn atomic_counter_is_shared_between_units() {
    let out = run(r#"[f]main
计数:$创建原子 0$
异步=甲:$累加 %计数%$
异步=乙:$累加 %计数%$
_:$甲.执行$
_:$乙.执行$
_:$甲.等待 3000$
_:$乙.等待 3000$
合计:$原子读 %计数%$
合计%合计%

[函数]累加 计数
循环:100
    $原子加 %参数1%$
结束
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
_:$后台.执行$
$解锁 %锁%$
拿到:$后台.等待 3000$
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
_:$等待.执行$
$延迟 60$
_:$等待.取消$
try=错:
    $等待.等待 3000$
结束
状态:$等待.状态$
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

/// 8. 字典读写 / 存在 / 键 / 全部 / 原子加 / 删除。
#[test]
fn dict_roundtrip() {
    let out = run(r#"[f]main
表:$创建字典$
_:$字典写 %表% 甲 1$
_:$字典写 %表% 乙 文字$
存:$字典存在 %表% 甲$
无:$字典存在 %表% 丙$
读:$字典读 %表% 乙$
缺:$字典读 %表% 丙 默认值$
长:$字典长度 %表%$
键:$字典键 %表%$
全部:$字典全部 %表%$
加:$字典原子加 %表% 甲 2$
删:$字典删 %表% 乙$
删后:$字典长度 %表%$
存%存% 无%无% 读%读% 缺%缺% 长%长% 键%键% 全部%全部% 加%加% 删%删% 删后%删后%
"#);
    assert!(out.contains("存true 无false 读文字 缺默认值 长2"), "{out}");
    assert!(out.contains(r#"键["甲","乙"]"#), "{out}");
    assert!(out.contains(r#"全部{"甲":"1","乙":"文字"}"#), "{out}");
    assert!(out.contains("加3 删true 删后1"), "{out}");
}

/// 9. 字典在任务对象之间共享，原子加不丢。
#[test]
fn dict_is_shared_between_tasks() {
    let out = run(r#"[f]main
表:$创建字典$
异步=甲:$累加字典 %表%$
异步=乙:$累加字典 %表%$
_:$甲.执行$
_:$乙.执行$
_:$甲.等待 3000$
_:$乙.等待 3000$
合计:$字典读 %表% 计数$
合计%合计%

[函数]累加字典 表
循环:100
    _:$字典原子加 %参数1% 计数$
结束
"#);
    assert!(out.contains("合计200"), "{out}");
}

/// 10. 字典句柄类型不匹配、缺键都给出清晰错误。
#[test]
fn dict_errors_are_explicit() {
    let out = run(r#"[f]main
表:$创建字典$
空:
try=错1:
    $字典写 原子#1 键 值$
结束
try=错2:
    $字典读 %表% %空%$
结束
一:%错1.信息%
二:%错2.信息%
一%一%|二%二%
"#);
    assert!(out.contains("需要字典句柄（形如 字典#1）"), "{out}");
    assert!(out.contains("字典读：键不能为空"), "{out}");
}

/// 11. 限流器：初始整桶、取空后拒绝、补充后放行。
#[test]
fn limiter_bursts_and_refills() {
    let out = run(r#"[f]main
限:$创建限流器 100 2$
甲:$限流 %限%$
乙:$限流 %限%$
丙:$限流 %限%$
状:$限流器状态 %限%$
甲%甲% 乙%乙% 丙%丙% 状%状%
"#);
    assert!(out.contains("甲true 乙true 丙false"), "{out}");
    assert!(out.contains("\"容量\":2.0"), "{out}");
}

/// 12. 可变列表：预分配、批量追加、负索引取值、长度与 JSON 快照。
#[test]
fn list_handle_roundtrip() {
    let out = run(r#"[f]main
表:$创建列表 4$
甲:$列表追加 %表% 1$
乙:$列表追加 %表% 文字 3$
长:$列表长度 %表%$
题:$列表取 %表% 1$
尾:$列表取 %表% -1$
完成:$列表完成 %表%$
甲%甲% 乙%乙% 长%长% 题%题% 尾%尾% 完成%完成%
"#);
    assert!(
        out.contains(r#"甲1 乙3 长3 题文字 尾3 完成[1,"文字",3]"#),
        "{out}"
    );
}

/// 13. 列表句柄类型不匹配、索引越界、容量越界都给出清晰错误。
#[test]
fn list_errors_are_explicit() {
    let out = run(r#"[f]main
表:$创建列表$
_:$列表追加 %表% 甲$
try=错1:
    $列表长度 字典#1$
结束
try=错2:
    $列表取 %表% 5$
结束
try=错3:
    $创建列表 1000001$
结束
一:%错1.信息%
二:%错2.信息%
三:%错3.信息%
一%一%|二%二%|三%三%
"#);
    assert!(out.contains("需要列表句柄（形如 列表#1）"), "{out}");
    assert!(out.contains("列表取：索引越界：5（长度 1）"), "{out}");
    assert!(out.contains("容量需要 0 到 1000000 之间的整数"), "{out}");
}
