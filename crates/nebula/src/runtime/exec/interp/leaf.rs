use super::*;

/// 写入库作用域变量（`.变量:值` / `pub .变量:值` / `pub const .变量:值`）：public 标记公开，lock 写入后锁定。
/// 多值赋值（`.甲,.乙:值` / `pub .甲,.乙:值`）：右值求值一次后写入每个变量；右值整段 `$调用$` 时按 JSON 数组解构。
fn run_module_assign(
    ctx: &ExecCtx,
    line: i64,
    a: &crate::lang::syntax::Assign,
    public: bool,
    lock: bool,
) -> bool {
    let module = ctx
        .val
        .scope
        .nearest_module()
        .unwrap_or_else(|| ctx.val.root());
    let keys: Vec<&str> = a
        .key
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .collect();
    if keys.is_empty() {
        return false;
    }
    let multi = keys.len() > 1;
    // 复合赋值以库作用域里的当前值为起点。
    if !multi
        && matches!(
            a.op,
            AssignOp::Dec | AssignOp::Inc | AssignOp::IncRawText | AssignOp::Mul | AssignOp::Div
        )
    {
        if let Some(cur) = module.get(&a.key) {
            ctx.val.scope.set(MEMBER_TEMP, cur);
        }
    }
    let synthesized = match a.op {
        AssignOp::New => format!("{MEMBER_TEMP}:new {}", a.value),
        op => format!("{MEMBER_TEMP}{}{}", op.text(), a.value),
    };
    run_leaf(ctx, line, &synthesized, None);
    if ctx.stop() {
        return false;
    }
    let v = ctx.val.get(MEMBER_TEMP).unwrap_or(Value::Null);
    ctx.val.scope.remove_key(MEMBER_TEMP);
    module.remove_key(MEMBER_TEMP);
    let values: Vec<Value> = if multi {
        let raw = a.value.trim();
        if raw.len() > 2 && raw.starts_with('$') && raw.ends_with('$') {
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
                return false;
            };
            keys.iter()
                .enumerate()
                .map(|(i, _)| Value::Str(items.get(i).map(any_to_string).unwrap_or_default()))
                .collect()
        } else {
            vec![v; keys.len()]
        }
    } else {
        vec![v]
    };
    for (key, val) in keys.iter().zip(values) {
        if module.is_locked(key) {
            continue;
        }
        // 库作用域变量声明过类型时，后续写入按声明类型校验（T-G2）。
        if let Some(ty) = module.own_var_type(key) {
            if !matches!(&*ty, crate::lang::types::Type::Any) {
                if let Err(e) = crate::lang::types::check_value(&val, &ty) {
                    handle_func_error(
                        ctx,
                        key,
                        &crate::lang::types::encode_error(&format!("变量「{}」{}", key, e)),
                        false,
                    );
                    return false;
                }
            }
        }
        module.set_raw(key, val);
        if public {
            module.mark_public_var(key);
        }
        if lock {
            module.set_lock(key, true);
        }
    }
    true
}

