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
        "nebula_author_{}_{}_{}",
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

/// 作者命名空间库：`$引入 作者/库名$`、子包、库身份变量与旧裸名迁移回退。
#[test]
fn author_scoped_library_import_and_identity() {
    let _g = serial();
    init();
    let base = temp_dir("import");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let author_dir = pkg.join("cjxpj");
    let lib = author_dir.join("演示库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(lib.join("子包")).unwrap();
    fs::write(
        author_dir.join("nebula.ini"),
        "名称 = cjxpj\n作者 = cjxpj\n许可 = MIT\n",
    )
    .unwrap();
    fs::write(
        lib.join("nebula.ini"),
        "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n描述 = 作者库测试\n",
    )
    .unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n计数:0\n\n[公开函数]自增\n计数:$计算 %计数% + 1$\n%计数%\n\n[公开函数]取值\n%计数%\n\n[公开函数]身份\n%库名%|%库短名%|%库作者%|%库目录%\n",
    )
    .unwrap();
    fs::write(
        lib.join("子包").join("main.n"),
        "\n[公开函数]子自增\n计数:$计算 %计数% + 1$\n%计数%\n",
    )
    .unwrap();
    fs::write(
        author_dir.join("小工具.n"),
        "\n[公开函数]问候\n作者单文件库\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    assert_eq!(
        nebula::imports::lib_owner_from_path(&lib.join("main.n").to_string_lossy()),
        Some("cjxpj/演示库".to_string()),
        "作者命名空间下的库应以「作者/库名」为身份"
    );
    assert_eq!(
        nebula::imports::lib_owner_from_path(&author_dir.join("小工具.n").to_string_lossy()),
        Some("cjxpj/小工具".to_string()),
        "作者命名空间下的单文件库应能识别"
    );

    let a = NebulaDic::from_text("a.n", "$引入 cjxpj/演示库$\n\n[f]main\n$自增$\n");
    assert_eq!(dic_run(&a, "main"), "1", "作者库应能正常引入与调用");
    let b = NebulaDic::from_text("b.n", "$引入 cjxpj/演示库$\n\n[f]main\n$取值$\n$身份$\n");
    let identity = format!("1cjxpj/演示库|演示库|cjxpj|{}", lib.to_string_lossy());
    assert_eq!(dic_run(&b, "main"), identity);
    let sub = NebulaDic::from_text("sub.n", "$引入 cjxpj/演示库/子包$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&sub, "main"), "2", "子包应共享库模块状态");
    let again = NebulaDic::from_text("again.n", "$引入 cjxpj/演示库$\n\n[f]main\n$取值$\n");
    assert_eq!(dic_run(&again, "main"), "2", "库模块状态应跨引入方共享");

    let legacy = NebulaDic::from_text("legacy.n", "$引入 演示库$\n\n[f]main\n$取值$\n");
    assert_eq!(
        dic_run(&legacy, "main"),
        "2",
        "旧裸名应在作者命名空间内唯一命中并复用同一模块状态"
    );

    let single = NebulaDic::from_text("one.n", "$引入 cjxpj/小工具$\n\n[f]main\n$问候$\n");
    assert_eq!(dic_run(&single, "main"), "作者单文件库");

    fs::create_dir_all(pkg.join("other").join("演示库")).unwrap();
    fs::write(
        pkg.join("other").join("演示库").join("main.n"),
        "\n[公开函数]取值\n另一份\n",
    )
    .unwrap();
    let dup = NebulaDic::from_text("dup.n", "$引入 演示库$\n\n[f]main\n$取值$\n");
    assert!(
        dup.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("不唯一")),
        "同名库出现在多个作者下时应提示写全「作者/库名」：{:?}",
        dup.data
            .warnings
            .iter()
            .map(|w| (&w.code, &w.text))
            .collect::<Vec<_>>()
    );

    let _ = fs::remove_dir_all(&base);
}

/// 仓库自带的 start.n 与所有内置库：按作者命名空间布局应能全部解析。
#[test]
fn repo_start_n_resolves_all_authors_libraries() {
    let _g = serial();
    init();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let start = root.join("dev/host-runtime/start.n");
    if !start.is_file() {
        return;
    }
    let app = temp_dir("repo_check");
    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&root.to_string_lossy());
    let text = fs::read_to_string(&start).unwrap();
    let warnings = nebula::runner::check_dic(&start.to_string_lossy(), &text).expect("应能编译");
    let errors: Vec<_> = warnings
        .iter()
        .filter(|w| w.level == "error")
        .map(|w| (w.code.clone(), w.text.clone()))
        .collect();
    assert!(
        !errors.iter().any(|(_, t)| t.contains("库不存在")
            || t.contains("缺少入口词库")
            || t.contains("库名不唯一")),
        "start.n 的内置库引入应全部命中作者命名空间：{errors:?}"
    );
    let _ = fs::remove_dir_all(&app);
}
