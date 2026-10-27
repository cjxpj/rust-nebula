//! 原生类方法绕过函数分发表的回归：ZIP/ZIP工具 必须经过沙箱路径检查。
use nebula::sandbox::Sandbox;
use nebula::{dic_run, init, sandbox, NebulaDic};

#[test]
fn native_zip_classes_respect_sandbox_paths() {
    init();
    let base = std::env::temp_dir().join(format!("nebula-zip-guard-{}", std::process::id()));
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

    let src = format!(
        "[f]main\nz:$new ZIP工具 {} w$\n$z.写 {} a.txt$\n$z.全部解压 {}$\nq:$new ZIP$\n$q.压缩 {} {}$\n",
        zip.display(),
        allowed.join("src").join("a.txt").display(),
        outside.display(),
        allowed.join("src").display(),
        leak.display()
    );
    let d = NebulaDic::from_text("zip_guard.n", &src);
    let out = dic_run(&d, "main");
    sandbox::set_sandbox(Sandbox::new());

    let leaked = leak.exists()
        || std::fs::read_dir(&outside)
            .map(|it| it.count() > 0)
            .unwrap_or(false);
    let _ = std::fs::remove_dir_all(&base);
    assert!(
        out.contains("沙箱模式禁止访问路径") && !leaked,
        "原生 ZIP 类方法未经过沙箱路径守卫，输出={out:?}，越界写入={leaked}"
    );
}
