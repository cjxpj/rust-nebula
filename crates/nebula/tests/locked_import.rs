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

fn lock_text(lib: &PathBuf, module: &str, local: &str) -> String {
    format!(
        "# Nebula lock v1\n{} = {}@1.1.0|github.com/acme/demo|libs/面板||{}\n面板 = {}\n",
        module,
        local,
        dir_hash(lib),
        module
    )
}

/// 与引擎的 `hash_dir` 保持一致：相对路径 + 0 + 长度 + 字节，按路径排序。
fn dir_hash(dir: &PathBuf) -> String {
    use sha2::{Digest, Sha256};
    fn collect(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(md) = fs::symlink_metadata(&p) else {
                continue;
            };
            if md.is_dir() {
                collect(&p, root, out);
            } else if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    collect(dir, dir, &mut files);
    files.sort();
    let mut h = Sha256::new();
    for rel in files {
        h.update(rel.as_bytes());
        h.update([0u8]);
        let bytes = fs::read(dir.join(&rel)).unwrap_or_default();
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    format!("sha256:{}", hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn lock_text_hashed(module: &str, local: &str, hash: &str) -> String {
    format!(
        "# Nebula lock v1\n{} = {}@1.1.0|github.com/acme/demo|libs/面板||{}\n面板 = {}\n",
        module, local, hash, module
    )
}

/// 模块路径 / 别名只读 nebula.lock；缺失模块给出安装提示。
#[test]
fn module_path_and_alias_resolve_from_lock_offline() {
    let _g = serial();
    init();
    let base = temp_dir("pkg");
    let app = base.join("data");
    let pkg = base.join("pkg");
    fs::create_dir_all(&app).unwrap();

    write_lib(
        &pkg.join("面板"),
        "\n[公开函数]位置\n%库名%|%库目录%\n",
    );
    write_lib(
        &pkg.join("面板").join("子包"),
        "\n[公开函数]子包\npkg-sub\n",
    );
    fs::write(
        pkg.join("nebula.lock"),
        lock_text(&pkg.join("面板"), "github.com/acme/demo/面板", "面板"),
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
        format!("面板|{}", pkg.join("面板").to_string_lossy()),
        "模块路径应解析到 pkg，并给出库身份"
    );

    let d = NebulaDic::from_text("t.n", "$引入 面板$\n\n[f]main\n$位置$\n");
    assert!(dic_run(&d, "main").starts_with("面板|"), "别名应解析");

    let d = NebulaDic::from_text(
        "t.n",
        "$引入 github.com/acme/demo/面板/子包$\n\n[f]main\n$子包$\n",
    );
    assert_eq!(dic_run(&d, "main"), "pkg-sub");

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
    write_lib(&pkg.join("面板"), "\n[公开函数]位置\n不应加载\n");
    fs::write(
        pkg.join("nebula.lock"),
        lock_text_hashed(
            "github.com/acme/demo/面板",
            "面板",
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
    write_lib(&pkg.join("面板"), "\n[公开函数]位置\npkg-面板\n");
    write_lib(&dic_dir.join("面板"), "\n[公开函数]位置\nlocal-面板\n");
    fs::write(
        pkg.join("nebula.lock"),
        lock_text(&pkg.join("面板"), "github.com/acme/demo/面板", "面板"),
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
