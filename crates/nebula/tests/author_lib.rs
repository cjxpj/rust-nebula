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

/// 变量函数可见性：`[变量]` 仅本库可读，`[公开变量]` 引入方用 `%库名.名%` 读取。
#[test]
fn variable_function_visibility_across_libraries() {
    let _g = serial();
    init();
    let base = temp_dir("varvis");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("变量库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[变量]私有\n私有值\n\n[公开变量]公开\n公开值\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let dic = NebulaDic::from_text(
        "app.n",
        "*:$引入 变量库$\n\n[f]main\n公开=%变量库.公开%\n私有=[%变量库.私有%]\n",
    );
    let out = dic_run(&dic, "main");
    assert!(out.contains("公开=公开值"), "{out:?}");
    assert!(out.contains("私有=[]"), "{out:?}");

    let _ = fs::remove_dir_all(&base);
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

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    for target in ["cjxpj/演示库", "演示库"] {
        let dic = NebulaDic::from_text(
            "legacy.n",
            &format!("*:$引入 {target}$\n\n[f]main\n$问候$\n"),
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
                "\n[f]初始化\n\n[公开函数]身份\n%库目录%|{label}\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        flat.join("子包").join("main.n"),
        "\n[公开函数]子自增\n平铺子包\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    assert_eq!(
        nebula::runtime::dict::imports::lib_owner_from_path(&flat.join("main.n").to_string_lossy()),
        Some("演示库".to_string())
    );
    assert_eq!(
        nebula::runtime::dict::imports::lib_owner_from_path(&renamed.join("main.n").to_string_lossy()),
        Some("演示库副本".to_string())
    );

    let r = NebulaDic::from_text("flat.n", "*:$引入 演示库$\n\n[f]main\n$身份$\n");
    assert_eq!(
        dic_run(&r, "main"),
        format!("{}|平铺", flat.to_string_lossy()),
        "库目录应指向平铺库文件夹"
    );
    let r = NebulaDic::from_text("sub.n", "*:$引入 演示库/子包$\n\n[f]main\n$子自增$\n");
    assert_eq!(dic_run(&r, "main"), "平铺子包");
    let r = NebulaDic::from_text("renamed.n", "*:$引入 演示库副本$\n\n[f]main\n$身份$\n");
    assert_eq!(
        dic_run(&r, "main"),
        format!("{}|改名", renamed.to_string_lossy()),
        "同名时改文件夹名，按新名字引入"
    );

    let _ = fs::remove_dir_all(&base);
}

/// 旧适配版本（适配版本 = 5）的本地库仍可加载，只提示 NEB0101 警告不阻断；
/// 直接加载库内文件时也会检查自身适配版本。
#[test]
fn old_adapter_library_warns_without_blocking() {
    let _g = serial();
    init();
    let base = temp_dir("adapter");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let old = pkg.join("旧库");
    let cur = pkg.join("新库");
    for dir in [&old, &cur] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        old.join("nebula.ini"),
        "名称 = 旧库\n版本 = 1.0.0\n适配版本 = 5\n",
    )
    .unwrap();
    fs::write(old.join("main.n"), "\n[公开函数]问候\n旧库正常\n").unwrap();
    fs::write(
        cur.join("nebula.ini"),
        "名称 = 新库\n版本 = 1.0.0\n适配版本 = 8\n",
    )
    .unwrap();
    fs::write(cur.join("main.n"), "\n[公开函数]问候\n新库正常\n").unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let dic = NebulaDic::from_text("start.n", "*:$引入 旧库$\n\n[f]main\n$问候$\n");
    let hits: Vec<_> = dic
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0101")
        .collect();
    assert_eq!(hits.len(), 1, "旧适配版本应提示一次：{:?}", dic.data.warnings);
    assert_eq!(hits[0].level, "warning", "适配版本不一致不应阻断加载");
    assert!(hits[0].text.contains("请更新该库"), "{}", hits[0].text);
    assert_eq!(dic_run(&dic, "main"), "旧库正常");

    let ok = NebulaDic::from_text("start.n", "*:$引入 新库$\n\n[f]main\n$问候$\n");
    assert!(
        !ok.data.warnings.iter().any(|w| w.code == "NEB0101"),
        "适配版本一致不应提示：{:?}",
        ok.data.warnings
    );

    let direct = NebulaDic::from_file(&old.join("main.n").to_string_lossy()).unwrap();
    assert!(
        direct.data.warnings.iter().any(|w| w.code == "NEB0101"),
        "直接加载旧库文件也应提示适配版本：{:?}",
        direct.data.warnings
    );

    let _ = fs::remove_dir_all(&base);
}

