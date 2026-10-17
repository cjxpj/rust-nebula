//! 时间类内置函数。

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};

use super::reg;
use crate::error::Result;
use crate::inputs::DicInputs;
use crate::value::Value;

pub fn register() {
    // 当前时间戳：当前 UNIX 秒级时间戳。
    reg("当前时间戳", 0, false, |_d| {
        Ok(Value::Str(Local::now().timestamp().to_string()))
    });
    // 时间戳转时间 <时间戳> [格式]
    reg("时间戳转时间", 2, false, timestamp_to_time);
    // 时间转时间戳 <时间字符串> [格式]
    reg("时间转时间戳", 2, false, time_to_timestamp);
    // 时间间隔 <时间>
    reg("时间间隔", 1, false, time_since);
}

/// 时间戳转时间：`时间.Unix(ts).Format(layout)`，默认 `yyyy-MM-dd HH:mm:ss`。
fn timestamp_to_time(d: &mut DicInputs) -> Result<Value> {
    let ts: i64 = d.inputs.string(1).trim().parse().unwrap_or(0);
    let layout = if d.inputs.len() == 2 {
        d.inputs.string(2)
    } else {
        "yyyy-MM-dd HH:mm:ss".to_string()
    };
    let dt = Local
        .timestamp_opt(ts, 0)
        .single()
        .unwrap_or_else(|| Local.timestamp_opt(0, 0).unwrap());
    Ok(Value::Str(format_layout(&dt, &layout)))
}

/// 时间转时间戳：给定格式或自动识别时间字符串，返回秒级时间戳。
fn time_to_timestamp(d: &mut DicInputs) -> Result<Value> {
    let raw = normalize_time_str(&d.inputs.string(1));
    let parsed = if d.inputs.len() == 2 {
        let fmt = layout_to_chrono(&d.inputs.string(2));
        parse_with_format(&fmt, &raw)
    } else {
        parse_auto(&raw)
    };
    match parsed {
        Some(ts) => Ok(Value::Int(ts)),
        None => Err(super::err("时间格式解析失败：无法自动识别时间格式")),
    }
}

/// 时间间隔：`time.Since(t).String()`。入参必须是时间值。
fn time_since(d: &mut DicInputs) -> Result<Value> {
    match d.inputs.get(1) {
        Some(Value::Time(t)) => {
            let now = Local::now();
            let secs = now.timestamp() - t.timestamp();
            let sub = now.timestamp_subsec_nanos() as i128 - t.timestamp_subsec_nanos() as i128;
            let nanos = secs as i128 * 1_000_000_000 + sub;
            Ok(Value::Str(go_duration_string(nanos)))
        }
        _ => Err(super::err("传入参数要为时间")),
    }
}

// ===================== 布局处理 =====================

/// 依次尝试匹配 `时间格式` 中的自定义记号。
const LAYOUT_TOKENS: [&str; 9] = ["Monday", "yyyy", "Mon", "MM", "dd", "hh", "HH", "mm", "ss"];

fn match_token(rest: &str) -> Option<&'static str> {
    LAYOUT_TOKENS.iter().copied().find(|t| rest.starts_with(t))
}

