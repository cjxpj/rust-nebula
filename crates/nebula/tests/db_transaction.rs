#![cfg(feature = "sqlite")]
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
$连接.执行 "create table t(id integer primary key, 名字 text)"$
$连接.开始事务$
进行中:$连接.事务状态$
$连接.执行 "insert into t(名字) values(?)" 甲$
$连接.提交事务$
已结束:$连接.事务状态$
行:$连接.查询 "select 名字 from t"$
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
$连接.执行 "create table t(id integer primary key, 名字 text)"$
$连接.执行 "insert into t(名字) values(?)" 甲$
$连接.开始事务$
$连接.执行 "insert into t(名字) values(?)" 乙$
$连接.回滚事务$
行:$连接.查询 "select 名字 from t"$
数量:$连接.查询 "select count(*) as n from t"$
状态:$连接.事务状态$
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
$连接.执行 "create table t(id integer primary key)"$
$连接.开始事务$
$连接.执行 "insert into t(id) values(1)"$
$连接.保存点 sp1$
$连接.执行 "insert into t(id) values(2)"$
$连接.回滚保存点 sp1$
$连接.释放保存点 sp1$
$连接.提交事务$
行:$连接.查询 "select id from t order by id"$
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
try=错:
    $连接.提交事务$
结束
类型=%错.类型%
信息=%错.信息%
try=坏名:
    $连接.保存点 1bad$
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
$连接.执行 "create table p(id integer primary key)"$
$连接.执行 "create table c(pid integer references p(id))"$
try=错:
    $连接.执行 "insert into c(pid) values(1)"$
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
首次:$连接.迁移 "{}"$
二次:$连接.迁移 "{}"$
已应用:$连接.查询 "select version from _nebula_migrations order by version"$
列:$连接.查询 "pragma table_info(users)"$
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
$连接.迁移 "{}"$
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
try=错:
    $连接.迁移 "{}"$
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
try=错:
    $连接.迁移 "{}"$
结束
信息=%错.信息%
表:$连接.查询 "select count(*) as n from sqlite_master where type='table' and name='half'"$
记录:$连接.查询 "select count(*) as n from _nebula_migrations"$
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
日志:$连接.查询 "pragma journal_mode"$
外键:$连接.查询 "pragma foreign_keys"$
$连接.关闭$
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

#[test]
fn failed_commit_rolls_back_and_next_transaction_really_commits() {
    let dir = temp_dir("failed_commit");
    let db = dir.join("app.db");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.执行 "create table p(id integer primary key)"$
$连接.执行 "create table c(pid integer references p(id) deferrable initially deferred)"$
$连接.开始事务$
$连接.执行 "insert into c(pid) values(1)"$
try=错:
    $连接.提交事务$
结束
失败:%错.信息%
状态:$连接.事务状态$
$连接.开始事务$
$连接.执行 "insert into p(id) values(7)"$
$连接.提交事务$
$连接.关闭$
=失败%失败%|状态%状态%"#,
        dsl_path(&db)
    );
    let out = run(&src);
    // 延迟外键在 COMMIT 时才发现，提交必须失败，且失败后不能把事务留给下一个人。
    assert!(out.contains("状态false"), "提交失败后应回到自动提交：{out}");
    assert!(!out.contains("状态true"), "{out}");

    let check = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
父:$连接.查询 "select count(*) as rows_p from p"$
子:$连接.查询 "select count(*) as rows_c from c"$
=父%父%|子%子%"#,
        dsl_path(&db)
    );
    let out = run(&check);
    assert!(out.contains("\"rows_p\":1"), "后续事务必须真正提交：{out}");
    assert!(out.contains("\"rows_c\":0"), "失败事务的写入必须回滚：{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn externally_begun_transaction_is_not_silently_nested() {
    let dir = temp_dir("outer_tx");
    let db = dir.join("app.db");
    let src = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
$连接.执行 "create table t(x integer)"$
$连接.执行 "BEGIN"$
$连接.执行 "insert into t(x) values(1)"$
$连接.开始事务$
$连接.执行 "insert into t(x) values(2)"$
$连接.提交事务$
$连接.关闭$
=完成"#,
        dsl_path(&db)
    );
    let out = run(&src);
    assert!(out.contains("完成"), "{out}");

    let check = format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{}"$
行:$连接.查询 "select count(*) as n from t"$
=行%行%"#,
        dsl_path(&db)
    );
    let out = run(&check);
    // 外部 BEGIN 起的无主事务会被回滚，只有引擎「提交事务」提交的那一行留下；
    // 旧实现会把它当嵌套保存点，返回成功但两行都在连接归还时被回滚。
    assert!(out.contains("\"n\":1"), "引擎提交的数据必须落盘：{out}");
    let _ = std::fs::remove_dir_all(&dir);
}
