use nebula::{dic_run, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
    let d = NebulaDic::from_text("t.n", src);
    dic_run(&d, "main")
}

/// `$文本.长度$` 按字符数（不是字节数）计算，且返回值保持整数类型。
#[test]
fn text_length_counts_chars_and_keeps_int() {
    let out = run("\n[f]main\na:abc中文\n$a.长度$\nn:$a.长度$\n%TYPE@n%:%n%\n");
    assert!(out.contains('5'), "中文字符串应按字符数得 5: {out}");
    assert!(out.contains("数值:5"), "长度应保留数值类型: {out}");
}

/// `$对象.解析 键 [默认值]$`：JSON 文本 / 对象按 `.` 路径取值，缺键回落到默认值。
#[test]
fn json_resolve_key_and_default() {
    let out = run("\n[f]main\na:{\"a\":\"a\",\"n\":7}\nhit:$a.解析 a$\nmiss:$a.解析 zzz 默认值$\nnum:$a.解析 n 0$\n%hit%|%miss%|%num%\n");
    assert!(out.contains("a|默认值|7"), "解析应命中 a、缺省默认值、按结构返回整数: {out}");
}

/// 对象 / 列表接收者按路径解析，嵌套路径逐级下降。
#[test]
fn json_resolve_nested_path() {
    let src = "\n[JSON]容器\n内层?=\n\n[f]main\nm:$创建JSON 容器 {\"内层\":{\"x\":1}}$\nv:$m.解析 内层.x$\n%v%\n";
    let out = run(src);
    assert!(out.contains('1'), "嵌套路径应取到 1: {out}");
}

/// `$列表.数量$` / `$对象.键列表$` 直接作用在真实结构上。
#[test]
fn list_count_and_map_keys() {
    let src = "\n[JSON]容器\n列表?=\n标签=文本:默认\n\n[f]main\nm:$创建JSON 容器 {\"列表\":[7,8,9],\"标签\":\"x\"}$\nl:$JSON解析 %m% 列表$\n$l.数量$\n$m.键列表$\n";
    let out = run(src);
    assert!(out.starts_with('3'), "列表数量应为 3: {out}");
    let keys: serde_json::Value = serde_json::from_str(out.trim_start_matches('3'))
        .unwrap_or_else(|e| panic!("键列表应是 JSON 数组（{e}）：{out}"));
    assert_eq!(keys, serde_json::json!(["列表", "标签"]), "got {out}");
}

/// `文本.取` 按字符截取；`文本.大写` / `文本.小写` 与内置函数一致。
#[test]
fn text_take_upper_lower() {
    let out = run("\n[f]main\na:abcdef\n$a.取 1 3$\nmixed:AbC\n$mixed.大写$|$mixed.小写$\n");
    assert!(out.starts_with("bcd"), "取 1 3 应得 bcd: {out}");
    assert!(out.contains("ABC|abc"), "大小写转换: {out}");
}

/// `%变量.键%` 保持 JSON 路径语义，不受类型方法影响。
#[test]
fn percent_path_still_reads_obj_key() {
    let src = "\n[JSON]资料\n长度:0\n\n[f]main\nm:$创建JSON 资料 {\"长度\":7}$\nx=%m.长度%\n";
    let out = run(src);
    assert!(out.contains("x=7"), "对象路径取值不应被类型方法抢走: {out}");
}

/// 类实例方法优先于类型方法（既有分派顺序不变）。
#[test]
fn class_method_still_wins() {
    let src = "\n[函数:演示]new 参数1\n演示.名:%参数1%\n\n[函数:演示]长度\n类方法=%演示.名%\n\n[f]main\nd:new $演示 甲$\n$d.长度$\n";
    let out = run(src);
    assert!(out.contains("类方法=甲"), "类实例方法应先于类型方法: {out}");
}

/// 方法名未命中时明确报错，不再原样输出 `$...$`。
#[test]
fn missing_method_reports_error() {
    let out = run("\n[f]main\na:abc\n$!a.不存在$\n错误=%报错%\n");
    assert!(
        out.contains("文本 不存在类型函数：不存在"),
        "应明确报错: {out}"
    );
    assert!(!out.contains("$a.不存在$"), "不应原样输出: {out}");
}

