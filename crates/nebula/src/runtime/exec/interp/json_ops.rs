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

/// 是否为 Null 字面量表达式：`null`、`[空]` / `[ 空 ]`、`[null]`。
pub(super) fn is_null_literal_expr(s: &str) -> bool {
    let t = s.trim();
    if t == "null" {
        return true;
    }
    t.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .map_or(false, |inner| matches!(inner.trim(), "空" | "null"))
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
    // 兼容：a: 仍是空文本；要存 Null 写 a:null 或 a:[空]。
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
                    put_var_typed(ctx, decl, prefix, crate::runtime::core::value::copy_value(&v), ty);
                    return;
                }
            }
        }
        // `@结构体名`：复制 [JSON] 结构体常量并挂上结构体类型；参数按字段声明顺序填值。
        let parts = split_struct_args(rest);
        if let Some((name, _)) = parts.first() {
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                match instantiate_struct(ctx, name, &parts[1..]) {
                    Ok(Some(v)) => {
                        put_var_typed(ctx, decl, prefix, v, ty);
                        return;
                    }
                    Ok(None) => {
                        // 模板不在作用域且没有字段元数据（`$执行词库函数` 不跑目标文件头部）：
                        // 按空对象起步，结构块 `@名{ … }` 展开出来的 `_结构N:@名` +
                        // `_结构N.键::值` 才能照常建对象，不会退化成文本。
                        if parts.len() == 1 {
                            put_var_typed(ctx, decl, prefix, Value::map_empty(), ty);
                            return;
                        }
                    }
                    Err(e) => {
                        handle_func_error(ctx, name, &crate::lang::types::encode_error(&e), false);
                        return;
                    }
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

/// 值是否可作为 `[JSON]` 结构体模板（对象 / 数组 / 合法 JSON 文本）。
fn is_struct_value(v: &Value) -> bool {
    match v {
        Value::Map(_) | Value::List(_) | Value::Tuple(_) => true,
        Value::Str(s) => crate::runtime::core::value::convert::is_json(s),
        _ => false,
    }
}

/// 取结构体字段描述：`[JSON]` 声明字段为骨架，模板默认值的实际类型更具体时细化
/// （如 `键:%变量%` 推断成文本、运行时模板值是对象 / 数组）。
pub(super) fn build_struct_schema(
    ctx: &ExecCtx,
    name: &str,
    template: &Value,
) -> Option<std::sync::Arc<crate::runtime::core::value::struct_schema::StructSchema>> {
    use crate::lang::types::{type_of_value, Type};
    use crate::runtime::core::value::struct_schema::StructSchema;
    let parsed = match template {
        Value::Str(s) => crate::runtime::core::value::convert::is_json_result(s)
            .unwrap_or_else(|| template.clone()),
        other => other.clone(),
    };
    if let (Some(declared), Value::Map(m)) = (ctx.dic.json_fields.get(name), &parsed) {
        let observed: Vec<(String, Type)> = m
            .iter()
            .map(|(k, v)| (k, type_of_value(&v)))
            .collect();
        let fields = merge_record_fields(declared, &observed);
        return Some(StructSchema::new(name, fields));
    }
    if let Some(declared) = ctx.dic.json_fields.get(name) {
        return Some(StructSchema::new(name, declared.clone()));
    }
    if let Value::Map(m) = parsed {
        let fields = m
            .iter()
            .map(|(k, v)| (k, crate::lang::types::type_of_value(&v)))
            .collect();
        return Some(StructSchema::new(name, fields));
    }
    None
}

/// 声明字段为骨架、模板实际值类型细化：声明是 Optional / Union / 列表 / 结构时保留约束。
fn merge_record_fields(
    declared: &[(String, crate::lang::types::Type)],
    observed: &[(String, crate::lang::types::Type)],
) -> Vec<(String, crate::lang::types::Type)> {
    let mut out: Vec<(String, crate::lang::types::Type)> = Vec::with_capacity(declared.len());
    for (name, ty) in declared {
        let refined = match observed.iter().find(|(n, _)| n == name) {
            Some((_, obs)) => refine_field_type(ty, obs),
            None => ty.clone(),
        };
        out.push((name.clone(), refined));
    }
    for (name, ty) in observed {
        if !out.iter().any(|(n, _)| n == name) {
            out.push((name.clone(), ty.clone()));
        }
    }
    out
}

fn refine_field_type(
    declared: &crate::lang::types::Type,
    observed: &crate::lang::types::Type,
) -> crate::lang::types::Type {
    use crate::lang::types::Type;
    match declared {
        Type::Optional(inner) => Type::Optional(Box::new(refine_field_type(inner, observed))),
        Type::Union(_) => declared.clone(),
        Type::Any => observed.clone(),
        Type::Text => match observed {
            Type::Text => Type::Text,
            Type::Record(fields) if fields.is_empty() => Type::Text,
            other => other.clone(),
        },
        Type::List(inner) => match observed {
            Type::List(obs) if !matches!(obs.as_ref(), Type::Any) => {
                Type::List(Box::new(refine_field_type(inner, obs)))
            }
            _ => declared.clone(),
        },
        Type::Record(fields) if !fields.is_empty() => match observed {
            Type::Record(obs) => Type::Record(merge_record_fields(fields, obs)),
            _ => declared.clone(),
        },
        _ => declared.clone(),
    }
}

/// 复制 `[JSON]` 结构体模板并挂上类型（保持旧模板语义，允许缺必填字段）。
pub(super) fn struct_copy(ctx: &ExecCtx, name: &str) -> Option<Value> {
    instantiate_struct(ctx, name, &[]).ok().flatten()
}

/// 实例化 `@结构体名 [参数...]`：复制模板、挂上 schema、按字段声明顺序填值并校验。
/// 返回 `Ok(None)` 表示名称既不是当前作用域模板也不是已声明结构体。
pub(super) fn instantiate_struct(
    ctx: &ExecCtx,
    name: &str,
    args: &[(String, bool)],
) -> std::result::Result<Option<Value>, String> {
    use crate::runtime::core::value::struct_schema::{
        attach_loose, bind_typed_value, coerce_text_leaf,
    };
    let template_raw = ctx
        .val
        .get(name)
        .filter(is_struct_value);
    if template_raw.is_none() && !ctx.dic.json_fields.contains_key(name) {
        return Ok(None);
    }
    let mut base = match &template_raw {
        Some(v) => crate::runtime::core::value::copy_value(v),
        None => Value::map_empty(),
    };
    if let Value::Str(s) = &base {
        if let Some(parsed) = crate::runtime::core::value::convert::is_json_result(s) {
            base = parsed;
        }
    }
    let schema_ref = template_raw.as_ref().unwrap_or(&base);
    let Some(schema) = build_struct_schema(ctx, name, schema_ref) else {
        if args.is_empty() {
            return Ok(Some(base));
        }
        return Err(format!("结构体「{}」不是对象，不能按位置填值", name));
    };
    if !matches!(base, Value::Map(_)) {
        if args.is_empty() {
            return Ok(Some(base));
        }
        return Err(format!("结构体「{}」不是对象，不能按位置填值", name));
    }
    base = attach_loose(base, schema.clone());
    if let Value::Map(m) = &base {
        for (i, (raw, quoted)) in args.iter().enumerate() {
            let Some((field, field_ty)) = schema.fields.get(i) else {
                return Err(format!(
                    "结构体「{}」只有 {} 个字段，多出参数「{}」",
                    name,
                    schema.fields.len(),
                    raw
                ));
            };
            let arg = eval_arg_text(ctx, raw);
            let force_text = *quoted || json_field_is_text(field_ty);
            let leaf = json_leaf_value(&arg, force_text);
            let leaf = coerce_text_leaf(leaf, field_ty);
            let bound = bind_typed_value(leaf, field_ty)
                .map_err(|e| format!("结构体「{}」字段「{}」{}", name, field, e))?;
            m.insert(field.clone(), bound);
        }
    }
    Ok(Some(base))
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
            Value::Map(_) | Value::List(_) | Value::Tuple(_) => Some(crate::runtime::core::value::copy_value(&v)),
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
pub(super) fn bare_struct_output(
    ctx: &ExecCtx,
    text: &str,
) -> Option<std::result::Result<Value, String>> {
    let rest = text.trim().strip_prefix('@')?;
    if rest.contains(['{', '}']) {
        return None;
    }
    let parts = split_struct_args(rest);
    let (name, _) = parts.first()?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let has_template = ctx.val.get(name).is_some_and(|v| is_struct_value(&v));
    if !has_template {
        return None;
    }
    Some(instantiate_struct(ctx, name, &parts[1..]).map(|v| v.unwrap_or(Value::Null)))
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
            // 数组 `-:`：从末尾删除指定数量元素（数量可插值，超过长度删光）；
            // 对象 `-:`：删除指定键（右值求值后的文本作键名）。
            let container = match &left {
                Value::List(_) | Value::Map(_) => Some(left.clone()),
                Value::Str(s) => is_json_result(s),
                _ => None,
            };
            if let Some(target) = container {
                match &target {
                    Value::List(l) => {
                        let text = any_to_string(&right);
                        let raw: i64 = match text.trim().parse::<i64>() {
                            Ok(i) => i,
                            Err(_) => {
                                handle_func_error(
                                    ctx,
                                    "数组删除",
                                    &format!("数量不是整数：{text}"),
                                    false,
                                );
                                return true;
                            }
                        };
                        if raw < 0 {
                            handle_func_error(
                                ctx,
                                "数组删除",
                                &format!("数量不能为负：{raw}"),
                                false,
                            );
                            return true;
                        }
                        let keep = l.len().saturating_sub(raw as usize);
                        l.truncate(keep);
                        put_var(ctx, decl, prefix, target);
                        return true;
                    }
                    Value::Map(m) => {
                        let key = any_to_string(&right);
                        if m.schema().is_some() {
                            if let Err(msg) = crate::runtime::core::value::struct_schema::check_delete_path(
                                &target,
                                std::slice::from_ref(&key),
                            ) {
                                handle_func_error(
                                    ctx,
                                    "JSON删",
                                    &crate::lang::types::encode_error(&msg),
                                    false,
                                );
                                return true;
                            }
                        }
                        m.remove(&key);
                        put_var(ctx, decl, prefix, target);
                        return true;
                    }
                    _ => {}
                }
            }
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
                match bare_struct_output(ctx, suffix.trim()) {
                    Some(Ok(v)) => Some(v),
                    Some(Err(msg)) => {
                        handle_func_error(ctx, "结构体", &crate::lang::types::encode_error(&msg), false);
                        return true;
                    }
                    None => None,
                }
            };
            let is_struct = struct_inst.is_some();
            let null_literal = !force_string && is_null_literal_expr(suffix);
            let right = struct_inst.unwrap_or_else(|| {
                if null_literal {
                    Value::Null
                } else {
                    run_num_operand(ctx, suffix)
                }
            });
            let left = load_var(ctx, prefix).unwrap_or(Value::Null);
            if left.is_tuple() {
                return fail_arith(ctx, "参数组（元组）不可追加".to_string());
            }
            // 任务对象不是 JSON 值：追加进 `[]` 时按原值保存，保留对象句柄。
            if !force_string && !is_struct && matches!(right, Value::Task(_)) {
                if let Value::List(items) = &left {
                    items.push(right);
                    return true;
                }
            }
            let container = match &left {
                Value::List(_) | Value::Map(_) => Some(left.clone()),
                Value::Str(s) => is_json_result(s),
                _ => None,
            };
            if let Some(j) = container {
                let add = any_to_string(&right);
                // JSON 对象 / 数组与 Null 按原值追加，其余仍按文本；`+::` 强制按文本。
                let add_value = if force_string {
                    Value::Str(add)
                } else if is_struct || matches!(right, Value::Null) {
                    right.clone()
                } else {
                    json_literal_or_text(&add)
                };
                match &j {
                    Value::List(l) => {
                        l.push(add_value);
                        put_var(ctx, decl, prefix, j);
                        return true;
                    }
                    Value::Map(m) => {
                        if let Some(schema) = m.schema() {
                            handle_func_error(
                                ctx,
                                "JSON追加",
                                &crate::lang::types::encode_error(&format!(
                                    "{}不能追加元素",
                                    schema.label()
                                )),
                                false,
                            );
                            return true;
                        }
                        let key = m.len().to_string();
                        m.insert(key, add_value);
                        put_var(ctx, decl, prefix, j);
                        return true;
                    }
                    _ => {}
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

pub fn json_set_value(
    data: Value,
    keys: &[String],
    dvalue: &str,
    str_: bool,
) -> std::result::Result<Value, String> {
    json_set_value_any(data, keys, &Value::Str(dvalue.to_string()), str_)
}

/// 把字符串形式的 JSON 容器转成共享句柄；其余值原样返回。
pub fn as_json_container(data: Value) -> Value {
    match &data {
        Value::Map(_) | Value::List(_) => data,
        Value::Str(s) => is_json_result(s).unwrap_or(data),
        _ => data,
    }
}

/// 同 [json_set_value]，但值可以是真实结构（原样 JSON 框 / 类实例等）： 非字符串值按原值写入，字符串仍按 str_ 决定是否解析为 JSON。
///
/// 目标是共享容器（`{}` / `[]`）时原地写入并返回同一句柄；文本形式先解析成句柄再写。
/// 对带结构体类型的值按字段校验：未知键 / 字段类型不符返回错误且不改动原值。
pub fn json_set_value_any(
    data: Value,
    keys: &[String],
    dvalue: &Value,
    str_: bool,
) -> std::result::Result<Value, String> {
    if keys.is_empty() {
        return Ok(data);
    }
    let leaf = json_leaf_value(dvalue, str_);
    let data = as_json_container(data);
    let leaf = crate::runtime::core::value::struct_schema::check_set_path(&data, keys, leaf)?;
    match &data {
        Value::Map(m) => {
            m.set_path(keys, leaf);
            Ok(data)
        }
        Value::List(l) => {
            l.set_path(keys, leaf);
            Ok(data)
        }
        _ => Ok(data),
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
pub fn json_append_value_any(
    data: Value,
    keys: &[String],
    dvalue: &Value,
    str_: bool,
) -> std::result::Result<Value, String> {
    if keys.is_empty() {
        return Ok(data);
    }
    let leaf = json_leaf_value(dvalue, str_);
    let data = as_json_container(data);
    let leaf =
        crate::runtime::core::value::struct_schema::check_append_path(&data, keys, leaf)?;
    match &data {
        Value::Map(m) => {
            m.append_path(keys, leaf);
            Ok(data)
        }
        Value::List(l) => {
            l.append_path(keys, leaf);
            Ok(data)
        }
        _ => Ok(data),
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
        Value::Map(m) => Value::map(
            m.iter()
                .map(|(k, x)| (k, apply_json_placeholders(x, val, injected)))
                .collect(),
        ),
        Value::List(l) => Value::list(
            l.iter()
                .map(|x| apply_json_placeholders(x, val, injected))
                .collect(),
        ),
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
