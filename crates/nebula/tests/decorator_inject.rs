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

/// 装饰器标签保留在词条上，`$装饰函数$` 能按装饰名列出函数。
#[test]
fn decorator_tags_are_queryable() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = run(
        "\n[装饰器]机器人函数\n\n@$机器人函数$\n[公开函数]发送 参数1\n%参数1%\n\n@$机器人函数 用户端$\n[函数]撤回 参数1\n%参数1%\n\n[函数]内部\nx\n\n[f]main\n$装饰函数 机器人函数$\n",
    );
    let mut names: Vec<String> = serde_json::from_str(out.trim()).expect("应返回 JSON 数组");
    names.sort();
    assert_eq!(names, vec!["发送".to_string(), "撤回".to_string()]);
}

/// 装饰器返回 false 的词条不注册，也不进标签清单。
#[test]
fn rejected_decorated_function_has_no_tag() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = run("\n[装饰器]下线\nfalse\n\n@$下线$\n[函数]报废\nx\n\n[f]main\n$装饰函数 下线$\n");
    assert_eq!(out.trim(), "[]");
}

/// 装饰器共享 `[f]初始化` 变量：`f+:%函数指针%` 收集指针，运行期按名还原成函数值列表。
#[test]
fn decorator_collects_function_pointers() {
    let _guard = APP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = run(
        "\n[f]初始化\nf:[]\n\n[装饰器]机器人函数\nf+:%函数指针%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n\n@$机器人函数$\n[公开函数]谁\n我是机器人\n\n[公开函数]没标记\n不该出现\n\n[f]main\n$JSON长度 %f%$\n",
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
            "[f]初始化\nf:[]\n\n[装饰器]机器人函数\nf+:%函数指针%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n\n@$机器人函数$\n[公开函数]谁\n我是机器人\n\n[公开函数]没标记\n不该被注入\n\n[f]main\n执:$创建执行 独立$\n$执.设置变量 昵称 测试者$\n数:$执.注入函数指针 %f%$\n面:$执.执行文件 {user_path} 测试$\n$面.结果$\n"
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
        "\n[f]初始化\nf:[]\n\n[装饰器]机器人函数\nf+:%函数指针%\n\n@$机器人函数$\n[公开函数]打招呼 参数1\n你好 %参数1%\n",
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
