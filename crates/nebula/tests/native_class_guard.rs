//! 原生类方法/构造函数统一守卫的回归测试。
//!
//! 覆盖两层：
//! 1. 沙箱开启时，ZIP/机器人/异步/事件/词库函数 等原生类的方法与构造函数
//!    都必须在进入方法体前被拒绝；
//! 2. 自检：injected_classes() 里的每个方法都必须登记在 NativeGuard 表里，
//!    参数名带路径/网络/进程语义的参数必须被对应守卫覆盖。
use nebula::sandbox::{self, NativeGuard, Sandbox};
use nebula::{dic_run, init, NebulaDic};

fn run(src: &str) -> String {
    let d = NebulaDic::from_text("native_class_guard.n", src);
    dic_run(&d, "main")
}

fn is_path_param(name: &str) -> bool {
    ["路径", "文件", "目录", "词库", "证书"]
        .iter()
        .any(|k| name.contains(k))
}

fn is_net_param(name: &str) -> bool {
    ["地址", "主机", "URL", "url"]
        .iter()
        .any(|k| name.contains(k))
}

fn is_process_param(name: &str) -> bool {
    ["程序", "命令", "进程"].iter().any(|k| name.contains(k))
}

fn covers_path(guard: NativeGuard, i: usize) -> bool {
    match guard {
        NativeGuard::Path(idxs) => idxs.contains(&i),
        NativeGuard::PathAndNet { path, .. } => path.contains(&i),
        NativeGuard::DbPath(only) => only == i,
        _ => false,
    }
}

fn covers_net(guard: NativeGuard, i: usize) -> bool {
    match guard {
        NativeGuard::Net(idxs) => idxs.contains(&i),
        NativeGuard::PathAndNet { net, .. } => net.contains(&i),
        _ => false,
    }
}

