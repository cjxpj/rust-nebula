use std::path::{Path, PathBuf};

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

#[test]
fn probe_qq_panel_entries() {
    nebula::init();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = std::env::temp_dir().join(format!("nebula-qq-panel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let pkg = base.join("pkg");
    let app = base.join("data");
    std::fs::create_dir_all(app.join("private")).unwrap();
    copy_dir(&repo.join("cloud-pkg/QQ官方机器人"), &pkg.join("QQ官方机器人"));

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();

    let panel = pkg.join("QQ官方机器人").join("入口/面板.n");
    for trigger in ["状态", "函数列表"] {
        let src = format!(
            "[函数]试\nr:$执行词库函数 {} {trigger}$\nRAW=[%r%]\n",
            panel.to_string_lossy()
        );
        let dic = nebula::NebulaDic::from_text("probe.n", &src);
        println!("{trigger}={}", nebula::runner::dic_run(&dic, "试"));
    }

    let _ = std::fs::remove_dir_all(&base);
}
