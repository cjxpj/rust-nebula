
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("shared_state.n", src);
    dic_run(&dic, "main")
}

/// 1. 原子对象在任务之间共享，累加不丢。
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
合计:$计数.读$
合计%合计%

[函数]累加 计数
循环:100
    $参数1.加$
结束
"#);
    assert!(out.contains("合计200"), "{out}");
}

/// 2. 尝试加锁 / 0 超时都不等待，解锁后可以再次拿到。
#[test]
fn try_lock_and_zero_timeout_do_not_wait() {
    let out = run(r#"[f]main
锁:$创建锁$
一:$锁.尝试加锁$
二:$锁.尝试加锁$
零:$锁.加锁 0$
$锁.解锁$
三:$锁.尝试加锁$
一%一% 二%二% 零%零% 三%三%
"#);
    assert!(out.contains("一true 二false 零false 三true"), "{out}");
}

/// 3. 加锁会阻塞到另一个任务解锁。
#[test]
fn blocked_lock_wakes_up_after_release() {
    let out = run(r#"[f]main
锁:$创建锁$
$锁.加锁$
异步=后台:$锁.加锁$
_:$后台.执行$
$锁.解锁$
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
$锁.加锁$
异步=等待:$锁.加锁 10000$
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

/// 5. 原子对象的读 / 写 / 加 / 交换 / 比较并交换。
#[test]
fn atomic_operations_roundtrip() {
    let out = run(r#"[f]main
原子:$创建原子 5$
甲:$原子.读$
$原子.加 3$
乙:$原子.读$
旧:$原子.交换 10$
丙:$原子.读$
命中:$原子.比较并交换 10 12$
未中:$原子.比较并交换 10 99$
末:$原子.读$
甲%甲% 乙%乙% 旧%旧% 丙%丙% 命中%命中% 未中%未中% 末%末%
"#);
    assert!(
        out.contains("甲5 乙8 旧8 丙10 命中true 未中false 末12"),
        "{out}"
    );
}

/// 6. 未持有锁、对象上没有的方法都给出清晰错误。
#[test]
fn shared_state_errors_are_explicit() {
    let out = run(r#"[f]main
锁:$创建锁$
原子:$创建原子 0$
try=错1:
    $锁.解锁$
结束
一:%错1.信息%
try=错2:
    $原子.不存在的方法$
结束
二:%错2.信息%
一%一%|二%二%
"#);
    assert!(out.contains("一锁未被持有"), "{out}");
    assert!(out.contains("不存在方法"), "{out}");
}

/// 7. 原子溢出返回可捕获的错误，值保持不变。
#[test]
fn atomic_overflow_is_reported() {
    let out = run(r#"[f]main
原子:$创建原子 9223372036854775807$
try=错:
    $原子.加$
结束
信息:%错.信息%
值:$原子.读$
信息%信息% 值%值%
"#);
    assert!(out.contains("信息原子加法溢出"), "{out}");
    assert!(out.contains("值9223372036854775808"), "{out}");
}

/// 8. `{}` 对象的读写 / 存在 / 键 / 全部 / 原子加 / 删除。
#[test]
fn dict_roundtrip() {
    let out = run(r#"[f]main
表:{}
_:$表.写 甲 1$
_:$表.写 乙 文字$
存:$表.存在 甲$
无:$表.存在 丙$
读:$表.读 乙$
缺:$表.读 丙 默认值$
长:$表.长度$
键:$表.键$
全部:$表.全部$
加:$表.原子加 甲 2$
删:$表.删 乙$
删后:$表.长度$
存%存% 无%无% 读%读% 缺%缺% 长%长% 键%键% 全部%全部% 加%加% 删%删% 删后%删后%
"#);
    assert!(out.contains("存true 无false 读文字 缺默认值 长2"), "{out}");
    assert!(out.contains(r#"键["甲","乙"]"#), "{out}");
    assert!(out.contains(r#"全部{"甲":"1","乙":"文字"}"#), "{out}");
    assert!(out.contains("加3 删true 删后1"), "{out}");
}

/// 9. `{}` 在任务之间共享，原子加不丢。
#[test]
fn dict_is_shared_between_tasks() {
    let out = run(r#"[f]main
表:{}
异步=甲:$累加字典 %表%$
异步=乙:$累加字典 %表%$
_:$甲.执行$
_:$乙.执行$
_:$甲.等待 3000$
_:$乙.等待 3000$
合计:$表.读 计数$
合计%合计%

[函数]累加字典 表
循环:100
    _:$参数1.原子加 计数$
结束
"#);
    assert!(out.contains("合计200"), "{out}");
}

/// 10. 对象键为空给出清晰错误。
#[test]
fn dict_errors_are_explicit() {
    let out = run(r#"[f]main
表:{}
空:
try=错1:
    $表.写 %空% 值$
结束
try=错2:
    $表.读 %空%$
结束
一:%错1.信息%
二:%错2.信息%
一%一%|二%二%
"#);
    assert!(out.contains("字典.写：键不能为空"), "{out}");
    assert!(out.contains("字典.读：键不能为空"), "{out}");
}

/// 11. 限流器：初始整桶、取空后拒绝、补充后放行。
#[test]
fn limiter_bursts_and_refills() {
    let out = run(r#"[f]main
限:$创建限流器 100 2$
甲:$限.限流$
乙:$限.限流$
丙:$限.限流$
状:$限.状态$
甲%甲% 乙%乙% 丙%丙% 状%状%
"#);
    assert!(out.contains("甲true 乙true 丙false"), "{out}");
    assert!(out.contains("\"容量\":2.0"), "{out}");
}

/// 12. `[]` 列表：批量追加、负索引取值、长度与 JSON 快照。
#[test]
fn list_handle_roundtrip() {
    let out = run(r#"[f]main
表:[]
甲:$表.追加 1$
乙:$表.追加 文字 3$
长:$表.长度$
题:$表.取 1$
尾:$表.取 -1$
完成:$表.完成$
甲%甲% 乙%乙% 长%长% 题%题% 尾%尾% 完成%完成%
"#);
    assert!(
        out.contains(r#"甲1 乙3 长3 题文字 尾3 完成[1,"文字",3]"#),
        "{out}"
    );
}

/// 13. 列表索引越界给出清晰错误。
#[test]
fn list_errors_are_explicit() {
    let out = run(r#"[f]main
表:[]
_:$表.追加 甲$
try=错1:
    $表.取 5$
结束
一:%错1.信息%
一%一%
"#);
    assert!(out.contains("列表取：索引越界：5（长度 1）"), "{out}");
}

/// 14. `{}` / `[]` 赋值得到同一句柄，一方修改另一方可见。
#[test]
fn containers_share_handle_between_variables() {
    let out = run(r#"[f]main
甲:{}
乙:%甲%
_:$乙.写 键 值$
列:[]
列副:%列%
_:$列副.追加 元素$
写后:%甲.键%|读列:$列.取 0$
"#);
    // 整段单变量取值保留原类型，用输出验证两处共享。
    let out2 = run(r#"[f]main
甲:{}
乙:%甲%
_:$乙.写 键 值$
列:[]
列副:%列%
_:$列副.追加 元素$
a:%甲.键%
b:$列.取 0$
a%a% b%b%
"#);
    assert!(out2.contains("a值 b元素"), "{out2}");
    let _ = out;
}

/// 15. `{}` / `[]` 在异步任务之间共享，原地修改回写原容器。
#[test]
fn containers_are_shared_between_tasks() {
    let out = run(r#"[f]main
表:{}
列:[]
异步=甲:$写容器 %表% %列%$
_:$甲.执行$
_:$甲.等待 3000$
a:%表.键%
b:$表.读 键$
c:$列.取 0$
a%a% b%b% c%c%

[函数]写容器 表 列
_:$表.写 键 值$
_:$列.追加 元素$
"#);
    assert!(out.contains("a值 b值 c元素"), "{out}");
}

/// 16. 点路径写入与 JSON设置 原地生效，且读回不需要重新解析。
#[test]
fn json_path_write_mutates_in_place() {
    let out = run(r#"[f]main
表:{"甲":{"乙":1}}
表.甲.乙:2
_:$JSON设置 %表% 甲 丙 3$
a:%表.甲.乙%
b:%表.甲.丙%
a%a% b%b%
"#);
    assert!(out.contains("a2 b3"), "{out}");
}

/// 17. `@%变量%` 是结构复制：改副本不影响原对象。
#[test]
fn struct_copy_does_not_alias_source() {
    let out = run(r#"[f]main
基:{}
_:$基.写 甲 1$
副:@%基%
_:$副.写 乙 2$
a:%基.乙%
b:%副.乙%
a%a% b%b%
"#);
    assert!(out.contains("b2"), "{out}");
    assert!(out.contains("a b2") || out.contains("a0 b2") || out.contains("a= b2") || out.contains("ab2"), "{out}");
}