#[test]
fn native_classes_respect_sandbox_before_method_body() {
    init();
    let base = std::env::temp_dir().join(format!("nebula-native-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let allowed = base.join("allowed");
    let outside = base.join("outside");
    std::fs::create_dir_all(allowed.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(allowed.join("src").join("a.txt"), "hello").unwrap();
    let zip = allowed.join("t.zip");
    let leak = outside.join("leak.zip");

    let mut sb = Sandbox::new();
    sb.enable();
    sb.allow_paths = vec![allowed.to_string_lossy().to_string()];
    sandbox::set_sandbox(sb);

    // 1. ZIP 方法内的既有逐方法守卫仍然生效（越界解压、压缩）。
    let out = run(&format!(
        "[f]main\nz:$new ZIP工具 {} w$\n$z.写 {} a.txt$\n$z.全部解压 {}$\nq:$new ZIP$\n$q.压缩 {} {}$\n",
        zip.display(),
        allowed.join("src").join("a.txt").display(),
        outside.display(),
        allowed.join("src").display(),
        leak.display()
    ));
    assert!(
        out.contains("沙箱模式禁止访问路径"),
        "原生 ZIP 类方法未经过沙箱路径守卫，输出={out:?}"
    );
    assert!(!leak.exists(), "越界文件被创建：{}", leak.display());

    // 2. 构造函数也必须先过守卫：ZIP 没有 new 脚本方法，ZIP工具 的 new 在方法体内另有检查。
    for (name, src) in [
        (
            "ZIP",
            format!("[f]main\n$new ZIP {}$", outside.join("ctor.zip").display()),
        ),
        (
            "ZIP工具",
            format!(
                "[f]main\n$new ZIP工具 {} w$",
                outside.join("ctor-tool.zip").display()
            ),
        ),
    ] {
        let out = run(&src);
        assert!(
            out.contains("沙箱模式禁止访问路径"),
            "{name} 构造函数未经过统一守卫，输出={out:?}"
        );
    }
    assert!(!outside.join("ctor.zip").exists());
    assert!(!outside.join("ctor-tool.zip").exists());

    // 3. 以前没有逐方法守卫的原生方法：事件监听 / 异步执行 / 机器人注册 / 词库函数列表。
    let outside_dic = outside.join("listener.n");
    for (name, src) in [
        (
            "事件.监听",
            format!("[f]main\n$.事件 监听 ev {} 事件$", outside_dic.display()),
        ),
        (
            "异步.执行",
            format!("[f]main\n$.异步 执行 {} 事件$", outside_dic.display()),
        ),
        (
            "机器人.注册",
            format!("[f]main\n$.机器人 注册 p a true {}$", outside_dic.display()),
        ),
        (
            "词库函数.列表",
            format!("[f]main\n$.词库函数 列表 {}$", outside_dic.display()),
        ),
    ] {
        let out = run(&src);
        assert!(
            out.contains("沙箱模式禁止访问路径"),
            "{name} 未经过统一原生方法守卫，输出={out:?}"
        );
    }

    // 4. SQLite 打开沙箱外路径：函数分发表守卫。
    for src in [
        format!("[f]main\n$打开sqlite {}$", outside.join("x.db").display()),
        format!(
            "[f]main\n$打开数据库 sqlite {}$",
            outside.join("x.db").display()
        ),
    ] {
        let out = run(&src);
        assert!(
            out.contains("沙箱模式禁止访问路径"),
            "SQLite 打开沙箱外路径未被拒绝，输出={out:?}"
        );
    }
    assert!(!outside.join("x.db").exists());

    // 5. HTTP 访问内网 URL：函数分发表守卫。
    let out = run("[f]main\n$访问 http://127.0.0.1:8080/$");
    assert!(
        out.contains("沙箱模式禁止访问网络地址"),
        "HTTP 内网 URL 未被拒绝，输出={out:?}"
    );

    // 6. 未登记的原生方法默认拒绝，不能静默放行。
    let out = run(&format!(
        "[f]main\nz:$new ZIP工具 {} 新建$\n$z.不存在的方法$",
        allowed.join("unknown.zip").display()
    ));
    assert!(
        out.contains("未知原生方法：ZIP工具.不存在的方法"),
        "未登记原生方法未 fail-closed，输出={out:?}"
    );

    sandbox::set_sandbox(Sandbox::new());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn injected_native_classes_are_fully_guarded() {
    init();
    let classes = nebula::imports::injected_classes();
    assert!(!classes.is_empty(), "注入原生类未初始化");

    // 纯计算类不做文件/网络/进程能力断言；新增纯计算类时在此登记。
    let pure_compute = ["面板"];

    for (class, methods) in &classes {
        for method in methods.keys() {
            let spec = sandbox::native_method_spec(class, method)
                .unwrap_or_else(|| panic!("注入原生类 {class}.{method} 未登记到 NativeGuard 表"));
            if pure_compute.contains(&class.as_str()) {
                continue;
            }
            for (i, param) in spec.params.iter().enumerate() {
                if is_net_param(param) {
                    assert!(
                        covers_net(spec.guard, i),
                        "{class}.{method} 的网络参数 {param}（下标 {i}）未被 Net 守卫覆盖，guard={:?}",
                        spec.guard
                    );
                } else if is_process_param(param) {
                    assert!(
                        matches!(spec.guard, NativeGuard::Process),
                        "{class}.{method} 的进程参数 {param} 未被 Process 守卫覆盖，guard={:?}",
                        spec.guard
                    );
                } else if is_path_param(param) {
                    assert!(
                        covers_path(spec.guard, i),
                        "{class}.{method} 的路径参数 {param}（下标 {i}）未被 Path 守卫覆盖，guard={:?}",
                        spec.guard
                    );
                }
            }
        }
    }

    // 反向检查：表里不能有已删除的类/方法，避免登记表腐化。
    for spec in sandbox::native_methods() {
        let (_, methods) = classes
            .iter()
            .find(|(c, _)| c == spec.class)
            .unwrap_or_else(|| panic!("守卫表登记了不存在的原生类：{}", spec.class));
        assert!(
            spec.method == "new" || methods.contains_key(spec.method),
            "守卫表登记了不存在的原生方法：{}.{}",
            spec.class,
            spec.method
        );
    }
}
