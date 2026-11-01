use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use nebula::runner::{check_dic, check_dic_strict, dic_run};
use nebula::{init, NebulaDic};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "nebula_strict_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build(src: &str) -> NebulaDic {
    init();
    NebulaDic::from_text("strict.n", src)
}

/// 严格检测把未定义变量 / 未知函数从警告提升为错误。
#[test]
fn strict_check_promotes_silent_warnings() {
    init();
    let src = "\n[f]main\n%从未定义%\n$从未定义函数 1$\n";
    let normal = check_dic("t.n", src).unwrap();
    assert!(
        normal
            .iter()
            .any(|w| w.code == "NEB0015" && w.level == "warning"),
        "普通检测应保留 warning：{:?}",
        normal
    );
    let strict = check_dic_strict("t.n", src).unwrap();
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0015" && w.level == "error"),
        "严格检测应把未定义变量提升为 error：{:?}",
        strict
    );
    assert!(
        strict
            .iter()
            .any(|w| w.code == "NEB0016" && w.level == "error"),
        "严格检测应把未知函数提升为 error：{:?}",
        strict
    );
}

/// 严格模式下隐式赋值停在块内，不漂到函数帧。
#[test]
fn strict_implicit_assignment_stays_in_block() {
    init();
    let let_src = "\n[f]main\n如果:1\n    let x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(let_src), "main"), "%x%", "let 应受块级作用域限制");
    let src = "\n[f]main\n如果:1\n    x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(src), "main"), "1");
    let out = nebula::strict::with_thread_enabled(true, || dic_run(&build(src), "main"));
    assert_eq!(out, "%x%", "严格模式下块内隐式变量不应泄漏到块外");

    // 循环体同理：严格模式下不能因为循环快路径而丢掉块作用域。
    let loop_src = "\n[f]main\n循环:i=3\n    x:1\n结束\n%x%\n";
    assert_eq!(dic_run(&build(loop_src), "main"), "1");
    let out = nebula::strict::with_thread_enabled(true, || dic_run(&build(loop_src), "main"));
    assert_eq!(out, "%x%", "严格模式下循环体内的隐式变量不应泄漏到循环外");
}

/// 严格模式禁止引入方通过裸名写入库模块变量。
#[test]
fn strict_blocks_cross_library_bare_name_write() {
    let _g = serial();
    init();
    let base = temp_dir("write");
    let app = base.join("data");
    let lib = base.join("pkg").join("cjxpj").join("严格计数");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("main.n"),
        "\n[f]初始化\n计数:0\n\n[公开函数]取值\n%计数%\n",
    )
    .unwrap();
    nebula::layout::set_app_dir(&app.to_string_lossy());
    nebula::layout::set_program_dir(&base.to_string_lossy());

    let importer = NebulaDic::from_text(
        "imp.n",
        "$引入 cjxpj/严格计数$\n\n[f]main\n计数:99\n",
    );
    let out = nebula::strict::with_thread_enabled(true, || dic_run(&importer, "main"));
    assert!(out.contains("严格模式"), "应报跨库写入错误：{:?}", out);
    assert!(out.contains("计数"), "错误应指出变量名：{:?}", out);

    let reader = NebulaDic::from_text(
        "read.n",
        "$引入 cjxpj/严格计数$\n\n[f]main\n$取值$\n",
    );
    assert_eq!(dic_run(&reader, "main"), "0", "严格模式不应修改库模块状态");
}

/// 严格模式的运行期错误附带调用栈。
#[test]
fn strict_error_includes_call_stack() {
    init();
    let src = "\n[函数]内层\n$报错 出错$\n\n[函数]外层\n$内层$\n\n[f]main\n$外层$\n";
    let out = nebula::strict::with_thread_enabled(true, || dic_run(&build(src), "main"));
    assert!(out.contains("调用栈："), "应输出调用栈：{:?}", out);
    assert!(out.contains("内层"), "调用栈应包含内层函数：{:?}", out);
}
