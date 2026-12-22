use super::*;

/// 是否为单行 JSON 数组字面量：`[]` 或顶层含逗号的 `[...]`。
///
/// 单元素 `[x]` 仍按表达式 / 字符串字面量处理（`["文本"]` 是文本，不是列表），
/// 避免改变 `[%变量%]`、`[1]` 这类原有写法。
pub(super) fn is_json_array_literal(text: &str) -> bool {
    let t = text.trim();
    let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    if inner.trim().is_empty() {
        return true;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in inner.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// 是否为 Null 字面量表达式：`[空]` 或带空白的 `[ 空 ]`。
pub(super) fn is_null_literal_expr(s: &str) -> bool {
    s.trim()
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .map_or(false, |inner| inner.trim() == "空")
}

pub fn run_val_set(ctx: &ExecCtx, prefix: &str, value: &str, decl: Decl) {
    run_val_set_typed(ctx, prefix, value, decl, None);
}

/// 带类型标注的赋值（`let 名=类型:值`）；`ty` 为 None 时与 [run_val_set] 等价。
pub fn run_val_set_typed(ctx: &ExecCtx, prefix: &str, value: &str, decl: Decl, ty: Option<&str>) {
    if try_runtime_import(ctx, value) {
        return;
    }
    // 任务体 / `#:` 链式语句：`结束执行 <语句>` 按 defer 登记，不当作赋值表达式。
    if let Some(body) = value.trim().strip_prefix("结束执行 ") {
        let body = body.trim();
        if !body.is_empty() {
            crate::runtime::exec::defer::push(ctx, body.to_string(), ctx.line());
        }
        return;
    }
    if let Some(raw) = crate::lang::syntax::parse_raw_literal(value) {
        put_var_typed(ctx, decl, prefix, Value::Str(raw), ty);
        return;
    }
    let value = unescape_text(value);
    // 兼容：a: 仍是空文本；要存 Null 必须显式写 a:[空]。
    if is_null_literal_expr(&value) {
        put_var_typed(ctx, decl, prefix, Value::Null, ty);
        return;
    }
    if let Some(v) = addr_of_text(ctx, &value) {
        put_var_typed(ctx, decl, prefix, v, ty);
        return;
    }
    if let Some(name) = value
        .trim()
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
    {
        if !name.is_empty() && !name.contains('%') {
            if let Some(v @ Value::Ptr(_)) = ctx.val.get(name) {
                put_var_typed(ctx, decl, prefix, v, ty);
                return;
            }
        }
    }
    if let Some(rest) = value.trim().strip_prefix('@') {
        // `@名{}`：空结构块的单行写法，等价 `@名`（不带字段覆盖）。
        let rest = match rest.trim().strip_suffix("{}") {
            Some(name)
                if !name.is_empty()
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                name
            }
            _ => rest.trim(),
        };
        // `@%变量%`：复制变量里的对象 / JSON 文本（结构块 `键:@%变量%{ … }` 展开后即此形态）。
        if rest.starts_with('%') && rest.ends_with('%') && rest.len() > 2 {
            let inner = &rest[1..rest.len() - 1];
            if !inner.is_empty()
                && !inner.contains('%')
                && !inner.chars().any(char::is_whitespace)
            {
                let v = val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &Value::Str(rest.to_string()),
                );
                let is_struct = match &v {
                    Value::Map(_) | Value::List(_) | Value::Tuple(_) => true,
                    Value::Str(s) => crate::runtime::core::value::convert::is_json(s),
                    _ => false,
                };
                if is_struct {
                    put_var_typed(ctx, decl, prefix, v, ty);
                    return;
                }
            }
        }
        // `@结构体名`：复制 [JSON] 结构体常量；后续参数按字段声明顺序依次填值。
        let parts = split_struct_args(rest);
        if let Some((name, _)) = parts.first() {
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                if let Some(v) = ctx.val.get(name) {
                    let is_struct = match &v {
                        Value::Map(_) | Value::List(_) | Value::Tuple(_) => true,
                        Value::Str(s) => crate::runtime::core::value::convert::is_json(s),
                        _ => false,
                    };
                    if is_struct {
                        let inst = if parts.len() > 1 {
                            fill_json_struct_fields(ctx, v, name, &parts[1..])
                        } else {
                            v
                        };
                        put_var_typed(ctx, decl, prefix, inst, ty);
                        return;
                    }
                }
                // 模板不在作用域（`$执行词库函数` 不跑目标文件头部，库头部的 `[JSON]名`
                // 就没有登记）：按空对象起步，结构块 `@名{ … }` 展开出来的
                // `_结构N:@名` + `_结构N.键::值` 才能照常建对象。否则整块退化成
                // 文本 `_结构N.键::值@名`，调用方拿到的就不是 JSON 了。
                if parts.len() == 1 {
                    put_var_typed(ctx, decl, prefix, Value::map_empty(), ty);
                    return;
                }
            }
        }
    }
    // 单行 JSON 字面量（`变量:{ … }` / `变量:[ … ]`）：按 JSON 框语义求值，
    // 裸 %名% 保留原类型、带引号的 "%名%"（含 "…%名%…" 内嵌）只注入字符串；类实例等非 JSON 值原样保留。
    // `@` 前缀（`变量:@{…}` / `变量:@[…]`）是显式字面量，与 `变量+:@…` 一致：剥掉 `@` 后按同一套规则求值。
    let trimmed = value.trim();
    let literal = trimmed.strip_prefix('@').map(str::trim).unwrap_or(trimmed);
    let json_literal = (literal.starts_with('{') && literal.ends_with('}'))
        || (literal.starts_with('[') && literal.ends_with(']'));
    if json_literal {
        if let Some(v) = new_json_value(ctx, literal) {
            put_var_typed(ctx, decl, prefix, v, ty);
            return;
        }
    }
    let (rt, stop) = runs_val_typed(ctx, &value, prefix, decl, ty);
    if !stop && !ctx.stop() {
        put_var_typed(ctx, decl, prefix, Value::Str(rt), ty);
    }
}

