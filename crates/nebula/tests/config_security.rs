//! S9 配置回归：类型化读取、环境变量覆盖、schema、secret 与 INI/YAML 兼容。

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use nebula::sandbox::{self, Sandbox};
use nebula::{dic_run, init, NebulaDic};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "nebula_cfg_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("config_security.n", src);
    dic_run(&d, "main")
}

#[test]
fn env_override_wins_and_types_are_preserved() {
    let _g = lock();
    let dir = temp_dir("env");
    let file = dir.join("app.yaml");
    fs::write(
        &file,
        "server:\n  port: 8080  # 端口\n  debug: true\n  names: [a, b]\n",
    )
    .unwrap();
    std::env::set_var("NEBULA__SERVER__PORT", "9090");
    let src = format!(
        "[f]main\na:$读配置 {} server.port 1$\nb:$配置值 {} server.port 1$\nc:$配置值 {} server.debug false$\nd:$配置值 {} server.names []$\n%a%|%b%|%c%|%d%",
        file.display(),
        file.display(),
        file.display(),
        file.display()
    );
    let out = run(&src);
    std::env::remove_var("NEBULA__SERVER__PORT");
    let parts: Vec<&str> = out.trim().split('|').collect();
    assert_eq!(parts.len(), 4, "输出={out:?}");
    assert_eq!(parts[0], "9090", "env 未覆盖读配置，输出={out:?}");
    assert_eq!(parts[1], "9090", "env 未覆盖配置值，输出={out:?}");
    assert_eq!(parts[2], "true", "YAML 布尔未保留类型，输出={out:?}");
    assert!(
        parts[3].contains('a') && parts[3].contains('b'),
        "YAML 列表未保留，输出={out:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn schema_reports_issues_and_redacts_secrets() {
    let _g = lock();
    let dir = temp_dir("schema");
    let file = dir.join("app.yaml");
    fs::write(&file, "server:\n  port: nope\n  password: hunter2\n").unwrap();
    let rules = r#"{"server.port":{"类型":"整数","必填":true},"server.password":{"类型":"整数"},"missing.key":{"类型":"字符串","必填":true}}"#;
    let src = format!(
        "[f]main\nr:$校验配置 {} {}$\n%r.有效%|%r.错误%",
        file.display(),
        rules
    );
    let out = run(&src);
    assert!(out.starts_with("false|"), "schema 应判定无效，输出={out:?}");
    assert!(out.contains("server.port"), "缺少 port 错误，输出={out:?}");
    assert!(
        out.contains("server.password") && out.contains("***"),
        "敏感值未脱敏，输出={out:?}"
    );
    assert!(
        out.contains("missing.key") && out.contains("缺失"),
        "缺少必填错误，输出={out:?}"
    );
    assert!(
        !out.contains("hunter2"),
        "schema 输出泄露口令，输出={out:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn secret_supports_env_and_file_without_leaking_values() {
    let _g = lock();
    let dir = temp_dir("secret");
    let secrets = dir.join("secrets");
    fs::create_dir_all(&secrets).unwrap();
    fs::write(secrets.join("token.txt"), "file-secret\r\n").unwrap();
    fs::write(dir.parent().unwrap().join("outside.txt"), "OUTSIDE-SECRET").unwrap();
    let file = dir.join("app.yaml");
    fs::write(
        &file,
        "token: secret://env/NEBULA_CFG3_TOKEN\napi: secret://file/secrets/token.txt\nbad: secret://file/../outside.txt\n",
    )
    .unwrap();
    std::env::set_var("NEBULA_CFG3_TOKEN", "env-secret");
    let src = format!(
        "[f]main\na:$配置密钥 {} token$\nb:$配置密钥 {} api$\ntry 错:\n    $配置密钥 {} bad$\n%错%\n%a%|%b%",
        file.display(),
        file.display(),
        file.display()
    );
    let out = run(&src);
    std::env::remove_var("NEBULA_CFG3_TOKEN");
    assert!(
        out.contains("env-secret"),
        "env secret 未解析，输出={out:?}"
    );
    assert!(
        out.contains("file-secret"),
        "file secret 未解析，输出={out:?}"
    );
    assert!(
        out.contains("不能包含") && !out.contains("OUTSIDE-SECRET"),
        "secret 越界未被拒绝，输出={out:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_config_is_atomic_and_round_trips() {
    let _g = lock();
    let dir = temp_dir("write");
    let file = dir.join("app.yaml");
    fs::write(&file, "server:\n  port: 8080\n").unwrap();
    let src = format!(
        "[f]main\n$写配置 {} server.port 9091$\n$读配置 {} server.port 1$",
        file.display(),
        file.display()
    );
    let out = run(&src);
    assert_eq!(out.trim(), "9091", "写后读取不一致，输出={out:?}");
    let raw = fs::read_to_string(&file).unwrap();
    assert!(raw.contains("9091"), "原子写未落盘，内容={raw:?}");
    let leftovers: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains("nebula-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "原子写留下临时文件：{leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ini_config_still_works_and_lists_sections() {
    let _g = lock();
    let dir = temp_dir("ini");
    let file = dir.join("app.ini");
    fs::write(&file, "[server]\nport = 8081\n[log]\nlevel = info\n").unwrap();
    let src = format!(
        "[f]main\na:$读配置 {} server.port 1$\nb:$配置值 {} log.level 1$\nc:$配置节 {} log$\n%a%|%b%|%c%",
        file.display(),
        file.display(),
        file.display()
    );
    let out = run(&src);
    assert_eq!(
        out.trim(),
        "8081|info|[\"log\"]",
        "INI 兼容失败，输出={out:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sandbox_blocks_config_reads_outside_allowed_dirs() {
    let _g = lock();
    let dir = temp_dir("sandbox");
    let file = dir.join("app.yaml");
    fs::write(&file, "a: 1\n").unwrap();

    init();
    let mut sb = Sandbox::new();
    sb.enable();
    sb.allow_paths.push(
        std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .to_string(),
    );
    sandbox::set_sandbox(sb);

    let src = format!(
        "[f]main\ntry 错:\n    $读配置 {} a$\n%错%\n",
        file.display()
    );
    let d = NebulaDic::from_text("config_sandbox.n", &src);
    let out = dic_run(&d, "main");

    sandbox::set_sandbox(Sandbox::new());
    assert!(out.contains("沙箱"), "沙箱未拦截配置读取，输出={out:?}");
    let _ = fs::remove_dir_all(&dir);
}
