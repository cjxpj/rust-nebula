//! 数据库拆分后的三个驱动库：各自可独立引入并注册命名空间入口。

use std::path::PathBuf;
use std::sync::Mutex;

use nebula::{dic_run, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

/// 程序目录指向仓库内置资源，数据目录落到临时目录。
fn prepare(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "nebula-db-libs-{}-{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("private")).unwrap();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::base::paths::set_program_dir(&assets.to_string_lossy());
    nebula::base::paths::set_app_dir_force(&root.to_string_lossy());
    root
}

fn run(tag: &str, src: &str) -> String {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    prepare(tag);
    let d = NebulaDic::from_text(&format!("{tag}.n"), src);
    dic_run(&d, "main")
}

#[test]
fn mysql_lib_registers_namespace_on_its_own() {
    let out = run(
        "mysql",
        r#"*:$引入 MySQL$

[f]main
空:
try=错:
    $数据库.创建mysql 用户 密码 127.0.0.1:1 disabled %空%$
    没抛出
结束
%错.信息%
"#,
    );
    assert!(
        !out.contains("不存在类型函数") && !out.contains("没抛出"),
        "MySQL 单独引入后应注册 数据库.创建mysql：{out}"
    );
}

#[test]
fn mongodb_lib_registers_namespace_on_its_own() {
    let out = run(
        "mongo",
        r#"*:$引入 MongoDB$

[f]main
空:
$数据库.创建mongodb mongodb://127.0.0.1:1/db %空% 回退$
"#,
    );
    assert_eq!(
        out, "回退",
        "MongoDB 单独引入后应注册 数据库.创建mongodb：{out}"
    );
}

#[test]
fn redis_lib_registers_namespace_on_its_own() {
    let out = run(
        "redis",
        r#"*:$引入 Redis$

[f]main
空:
$数据库.创建redis 127.0.0.1:1 %空% 0 回退$
"#,
    );
    assert_eq!(
        out, "回退",
        "Redis 单独引入后应注册 数据库.创建redis：{out}"
    );
}
