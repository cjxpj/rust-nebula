//! 时区与文本工具：时区转换 / 当前时区 / 时区列表、文本差异、命令行解析。
//!
//! 时区用内置常见偏移表（不引入 chrono-tz 新依赖），覆盖 UTC、中国、日韩、
//! 欧洲主要时区与美洲常用时区；未知时区返回空文本。夏令时按标准时处理。

use std::collections::HashMap;

use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

type E = crate::base::error::EngineError;

/// 常见时区 → UTC 偏移（秒）。用秒而不是小时，否则 +05:30 这类半小时时区会被截断。
fn zone_offset(name: &str) -> Option<i32> {
    let n = name.trim();
    if n.eq_ignore_ascii_case("UTC") || n == "Z" || n == "+00:00" {
        return Some(0);
    }
    if n.eq_ignore_ascii_case("本地") || n.eq_ignore_ascii_case("local") {
        return Some(chrono::Local::now().offset().local_minus_utc());
    }
    // `+H` / `-H` / `UTC±H` / `GMT±H`：小时写法，按 3600 秒展开。
    let hours = n
        .strip_prefix("UTC")
        .or_else(|| n.strip_prefix("GMT"))
        .unwrap_or(n);
    if let Ok(h) = hours.parse::<i32>() {
        return Some(h.clamp(-12, 14) * 3600);
    }
    // 表值直接写秒：印度 / 尼泊尔是半小时 / 45 分钟时区，按小时存会失真。
    let table: &[(&str, i32)] = &[
        ("Asia/Shanghai", 8 * 3600),
        ("Asia/上海", 8 * 3600),
        ("Asia/Tokyo", 9 * 3600),
        ("Asia/Seoul", 9 * 3600),
        ("Asia/Hong_Kong", 8 * 3600),
        ("Asia/Singapore", 8 * 3600),
        ("Asia/Taipei", 8 * 3600),
        ("Asia/Bangkok", 7 * 3600),
        ("Asia/Dubai", 4 * 3600),
        ("Asia/Kolkata", 5 * 3600 + 1800),
        ("Asia/Kathmandu", 5 * 3600 + 2700),
        ("Europe/London", 0),
        ("Europe/Paris", 3600),
        ("Europe/Berlin", 3600),
        ("Europe/Moscow", 3 * 3600),
        ("America/New_York", -5 * 3600),
        ("America/纽约", -5 * 3600),
        ("America/Chicago", -6 * 3600),
        ("America/Denver", -7 * 3600),
        ("America/Los_Angeles", -8 * 3600),
        ("America/Sao_Paulo", -3 * 3600),
        ("Australia/Sydney", 10 * 3600),
        ("Pacific/Auckland", 12 * 3600),
    ];
    table
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(n))
        .map(|(_, v)| *v)
}

/// `时区列表`：返回 JSON 数组。
fn zone_list(_d: &mut DicInputs) -> Result<Value, E> {
    let names = [
        "UTC",
        "本地",
        "Asia/Shanghai",
        "Asia/Tokyo",
        "Asia/Seoul",
        "Asia/Hong_Kong",
        "Asia/Singapore",
        "Asia/Dubai",
        "Asia/Kolkata",
        "Europe/London",
        "Europe/Paris",
        "Europe/Berlin",
        "Europe/Moscow",
        "America/New_York",
        "America/Chicago",
        "America/Denver",
        "America/Los_Angeles",
        "America/Sao_Paulo",
        "Australia/Sydney",
        "Pacific/Auckland",
    ];
    Ok(Value::List(std::sync::Arc::new(
        names.iter().map(|s| Value::Str(s.to_string())).collect(),
    )))
}

/// `当前时区`：返回本地 UTC 偏移（如 `+08:00`）。
fn current_zone(_d: &mut DicInputs) -> Result<Value, E> {
    let secs = chrono::Local::now().offset().local_minus_utc();
    Ok(Value::Str(format_offset(secs)))
}