/// 仓库自带的启动文件夹与所有内置库：按平铺布局应能全部解析。
#[test]
fn repo_start_n_resolves_all_authors_libraries() {
    let _g = serial();
    init();
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../nebula-launcher/assets");
    let start = assets.join("start/main.n");
    if !start.is_file() {
        return;
    }
    let app = temp_dir("repo_check");
    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&assets.to_string_lossy());
    let text = fs::read_to_string(&start).unwrap();
    let warnings = nebula::runtime::dict::runner::check_dic(&start.to_string_lossy(), &text).expect("应能编译");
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

/// cloud-pkg 源码树与运行时 pkg/ 同构：子包里的文件用 `$引入 状态$` 按库根解析，
/// 不应因为源码目录名不同就报「库不存在」。
#[test]
fn cloud_pkg_subpackage_imports_library_root() {
    let _g = serial();
    init();
    let base = temp_dir("cloudroot");
    let app = base.join("data");
    let lib = base.join("cloud-pkg").join("演示库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(lib.join("接口")).unwrap();
    fs::write(lib.join("main.n"), "\n[公开函数]身份\ncloud\n").unwrap();
    fs::write(lib.join("状态.n"), "\n[公开函数]状态值\nok\n").unwrap();
    let sub = lib.join("接口").join("main.n");
    fs::write(
        &sub,
        "\n$引入 @/状态$\n\n[公开函数]子\n$状态值$\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let text = fs::read_to_string(&sub).unwrap();
    let warnings = nebula::runtime::dict::runner::check_dic(&sub.to_string_lossy(), &text).expect("应能编译");
    let errors: Vec<_> = warnings
        .iter()
        .filter(|w| w.level == "error")
        .map(|w| (w.code.clone(), w.text.clone()))
        .collect();
    assert!(errors.is_empty(), "cloud-pkg 子包不应报引入错误：{errors:?}");

    let _ = fs::remove_dir_all(&base);
}

/// 库作用域变量默认私有：跨库读取给 NEB0115 且运行期保留原样；`pub .变量` 显式公开后可跨库读取。
#[test]
fn lib_scope_vars_default_private_and_public_with_var_dot() {
    let _g = serial();
    init();
    let base = temp_dir("libvarvis");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("变量可见");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n.隐藏:1\npub .公开:2\npub .数字=数值:3\n\n[公开函数]改隐藏\n.隐藏+:1\n%隐藏%\n\n[公开函数]读本库私有\n%变量可见.隐藏%|%隐藏%\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let dic = NebulaDic::from_text(
        "app.n",
        "*:$引入 变量可见$\n\n[f]main\n公开=%变量可见.公开%\n隐藏=%变量可见.隐藏%\n数字=%变量可见.数字%\n$改隐藏$\n$读本库私有$\n",
    );
    let warns: Vec<_> = dic
        .data
        .warnings
        .iter()
        .filter(|w| w.code == "NEB0115")
        .collect();
    assert_eq!(warns.len(), 1, "私有变量跨库读取应只报一次 NEB0115：{:?}", dic.data.warnings);
    assert!(warns[0].text.contains("隐藏"), "{:?}", warns[0].text);
    let out = dic_run(&dic, "main");
    assert!(out.contains("公开=2"), "{out:?}");
    assert!(out.contains("数字=3"), "带类型标注的公开变量应可跨库读取：{out:?}");
    assert!(!out.contains("隐藏=1"), "私有变量跨库读取不应暴露原值：{out:?}");
    assert!(out.contains("2|2"), "本库应能读取私有变量：{out:?}");

    let _ = fs::remove_dir_all(&base);
}

/// 声明写法校验：`let .变量` / `pub const .变量=JSON{函数}` / 非法 `pub` / 同一文件公开与私有重复声明报错。
#[test]
fn lib_var_decl_errors() {
    let _g = serial();
    init();
    let bad_kw = NebulaDic::from_text(
        "pkg/坏声明/main.n",
        "\n[f]初始化\nlet .计数:0\n",
    );
    assert!(
        bad_kw.data.warnings.iter().any(|w| w.code == "NEB0116" && w.level == "error"),
        "let .变量 应报 NEB0116：{:?}",
        bad_kw.data.warnings
    );
    let conflict = NebulaDic::from_text(
        "pkg/冲突/main.n",
        "\n[f]初始化\n.计数:0\npub .计数:1\n",
    );
    assert!(
        conflict.data.warnings.iter().any(|w| w.code == "NEB0116" && w.level == "error"),
        "公开与私有重复声明应报 NEB0116：{:?}",
        conflict.data.warnings
    );
    let const_list = NebulaDic::from_text(
        "pkg/常量表/main.n",
        "\n[f]初始化\npub const .A=JSON{函数}\n",
    );
    assert!(
        const_list.data.warnings.iter().any(|w| w.code == "NEB0116" && w.level == "error"),
        "pub const .A=JSON{{函数}} 应报 NEB0116：{:?}",
        const_list.data.warnings
    );
    for bad in ["let .计数:1", "pub 计数:1", "pub const 计数:1"] {
        let d = NebulaDic::from_text(
            "pkg/坏声明2/main.n",
            &format!("\n[f]初始化\n{bad}\n"),
        );
        assert!(
            d.data.warnings.iter().any(|w| w.code == "NEB0116" && w.level == "error"),
            "{bad} 应报 NEB0116：{:?}",
            d.data.warnings
        );
    }
}

/// `pub const .变量` 声明公开库常量：跨库可读，初始化后普通赋值 / `pub .` / `pub const .` 都不再改写。
#[test]
fn lib_scope_const_var_is_public_and_locked() {
    let _g = serial();
    init();
    let base = temp_dir("libconst");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("常库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[f]初始化\npub const .常甲:1\npub const .常乙=数值:5\n.隐藏:2\n\n[公开函数]改\n.常甲:9\n常甲:8\n.常甲+:1\n甲=%常甲%|%常乙%|\n\n[公开函数]改数字\npub const .常乙=数值:9\npub .常甲:7\n乙=%常乙%|%常甲%|\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let dic = NebulaDic::from_text(
        "app.n",
        "*:$引入 常库$\n\n[f]main\n甲=%常库.常甲%\n乙=%常库.常乙%\n$改$\n$改数字$\n",
    );
    assert!(
        dic.data.warnings.iter().all(|w| w.level != "error" && w.code != "NEB0115"),
        "公开常量不应有声明错误或私有警告：{:?}",
        dic.data.warnings
    );
    let out = dic_run(&dic, "main");
    assert!(out.contains("甲=1"), "公开常量应可跨库读取：{out:?}");
    assert!(out.contains("乙=5"), "带类型标注的公开常量应可跨库读取：{out:?}");
    assert!(out.contains("甲=1|5|"), "常量被锁后普通赋值 / 复合赋值应被忽略：{out:?}");
    assert!(out.contains("乙=5|1|"), "pub const . / pub . 也不能改写已锁定常量：{out:?}");

    let _ = fs::remove_dir_all(&base);
}

/// 私有函数列表不能跨库注入，也不能跨库用 `$库名.变量.索引$` 调用。
#[test]
fn private_func_list_blocks_cross_lib_injection() {
    let _g = serial();
    init();
    let base = temp_dir("privlist");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let target = pkg.join("私表");
    let injector = pkg.join("注入方");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&injector).unwrap();
    fs::write(target.join("main.n"), "\n[f]初始化\n.A=JSON{函数}\n").unwrap();
    fs::write(
        injector.join("main.n"),
        "$引入 私表$\n\n//@注入 私表.A\n[f]a\nok\n",
    )
    .unwrap();

    nebula::base::paths::set_app_dir(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());

    let dic = NebulaDic::from_text("app.n", "*:$引入 注入方$\n\n[f]main\nok\n");
    assert!(
        dic.data
            .warnings
            .iter()
            .any(|w| w.level == "error" && w.text.contains("私有")),
        "跨库注入私有函数列表应报错：{:?}",
        dic.data.warnings
    );
    let call = NebulaDic::from_text("call.n", "*:$引入 私表$\n\n[f]main\n$私表.A.a$\n");
    let out = dic_run(&call, "main");
    assert!(out.contains("私有"), "跨库调用私有函数列表应报私有错误：{out:?}");

    let _ = fs::remove_dir_all(&base);
}

/// `$引入` 命中本地库但索引里没有该库时，按本地 nebula.ini 的地址补录 private/库索引.json。
#[test]
fn import_records_local_library_into_index() {
    let _g = serial();
    init();
    let base = temp_dir("idxrecord");
    let app = base.join("data");
    let pkg = base.join("pkg");
    let lib = pkg.join("本地库");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(app.join("private")).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("nebula.ini"),
        "名称 = 本地库\n作者 = alice\n版本 = 1.0.0\n地址 = github.com/cjxpj/nebula-本地库\n",
    )
    .unwrap();
    fs::write(lib.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();

    nebula::base::paths::set_app_dir_force(&app.to_string_lossy());
    nebula::base::paths::set_program_dir(&base.to_string_lossy());
    let _dic = NebulaDic::from_text("app.n", "$引入 本地库$\n\n[f]main\n");
    // 编译期解析引入即会补录索引；无需真正执行 main。
    let path = app.join("private").join(nebula::runtime::dict::pkg_index::INDEX_FILE_NAME);
    assert!(path.is_file(), "引入本地库后应写入索引：{}", path.display());
    let idx: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        idx["packages"]["本地库"]["address"],
        "github.com/cjxpj/nebula-本地库"
    );

    let _ = fs::remove_dir_all(&base);
}
