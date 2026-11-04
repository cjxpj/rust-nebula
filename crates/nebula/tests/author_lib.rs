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

/// 旧式作者目录不再解析：嵌套目录既不能按 `作者/库名` 引入，也不能按裸名回退。
#[test]
fn legacy_author_directory_is_not_resolved() {
    let _g = serial();
    init();
    let base = temp_dir("legacy");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("cjxpj").join("演示库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[公开函数]问候\n作者目录库\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    for target in ["cjxpj/演示库", "演示库"] {
        let dic = NebulaDic::from_text(
            "legacy.n",
            &format!("$引入 {target}$\n\n[f]main\n$问候$\n"),
        );
        let out = dic_run(&dic, "main");
        assert!(
            !out.contains("作者目录库"),
            "旧式作者目录不应再被解析：{target} -> {out:?}"
        );
    }

    let _ = fs::remove_dir_all(&base);
}

/// 平铺库：`pkg/<库名>` 的文件夹名就是身份；子包与改文件夹名后的另一个库都能解析。
#[test]
fn flat_library_import_and_identity() {
    let _g = serial();
    init();
    let base = temp_dir("flat");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let flat = pkg.join("演示库");
    let renamed = pkg.join("演示库副本");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(flat.join("子包")).unwrap();
    fs::create_dir_all(&renamed).unwrap();
    for (dir, label) in [(&flat, "平铺"), (&renamed, "改名")] {
        fs::write(
            dir.join("nebula.ini"),
            "名称 = 演示库\n作者 = cjxpj\n版本 = 1.0.0\n",
        )
        .unwrap();
        fs::write(
            dir.join("main.n"),
            format!(
                "\n[f]初始化\n\n[公开函数]身份\n%库名%|%库短名%|%库作者%|{label}\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        flat.join("子包").join("main.n"),
        "\n[公开函数]子自增\n平铺子包\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    assert_eq!(
        nebula::imports::lib_owner_from_path(&flat.join("main.n").to_string_lossy()),
        Some("演示库".to_string())
    );
    assert_eq!(
        nebula::imports::lib_owner_from_path(&renamed.join("main.n").to_string_lossy()),
        Some("演示库副本".to_string())
    );

    let r = NebulaDic::from_text("flat.n", "$引入 演示库$\n\n[f]main\n$身份$\n");
    assert_eq!(
        dic_run(&r, "main"),
        "演示库|演示库|cjxpj|平铺",
        "库名就是文件夹名，作者取清单"
    );
    let r = NebulaDic::from_text("sub.n", "$引入 演示库/子包$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&r, "main"), "平铺子包");
    let r = NebulaDic::from_text("renamed.n", "$引入 演示库副本$\n\n[f]main\n$身份$\n");
    assert_eq!(
        dic_run(&r, "main"),
        "演示库副本|演示库副本|cjxpj|改名",
        "同名时改文件夹名，按新名字引入"
    );

    let _ = fs::remove_dir_all(&base);
}

/// 仓库自带的 start.n 与所有内置库：按平铺布局应能全部解析。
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
        "start.n 的内置库引入应全部命中平铺库：{errors:?}"
    );
    let _ = fs::remove_dir_all(&app);
}

/// 共享表库：纯词库实现，跨任务对象共享，读写 / 键序 / 原子加 / 删除都可用。
#[test]
fn shared_table_library_shares_between_units() {
    let _g = serial();
    init();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let base = temp_dir("shared_table");
    let app = base.join("data");
    let lib = base.join("pkg/共享表");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::copy(root.join("pkg/共享表/main.n"), lib.join("main.n")).unwrap();
    fs::copy(
        root.join("pkg/共享表/nebula.ini"),
        lib.join("nebula.ini"),
    )
    .unwrap();
    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let src = "$引入 共享表$\n\n[f]main\n表:$共享表新建$\n_:$共享表设置 %表% 甲 1$\n加:$共享表原子加 %表% 甲 2$\n异步=后台:$共享表设置 %表% 名字 甲$\n_:$后台.执行$\n_:$后台.等待 3000$\n删:$共享表删除 %表% 甲$\n键:$共享表键 %表%$\n值:$共享表获取 %表% 名字$\n加%加% 删%删% 键%键% 值%值%\n";
    assert!(
        nebula::layout::pkg_root().join("共享表/main.n").is_file(),
        "pkg_root={:?}",
        nebula::layout::pkg_root()
    );
    let dic = NebulaDic::from_text("shared_table.n", src);
    let out = dic_run(&dic, "main");
    assert!(out.contains("加3"), "{out}");
    assert!(out.contains("删true"), "{out}");
    assert!(out.contains("键[\"名字\"]"), "{out}");
    assert!(out.contains("值甲"), "{out}");

    let _ = fs::remove_dir_all(&app);
}
