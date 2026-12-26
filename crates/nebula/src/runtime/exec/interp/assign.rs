use super::*;

/// 隐式赋值（按静态槽）：函数帧内优先本帧 / 块级作用域，可更新包级变量（库模块 / 实例根，
/// 结构体常量除外）；非函数帧按最近定义处，未定义落模块根。
pub(crate) fn put_var_slot(ctx: &ExecCtx, id: u32, val: Value) {
    if crate::runtime::core::value::id_is_underscore(id) {
        return;
    }
    // 仅词库声明了 [JSON] 结构体时才需要名字做常量保护判断，否则不查全局 intern 表。
    let name = if ctx.dic.json_names.is_empty() && ctx.dic.json_fields.is_empty() {
        None
    } else {
        crate::runtime::core::value::name_arc(id)
    };
    // 透明写入：已是指针变量且右值不是指针时，写入目标槽位而不是替换指针本身。
    if !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw_id(id) {
            if ptr.is_var_ptr() && ptr.write_target(val.clone()) {
                return;
            }
        }
    }
    let p = &ctx.val.scope;
    if p.is_call_frame() {
        // 页面脚本块等挂了赋值外层帧的执行帧：仍按「最近定义处」写页面级变量。
        if p.assign_parent().is_some() {
            if p.try_assign_id(id, &val) {
                return;
            }
        } else if p.try_assign_id_within_frame(id, &val) {
            return;
        } else if !name
            .as_deref()
            .is_some_and(|n| ctx.dic.json_names.contains(n))
        {
            // 函数只能更新包级变量（库模块；普通词库为实例根），不写调用方局部帧；
            // `[JSON]` 模板常量不可被裸名覆盖，落本帧。
            let pkg = p
                .nearest_module()
                .unwrap_or_else(|| ctx.val.root());
            if pkg.try_assign_id_within_frame(id, &val) {
                return;
            }
        }
        if crate::lang::strict::enabled() {
            p.set_id(id, val);
        } else {
            p.set_base_id(id, val);
        }
        return;
    }
    // 词库顶层 / 词条正文里的裸名写入同样不能覆盖结构体模板常量
    // （头部生成常量那一轮除外），否则会落到当前执行帧成为局部值。
    if !ctx.dic.in_header.load(std::sync::atomic::Ordering::Relaxed)
        && name
            .as_deref()
            .is_some_and(|n| ctx.dic.json_fields.contains_key(n))
    {
        p.set_base_id(id, val);
        return;
    }
    if p.try_assign_id(id, &val) {
        return;
    }
    if crate::lang::strict::enabled() && ctx.owner.is_none() {
        // 普通词条（非库初始化）在严格模式下也写当前块 / 当前帧，不落模块根。
        p.set_id(id, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set_id(id, val);
    }
}

/// 隐式赋值（按名字）：语义同 [put_var_slot]。
pub(crate) fn put_var_slot_str(ctx: &ExecCtx, key: &str, val: Value) {
    if key.trim() == "_" {
        return;
    }
    // 透明写入：指针变量直接改写目标槽位；右值是指针时按指针本身写入 / 重绑。
    if !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw(key) {
            if ptr.is_var_ptr() && ptr.write_target(val.clone()) {
                return;
            }
        }
    }
    let p = &ctx.val.scope;
    if p.is_call_frame() {
        // 页面脚本块等挂了赋值外层帧的执行帧：仍按「最近定义处」写页面级变量。
        if p.assign_parent().is_some() {
            if p.try_assign(key, &val) {
                return;
            }
        } else if p.try_assign_within_frame(key, &val) {
            return;
        } else if !ctx.dic.json_names.contains(key) {
            // 函数只能更新包级变量（库模块；普通词库为实例根），不写调用方局部帧；
            // `[JSON]` 模板常量不可被裸名覆盖，落本帧。
            let pkg = p
                .nearest_module()
                .unwrap_or_else(|| ctx.val.root());
            if pkg.try_assign_within_frame(key, &val) {
                return;
            }
        }
        if crate::lang::strict::enabled() {
            p.set_local(key, val);
        } else {
            p.set_base_local(key, val);
        }
        return;
    }
    // 词库顶层 / 词条正文里的裸名写入同样不能覆盖结构体模板常量
    // （头部生成常量那一轮除外），否则会落到当前执行帧成为局部值。
    if !ctx.dic.in_header.load(std::sync::atomic::Ordering::Relaxed)
        && ctx.dic.json_fields.contains_key(key)
    {
        p.set_base_local(key, val);
        return;
    }
    if p.try_assign(key, &val) {
        return;
    }
    if crate::lang::strict::enabled() && ctx.owner.is_none() {
        // 普通词条（非库初始化）在严格模式下也写当前块 / 当前帧，不落模块根。
        p.set_local(key, val);
    } else {
        p.nearest_module()
            .unwrap_or_else(|| ctx.val.root())
            .set(key, val);
    }
}

/// 按声明种类把值写入对应作用域： - 隐式声明（[Decl::None]，a:值）：函数帧内优先本帧 / 块级作用域， 可更新包级变量（库模块 / 实例根，结构体常量除外）；词库顶层按最近定义处、未定义落模块根（见 [put_var_slot]）； - [Decl::Var] →…
pub(super) fn put_var(ctx: &ExecCtx, decl: Decl, key: &str, val: Value) {
    if key.trim() == "_" {
        return;
    }
    if let Some(name) = key.strip_prefix('.') {
        // `pub .变量` / `pub const .变量` 带类型标注的写入路径：键带前导点，写入最近库模块并标记公开。
        let module = ctx
            .val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root());
        if !module.is_locked(name) {
            module.set_raw(name, val);
            module.mark_public_var(name);
            if decl == Decl::Const {
                module.set_lock(name, true);
            }
        }
        return;
    }
    if key.starts_with('*') {
        put_ptr_var(ctx, decl, key, val);
        return;
    }
    if decl == Decl::None && !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw(key) {
            if ptr.is_var_ptr() && ptr.write_target(val.clone()) {
                return;
            }
        }
    }
    match decl {
        Decl::Let => {
            decl_frame(ctx).set_local(key, val);
        }
        Decl::Const => {
            let f = decl_frame(ctx);
            f.set_local(key, val);
            f.set_lock(key, true);
        }
        Decl::Var => {
            if ctx.val.scope.is_call_frame() {
                ctx.val.scope.set_base_local(key, val);
            } else {
                decl_frame(ctx).set_local(key, val);
            }
        }
        Decl::None => put_var_slot_str(ctx, key, val),
    }
}

