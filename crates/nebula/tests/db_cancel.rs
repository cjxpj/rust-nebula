//! 数据库查询的协作式取消（D1）。
//!
//! 覆盖三层行为：
//! 1. 查询前检查：已取消的令牌让 `查询` / `执行` / `创建mysql` 在真正访问数据库之前失败；
//! 2. SQLite 执行中打断：进度回调每 1000 条虚拟机指令检查一次取消，返回 SQLITE_INTERRUPT；
//! 3. 收尾：取消不会提交事务，也不会让连接不可用（进度回调随语句结束清除）。
//!
//! MySQL 的限制：语句一旦发出无法中途打断，只能在发送前与返回后检查取消；
//! 无 MySQL 服务端时测试只覆盖「发送前失败」，执行中打断无法在此验证。
//!
//! 注意术语：词库里 `名字=%变量%` 是「打印标签」语句（输出 `名字=值`），并不会定义变量；
//! 需要把值存进变量时用字面量赋值或 `名字:$调用$`。测试里的 `信息=%错.信息%` 依赖这一点
//! 把异常文本暴露在脚本输出中，再由 Rust 断言检查。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("db_cancel.n", src);
    dic_run(&dic, "main")
}

/// 后台线程：`delay` 后置位取消令牌，再 `hold` 后清除，模拟宿主取消又恢复。
fn cancel_later(
    token: Arc<AtomicBool>,
    delay: Duration,
    hold: Duration,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        token.store(true, Ordering::Relaxed);
        std::thread::sleep(hold);
        token.store(false, Ordering::Relaxed);
    })
}

/// 足够长的递归 CTE：不打断时需要十几秒才能算完，用来验证进度回调真的生效。
/// 使用有界递归，保证即使取消机制失效测试最终也能结束。
const LONG_CTE: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 100000000) SELECT sum(x) AS s FROM c";

#[test]
fn normal_query_still_returns_rows() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, v text)"$
$执行 %连接% "insert into t(v) values('甲')"$
行:$查询 %连接% "select id, v from t"$
=%行%"#,
    );
    assert!(out.contains("\"id\":1"), "{out}");
    assert!(out.contains("\"v\":\"甲\""), "{out}");
}

#[test]
fn pre_cancelled_query_fails_before_sqlite_runs() {
    let token = Arc::new(AtomicBool::new(true));
    let out = {
        let _guard = nebula::cancel::enter(token.clone());
        run(
            r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try 错:
    行:$查询 %连接% "select * from 不存在的表"$
结束
类型=%错.类型%
信息=%错.信息%
=%信息%"#,
        )
    };
    assert!(out.contains("执行已取消"), "{out}");
    // 若检查点缺失，这里会是「查询失败：no such table」。
    assert!(!out.contains("查询失败"), "{out}");
    assert!(out.contains("类型=数据库"), "{out}");
}

#[test]
fn pre_cancelled_exec_fails_before_sqlite_runs() {
    let token = Arc::new(AtomicBool::new(true));
    let out = {
        let _guard = nebula::cancel::enter(token.clone());
        run(
            r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try 错:
    $执行 %连接% "create table t(id integer)"$
结束
信息=%错.信息%
=%信息%"#,
        )
    };
    assert!(out.contains("执行已取消"), "{out}");
}

#[test]
fn pre_cancelled_mysql_connect_fails_without_network() {
    let token = Arc::new(AtomicBool::new(true));
    let started = Instant::now();
    let out = {
        let _guard = nebula::cancel::enter(token.clone());
        run(
            r#"[f]main
try 错:
    连接:$创建mysql "u" "p" "127.0.0.1:1" "" ""$
结束
信息=%错.信息%
=%信息%"#,
        )
    };
    let elapsed = started.elapsed();
    assert!(out.contains("执行已取消"), "{out}");
    // 127.0.0.1:1 上没有服务；如果检查点晚于建连，会看到连接失败而不是取消。
    assert!(!out.contains("MySQL连接失败"), "{out}");
    assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
}

#[test]
fn long_sqlite_query_is_interrupted_promptly() {
    let token = Arc::new(AtomicBool::new(false));
    let _guard = nebula::cancel::enter(token.clone());
    let helper = cancel_later(token.clone(), Duration::from_millis(250), Duration::from_millis(200));
    let started = Instant::now();
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try 错:
    行:$查询 %连接% "{LONG_CTE}"$
结束
信息=%错.信息%
=%信息%"#
    );
    let out = run(&src);
    let elapsed = started.elapsed();
    helper.join().unwrap();
    assert!(out.contains("执行已取消"), "{out}");
    assert!(elapsed < Duration::from_secs(5), "取消未及时生效：{elapsed:?}");
}

#[test]
fn same_connection_is_usable_after_cancellation() {
    let token = Arc::new(AtomicBool::new(false));
    let _guard = nebula::cancel::enter(token.clone());
    let helper = cancel_later(token.clone(), Duration::from_millis(250), Duration::from_millis(200));
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(n integer)"$
$执行 %连接% "insert into t(n) values(42)"$
try 错:
    行:$查询 %连接% "{LONG_CTE}"$
结束
取消信息=%错.信息%
成功:0
循环:2000000
    try 错2:
        行:$查询 %连接% "select n from t"$
        成功:1
    结束
    如果:%成功% >= 1
        >终止循环
    结束
结束
=重试%成功% 行%行%"#
    );
    let out = run(&src);
    helper.join().unwrap();
    assert!(out.contains("重试1"), "{out}");
    assert!(out.contains("取消信息=执行已取消"), "{out}");
    assert!(out.contains("\"n\":42"), "{out}");
}

#[test]
fn cancelled_inside_transaction_keeps_transaction_open() {
    let token = Arc::new(AtomicBool::new(false));
    let _guard = nebula::cancel::enter(token.clone());
    let helper = cancel_later(token.clone(), Duration::from_millis(250), Duration::from_millis(200));
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(n integer)"$
$开始事务 %连接%$
$执行 %连接% "insert into t(n) values(7)"$
try 错:
    行:$查询 %连接% "{LONG_CTE}"$
结束
取消信息=%错.信息%
状态:$事务状态 %连接%$
$回滚事务 %连接%$
回滚后:$事务状态 %连接%$
=状态%状态% 回滚后%回滚后%"#
    );
    let out = run(&src);
    helper.join().unwrap();
    assert!(out.contains("取消信息=执行已取消"), "{out}");
    // 取消不得静默提交：事务仍处于打开状态，必须由调用方显式回滚。
    assert!(out.contains("状态true"), "{out}");
    assert!(out.contains("回滚后false"), "{out}");
}

#[test]
fn object_method_exec_does_not_swallow_cancellation() {
    let token = Arc::new(AtomicBool::new(false));
    let _guard = nebula::cancel::enter(token.clone());
    let helper = cancel_later(token.clone(), Duration::from_millis(250), Duration::from_millis(200));
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try 错:
    $连接.执行 "{LONG_CTE}"$
结束
信息=%错.信息%
=%信息%"#
    );
    let out = run(&src);
    helper.join().unwrap();
    // 对象方法的 SQL 错误通常塞进 JSON 结果；取消必须作为错误抛出，不能被吞掉。
    assert!(out.contains("执行已取消"), "{out}");
    assert!(!out.contains("\"错误\""), "{out}");
}
