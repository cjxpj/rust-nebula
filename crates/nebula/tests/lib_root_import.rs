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
        "nebula_lib_root_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 库内子库用 `@/` 相对当前库根解析；普通目标只在 pkg/ 下查找。
#[test]
fn library_at_import_resolves_against_lib_root() {
    let _g = serial();
    init();
    let base = temp_dir("import");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("演示库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(lib.join("子包")).unwrap();
    fs::create_dir_all(lib.join("资源").join("说明")).unwrap();
    fs::create_dir_all(lib.join("工具")).unwrap();
    fs::write(
        lib.join("nebula.ini"),
        "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n描述 = 库根引入测试\n",
    )
    .unwrap();
    fs::write(
        lib.join("main.n"),
        "*:$引入 @/子包$\n\n[公开函数]入口\n$子包名$\n",
    )
    .unwrap();
    fs::write(
        lib.join("工具").join("main.n"),
        "\n[公开函数]工具名\n库根工具\n",
    )
    .unwrap();
    fs::write(
        lib.join("子包").join("main.n"),
        "*:$引入 @/工具$\n\n[公开函数]子包名\n$工具名$\n",
    )
    .unwrap();
    fs::write(
        lib.join("资源").join("说明").join("main.n"),
        "*:$引入 @/子包$\n\n[公开函数]资源说明\n$子包名$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let root_entry = NebulaDic::from_text("a.n", "*:$引入 演示库$\n\n[f]main\n$入口$\n");
    assert_eq!(
        dic_run(&root_entry, "main"),
        "库根工具",
        "库根 main.n 应能用 @/ 引入同库子库"
    );

    let nested = NebulaDic::from_text(
        "b.n",
        "*:$引入 演示库/资源/说明$\n\n[f]main\n$资源说明$\n",
    );
    assert_eq!(
        dic_run(&nested, "main"),
        "库根工具",
        "pkg 下多级子包路径仍可用，且内部的 @/ 回到所属库根"
    );

    let full = NebulaDic::from_text(
        "c.n",
        "*:$引入 演示库/子包$\n\n[f]main\n$子包名$\n",
    );
    assert_eq!(dic_run(&full, "main"), "库根工具", "子包全名写法保持可用");

    let bare = nebula::runtime::dict::runner::check_dic("d.n", "*:$引入 子包$\n\n[f]main\nok\n")
        .expect("应能编译");
    assert!(
        bare.iter()
            .any(|w| w.level == "error" && w.text.contains("库不存在")),
        "库内普通引入不再隐式查所属库根，必须写 @/子包：{bare:?}"
    );

    let _ = fs::remove_dir_all(&base);
}
