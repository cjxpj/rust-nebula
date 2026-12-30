use nebula::toolkit::debug::dic;

fn write_temp(name: &str, content: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("nebula_debug_test_{}_{}", std::process::id(), name));
    std::fs::write(&p, content).unwrap();
    p
}

#[test]
fn debug_snapshot_exposes_vars() {
    let src = "问候:你好\n\n[f]main\n输出：%问候%\n";
    let d = dic::run_text_debug(src, "main", 0).unwrap();
    assert!(d.hit, "应命中触发词 main");
    assert_eq!(d.output.trim_end(), "输出：你好", "out={:?}", d.output);
    assert!(
        d.vars.iter().any(|(k, v)| k == "问候" && v == "你好"),
        "vars={:?}",
        d.vars
    );
}

#[test]
fn debug_trigger_miss_warns() {
    let src = "\n[f]main\nok\n";
    let d = dic::run_text_debug(src, "Nope", 0).unwrap();
    assert!(!d.hit);
    assert!(
        d.warnings.iter().any(|w| w.contains("未命中")),
        "warnings={:?}",
        d.warnings
    );
}

/// 未命中的调试同样经过头部与 `[f]初始化`，只是没有正文输出。
#[test]
fn debug_trigger_miss_runs_header_and_init() {
    let src = "H\n\n[f]初始化\nI\n\n[f]main\nM\n";
    let d = dic::run_text_debug(src, "Nope", 0).unwrap();
    assert!(!d.hit);
    assert_eq!(d.output, "HI", "输出应来自头部与初始化：{:?}", d.output);
}

#[test]
fn web_check_reports_unclosed_inline() {
    let p = write_temp(
        "unclosed.wn",
        "<html><body>\n<?n\n如果:1==1\n没有闭合\n</body></html>\n",
    );
    let warns = dic::web_check(&p.to_string_lossy());
    let _ = std::fs::remove_file(&p);
    assert!(
        warns.iter().any(|w| w.contains("缺少结束标记")),
        "warns={:?}",
        warns
    );
}

/// 执行块末尾省略闭合行按隐式收尾（不再报「块未闭合」），未知函数仍照常提示。
#[test]
fn web_check_ignores_unclosed_tail_block_and_reports_unknown_func() {
    let p = write_temp(
        "pairing.wn",
        "<html><?n\n循环:2\n甲\n$不存在的内置函数名 ABC$\n?></html>\n",
    );
    let warns = dic::web_check(&p.to_string_lossy());
    let _ = std::fs::remove_file(&p);
    assert!(
        !warns.iter().any(|w| w.contains("未闭合")),
        "执行块末尾省略 `结尾` 不应报未闭合，warns={:?}",
        warns
    );
    assert!(
        warns.iter().any(|w| w.contains("不存在的内置函数")),
        "应报出不存在的内置函数，warns={:?}",
        warns
    );
}

#[test]
fn web_local_render_runs_inline_block() {
    let p = write_temp("render.wn", "<html><?n\n输出：你好\n?></html>\n");
    let (status, _ct, body) = dic::web_local_render(&p.to_string_lossy()).unwrap();
    let _ = std::fs::remove_file(&p);
    assert_eq!(status, 200);
    assert_eq!(
        String::from_utf8_lossy(&body).trim_end(),
        "<html>输出：你好</html>"
    );
}

/// 文本框里的 `<?n` / `?>` 不当作内联块边界，块内其余语句仍正常检查。
#[test]
fn web_check_ignores_markers_in_text_box() {
    let p = write_temp(
        "textbox.wn",
        "<html><?n\n文本:'''\n<?n 与 ?>\n'''\n$不存在的内置函数名 ABC$\n?></html>\n",
    );
    let warns = dic::web_check(&p.to_string_lossy());
    let _ = std::fs::remove_file(&p);
    assert!(
        !warns.iter().any(|w| w.contains("缺少结束标记")),
        "文本框里的 ?> 不应提前结束内联块，warns={:?}",
        warns
    );
    assert!(
        warns.iter().any(|w| w.contains("不存在的内置函数")),
        "块内剩余语句应继续检查，warns={:?}",
        warns
    );
}

/// 面板临时网页词库不落盘：直接渲染内存文本，行为与文件渲染一致。
#[test]
fn web_local_render_text_runs_inline_block() {
    let (status, _ct, body) = dic::web_local_render_text(
        "private/temp_dic_1.wn",
        "<html><?n\n输出：你好\n?></html>\n",
    )
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(
        String::from_utf8_lossy(&body).trim_end(),
        "<html>输出：你好</html>"
    );
}