/// 带类型标注的写入：先校验再写；不符时报可捕获的类型错误，变量保持原值。
pub(super) fn put_var_typed(ctx: &ExecCtx, decl: Decl, key: &str, val: Value, ty: Option<&str>) -> bool {
    let Some(raw) = ty else {
        put_var(ctx, decl, key, val);
        return true;
    };
    let parsed = if raw.contains('@') {
        let structs: HashMap<String, crate::lang::types::Type> = ctx
            .dic
            .json_fields
            .iter()
            .map(|(name, fields)| (name.clone(), crate::lang::types::Type::Record(fields.clone())))
            .collect();
        crate::lang::types::parse_type_with_structs(raw, &structs)
    } else {
        crate::lang::types::parse_type(raw)
    };
    let parsed = match parsed {
        Ok(t) => t,
        Err(e) => {
            handle_func_error(
                ctx,
                key,
                &crate::lang::types::encode_error(&format!("变量「{}」类型标注无效：{}", key, e)),
                false,
            );
            return false;
        }
    };
    if let Err(e) = crate::lang::types::check_value(&val, &parsed) {
        handle_func_error(
            ctx,
            key,
            &crate::lang::types::encode_error(&format!("变量「{}」{}", key, e)),
            false,
        );
        return false;
    }
    let val = bind_decl_struct(ctx, raw, &parsed, val);
    put_var(ctx, decl, key, val);
    true
}

/// 类型标注里的结构体名：`@名称` / `@[]名称` / `@名称[]`。
fn struct_ref_name(raw: &str) -> Option<&str> {
    let t = raw.trim().strip_prefix('@')?;
    let t = t.strip_prefix("[]").unwrap_or(t);
    let t = t.strip_suffix("[]").unwrap_or(t).trim();
    (!t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some(t)
}

/// 标注为 `@结构体` 的变量写入时挂上结构体类型，后续字段写入按声明校验。
fn bind_decl_struct(
    ctx: &ExecCtx,
    raw: &str,
    parsed: &crate::lang::types::Type,
    val: Value,
) -> Value {
    use crate::lang::types::Type;
    let Some(name) = struct_ref_name(raw) else {
        return val;
    };
    let fields = match ctx.dic.json_fields.get(name) {
        Some(f) => Some(f.clone()),
        None => match parsed {
            Type::Record(f) if !f.is_empty() => Some(f.clone()),
            Type::List(inner) => match inner.as_ref() {
                Type::Record(f) if !f.is_empty() => Some(f.clone()),
                _ => None,
            },
            _ => None,
        },
    };
    let Some(fields) = fields else {
        return val;
    };
    let bound = crate::runtime::core::value::struct_schema::bind_typed_value(val.clone(), parsed)
        .unwrap_or(val);
    crate::runtime::core::value::struct_schema::label_struct_value(bound, name, &fields)
}

/// 多值解构 `a,b,c:$函数$`：函数返回 JSON 数组时按顺序写入各变量；缺项写空文本。
pub(super) fn assign_multi(ctx: &ExecCtx, decl: Decl, keys: &str, call: &str) {
    let names: Vec<&str> = keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let v = runs(ctx, call.trim());
    if ctx.stop() {
        return;
    }
    let items = match &v {
        Value::List(l) => Some(l.snapshot()),
        Value::Tuple(l) => Some((**l).clone()),
        Value::Str(s) => match is_json_result(s) {
            Some(Value::List(l)) => Some(l.snapshot()),
            _ => None,
        },
        _ => None,
    };
    let Some(items) = items else {
        let mut actual = any_to_string(&v);
        if actual.chars().count() > 40 {
            actual = actual.chars().take(40).collect::<String>() + "…";
        }
        handle_func_error(
            ctx,
            "多值返回",
            &crate::lang::types::encode_error(&format!(
                "多值解构需要函数返回 JSON 数组，实际值「{}」",
                actual
            )),
            false,
        );
        return;
    };
    for (i, name) in names.iter().enumerate() {
        let text = items.get(i).map(any_to_string).unwrap_or_default();
        put_var(ctx, decl, name, Value::Str(text));
    }
}

/// 同值多赋 `a,b,c:值`：右值只求值一次，按普通赋值语义写入每个变量。
pub(super) fn assign_same(ctx: &ExecCtx, decl: Decl, keys: &str, value: &str) {
    let names: Vec<&str> = keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    // `_` 写入会被丢弃、读不回来，用第一个真实变量求值后再复制。
    let Some(anchor) = names.iter().find(|name| **name != "_") else {
        if let Some(first) = names.first() {
            run_val_set(ctx, first, value, decl);
        }
        return;
    };
    run_val_set(ctx, anchor, value, decl);
    if ctx.stop() {
        return;
    }
    let Some(v) = ctx.val.get(anchor) else {
        return;
    };
    for name in &names {
        if *name != *anchor {
            put_var(ctx, decl, name, v.clone());
        }
    }
}
