//! np pack 可复现归档的端到端用例。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_np")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula-np-pack-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_pkg(dir: &Path) {
    fs::create_dir_all(dir.join("资源")).unwrap();
    fs::write(
        dir.join("nebula.ini"),
        "名称 = 演示\n作者 = alice\n版本 = 1.0.0\n入口 = main.n\n",
    )
    .unwrap();
    fs::write(dir.join("main.n"), "\n[公开函数]问候\n你好\n").unwrap();
    fs::write(dir.join("资源/a.txt"), "alpha").unwrap();
    fs::write(dir.join("资源/b.txt"), "beta").unwrap();
}

fn run(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn np")
}

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn stderr(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn pack_is_reproducible_and_requires_force() {
    let base = temp_dir("repro");
    let pkg = base.join("pkg-lib");
    make_pkg(&pkg);
    let key = base.join("alice.json");

    let out = run(
        &[
            "keygen",
            "--out",
            key.to_str().unwrap(),
            "--publisher",
            "alice",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let out = run(
        &[
            "sign",
            pkg.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let first = base.join("first.zip");
    let second = base.join("second.zip");
    let out = run(
        &[
            "pack",
            pkg.to_str().unwrap(),
            "--out",
            first.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["format"], "nebula-pack-v1");
    assert_eq!(info["files"], 5);
    assert_eq!(info["name"], "演示");
    assert_eq!(info["version"], "1.0.0");
    assert!(info["archive"].as_str().unwrap().starts_with("sha256:"));
    assert!(info["content"].as_str().unwrap().starts_with("sha256:"));
    assert!(info["toolchain"]
        .as_str()
        .unwrap()
        .starts_with("nebula-pkg "));

    let out = run(
        &[
            "pack",
            pkg.to_str().unwrap(),
            "--out",
            second.to_str().unwrap(),
            "--json",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let info2: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(info["archive"], info2["archive"]);
    assert_eq!(info["content"], info2["content"]);
    assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());

    let f = fs::File::open(&first).unwrap();
    let mut z = zip::ZipArchive::new(f).unwrap();
    let names: Vec<String> = (0..z.len())
        .map(|i| {
            String::from_utf8_lossy(z.by_index(i).unwrap().name_raw()).into_owned()
        })
        .collect();
    assert!(names.contains(&"nebula.sig".to_string()), "{names:?}");
    assert_eq!(
        names,
        vec![
            "main.n",
            "nebula.ini",
            "nebula.sig",
            "资源/a.txt",
            "资源/b.txt"
        ]
    );

    // 默认输出到当前目录，名称取清单。
    let out = run(&["pack", pkg.to_str().unwrap()], &base);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(base.join("演示-1.0.0.zip").is_file());

    // 已存在必须 --force。
    let out = run(
        &[
            "pack",
            pkg.to_str().unwrap(),
            "--out",
            first.to_str().unwrap(),
        ],
        &base,
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("已存在"), "{}", stderr(&out));
    let out = run(
        &[
            "pack",
            pkg.to_str().unwrap(),
            "--out",
            first.to_str().unwrap(),
            "--force",
        ],
        &base,
    );
    assert!(out.status.success(), "{}", stderr(&out));

    // 输出不能落在源目录里，避免自包含。
    let inside = pkg.join("inside.zip");
    let out = run(
        &[
            "pack",
            pkg.to_str().unwrap(),
            "--out",
            inside.to_str().unwrap(),
        ],
        &base,
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("不能位于源目录"), "{}", stderr(&out));
    assert!(!inside.exists());

    let _ = fs::remove_dir_all(&base);
}
