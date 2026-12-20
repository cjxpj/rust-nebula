//! 内置类型方法（`$变量.方法$`）。
//!
//! 方法按「接收者类别 + 方法名」注册，接收者类别见 `types::value_kind`。
//! 这里只放引擎内置方法；词库自定义方法用 `[类型函数:类型]名` 声明，
//! 分派顺序为「内置优先、自定义补充」，自定义方法不能覆盖内置同名方法。

use std::sync::Arc;

use crate::base::error::{EngineError, Result};
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
use crate::builtins::image::{convert_image, ConvertFormat};
use crate::runtime::core::value::Value;

pub use crate::runtime::registry::type_methods::TypeMethod;

/// 内置类型方法名册。新增方法必须登记在这里，供分派与撞名检查共用。
pub const METHODS: &[TypeMethod] = &[
    TypeMethod {
        kind: "文本",
        name: "长度",
        args: 0,
        call: text_len,
    },
    TypeMethod {
        kind: "文本",
        name: "大写",
        args: 0,
        call: text_upper,
    },
    TypeMethod {
        kind: "文本",
        name: "小写",
        args: 0,
        call: text_lower,
    },
    TypeMethod {
        kind: "文本",
        name: "取",
        args: 2,
        call: text_take,
    },
    TypeMethod {
        kind: "列表",
        name: "数量",
        args: 0,
        call: list_count,
    },
    TypeMethod {
        kind: "对象",
        name: "键列表",
        args: 0,
        call: map_keys,
    },
    TypeMethod {
        kind: "对象",
        name: "解析",
        args: 2,
        call: json_resolve,
    },
    TypeMethod {
        kind: "列表",
        name: "解析",
        args: 2,
        call: json_resolve,
    },
    TypeMethod {
        kind: "文本",
        name: "解析",
        args: 2,
        call: json_resolve,
    },
];

/// 图片格式转换方法：依赖 `image` crate，只在启用 `image` 的非 wasm 目标编译。
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
const IMAGE_METHODS: &[TypeMethod] = &[
    TypeMethod {
        kind: "文本",
        name: "转PNG",
        args: 2,
        call: to_png,
    },
    TypeMethod {
        kind: "文本",
        name: "转JPG",
        args: 2,
        call: to_jpg,
    },
    TypeMethod {
        kind: "文本",
        name: "转JPEG",
        args: 2,
        call: to_jpg,
    },
    TypeMethod {
        kind: "文本",
        name: "转ICO",
        args: 2,
        call: to_ico,
    },
    TypeMethod {
        kind: "字节",
        name: "转PNG",
        args: 2,
        call: to_png,
    },
    TypeMethod {
        kind: "字节",
        name: "转JPG",
        args: 2,
        call: to_jpg,
    },
    TypeMethod {
        kind: "字节",
        name: "转JPEG",
        args: 2,
        call: to_jpg,
    },
    TypeMethod {
        kind: "字节",
        name: "转ICO",
        args: 2,
        call: to_ico,
    },
];

/// 按接收者类别 + 方法名查内置方法。
pub fn get(kind: &str, name: &str) -> Option<&'static TypeMethod> {
    METHODS
        .iter()
        .find(|m| m.kind == kind && m.name == name)
        .or_else(|| image_method(kind, name))
}

/// 任意类别下是否存在同名内置方法（自定义方法撞名告警用）。
pub fn has_name(name: &str) -> bool {
    METHODS.iter().any(|m| m.name == name) || image_method_name(name)
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn image_method(kind: &str, name: &str) -> Option<&'static TypeMethod> {
    IMAGE_METHODS
        .iter()
        .find(|m| m.kind == kind && m.name == name)
}

#[cfg(any(target_arch = "wasm32", not(feature = "image")))]
fn image_method(kind: &str, name: &str) -> Option<&'static TypeMethod> {
    let _ = (kind, name);
    None
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn image_method_name(name: &str) -> bool {
    IMAGE_METHODS.iter().any(|m| m.name == name)
}

#[cfg(any(target_arch = "wasm32", not(feature = "image")))]
fn image_method_name(name: &str) -> bool {
    let _ = name;
    false
}

fn err(msg: impl Into<String>) -> EngineError {
    EngineError::new(msg)
}

