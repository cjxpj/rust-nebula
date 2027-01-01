mod common;

use nebula::runtime::dict::imports::{auto_import_dirs, auto_import_funcs};
use nebula::{dic_run, init, NebulaDic};

#[test]
fn builtin_lib_folder_is_auto_imported() {
    init();

    let funcs = auto_import_funcs();
    assert!(
        funcs.iter().any(|(n, r)| n == "复读" && r == "文本=文本 次数=任意?"),
        "got {funcs:?}"
    );

    let dirs = auto_import_dirs();
    assert!(dirs.iter().any(|d| d.starts_with("@lib/")), "got {dirs:?}");

    let d = NebulaDic::from_text(
        "t.n",
        "\n[f]main\n$HTML编码 a&b$|$复读 x 2$|$MIME类型 .png$\n",
    );
    assert_eq!(dic_run(&d, "main"), "a&amp;b|xx|image/png");
}

/// 内置 `$数组排序键$`：对象按字段稳定排序、数值优先，键为空时排序标量数组。
#[test]
fn builtin_sort_orders_objects_and_scalars() {
    init();
    let d = NebulaDic::from_text(
        "t.n",
        concat!(
            "\n[f]main\n",
            r#"数据:[{"n":"9","v":"a"},{"n":"10","v":"b"},{"n":"9","v":"c"}]"#,
            "\n空:\n标:[3,1,2]\n",
            "升:$数组排序键 %数据% n false$\n",
            "降:$数组排序键 %数据% n true$\n",
            "数:$数组排序键 %标% %空% false$\n",
            "%升%|%降%|%数%",
        ),
    );
    assert_eq!(
        dic_run(&d, "main"),
        concat!(
            r#"[{"n":"9","v":"a"},{"n":"9","v":"c"},{"n":"10","v":"b"}]"#,
            "|",
            r#"[{"n":"10","v":"b"},{"n":"9","v":"a"},{"n":"9","v":"c"}]"#,
            "|[1,2,3]"
        )
    );
}

#[cfg(feature = "image")]
#[test]
fn builtin_drawing_lib_uses_canvas() {
    init();
    let d = NebulaDic::from_text(
        "t.n",
        concat!(
            "\n[f]main\n",
            r#"画:[{"需求":"创建","参数":["40","30"]},{"需求":"颜色","参数":["255","0","0","255"]},{"需求":"画方","参数":["0","0","10","10"]},{"需求":"输出","参数":["信息"]}]"#,
            "\n$绘图 %画%$\n",
        ),
    );
    assert_eq!(dic_run(&d, "main"), "{\"dx\":40,\"dy\":30}");

    let d = NebulaDic::from_text(
        "t.n",
        concat!(
            "\n[f]main\n",
            r#"画:[{"需求":"创建","参数":["8","8"]},{"需求":"画线","参数":["0","0","7","7"]},{"需求":"输出","参数":["png"]}]"#,
            "\n$绘图 %画%$\n",
        ),
    );
    let out = dic_run(&d, "main");
    common::assert_png(&out, 8, 8);
}

#[cfg(feature = "image")]
#[test]
fn builtin_qrcode_lib_returns_img_marker() {
    init();
    let d = NebulaDic::from_text("t.n", "\n[f]main\n$二维码 hello$\n");
    let out = dic_run(&d, "main");
    common::assert_png(&out, 256, 256);
}

/// 库函数返回的是原始图片字节，不是 `±img=…±` 文本信封。
#[cfg(feature = "image")]
#[test]
fn image_library_function_returns_raw_bytes() {
    init();
    let path = std::env::temp_dir().join(format!("nebula_img_bytes_{}.png", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let path_text = path.to_string_lossy().replace('\\', "/");
    let d = NebulaDic::from_text(
        "t.n",
        &format!("\n[f]main\n图:$二维码 hello$\n_:$写文件 {} %图%$\n", path_text),
    );
    let _ = dic_run(&d, "main");
    let bytes = std::fs::read(&path).expect("写文件应写出二维码图片");
    let _ = std::fs::remove_file(&path);
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "二维码应返回原始 PNG 字节，实际开头：{:?}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(32)])
    );
}

/// 函数最后一行直接输出图片字节时，返回值同样是原始字节。
#[cfg(feature = "image")]
#[test]
fn natural_end_image_function_returns_raw_bytes() {
    init();
    let path = std::env::temp_dir().join(format!("nebula_img_fn_{}.png", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let path_text = path.to_string_lossy().replace('\\', "/");
    let d = NebulaDic::from_text(
        "t.n",
        &format!(
            "\n[函数]画图\n图:$创建画布 8 8$\n_:$图.绘制线 0 0 7 7$\n$图.获取 png$\n\n[f]main\n图:$画图$\n_:$写文件 {} %图%$\n",
            path_text
        ),
    );
    let _ = dic_run(&d, "main");
    let bytes = std::fs::read(&path).expect("写文件应写出画布 PNG");
    let _ = std::fs::remove_file(&path);
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "函数末行输出图片应返回原始 PNG 字节，实际开头：{:?}",
        String::from_utf8_lossy(&bytes[..bytes.len().min(32)])
    );
}

#[test]
fn dic_own_definition_wins_over_builtin_lib() {
    init();
    let own = NebulaDic::from_text(
        "t.n",
        "\n[函数]复读 参数1\n本地版 %参数1%\n\n[f]main\n$复读 z$\n",
    );
    assert_eq!(dic_run(&own, "main"), "本地版 z");
}

/// 自动引入库只导出 [公开函数]：[函数]（私有）既不入公开清单，也不并入任何词库。
#[test]
fn auto_import_hides_private_functions() {
    init();
    let dir = std::env::temp_dir().join(format!("nebula_autovis_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(
        dir.join("AutoVis.n"),
        "\n[公开函数]自动公开\n公开\n\n[函数]自动私有\n私有\n",
    )
    .unwrap();
    let n = nebula::runtime::dict::imports::add_auto_import_dir(&dir, "lib/AutoVis").unwrap_or(0);
    assert!(n >= 1, "应登记自动引入库");

    let names: Vec<String> = auto_import_funcs().into_iter().map(|(n, _)| n).collect();
    assert!(names.iter().any(|n| n == "自动公开"), "got {names:?}");
    assert!(
        !names.iter().any(|n| n == "自动私有"),
        "私有函数不应入公开清单：{names:?}"
    );

    let d = NebulaDic::from_text("t.n", "\n[f]main\n$自动公开$|$自动私有$\n");
    assert_eq!(dic_run(&d, "main"), "公开|$自动私有$");

    let _ = std::fs::remove_dir_all(&dir);
}
