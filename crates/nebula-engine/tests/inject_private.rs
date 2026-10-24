//! 「注入原生函数 + `[内部]` 私有运行」链路回归。
//!
//! 覆盖引擎公有 API：
//!   - `runner::inject_func`：按最多参数个数注入原生函数，`$函数名 参数$` 可调用；
//!   - `runner::dic_run_private`：以私有变量表执行 `[内部]触发词`。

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
    // 最多参数个数=1：无参调用不再报错（不足上限放行，缺失参数按空串处理）。
    let src = "\n[f]main\n$打招呼$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    inject_func(&mut d, "打招呼", 1, false, echo_func("你好，")).unwrap();
    assert_eq!(dic_run(&d, "main"), "你好，！");

    // 超出上限（2 > 1）仍报「参数数量错误」。
    let src = "\n[f]main\n$打招呼 甲 乙$\n";
    let mut d = NebulaDic::from_text("t.n", src);
    inject_func(&mut d, "打招呼", 1, false, echo_func("你好，")).unwrap();
    let out = dic_run(&d, "main");
    assert!(out.contains("参数数量错误(需要1，实际2)"), "got {:?}", out);
}

#[test]
fn inject_func_empty_l_skips_check() {
    nebula_engine::init();
    // unlimited=true：不校验参数个数（保持旧注入行为）。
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
    // 私有运行挂到同一实例根：`[内部]` 里能读到调用前写入的变量。
    let src = "\n[内部]读取\n值=%全局%\n";
    let d = NebulaDic::from_text("t.n", src);
    d.val.root().set("全局", Value::Str("来自G".to_string()));
    assert_eq!(dic_run_private(&d, "读取"), "值=来自G");
}

#[test]
fn inject_func_reports_error_when_shared() {
    nebula_engine::init();
    let mut d = NebulaDic::from_text("t.n", "\n[f]main\nok\n");
    // 克隆出第二份句柄：`Arc::get_mut` 返回 None，无法原地注入 → Err（而非 panic）。
    let _shared = d.data.clone();
    let f: NasFunc = Arc::new(|_d: &mut DicInputs| Ok(Value::Str(String::new())));
    assert!(inject_func(&mut d, "x", 0, false, f).is_err());
}