/// 单行空结构块字面量 `@名{}` 里的结构体名；其它写法返回 None。
pub(super) fn empty_struct_literal_name(text: &str) -> Option<&str> {
    let name = text.trim().strip_prefix('@')?.strip_suffix("{}")?;
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
}

/// 按 `[JSON]` 名称取一份结构体副本（对象 / 数组 / JSON 文本），其它类型返回 None。
pub(super) fn struct_copy(ctx: &ExecCtx, name: &str) -> Option<Value> {
    let v = ctx.val.get(name)?;
    match &v {
        Value::Map(_) | Value::List(_) | Value::Tuple(_) => Some(v),
        Value::Str(s) if crate::runtime::core::value::convert::is_json(s) => Some(v),
        _ => None,
    }
}

/// `变量.字段:@…` 右值的结构实例：`@名` / `@名{}` / `@%变量%`。
///
/// 结构块 `键:@名{ … }` 展开成 `变量.键:@名`，这里按结构复制写入字段；
/// 其它写法返回 None，仍走 `$JSON设置` 的文本路径。
pub(super) fn struct_ref_value(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let rest = text.trim().strip_prefix('@')?.trim();
    if rest.starts_with('%') && rest.ends_with('%') && rest.len() > 2 {
        let name = &rest[1..rest.len() - 1];
        if name.is_empty() || name.contains('%') || name.chars().any(char::is_whitespace) {
            return None;
        }
        let v = ctx.val.get(name)?;
        return match &v {
            Value::Map(_) | Value::List(_) | Value::Tuple(_) => Some(v),
            Value::Str(s) if crate::runtime::core::value::convert::is_json(s) => Some(v),
            _ => None,
        };
    }
    let name = rest.strip_suffix("{}").unwrap_or(rest).trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    struct_copy(ctx, name)
}

