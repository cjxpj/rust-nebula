use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("db_tx_block.n", src);
    dic_run(&dic, "main")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "nebula_db_tx_block_{}_{}_{}",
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

/// 查询结果的 count 值断言（兼容有无空格两种 JSON 渲染）。
fn count_is(out: &str, n: u32) -> bool {
    out.contains(&format!("\"n\":{n}")) || out.contains(&format!("\"n\": {n}"))
}

/// 1. 正文自然结束自动提交，提交成功后才执行 \`提交:\` 块。
#[test]
fn commit_block_runs_after_commit() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
事务: %连接%
    $执行 %连接% "insert into t(名字) values(?)" 甲$
结束
提交:
    提交块执行
结束
状态:$事务状态 %连接%$
行:$查询 %连接% "select 名字 from t"$
=状态%状态% 行%行%
"#,
    );
    assert!(out.contains("提交块执行"), "{out}");
    assert!(out.contains("状态false"), "{out}");
    assert!(out.contains("甲"), "{out}");
}

/// 2. 正文报错自动回滚，\`回滚 错误:\` 捕获 %错误.信息%，块正常结束后错误不再上抛。
#[test]
fn rollback_block_captures_error() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
事务: %连接%
    $执行 %连接% "insert into t(名字) values(?)" 乙$
    $报错 正文失败$
结束
回滚 错误:
    捕获=%错误.信息%
结束
数量:$查询 %连接% "select count(*) as n from t"$
=捕获%捕获% 尾部可以执行 数量%数量%
"#,
    );
    assert!(out.contains("捕获=正文失败"), "{out}");
    assert!(out.contains("尾部可以执行"), "{out}");
    assert!(count_is(&out, 0), "{out}");
}

/// 3. 没有 \`回滚\` 块时回滚后继续上抛原错误，正文里的语句不再执行。
#[test]
fn body_error_without_rollback_rethrows() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key)"$
try=外:
    事务: %连接%
        $执行 %连接% "insert into t(id) values(1)"$
        $报错 正文失败$
    结束
    不应执行
结束
数量:$查询 %连接% "select count(*) as n from t"$
=外信息%外.信息% 数量%数量% 尾部
"#,
    );
    assert!(out.contains("外信息正文失败"), "{out}");
    assert!(out.contains("尾部"), "{out}");
    assert!(!out.contains("不应执行"), "{out}");
    assert!(count_is(&out, 0), "{out}");
}

/// 4. \`提交:\` 块自身报错不回滚已提交的事务。
#[test]
fn commit_block_error_keeps_committed_rows() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key)"$
try=提交错:
    事务: %连接%
        $执行 %连接% "insert into t(id) values(5)"$
    结束
    提交:
        $报错 提交块失败$
    结束
结束
信息=%提交错.信息%
数量:$查询 %连接% "select count(*) as n from t"$
=信息%信息% 数量%数量%
"#,
    );
    assert!(out.contains("提交块失败"), "{out}");
    assert!(count_is(&out, 1), "{out}");
}

/// 5. 嵌套事务用保存点：内层回滚只撤销内层，外层照常提交。
#[test]
fn nested_tx_uses_savepoint() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key)"$
事务: %连接%
    $执行 %连接% "insert into t(id) values(1)"$
    事务: %连接%
        $执行 %连接% "insert into t(id) values(2)"$
        $报错 内层失败$
    结束
    回滚 内层错:
        内层捕获=%内层错.信息%
    结束
    外层继续
结束
提交:
    外层提交
结束
数量:$查询 %连接% "select count(*) as n from t"$
=内层%内层捕获% 数量%数量%
"#,
    );
    assert!(out.contains("内层捕获=内层失败"), "{out}");
    assert!(out.contains("外层继续"), "{out}");
    assert!(out.contains("外层提交"), "{out}");
    assert!(count_is(&out, 1), "{out}");
}

/// 6. 正文里的 `返回` 是提前退出：必须先回滚，再继续传播。
#[test]
fn early_return_rolls_back() {
    let dir = temp_dir("return");
    let path = dsl_path(&dir.join("tx_return.db"));
    let out1 = run(&format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{path}"$
$执行 %连接% "create table t(id integer primary key)"$
事务: %连接%
    $执行 %连接% "insert into t(id) values(8)"$
    返回
结束
尾部不应出现
"#
    ));
    assert!(!out1.contains("尾部不应出现"), "{out1}");
    let out2 = run(&format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{path}"$
数量:$查询 %连接% "select count(*) as n from t"$
=%数量%
"#
    ));
    assert!(count_is(&out2, 0), "{out2}");
}

/// 7. 正文里的 `返回` 同样是提前退出：回滚后整个程序结束。
#[test]
fn early_halt_rolls_back() {
    let dir = temp_dir("halt");
    let path = dsl_path(&dir.join("tx_halt.db"));
    let out1 = run(&format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{path}"$
$执行 %连接% "create table t(id integer primary key)"$
事务: %连接%
    $执行 %连接% "insert into t(id) values(9)"$
    返回
结束
尾部不应出现
"#
    ));
    assert!(!out1.contains("尾部不应出现"), "{out1}");
    let out2 = run(&format!(
        r#"[f]main
连接:$打开数据库 "sqlite" "{path}"$
数量:$查询 %连接% "select count(*) as n from t"$
=%数量%
"#
    ));
    assert!(count_is(&out2, 0), "{out2}");
}
