use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula_engine::runner::{call_func, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_compiler_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 纯词库编译器：编译词库 → 复制运行器 → 追加产物 / magic / 长度。
#[test]
fn compiler_library_builds_runner() {
    let _g = serial();
    nebula_engine::init();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = temp_dir("build");
    let app = base.join("NebulaData");
    std::fs::create_dir_all(&app).unwrap();
    nebula_engine::layout::set_app_dir(&app.to_string_lossy());
    nebula_engine::layout::set_program_dir(&base.to_string_lossy());

    let runner = base.join("nebula-dic.exe");
    std::fs::write(&runner, b"RUNNER").unwrap();

    let src = base.join("app.n");
    std::fs::write(&src, "\n[f]main\n你好\n").unwrap();
    let lib = repo.join("pkg/编译词库/main.n");
    let dic = NebulaDic::from_file(&lib.to_string_lossy()).expect("加载编译词库失败");
    let out = call_func(
        &dic,
        "编译",
        &[src.to_string_lossy().into_owned(), "exe".to_string()],
    );
    assert!(out.contains("\"status\":\"ok\""), "编译输出异常：{out}");

    let built = app.join("private/build/dist/nebula-runner.exe");
    let bytes = std::fs::read(&built).expect("运行器未生成");
    assert!(bytes.len() > 6 + 24, "运行器过短：{}", bytes.len());
    assert_eq!(&bytes[..6], b"RUNNER", "运行器前缀应来自 nebula-dic");
    let footer = &bytes[bytes.len() - 24..];
    assert_eq!(&footer[..16], b"NEBULADICPAYLOAD", "缺少 payload magic");
    let len = u64::from_le_bytes(footer[16..24].try_into().unwrap()) as usize;
    assert_eq!(
        len,
        bytes.len() - 6 - 24,
        "尾部长度应指向编译产物长度"
    );

    let _ = std::fs::remove_dir_all(&base);
}