/// 裸行 `@结构体名 [参数...]`：直接输出实例（名称必须是当前作用域里的结构体常量）。
/// 用于 `let 临时:@结构体名 参数...` 紧跟 `%临时%` 的等价简写；普通文本里的 `@名字` 不受影响。
pub(super) fn bare_struct_output(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let rest = text.trim().strip_prefix('@')?;
    if rest.contains(['{', '}']) {
        return None;
    }
    let parts = split_struct_args(rest);
    let (name, _) = parts.first()?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let template = struct_copy(ctx, name)?;
    if parts.len() > 1 {
        Some(fill_json_struct_fields(ctx, template, name, &parts[1..]))
    } else {
        Some(template)
    }
}

/// 拆分 `@结构体名` 后面的参数：返回（去引号后的参数, 是否整段被双引号包住）。
/// 引号参数强制按文本写入，用于替代原构建函数里的 `字段::%参数%`。
pub(super) fn split_struct_args(s: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut buf = String::new();
    let mut depth = 0i32;
    let mut in_quote = false;
    let mut escaped = false;
    let mut started = false;
    let mut quoted = false;
    for c in s.chars() {
        if in_quote {
            if escaped {
                match c {
                    'n' => buf.push('\n'),
                    't' => buf.push('\t'),
                    '"' => buf.push('"'),
                    '\\' => buf.push('\\'),
                    other => {
                        buf.push('\\');
                        buf.push(other);
                    }
                }
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_quote = false;
            } else {
                buf.push(c);
            }
            continue;
        }
        match c {
            '"' => {
                if !started {
                    started = true;
                    quoted = true;
                } else {
                    buf.push('"');
                }
                in_quote = true;
            }
            '[' | '{' | '(' => {
                depth += 1;
                started = true;
                buf.push(c);
            }
            ']' | '}' | ')' => {
                depth = (depth - 1).max(0);
                started = true;
                buf.push(c);
            }
            _ if c.is_whitespace() && depth == 0 => {
                if started {
                    out.push((std::mem::take(&mut buf), quoted));
                    started = false;
                    quoted = false;
                }
            }
            _ => {
                started = true;
                buf.push(c);
            }
        }
    }
    if escaped {
        buf.push('\\');
    }
    if started {
        out.push((buf, quoted));
    }
    out
}

/// `@结构体名 参数...`：复制结构体常量后，按字段声明顺序把参数填入顶层字段。
/// 带引号参数 / `=` 文本字段按纯文本写入，其余字段按 JSON 值尝试解析。
pub(super) fn fill_json_struct_fields(
    ctx: &ExecCtx,
    template: Value,
    name: &str,
    args: &[(String, bool)],
) -> Value {
    use crate::lang::types::Type;
    let mut inst = match &template {
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => template,
        },
        _ => template,
    };
    // 没有字段元数据时，退化为按常量已有键顺序填值（可选字段不会出现）。
    let fields: Vec<(String, Type)> = match ctx.dic.json_fields.get(name) {
        Some(f) => f.clone(),
        None => match &inst {
            Value::Map(m) => m.keys().map(|k| (k.clone(), Type::Any)).collect(),
            _ => Vec::new(),
        },
    };
    for (i, (raw, quoted)) in args.iter().enumerate() {
        let Some((field, field_ty)) = fields.get(i) else {
            break;
        };
        let arg = eval_arg_text(ctx, raw);
        inst = json_set_value_any(
            inst,
            std::slice::from_ref(field),
            &arg,
            *quoted || json_field_is_text(field_ty),
        );
    }
    inst
}

/// 字段是否为纯文本：`=` 声明的字段 / 显式文本类型按文本写入，不做 JSON 解析。
pub(super) fn json_field_is_text(ty: &crate::lang::types::Type) -> bool {
    match ty {
        crate::lang::types::Type::Text => true,
        crate::lang::types::Type::Optional(inner) => json_field_is_text(inner),
        _ => false,
    }
}

pub(super) fn run_num_operand(ctx: &ExecCtx, vs: &str) -> Value {
    if vs.len() > 2 && vs.starts_with('%') && vs.ends_with('%') {
        let name = &vs[1..vs.len() - 1];
        if !name.contains('%') {
            if let Some(v) = ctx.val.get(name) {
                return v;
            }
        }
    }
    let c = count_text(ctx, vs);
    runs(ctx, &any_to_string(&c))
}

