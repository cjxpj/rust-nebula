use std::path::Path;

use super::{err};
use crate::base::error::Result;
use crate::host::logger::{self, Format, Level};
use crate::runtime::core::value::Value;

/// 当前执行词库所属库名的方括号前缀（`[BeerFrp] `）。
///
/// 按词条来源文件是否落在 `pkg/<库名>/` 判定；启动词库、`private/`、`lib/`
/// 这些不在库目录里的词库不加前缀，保持原样。结果按来源文件缓存，
/// 避免每次打印都碰一次磁盘。
#[cfg(not(target_arch = "wasm32"))]
fn lib_prefix() -> String {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Arc;

    thread_local! {
        static CACHE: RefCell<HashMap<Arc<str>, String>> = RefCell::new(HashMap::new());
    }

    let Some(path) = crate::runtime::dict::runner::current_source_path() else {
        return String::new();
    };
    CACHE.with(|c| {
        if let Some(v) = c.borrow().get(&path).cloned() {
            return v;
        }
        let v = crate::runtime::dict::imports::lib_owner_from_path(&path)
            .map(|lib| format!("[{lib}] "))
            .unwrap_or_default();
        c.borrow_mut().insert(path.clone(), v.clone());
        v
    })
}

#[cfg(target_arch = "wasm32")]
fn lib_prefix() -> String {
    String::new()
}

fn parse_level(text: &str) -> Result<Level> {
    Level::parse(text).ok_or_else(|| {
        err(format!(
            "未知日志级别：{}（可用 trace/debug/info/warn/error/off）",
            text.trim()
        ))
    })
}

/// JSON 字符串转义（控制台日志的每行文本直接拼进 JSON）。
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 内置函数「日志」实现。
pub(crate) fn log_print(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let text = d.inputs.string(1).replace("\\n", "\n");
    match d.inputs.string_default(2, "成功").as_str() {
        "失败" => eprintln!("{}", text),
        _ => println!("{}", text),
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「打印」实现。
pub(crate) fn print_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let parts: Vec<String> = d.inputs.list[1..]
        .iter()
        .map(crate::runtime::core::value::convert::any_to_string)
        .collect();
    // 自动带上执行词库的库名前缀（`[BeerFrp] …`）；需要裸输出用 `$日志.打印 …$`。
    let text = format!("{}{}", lib_prefix(), parts.join(" "));
    println!("{}", text);
    // 缓冲由 stdout 管道统一捕获（见 console::start_stdout_capture），这里不再单独 push。
    Ok(Value::Str(String::new()))
}

/// 内置函数「控制台日志」实现。
pub(crate) fn console_log(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let start = d
        .inputs
        .int_checked_opt(1, i64::MIN, i64::MAX)
        .map_err(err)?
        .unwrap_or(-1);
    let limit = d
        .inputs
        .int_checked_opt(2, 0, i64::MAX)
        .map_err(err)?
        .unwrap_or(0) as usize;
    let total = crate::host::console::len();
    let lines = if start < 0 {
        crate::host::console::tail(if limit == 0 { 200 } else { limit })
    } else {
        crate::host::console::slice(start as usize, limit)
    };
    let body = lines
        .iter()
        .map(|l| format!("{{\"level\":\"Info\",\"line\":\"{}\"}}", json_escape(l)))
        .collect::<Vec<_>>()
        .join(",");
    let has_more = start >= 0 && limit > 0 && (start as usize).saturating_add(limit) < total;
    Ok(Value::Str(format!(
        "{{\"logs\":[{}],\"total\":{},\"hasMore\":{}}}",
        body, total, has_more
    )))
}

/// 内置函数「清空控制台日志」实现。
pub(crate) fn clear_console_log(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    crate::host::console::clear();
    Ok(Value::Str(String::new()))
}

/// 内置函数「执行命令」实现。
pub(crate) fn exec_command(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let parts: Vec<String> = d.inputs.list[1..]
        .iter()
        .map(crate::runtime::core::value::convert::any_to_string)
        .collect();
    let cmd = parts.join(" ");
    if cmd.trim().is_empty() {
        return Ok(Value::Str(String::new()));
    }
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(&cmd);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(&cmd);
        c
    };
    if let Ok(dir) = std::env::current_dir() {
        c.current_dir(dir);
    }
    match c.output() {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            let err_text = String::from_utf8_lossy(&out.stderr);
            if !err_text.trim().is_empty() {
                text.push_str(&err_text);
            }
            if text.len() > 200_000 {
                text.truncate(200_000);
                text.push_str("\n…（输出过长，已截断）");
            }
            print!("{}", text);
            if !text.is_empty() && !text.ends_with('\n') {
                println!();
            }
        }
        Err(e) => println!("执行失败：{e}"),
    }
    Ok(Value::Str(String::new()))
}

