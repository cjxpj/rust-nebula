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

/// 库内引用先按当前文件目录，再按所属库根解析：子包之间可直接写短名。
#[test]
fn library_root_import_falls_back_to_lib_root() {
    let _g = serial();
    init();
    let base = temp_dir("import");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let author_dir = pkg.join("cjxpj");
    let lib = author_dir.join("演示库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(lib.join("子包")).unwrap();
    fs::create_dir_all(lib.join("资源")).unwrap();
    fs::write(
        author_dir.join("nebula.ini"),
        "名称 = cjxpj\n作者 = cjxpj\n许可 = MIT\n",
    )
    .unwrap();
    fs::write(
        lib.join("nebula.ini"),
        "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n描述 = 库根引入测试\n",
    )
    .unwrap();
    fs::write(
        lib.join("main.n"),
        "$引入 子包$\n\n[公开函数]入口\n$子包名$\n",
    )
    .unwrap();
    fs::write(
        lib.join("工具.n"),
        "\n[公开函数]工具名\n库根工具\n",
    )
    .unwrap();
    fs::write(
        lib.join("子包").join("main.n"),
        "$引入 工具$\n\n[公开函数]子包名\n$工具名$\n",
    )
    .unwrap();
    fs::write(
        lib.join("资源").join("说明.n"),
        "$引入 子包$\n\n[公开函数]资源说明\n$子包名$\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let root_entry = NebulaDic::from_text(
        "a.n",
        "$引入 cjxpj/演示库$\n\n[f]main\n$入口$\n",
    );
    assert_eq!(
        dic_run(&root_entry, "main"),
        "库根工具",
        "库根 main.n 应能直接引入同库子包"
    );

    let nested = NebulaDic::from_text(
        "b.n",
        "$引入 cjxpj/演示库/资源/说明$\n\n[f]main\n$资源说明$\n",
    );
    assert_eq!(
        dic_run(&nested, "main"),
        "库根工具",
        "库内深层文件未命中当前目录时应回到库根解析"
    );

    let full = NebulaDic::from_text(
        "c.n",
        "$引入 cjxpj/演示库/子包$\n\n[f]main\n$子包名$\n",
    );
    assert_eq!(dic_run(&full, "main"), "库根工具", "旧的子包全名写法保持可用");

    // 同名全局库存在时，库内的库根命中优先（本地优先），不静默串到别的库。
    let other = pkg.join("other").join("工具");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("main.n"), "\n[公开函数]工具名\n全局工具\n").unwrap();
    let local_first = NebulaDic::from_text(
        "d.n",
        "$引入 cjxpj/演示库$\n\n[f]main\n$入口$\n",
    );
    assert_eq!(
        dic_run(&local_first, "main"),
        "库根工具",
        "库内短名应优先命中库根，而不是同名全局库"
    );

    let _ = fs::remove_dir_all(&base);
}
