//! 内置类型方法（`$变量.方法$`）。
//!
//! 方法按「接收者类别 + 方法名」注册，接收者类别见 `types::value_kind`。
//! 这里只放引擎内置方法；词库自定义方法用 `[类型函数:类型]名` 声明，
//! 分派顺序为「内置优先、自定义补充」，自定义方法不能覆盖内置同名方法。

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
        name: "读",
        args: 2,
        call: map_read,
    },
    TypeMethod {
        kind: "对象",
        name: "写",
        args: 2,
        call: map_write,
    },
    TypeMethod {
        kind: "对象",
        name: "删",
        args: 1,
        call: map_delete,
    },
    TypeMethod {
        kind: "对象",
        name: "存在",
        args: 1,
        call: map_exists,
    },
    TypeMethod {
        kind: "对象",
        name: "键",
        args: 0,
        call: map_key_list,
    },
    TypeMethod {
        kind: "对象",
        name: "长度",
        args: 0,
        call: map_len,
    },
    TypeMethod {
        kind: "对象",
        name: "清空",
        args: 0,
        call: map_clear,
    },
    TypeMethod {
        kind: "对象",
        name: "全部",
        args: 0,
        call: map_all,
    },
    TypeMethod {
        kind: "对象",
        name: "原子加",
        args: 2,
        call: map_atomic_add,
    },
    TypeMethod {
        kind: "列表",
        name: "追加",
        args: 64,
        call: list_append,
    },
    TypeMethod {
        kind: "列表",
        name: "取",
        args: 1,
        call: list_get,
    },
    TypeMethod {
        kind: "列表",
        name: "长度",
        args: 0,
        call: list_len,
    },
    TypeMethod {
        kind: "列表",
        name: "完成",
        args: 0,
        call: list_done,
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
        Value::Bool(b) => Ok(i64::from(*b)),
        _ => crate::runtime::core::value::number::to_i64_checked(v, i64::MIN, i64::MAX)
            .map_err(|_| {
                err(format!(
                    "{what}需要整数，实际为：{}",
                    crate::runtime::core::value::convert::any_to_string(v)
                ))
            }),
    }
}

fn text_len(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Str(s) => Ok(Value::number(s.chars().count() as f64)),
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
        Value::List(l) => Ok(Value::number(l.len() as f64)),
        _ => Err(err("列表.数量 的接收者不是列表")),
    }
}

fn map_keys(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Map(m) => Ok(Value::list(m.keys().into_iter().map(Value::Str).collect())),
        _ => Err(err("对象.键列表 的接收者不是对象")),
    }
}

/// 参数转文本：字符串原样，其它值按引擎文本化规则，缺失为空串。
fn arg_text(args: &[Value], i: usize) -> String {
    match args.get(i) {
        Some(Value::Str(s)) => s.clone(),
        Some(other) => crate::runtime::core::value::convert::any_to_string(other),
        None => String::new(),
    }
}

/// 读可选整数参数：缺失或空串返回缺省值，否则必须是整数。
fn arg_int_opt(args: &[Value], i: usize, default: i64) -> Result<i64> {
    let Some(value) = args.get(i) else {
        return Ok(default);
    };
    if matches!(value, Value::Str(s) if s.trim().is_empty()) {
        return Ok(default);
    }
    crate::runtime::core::value::number::to_i64_checked(value, i64::MIN, i64::MAX)
        .map_err(err)
}

/// 读必填整数参数。
fn arg_int_required(args: &[Value], i: usize) -> Result<i64> {
    let Some(value) = args.get(i) else {
        return Err(err("需要整数，实际为：空"));
    };
    if matches!(value, Value::Str(s) if s.trim().is_empty()) || value.is_null() {
        return Err(err("需要整数，实际为：空"));
    }
    crate::runtime::core::value::number::to_i64_checked(value, i64::MIN, i64::MAX)
        .map_err(err)
}

/// `$对象.读 键 [默认值]$`：键不存在返回默认值（缺省空文本）。
fn map_read(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.读 的接收者不是对象"));
    };
    let key = arg_text(args, 0);
    if key.is_empty() {
        return Err(err("字典.读：键不能为空"));
    }
    match m.get(&key) {
        Some(value) => Ok(value),
        None => Ok(args
            .get(1)
            .cloned()
            .unwrap_or_else(|| Value::Str(String::new()))),
    }
}