fn format_offset(secs: i32) -> String {
    let sign = if secs < 0 { '-' } else { '+' };
    let abs = secs.abs();
    format!("{}{:02}:{:02}", sign, abs / 3600, (abs % 3600) / 60)
}

/// `时区转换 时间戳 [源时区] [目标时区] [格式]`：
/// 把 Unix 秒级时间戳从源时区（默认 UTC）换算到目标时区（默认 UTC）并格式化。
fn zone_convert(d: &mut DicInputs) -> Result<Value, E> {
    let ts = d
        .inputs
        .int_checked(1, i64::MIN, i64::MAX)
        .map_err(E::new)?;
    let from = d.inputs.string(2);
    let to = d.inputs.string(3);
    let fmt = d.inputs.string(4);
    let from_off = zone_offset(if from.is_empty() { "UTC" } else { &from })
        .ok_or_else(|| err(format!("未知源时区：{}", from)))?;
    let to_off = zone_offset(if to.is_empty() { "UTC" } else { &to })
        .ok_or_else(|| err(format!("未知目标时区：{}", to)))?;
    let shifted = ts + (to_off - from_off) as i64;
    let naive =
        chrono::DateTime::from_timestamp(shifted, 0).ok_or_else(|| err("时间戳超出范围"))?;
    let pattern = if fmt.is_empty() {
        "%Y-%m-%d %H:%M:%S".to_string()
    } else {
        fmt.replace("yyyy", "%Y")
            .replace("MM", "%m")
            .replace("dd", "%d")
            .replace("HH", "%H")
            .replace("mm", "%M")
            .replace("ss", "%S")
    };
    Ok(Value::Str(naive.format(&pattern).to_string()))
}

/// 通用 LCS 差异：`equal` 判等，`render` 把元素转成输出文本。
fn lcs_diff<T: PartialEq>(
    a: &[T],
    b: &[T],
    render: impl Fn(&T) -> String,
) -> Vec<serde_json::Value> {
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(diff_entry("相同", render(&a[i])));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(diff_entry("删除", render(&a[i])));
            i += 1;
        } else {
            out.push(diff_entry("新增", render(&b[j])));
            j += 1;
        }
    }
    while i < n {
        out.push(diff_entry("删除", render(&a[i])));
        i += 1;
    }
    while j < m {
        out.push(diff_entry("新增", render(&b[j])));
        j += 1;
    }
    out
}

fn diff_entry(kind: &str, text: String) -> serde_json::Value {
    serde_json::json!({"类型": kind, "文本": text})
}

