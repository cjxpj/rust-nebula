use std::sync::Arc;

use nebula_engine::dic_run;
use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::runner::{dic_run_private, inject_func, NebulaDic};
use nebula_engine::value::Value;

fn echo_func(prefix: &'static str) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| Ok(Value::Str(format!("{}{}！", prefix, d.string(1)))))
}

#[test]
fn inject_func_is_callable_from_dic() {
    nebula_engine::init();
    let src = "\n[f]main\n$打招呼 世界$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    inject_func(&mut d, "打招呼", 1, false, echo_func("你好，")).unwrap();
    assert_eq!(dic_run(&d, "main"), "你好，世界！");
}

#[test]
fn inject_func_l_rule_enforced() {
    nebula_engine::init();
    let src = "\n[f]main\n$打招呼$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    inject_func(&mut d, "打招呼", 1, false, echo_func("你好，")).unwrap();
    assert_eq!(dic_run(&d, "main"), "你好，！");

    let src = "\n[f]main\n$打招呼 甲 乙$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    inject_func(&mut d, "打招呼", 1, false, echo_func("你好，")).unwrap();
    let out = dic_run(&d, "main");
    assert!(out.contains("参数数量错误(需要1，实际2)"), "got {:?}", out);
}

#[test]
fn inject_func_empty_l_skips_check() {
    nebula_engine::init();
    let src = "\n[f]main\n$打招呼$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    let f: NasFunc = Arc::new(|_d: &mut DicInputs| Ok(Value::Str("无参也放行".to_string())));
    inject_func(&mut d, "打招呼", 0, true, f).unwrap();
    assert_eq!(dic_run(&d, "main"), "无参也放行");
}

#[test]
fn dic_run_private_runs_internal_trigger() {
    nebula_engine::init();
    let src = "\n[内部]延迟\n迟到的消息\n";
    let d = NebulaDic::from_text("t.n", src);
    assert_eq!(dic_run_private(&d, "延迟"), "迟到的消息");
}

#[test]
fn dic_run_private_shares_globals_with_caller() {
    nebula_engine::init();
    let src = "\n[内部]读取\n值=%全局%\n";
    let d = NebulaDic::from_text("t.n", src);
    d.val.root().set("全局", Value::Str("来自G".to_string()));
    assert_eq!(dic_run_private(&d, "读取"), "值=来自G");
}

#[test]
fn inject_func_reports_error_when_shared() {
    nebula_engine::init();
    let mut d = NebulaDic::from_text("t.n", "\n[f]main\nok\n");
    let _shared = d.data.clone();
    let f: NasFunc = Arc::new(|_d: &mut DicInputs| Ok(Value::Str(String::new())));
    assert!(inject_func(&mut d, "x", 0, false, f).is_err());
}
