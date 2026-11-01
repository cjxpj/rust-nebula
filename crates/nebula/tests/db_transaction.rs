use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("db_transaction.n", src);
    dic_run(&dic, "main")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "nebula_db_tx_{}_{}_{}",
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

#[test]
fn commit_persists_and_resets_state() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
$开始事务 %连接%$
进行中:$事务状态 %连接%$
$执行 %连接% "insert into t(名字) values(?)" 甲$
$提交事务 %连接%$
已结束:$事务状态 %连接%$
行:$查询 %连接% "select 名字 from t"$
=进行中%进行中% 已结束%已结束% 行%行%"#,
    );
    assert!(out.contains("进行中true"), "{out}");
    assert!(out.contains("已结束false"), "{out}");
    assert!(out.contains("甲"), "{out}");
}

#[test]
fn rollback_discards_changes() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
$执行 %连接% "insert into t(名字) values(?)" 甲$
$开始事务 %连接%$
$执行 %连接% "insert into t(名字) values(?)" 乙$
$回滚事务 %连接%$
行:$查询 %连接% "select 名字 from t"$
数量:$查询 %连接% "select count(*) as n from t"$
状态:$事务状态 %连接%$
=行%行% 数量%数量% 状态%状态%"#,
    );
    assert!(out.contains("甲"), "{out}");
    assert!(!out.contains("乙"), "{out}");
    assert!(out.contains("状态false"), "{out}");
}

#[test]
fn savepoint_rolls_back_only_inner_changes() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key)"$
$开始事务 %连接%$
$执行 %连接% "insert into t(id) values(1)"$
$保存点 %连接% sp1$
$执行 %连接% "insert into t(id) values(2)"$
$回滚保存点 %连接% sp1$
$释放保存点 %连接% sp1$
$提交事务 %连接%$
行:$查询 %连接% "select id from t order by id"$
=%行%"#,
    );
    assert!(out.contains("\"id\":1"), "{out}");
    assert!(!out.contains("\"id\":2"), "{out}");
}

#[test]
fn transaction_errors_are_typed() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try 错:
    $提交事务 %连接%$
结束
类型=%错.类型%
信息=%错.信息%
try 坏名:
    $保存点 %连接% 1bad$
结束
坏信息=%坏名.信息%
=类型%类型% 信息%信息% 坏信息%坏信息%"#,
    );
    assert!(out.contains("类型=数据库"), "{out}");
    assert!(out.contains("没有活动事务"), "{out}");
    assert!(out.contains("保存点名无效"), "{out}");
}

#[test]
fn sqlite_foreign_keys_are_enabled() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table p(id integer primary key)"$
$执行 %连接% "create table c(pid integer references p(id))"$
try 错:
    $执行 %连接% "insert into c(pid) values(1)"$
结束
类型=%错.类型%
=类型%类型%"#,
    );
    assert!(out.contains("类型=外键约束"), "{out}");
}

#[test]
fn migrations_apply_once_and_track_checksums() {
    let dir = temp_dir("migrate");
    let db = dir.join("app.db");
    std::fs::write(
        dir.join("0001_init.sql"),
        "create table users(id integer primary key, name text);\ncreate index users_name on users(name);",
    )
    .unwrap();
    std::fs::write(
        dir.join("0002_add_email.sql"),
        "alter table users add column email text;",
    )
    .unwrap();
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
首次:$迁移 %连接% "{}"$
二次:$迁移 %连接% "{}"$
已应用:$查询 %连接% "select version from _nebula_migrations order by version"$
列:$查询 %连接% "pragma table_info(users)"$
=首次%首次% 二次%二次% 已应用%已应用% 列%列%"#,
        dsl_path(&db),
        dsl_path(&dir),
        dsl_path(&dir)
    );
    let out = run(&src);
    assert!(out.contains("首次2"), "{out}");
    assert!(out.contains("二次0"), "{out}");
    assert!(out.contains("0001_init"), "{out}");
    assert!(out.contains("0002_add_email"), "{out}");
    assert!(out.contains("email"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn changed_migration_is_rejected() {
    let dir = temp_dir("changed");
    let db = dir.join("app.db");
    let migration = dir.join("0001_init.sql");
    std::fs::write(&migration, "create table t(id integer primary key);").unwrap();
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$迁移 %连接% "{}"$
=ok"#,
        dsl_path(&db),
        dsl_path(&dir)
    );
    let out = run(&src);
    assert!(out.contains("ok"), "{out}");

    std::fs::write(&migration, "create table t(id integer primary key, x text);").unwrap();
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
try 错:
    $迁移 %连接% "{}"$
结束
信息=%错.信息%
=信息%信息%"#,
        dsl_path(&db),
        dsl_path(&dir)
    );
    let out = run(&src);
    assert!(out.contains("校验和不一致"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failed_migration_rolls_back() {
    let dir = temp_dir("failed");
    let db = dir.join("app.db");
    std::fs::write(
        dir.join("0001_bad.sql"),
        "create table half(id integer);\ninsert into missing_table values(1);",
    )
    .unwrap();
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
try 错:
    $迁移 %连接% "{}"$
结束
信息=%错.信息%
表:$查询 %连接% "select count(*) as n from sqlite_master where type='table' and name='half'"$
记录:$查询 %连接% "select count(*) as n from _nebula_migrations"$
=信息%信息% 表%表% 记录%记录%"#,
        dsl_path(&db),
        dsl_path(&dir)
    );
    let out = run(&src);
    assert!(out.contains("迁移 0001_bad 失败"), "{out}");
    assert!(out.contains("\"n\":0"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_database_uses_wal_and_foreign_keys() {
    let dir = temp_dir("pragmas");
    let db = dir.join("app.db");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
日志:$查询 %连接% "pragma journal_mode"$
外键:$查询 %连接% "pragma foreign_keys"$
$关闭数据库 %连接%$
=日志%日志% 外键%外键%"#,
        dsl_path(&db)
    );
    let out = run(&src);
    // 优先 WAL；文件删除不可靠的目录（受限沙箱 / 网络盘）会退回 TRUNCATE。
    assert!(
        out.contains("\"journal_mode\":\"wal\"") || out.contains("\"journal_mode\":\"truncate\""),
        "{out}"
    );
    assert!(out.contains("\"foreign_keys\":1"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}