/// `$对象.写 键 值$`：写入任意值，返回 true。
fn map_write(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.写 的接收者不是对象"));
    };
    let key = arg_text(args, 0);
    if key.is_empty() {
        return Err(err("字典.写：键不能为空"));
    }
    let value = args.get(1).cloned().unwrap_or(Value::Null);
    m.insert(key, value);
    Ok(Value::Bool(true))
}

/// `$对象.删 键$`：删除键，返回是否删掉。
fn map_delete(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.删 的接收者不是对象"));
    };
    let key = arg_text(args, 0);
    if key.is_empty() {
        return Err(err("字典.删：键不能为空"));
    }
    Ok(Value::Bool(m.remove(&key).is_some()))
}

/// `$对象.存在 键$`：键是否存在。
fn map_exists(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.存在 的接收者不是对象"));
    };
    let key = arg_text(args, 0);
    if key.is_empty() {
        return Err(err("字典.存在：键不能为空"));
    }
    Ok(Value::Bool(m.contains_key(&key)))
}

/// `$对象.键$`：按插入顺序返回键数组 JSON 文本。
fn map_key_list(v: &Value, _args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.键 的接收者不是对象"));
    };
    Ok(Value::Str(
        serde_json::to_string(&m.keys()).unwrap_or_else(|_| "[]".to_string()),
    ))
}

/// `$对象.长度$`：键数量。
fn map_len(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Map(m) => Ok(Value::number(m.len() as f64)),
        _ => Err(err("对象.长度 的接收者不是对象")),
    }
}

/// `$对象.清空$`：清空全部键。
fn map_clear(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Map(m) => {
            m.clear();
            Ok(Value::Bool(true))
        }
        _ => Err(err("对象.清空 的接收者不是对象")),
    }
}

/// `$对象.全部$`：返回按插入顺序的 JSON 对象文本快照。
fn map_all(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::Map(_) => Ok(Value::Str(crate::runtime::core::value::convert::any_to_string(v))),
        _ => Err(err("对象.全部 的接收者不是对象")),
    }
}

/// `$对象.原子加 键 [增量]$`：一把锁内完成读-加-写，返回新值。
fn map_atomic_add(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::Map(m) = v else {
        return Err(err("对象.原子加 的接收者不是对象"));
    };
    let key = arg_text(args, 0);
    if key.is_empty() {
        return Err(err("字典.原子加：键不能为空"));
    }
    let delta = arg_int_opt(args, 1, 1)?;
    Ok(Value::number(m.add_int(&key, delta).map_err(err)?))
}

/// 追加值：能按 JSON 解析的文本存结构，其余保持文本。
fn append_value(value: Value) -> Value {
    match value {
        Value::Str(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(json) => crate::runtime::core::value::convert::json_to_value(&json),
            Err(_) => Value::Str(text),
        },
        other => other,
    }
}

/// `$列表.追加 值...$`：末尾追加一个或多个值，返回追加后的长度。
fn list_append(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::List(l) = v else {
        return Err(err("列表.追加 的接收者不是列表"));
    };
    if args.is_empty() {
        return Err(err("列表.追加：缺少要追加的值"));
    }
    let values = args.iter().cloned().map(append_value).collect();
    Ok(Value::number(l.extend(values) as f64))
}

/// `$列表.取 索引$`：按下标取值，支持负索引。
fn list_get(v: &Value, args: &[Value]) -> Result<Value> {
    let Value::List(l) = v else {
        return Err(err("列表.取 的接收者不是列表"));
    };
    let index = arg_int_required(args, 0)?;
    l.get_signed(index).map_err(err)
}

/// `$列表.长度$`：元素个数。
fn list_len(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::List(l) => Ok(Value::number(l.len() as f64)),
        _ => Err(err("列表.长度 的接收者不是列表")),
    }
}

/// `$列表.完成$`：返回 JSON 数组文本快照，列表仍可继续追加。
fn list_done(v: &Value, _args: &[Value]) -> Result<Value> {
    match v {
        Value::List(_) => Ok(Value::Str(crate::runtime::core::value::convert::any_to_string(v))),
        _ => Err(err("列表.完成 的接收者不是列表")),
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
            Value::Map(m) => m.get(part),
            Value::List(l) => part.parse::<usize>().ok().and_then(|i| l.get(i)),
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
