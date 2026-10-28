//! R1 单次分配上限：文件整读、文本重复与数组创建的不可信入口保护。

use std::sync::Mutex;

static ENV: Mutex<()> = Mutex::new(());

fn run(src: &str) -> String {
    nebula::init();
    let d = nebula::NebulaDic::from_text("allocation_limits.n", src);
    nebula::dic_run(&d, "main")
}

fn with_limit<T>(bytes: &str, f: impl FnOnce() -> T) -> T {
    let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("NEBULA_MAX_ALLOCATION_BYTES", bytes);
    let out = f();
    std::env::remove_var("NEBULA_MAX_ALLOCATION_BYTES");
    out
}

#[test]
fn file_read_above_limit_is_reported() {
    let dir = std::env::temp_dir().join(format!("nebula-alloc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("big.txt");
    std::fs::write(&path, vec![b'a'; 100_000]).unwrap();
    let shown = path.to_string_lossy().replace('\\', "/");
    let src = format!("[f]main\ntry 错:\n    $读文件 {} $\n%错%\n", shown);
    let out = with_limit("65536", || run(&src));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.contains("单次分配超限"), "输出={out:?}");
    assert!(out.contains("读取文件"), "输出={out:?}");
}

#[test]
fn text_repeat_above_limit_is_rejected() {
    let out = with_limit("65536", || {
        run("[f]main\ntry 错:\n    a:\"abcd\"\n    a*:1000000\n%错%\n")
    });
    assert!(out.contains("单次分配超限"), "输出={out:?}");
    assert!(out.contains("文本重复"), "输出={out:?}");
}

#[test]
fn array_creation_above_limit_is_rejected() {
    let out = with_limit("65536", || {
        run("[f]main\ntry 错:\n    $数组等分 0 1 9000000$\n%错%\n")
    });
    assert!(out.contains("单次分配超限"), "输出={out:?}");
    assert!(out.contains("数组"), "输出={out:?}");
}