/// 内置函数「写日志」实现。
pub(crate) fn write_log(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    if d.inputs.len() < 2 {
        return Err(err("用法：$写日志 级别 消息 [字段映射]$"));
    }
    let level = parse_level(&d.inputs.string(1))?;
    let msg = d.inputs.string(2);
    let fields = match d.inputs.get(3) {
        Some(v) => logger::fields_from_map(v).map_err(err)?,
        None => Vec::new(),
    };
    logger::log(level, "", &msg, &fields);
    Ok(Value::Str(String::new()))
}

/// 内置函数「日志级别」实现。
pub(crate) fn log_level(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(logger::current_level().as_str().to_string()))
}

/// 内置函数「设置日志级别」实现。
pub(crate) fn set_log_level(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let level = parse_level(&d.inputs.string(1))?;
    let old = logger::set_level(level);
    Ok(Value::Str(old.as_str().to_string()))
}

/// 内置函数「设置日志格式」实现。
pub(crate) fn set_log_format(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let text = d.inputs.string(1);
    let format = Format::parse(&text)
        .ok_or_else(|| err(format!("未知日志格式：{}（可用 text/json）", text.trim())))?;
    logger::set_format(format);
    Ok(Value::Str(format.as_str().to_string()))
}

/// 内置函数「设置日志文件」实现。
pub(crate) fn set_log_file(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    let path = d.inputs.string(1);
    if path.trim().is_empty() {
        return Err(err("用法：$设置日志文件 路径 [最大字节] [保留个数]$"));
    }
    let max_bytes = match d.inputs.string_ok(2) {
        Some(s) if !s.trim().is_empty() => s
            .trim()
            .parse::<u64>()
            .map_err(|_| err(format!("最大字节必须是整数：{}", s.trim())))?,
        _ => logger::DEFAULT_MAX_BYTES,
    };
    let max_files = match d.inputs.string_ok(3) {
        Some(s) if !s.trim().is_empty() => s
            .trim()
            .parse::<usize>()
            .map_err(|_| err(format!("保留个数必须是整数：{}", s.trim())))?,
        _ => logger::DEFAULT_MAX_FILES,
    };
    logger::set_file(Path::new(&path), max_bytes, max_files)
        .map_err(|e| err(format!("设置日志文件失败：{}", e)))?;
    Ok(Value::Str(path))
}

/// 内置函数「关闭日志文件」实现。
pub(crate) fn close_log_file(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    logger::close_file();
    Ok(Value::Str(String::new()))
}

/// 内置函数「开始追踪」实现。
pub(crate) fn start_trace(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(logger::trace_begin(&d.inputs.string(1))))
}

/// 内置函数「结束追踪」实现。
pub(crate) fn end_trace(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(logger::trace_end().unwrap_or_default()))
}

/// 内置函数「追踪编号」实现。
pub(crate) fn trace_id(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(logger::trace_current().unwrap_or_default()))
}

/// 内置函数「开始Span」实现。
pub(crate) fn start_span(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(logger::span_begin(&d.inputs.string(1))))
}

/// 内置函数「结束Span」实现。
pub(crate) fn end_span(
    _d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(
        logger::span_end().map(|(name, _)| name).unwrap_or_default(),
    ))
}