/// 执行一条叶子语句，返回该行产生的输出文本。
pub fn run_leaf(ctx: &ExecCtx, line: i64, text: &str, lower: Option<&LowerPlan>) -> String {
    if text.contains('%') || text.contains('$') || text.starts_with('.') {
        if !ctx.dic.has_classes() {
            if ctx.val.scope.class_is_set() {
                ctx.val.scope.set_class(None);
            }
        } else {
            let classes = ctx.dic.class_values();
            ctx.val.scope.set_class(Some(classes));
        }
    }
    ctx.set_line(line);
    // 本词库的严格类型转换状态（`//@严格类型` / 清单策略）同步到当前线程，供类型边界校验读取。
    crate::lang::strict::set_file_types_strict(ctx.dic.strict_types);

    if ctx.stop() {
        return String::new();
    }

    if try_runtime_import(ctx, text) {
        return String::new();
    }

    // `结束执行 <语句>`：登记到当前执行边界的 defer（函数 / 词条 / 函数框结束或报错时执行）。
    if let Some(body) = text.strip_prefix("结束执行 ") {
        let body = body.trim();
        if !body.is_empty() {
            crate::runtime::exec::defer::push(ctx, body.to_string(), line);
        }
        return String::new();
    }

    let assign = crate::lang::syntax::lex_assign(text);
    let decl = assign.as_ref().map(|a| a.decl).unwrap_or(Decl::None);
    let (vt, mut vp, vs) = match &assign {
        Some(a) => (a.op.v_type(), a.key.clone(), a.value.clone()),
        None => (0, String::new(), String::new()),
    };
    if decl != Decl::None && vp.contains('%') {
        vp = any_to_string(&runs(ctx, &unescape_text(&vp)));
    }

    // `pub .变量:值` / `pub const .变量:值`：库作用域公开变量 / 公开常量声明。
    if let Some(a) = &assign {
        if a.lib_scope {
            if a.ty.is_some() {
                if a.value.trim().is_empty() {
                    let module = ctx
                        .val
                        .scope
                        .nearest_module()
                        .unwrap_or_else(|| ctx.val.root());
                    if !module.is_locked(&a.key) {
                        module.set_raw(&a.key, Value::Str(String::new()));
                        module.mark_public_var(&a.key);
                        if a.decl == Decl::Const {
                            module.set_lock(&a.key, true);
                        }
                    }
                } else {
                    crate::runtime::exec::interp::json_ops::run_val_set_typed(
                        ctx,
                        &format!(".{}", a.key),
                        &a.value,
                        a.decl,
                        a.ty.as_deref(),
                    );
                }
            } else {
                run_module_assign(ctx, line, a, true, a.decl == Decl::Const);
            }
            return String::new();
        }
    }

    if vt != 0 && vt != 6 && run_simple_assign(ctx, vt, &vp, &vs, decl) {
        return String::new();
    }

    if text.len() > 2 && text.starts_with("#:") {
        let body = &text[2..];
        let parts: Vec<String> = if body.contains(">>>") && is_json_result(body).is_none() {
            split_val_chain(body)
        } else {
            vec![body.to_string()]
        };
        spawn_async_val_chain(ctx, parts);
        return String::new();
    }

    // `_#: 语句`：创建任务对象并立即执行、丢弃句柄；任务体不打印结果
    // （等价 `异步=任务:语句` + `_:$任务.执行$`，但一行写完且不落变量）。
    if let Some(body) = text.strip_prefix("_#:") {
        let body = body.trim();
        if !body.is_empty() {
            let task = create_task(ctx, Decl::None, "_", body);
            let _ = task.execute();
            return String::new();
        }
    }

    if text.starts_with("https://") || text.starts_with("http://") {
        let res = any_to_string(&runs(ctx, text));
        if ctx.stop() {
            return String::new();
        }
        return res;
    }

    // `.变量=JSON{函数}`（私有）/ `pub .变量=JSON{函数}`（公开）：声明库作用域函数列表变量。
    if let Some((var, public)) = crate::lang::syntax::lex_func_list_decl(text) {
        let module = ctx
            .val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root());
        module.set_raw(&var, crate::runtime::core::value::func_list_empty());
        if public {
            module.mark_public_var(&var);
        }
        return String::new();
    }

    // `.变量:值`：显式写库作用域变量（最近模块，普通词库为实例根）；类内同样写库作用域，
    // 写自己的成员用类名：`类名.成员:值`（见下方成员赋值）。
    if let Some(a) = crate::lang::syntax::lex_dot_assign(text) {
        run_module_assign(ctx, line, &a, false, false);
        return String::new();
    }

    // 类实例字段带类型赋值 `实例.字段=类型:值`（类方法内 `类名.字段=类型:值`）：
    // 首次带类型写入挂接字段 schema，后续写入按 schema 校验并保持原值（T-G3）。
    if let Some((base, member, ty_txt, rhs)) = crate::lang::syntax::member_typed_assign(text) {
        let self_inst = ctx.val.scope.self_class();
        let is_field = base == "字段";
        let named = match ctx.val.get(base) {
            Some(Value::Class(c)) => Some(c),
            _ => None,
        };
        let is_self = base == crate::runtime::core::model::SELF
            || (!is_field
                && self_inst
                    .as_ref()
                    .map(|i| crate::runtime::core::model::instance_named(&ctx.dic.class, i, base))
                    .unwrap_or(false));
        let target = if is_field || is_self {
            self_inst.clone()
        } else {
            named
        };
        if let Some(inst) = target {
            let parsed = match super::assign::parse_decl_type(ctx, ty_txt) {
                Ok(t) => t,
                Err(e) => {
                    handle_func_error(
                        ctx,
                        member,
                        &crate::lang::types::encode_error(&format!(
                            "字段「{}」类型标注无效：{}",
                            member, e
                        )),
                        false,
                    );
                    return String::new();
                }
            };
            let Some(v) = eval_member_assign(ctx, line, ":", rhs, None) else {
                return String::new();
            };
            super::assign::set_instance_field(ctx, &inst, member, v, Some(&parsed));
            return String::new();
        }
    }

    // 成员赋值：`字段.名:值` 在类内直写底层存储（不触发写块，防递归）；
    // `类名.名:值` 在类内写当前实例；`对象.名:值` 写该实例（有写块时触发写块）。
    if let Some(idx) = text.find(':') {
        if idx > 1 && !text.starts_with('.') {
            let mut lhs = text[..idx].trim();
            // 复合赋值：`对象.成员+:值` / `-:` / `*:` / `/:`（成员数组块追加也用它）。
            let comb = match lhs.chars().last() {
                Some(c @ ('+' | '-' | '*' | '/')) => {
                    lhs = lhs[..lhs.len() - 1].trim_end();
                    Some(c)
                }
                _ => None,
            };
            if let Some(dot) = lhs.find('.') {
                let base = &lhs[..dot];
                let member = &lhs[dot + 1..];
                let plain =
                    |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
                if plain(base) && plain(member) {
                    let raw = text[idx..].starts_with("::");
                    let rhs = if raw {
                        &text[idx + 2..]
                    } else {
                        &text[idx + 1..]
                    };
                    let op = match (comb, raw) {
                        (Some('+'), true) => "+::",
                        (Some('+'), false) => "+:",
                        (Some('-'), _) => "-:",
                        (Some('*'), _) => "*:",
                        (Some('/'), _) => "/:",
                        (None, true) => "::",
                        _ => ":",
                    };
                    // 跨库变量写入：`库名.变量:值`（含 `+:值` / `::值`）。
                    // 与 `%库名.变量%` 读取同一优先级：基名不是本地文本 / 映射 / 列表 / 类实例时，
                    // 按引入库命名空间找到目标库模块，写公开的 `pub .变量`（私有拒绝）。
                    let base_val = ctx.val.get(base);
                    let base_jsonlike = matches!(
                        base_val,
                        Some(Value::Str(_))
                            | Some(Value::Map(_))
                            | Some(Value::List(_))
                            | Some(Value::Tuple(_))
                    );
                    let base_class = matches!(base_val, Some(Value::Class(_)));
                    if let Some(module) = ctx.val.scope.module_named_chain(base) {
                        // 引入库同时会绑定同名命名空间类对象（供 `$库.函数$`）：
                        // 成员是目标库的库作用域变量时，优先按库变量写入而不是类字段。
                        let ns_var = module.get_raw(member).is_some()
                            || module.is_public_var(member);
                        if (!base_jsonlike && !base_class) || (base_class && ns_var) {
                            let same_lib = ctx.owner.as_deref() == Some(base)
                                || super::ctx_lib_name(ctx).as_deref() == Some(base);
                            if !same_lib && !module.is_public_var(member) {
                                handle_func_error(
                                    ctx,
                                    member,
                                    &format!(
                                        "库「{}」的变量「{}」是私有的，不能跨库修改（请在库内用 `pub .{}=值` 声明公开）",
                                        base, member, member
                                    ),
                                    false,
                                );
                                return String::new();
                            }
                            if module.is_locked(member) {
                                return String::new();
                            }
                            let seed = comb.map(|_| module.get(member).unwrap_or(Value::Null));
                            let Some(v) = eval_member_assign(ctx, line, op, rhs, seed) else {
                                return String::new();
                            };
                            module.set_raw(member, v);
                            return String::new();
                        }
                    }
                    let self_inst = ctx.val.scope.self_class();
                    let is_field = base == "字段";
                    let named = match ctx.val.get(base) {
                        Some(Value::Class(c)) => Some(c),
                        _ => None,
                    };
                    let is_self = base == crate::runtime::core::model::SELF
                        || (!is_field
                            && self_inst
                                .as_ref()
                                .map(|i| crate::runtime::core::model::instance_named(&ctx.dic.class, i, base))
                                .unwrap_or(false));
                    let target = if is_field || is_self {
                        self_inst.clone()
                    } else {
                        named
                    };
                    if let Some(inst) = target {
                        // 复合赋值以成员当前值为起点。
                        let seed = || {
                            comb.map(|_| inst.local_value.get_raw(member).unwrap_or(Value::Null))
                        };
                        // 类内写自己的字段是直写（与 `字段.` 相同，不触发写块）；外部实例写才触发写块。
                        if is_field || is_self {
                            let Some(v) = eval_member_assign(ctx, line, op, rhs, seed()) else {
                                return String::new();
                            };
                            super::assign::set_instance_field(ctx, &inst, member, v, None);
                            return String::new();
                        }
                        if let Some(acc) = inst.local_value.prop(member) {
                            let Some(lines) = acc.write else {
                                return format!("属性不可写（只读）：{}", member);
                            };
                            let Some(v) = eval_member_assign(ctx, line, op, rhs, seed()) else {
                                return String::new();
                            };
                            if inst.local_value.in_accessor() {
                                super::assign::set_instance_field(ctx, &inst, member, v, None);
                                return String::new();
                            }
                            let vtxt = any_to_string(&v);
                            let temp = Val::arc();
                            temp.set_self_class(Some(inst.clone()));
                            temp.set("值", v);
                            let child = ctx.child(temp, false);
                            inst.local_value.enter_accessor();
                            for (i, ln) in lines.iter().enumerate() {
                                let no = acc.write_lines.get(i).copied().unwrap_or(0);
                                let rendered = ln.replace("%值%", &vtxt);
                                dic_run_line(&child, std::slice::from_ref(&rendered), &[no]);
                            }
                            inst.local_value.leave_accessor();
                            return String::new();
                        }
                        // 外部实例的普通字段仍只支持写块，缺写块时明确报错而不是静默丢弃。
                        return format!("字段不可写（无写块）：{}", member);
                    }
                }
            }
        }
    }

    // JSON 成员赋值：`变量.字段:值` 按点路径写 JSON（等价 `$JSON设置 %变量% 字段 值$`）；
    // `变量.字段::值` 按字符串写（等价 `$JSON设置文本`）。
    // 基座是类实例（`类名` 指向自己 / `实例` 变量）时，第一段键落到实例字段。
    if let Some((base, path, value_at, str_)) = crate::lang::syntax::json_member_write_path(text) {
        let keys: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        if let Some((base_val, keys, owner)) = json_member_base(ctx, base, keys) {
            if matches!(&base_val, Value::Tuple(_)) {
                fail_arith(ctx, "参数组（元组）不可修改".to_string());
                return String::new();
            }
            let container = match &base_val {
                Value::Map(_) | Value::List(_) => Some(base_val.clone()),
                Value::Str(s) => is_json_result(s),
                _ => None,
            };
            if let Some(j) = container {
                let raw = &text[value_at..];
                // 结构块 `键:@名{ … }` 展开成 `变量.键:@名`：这里复制结构写入字段，
                // 不能按普通文本存（否则字段会变成字面量 "@名"）。
                let updated = match struct_ref_value(ctx, raw) {
                    Some(v) => json_set_value_any(j, &keys, &v, str_),
                    None => {
                        let v = any_to_string(&runs_any(ctx, raw));
                        json_set_value(j, &keys, &v, str_)
                    }
                };
                let j2 = match updated {
                    Ok(v) => v,
                    Err(msg) => {
                        handle_func_error(
                            ctx,
                            "JSON设置",
                            &crate::lang::types::encode_error(&msg),
                            false,
                        );
                        return String::new();
                    }
                };
                match owner {
                    Some((inst, member)) => {
                        super::assign::set_instance_field(ctx, &inst, &member, j2, None);
                    }
                    None => put_var(ctx, Decl::None, base, j2),
                }
                return String::new();
            }
        }
    }

    // JSON 成员追加：`变量.字段+:值` 把值追加进字段数组（字段不存在时新建数组），
    // `变量.字段+::值` 按纯文本追加；`@名` / `@%变量%` 右值按结构副本追加。
    if let Some((base, path, value_at, str_)) = crate::lang::syntax::json_member_append_path(text) {
        let keys: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        if let Some((base_val, keys, owner)) = json_member_base(ctx, base, keys) {
            if matches!(&base_val, Value::Tuple(_)) {
                fail_arith(ctx, "参数组（元组）不可修改".to_string());
                return String::new();
            }
            let container = match &base_val {
                Value::Map(_) | Value::List(_) => Some(base_val.clone()),
                Value::Str(s) => is_json_result(s),
                _ => None,
            };
            if let Some(j) = container {
                let raw = &text[value_at..];
                let add = if str_ {
                    Value::Str(any_to_string(&runs_any(ctx, raw)))
                } else {
                    match struct_ref_value(ctx, raw) {
                        Some(v) => v,
                        None if is_null_literal_expr(raw) => Value::Null,
                        None => json_literal_or_text(&any_to_string(&runs_any(ctx, raw))),
                    }
                };
                let j2 = match json_append_value_any(j, &keys, &add, str_) {
                    Ok(v) => v,
                    Err(msg) => {
                        handle_func_error(
                            ctx,
                            "JSON追加",
                            &crate::lang::types::encode_error(&msg),
                            false,
                        );
                        return String::new();
                    }
                };
                match owner {
                    Some((inst, member)) => {
                        super::assign::set_instance_field(ctx, &inst, &member, j2, None);
                    }
                    None => put_var(ctx, Decl::None, base, j2),
                }
                return String::new();
            }
        }
    }

    if vt == 6 {
        // 声明式类型标注（`let 名=类型:值`）；`let 名=类型:` 只声明、不校验空值。
        let typed = assign.as_ref().and_then(|a| a.ty.as_deref());
        // 多值赋值：右值整段 `$...$` 按 JSON 数组解构（a,b,c:$函数$）；
        // 其余右值（a,b,c:0）为同值多赋，右值只求值一次后写入每个变量。
        if vp.contains(',') {
            if let Some(raw_ty) = typed {
                assign_assert(ctx, decl, &vp, &vs, raw_ty);
                return String::new();
            }
            let call = vs.trim();
            if call.len() > 2 && call.starts_with('$') && call.ends_with('$') {
                assign_multi(ctx, decl, &vp, &vs);
            } else {
                assign_same(ctx, decl, &vp, &vs);
            }
            return String::new();
        }
        // 原始字面量必须最先处理：内容里的 >>> / -> / [ ] 都不参与后续语法拆分。
        if !vp.is_empty() {
            if let Some(raw) = crate::lang::syntax::parse_raw_literal(&vs) {
                put_var_typed(ctx, decl, &vp, Value::Str(raw), typed);
                return String::new();
            }
        }
        // `异步=变量:语句` 创建任务对象；独立的 `#: 语句` 行仍是上面的异步打印语义。
        if let Some(body) = vs.trim_start().strip_prefix("#:") {
            if !vp.is_empty() {
                create_task(ctx, decl, &vp, body);
                return String::new();
            }
        }
        if vp.is_empty() {
            let res = any_to_string(&runs(ctx, text));
            if ctx.stop() {
                return String::new();
            }
            return res;
        }
        if vs.is_empty() {
            // `let 名=类型:` 只声明不校验空值，但记录绑定类型（T-G2）；无类型标注时不校验。
            super::assign::put_var_typed_decl_empty(ctx, decl, &vp, typed);
            return String::new();
        }
        if vs.contains(">>>") && is_json_result(&vs).is_none() {
            for chain_part in split_val_chain(&vs) {
                if chain_part.is_empty() {
                    continue;
                }
                run_val_set_typed(ctx, &vp, &chain_part, decl, typed);
            }
            return String::new();
        }
        if is_null_literal_expr(&vs) {
            put_var_typed(ctx, decl, &vp, Value::Null, typed);
            return String::new();
        }
        if vs.starts_with('[') && vs.ends_with(']') {
            // 空数组 / 顶层带逗号的数组按 JSON 数组字面量存真实 List；
            // 其余 `[表达式]` 仍走算术求值（单元素 `["文本"]` 是字符串字面量）。
            if is_json_array_literal(&vs) {
                if let Some(v) = new_json_value(ctx, &vs) {
                    put_var_typed(ctx, decl, &vp, v, typed);
                    return String::new();
                }
            }
            let c = count_text(ctx, &any_to_string(&runs(ctx, &vs)));
            put_var_typed(ctx, decl, &vp, c, typed);
            return String::new();
        }
        run_val_set_typed(ctx, &vp, &vs, decl, typed);
        return String::new();
    }

    // 原始字面量输出行：整行按字面量打印，不做 %var% / $fn$ / [算术] 求值。
    if let Some(raw) = crate::lang::syntax::parse_raw_literal(text) {
        return raw;
    }

    if let Some(plan) = lower {
        let v = crate::runtime::render::template::render_segments(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &plan.segs,
        );
        let s = any_to_string(&v);
        if !s.is_empty() {
            if let Value::Bytes(b) = &v {
                ctx.sys.set_last_out_bytes(s.clone(), b.clone());
            } else {
                record_out_value(ctx.sys.as_ref(), &s, &v);
            }
        }
        return s;
    }
    if !text.contains('%') && !text.contains('$') && !text.contains('[') && !text.contains('\\') {
        return text.to_string();
    }
    let text = unescape_text(text);
    let v = runs(ctx, &text);
    let res = any_to_string(&v);
    if !res.is_empty() {
        if let Value::Bytes(b) = &v {
            ctx.sys.set_last_out_bytes(res.clone(), b.clone());
        } else {
            record_out_value(ctx.sys.as_ref(), &res, &v);
        }
    }
    if ctx.stop() {
        return String::new();
    }
    res
}

