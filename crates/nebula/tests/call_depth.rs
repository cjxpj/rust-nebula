//! L8：用户可控的调用层级上限与可捕获的递归错误。
use nebula::security::quota::{enter, Quota};
use nebula::{dic_run, init, NebulaDic};
use std::sync::Arc;

fn run_src(src: &str) -> String {
    init();
    let d = NebulaDic::from_text("call_depth.n", src);
    dic_run(&d, "main")
}

fn run_at_depth(src: &str, depth: usize) -> String {
    let _q = enter(Arc::new(Quota::new(0, 0, 0).with_max_depth(depth)));
    run_src(src)
}

const SELF_RECURSION: &str = "\n[f]main\n$f$\n\n[函数]f\n$f$\n";

#[test]
fn default_limit_applies() {
    let out = run_src(SELF_RECURSION);
    let expect = format!(
        "函数调用层级超过上限 {}",
        nebula::host::settings::MAX_CALL_DEPTH
    );
    assert!(out.contains(&expect), "默认上限未生效，输出={out:?}");
}

#[test]
fn host_quota_can_tighten_limit() {
    let out = run_at_depth(SELF_RECURSION, 16);
    assert!(
        out.contains("函数调用层级超过上限 16"),
        "宿主收紧上限未生效，输出={out:?}"
    );
}

#[test]
fn depth_error_is_structured_and_catchable() {
    let src = "\n[f]main\ntry=错:\n    $f$\n结束\n类型=%错.类型%\n码=%错.详情.诊断码%\n上限=%错.详情.上限%\n当前=%错.详情.当前%\n\n[函数]f\n$f$\n";
    let out = run_at_depth(src, 16);
    assert!(out.contains("类型=递归"), "错误类型不是递归：{out:?}");
    assert!(out.contains("码=NEB0055"), "缺少诊断码：{out:?}");
    assert!(out.contains("上限=16"), "缺少上限详情：{out:?}");
    assert!(out.contains("当前=16"), "缺少当前层级：{out:?}");
}

#[test]
fn executor_can_tighten_but_not_widen() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let tag = format!("__call_depth_{}", std::process::id());
    let child = dir.join(format!("{tag}.n"));
    std::fs::write(&child, "[f]main\n$f$\n\n[函数]f\n$f$\n").unwrap();
    let src = format!(
        "[f]main\ns:$创建执行 独立$\n$s.设置调用深度 8$\na:$s.执行文件 {} main$\nr:$s.设置调用深度 4096$\nb:$s.执行文件 {} main$\n$a.结果$\n---\n$b.结果$\n",
        child.to_string_lossy(),
        child.to_string_lossy()
    );
    let out = run_src(&src);
    let _ = std::fs::remove_file(&child);
    assert!(out.contains("超过上限 8"), "执行器未收紧到 8：{out:?}");
    let widened = format!("超过上限 {}", nebula::host::settings::MAX_CALL_DEPTH);
    assert!(out.contains(&widened), "执行器不应放宽宿主上限：{out:?}");
}
