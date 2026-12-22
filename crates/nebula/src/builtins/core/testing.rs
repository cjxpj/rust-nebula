//! `[测试]` 词条配套断言。失败时写入 `_测试失败_`，并返回 Err 让执行停止；
//! `dic_run_test` 用该变量判断通过/失败，避免与用户自己的 `%报错%` 混淆。

use crate::base::error::EngineError;
use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

fn fail(d: &mut DicInputs, msg: String) -> Result<Value, EngineError> {
    d.v.scope.set("测试失败原因", Value::Str(msg.clone()));
    Err(err(msg))
}

fn ok() -> Result<Value, EngineError> {
    Ok(Value::Str(String::new()))
}

pub fn register() {
    reg("断言", 4, false, |d| {
        let kind = d.inputs.string(1);
        match kind.as_str() {
            "相等" | "等于" => {
                let actual = d.inputs.string(2);
                let expected = d.inputs.string(3);
                let eq = crate::runtime::core::value::convert::json_structures_equal(&actual, &expected)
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
                let eq = crate::runtime::core::value::convert::json_structures_equal(&actual, &expected)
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
            "大于" | "小于" | "大于等于" | "小于等于" => {
                let a = d.inputs.float_checked(2).map_err(err)?;
                let b = d.inputs.float_checked(3).map_err(err)?;
                let pass = match kind.as_str() {
                    "大于" => a > b,
                    "小于" => a < b,
                    "大于等于" => a >= b,
                    _ => a <= b,
                };
                if pass {
                    ok()
                } else {
                    fail(d, format!("断言失败：{} 与 {} 不满足 {}", a, b, kind))
                }
            }
            "匹配" => {
                let text = d.inputs.string(2);
                let pattern = d.inputs.string(3);
                match regex::Regex::new(&pattern) {
                    Ok(re) if re.is_match(&text) => ok(),
                    Ok(_) => fail(d, format!("断言失败：「{}」不匹配正则「{}」", text, pattern)),
                    Err(e) => Err(err(format!("断言正则非法：{}", e))),
                }
            }
            _ => Err(err(format!(
                "未知断言类型：{}（支持 相等 / 不相等 / 为真 / 为假 / 包含 / 不包含 / 大于 / 小于 / 大于等于 / 小于等于 / 匹配）",
                kind
            ))),
        }
    });

    // 断言抛错 函数框：验证回调执行时产生错误（抛出 / 内置失败）。
    reg("断言抛错", 2, false, |d| {
        let Value::Func(f) = d.inputs.get(1).unwrap_or(&Value::Null) else {
            return Err(err("断言抛错 需要函数框参数（[函数] … 结束）"));
        };
        let expect = d.inputs.string(2);
        match crate::runtime::exec::interp::call_func_value(&d.dic, &d.v, f, Vec::new()) {
            Err(actual) => {
                if expect.is_empty() || actual.contains(&expect) {
                    ok()
                } else {
                    fail(
                        d,
                        format!("断言失败：期望错误含「{}」，实际「{}」", expect, actual),
                    )
                }
            }
            Ok(v) => fail(
                d,
                format!(
                    "断言失败：期望函数抛错，实际正常返回「{}」",
                    crate::runtime::core::value::convert::any_to_string(&v)
                ),
            ),
        }
    });

    // 断言报告：把一次断言结果累计到测试变量，供测试末尾输出覆盖率统计。
    // 断言报告 名称 通过(1/0) [详情]
    reg("断言报告", 3, false, assert_report);

    // 断言覆盖率：返回 {"总数":N,"通过":N,"失败":N,"覆盖率":百分比}。
    reg("断言覆盖率", 0, false, assert_coverage);
}

fn assert_report(d: &mut DicInputs) -> Result<Value, EngineError> {
    let mut report = report_items(d);
    report.push(Value::map(indexmap::IndexMap::from([
        ("名称".to_string(), Value::Str(d.inputs.string(1))),
        ("通过".to_string(), Value::Bool(d.inputs.bool(2))),
        ("详情".to_string(), Value::Str(d.inputs.string(3))),
    ])));
    let report = Value::list(report);
    d.v.scope.set("断言报告", report.clone());
    Ok(Value::Str(crate::runtime::core::value::convert::any_to_string(&report)))
}

fn assert_coverage(d: &mut DicInputs) -> Result<Value, EngineError> {
    let items = report_items(d);
    let total = items.len();
    let passed = items
        .iter()
        .filter(|v| {
            matches!(
                v,
                Value::Map(m) if m.get("通过").is_some_and(|x| crate::builtins::truthy(&x))
            )
        })
        .count();
    let rate = if total == 0 {
        0.0
    } else {
        (passed as f64 * 10000.0 / total as f64).round() / 100.0
    };
    Ok(Value::Str(
        serde_json::json!({
            "总数": total, "通过": passed, "失败": total - passed, "覆盖率": rate
        })
        .to_string(),
    ))
}

/// 读取已累计的断言报告。新写入的是结构化列表；旧版本存的是 JSON 文本，一并兼容。
fn report_items(d: &DicInputs) -> Vec<Value> {
    match d.v.scope.get("断言报告") {
        Some(Value::List(items)) => items.snapshot(),
        Some(Value::Str(s)) => match crate::runtime::core::value::convert::is_json_result(&s) {
            Some(Value::List(items)) => items.snapshot(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::Args;
    use crate::runtime::core::model::{BuildValue, SingleValue};
    use crate::runtime::core::value::DicVal;
    use std::sync::Arc;

    fn inputs(args: &[&str]) -> DicInputs {
        let mut list = vec!["f".to_string()];
        list.extend(args.iter().map(|s| s.to_string()));
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    #[test]
    fn report_accumulates_and_coverage_counts_passes() {
        let mut d = inputs(&["登录成功", "1"]);
        assert_report(&mut d).unwrap();
        let mut d2 = inputs(&["登录失败", "0", "密码错误"]);
        // 同一作用域才有累计效果：把上一轮的变量接过来。
        d2.v.scope = d.v.scope.clone();
        assert_report(&mut d2).unwrap();

        let cov = crate::runtime::core::value::convert::any_to_string(&assert_coverage(&mut d2).unwrap());
        let v: serde_json::Value = serde_json::from_str(&cov).unwrap();
        assert_eq!(v["总数"], 2);
        assert_eq!(v["通过"], 1);
        assert_eq!(v["失败"], 1);
        assert_eq!(v["覆盖率"], 50.0);
    }

    #[test]
    fn coverage_of_empty_report_is_zero() {
        let mut d = inputs(&[]);
        let cov = crate::runtime::core::value::convert::any_to_string(&assert_coverage(&mut d).unwrap());
        let v: serde_json::Value = serde_json::from_str(&cov).unwrap();
        assert_eq!(v["总数"], 0);
        assert_eq!(v["覆盖率"], 0.0);
    }
}
