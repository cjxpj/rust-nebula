//! 临时探针：验证管理面板 WS 的包管理函数（库列表 / 删库）。

use std::path::PathBuf;

#[test]
fn pkg_manager_functions_probe() {
    nebula::init();
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    nebula::layout::set_program_dir(&assets.to_string_lossy());
    let app = std::env::temp_dir().join(format!("nebula-pkg-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&app);
    std::fs::create_dir_all(app.join("private")).unwrap();
    nebula::layout::set_app_dir_force(&app.to_string_lossy());

    let ws = assets.join("pkg").join("管理面板").join("WS").join("main.n");
    let d = nebula::NebulaDic::from_file(&ws.to_string_lossy()).unwrap();
    let dir_out = nebula::runner::call_func(&d, "列目录", &[r#"{"path":"."}"#.to_string()]);
    eprintln!("DIR={dir_out}");
    let out = nebula::runner::call_func(&d, "库列表", &[]);
    eprintln!("LIST={out}");
    assert!(out.contains("BeerFrp"), "库列表缺少 BeerFrp：{out}");
    assert!(out.contains("管理面板"), "库列表缺少管理面板：{out}");
    assert!(!out.contains("Ngrok"), "Ngrok 已迁到云端，不应出现在内置库列表：{out}");

    let lib = assets.join("pkg").join("_pkgtest");
    let _ = std::fs::remove_dir_all(&lib);
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("main.n"), "[f]main\nok\n").unwrap();
    std::fs::write(lib.join("nebula.ini"), "名称 = _pkgtest\n版本 = 0.0.1\n").unwrap();
    let out2 = nebula::runner::call_func(&d, "删库", &[r#"{"name":"_pkgtest"}"#.to_string()]);
    eprintln!("REMOVE={out2}");
    assert!(out2.contains("\"ok\""), "删库失败：{out2}");
    assert!(!lib.exists(), "临时库目录未删除");

    let _ = std::fs::remove_dir_all(&app);
}
