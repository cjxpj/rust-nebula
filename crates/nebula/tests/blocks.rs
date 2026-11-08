//! 积木工作区互转内置函数（积木转词库 / 词库转积木 / 词库文件转积木）。

use std::sync::Arc;

use nebula::inputs::{Args, DicInputs};
use nebula::model::{BuildValue, SingleValue};
use nebula::value::DicVal;
use nebula::{funcs, Value};

fn s(x: &str) -> Value {
    Value::Str(x.to_string())
}

fn inputs(list: Vec<Value>) -> DicInputs {
    DicInputs::new(
        Arc::new(BuildValue::new()),
        DicVal::new(),
        Args { list },
        Arc::new(SingleValue::new()),
    )
}

/// 调用一个内置函数：list[0] 是函数名占位，其余是实参。
fn call(name: &str, args: &[&str]) -> nebula::error::Result<Value> {
    nebula::init();
    let f = funcs::get_func(name).unwrap_or_else(|| panic!("缺少内置函数 {name}"));
    let mut list = vec![s(name)];
    list.extend(args.iter().map(|a| s(a)));
    let mut d = inputs(list);
    (f.func)(&mut d)
}

fn call_str(name: &str, args: &[&str]) -> String {
    match call(name, args).unwrap_or_else(|e| panic!("{name} 失败：{}", e.message)) {
        Value::Str(x) => x,
        _ => panic!("{name} 应返回字符串"),
    }
}

#[test]
fn dic_to_blocks_contains_block_types() {
    let src = "[f]main\n如果:1==1\n    你好\n结束\n";
    let json = call_str("词库转积木", &[src]);
    assert!(json.contains("nbc_if"), "缺少判断块：{json}");
    assert!(json.contains("1==1"), "缺少条件文本：{json}");
}

#[test]
fn blocks_to_dic_roundtrip() {
    let src = "[f]main\n如果:1==1\n    你好\n结束\n";
    let json = call_str("词库转积木", &[src]);
    let code = call_str("积木转词库", &[&json]);
    assert!(code.contains("如果:1==1"), "判断块未还原：{code}");
    assert!(code.contains("你好"), "块内正文未还原：{code}");
}

#[test]
fn invalid_blocks_json_is_error() {
    let e = call("积木转词库", &["不是 JSON"]).unwrap_err();
    assert!(e.message.contains("积木转词库"), "错误信息应带前缀：{}", e.message);
}

#[test]
fn empty_input_returns_empty() {
    assert_eq!(call_str("词库转积木", &["  "]), "");
    assert_eq!(call_str("积木转词库", &[""]), "");
}

fn run(src: &str, trigger: &str) -> String {
    nebula::init();
    let d = nebula::NebulaDic::from_text("t.n", src);
    nebula::dic_run(&d, trigger)
}

#[test]
fn if_elif_else_roundtrip_runs() {
    let src = "\n[f]main\nx:2\n如果:%x%==1\n    一\n否则如果:%x%==2\n    二\n否则\n    三\n结束\n尾部\n";
    let json = call_str("词库转积木", &[src]);
    assert!(json.contains("nbc_if"), "缺少判断块：{json}");
    assert!(json.contains("elifCount\":1"), "缺少否则如果分支：{json}");
    let code = call_str("积木转词库", &[&json]);
    assert!(
        code.contains("否则如果:%x%==2"),
        "否则如果未还原：{code}"
    );
    assert_eq!(run(&code, "main"), "二尾部");
}

#[test]
fn else_without_colon_runs() {
    let src = "\n[f]main\nx:1\n如果:%x%==2\n    甲\n否则\n    乙\n结束\n尾部\n";
    assert_eq!(run(src, "main"), "乙尾部");
}

#[test]
fn nested_if_roundtrip_runs() {
    let src = "\n[f]main\nx:2\n如果:%x%==2\n    外\n    如果:%x%==2\n        内\n    否则\n        内否\n    结束\n否则\n    外否\n结束\n尾\n";
    let json = call_str("词库转积木", &[src]);
    let code = call_str("积木转词库", &[&json]);
    assert_eq!(run(&code, "main"), "外内尾");
    assert!(code.contains("如果:%x%==2"), "{code}");
    assert!(code.contains("否则"), "{code}");
}

#[test]
fn match_and_loop_roundtrip_runs() {
    let src = "\n[f]main\nx:2\n匹配:%x%\n    如果:1\n        一\n    如果:2\n        二\n    否则\n        其他\n结束\n循环:i=2\n    第%i%\n结束\n";
    let json = call_str("词库转积木", &[src]);
    assert!(json.contains("nbc_match"), "缺少匹配块：{json}");
    assert!(json.contains("nbc_loop_count"), "缺少循环块：{json}");
    let code = call_str("积木转词库", &[&json]);
    let dbg = nebula::NebulaDic::from_text("t.n", &code);
    println!("TRIGGERS={:?}", dbg.data.dic.iter().map(|d| d.trigger.clone()).collect::<Vec<_>>());
    println!("FUNCS={:?}", dbg.data.dic_funcs.keys().cloned().collect::<Vec<_>>());
    println!("RUN={:?}", nebula::dic_run(&dbg, "main"));
    assert_eq!(run(&code, "main"), "二第0第1");
}
