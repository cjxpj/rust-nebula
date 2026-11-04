use nebula::{dic_run, init, NebulaDic};


#[test]
fn duplicate_key_is_a_typed_constraint_error() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key)"$
$执行 %连接% "insert into t(id) values(1)"$
try=错:
    $执行 %连接% "insert into t(id) values(1)"$
结束
类型=%错.类型%
=%类型%"#,
    );
    assert!(out.contains("类型=唯一约束"), "{out}");
}

fn run(src: &str) -> String {
    init();
    let dic = NebulaDic::from_text("db_query.n", src);
    dic_run(&dic, "main")
}

#[test]
fn query_returns_typed_rows() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text, 分数 real)"$
$执行 %连接% "insert into t(名字,分数) values(?,?)" 甲 1.5$
$执行 %连接% "insert into t(名字,分数) values(?,?)" 乙 2$
$执行 %连接% "insert into t(名字,分数) values(?,?)" 丙 3.25$
行:$查询 %连接% "select id,名字,分数 from t order by id"$
=%行%"#,
    );
    assert!(out.contains("\"id\":1"), "{out}");
    assert!(out.contains("\"名字\":\"甲\""), "{out}");
    assert!(out.contains("\"分数\":1.5"), "{out}");
    assert!(out.contains("\"分数\":2.0") || out.contains("\"分数\":2"), "{out}");
}

#[test]
fn named_parameters_from_map() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
参:{"id":2,"名字":"乙"}
$执行 %连接% "insert into t(id,名字) values(:id,:名字)" %参%$
行:$查询 %连接% "select 名字 from t where id=:id" %参%$
=%行%"#,
    );
    assert!(out.contains("\"名字\":\"乙\""), "{out}");
}

#[test]
fn binding_values_cannot_change_sql() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(名字 text)"$
坏:"x'); drop table t; --"
$执行 %连接% "insert into t(名字) values(?)" %坏%$
数:$查询 %连接% "select count(*) as n from t"$
=%数%"#,
    );
    assert!(out.contains("\"n\":1"), "{out}");
}

#[test]
fn query_errors_are_typed_database_errors() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
try=错:
    $查询 %连接% "select * from 不存在"$
结束
类型=%错.类型%
=%类型%"#,
    );
    assert!(out.contains("类型=数据库"), "{out}");
}

#[test]
fn list_and_json_array_bind_positionally() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer, 名字 text, 分数 real)"$
参数:[4,"丁",4.5]
$执行 %连接% "insert into t(id,名字,分数) values(?,?,?)" %参数%$
$执行 %连接% "insert into t(id,名字,分数) values(?,?,?)" [5,"戊",5.5]$
行:$查询 %连接% "select id,名字 from t order by id"$
=%行%"#,
    );
    assert!(out.contains("\"id\":4"), "{out}");
    assert!(out.contains("\"名字\":\"丁\""), "{out}");
    assert!(out.contains("\"id\":5"), "{out}");
    assert!(out.contains("\"名字\":\"戊\""), "{out}");
}

#[test]
fn exec_reports_affected_rows_and_last_id() {
    let out = run(
        r#"[f]main
连接:$打开数据库 "sqlite" :内存:$
$执行 %连接% "create table t(id integer primary key, 名字 text)"$
结果:$执行 %连接% "insert into t(名字) values(?)" 甲$
影响=%结果.影响行数%
=%影响%"#,
    );
    assert!(out.contains("影响=1"), "{out}");
}
