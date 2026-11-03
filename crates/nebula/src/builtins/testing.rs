//! `[测试]` 词条配套断言。失败时写入 `_测试失败_`，并返回 Err 让执行停止；
//! `dic_run_test` 用该变量判断通过/失败，避免与用户自己的 `%报错%` 混淆。

use crate::builtins::{err, reg};
use crate::inputs::DicInputs;
use crate::value::Value;

fn fail(d: &mut DicInputs, msg: String) -> Result<Value, crate::error::EngineError> {
    d.v.scope.set("测试失败原因", Value::Str(msg.clone()));
    Err(err(msg))
}

fn ok() -> Result<Value, crate::error::EngineError> {
    Ok(Value::Str(String::new()))
}

pub fn register() {
    reg("断言", 4, false, |d| {
        let kind = d.inputs.string(1);
        match kind.as_str() {
            "相等" | "等于" => {
                let actual = d.inputs.string(2);
                let expected = d.inputs.string(3);
                let eq = crate::util::json_structures_equal(&actual, &expected)
                    .unwrap_or_else(|| actual == expected);
                if eq {
                    ok()
                } else {
                    fail(
                        d,
                        format!("断言失败：期望「{}」，实际「{}」", expected, actual),
                    )
                }
            }
            "不相等" | "不等于" => {
                let actual = d.inputs.string(2);
                let expected = d.inputs.string(3);
                let eq = crate::util::json_structures_equal(&actual, &expected)
                    .unwrap_or_else(|| actual == expected);
                if !eq {
                    ok()
                } else {
                    fail(d, format!("断言失败：期望不等于「{}」", expected))
                }
            }
            "为真" => {
                if d.inputs.bool(2) {
                    ok()
                } else {
                    fail(
                        d,
                        format!("断言失败：期望为真，实际「{}」", d.inputs.string(2)),
                    )
                }
            }
            "为假" => {
                if !d.inputs.bool(2) {
                    ok()
                } else {
                    fail(
                        d,
                        format!("断言失败：期望为假，实际「{}」", d.inputs.string(2)),
                    )
                }
            }
            "包含" => {
                let text = d.inputs.string(2);
                let sub = d.inputs.string(3);
                if text.contains(&sub) {
                    ok()
                } else {
                    fail(d, format!("断言失败：「{}」不包含「{}」", text, sub))
                }
            }
            "不包含" => {
                let text = d.inputs.string(2);
                let sub = d.inputs.string(3);
                if !text.contains(&sub) {
                    ok()
                } else {
                    fail(d, format!("断言失败：「{}」不应包含「{}」", text, sub))
                }
            }
            _ => Err(err(format!(
                "未知断言类型：{}（支持 相等 / 不相等 / 为真 / 为假 / 包含 / 不包含）",
                kind
            ))),
        }
    });
}
