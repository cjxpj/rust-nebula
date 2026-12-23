#![cfg(feature = "sqlite")]
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nebula::data::db_pool::{idle_conns, live_conns};
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("db_pool.n", src);
    dic_run(&dic, "main")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "nebula_db_pool_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn dsl_path(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// 建一个只含 t(x) 的空库，并留下一条已关闭的池连接。
fn prepare_db(tag: &str) -> (PathBuf, PathBuf) {
    let dir = temp_dir(tag);
    let db = dir.join("app.db");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.执行 "create table t(x integer)"$
$连接.关闭$
=ok"#,
        dsl_path(&db)
    );
    let out = run(&src);
    assert!(out.contains("ok"), "{out}");
    (dir, db)
}

#[test]
fn two_threads_query_same_database_without_serializing() {
    let (dir, db) = prepare_db("concurrent");
    let path = dsl_path(&db);

    // 线程 A：在事务里跑一条约 2 秒的查询，整个查询期间独占自己的连接。
    let slow_src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.开始事务$
慢:$连接.查询 "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < 6000000) SELECT sum(x) AS s FROM c"$
$连接.提交事务$
=慢%慢%"#,
        path
    );
    let started = Instant::now();
    let slow = std::thread::spawn(move || {
        let out = run(&slow_src);
        (out, started.elapsed())
    });

    // 线程 B：稍后打开同一个库并做一次小查询；若句柄表锁仍包住整个查询，这里会等 A 结束。
    std::thread::sleep(Duration::from_millis(300));
    let fast_started = Instant::now();
    let fast_out = run(&format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
数:$连接.查询 "select count(*) as n from t"$
$连接.关闭$
=数%数%"#,
        path
    ));
    let fast_elapsed = fast_started.elapsed();

    let (slow_out, slow_elapsed) = slow.join().expect("慢查询线程异常退出");
    println!("slow={slow_elapsed:?} fast={fast_elapsed:?}");
    assert!(slow_out.contains("\"s\":"), "{slow_out}");
    assert!(fast_out.contains("\"n\":0"), "{fast_out}");
    assert!(
        slow_elapsed > Duration::from_millis(900),
        "慢查询太短，无法验证并发：{slow_elapsed:?}"
    );
    assert!(
        fast_elapsed < Duration::from_millis(1000),
        "另一个句柄的查询被串行化了：{fast_elapsed:?}（慢查询 {slow_elapsed:?}）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ninth_connection_opens_without_waiting() {
    let (dir, db) = prepare_db("ninth");
    let path = dsl_path(&db);
    let mut open = String::new();
    for i in 1..=8 {
        open.push_str(&format!(
            "连接{i}:$打开数据库 \"sqlite\" \"{path}\"$\n"
        ));
    }
    let src = format!(
        r#"[f]main
{open}第九:$打开数据库 "sqlite" "{path}" "池已满"$
表:$第九.查询 "select count(*) as n from t"$
$第九.关闭$
$连接1.关闭$
$连接2.关闭$
$连接3.关闭$
$连接4.关闭$
$连接5.关闭$
$连接6.关闭$
$连接7.关闭$
$连接8.关闭$
=表%表%"#
    );
    let started = Instant::now();
    let out = run(&src);
    let elapsed = started.elapsed();
    // 默认池大小不限：第 9 个打开请求直接新建连接，不等待、不返回失败文案。
    assert!(out.contains("\"n\":0"), "{out}");
    assert!(!out.contains("池已满"), "不应再出现池满失败：{out}");
    assert!(
        elapsed < Duration::from_millis(3000),
        "第 9 个请求不应等待：{elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transaction_pins_one_connection_and_rolls_back() {
    let (dir, db) = prepare_db("pin");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.执行 "insert into t(x) values(1)"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(2)"$
$连接.执行 "create temp table temp_t(x integer)"$
$连接.执行 "insert into temp_t(x) values(9)"$
临时:$连接.查询 "select count(*) as n from temp_t"$
$连接.回滚事务$
残留:$连接.查询 "select count(*) as n from sqlite_temp_master where name='temp_t'"$
行:$连接.查询 "select x from t order by x"$
状态:$连接.事务状态$
$连接.关闭$
=临时%临时% 残留%残留% 行%行% 状态%状态%"#,
        dsl_path(&db)
    );
    let out = run(&src);
    // TEMP 表属于单条连接：事务内第二条语句还能看到它，说明始终使用同一条连接。
    assert!(out.contains("临时[{\"n\":1}]"), "{out}");
    assert!(out.contains("残留[{\"n\":0}]"), "{out}");
    assert!(out.contains("行[{\"x\":1}]"), "{out}");
    assert!(!out.contains("\"x\":2"), "{out}");
    assert!(out.contains("状态false"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_begin_transaction_uses_savepoints() {
    let (dir, db) = prepare_db("nested");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(1)"$
$连接.开始事务$
中:$连接.事务状态$
$连接.执行 "insert into t(x) values(2)"$
$连接.回滚事务$
后:$连接.事务状态$
$连接.执行 "insert into t(x) values(3)"$
$连接.提交事务$
$连接.开始事务$
$连接.执行 "insert into t(x) values(4)"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(5)"$
$连接.提交事务$
$连接.提交事务$
行:$连接.查询 "select x from t order by x"$
$连接.关闭$
=中%中% 后%后% 行%行%"#,
        dsl_path(&db)
    );
    let out = run(&src);
    assert!(out.contains("中true"), "{out}");
    assert!(out.contains("后true"), "内层回滚后外层事务仍应有效：{out}");
    assert!(out.contains("\"x\":1"), "{out}");
    assert!(!out.contains("\"x\":2"), "内部回滚应撤销 2：{out}");
    assert!(out.contains("\"x\":3"), "{out}");
    assert!(out.contains("\"x\":4"), "{out}");
    assert!(out.contains("\"x\":5"), "{out}");
    assert!(!out.contains("数据库"), "不应出现事务错误：{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_handle_returns_and_cleans_pool() {
    let (dir, db) = prepare_db("cleanup");
    let path = dsl_path(&db);
    assert_eq!(live_conns(&path), 0, "准备阶段结束后不应有活动连接");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{path}"$
数:$连接.查询 "select count(*) as n from t"$
$连接.关闭$
再开:$打开数据库 "sqlite" "{path}"$
表:$再开.查询 "select count(*) as n from sqlite_master where name='t'"$
$再开.关闭$
=数%数% 表%表%"#
    );
    let out = run(&src);
    assert!(out.contains("数[{\"n\":0}]"), "{out}");
    assert!(out.contains("表[{\"n\":1}]"), "{out}");
    // 最后一个句柄关闭后，池里的空闲连接一并关闭。
    assert_eq!(idle_conns(&path), 0, "关闭句柄后应清空空闲连接");
    assert_eq!(live_conns(&path), 0, "关闭句柄后不应残留活动连接");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 池大小默认不限：同一库同时打开超过旧上限 8 条的句柄都应可用。
#[test]
fn unlimited_pool_allows_more_than_eight_open_handles() {
    let (dir, db) = prepare_db("unlimited");
    let path = dsl_path(&db);
    let mut src = String::from("[f]main\n");
    for i in 0..12 {
        src.push_str(&format!("c{i}:$打开数据库 \"sqlite\" \"{path}\"$\n"));
    }
    for i in 0..12 {
        src.push_str(&format!("r{i}:$c{i}.查询 \"select {i} as v\"$\n"));
    }
    for i in 0..12 {
        src.push_str(&format!("$c{i}.关闭$\n"));
    }
    src.push_str("=ok");
    let out = run(&src);
    assert!(out.trim().ends_with("=ok"), "12 条句柄应全部打开并可用：{out}");
    assert!(!out.contains("打开失败"), "不应有打开失败：{out}");
    assert_eq!(live_conns(&path), 0, "关闭后不应残留活动连接：{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn uncommitted_transaction_is_not_reused_after_close() {
    let (dir, db) = prepare_db("dirty");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(7)"$
$连接.关闭$
再次:$打开数据库 "sqlite" "{}"$
数量:$再次.查询 "select count(*) as n from t"$
$再次.关闭$
=数量%数量%"#,
        dsl_path(&db),
        dsl_path(&db)
    );
    let out = run(&src);
    // 关闭时仍有未提交事务：归还前强制回滚，重新借出的连接不能看到脏数据。
    assert!(out.contains("数量[{\"n\":0}]"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn memory_database_still_works() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$连接.执行 "create table t(x integer)"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(5)"$
$连接.提交事务$
行:$连接.查询 "select x from t"$
状态:$连接.事务状态$
$连接.关闭$
=行%行% 状态%状态%"#,
    );
    assert!(out.contains("\"x\":5"), "{out}");
    assert!(out.contains("状态false"), "{out}");
}
