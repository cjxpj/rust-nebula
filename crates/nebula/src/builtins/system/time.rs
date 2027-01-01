use chrono::{
    format::{Item, StrftimeItems},
    DateTime, Datelike, Duration, Local, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike,
    Weekday,
};

use crate::base::error::Result;
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

/// 内置函数「当前时间戳」实现。
pub(crate) fn current_timestamp(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::number(Local::now().timestamp() as f64))
}

/// 内置函数「高精度时间」实现。
pub(crate) fn high_precision_time(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let secs = START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64();
    Ok(Value::number(secs))
}

/// 内置函数「当前日期」实现。
pub(crate) fn current_date(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(Local::now().format("%Y-%m-%d").to_string()))
}

/// 内置函数「当前时间」实现。
pub(crate) fn current_time(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(
        Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    ))
}

/// 解析时长秒数：空值、非数字与负数都按 0 处理。
fn parse_duration_secs(raw: &str) -> i64 {
    let raw = raw.trim();
    if raw.is_empty() {
        0
    } else {
        raw.parse::<f64>()
            .map(|v| v.floor() as i64)
            .unwrap_or(0)
            .max(0)
    }
}

/// 默认时长文本：只保留最大的两级单位，如「1 天 2 小时」「3 分 5 秒」。
fn human_duration_text(total: i64) -> String {
    let days = total / 86_400;
    let hours = (total % 86_400) / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    if days > 0 {
        format!("{days} 天 {hours} 小时")
    } else if hours > 0 {
        format!("{hours} 小时 {minutes} 分")
    } else if minutes > 0 {
        format!("{minutes} 分 {seconds} 秒")
    } else {
        format!("{seconds} 秒")
    }
}

/// 时长 JSON：返回各单位数字与默认文案，调用方自己拼格式。
fn duration_json(total: i64) -> String {
    let days = total / 86_400;
    let hours = (total % 86_400) / 3_600;
    let minutes = (total % 3_600) / 60;
    let seconds = total % 60;
    serde_json::json!({
        "total": total,
        "days": days,
        "hours": hours,
        "minutes": minutes,
        "seconds": seconds,
        "total_hours": total / 3_600,
        "total_minutes": total / 60,
        "total_seconds": total,
        "text": human_duration_text(total),
    })
    .to_string()
}

/// 识别时长模式：`"时长"` / `"duration"` 返回默认文案，
/// `"时长:json"` / `"duration:json"` 返回 JSON；其余返回 None（按时间点格式化）。
fn duration_mode(pattern: &str) -> Option<bool> {
    let t = pattern.trim();
    if t == "时长" {
        return Some(false);
    }
    if let Some(rest) = t.strip_prefix("时长:").or_else(|| t.strip_prefix("时长：")) {
        return Some(rest.trim().eq_ignore_ascii_case("json"));
    }
    let lower = t.to_ascii_lowercase();
    if lower == "duration" {
        return Some(false);
    }
    if let Some(rest) = lower.strip_prefix("duration:") {
        return Some(rest.trim() == "json");
    }
    None
}

/// 时间戳转时间：时间.Unix(ts).Format(layout)，默认 yyyy-MM-dd HH:mm:ss。
pub(crate) fn timestamp_to_time(d: &mut DicInputs) -> Result<Value> {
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
pub(crate) fn time_to_timestamp(d: &mut DicInputs) -> Result<Value> {
    let raw = normalize_time_str(&d.inputs.string(1));
    let parsed = if d.inputs.len() == 2 {
        let fmt = layout_to_chrono(&d.inputs.string(2));
        parse_with_format(&fmt, &raw)
    } else {
        parse_auto(&raw)
    };
    match parsed {
        Some(ts) => Ok(Value::number(ts as f64)),
        None => Err(super::err("时间格式解析失败：无法自动识别时间格式")),
    }
}

/// 时间间隔：time.Since(t).String()。入参必须是时间值。
pub(crate) fn time_since(d: &mut DicInputs) -> Result<Value> {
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

const DEFAULT_FMT: &str = "yyyy-MM-dd HH:mm:ss";

fn s_at(d: &DicInputs, i: usize) -> String {
    match d.inputs.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(v) => crate::runtime::core::value::convert::any_to_string(v),
        None => String::new(),
    }
}

/// 按自定义格式渲染当前本地时间，供窗口实时时间组件使用。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) fn format_time_now(pattern: &str) -> String {
    fmt_time(&Local::now(), pattern)
}

