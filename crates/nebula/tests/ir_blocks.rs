use nebula::ir::ir_to_nebula;
use nebula::ir_blocks::blocks_to_ir;
use nebula::{dic_run, init, NebulaDic};

/// Blockly 工作区状态（workspaces.save 产物）→ 词库源码文本。
fn gen(blocks_json: &str) -> String {
    let ir = blocks_to_ir(blocks_json.as_bytes()).expect("blocks_to_ir 应成功");
    ir_to_nebula(&ir)
}

#[test]
fn func_header_uses_paren_params() {
    let code = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_func","fields":{"NAME":"问候","RULE":"2"}}
        ]}}"#);
    assert!(code.contains("[函数]问候(参数1,参数2)"), "got {code:?}");

    let code2 = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_class_func","fields":{"CLASS":"玩家","NAME":"new","RULE":"1"}}
        ]}}"#);
    assert!(code2.contains("[函数:玩家]new(参数1)"), "got {code2:?}");

    let code3 = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_public_func","fields":{"NAME":"问候","RULE":"2"}}
        ]}}"#);
    assert!(
        code3.contains("[公开函数]问候(参数1,参数2)"),
        "got {code3:?}"
    );
}

#[test]
fn generated_code_compiles_and_runs() {
    init();
    let code = gen(r#"{"blocks":{"languageVersion":0,"blocks":[
            {"type":"nbc_trigger_func","fields":{"NAME":"问候","RULE":"2"},
             "next":{"block":{"type":"nbc_raw","fields":{"RAW":"你好%参数1%"}}}}
        ]}}"#);
    assert!(code.contains("[函数]问候(参数1,参数2)"), "got {code:?}");

    let src = format!("\n{}\n\n[f]main\n$问候 甲$\n", code);
    let d = NebulaDic::from_text("t.n", &src);
    assert_eq!(dic_run(&d, "main"), "你好甲");
}
