use std::path::PathBuf;
use std::sync::Mutex;

use nebula::{dic_run, NebulaDic};

static APP_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula_decinj_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// `[装饰器:f]` 设置局部指针变量，正文 `.f+:%f%` 追加进列表，运行期按变量名还原成函数值。
#[test]
fn decorator_collects_function_pointers() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = run(
        "\n[f]初始化\nf:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n\n@$机器人函数$\n[公开函数]谁\n我是机器人\n\n[公开函数]没标记\n不该出现\n\n[f]main\n$JSON长度 %f%$\n",
    );
    assert_eq!(out.trim(), "2", "只收集带装饰器的函数：{out:?}");
}

/// 一键注入收集到的指针 + 独立执行：账号词库靠注入的裸名函数与 `设置变量` 工作。
#[test]
fn inject_collected_pointers_into_isolated_executor() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let dir = temp_dir("inject");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());

    let user = dir.join("账号.n");
    std::fs::write(&user, "\n测试\n$打招呼 小明$\n$谁$\n昵称=%昵称%\n").unwrap();
    let user_path = user.to_string_lossy().replace('\\', "/");

    let main = dir.join("父.n");
    std::fs::write(
        &main,
        format!(
            "[f]初始化\nf:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n\n@$机器人函数$\n[公开函数]谁\n我是机器人\n\n[公开函数]没标记\n不该被注入\n\n[f]main\n执:$创建执行 独立$\n$执.设置变量 昵称 测试者$\n数:$执.注入函数 %f%$\n面:$执.执行文件 {user_path} 测试$\n$面.结果$\n"
        ),
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    let out = dic_run(&d, "main");
    assert!(out.contains("你好 小明"), "got {out:?}");
    assert!(out.contains("我是机器人"), "got {out:?}");
    assert!(out.contains("昵称=测试者"), "got {out:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 库内 `.f:[]` 声明的模块变量同样收到装饰器收集的函数指针（不能被初始化里的空列表遮蔽）。
#[test]
fn library_module_var_receives_collected_pointers() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = temp_dir("libmodule");
    let app = base.join("data");
    let lib = base.join("pkg").join("演示库");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n.f:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n\n[公开函数]指针数\n$JSON长度 %f%$\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "入口.n",
        "*:$引入 演示库$\n\n[f]main\n$指针数$\n",
    );
    let out = dic_run(&d, "main");
    assert_eq!(out.trim(), "1", "库模块变量 f 应收到收集到的指针：{out:?}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 子包里声明的库模块 `.f` 同样收到装饰器收集的函数指针（库入口从子包引入）。
#[test]
fn subpackage_decorator_pointer_var_targets_library_module() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = temp_dir("libsub");
    let app = base.join("data");
    let lib = base.join("pkg").join("演示库");
    let sub = lib.join("接口");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        lib.join("main.n"),
        "$引入 @/接口$\n\n[公开函数]库函数\n$JSON长度 %f%$\n",
    )
    .unwrap();
    std::fs::write(
        sub.join("main.n"),
        "\n[f]初始化\n.f:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text("入口.n", "*:$引入 演示库$\n\n[f]main\n$库函数$\n");
    let out = dic_run(&d, "main");
    assert_eq!(out.trim(), "1", "子包装饰器指针应进入库模块变量 f：{out:?}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 多个库同名指针变量、同名被装饰函数时，各自库模块只收集本库的函数指针。
#[test]
fn library_module_pointer_vars_are_isolated_per_library() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = temp_dir("libmulti");
    let app = base.join("data");
    let lib_a = base.join("pkg").join("库甲");
    let lib_b = base.join("pkg").join("库乙");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&lib_a).unwrap();
    std::fs::create_dir_all(&lib_b).unwrap();
    for (dir, name) in [(&lib_a, "库甲"), (&lib_b, "库乙")] {
        std::fs::write(
            dir.join("main.n"),
            format!(
                "\n[f]初始化\n.f:[]\n\n[装饰器:f]标记\n.f+:%f%\n\n@$标记$\n[函数]同名\n{name}\n\n[公开函数]{name}数量\n$JSON长度 %f%$\n"
            ),
        )
        .unwrap();
    }

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "入口.n",
        "*:$引入 库甲$\n*:$引入 库乙$\n\n[f]main\n甲:$库甲数量$\n乙:$库乙数量$\n%甲%|%乙%\n",
    );
    let out = dic_run(&d, "main");
    assert_eq!(out.trim(), "1|1", "每个库模块只应收集本库指针：{out:?}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 收集目录下参与检查的 `.n` 文件（跳过文档 / 资源）。
fn collect_n_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if matches!(name.as_str(), "管理面板" | "资源") {
                continue;
            }
            collect_n_files(&p, out);
        } else if name.ends_with(".n") {
            out.push(p);
        }
    }
}