/// 异步执行 #: 体：复制调用方局部变量表后在池工作线程内逐段写回子词库 #，全部执行完后把 # 打印到终端。不阻塞调用方，结果不回写调用方变量表。
/// 提交到 [crate::runtime::state::pool] 有界线程池；队列满或池已关闭时抛可 try 捕获的「并发上限」错误。
pub(super) fn spawn_async_val_chain(ctx: &ExecCtx, parts: Vec<String>) {
    let val = ctx.val.scope.clone_deep();
    val.set_call_frame(true);
    let child = ctx.child(val, ctx.trigger);
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runtime::dict::runner::lib_module_get);
    // 异步线程不继承父线程的 thread-local，必须显式把沙箱态与执行配额带过去。
    let sandboxed = ctx.dic.sandboxed();
    let quota = crate::security::quota::current();
    // 异步线程不共享父 SysState，但必须继承完整取消链，否则二级异步会丢掉最初的令牌。
    let mut cancel_tokens = crate::base::cancel::tokens();
    if !cancel_tokens
        .iter()
        .any(|token| Arc::ptr_eq(token, &ctx.sys.cancel))
    {
        cancel_tokens.push(ctx.sys.cancel.clone());
    }
    // 异步线程有独立栈和独立的 CALL_DEPTH，但必须继承父线程生效的层级上限。
    let depth_limit = crate::security::quota::effective_max_call_depth();
    // 租户作用域同样不跨线程，必须显式带入，否则异步写文件会落到应用根。
    let tenant = crate::security::tenant::current();
    // 会话作用域（WS 注入的 ws / 访问数据）也是线程局部的：按创建时的快照带进任务线程。
    let session = crate::runtime::core::value::session_scope_snapshot();
    // `%函数@名%` / 同库私有词条查找依赖线程局部函数表与 owner，跨线程同样要显式带入。
    let func_index = ctx.dic.get_func_index();
    let dic_arc = ctx.dic.clone();
    let root_val = ctx.val.root();
    let owner_ctx = ctx.owner.clone();
    // 匿名异步上下文：继承创建时的当前上下文并派生独立取消节点（父取消/超时同样级联）。
    let async_ctx = crate::runtime::state::context::ContextNode::derive_isolated(
        crate::runtime::state::context::current(),
    );
    // 异步 `#:` 体同样继承初始化栈，任务体运行期 `$引入` 可参与依赖等待与环检测。
    let holding = crate::runtime::dict::runner::task_holding_snapshot();
    let body = move || {
        let _func_index = crate::runtime::render::template::enter_func_index(
            func_index,
            dic_arc,
            root_val,
        );
        let _owner = crate::runtime::render::template::enter_owner(owner_ctx);
        let _holding = crate::runtime::dict::runner::enter_task_holding(holding);
        let _session = session
            .as_ref()
            .map(|vars| crate::runtime::core::value::enter_session_scope(vars.clone()));
        let _tenant = tenant.clone().map(crate::security::tenant::enter);
        let _inherit = crate::security::sandbox::enter_inherit(sandboxed);
        let _quota = quota.as_ref().map(|q| crate::security::quota::enter(q.clone()));
        let _depth = crate::security::quota::enter_depth_limit(depth_limit);
        let _cancel = crate::base::cancel::enter_tokens(cancel_tokens);
        let _ctx_scope = crate::runtime::state::context::enter(async_ctx);
        if let Some(m) = module {
            child.val.scope.set_parent(Some(m));
        }
        let defer_scope = crate::runtime::exec::defer::enter();
        for part in parts {
            if part.is_empty() {
                continue;
            }
            run_val_set(&child, "#", &part, Decl::None);
        }
        let defer_out = defer_scope.finish();
        let mut s = any_to_string(&child.val.scope.get("#").unwrap_or(Value::Null));
        s.push_str(&defer_out);
        if !s.is_empty() {
            println!("{}", escape_control_chars(&s));
        }
    };
    if let Err(e) = crate::runtime::state::pool::submit_global(body) {
        // 池拒绝（队列满/已关闭）时不能静默丢弃异步体，按普通运行时错误上抛。
        handle_func_error(ctx, "异步", &e, false);
    }
}

