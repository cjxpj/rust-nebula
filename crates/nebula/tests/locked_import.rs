use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::{dic_run, init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_locked_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_lib(dir: &PathBuf, body: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("main.n"), body).unwrap();
}

fn lock_text(module: &str, local: &str) -> String {
    format!(
        "# Nebula lock v1\n{} = {}@1.1.0|github.com/acme/demo|libs/面板||sha\n面板 = {}\n",
        module, local, module
    )
}

fn lock_text_hashed(module: &str, local: &str, hash: &str) -> String {
    format!(
        "# Nebula lock v1\n{} = {}@1.1.0|github.com/acme/demo|libs/面板||{}\n面板 = {}\n",
        module, local, hash, module
    )
}

/// 模块路径 / 别名只读 nebula.lock；vendor 优先于 pkg；缺失模块给出安装提示。
#[test]
fn module_path_and_alias_resolve_from_lock_offline() {
    let _g = serial();
    init();
    let base = temp_dir("pkg");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let vendor = app.join("vendor");
    fs::create_dir_all(&app).unwrap();

    write_lib(
        &pkg.join("acme").join("面板"),
        "\n[公开函数]位置\n%库名%|%库目录%\n",
    );
    write_lib(
        &pkg.join("acme").join("面板").join("子包"),
        "\n[公开函数]子包\npkg-sub\n",
    );
    fs::write(
        pkg.join("nebula.lock"),
        lock_text("github.com/acme/demo/面板", "acme/面板"),
    )
    .unwrap();

    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/面板$\n\n[f]main\n$位置$\n",
    );
    assert_eq!(
        dic_run(&d, "main"),
        format!(
            "acme/面板|{}",
            pkg.join("acme").join("面板").to_string_lossy()
        ),
        "模块路径应解析到 pkg，并给出库身份"
    );

    let d = NebulaDic::from_text("t.n", "$引入 面板$\n\n[f]main\n$位置$\n");
    assert!(dic_run(&d, "main").starts_with("acme/面板|"), "别名应解析");

    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/面板/子包$\n\n[f]main\n$子包$\n",
    );
    assert_eq!(dic_run(&d, "main"), "pkg-sub");

    // vendor 里放同名库和锁：vendor 优先。
    write_lib(
        &vendor.join("acme").join("面板"),
        "\n[公开函数]位置\n%库名%|%库目录%\n",
    );
    fs::write(
        vendor.join("nebula.lock"),
        lock_text("github.com/acme/demo/面板", "acme/面板"),
    )
    .unwrap();
    nebula::runner::clear_lib_init_done();
    nebula::imports::clear_imported_libs();
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/面板$\n\n[f]main\n$位置$\n",
    );
    let out = dic_run(&d, "main");
    assert!(
        out.contains(
            &vendor
                .join("acme")
                .join("面板")
                .to_string_lossy()
                .to_string()
        ),
        "vendor 应优先于 pkg：{out}"
    );

    // 未安装的模块直接报错并提示 np install，不落到文件路径。
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/missing/面板$\n\n[f]main\n不应执行\n",
    );
    assert!(
        d.data.warnings.iter().any(|w| w.level == "error"
            && w.text.contains("模块未安装")
            && w.text.contains("np install")),
        "{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    // 完整 URL 不允许。
    let d = NebulaDic::from_text(
        "t.n",
        "$引入 https://example.com/x.zip$\n\n[f]main\n不应执行\n",
    );
    assert!(
        d.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("不支持 URL 引入")),
        "{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let _ = fs::remove_dir_all(&base);
}


/// 强哈希（sha256: 前缀）不匹配时拒绝加载；旧弱哈希继续兼容。
#[test]
fn strong_lock_hash_mismatch_is_rejected() {
    let _g = serial();
    init();
    let base = temp_dir("hash_mismatch");
    let app = base.join("data");
    let pkg = base.join("pkg");
    fs::create_dir_all(&app).unwrap();
    write_lib(
        &pkg.join("acme").join("面板"),
        "\n[公开函数]位置\n不应加载\n",
    );
    fs::write(
        pkg.join("nebula.lock"),
        lock_text_hashed(
            "github.com/acme/demo/面板",
            "acme/面板",
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        ),
    )
    .unwrap();
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/面板$\n\n[f]main\n不应执行\n",
    );
    let warnings: Vec<String> = d
        .data
        .warnings
        .iter()
        .map(|w| format!("{} {}", w.code, w.text))
        .collect();
    assert!(
        warnings.iter().any(|w| w.contains("lock 哈希校验失败")),
        "{warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("lock=sha256:")),
        "{warnings:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

/// vendor 内的库路径能识别作者/库名身份，并支持库内相对引入。
#[test]
fn vendor_library_identity_and_relative_imports() {
    let _g = serial();
    init();
    let base = temp_dir("vendor");
    let app = base.join("data");
    let vendor = app.join("vendor");
    fs::create_dir_all(&app).unwrap();
    let lib = vendor.join("acme").join("工具库");
    write_lib(
        &lib,
        "$引入 内部.n$\n\n[公开函数]问候\n结:$内部$\n%库名%|%结%\n",
    );
    fs::write(lib.join("内部.n"), "\n[函数]内部\n内部值\n").unwrap();
    fs::write(
        vendor.join("nebula.lock"),
        lock_text("github.com/acme/demo/工具库", "acme/工具库"),
    )
    .unwrap();

    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/工具库$\n\n[f]main\n$问候$\n",
    );
    assert_eq!(
        dic_run(&d, "main"),
        "acme/工具库|内部值",
        "vendor 库身份与相对引入应正常"
    );
    assert_eq!(
        nebula::imports::lib_owner_from_path(&lib.join("main.n").to_string_lossy()),
        Some("acme/工具库".to_string())
    );

    let _ = fs::remove_dir_all(&base);
}

/// 本地同目录库优先于 lock 里的短名别名，避免全局安装静默盖住项目内库。
#[test]
fn local_same_dir_wins_over_lock_alias() {
    let _g = serial();
    init();
    let base = temp_dir("local_priority");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let dic_dir = app.join("private").join("dic");
    fs::create_dir_all(&dic_dir).unwrap();
    write_lib(
        &pkg.join("acme").join("面板"),
        "\n[公开函数]位置\npkg-面板\n",
    );
    write_lib(&dic_dir.join("面板"), "\n[公开函数]位置\nlocal-面板\n");
    fs::write(
        pkg.join("nebula.lock"),
        lock_text("github.com/acme/demo/面板", "acme/面板"),
    )
    .unwrap();
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::runner::clear_lib_init_done();
    nebula::imports::clear_imported_libs();

    let file = dic_dir.join("t.n");
    fs::write(&file, "$引入 面板$\n\n[f]main\n$位置$\n").unwrap();
    let d = NebulaDic::from_file(file.to_str().unwrap()).unwrap();
    assert_eq!(
        dic_run(&d, "main"),
        "local-面板",
        "{:?}",
        d.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let _ = fs::remove_dir_all(&base);
}
