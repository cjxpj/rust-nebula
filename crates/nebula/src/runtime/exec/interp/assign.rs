use super::*;

use std::sync::Arc;

use crate::lang::types::{self, Type};
use crate::runtime::core::value::PtrRef;

/// 解析声明处的类型标注；`@结构体` 引用按当前词库 `[JSON]` 字段表展开。
pub(super) fn parse_decl_type(ctx: &ExecCtx, raw: &str) -> std::result::Result<Type, String> {
    if types::split_type_top_level(raw.trim(), ',').len() > 1 {
        return Err("逗号只用于分割多值返回，不能写在变量类型声明中".to_string());
    }
    let ty = if raw.contains('@') {
        let structs: HashMap<String, Type> = ctx
            .dic
            .json_fields
            .iter()
            .map(|(name, fields)| (name.clone(), Type::Record(fields.clone())))
            .collect();
        types::parse_type_with_structs(raw, &structs)?
    } else {
        types::parse_type(raw)?
    };
    if matches!(ty, Type::Tuple(_)) {
        return Err("逗号只用于分割多值返回，不能写在变量类型声明中".to_string());
    }
    Ok(ty)
}

/// 按指定类型校验写入值；`None` 或 `任意` 直接放行，不符时报 `类型` 错误并返回 false。
fn check_type_against(ctx: &ExecCtx, name: &str, ty: Option<Arc<Type>>, val: &Value) -> bool {
    let Some(ty) = ty else {
        return true;
    };
    if matches!(&*ty, Type::Any) {
        return true;
    }
    match types::check_value(val, &ty) {
        Ok(()) => true,
        Err(e) => {
            handle_func_error(
                ctx,
                name,
                &types::encode_error(&format!("变量「{}」{}", name, e)),
                false,
            );
            false
        }
    }
}

/// 绑定级类型校验（T-G2）：声明过类型的绑定，后续隐式写入按声明类型校验。
fn check_binding_type(ctx: &ExecCtx, name: &str, val: &Value) -> bool {
    check_type_against(ctx, name, ctx.val.scope.binding_type(name), val)
}

/// 变量指针目标槽位记录的绑定类型校验：透明写入 / `*p:值` 按目标绑定的类型校验。
fn check_ptr_target_type(ctx: &ExecCtx, ptr: &PtrRef, val: &Value) -> bool {
    let PtrRef::Var {
        val: weak,
        id,
        name,
    } = ptr
    else {
        return true;
    };
    let Some(frame) = weak.upgrade() else {
        return true;
    };
    let ty = match id {
        Some(id) => frame.own_var_type_id(*id),
        None => frame.own_var_type(name),
    };
    check_type_against(ctx, name, ty, val)
}

/// 记录 / 清除绑定级类型标注（T-G2）；`任意` 或 `None` 清除约束（逃生口）。
fn record_binding_type(ctx: &ExecCtx, decl: Decl, key: &str, ty: Option<&Type>) {
    if let Some(name) = key.strip_prefix('.') {
        let module = ctx
            .val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root());
        if !module.is_locked(name) {
            module.set_own_var_type(name, ty);
        }
        return;
    }
    if matches!(decl, Decl::Let | Decl::Const) {
        let f = decl_frame(ctx);
        f.set_local_type(key, ty);
    }
}