/// 创建任务对象（`异步=变量:语句` / `异步=变量:函数名`）：只保存任务体，不立即执行；
/// 调用 `$变量.执行$` 时才提交线程池。继承规则与异步 `#:` 一致（沙箱态、执行配额、调用深度、完整取消链、会话作用域）。
pub(super) fn create_task(ctx: &ExecCtx, decl: Decl, key: &str, body: &str) -> Arc<crate::runtime::state::task::TaskHandle> {
    // `异步=变量:语句` 里的空格只是排版，任务体两侧和 `>>>` 分段两侧都去掉空白。
    let body = body.trim();
    let parts: Vec<String> = if body.contains(">>>") && is_json_result(body).is_none() {
        split_val_chain(body)
            .into_iter()
            .map(|part| part.trim().to_string())
            .filter(|part| !part.is_empty())
            .collect()
    } else {
        vec![body.to_string()]
    };
    let val = ctx.val.scope.clone_deep();
    val.set_call_frame(true);
    let mut child = ctx.child(val, ctx.trigger);
    // 取消令牌必须在 move 之前写进子上下文：线程内的 run_leaf、$延迟$ 都看 sys.cancel。
    let token = Arc::new(AtomicBool::new(false));
    child.sys = Arc::new(SysState {
        stop: AtomicBool::new(false),
        halted: AtomicBool::new(false),
        in_try: AtomicBool::new(false),
        no_func: AtomicBool::new(false),
        ret_bytes: Mutex::new(None),
        last_out_bytes: Mutex::new(None),
        last_out_value: Mutex::new(None),
        ret_result: Mutex::new(None),
        cancel: token.clone(),
    });
    let module_name = ctx
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| ctx_lib_name(ctx));
    let module = module_name
        .as_deref()
        .and_then(crate::runtime::dict::runner::lib_module_get);
    let sandboxed = ctx.dic.sandboxed();
    let quota = crate::security::quota::current();
    let mut cancel_tokens = crate::base::cancel::tokens();
    if !cancel_tokens
        .iter()
        .any(|token| Arc::ptr_eq(token, &ctx.sys.cancel))
    {
        cancel_tokens.push(ctx.sys.cancel.clone());
    }
    cancel_tokens.push(token.clone());
    let depth_limit = crate::security::quota::effective_max_call_depth();
    let tenant = crate::security::tenant::current();
    // 会话作用域同样是线程局部的：按任务创建时的快照带进执行线程，
    // 这样任务体（含它调用的函数）里 `%ws%` / `%访问数据%` 仍可读。
    let session = crate::runtime::core::value::session_scope_snapshot();
    // 线程局部函数表 / owner 不跨线程：任务体里的 `%函数@名%` 依赖它们。
    let func_index = ctx.dic.get_func_index();
    let dic_arc = ctx.dic.clone();
    let root_val = ctx.val.root();
    let owner_ctx = ctx.owner.clone();
    let stop_token = token.clone();
    // 任务上下文：继承创建时的当前上下文，本节点取消令牌与任务取消令牌共享，
    // `$任务.取消$` 置位后任务体里的 `%当前上下文%` 同步变为已取消。
    let task_ctx = crate::runtime::state::context::ContextNode::derive_for_token(
        crate::runtime::state::context::current(),
        token.clone(),
    );
    // 库初始化期间创建的任务继承初始化栈：任务体运行期 `$引入` 仍能识别所属库并参与环检测。
    let holding = crate::runtime::dict::runner::task_holding_snapshot();
    let handle = crate::runtime::state::task::TaskHandle::new(
        token.clone(),
        Box::new(move || {
            let _func_index = crate::runtime::render::template::enter_func_index(
                func_index,
                dic_arc,
                root_val,
            );
            let _owner = crate::runtime::render::template::enter_owner(owner_ctx);
            let _holding = crate::runtime::dict::runner::enter_task_holding(holding);
            let _session = session
                .as_ref()
                .map(|vars| crate::runtime::core::value::enter_session_scope(vars.clone()));
            let _tenant = tenant.clone().map(crate::security::tenant::enter);
            let _inherit = crate::security::sandbox::enter_inherit(sandboxed);
            let _quota = quota.as_ref().map(|q| crate::security::quota::enter(q.clone()));
            let _depth = crate::security::quota::enter_depth_limit(depth_limit);
            let _cancel = crate::base::cancel::enter_tokens(cancel_tokens);
            let _ctx_scope = crate::runtime::state::context::enter(task_ctx);
            if let Some(m) = module {
                child.val.scope.set_parent(Some(m));
            }
            // 子作用域是父作用域的深拷贝，先清掉可能残留的报错，避免把旧错误当成本次失败。
            child.val.scope.set("报错", Value::Str(String::new()));
            let defer_scope = crate::runtime::exec::defer::enter();
            for part in &parts {
                if part.is_empty() {
                    continue;
                }
                run_val_set(&child, "#", part, Decl::None);
                if child.stop() {
                    break;
                }
            }
            // 任务体结束（含报错 / 取消）都执行 `结束执行` 登记的动作。
            let defer_out = defer_scope.finish();
            if stop_token.load(Ordering::SeqCst) {
                return crate::runtime::state::task::TaskOutcome::cancelled();
            }
            if child.stop() {
                let error = match child.val.scope.get("报错") {
                    Some(Value::Error(e)) => e.text(),
                    Some(Value::Str(s)) if !s.is_empty() => s,
                    _ => String::new(),
                };
                let error = if error.is_empty() {
                    "任务执行失败".to_string()
                } else {
                    error
                };
                let formatted = child.output.get();
                let report = if formatted.trim().is_empty() {
                    error.clone()
                } else {
                    formatted.trim_end().to_string()
                };
                return crate::runtime::state::task::TaskOutcome::failed_with_report(error, report);
            }
            let mut out = any_to_string(&child.val.scope.get("#").unwrap_or(Value::Null));
            out.push_str(&defer_out);
            crate::runtime::state::task::TaskOutcome::success(out)
        }),
    );
    put_var(ctx, decl, key, Value::Task(handle.clone()));
    handle
}