/// 读变量（按名，走词法作用域链）。
pub(super) fn load_var(ctx: &ExecCtx, name: &str) -> Option<Value> {
    ctx.val.get(name)
}

/// 追加值：`@{...}` / `@[...]` 是显式对象 / 数组字面量，剥掉 `@` 后按结构追加；
/// 其余仍按 JSON 文本推断（`{"x":1}` 同样入结构），推断不出就存文本。
///
/// 只有 `+:` 走这里，`+::` 强制文本，不剥 `@`。
pub(super) fn json_literal_or_text(text: &str) -> Value {
    if let Some(body) = text.strip_prefix('@') {
        // `@` 是显式字面量：`@{…}` / `@[…]` 按结构，`1` / `true` 这类标量也按 JSON 值；
        // 解析不出（`ok` / 变量里的普通文本）就去掉 `@` 存文本。
        return json_value_or_text(body);
    }
    is_json_result(text).unwrap_or_else(|| Value::Str(text.to_string()))
}

/// 整段文本按 JSON 解析成任意值（对象 / 数组 / 数字 / 布尔 / null / 字符串），解析不出返回文本。
pub(super) fn json_value_or_text(text: &str) -> Value {
    let t = text.trim();
    if t.is_empty() {
        return Value::Str(text.to_string());
    }
    match serde_json::from_str::<serde_json::Value>(t) {
        Ok(v) => crate::runtime::core::value::convert::json_to_value(&v),
        Err(_) => Value::Str(text.to_string()),
    }
}

