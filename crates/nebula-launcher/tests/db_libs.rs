//! 数据库驱动库（云库）：各自可独立引入并注册命名空间入口。
//!
//! 三个驱动现在只作为云库发布（仓库根 `cloud-pkg/`），不在启动器内嵌资源里；
//! 本地没有克隆云库时跳过对应测试，避免要求 CI 拉取独立仓库。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nebula::{dic_run, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// 程序目录指向临时目录里的云库副本，数据目录落到临时目录；云库本地不存在时返回 None。
fn prepare(tag: &str, lib: &str) -> Option<PathBuf> {
    let cloud = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../cloud-pkg")
        .join(lib);
    if !cloud.is_dir() {
        eprintln!("跳过：本地没有云库 cloud-pkg/{lib}");
        return None;
    }
    let root = std::env::temp_dir().join(format!(
        "nebula-db-libs-{}-{}",
        tag,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("private")).unwrap();
    let program = root.join("program");
    copy_dir(&cloud, &program.join("pkg").join(lib)).unwrap();
    nebula::base::paths::set_program_dir(&program.to_string_lossy());
    nebula::base::paths::set_app_dir_force(&root.to_string_lossy());
    Some(root)
}

fn run(tag: &str, lib: &str, src: &str) -> Option<String> {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    prepare(tag, lib)?;
    let d = NebulaDic::from_text(&format!("{tag}.n"), src);
    Some(dic_run(&d, "main"))
}

#[test]
fn mysql_lib_registers_namespace_on_its_own() {
    let Some(out) = run(
        "mysql",
        "MySQL",
        r#"$引入 MySQL$

[f]main
空:
try=错:
    $MySQL.连接 用户 密码 127.0.0.1:1 disabled %空%$
    没抛出
结尾
%错.信息%
"#,
    ) else {
        return;
    };
    assert!(
        !out.contains("不存在类型函数") && !out.contains("没抛出"),
        "MySQL 单独引入后应可调用 $MySQL.连接$：{out}"
    );
}

#[test]
fn postgresql_lib_registers_namespace_on_its_own() {
    let Some(out) = run(
        "postgresql",
        "PostgreSQL",
        r#"$引入 PostgreSQL$

[f]main
空:
try=错:
    $PostgreSQL.连接 用户 密码 127.0.0.1:1 disabled %空%$
    没抛出
结尾
%错.信息%
"#,
    ) else {
        return;
    };
    assert!(
        !out.contains("不存在类型函数") && !out.contains("没抛出"),
        "PostgreSQL 单独引入后应可调用 $PostgreSQL.连接$：{out}"
    );
}

#[test]
fn mongodb_lib_registers_namespace_on_its_own() {
    let Some(out) = run(
        "mongo",
        "MongoDB",
        r#"$引入 MongoDB$

[f]main
空:
$MongoDB.连接 mongodb://127.0.0.1:1/db %空% 回退$
"#,
    ) else {
        return;
    };
    assert_eq!(
        out, "回退",
        "MongoDB 单独引入后应可调用 $MongoDB.连接$：{out}"
    );
}

#[test]
fn redis_lib_registers_namespace_on_its_own() {
    let Some(out) = run(
        "redis",
        "Redis",
        r#"$引入 Redis$

[f]main
空:
$Redis.连接 127.0.0.1:1 %空% 0 回退$
"#,
    ) else {
        return;
    };
    assert_eq!(
        out, "回退",
        "Redis 单独引入后应可调用 $Redis.连接$：{out}"
    );
}

/// 面板事件处理：按整包加载云库，直接调用状态与连接处理函数（连接失败路径）。
fn panel_check(tag: &str, lib: &str, status_fn: &str, connect_fn: &str, payload: &str) -> Option<String> {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let root = prepare(tag, lib)?;
    let lib_dir = root.join("program").join("pkg").join(lib);
    let d = NebulaDic::from_file(&lib_dir.to_string_lossy()).unwrap();
    // 预热库初始化：模块状态（面板连接/地址等）由入口.n 的 [f]初始化 建立。
    nebula::runtime::dict::runner::dic_run_script(&d);
    let status = nebula::runtime::dict::runner::call_func(&d, status_fn, &[]);
    let seed = nebula::runtime::core::value::Val::arc();
    seed.set(
        "接口数据",
        nebula::runtime::core::value::Value::Str(payload.to_string()),
    );
    let conn = nebula::runtime::dict::runner::call_func_with_p(&d, connect_fn, &[], seed);
    Some(format!("{status}\n{conn}"))
}

#[test]
fn mysql_panel_events_respond_without_server() {
    let Some(out) = panel_check(
        "mysql_panel",
        "MySQL",
        "Mysql状态",
        "Mysql连接",
        r#"{"address":"127.0.0.1:1","user":"root","password":"x","database":"","tls":"disabled","ca":""}"#,
    ) else {
        return;
    };
    assert!(out.contains("\"connected\":false"), "mysql_status 应返回 connected:false：{out}");
    assert!(out.contains("\"status\":\"error\""), "连接失败应返回 error：{out}");
}

#[test]
fn redis_panel_events_respond_without_server() {
    let Some(out) = panel_check(
        "redis_panel",
        "Redis",
        "Redis状态",
        "Redis连接",
        r#"{"address":"127.0.0.1:1","password":"","database":"0"}"#,
    ) else {
        return;
    };
    assert!(out.contains("\"connected\":false"), "redis_status 应返回 connected:false：{out}");
    assert!(out.contains("\"status\":\"error\""), "连接失败应返回 error：{out}");
}

#[test]
fn postgresql_panel_events_respond_without_server() {
    let Some(out) = panel_check(
        "postgres_panel",
        "PostgreSQL",
        "Postgres状态",
        "Postgres连接",
        r#"{"address":"127.0.0.1:1","user":"postgres","password":"x","database":"","tls":"disabled","ca":""}"#,
    ) else {
        return;
    };
    assert!(out.contains("\"connected\":false"), "postgres_status 应返回 connected:false：{out}");
    assert!(out.contains("\"status\":\"error\""), "连接失败应返回 error：{out}");
}

#[test]
fn mongo_panel_events_respond_without_server() {
    let Some(out) = panel_check(
        "mongo_panel",
        "MongoDB",
        "Mongo状态",
        "Mongo连接",
        r#"{"address":"mongodb://127.0.0.1:1/db","database":""}"#,
    ) else {
        return;
    };
    assert!(out.contains("\"connected\":false"), "mongo_status 应返回 connected:false：{out}");
    assert!(out.contains("\"status\":\"error\""), "连接失败应返回 error：{out}");
}