/// SplitValChain：按 >>> 分割（跳过 $...$ 内部）。
pub fn split_val_chain(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut b = String::new();
    let mut in_func = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'$' {
            let mut bs = 0;
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                bs += 1;
                j -= 1;
            }
            if bs % 2 == 0 {
                in_func = !in_func;
            }
            b.push('$');
            i += 1;
            continue;
        }
        if !in_func
            && c == b'>'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'>'
            && bytes[i + 2] == b'>'
        {
            parts.push(std::mem::take(&mut b));
            i += 3;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        b.push(ch);
        i += ch.len_utf8();
    }
    if !b.is_empty() {
        parts.push(b);
    }
    parts
}

pub(super) fn var_new_json_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    let (_, var_name, suffix) = val_text_test(text);
    let prefix = if suffix == "[" { "[" } else { "{" };
    let mut b = prefix.to_string();
    let mut depth = 1i32;
    let store = |ctx: &ExecCtx, b: &str| {
        let v = new_json_value(ctx, b).unwrap_or_else(|| Value::Str("error".to_string()));
        put_var_slot_str(ctx, &var_name, v);
    };
    for line in lines {
        b.push_str(line);
        if line.ends_with('{') || line.ends_with('[') {
            depth += 1;
        }
        if line == "}" || line == "]" || line == "}," || line == "]," {
            depth -= 1;
            if depth == 0 && (line == "}" || line == "]") {
                store(ctx, &b);
                return String::new();
            }
        }
    }
    store(ctx, &b);
    String::new()
}

