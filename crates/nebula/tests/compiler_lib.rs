use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::runner::{call_func, NebulaDic};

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
    nebula::init();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = temp_dir("build");
    let app = base.join("NebulaData");
    std::fs::create_dir_all(&app).unwrap();
    nebula::layout::set_app_dir(&app.to_string_lossy());
    // 编译词库通过 `$引入 cjxpj/编译词库/配置$` 读取构建目录，库根必须指向仓库 pkg。
    nebula::layout::set_program_dir(&repo.to_string_lossy());

    let src = base.join("app.n");
    std::fs::write(&src, "\n[f]main\n你好\n").unwrap();
    let lib = repo.join("pkg/cjxpj/编译词库/main.n");
    let dic = NebulaDic::from_file(&lib.to_string_lossy()).expect("加载编译词库失败");
    // 编译词库用 [JSON] 常量组织返回值；这些常量在头部执行后才会进入模块作用域，
    // 与宿主「先跑词库脚本、再调用库函数」的顺序一致。
    nebula::runner::dic_run_script(&dic);
    let out = call_func(
        &dic,
        "编译",
        &[src.to_string_lossy().into_owned(), "exe".to_string()],
    );
    assert!(out.contains("\"status\":\"ok\""), "编译输出异常：{out}");

    let built = app.join("private/build/dist/nebula-runner.exe");
    let bytes = std::fs::read(&built).expect("运行器未生成");
    // 编译词库以 $程序文件$ 作为运行器模板，即当前测试进程自身的可执行文件。
    let runner = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert!(
        bytes.len() > runner.len() + 24,
        "运行器过短：{}（模板 {}）",
        bytes.len(),
        runner.len()
    );
    assert_eq!(
        &bytes[..runner.len()],
        runner.as_slice(),
        "运行器前缀应来自当前程序文件"
    );
    let footer = &bytes[bytes.len() - 24..];
    assert_eq!(&footer[..16], b"NEBULADICPAYLOAD", "缺少 payload magic");
    let len = u64::from_le_bytes(footer[16..24].try_into().unwrap()) as usize;
    assert_eq!(
        len,
        bytes.len() - runner.len() - 24,
        "尾部长度应指向编译产物长度"
    );

    let _ = std::fs::remove_dir_all(&base);
}
