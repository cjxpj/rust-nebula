use std::path::Path;

use super::{err, reg};
use crate::error::Result;
use crate::logger::{self, Format, Level};
use crate::value::Value;

fn parse_level(text: &str) -> Result<Level> {
    Level::parse(text).ok_or_else(|| {
        err(format!(
            "未知日志级别：{}（可用 trace/debug/info/warn/error/off）",
            text.trim()
        ))
    })
}

pub fn register() {
    reg("日志", 2, false, |d| {
        let text = d.inputs.string(1).replace("\\n", "\n");
        match d.inputs.string_default(2, "成功").as_str() {
            "失败" => eprintln!("{}", text),
            _ => println!("{}", text),
        }
        Ok(Value::Str(String::new()))
    });

    reg("打印", 1, true, |d| {
        let parts: Vec<String> = d.inputs.list[1..]
            .iter()
            .map(crate::util::any_to_string)
            .collect();
        println!("{}", parts.join(" "));
        Ok(Value::Str(String::new()))
    });

    reg("写日志", 3, false, |d| {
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
    });

    reg("日志级别", 0, false, |_d| {
        Ok(Value::Str(logger::current_level().as_str().to_string()))
    });

    reg("设置日志级别", 1, false, |d| {
        let level = parse_level(&d.inputs.string(1))?;
        let old = logger::set_level(level);
        Ok(Value::Str(old.as_str().to_string()))
    });

    reg("设置日志格式", 1, false, |d| {
        let text = d.inputs.string(1);
        let format = Format::parse(&text).ok_or_else(|| {
            err(format!(
                "未知日志格式：{}（可用 text/json）",
                text.trim()
            ))
        })?;
        logger::set_format(format);
        Ok(Value::Str(format.as_str().to_string()))
    });

    reg("设置日志文件", 3, false, |d| {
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
    });

    reg("关闭日志文件", 0, false, |_d| {
        logger::close_file();
        Ok(Value::Str(String::new()))
    });

    reg("开始追踪", 1, false, |d| {
        Ok(Value::Str(logger::trace_begin(&d.inputs.string(1))))
    });

    reg("结束追踪", 0, false, |_d| {
        Ok(Value::Str(logger::trace_end().unwrap_or_default()))
    });

    reg("追踪编号", 0, false, |_d| {
        Ok(Value::Str(logger::trace_current().unwrap_or_default()))
    });

    reg("开始Span", 1, false, |d| {
        Ok(Value::Str(logger::span_begin(&d.inputs.string(1))))
    });

    reg("结束Span", 0, false, |_d| {
        Ok(Value::Str(
            logger::span_end().map(|(name, _)| name).unwrap_or_default(),
        ))
    });
}
