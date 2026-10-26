use nebula_engine::sandbox::Sandbox;
use nebula_engine::{dic_run, init, sandbox, NebulaDic};

#[test]
fn sandbox_blocks_denied_file_path() {
    init();

    let base = std::env::current_dir()
        .unwrap()
        .join("__nebula_sandbox_denied__");
    let target = base.join("secret.txt");
    let target_arg = target.to_string_lossy().replace('\\', "/");

    let mut sb = Sandbox::new();
    sb.enable();
    sb.deny_paths = vec![base.to_string_lossy().to_string()];
    sandbox::set_sandbox(sb);

    let src = format!("\n[f]main\n$读文件 {}$\n", target_arg);
    let d = NebulaDic::from_text("t.n", &src);
    let out = dic_run(&d, "main");

    sandbox::set_sandbox(Sandbox::new());

    assert!(
        out.contains("沙箱模式禁止访问路径"),
        "沙箱未拦截被禁路径，输出={out:?}"
    );
}