/// 网页端实时时间取值槽位下标：与 HTML 里下发的 JSON 片段数组一一对应。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_Y4: u8 = 0;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_Y2: u8 = 1;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_MONTH: u8 = 2;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_DAY: u8 = 3;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_DAY_SPACE: u8 = 4;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_HOUR24: u8 = 5;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_HOUR12: u8 = 6;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_MINUTE: u8 = 7;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_SECOND: u8 = 8;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_AMPM: u8 = 9;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_AMPM_LOWER: u8 = 10;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_WEEKDAY_SHORT: u8 = 11;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_WEEKDAY_LONG: u8 = 12;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_MONTH_SHORT: u8 = 13;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_MONTH_LONG: u8 = 14;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_DAY_OF_YEAR: u8 = 15;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_UNIX: u8 = 16;
/// 毫秒 3 位补零（`%.3f` / `%3f` 等亚秒格式的基础值）。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_MS3: u8 = 17;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_NANOS: u8 = 18;
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
const SLOT_DOT_MS: u8 = 19;

/// 实时时间片段构造器：后端负责解析格式，只向网页端下发「字面量 / 槽位下标」数组。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
struct LiveTemplate {
    segs: Vec<serde_json::Value>,
    lit: String,
}

#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
impl LiveTemplate {
    fn new() -> Self {
        Self {
            segs: Vec::new(),
            lit: String::new(),
        }
    }

    fn lit(&mut self, s: &str) {
        self.lit.push_str(s);
    }

    fn slot(&mut self, idx: u8) {
        if !self.lit.is_empty() {
            self.segs
                .push(serde_json::Value::String(std::mem::take(&mut self.lit)));
        }
        self.segs.push(serde_json::Value::from(idx));
    }

    fn finish(mut self) -> String {
        if !self.lit.is_empty() {
            self.segs
                .push(serde_json::Value::String(std::mem::take(&mut self.lit)));
        }
        serde_json::Value::Array(self.segs).to_string()
    }
}

/// 解析布局记号（`yyyy` / `Mon` 等），返回槽位下标；非记号返回 None。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
fn layout_slot(tok: &str) -> Option<u8> {
    Some(match tok {
        "yyyy" => SLOT_Y4,
        "MM" => SLOT_MONTH,
        "dd" => SLOT_DAY,
        "HH" => SLOT_HOUR24,
        "hh" => SLOT_HOUR12,
        "mm" => SLOT_MINUTE,
        "ss" => SLOT_SECOND,
        "Mon" => SLOT_WEEKDAY_SHORT,
        "Monday" => SLOT_WEEKDAY_LONG,
        _ => return None,
    })
}

