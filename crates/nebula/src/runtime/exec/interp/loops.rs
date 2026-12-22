use super::*;

/// 按触发词匹配词条。
pub fn run_for(
    list: &[Arc<BuildDic>],
    trigger: &str,
    run_num: usize,
) -> Option<(Vec<String>, String, usize)> {
    for (i, item) in list.iter().enumerate().skip(run_num) {
        let t = &item.trigger;
        if crate::runtime::core::model::is_plain_trigger(t) {
            if trigger == t {
                return Some((item.text.clone(), t.clone(), i));
            }
            continue;
        }
        if let Ok(re) = regex::Regex::new(&format!("^{}$", t)) {
            if re.is_match(trigger) {
                return Some((item.text.clone(), t.clone(), i));
            }
        }
    }
    None
}

/// 使用预构建触发词索引匹配。
pub fn run_for_indexed(
    idx: &crate::runtime::core::model::TriggerIndex,
    list: &[Arc<BuildDic>],
    trigger: &str,
    run_num: usize,
) -> Option<(Vec<String>, String, usize)> {
    if run_num >= list.len() {
        return None;
    }
    let mut best = list.len();
    if let Some(is) = idx.plain.get(trigger) {
        for &i in is {
            if i >= run_num {
                best = i;
                break;
            }
        }
    }
    for &i in &idx.regex {
        if i < run_num {
            continue;
        }
        if i >= best {
            break;
        }
        if let Ok(re) = regex::Regex::new(&format!("^{}$", list[i].trigger)) {
            if re.is_match(trigger) {
                best = i;
                break;
            }
        }
    }
    if best >= list.len() {
        return None;
    }
    let item = &list[best];
    Some((item.text.clone(), item.trigger.clone(), best))
}

pub(super) fn for_each_init(ctx: &ExecCtx, frames: &mut Vec<FeFrame>, depth: usize, text: &str) -> i64 {
    let rest = text.strip_prefix(crate::lang::syntax::EACH_OPEN).unwrap_or("");
    let (value_name, value_expr) = match rest.find('=') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    let (v1, v2) = match value_name.find(',') {
        Some(i) => (value_name[..i].to_string(), value_name[i + 1..].to_string()),
        None => (value_name.to_string(), "_".to_string()),
    };
    while frames.len() <= depth {
        frames.push(FeFrame {
            v1: "_".to_string(),
            v2: "_".to_string(),
            items: Vec::new(),
        });
    }
    frames[depth].v1 = v1;
    frames[depth].v2 = v2;
    frames[depth].items = Vec::new();

    if !value_expr.is_empty() {
        // 参数组（元组）不是 JSON 文本，先按原值展开成「下标 → 元素」。
        if let Some(items) = tuple_items_of(ctx, value_expr) {
            frames[depth].items = items;
            return frames[depth].items.len() as i64;
        }
        // 纯 `%名%` 的真实列表保留任务对象等非 JSON 元素，避免字符串化后丢失句柄。
        if let Some(items) = task_list_items_of(ctx, value_expr) {
            frames[depth].items = items;
            return frames[depth].items.len() as i64;
        }
        let run_text = any_to_string(&runs(ctx, &any_to_string(&count_text(ctx, value_expr))));
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(&run_text) {
            let items = match j {
                serde_json::Value::Object(o) => o
                    .iter()
                    .map(|(k, v)| {
                        let s = match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        (Value::Str(k.clone()), Value::Str(s))
                    })
                    .collect(),
                serde_json::Value::Array(a) => a
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let s = match v {
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        (Value::number(i as f64), Value::Str(s))
                    })
                    .collect(),
                _ => Vec::new(),
            };
            frames[depth].items = items;
        }
    }
    frames[depth].items.len() as i64
}

/// 纯 `%名%` 变量的真实列表含任务对象时按原值展开（其余元素保持原有字符串化规则）。
fn task_list_items_of(ctx: &ExecCtx, expr: &str) -> Option<Vec<(Value, Value)>> {
    let name = pure_var_name(expr)?;
    let Value::List(items) = ctx.val.get(&name)? else {
        return None;
    };
    if !items.iter().any(|v| matches!(v, Value::Task(_))) {
        return None;
    }
    Some(
        items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let value = match v {
                    Value::Task(_) => v,
                    Value::Str(s) => Value::Str(s),
                    Value::Number(n) => Value::Str(crate::runtime::core::value::number::fmt(&n)),
                    Value::Bool(b) => Value::Str(if b { "true" } else { "false" }.to_string()),
                    Value::Null => Value::Str("null".to_string()),
                    other => Value::Str(any_to_string(&other)),
                };
                (Value::number(i as f64), value)
            })
            .collect(),
    )
}

fn pure_var_name(expr: &str) -> Option<String> {
    let trimmed = expr.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 3 || chars[0] != '%' || chars[chars.len() - 1] != '%' {
        return None;
    }
    let name: String = chars[1..chars.len() - 1].iter().collect();
    if name.contains('%') {
        return None;
    }
    Some(name)
}

/// `遍历` 头里的纯 `%名%`：变量是参数组时直接返回「下标 → 元素文本」，
/// 避免先渲染成 `(A, B)` 再按 JSON 解析而丢掉全部元素。
pub(super) fn tuple_items_of(ctx: &ExecCtx, expr: &str) -> Option<Vec<(Value, Value)>> {
    let name = pure_var_name(expr)?;
    let Value::Tuple(items) = ctx.val.get(&name)? else {
        return None;
    };
    Some(
        items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let text = match v {
                    Value::Str(s) => s.clone(),
                    other => any_to_string(other),
                };
                (Value::number(i as f64), Value::Str(text))
            })
            .collect(),
    )
}

pub(super) fn for_each_next(ctx: &ExecCtx, frames: &mut [FeFrame], depth: usize, idx: i64) -> bool {
    if depth >= frames.len() {
        return false;
    }
    let f = &frames[depth];
    if idx < 0 || idx as usize >= f.items.len() {
        return false;
    }
    let (key, value) = f.items[idx as usize].clone();
    let (v1, v2) = (f.v1.clone(), f.v2.clone());
    ctx.val.scope.set_local(&v1, key);
    ctx.val.scope.set_local(&v2, value);
    true
}