pub(super) fn run_simple_assign(ctx: &ExecCtx, v_type: i8, prefix: &str, suffix: &str, decl: Decl) -> bool {
    match v_type {
        1 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_sub(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Ok(None) => {}
                Err(e) => return fail_arith(ctx, e),
            }
        }
        2 | 9 => {
            // `+::` 追加时值一律按纯文本存，不把 `{...}` / `[...]` 解析成 JSON 结构。
            let force_string = v_type == 9;
            // `+:@结构名 参数...`：按结构体模板复制并填值后整体追加，与 `变量:@结构名 参数...` 等价。
            let struct_inst = if force_string {
                None
            } else {
                bare_struct_output(ctx, suffix.trim())
            };
            let is_struct = struct_inst.is_some();
            let right = struct_inst.unwrap_or_else(|| run_num_operand(ctx, suffix));
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            if left.is_tuple() {
                return fail_arith(ctx, "参数组（元组）不可追加".to_string());
            }
            let json_text = match &left {
                Value::Str(s) => Some(s.clone()),
                Value::List(_) | Value::Map(_) => Some(any_to_string(&left)),
                _ => None,
            };
            if let Some(s) = json_text {
                if let Some(j) = is_json_result(&s) {
                    let add = any_to_string(&right);
                    // JSON 对象 / 数组按结构追加，其余仍按文本；`+::` 强制按文本。
                    let add_value = if force_string {
                        Value::Str(add)
                    } else if is_struct {
                        right.clone()
                    } else {
                        json_literal_or_text(&add)
                    };
                    match j {
                        Value::List(l) => {
                            let mut list = (*l).clone();
                            list.push(add_value);
                            if let Ok(js) = serde_json::to_string(&crate::runtime::core::value::convert::value_to_json(
                                &Value::list(list),
                            )) {
                                put_var(ctx, decl, prefix, Value::Str(js));
                                return true;
                            }
                        }
                        Value::Map(m) => {
                            let mut mm = (*m).clone();
                            mm.insert(mm.len().to_string(), add_value);
                            if let Ok(js) =
                                serde_json::to_string(&crate::runtime::core::value::convert::value_to_json(&Value::map(mm)))
                            {
                                put_var(ctx, decl, prefix, Value::Str(js));
                                return true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            match num_add(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Err(e) => return fail_arith(ctx, e),
                Ok(None) => {
                    let mut buf = match left {
                        Value::Str(s) => s,
                        other => concat_left_str(&other),
                    };
                    buf.push_str(&any_to_string(&right));
                    put_var(ctx, decl, prefix, Value::Str(buf));
                }
            }
        }
        7 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_mul(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Err(e) => return fail_arith(ctx, e),
                Ok(None) => {
                    if let Some(n) = crate::runtime::core::value::number::as_number_coerced(&right) {
                        if !num_traits::Signed::is_negative(&n) {
                            let times = crate::runtime::core::value::number::to_usize_checked(&right)
                                .unwrap_or(usize::MAX);
                            match crate::security::limits::repeat_str(&concat_left_str(&left), times) {
                                Ok(text) => put_var(ctx, decl, prefix, Value::Str(text)),
                                Err(e) => return fail_arith(ctx, e),
                            }
                        }
                    }
                }
            }
        }
        8 => {
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            let right = run_num_operand(ctx, suffix);
            match num_div(&left, &right) {
                Ok(Some(res)) => put_var(ctx, decl, prefix, res),
                Ok(None) => {}
                Err(e) => return fail_arith(ctx, e),
            }
        }
        5 => {
            put_var(ctx, decl, prefix, Value::Str(suffix.to_string()));
        }
        10 => {
            // `变量:new $类名 参数...$`：右值整段是构造调用。
            let Some(mut parts) = whole_call_args(suffix.trim()) else {
                return false;
            };
            parts.insert(0, "new".to_string());
            let args = Args::from_strings(parts);
            match new_class_instance(ctx, &args, false) {
                Ok(v) => put_var(ctx, decl, prefix, v),
                Err(e) => {
                    let text = handle_func_error(ctx, "new", &e.message, false);
                    put_var(ctx, decl, prefix, Value::Str(text));
                }
            }
        }
        _ => return false,
    }
    true
}

pub fn json_set_value(data: Value, keys: &[String], dvalue: &str, str_: bool) -> Value {
    json_set_value_any(data, keys, &Value::Str(dvalue.to_string()), str_)
}

/// 同 [json_set_value]，但值可以是真实结构（原样 JSON 框 / 类实例等）： 非字符串值按原值写入，字符串仍按 str_ 决定是否解析为 JSON。
pub fn json_set_value_any(data: Value, keys: &[String], dvalue: &Value, str_: bool) -> Value {
    if keys.is_empty() {
        return data;
    }
    let leaf = || json_leaf_value(dvalue, str_);
    match &data {
        Value::Map(m) => {
            let mut mm = (**m).clone();
            let key = &keys[0];
            if keys.len() == 1 {
                mm.insert(key.clone(), leaf());
            } else {
                let child = mm.get(key).cloned().unwrap_or(Value::Null);
                let child = if child.is_null() {
                    if keys[1].parse::<i64>().is_ok() {
                        Value::list(Vec::new())
                    } else {
                        Value::map_empty()
                    }
                } else {
                    child
                };
                mm.insert(
                    key.clone(),
                    json_set_value_any(child, &keys[1..], dvalue, str_),
                );
            }
            Value::map(mm)
        }
        Value::List(l) => {
            if let Ok(idx) = keys[0].parse::<usize>() {
                let mut list = (**l).clone();
                while idx >= list.len() {
                    list.push(Value::Null);
                }
                if keys.len() == 1 {
                    list[idx] = leaf();
                } else {
                    let child = list[idx].clone();
                    let child = if child.is_null() {
                        if keys[1].parse::<i64>().is_ok() {
                            Value::list(Vec::new())
                        } else {
                            Value::map_empty()
                        }
                    } else {
                        child
                    };
                    list[idx] = json_set_value_any(child, &keys[1..], dvalue, str_);
                }
                return Value::list(list);
            }
            data.clone()
        }
        _ => data.clone(),
    }
}

/// 写入 / 追加用的叶子值：`str_` 强制文本，字符串按 JSON 解析（解析不出退回文本）。
pub(super) fn json_leaf_value(dvalue: &Value, str_: bool) -> Value {
    if str_ {
        return Value::Str(crate::runtime::core::value::convert::any_to_string(dvalue));
    }
    match dvalue {
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => Value::Str(s.clone()),
        },
        other => other.clone(),
    }
}

/// 同 [json_set_value_any]，但把值追加进路径末端：字段不存在时新建单元素数组，
/// 已有数组 push、对象按数字键追加、文本按文本拼接。
pub fn json_append_value_any(data: Value, keys: &[String], dvalue: &Value, str_: bool) -> Value {
    if keys.is_empty() {
        return data;
    }
    let leaf = json_leaf_value(dvalue, str_);
    match &data {
        Value::Map(m) => {
            let mut mm = (**m).clone();
            let key = &keys[0];
            if keys.len() == 1 {
                let cur = mm.get(key).cloned().unwrap_or(Value::Null);
                mm.insert(key.clone(), json_append_into(cur, leaf));
            } else {
                let child = mm.get(key).cloned().unwrap_or(Value::Null);
                let child = if child.is_null() {
                    if keys[1].parse::<i64>().is_ok() {
                        Value::list(Vec::new())
                    } else {
                        Value::map_empty()
                    }
                } else {
                    child
                };
                mm.insert(
                    key.clone(),
                    json_append_value_any(child, &keys[1..], dvalue, str_),
                );
            }
            Value::map(mm)
        }
        Value::List(l) => {
            if let Ok(idx) = keys[0].parse::<usize>() {
                let mut list = (**l).clone();
                while idx >= list.len() {
                    list.push(Value::Null);
                }
                if keys.len() == 1 {
                    let cur = std::mem::replace(&mut list[idx], Value::Null);
                    list[idx] = json_append_into(cur, leaf);
                } else {
                    let child = list[idx].clone();
                    let child = if child.is_null() {
                        if keys[1].parse::<i64>().is_ok() {
                            Value::list(Vec::new())
                        } else {
                            Value::map_empty()
                        }
                    } else {
                        child
                    };
                    list[idx] = json_append_value_any(child, &keys[1..], dvalue, str_);
                }
                return Value::list(list);
            }
            data.clone()
        }
        _ => data.clone(),
    }
}

/// 追加到已有值：数组 push、对象按数字键插入、文本拼接；空值新建单元素数组。
pub(super) fn json_append_into(cur: Value, add: Value) -> Value {
    match cur {
        Value::Null => Value::list(vec![add]),
        Value::List(l) => {
            let mut list = (*l).clone();
            list.push(add);
            Value::list(list)
        }
        Value::Map(m) => {
            let mut mm = (*m).clone();
            mm.insert(mm.len().to_string(), add);
            Value::map(mm)
        }
        other => Value::Str(format!(
            "{}{}",
            any_to_string(&other),
            any_to_string(&add)
        )),
    }
}

/// 原样 JSON 框：解析成真实结构（Map / List / Int / …），占位符按变量值填入。
pub fn new_json_value(ctx: &ExecCtx, json_str: &str) -> Option<Value> {
    let mut injected: Vec<Value> = Vec::new();
    let prepared = substitute_bare_placeholders(json_str, &ctx.val, &mut injected);
    let parsed: serde_json::Value = serde_json::from_str(&prepared).ok()?;
    Some(apply_json_placeholders(
        crate::runtime::core::value::convert::json_to_value(&parsed),
        &ctx.val,
        &injected,
    ))
}

/// 内部哨兵串：字符串外的 %变量% 先换成它在 injected 里的下标（保持 JSON 合法）。
pub(super) fn json_sentinel(idx: usize) -> String {
    format!("__NEBULA_NV_{}__", idx)
}

/// 占位变量名：非空，且不含空白 / JSON 结构字符。
pub(super) fn valid_placeholder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(|c| {
            c.is_whitespace() || matches!(c, '%' | '"' | '{' | '}' | '[' | ']' | ',' | ':')
        })
}

/// 扫描 JSON 文本，把字符串外的 %变量% 换成哨兵串，变量值另存进 injected； 解析后再回填，从而能保留类实例 / 指针等非 JSON 值。
pub(super) fn substitute_bare_placeholders(text: &str, val: &DicVal, injected: &mut Vec<Value>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '%' {
            if let Some(off) = chars[i + 1..].iter().position(|&x| x == '%') {
                let name: String = chars[i + 1..i + 1 + off].iter().collect();
                if valid_placeholder_name(&name) {
                    injected.push(json_placeholder_value(val, &name));
                    out.push('"');
                    out.push_str(&json_sentinel(injected.len() - 1));
                    out.push('"');
                    i += off + 2;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 变量 → 占位值：整数 / JSON 文本自动展开，其余类型原样保留。
pub(super) fn json_placeholder_value(val: &DicVal, name: &str) -> Value {
    match val.get(name) {
        Some(Value::Str(s)) => {
            if let Some(n) = crate::runtime::core::value::number::parse(s.as_str()) {
                if crate::runtime::core::value::number::is_safe_int(&n) {
                    return Value::number(n);
                }
            }
            if let Some(j) = is_json_result(&s) {
                return j;
            }
            Value::Str(s)
        }
        Some(v) => v,
        None => Value::Str(format!("%{}%", name)),
    }
}

/// 解析后回填哨兵（不带引号的类型注入）与字符串内 "%变量%" / "s%变量%"（字符串注入）。
pub(super) fn apply_json_placeholders(v: Value, val: &DicVal, injected: &[Value]) -> Value {
    match v {
        Value::Str(s) => {
            if let Some(idx) = s
                .strip_prefix("__NEBULA_NV_")
                .and_then(|t| t.strip_suffix("__"))
                .and_then(|n| n.parse::<usize>().ok())
            {
                if let Some(x) = injected.get(idx) {
                    return x.clone();
                }
            }
            if let Some(key) = json_placeholder_key(&s, "s%") {
                if let Some(raw) = val.get(key) {
                    return Value::Str(any_to_string(&raw));
                }
                return Value::Str(s);
            }
            // 字符串内嵌 `%变量%`（如 `"ok %a%"`）按变量文本替换；变量不存在时保留原样。
            if s.contains('%') {
                return Value::Str(interpolate_json_string(&s, val));
            }
            Value::Str(s)
        }
        Value::Map(m) => Value::Map(Arc::new(
            m.iter()
                .map(|(k, x)| (k.clone(), apply_json_placeholders(x.clone(), val, injected)))
                .collect(),
        )),
        Value::List(l) => Value::List(Arc::new(
            l.iter()
                .map(|x| apply_json_placeholders(x.clone(), val, injected))
                .collect(),
        )),
        other => other,
    }
}

/// 原样 JSON 框的文本形态（结构序列化为 JSON 文本）。
pub fn new_json(ctx: &ExecCtx, json_str: &str) -> String {
    match new_json_value(ctx, json_str) {
        Some(v) => any_to_string(&v),
        None => "error".to_string(),
    }
}

/// 原样 JSON 框里的 "%变量%" / "s%变量%" 占位：取出变量名。
pub(super) fn json_placeholder_key<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.strip_prefix(prefix)?.strip_suffix('%')
}

/// 替换字符串内嵌的 `%变量%`（含纯占位）；变量不存在时保留原样。
pub(super) fn interpolate_json_string(s: &str, val: &DicVal) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(off) = chars[i + 1..].iter().position(|&c| c == '%') {
                let name: String = chars[i + 1..i + 1 + off].iter().collect();
                if valid_placeholder_name(&name) {
                    if let Some(v) = val.get(&name) {
                        out.push_str(&any_to_string(&v));
                        i += off + 2;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 模式绑定文本转 Nebula 值：数字/布尔/null 还原为类型值，其余保留文本。
pub(super) fn bound_value(text: &str) -> Value {
    if let Some(f) = crate::runtime::core::value::number::parse(text) {
        return Value::number(f);
    }
    match text {
        "真" => Value::Bool(true),
        "假" => Value::Bool(false),
        "空" => Value::Null,
        _ => Value::Str(text.to_string()),
    }
}