fn arg_int(args: &[Value], i: usize, what: &str) -> Result<i64> {
    let Some(v) = args.get(i) else {
        return Ok(0);
    };
    match v {
        Value::Int(n) => Ok(*n),
        Value::Float(f) => Ok(*f as i64),
        Value::Decimal(d) => Ok(crate::runtime::core::decimal::to_text(d).parse::<f64>().unwrap_or(0.0) as i64),
        Value::Str(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| err(format!("{what}需要整数，实际为：{s}"))),
        Value::Bool(b) => Ok(i64::from(*b)),
        _ => Err(err(format!("{what}需要整数"))),
    }
}

fn text_len(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Str(s) => Ok(Value::Int(s.chars().count() as i64)),
        _ => Err(err("文本.长度 的接收者不是文本")),
    }
}

fn text_upper(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Str(s) => Ok(Value::Str(s.to_uppercase())),
        _ => Err(err("文本.大写 的接收者不是文本")),
    }
}

fn text_lower(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Str(s) => Ok(Value::Str(s.to_lowercase())),
        _ => Err(err("文本.小写 的接收者不是文本")),
    }
}

/// `$文本.取 起始 数量$`：按字符（不是字节）截取；越界返回空串。
fn text_take(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Str(s) = v else {
        return Err(err("文本.取 的接收者不是文本"));
    };
    let chars: Vec<char> = s.chars().collect();
    let start = arg_int(args, 0, "起始位置")?;
    if start < 0 || start as usize >= chars.len() {
        return Ok(Value::Str(String::new()));
    }
    let start = start as usize;
    let end = match args.get(1) {
        Some(_) => {
            let n = arg_int(args, 1, "数量")?;
            if n <= 0 {
                start
            } else {
                (start + n as usize).min(chars.len())
            }
        }
        None => chars.len(),
    };
    Ok(Value::Str(chars[start..end].iter().collect()))
}

fn list_count(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::List(l) => Ok(Value::Int(l.len() as i64)),
        _ => Err(err("列表.数量 的接收者不是列表")),
    }
}

fn map_keys(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Map(m) => Ok(Value::List(Arc::new(
            m.keys().cloned().map(Value::Str).collect(),
        ))),
        _ => Err(err("对象.键列表 的接收者不是对象")),
    }
}

/// `$对象.解析 键路径 [默认值]$`：按 `.` 拆路径逐级取值；缺键返回默认值（无默认值返回空串）。
///
/// 接收者可以是对象 / 列表，也可以是 JSON 文本（按 `JSON解析` 规则先解析）；
/// 默认值能解析成 JSON 时按结构返回（`0` → 整数、`true` → 布尔），否则按文本返回。
fn json_resolve(v: &Value, args: &[Value]) -> Result<Value> {
    let Some(key) = args.first() else {
        return Err(err("解析 缺少键路径"));
    };
    let path = crate::runtime::core::value::convert::any_to_string(key);
    let default = |args: &[Value]| match args.get(1) {
        Some(Value::Str(s)) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => Value::Str(s.clone()),
        },
        Some(v) => v.clone(),
        None => Value::Str(String::new()),
    };
    let mut cur = match v {
        Value::Map(_) | Value::List(_) => v.clone(),
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => return Err(err("解析 的接收者不是对象、列表或 JSON 文本")),
        },
        _ => return Err(err("解析 的接收者不是对象、列表或 JSON 文本")),
    };
    for part in path.split('.') {
        let next = match &cur {
            Value::Map(m) => m.get(part).cloned(),
            Value::List(l) => part.parse::<usize>().ok().and_then(|i| l.get(i)).cloned(),
            _ => None,
        };
        match next {
            Some(v) => cur = v,
            None => return Ok(default(args)),
        }
    }
    Ok(cur)
}

/// `$图片.转格式 [高] [宽]$`：高在前、宽在后，省略或 0 保持原尺寸。
#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn image_convert(v: &Value, args: &[Value], fmt: ConvertFormat) -> Result<Value> {
    let h = arg_int(args, 0, "高度")?;
    let w = arg_int(args, 1, "宽度")?;
    convert_image(v, fmt, h, w)
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn to_png(v: &Value, args: &[Value]) -> Result<Value> {
    image_convert(v, args, ConvertFormat::Png)
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn to_jpg(v: &Value, args: &[Value]) -> Result<Value> {
    image_convert(v, args, ConvertFormat::Jpeg)
}

#[cfg(all(feature = "image", not(target_arch = "wasm32")))]
fn to_ico(v: &Value, args: &[Value]) -> Result<Value> {
    image_convert(v, args, ConvertFormat::Ico)
}

pub fn install() {
    crate::runtime::registry::type_methods::install(get);
}