/// 把 strftime 串编译为片段数组；出现不支持的格式项返回 None。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
fn compile_strftime(pat: &str) -> Option<LiveTemplate> {
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let mut t = LiveTemplate::new();
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if c != '%' {
            t.lit(&c.to_string());
            continue;
        }
        let k = *chars.get(i)?;
        i += 1;
        match k {
            '%' => t.lit("%"),
            'Y' => t.slot(SLOT_Y4),
            'y' => t.slot(SLOT_Y2),
            'm' => t.slot(SLOT_MONTH),
            'd' => t.slot(SLOT_DAY),
            'e' => t.slot(SLOT_DAY_SPACE),
            'H' => t.slot(SLOT_HOUR24),
            'I' => t.slot(SLOT_HOUR12),
            'M' => t.slot(SLOT_MINUTE),
            'S' => t.slot(SLOT_SECOND),
            'p' => t.slot(SLOT_AMPM),
            'P' => t.slot(SLOT_AMPM_LOWER),
            'a' => t.slot(SLOT_WEEKDAY_SHORT),
            'A' => t.slot(SLOT_WEEKDAY_LONG),
            'b' => t.slot(SLOT_MONTH_SHORT),
            'B' => t.slot(SLOT_MONTH_LONG),
            'j' => t.slot(SLOT_DAY_OF_YEAR),
            's' => t.slot(SLOT_UNIX),
            'n' => t.lit("\n"),
            't' => t.lit("\t"),
            'f' => t.slot(SLOT_NANOS),
            '.' => {
                let d = *chars.get(i)?;
                i += 1;
                match d {
                    'f' => t.slot(SLOT_DOT_MS),
                    '3' | '6' | '9' => {
                        if chars.get(i) != Some(&'f') {
                            return None;
                        }
                        i += 1;
                        t.lit(".");
                        t.slot(SLOT_MS3);
                        for _ in 0..(d as u8 - b'3') / 3 {
                            t.lit("000");
                        }
                    }
                    _ => return None,
                }
            }
            '3' | '6' | '9' => {
                if chars.get(i) != Some(&'f') {
                    return None;
                }
                i += 1;
                t.slot(SLOT_MS3);
                for _ in 0..(k as u8 - b'3') / 3 {
                    t.lit("000");
                }
            }
            _ => return None,
        }
    }
    Some(t)
}

/// 把自定义格式编译为网页端刷新用的片段数组；格式非法或超出支持范围时返回 None。
#[cfg(all(feature = "ui", not(target_arch = "wasm32")))]
pub(crate) fn live_time_template(pattern: &str) -> Option<String> {
    let pat = if pattern.trim().is_empty() {
        DEFAULT_FMT
    } else {
        pattern
    };
    if pat.contains('%') {
        return compile_strftime(pat).map(LiveTemplate::finish);
    }
    let mut t = LiveTemplate::new();
    let mut i = 0usize;
    while i < pat.len() {
        let rest = &pat[i..];
        if let Some(tok) = match_token(rest) {
            if let Some(idx) = layout_slot(tok) {
                t.slot(idx);
            } else {
                t.lit(tok);
            }
            i += tok.len();
            continue;
        }
        let ch = rest.chars().next().unwrap();
        t.lit(&ch.to_string());
        i += ch.len_utf8();
    }
    Some(t.finish())
}

fn local_from_ts(ts: i64) -> DateTime<Local> {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .unwrap_or_else(|| Local.timestamp_opt(0, 0).single().unwrap())
}

fn local_from_naive(ndt: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&ndt) {
        LocalResult::Single(dt) => Some(dt),
        LocalResult::Ambiguous(a, _) => Some(a),
        LocalResult::None => None,
    }
}

/// 解析为本地时间：时间值 / 时间戳 / 常见格式文本。
fn input_time(d: &DicInputs, i: usize) -> Result<DateTime<Local>> {
    match d.inputs.get(i) {
        Some(Value::Time(t)) => Ok(*t),
        Some(v @ Value::Number(_)) => {
            let ts = crate::runtime::core::value::number::to_i64_checked(v, i64::MIN, i64::MAX)
                .map_err(super::err)?;
            Ok(local_from_ts(ts))
        }
        Some(Value::Str(raw)) => {
            let s = normalize_time_str(raw.trim());
            if s.is_empty() {
                return Err(super::err("缺少时间参数"));
            }
            if let Ok(ts) = s.parse::<i64>() {
                return Ok(local_from_ts(ts));
            }
            parse_local_auto(&s).ok_or_else(|| super::err(format!("无法解析时间：{raw}")))
        }
        _ => Err(super::err("时间参数应为时间、时间戳或时间文本")),
    }
}

fn parse_local_auto(s: &str) -> Option<DateTime<Local>> {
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
        if let Some(dt) = parse_local_fmt(l, s) {
            return Some(dt);
        }
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Local))
}