/// 按 `yyyy/MM/dd/HH/mm/ss/Mon/Monday` 记号格式化时间（本地时区）。
fn format_layout(dt: &DateTime<Local>, layout: &str) -> String {
    let mut out = String::with_capacity(layout.len());
    let mut i = 0usize;
    while i < layout.len() {
        let rest = &layout[i..];
        if let Some(tok) = match_token(rest) {
            match tok {
                "yyyy" => out.push_str(&format!("{:04}", dt.year())),
                "MM" => out.push_str(&format!("{:02}", dt.month())),
                "dd" => out.push_str(&format!("{:02}", dt.day())),
                "hh" => {
                    let h = dt.hour() % 12;
                    out.push_str(&format!("{:02}", if h == 0 { 12 } else { h }));
                }
                "HH" => out.push_str(&format!("{:02}", dt.hour())),
                "mm" => out.push_str(&format!("{:02}", dt.minute())),
                "ss" => out.push_str(&format!("{:02}", dt.second())),
                "Mon" => out.push_str(&dt.format("%a").to_string()),
                "Monday" => out.push_str(&dt.format("%A").to_string()),
                _ => out.push_str(tok),
            }
            i += tok.len();
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 把自定义布局转换为 chrono 格式串（解析用）。
fn layout_to_chrono(layout: &str) -> String {
    let mut out = String::with_capacity(layout.len());
    let mut i = 0usize;
    while i < layout.len() {
        let rest = &layout[i..];
        if let Some(tok) = match_token(rest) {
            out.push_str(match tok {
                "yyyy" => "%Y",
                "MM" => "%m",
                "dd" => "%d",
                "hh" => "%I",
                "HH" => "%H",
                "mm" => "%M",
                "ss" => "%S",
                "Mon" => "%a",
                "Monday" => "%A",
                _ => tok,
            });
            i += tok.len();
            continue;
        }
        let ch = rest.chars().next().unwrap();
        if ch == '%' {
            out.push_str("%%");
        } else {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out
}

/// 将各种 Unicode 连字符/破折号统一替换为 ASCII 连字符。
fn normalize_time_str(s: &str) -> String {
    const DASHES: [char; 10] = [
        '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
        '\u{FF0D}', '\u{FE58}', '\u{FE63}',
    ];
    if s.chars().any(|c| DASHES.contains(&c)) {
        s.chars()
            .map(|c| if DASHES.contains(&c) { '-' } else { c })
            .collect()
    } else {
        s.to_string()
    }
}

/// 自动识别常见时间格式。
fn parse_auto(s: &str) -> Option<i64> {
    let layouts = [
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%Y%m%d",
        "%Y-%m-%dT%H:%M:%S",
    ];
    for l in layouts {
        if let Some(ts) = parse_with_format(l, s) {
            return Some(ts);
        }
    }
    // RFC3339（含时区）
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp())
}

/// 按给定格式解析，返回秒级时间戳（无时区信息时按 UTC）。
fn parse_with_format(fmt: &str, s: &str) -> Option<i64> {
    if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
        return Some(dt.and_utc().timestamp());
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
        return d.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc().timestamp());
    }
    if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
        return Some(dt.timestamp());
    }
    None
}

// ===================== 时长字符串化实现 =====================

fn fmt_frac(u: u128, prec: u32) -> (u128, String) {
    let pow = 10u128.pow(prec);
    let ip = u / pow;
    let frac = u % pow;
    if frac == 0 {
        return (ip, String::new());
    }
    let mut s = format!("{:0width$}", frac, width = prec as usize);
    while s.ends_with('0') {
        s.pop();
    }
    (ip, format!(".{}", s))
}

fn go_duration_string(d: i128) -> String {
    const SECOND: u128 = 1_000_000_000;
    const MILLI: u128 = 1_000_000;
    const MICRO: u128 = 1_000;

    let neg = d < 0;
    let u = d.unsigned_abs();

    let mut out;
    if u < SECOND {
        if u == 0 {
            return "0s".to_string();
        }
        let (unit, prec): (&str, u32) = if u < MICRO {
            ("ns", 0)
        } else if u < MILLI {
            ("µs", 3)
        } else {
            ("ms", 6)
        };
        let (ip, frac) = fmt_frac(u, prec);
        out = format!("{}{}{}", ip, frac, unit);
    } else {
        let (ip_sec, frac) = fmt_frac(u, 9);
        let sec = ip_sec % 60;
        let mut rem = ip_sec / 60;
        out = format!("{}{}s", sec, frac);
        if rem > 0 {
            out = format!("{}m{}", rem % 60, out);
            rem /= 60;
            if rem > 0 {
                out = format!("{}h{}", rem, out);
            }
        }
    }
    if neg {
        format!("-{}", out)
    } else {
        out
    }
}