pub(super) fn val_chain_block(ctx: &ExecCtx, text: &str, lines: &[String]) -> String {
    if text == "#:>>>" {
        spawn_async_val_chain(ctx, lines.to_vec());
        return String::new();
    }
    let (_, var_name, _) = val_text_test(text);
    for line in lines {
        if line.is_empty() {
            continue;
        }
        run_val_set(ctx, &var_name, line, Decl::None);
    }
    String::new()
}

pub(super) fn val_text_block(ctx: &ExecCtx, text: &str, lines: &[String], mode: i64) -> String {
    // 去缩进位（mode & 2）已在语法归一化阶段应用，正文行就是最终缩进；这里只关心原文位。
    let raw = mode & 1 != 0;
    let (op, vp, vs) = val_text_test(text);
    let (var_name, open) =
        if op == Some(AssignOp::Value) && (vs.starts_with("\"\"\"") || vs.starts_with("'''")) {
            (vp, vs)
        } else {
            (String::new(), text.to_string())
        };
    let delim = if open.starts_with("'''") {
        "'''"
    } else {
        "\"\"\""
    };
    let sep_raw = open.strip_prefix(delim).unwrap_or("");
    let sep = if sep_raw.is_empty() {
        "\n".to_string()
    } else {
        any_to_string(&val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(sep_raw.to_string()),
        ))
    };
    let content: Vec<String> = if raw {
        lines.iter().map(|l| l.replace("\\'''", "'''")).collect()
    } else {
        lines
            .iter()
            .map(|l| {
                any_to_string(&val_text(
                    &ctx.val.scope,
                    Some(&ctx.val.root()),
                    &Value::Str(l.clone()),
                ))
                .replace("\\\"\"\"", "\"\"\"")
            })
            .collect()
    };
    let joined = content.join(&sep);
    if var_name.is_empty() {
        return joined;
    }
    put_var_slot_str(ctx, &var_name, Value::Str(joined));
    String::new()
}