fn parse_local_fmt(fmt: &str, s: &str) -> Option<DateTime<Local>> {
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
        return local_from_naive(ndt);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
        return d.and_hms_opt(0, 0, 0).and_then(local_from_naive);
    }
    if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
        return Some(dt.with_timezone(&Local));
    }
    None
}

/// 按给定位模式格式化（兼容 yyyy/MM/dd 与 chrono 的 %Y-%m-%d）。
fn fmt_time(dt: &DateTime<Local>, pattern: &str) -> String {
    if pattern.trim().is_empty() {
        return format_layout(dt, DEFAULT_FMT);
    }
    if pattern.contains('%') {
        // chrono 的 Display 在遇到非法格式项（如 %Q）时会 panic；先检查格式项，
        // 非法时原样返回，避免任意脚本输入把宿主进程打崩。
        if StrftimeItems::new(pattern).any(|i| matches!(i, Item::Error)) {
            return pattern.to_string();
        }
        dt.format(pattern).to_string()
    } else {
        format_layout(dt, pattern)
    }
}

pub(crate) fn time_parse(d: &mut DicInputs) -> Result<Value> {
    let raw = normalize_time_str(s_at(d, 1).trim());
    if raw.is_empty() {
        return Err(super::err("缺少时间文本"));
    }
    if let Ok(ts) = raw.parse::<i64>() {
        return Ok(Value::number((ts) as f64));
    }
    let parsed = if d.inputs.len() >= 2 {
        let fmt = layout_to_chrono(&s_at(d, 2));
        parse_local_fmt(&fmt, &raw)
    } else {
        parse_local_auto(&raw)
    };
    parsed
        .map(|dt| Value::number(dt.timestamp() as f64))
        .ok_or_else(|| super::err("时间格式解析失败：无法识别的时间格式"))
}

pub(crate) fn time_format(d: &mut DicInputs) -> Result<Value> {
    let pattern = if d.inputs.len() >= 2 {
        s_at(d, 2)
    } else {
        String::new()
    };
    // 时长模式：第一个参数按「秒数」解释；`时长:json` 返回各单位数字，其余照旧。
    if let Some(as_json) = duration_mode(&pattern) {
        let total = parse_duration_secs(&d.inputs.string(1));
        let out = if as_json {
            duration_json(total)
        } else {
            human_duration_text(total)
        };
        return Ok(Value::Str(out));
    }
    let dt = input_time(d, 1)?;
    Ok(Value::Str(fmt_time(&dt, &pattern)))
}

pub(crate) fn time_add(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let amount = parse_amount(&s_at(d, 2))?;
    let out = shift_time(&dt, amount, &s_at(d, 3))?;
    let pattern = if d.inputs.len() >= 4 {
        s_at(d, 4)
    } else {
        String::new()
    };
    Ok(Value::Str(fmt_time(&out, &pattern)))
}

pub(crate) fn time_add_ts(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let amount = parse_amount(&s_at(d, 2))?;
    let out = shift_time(&dt, amount, &s_at(d, 3))?;
    Ok(Value::number((out.timestamp()) as f64))
}

fn parse_amount(s: &str) -> Result<i64> {
    s.trim()
        .parse::<i64>()
        .map_err(|_| super::err(format!("数量不是整数：{s}")))
}

fn shift_time(dt: &DateTime<Local>, amount: i64, unit: &str) -> Result<DateTime<Local>> {
    match unit.trim() {
        "月" | "个月" => Ok(add_months(dt, amount)),
        "年" => Ok(add_months(dt, amount.saturating_mul(12))),
        u => {
            let secs = unit_seconds(u).ok_or_else(|| {
                super::err(format!(
                    "不支持的时间单位：{u}（可用 秒/分/小时/天/周/月/年）"
                ))
            })?;
            Ok(*dt + Duration::seconds(amount.saturating_mul(secs)))
        }
    }
}

fn add_months(dt: &DateTime<Local>, months: i64) -> DateTime<Local> {
    let total = dt.year() as i64 * 12 + (dt.month() as i64 - 1) + months;
    let y = total.div_euclid(12) as i32;
    let m = total.rem_euclid(12) as u32 + 1;
    let day = dt.day().min(days_in_month(y, m));
    Local
        .with_ymd_and_hms(y, m, day, dt.hour(), dt.minute(), dt.second())
        .single()
        .unwrap_or(*dt)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(31)
}