/// `$类型::方法$` 是内部注册键，必须被拦截。
#[test]
fn direct_registry_name_is_rejected() {
    let out = run("\n[f]main\n$!文本::长度$\n错误=%报错%\n");
    assert!(
        out.contains("类型函数不能直接调用"),
        "应拦截 :: 直接调用: {out}"
    );
}

/// 自定义类型方法：本库可见，接收者经 `本值` 注入且保留原值类型。
#[test]
fn custom_type_method_uses_receiver_value() {
    let src = "\n[JSON]容器\n列表?=\n\n[类型函数:文本]加点 参数1\n%本值%-%参数1%\n\n[类型函数:列表]首项\n$数组取 %本值% 0$\n\n[f]main\na:abc\n$ a.加点 尾 $\nm:$创建JSON 容器 {\"列表\":[7,8,9]}$\nl:$JSON解析 %m% 列表$\n数量=$l.数量$\n首=$l.首项$\n";
    let out = run(src);
    assert!(out.contains("abc-尾"), "自定义文本方法: {out}");
    assert!(out.contains("数量=3"), "列表数量: {out}");
    assert!(out.contains("首=7"), "自定义列表方法应拿到真实列表: {out}");
}

/// 自定义方法不能覆盖同名内置方法：构建期给 NEB0086 告警，运行期仍走内置实现。
#[test]
fn custom_method_cannot_shadow_builtin() {
    nebula::init();
    let src = "\n[类型函数:文本]长度\n覆盖%本值%\n\n[f]main\na:abc\n$a.长度$\n";
    let d = NebulaDic::from_text("t.n", src);
    let codes: Vec<&str> = d.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(
        codes.contains(&"NEB0086"),
        "应告警自定义方法与内置同名：{:?}",
        codes
    );
    let out = dic_run(&d, "main");
    assert!(out.contains('3'), "内置方法应优先: {out}");
}

/// 链式调用一期不支持：构建期给出 NEB0085 错误诊断。
#[test]
fn chained_call_is_reported() {
    let d = NebulaDic::from_text("t.n", "\n[f]main\na:abc\n$a.大写.长度$\n");
    let codes: Vec<&str> = d.data.warnings.iter().map(|w| w.code.as_str()).collect();
    assert!(codes.contains(&"NEB0085"), "应报告链式调用：{:?}", codes);
}

/// 图片转换类型方法：`$读文件$` 读二进制返回字节，`$a.转PNG 高 宽$` 缩放并输出目标格式。
#[cfg(feature = "image")]
#[test]
fn image_convert_methods() {
    use base64::Engine as _;
    let dir = std::env::temp_dir().join(format!("nebula-imgconv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.png");
    let png = {
        let img = image::RgbaImage::from_pixel(6, 4, image::Rgba([0, 128, 0, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    std::fs::write(&path, &png).unwrap();
    let out = run(&format!(
        "\n[f]main\na:$读文件 {}$\n图:$a.转PNG 8 12$\n$B64编码 %图%$\n",
        path.to_string_lossy()
    ));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(out.trim())
        .expect("转PNG 结果应是 base64 字节");
    assert!(bytes.starts_with(b"\x89PNG"), "转PNG 结果不是 PNG: {out}");
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!(
        (decoded.width(), decoded.height()),
        (12, 8),
        "应按高8宽12缩放"
    );

    let out = run(&format!(
        "\n[f]main\na:$读文件 {}$\n图:$a.转ICO$\n$B64编码 %图%$\n",
        path.to_string_lossy()
    ));
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(out.trim())
        .expect("转ICO 结果应是 base64 字节");
    assert_eq!(&bytes[..6], &[0, 0, 1, 0, 1, 0], "ICO 头不对");
    assert_eq!((bytes[6], bytes[7]), (6, 4), "ICO 宽高不对");
    let _ = std::fs::remove_dir_all(&dir);
}
