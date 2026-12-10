//! QQ 官方机器人面板入口：`$执行词库函数` 直调库内函数时必须拿到 JSON，不能是报错文本。
//!
//! 面板按 `$执行词库函数 <库内文件> <函数>$` 调用库代码，而被调文件的库头不会执行，
//! 顶层的 `@类型{}` 声明因此不生效。`状态` / `函数列表` 两个入口把结果拼成 JSON 返回，
//! 前端直接解析——这里断言输出仍是合法 JSON，且结构没变（空配置下 instances 为空数组）。
//!
//! 库源码在仓库根 `cloud-pkg/`（按需下载，不随发布包分发）：没检出就跳过，
//! 不让裁剪过的源码树误报失败。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// 被验证的云端库目录名（相对仓库根 `cloud-pkg/`）。
const LIB: &str = "QQ官方机器人";

/// 递归复制目录：把 cloud-pkg 里的库按「已安装到 pkg/」的布局铺进临时程序目录。
///
/// 用 `file_type()` 判断类型（不跟随符号链接），链接成环时不会无限递归；
/// 任何一步失败都往上抛，由调用方决定是跳过还是失败，而不是直接 panic。
fn copy_dir(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 按「已装到 pkg/」的布局铺库。`io::Error` 只有系统错误串，补上源/目标路径才知道是哪一步炸的。
fn install_lib(src: &Path, pkg: &Path) -> io::Result<()> {
    let dst = pkg.join(LIB);
    copy_dir(src, &dst).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("复制 {} → {} 失败：{e}", src.display(), dst.display()),
        )
    })
}

/// 用一次性词库调库内函数，取回 `$执行词库函数$` 的返回值。
fn call_entry(panel: &Path, func: &str) -> String {
    let src = format!(
        "[函数]试\nr:$执行词库函数 {} {func}$\n%r%\n",
        panel.to_string_lossy()
    );
    let dic = nebula::NebulaDic::from_text("probe.n", &src);
    nebula::runner::dic_run(&dic, "试")
}

/// 解析入口返回值：不是 JSON 就说明库函数报错，或退化成了字面文本。
fn parse(func: &str, raw: &str) -> Value {
    serde_json::from_str(raw.trim()).unwrap_or_else(|e| panic!("{func} 应返回 JSON（{e}）：{raw}"))
}

#[test]
fn qq_panel_entries_return_json() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let src = repo.join("cloud-pkg").join(LIB);
    if !src.is_dir() {
        eprintln!(
            "跳过：未找到 {}（cloud-pkg 按需下载，不进发布包）",
            src.display()
        );
        return;
    }

    nebula::init();
    let base = std::env::temp_dir().join(format!("nebula-qq-panel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let pkg = base.join("pkg");
    let app = base.join("data");
    fs::create_dir_all(app.join("private")).unwrap();
    install_lib(&src, &pkg).expect("铺设 QQ官方机器人 到临时 pkg 失败");

    nebula::layout::set_program_dir(&base.to_string_lossy());
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::runner::clear_lib_init_done();

    let panel = pkg.join(LIB).join("入口/面板.n");

    // 状态：没有 QQ 配置节时也必须回 `{"instances":[]}`，而不是空串 / 错误文本。
    let status = call_entry(&panel, "状态");
    let v = parse("状态", &status);
    let instances = v
        .get("instances")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("状态 缺 instances 数组：{status}"));
    assert!(
        instances.is_empty(),
        "临时程序目录没有 QQ 配置，instances 应为空：{status}"
    );

    // 函数列表：未配词库时回空数组，前端按数组遍历不报错。
    let list = call_entry(&panel, "函数列表");
    let v = parse("函数列表", &list);
    assert!(
        v.as_array().map(|a| a.is_empty()).unwrap_or(false),
        "未配 QQ.词库 时函数列表应为空数组：{list}"
    );

    let _ = fs::remove_dir_all(&base);
}
