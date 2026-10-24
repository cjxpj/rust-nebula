//! 积木 → 词库文本：函数头部的参数规则生成 `[函数]名(参数)` / `[函数:类]名(参数)`，且产物可编译运行。
//! 覆盖 `ir_blocks::blocks_to_ir` → `ir::ir_to_nebula` → 引擎执行这条链路。

use nebula_engine::ir::ir_to_nebula;
use nebula_engine::ir_blocks::blocks_to_ir;
use nebula_engine::{dic_run, init, NebulaDic};

/// Blockly 工作区状态（`workspaces.save` 产物）→ 词库源码文本。
fn gen(blocks_json: &str) -> String {
    let ir = blocks_to_ir(blocks_json.as_bytes()).expect("blocks_to_ir 应成功");
    ir_to_nebula(&ir)
}

#[test]
fn func_header_uses_paren_params() {
    // 普通函数：`[函数]问候(参数1,参数2)`
    let code = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_func","fields":{"NAME":"问候","RULE":"2"}}
        ]}}"#);
    assert!(code.contains("[函数]问候(参数1,参数2)"), "got {code:?}");

    // 类方法：`[函数:玩家]new(参数1)`
    let code2 = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_class_func","fields":{"CLASS":"玩家","NAME":"new","RULE":"1"}}
        ]}}"#);
    assert!(code2.contains("[函数:玩家]new(参数1)"), "got {code2:?}");

    // 公开函数：`[公开函数]问候(参数1,参数2)`
    let code3 = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_public_func","fields":{"NAME":"问候","RULE":"2"}}
        ]}}"#);
    assert!(code3.contains("[公开函数]问候(参数1,参数2)"), "got {code3:?}");
}

#[test]
fn generated_code_compiles_and_runs() {
    init();
    let code = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_func","fields":{"NAME":"问候","RULE":"2"},
             "next":{"block":{"type":"nbc_raw","fields":{"RAW":"你好%参数1%"}}}}
        ]}}"#);
    assert!(code.contains("[函数]问候(参数1,参数2)"), "got {code:?}");

    // 产物 + 调用它的正文 → 编译并执行（实参 1 个，规则上限 2，不足上限补空串）。
    let src = format!("\n{}\n\n[f]main\n$问候 甲$\n", code);
    let d = NebulaDic::from_text("t.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好甲");
}