/// 隐式赋值（按静态槽）：函数帧内优先本帧 / 块级作用域，可更新包级变量（库模块 / 实例根，
/// 结构体常量除外）；非函数帧按最近定义处，未定义落模块根。
pub(crate) fn put_var_slot(ctx: &ExecCtx, id: u32, val: Value) {
    if crate::runtime::core::value::id_is_underscore(id) {
        return;
    }
    // 仅词库声明了 [JSON] 结构体时才需要名字做常量保护判断；类型校验同样按名字查找绑定标注。
    let name = crate::runtime::core::value::name_arc(id);
    if let Some(n) = name.as_deref() {
        if !check_binding_type(ctx, n, &val) {
            return;
        }
    }
    // 透明写入：已是指针变量且右值不是指针时，写入目标槽位而不是替换指针本身。
    if !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw_id(id) {
            if ptr.is_var_ptr() {
                if !check_ptr_target_type(ctx, &ptr, &val) {
                    return;
                }
                if ptr.write_target(val.clone()) {
                    return;
                }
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
            let pkg = p.nearest_module().unwrap_or_else(|| ctx.val.root());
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
    if !check_binding_type(ctx, key, &val) {
        return;
    }
    // 透明写入：指针变量直接改写目标槽位；右值是指针时按指针本身写入 / 重绑。
    if !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw(key) {
            if ptr.is_var_ptr() {
                if !check_ptr_target_type(ctx, &ptr, &val) {
                    return;
                }
                if ptr.write_target(val.clone()) {
                    return;
                }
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
            let pkg = p.nearest_module().unwrap_or_else(|| ctx.val.root());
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

/// 按声明种类把值写入对应作用域： - 隐式声明（[Decl::None]，a:值）：函数帧内优先本帧 / 块级作用域， 可更新包级变量（库模块 / 实例根，结构体常量除外）；词库顶层按最近定义处、未定义落模块根（见 [put_var_slot]）； - [Decl::Let] → 当前帧 / 块级作用域； - [Decl::Const] → 当前帧并锁定； - [Decl::Pub] → 公开库作用域写入（`.变量` 路径由前导点分支处理）。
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
        put_ptr_var_checked(ctx, decl, key, val);
        return;
    }
    if decl == Decl::None && !matches!(val, Value::Ptr(_)) {
        if let Some(Value::Ptr(ptr)) = ctx.val.get_raw(key) {
            if ptr.is_var_ptr() {
                if !check_ptr_target_type(ctx, &ptr, &val) {
                    return;
                }
                if ptr.write_target(val.clone()) {
                    return;
                }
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
        Decl::Pub => put_var_slot_str(ctx, key, val),
        Decl::None => put_var_slot_str(ctx, key, val),
    }
}

/// 指针写入 `*p:值`：按目标槽位记录的绑定类型校验后再写入。
fn put_ptr_var_checked(ctx: &ExecCtx, decl: Decl, key: &str, val: Value) {
    let rest = key.trim_start_matches('*');
    if let Some(Value::Ptr(p)) = ctx.val.get_raw(rest) {
        if p.is_var_ptr() && !check_ptr_target_type(ctx, &p, &val) {
            return;
        }
    } else if !check_binding_type(ctx, rest, &val) {
        return;
    }
    put_ptr_var(ctx, decl, key, val);
}

/// 带类型标注的写入：先校验再写；不符时报可捕获的类型错误，变量保持原值。
/// 写入成功后在该绑定槽位记录声明类型（T-G2），后续写入继续按此校验。
pub(super) fn put_var_typed(
    ctx: &ExecCtx,
    decl: Decl,
    key: &str,
    val: Value,
    ty: Option<&str>,
) -> bool {
    let Some(raw) = ty else {
        put_var(ctx, decl, key, val);
        // 新的无标注 `let` / `const` 声明是全新绑定：清掉同名旧绑定的类型约束（阴影）。
        if matches!(decl, Decl::Let | Decl::Const) {
            record_binding_type(ctx, decl, key, None);
        }
        return true;
    };
    let parsed = match parse_decl_type(ctx, raw) {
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
    record_binding_type(ctx, decl, key, Some(&parsed));
    true
}

/// `let 名=类型:` 只声明类型不校验空值：按旧语义写入空文本，并记录绑定类型（T-G2）。
pub(super) fn put_var_typed_decl_empty(ctx: &ExecCtx, decl: Decl, key: &str, ty: Option<&str>) {
    let Some(raw) = ty else {
        put_var(ctx, decl, key, Value::Str(String::new()));
        if matches!(decl, Decl::Let | Decl::Const) {
            record_binding_type(ctx, decl, key, None);
        }
        return;
    };
    match parse_decl_type(ctx, raw) {
        Ok(parsed) => {
            put_var(ctx, decl, key, Value::Str(String::new()));
            record_binding_type(ctx, decl, key, Some(&parsed));
        }
        Err(e) => {
            handle_func_error(
                ctx,
                key,
                &crate::lang::types::encode_error(&format!("变量「{}」类型标注无效：{}", key, e)),
                false,
            );
        }
    }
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
        // 匿名结构类型 `@{...}`：直接按字段 schema 绑定，后续字段写入按声明校验。
        let t = raw.trim();
        if t.starts_with("@{") || t.starts_with("?@{") {
            return crate::runtime::core::value::struct_schema::bind_typed_value(
                val.clone(),
                parsed,
            )
            .unwrap_or(val);
        }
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

/// 类实例字段写入（T-G3）：首次带类型写入挂接字段 schema，后续写入按 schema 校验并保持原值。
pub(super) fn set_instance_field(
    ctx: &ExecCtx,
    inst: &Arc<crate::runtime::core::model::ClassInstance>,
    member: &str,
    val: Value,
    typed: Option<&Type>,
) -> bool {
    use crate::runtime::core::value::struct_schema::{
        bind_typed_value, coerce_text_leaf, StructSchema,
    };
    let existing = inst.local_value.field_schema();
    let mut schema_fields: Vec<(String, Type)> = existing
        .as_ref()
        .map(|s| s.fields.clone())
        .unwrap_or_default();
    let field_ty: Type = match typed {
        Some(t) => {
            if let Some(old) = existing
                .as_ref()
                .and_then(|s| s.field_type(member))
                .cloned()
            {
                if old != *t {
                    handle_func_error(
                        ctx,
                        member,
                        &types::encode_error(&format!(
                            "字段「{}」已声明为 {}，不能改标为 {}",
                            member,
                            old.display(),
                            t.display()
                        )),
                        false,
                    );
                    return false;
                }
            } else if !schema_fields.iter().any(|(n, _)| n == member) {
                schema_fields.push((member.to_string(), t.clone()));
            }
            t.clone()
        }
        None => match existing
            .as_ref()
            .and_then(|s| s.field_type(member))
            .cloned()
        {
            Some(t) => t,
            None => {
                if let Some(schema) = existing.as_ref() {
                    handle_func_error(
                        ctx,
                        member,
                        &types::encode_error(&format!("{}没有字段「{}」", schema.label(), member)),
                        false,
                    );
                    return false;
                }
                inst.local_value.set_field(member, val);
                return true;
            }
        },
    };
    let leaf = coerce_text_leaf(val, &field_ty);
    let bound = match bind_typed_value(leaf, &field_ty) {
        Ok(v) => v,
        Err(e) => {
            handle_func_error(
                ctx,
                member,
                &types::encode_error(&format!("字段「{}」{}", member, e)),
                false,
            );
            return false;
        }
    };
    let changed = existing
        .as_ref()
        .map(|s| s.fields != schema_fields)
        .unwrap_or(true);
    if changed {
        inst.local_value
            .set_field_schema(Some(StructSchema::new(String::new(), schema_fields)));
    }
    inst.local_value.set_field(member, bound);
    true
}

/// 逗号断言 `目标,ok=类型:值`：右值按普通赋值求值，符合类型时写入目标并令 ok 为 true；
/// 不符合时不报错，目标写空文本、ok 为 false。
pub(super) fn assign_assert(ctx: &ExecCtx, decl: Decl, keys: &str, value: &str, raw_ty: &str) {
    let names: Vec<&str> = keys
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let (Some(&target), Some(&ok_name)) = (names.first(), names.get(1)) else {
        return;
    };
    run_val_set(ctx, MEMBER_TEMP, value, Decl::None);
    if ctx.stop() {
        ctx.val.scope.remove_key(MEMBER_TEMP);
        let module = ctx
            .val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root());
        module.remove_key(MEMBER_TEMP);
        return;
    }
    let v = ctx
        .val
        .get(MEMBER_TEMP)
        .unwrap_or_else(|| Value::Str(String::new()));
    ctx.val.scope.remove_key(MEMBER_TEMP);
    let module = ctx
        .val
        .scope
        .nearest_module()
        .unwrap_or_else(|| ctx.val.root());
    module.remove_key(MEMBER_TEMP);
    let ty = match parse_decl_type(ctx, raw_ty) {
        Ok(t) => t,
        Err(e) => {
            handle_func_error(
                ctx,
                target,
                &types::encode_error(&format!("变量「{}」类型标注无效：{}", target, e)),
                false,
            );
            return;
        }
    };
    if types::check_value(&v, &ty).is_ok() {
        let bound = bind_decl_struct(ctx, raw_ty, &ty, v);
        put_var(ctx, decl, target, bound);
        put_var(ctx, decl, ok_name, Value::Bool(true));
    } else {
        put_var(ctx, decl, target, Value::Str(String::new()));
        put_var(ctx, decl, ok_name, Value::Bool(false));
    }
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