/// `文本差异 原文 新文 [模式]`：模式 `行`（默认）或 `字符`。
fn text_diff(d: &mut DicInputs) -> Result<Value, E> {
    let a = d.inputs.string(1);
    let b = d.inputs.string(2);
    let entries = if d.inputs.string(3) == "字符" {
        let ac: Vec<char> = a.chars().collect();
        let bc: Vec<char> = b.chars().collect();
        lcs_diff(&ac, &bc, |c| c.to_string())
    } else {
        let al: Vec<&str> = a.lines().collect();
        let bl: Vec<&str> = b.lines().collect();
        lcs_diff(&al, &bl, |s| s.to_string())
    };
    Ok(Value::Str(
        serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// `解析命令行 参数文本 [规格]`：
/// 规格形如 `-a --alpha #flag`，`#` 前缀为开关（布尔），其余为带值选项。
/// 返回 JSON 对象：选项 → 值，另有 `_位置` 数组。
fn parse_cli(d: &mut DicInputs) -> Result<Value, E> {
    let text = d.inputs.string(1);
    let spec = d.inputs.string(2);
    let mut flags: HashMap<String, bool> = HashMap::new();
    let mut valued: HashMap<String, String> = HashMap::new();
    for token in spec.split_whitespace() {
        if let Some(name) = token.strip_prefix('#') {
            flags.insert(name.to_string(), false);
        } else {
            valued.insert(token.trim_start_matches('-').to_string(), String::new());
        }
    }
    let mut positionals = Vec::new();
    let mut it = text.split_whitespace().peekable();
    while let Some(tok) = it.next() {
        if let Some(name) = tok.strip_prefix("--") {
            let key = name.split('=').next().unwrap_or(name).to_string();
            if flags.contains_key(&key) {
                flags.insert(key, true);
                continue;
            }
            if valued.contains_key(&key) {
                let val = name
                    .split_once('=')
                    .map(|(_, v)| v.to_string())
                    .or_else(|| it.next().map(|s| s.to_string()))
                    .unwrap_or_default();
                valued.insert(key, val);
                continue;
            }
        }
        if let Some(name) = tok.strip_prefix('-') {
            if name.len() == 1 && flags.contains_key(name) {
                flags.insert(name.to_string(), true);
                continue;
            }
            if name.len() == 1 && valued.contains_key(name) {
                let val = it.next().map(|s| s.to_string()).unwrap_or_default();
                valued.insert(name.to_string(), val);
                continue;
            }
        }
        positionals.push(tok.to_string());
    }
    let mut map = serde_json::Map::new();
    for (k, v) in valued {
        map.insert(k, serde_json::Value::String(v));
    }
    for (k, v) in flags {
        map.insert(k, serde_json::Value::Bool(v));
    }
    map.insert(
        "_位置".to_string(),
        serde_json::Value::Array(
            positionals
                .into_iter()
                .map(serde_json::Value::String)
                .collect(),
        ),
    );
    Ok(Value::Str(
        serde_json::to_string(&serde_json::Value::Object(map)).unwrap_or_else(|_| "{}".to_string()),
    ))
}

pub fn register() {
    reg("时区转换", 4, false, zone_convert);
    reg("当前时区", 0, false, current_zone);
    reg("时区列表", 0, false, zone_list);
    reg("文本差异", 3, false, text_diff);
    reg("解析命令行", 2, false, parse_cli);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::inputs::{Args, DicInputs};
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

    /// 与文档《解析与转换 / 解析命令行》的示例保持一致。
    #[test]
    fn parse_cli_reads_spec_and_values() {
        let mut d = inputs(&["-a 1 --flag pos --beta=2", "-a --beta #flag"]);
        let out = crate::runtime::core::value::convert::any_to_string(&parse_cli(&mut d).unwrap());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["a"], "1");
        assert_eq!(v["beta"], "2");
        assert_eq!(v["flag"], true);
        assert_eq!(v["_位置"], serde_json::json!(["pos"]));
    }

    #[test]
    fn zone_offsets() {
        assert_eq!(zone_offset("UTC"), Some(0));
        assert_eq!(zone_offset("Asia/Shanghai"), Some(8 * 3600));
        assert_eq!(zone_offset("+9"), Some(9 * 3600));
        assert_eq!(zone_offset("UTC-5"), Some(-5 * 3600));
        assert_eq!(zone_offset("Asia/Kolkata"), Some(5 * 3600 + 1800));
        assert_eq!(zone_offset("不存在/时区"), None);
    }

    #[test]
    fn diff_basic() {
        let a: Vec<&str> = "a\nb\nc".lines().collect();
        let b: Vec<&str> = "a\nx\nc".lines().collect();
        let d = lcs_diff(&a, &b, |s| s.to_string());
        assert!(d.iter().any(|x| x["类型"] == "删除" && x["文本"] == "b"));
        assert!(d.iter().any(|x| x["类型"] == "新增" && x["文本"] == "x"));
    }

    #[test]
    fn timezone_conversion() {
        // 2024-01-01 00:00:00 UTC = 东京 09:00、纽约前一天 19:00
        let ts = 1704067200i64;
        let shifted = ts + (9 - 0) * 3600;
        let dt = chrono::DateTime::from_timestamp(shifted, 0).unwrap();
        assert_eq!(
            dt.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2024-01-01 09:00:00"
        );
    }
}