/// 所有机器人云库都能正常编译，且每个读取 `%f%` 的词库都拿到了本库装饰器收集的指针。
#[test]
fn all_robot_libraries_collect_decorator_pointers() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let cloud_dir = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let robot_libs = [
        "discord机器人",
        "飞书机器人",
        "云湖机器人",
        "QQ官方机器人",
        "Secluded机器人",
    ];
    if !robot_libs
        .iter()
        .all(|lib| cloud_dir.join(lib).join("main.n").is_file())
    {
        eprintln!(
            "跳过：未找到云库源码目录 {}（设置 NEBULA_CLOUD_LIBS_DIR 后可运行）",
            cloud_dir.display()
        );
        return;
    }
    let app = temp_dir("robotlibs");
    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&repo.to_string_lossy());

    for lib in robot_libs {
        let dir = cloud_dir.join(lib);
        let main = dir.join("main.n");
        let bv = nebula::imports::build_package_from_main(&main.to_string_lossy())
            .unwrap_or_else(|e| panic!("编译 {lib} 失败：{}", e.message));
        let errors: Vec<_> = bv
            .warnings
            .iter()
            .filter(|w| w.level == "error")
            .map(|w| (w.code.clone(), w.line, w.text.clone()))
            .collect();
        assert!(errors.is_empty(), "{lib} 编译有错误：{errors:?}");

        let mut files = Vec::new();
        collect_n_files(&dir, &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let uses_f = text
                .lines()
                .any(|l| !l.trim().starts_with("//") && l.contains("%f%"));
            let imports_interface = text.contains("$引入 @/接口$");
            if !uses_f && !imports_interface {
                continue;
            }
            let d = NebulaDic::from_file(&file.to_string_lossy())
                .unwrap_or_else(|e| panic!("编译 {} 失败：{}", file.display(), e.message));
            let errors: Vec<_> = d
                .data
                .warnings
                .iter()
                .filter(|w| w.level == "error")
                .map(|w| (w.code.clone(), w.line, w.text.clone()))
                .collect();
            assert!(errors.is_empty(), "{} 编译有错误：{errors:?}", file.display());
            let found = d
                .data
                .deco_vars
                .iter()
                .find(|(owner, name, _)| owner.as_deref() == Some(lib) && name == "f");
            // 直接执行且显式用 `$存在变量 f` 守卫的词库允许没有 f（由引入方带入）。
            if found.is_none() && text.contains("存在变量 f") {
                continue;
            }
            let found =
                found.unwrap_or_else(|| panic!("{} 未收集到 f：{:?}", file.display(), d.data.deco_vars));
            assert!(!found.2.is_empty(), "{} 的 f 列表为空", file.display());
            for name in &found.2 {
                let exists = ["函数", "公开函数"].iter().any(|cat| {
                    d.data
                        .dic_funcs
                        .get(*cat)
                        .is_some_and(|list| list.iter().any(|e| e.trigger == *name))
                });
                assert!(
                    exists,
                    "{} 的 f 收集到不存在的函数：{name}",
                    file.display()
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&app);
}

/// 装饰器收集的指针随 `$引入` 合并：引入方在自己的 `[f]初始化` 之后还原成指针。
#[test]
fn collected_pointers_merge_through_import() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = temp_dir("merge");
    let app = base.join("data");
    let lib = base.join("pkg").join("演示库");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[f]初始化\nf:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n",
    )
    .unwrap();

    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let d = NebulaDic::from_text(
        "入口.n",
        "$引入 演示库$\n\n[f]main\n数:$JSON长度 %f%$\n%数%\n",
    );
    let out = dic_run(&d, "main");
    assert_eq!(out.trim(), "1", "引入方应拿到收集到的指针：{out:?}");

    let _ = std::fs::remove_dir_all(&base);
}

/// 注入函数优先于词库自身同名函数：父词库同名函数会随执行器合并进子词库，
/// 但调用仍应走注入处理器并读到 `设置变量` 注入的上下文。
#[test]
fn injected_handler_overrides_parent_func_and_gets_executor_vars() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let dir = temp_dir("shadow");
    nebula::layout::set_app_dir_force(&dir.to_string_lossy());

    let user = dir.join("账号.n");
    std::fs::write(&user, "\n测试\n$群单发 你好$\n").unwrap();
    let user_path = user.to_string_lossy().replace('\\', "/");

    let main = dir.join("父.n");
    std::fs::write(
        &main,
        format!(
            "\n[f]初始化\nf:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[函数]群单发 ...其余\n群=%群号%|文=%其余%\n\n[f]main\n执:$创建执行 独立$\n设:@{{\n    群号::g1\n}}\n$执.设置变量 %设%$\n忽:$执.注入函数 %f%$\n面:$执.执行文件 {user_path} 测试$\n出:$面.结果$\n%出%\n"
        ),
    )
    .unwrap();
    let d = NebulaDic::from_file(main.to_str().unwrap()).unwrap();
    let out = dic_run(&d, "main");
    assert!(
        out.contains("群=g1") && out.contains("你好"),
        "注入函数应优先于父词库同名函数并读到注入变量，实际：{out:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 注入函数执行完后必须还原调用方根帧的 `_词库路径_`：调用方后续报错应指向自己的词库文件。
#[test]
fn injected_function_restores_caller_source_path() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    nebula::init();
    let base = temp_dir("restorepath");
    let app = base.join("data");
    let lib = base.join("pkg").join("还原库");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(
        lib.join("main.n"),
        "\n[f]初始化\nf:[]\n\n[装饰器:f]机器人函数\n.f+:%f%\n\n@$机器人函数$\n[函数]打招呼\n你好\n",
    )
    .unwrap();
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    // 用一个普通文件顶替目录，让用户词库里的 `$写文件` 触发写入失败。
    std::fs::write(app.join("占位文件"), "x").unwrap();
    let user = app.join("账号.n");
    std::fs::write(
        &user,
        "\n测试\n甲:$打招呼$\n乙:$写文件 占位文件/child.txt x$\n%乙%\n",
    )
    .unwrap();
    let user_path = user.to_string_lossy().replace('\\', "/");
    let d = NebulaDic::from_text(
        "入口.n",
        &format!(
            "$引入 还原库$\n\n[f]main\n执:$创建执行 独立$\n数:$执.注入函数 %f%$\n面:$执.执行文件 {user_path} 测试$\n$面.结果$\n"
        ),
    );
    let out = dic_run(&d, "main");
    assert!(
        out.contains(&format!("[{user_path}]写文件(line:4)")),
        "调用方后续报错应指向自己的词库文件：{out:?}"
    );
    assert!(
        !out.contains("还原库"),
        "报错不应错误归属到被注入的库文件：{out:?}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
