use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nebula::{dic_run, Engine, EngineConfig, NebulaDic};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("nebula_cwd_{}_{}_{}", tag, std::process::id(), n));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 引擎以进程当前工作目录为数据目录：
/// `$写文件 private/...` 等相对路径落在当前工作目录/private；内置库释放到本地 lib/ 后全部按本地文件加载。
#[test]
fn engine_run_uses_current_dir_as_data_dir() {
    nebula::init();
    let base = temp_dir("run");
    let old = std::env::current_dir().unwrap();
    std::env::set_current_dir(&base).unwrap();

    // 预置同名本地库：启动只补缺失文件，已存在的本地内容优先。
    let lib = base.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("字符串工具.n"),
        "\n[公开函数]复读 参数1 参数2\n本地%参数1%\n",
    )
    .unwrap();

    let mut engine = Engine::new(EngineConfig::default());
    engine.run().expect("engine.run 应成功");
    assert_eq!(
        PathBuf::from(nebula::base::paths::app_dir())
            .canonicalize()
            .unwrap(),
        base.canonicalize().unwrap(),
        "数据目录应为当前工作目录"
    );
    assert!(
        lib.join("绘图工具.n").is_file(),
        "内置库缺失文件应释放到 <数据目录>/lib"
    );
    let lib_dic = NebulaDic::from_text("lib.n", "\n[f]main\n$复读 z 2$\n");
    assert_eq!(
        dic_run(&lib_dic, "main"),
        "本地z",
        "lib 应全部按本地文件加载"
    );

    let marker = "engine-cwd-private-marker.txt";
    let d = NebulaDic::from_text("t.n", &format!("\n[f]main\n$写文件 private/{marker} 1$\n"));
    dic_run(&d, "main");
    assert!(
        base.join("private").join(marker).is_file(),
        "private 文件应落在数据目录/private：{}",
        base.join("private").display()
    );

    // 自动并入的 lib/ 包装函数（$执行词库文件）不改变 `@/` 的资源根：仍按调用方词库解析。
    std::fs::create_dir_all(base.join("pkg/探针库")).unwrap();
    std::fs::write(base.join("pkg/探针库/子.n"), "\n[f]main\n子文\n").unwrap();
    std::fs::write(
        base.join("pkg/探针库/main.n"),
        "\n[f]main\n$执行词库文件 @/子.n main 继承$\n",
    )
    .unwrap();
    let wrapper = NebulaDic::from_file(
        base.join("pkg/探针库/main.n").to_string_lossy().as_ref(),
    )
    .unwrap();
    assert_eq!(
        dic_run(&wrapper, "main"),
        "子文",
        "`@/` 应穿透 lib/ 包装函数按调用方库根解析"
    );

    let _ = std::env::set_current_dir(&old);
    let _ = std::fs::remove_dir_all(&base);
}