fn unit_seconds(unit: &str) -> Option<i64> {
    match unit.trim().to_lowercase().as_str() {
        "秒" | "秒钟" | "s" | "sec" => Some(1),
        "分" | "分钟" | "min" => Some(60),
        "小时" | "时" | "h" => Some(3600),
        "天" | "日" | "d" => Some(86400),
        "周" | "星期" | "w" => Some(604800),
        _ => None,
    }
}

pub(crate) fn time_diff(d: &mut DicInputs) -> Result<Value> {
    let start = input_time(d, 1)?;
    let end = input_time(d, 2)?;
    let unit = if d.inputs.len() >= 3 {
        s_at(d, 3)
    } else {
        "秒".to_string()
    };
    let div = match unit_seconds(&unit) {
        Some(v) => v as f64,
        None if matches!(unit.as_str(), "毫秒" | "ms") => 0.001,
        None => return Err(super::err(format!("不支持的时间单位：{unit}"))),
    };
    let secs = (end - start).num_milliseconds() as f64 / 1000.0;
    Ok(Value::number(secs / div))
}

pub(crate) fn time_cmp(d: &mut DicInputs) -> Result<Value> {
    let a = input_time(d, 1)?;
    let b = input_time(d, 2)?;
    let cmp = match a.timestamp().cmp(&b.timestamp()) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    };
    Ok(Value::number(cmp))
}

pub(crate) fn workday_add(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let amount = parse_amount(&s_at(d, 2))?;
    let mut day = dt.date_naive();
    let step = if amount >= 0 { 1 } else { -1 };
    let mut left = amount.abs();
    while left > 0 {
        day += Duration::days(step);
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            left -= 1;
        }
    }
    Ok(Value::Str(day.format("%Y-%m-%d").to_string()))
}

pub(crate) fn is_weekend(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    Ok(Value::Bool(matches!(
        dt.weekday(),
        Weekday::Sat | Weekday::Sun
    )))
}

pub(crate) fn month_start(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let day = NaiveDate::from_ymd_opt(dt.year(), dt.month(), 1).unwrap_or_else(|| dt.date_naive());
    Ok(Value::Str(day.format("%Y-%m-%d").to_string()))
}

pub(crate) fn month_end(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let last = days_in_month(dt.year(), dt.month());
    let day =
        NaiveDate::from_ymd_opt(dt.year(), dt.month(), last).unwrap_or_else(|| dt.date_naive());
    Ok(Value::Str(day.format("%Y-%m-%d").to_string()))
}

pub(crate) fn relative_time(d: &mut DicInputs) -> Result<Value> {
    let dt = input_time(d, 1)?;
    let secs = Local::now().timestamp() - dt.timestamp();
    let (abs, suffix) = if secs >= 0 {
        (secs, "前")
    } else {
        (-secs, "后")
    };
    let text = if abs < 60 {
        "刚刚".to_string()
    } else if abs < 3600 {
        format!("{}分钟{}", abs / 60, suffix)
    } else if abs < 86400 {
        format!("{}小时{}", abs / 3600, suffix)
    } else if abs < 86400 * 30 {
        format!("{}天{}", abs / 86400, suffix)
    } else if abs < 86400 * 365 {
        format!("{}个月{}", abs / (86400 * 30), suffix)
    } else {
        format!("{}年{}", abs / (86400 * 365), suffix)
    };
    Ok(Value::Str(text))
}

const LAYOUT_TOKENS: [&str; 9] = ["Monday", "yyyy", "Mon", "MM", "dd", "hh", "HH", "mm", "ss"];

fn match_token(rest: &str) -> Option<&'static str> {
    LAYOUT_TOKENS.iter().copied().find(|t| rest.starts_with(t))
}

/// 按 yyyy/MM/dd/HH/mm/ss/Mon/Monday 记号格式化时间（本地时区）。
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
