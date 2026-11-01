//! 积木工作区（Blockly JSON）与词库源码互转的内置函数。

use super::{err, reg};
use crate::value::Value;

/// Blockly 工作区 JSON（`workspaces.save` 产物）→ 格式化后的词库源码。
fn blocks_to_dic(text: &str) -> crate::error::Result<String> {
    let ir = crate::ir_blocks::blocks_to_ir(text.as_bytes())
        .map_err(|e| err(format!("积木转词库：{}", e.message)))?;
    Ok(crate::format::format_dic(&crate::ir::ir_to_nebula(&ir)))
}

/// 词库源码 → Blockly 工作区 JSON 文本。
fn dic_to_blocks(src: &str) -> String {
    let ir = crate::ir::nebula_to_ir(src);
    crate::ir_blocks::ir_to_blocks(&ir).to_string()
}

/// 读取词库文件（磁盘优先，缺失时回退内嵌库资源）。
fn read_dic_file(path: &str) -> crate::error::Result<String> {
    let bytes = std::fs::read(path)
        .or_else(|e| crate::imports::read_app_bytes(path).ok_or(e))
        .map_err(|e| err(format!("词库文件转积木：无法读取 {}：{}", path, e)))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn register() {
    reg("积木转词库", 1, false, |d| {
        let text = d.inputs.string(1);
        if text.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        Ok(Value::Str(blocks_to_dic(&text)?))
    });

    reg("词库转积木", 1, false, |d| {
        let src = d.inputs.string(1);
        if src.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        Ok(Value::Str(dic_to_blocks(&src)))
    });

    reg("词库文件转积木", 1, false, |d| {
        let path = d.inputs.string(1);
        if path.trim().is_empty() {
            return Ok(Value::Str(String::new()));
        }
        Ok(Value::Str(dic_to_blocks(&read_dic_file(&path)?)))
    });
}
