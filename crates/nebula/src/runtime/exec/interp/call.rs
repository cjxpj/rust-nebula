use super::*;

/// 允许用户函数同名的结果构造内置函数：`失败` / `成功` 在旧词库里常被用作业务函数名，
/// 定义同名用户函数时优先调用用户函数，未定义时才落到内置构造器。
fn shadowable_builtin(name: &str) -> bool {
    matches!(name, "成功" | "失败")
}

pub enum FuncLookup {
    Found { entry: Arc<BuildDic>, name: String },
    ParamErr { name: String, rule: String },
    None,
}

/// 按函数名与参数个数查找函数词条。
pub fn run_func_indexed(
    idx: &std::collections::HashMap<String, Vec<Arc<BuildDic>>>,
    call_name: &str,
    param_count: usize,
    caller_owner: Option<&str>,
) -> FuncLookup {
    let Some(items) = idx.get(call_name) else {
        return FuncLookup::None;
    };
    for item in items {
        let t_name = item.trigger.as_str();
        let rule = if item.param_rule.is_empty() {
            "0".to_string()
        } else {
            item.param_rule.clone()
        };
        if call_name != t_name {
            continue;
        }
        if item.private && item.owner.as_deref() != caller_owner {
            continue;
        }
        if let Some(cap) = item.param_spec().max {
            if param_count > cap {
                return FuncLookup::ParamErr {
                    name: t_name.to_string(),
                    rule,
                };
            }
        }
        return FuncLookup::Found {
            entry: item.clone(),
            name: t_name.to_string(),
        };
    }
    FuncLookup::None
}

pub(super) enum OwnedLookup {
    Found { entry: Arc<BuildDic> },
    ParamErr(String),
    None,
}

/// [run_func_indexed] 的无分配版本（供 $函数$ 热路径使用）。
pub(super) fn find_func_owned(
    data: &crate::runtime::core::model::BuildValue,
    name: &str,
    argc: usize,
    caller_owner: Option<&str>,
) -> OwnedLookup {
    let idx = data.get_func_index();
    let Some(items) = idx.get(name) else {
        return OwnedLookup::None;
    };
    for item in items {
        if item.trigger.as_str() != name {
            continue;
        }
        if item.private && item.owner.as_deref() != caller_owner {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = item.param_spec().max {
            if argc > cap {
                return OwnedLookup::ParamErr(rule.to_string());
            }
        }
        return OwnedLookup::Found {
            entry: item.clone(),
        };
    }
    OwnedLookup::None
}

/// 供 JIT 解析「本地函数」：按当前执行归属找到词条（不做参数规则校验）。
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
pub(crate) fn resolve_local_func(ctx: &ExecCtx, name: &str, argc: usize) -> Option<Arc<BuildDic>> {
    match find_func_owned(&ctx.dic, name, argc, ctx.owner.as_deref()) {
        OwnedLookup::Found { entry, .. } => Some(entry),
        _ => None,
    }
}

/// 函数调用分发。
pub fn funcs(ctx: &ExecCtx, args: &Args) -> Result<Value> {
    funcs_impl(ctx, args, &[], true, None)
}

/// 函数调用分发的内部实现；slots 为实参「单个 %变量%」的静态槽 ID（可为空）。
///
/// `$?函数 参数$` 与 `$!函数$` 对称：成功结果解包内部值，失败结果从当前函数提前返回。
pub(super) fn funcs_impl(
    ctx: &ExecCtx,
    args: &Args,
    slots: &[Option<u32>],
    allow_spread: bool,
    cache: Option<&crate::runtime::exec::inline_cache::InlineCache>,
) -> Result<Value> {
    let mut propagate = false;
    let mut stripped_args: Option<Args> = None;
    if let Some(Value::Str(first)) = args.list.first() {
        if let Some(rest) = first.strip_prefix('?') {
            propagate = true;
            let mut list = args.list.clone();
            list[0] = Value::Str(rest.to_string());
            stripped_args = Some(Args { list });
        }
    }
    let args = stripped_args.as_ref().unwrap_or(args);
    let res = funcs_dispatch(ctx, args, slots, allow_spread, cache)?;
    if !propagate {
        return Ok(res);
    }
    propagate_result(ctx, res)
}

/// `$?函数$` 的结果处理：成功解包，失败登记提前返回；非结果值报类型错误。
fn propagate_result(ctx: &ExecCtx, value: Value) -> Result<Value> {
    // 被调过程已经通过异常通道报错并终止时，不再重复包装成类型错误。
    if ctx.stop() {
        return Ok(value);
    }
    if !super::in_result_fn() {
        let enc = ErrorValue::new(
            crate::runtime::core::value::error_kind::TYPE,
            "? 只能出现在函数 / 方法 / 函数框内",
        )
        .encode();
        return Ok(Value::Str(handle_func_error(ctx, "?", &enc, false)));
    }
    match value {
        Value::Result(r) => {
            if r.ok {
                Ok(r.value.clone())
            } else {
                ctx.sys.set_ret_result(r.clone());
                ctx.sys.halted.store(true, std::sync::atomic::Ordering::Relaxed);
                ctx.set_stop(true);
                Ok(Value::Str(String::new()))
            }
        }
        other => {
            let msg = format!(
                "? 只能解包结果值，实际为 {}",
                crate::lang::types::value_type_name(&other)
            );
            let enc = ErrorValue::new(
                crate::runtime::core::value::error_kind::TYPE,
                msg,
            )
            .encode();
            Ok(Value::Str(handle_func_error(ctx, "?", &enc, false)))
        }
    }
}

/// 函数调用分发主体。
fn funcs_dispatch(
    ctx: &ExecCtx,
    args: &Args,
    slots: &[Option<u32>],
    allow_spread: bool,
    cache: Option<&crate::runtime::exec::inline_cache::InlineCache>,
) -> Result<Value> {
    if args.list.is_empty() {
        return Ok(Value::Str("$$".to_string()));
    }
    if ctx.stop() {
        return Ok(Value::Str(String::new()));
    }
    // `$函数 ...%数组%$` / `...%文本%$`：数组元素或字符逐个展开成实参；展开后槽位对不上，按无槽重跑一次。
    if allow_spread && has_spread_args(args) {
        let expanded = expand_spread_args(ctx, args);
        return funcs_dispatch(ctx, &expanded, &[], false, None);
    }
    if ctx.sys.no_func.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(Value::Str(format!("${}$", args.string_list().join(" "))));
    }

    let raw_name = match args.list.first() {
        Some(Value::Str(s)) => s.as_str(),
        _ => "",
    };
    let (name, capture_err) = match raw_name.strip_prefix('!') {
        Some(stripped) => {
            ctx.val.scope.set("报错", Value::Str(String::new()));
            (stripped, true)
        }
        None => (raw_name, false),
    };
    let _call_depth = match enter_call_depth() {
        Ok(guard) => guard,
        Err(limit) => {
            let ev = depth_error_value(ctx, limit, current_call_depth());
            return Ok(Value::Str(handle_error_value(ctx, name, ev, capture_err)));
        }
    };

    if name == "广播" {
        // `广播 $名称 参数...$`：第一个参数是广播名，其余是数据。
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rest = args.string_after_list(1);
            if let Some((raw_name, raw_data)) = rest.split_first() {
                let target = crate::runtime::core::value::convert::any_to_string(&eval_arg_text(ctx, raw_name));
                let target = target.trim();
                if !target.is_empty() {
                    let values: Vec<Value> = raw_data
                        .iter()
                        .map(|raw| eval_arg_text(ctx, raw))
                        .collect();
                    // 单个参数保留原值（服务器对象等）；多个参数沿用空格拼接的文本。
                    let data = match values.len() {
                        0 => Value::Str(String::new()),
                        1 => values.into_iter().next().unwrap_or(Value::Str(String::new())),
                        _ => Value::Str(
                            values
                                .iter()
                                .map(crate::runtime::core::value::convert::any_to_string)
                                .collect::<Vec<_>>()
                                .join(" "),
                        ),
                    };
                    crate::runtime::state::broadcast::emit(target, &data);
                }
            }
        }
        return Ok(Value::Str(String::new()));
    }

    if name == "创建JSON" {
        return create_json_struct(ctx, args, capture_err);
    }

    // `//@注入` 函数列表调用：`$a.a$` / `$C.A.a$`。
    if let Some(res) = try_injected_call(ctx, name, args, capture_err) {
        return Ok(res);
    }

    // `类型::方法` 是内部注册键，不能绕开接收者直接调用。
    if name.contains("::") {
        return Ok(Value::Str(handle_func_error(
            ctx,
            name,
            &format!("类型函数不能直接调用：`${}$`；请写成 `$变量.方法$`", name),
            capture_err,
        )));
    }

    if name.len() > 2 && !name.starts_with('.') && !name.starts_with('%') {
        if let Some((var_name, member)) = split_member_call(name) {
            // 当前实例：内部保留名 `_自身_`，或类名（实例所属类 / 任一祖先类）。
            let named_inst = match ctx.val.get(var_name) {
                Some(Value::Class(class_data)) => Some(class_data),
                _ => None,
            };
            let is_self_name = var_name == crate::runtime::core::model::SELF
                || ctx
                    .val
                    .scope
                    .self_class()
                    .map(|i| crate::runtime::core::model::instance_named(&ctx.dic.class, &i, var_name))
                    .unwrap_or(false);
            let self_inst = if is_self_name {
                ctx.val.scope.self_class().or_else(|| {
                    if var_name == crate::runtime::core::model::SELF {
                        ctx.dic
                            .resolve_class_data(&ctx.val.get("Class").unwrap_or(Value::Null))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let self_target = self_inst.is_some();
            let target = if is_self_name {
                self_inst.or(named_inst)
            } else {
                named_inst
            };
            // 任务对象方法（`$任务.执行$` 等）与类实例方法同层派发。
            let task_target = if is_self_name {
                None
            } else {
                match ctx.val.get(var_name) {
                    Some(Value::Task(handle)) => Some(handle),
                    _ => None,
                }
            };
            // 上下文对象方法（`$上下文.值$` 等）同层派发。
            let ctx_target = if is_self_name {
                None
            } else {
                match ctx.val.get(var_name) {
                    Some(Value::Ctx(node)) => Some(node),
                    _ => None,
                }
            };
            let mut method_args = vec![member.to_string()];
            method_args.extend(args.string_after_list(1));
            // 父.方法(...)：显式调用父类实现（仅类内方法上下文有意义）。
            if var_name == "父" {
                if let Some(res) = run_parent_method(ctx, &method_args, capture_err) {
                    return Ok(res);
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("父类不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            if let Some(handle) = task_target {
                if let Some(res) = run_task_method(ctx, &handle, &method_args, capture_err) {
                    return Ok(res);
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("任务对象不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            if let Some(node) = ctx_target {
                if let Some(res) = run_ctx_method(ctx, &node, &method_args, capture_err) {
                    return Ok(res);
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("上下文对象不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            if let Some(class_data) = target {
                if let Some(res) = run_class_method(ctx, &class_data, &method_args, capture_err) {
                    return Ok(res);
                }
                // 类名指向自己但实例没有该方法时，退回类名限定注册函数。
                if self_target {
                    if let Some(res) = run_static_method(ctx, var_name, &method_args, capture_err) {
                        return Ok(res);
                    }
                }
                // `//@注入 库名 [别名]` 挂到目标库公开命名空间的函数。
                if !is_self_name {
                    if let Some(res) =
                        try_injected_lib_method(ctx, var_name, &method_args[0], args, name, capture_err)
                    {
                        return Ok(res);
                    }
                }
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("面对象不存在方法：{}", method_args[0]),
                    capture_err,
                )));
            }
            // 类名.注册函数：实例不持有类级可调用名，只有类名限定形态可调用。
            if !is_self_name {
                if let Some(res) = run_static_method(ctx, var_name, &method_args, capture_err) {
                    return Ok(res);
                }
                if let Some(res) =
                    try_injected_lib_method(ctx, var_name, &method_args[0], args, name, capture_err)
                {
                    return Ok(res);
                }
            }
        }
    }

    // 类型方法：`$变量.方法$`。类 / 任务 / 父 / 静态四条既有分支都落空后才尝试，
    // 保证既有语义零回归。接收者必须是取得到的值（类名限定静态调用不在此列）。
    if name.len() > 2 && !name.starts_with('.') && !name.starts_with('%') {
        if let Some((var_name, member)) = split_member_call(name) {
            if let Some(recv) = ctx.val.get(var_name) {
                if !matches!(
                    recv,
                    Value::Class(_) | Value::Task(_) | Value::Func(_) | Value::Ptr(_)
                ) {
                    return type_method_call(ctx, &recv, member, args, capture_err);
                }
            }
        }
    }

    let class_name = name;
    if args.len_ok(&["1.."]) && class_name.len() > 1 && class_name.starts_with('.') {
        let cname = &class_name[1..];
        let mut class_data = ctx
            .dic
            .resolve_class_data(&Value::Str(cname.to_string()))
            .or_else(|| {
                ctx.val
                    .get(cname)
                    .and_then(|v| ctx.dic.resolve_class_data(&v))
            });
        if class_data.is_none() {
            return Err(crate::base::error::EngineError::new("非Class"));
        }
        let cd = class_data.take().unwrap();
        if args.len_ok(&["0"]) {
            return Ok(Value::Str("未知Class方法".to_string()));
        }
        let method_args = args.string_after_list(1);
        if let Some(res) = run_static_method(ctx, cname, &method_args, capture_err) {
            return Ok(res);
        }
        if let Some(res) = run_class_method(ctx, &cd, &method_args, capture_err) {
            return Ok(res);
        }
    } else {
        // 注入函数优先于词库自身函数：执行器注入的处理器带有 `设置变量` 上下文，
        // 同名函数（如机器人库随父词库合并进来的裸名发送函数）应走注入实现。
        if let Some(f) = ctx.dic.my_func.get(name).cloned() {
            let inputs = resolve_call_args(ctx, args);
            let mut di = DicInputs::new(ctx.dic.clone(), ctx.val.clone(), inputs, ctx.output.clone());
            di.in_trigger = ctx.trigger;
            di.caller_p = ctx.caller_p.clone();
            match f(&mut di) {
                Ok(res) => return Ok(res),
                Err(e) => {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        name,
                        &e.message,
                        capture_err,
                    )))
                }
            }
        }
        let lookup = match cache.and_then(|c| c.lookup_call(ctx, name, args.len())) {
            Some(entry) => OwnedLookup::Found { entry },
            None => {
                let resolved = find_func_owned(&ctx.dic, name, args.len(), ctx.owner.as_deref());
                if let OwnedLookup::Found { entry } = &resolved {
                    if let Some(c) = cache {
                        c.store_call(ctx, name, args.len(), entry.clone());
                    }
                }
                resolved
            }
        };
        match lookup {
            OwnedLookup::Found { entry } => {
                let fname = entry.trigger.as_str();
                // 函数黑白名单必须覆盖词库内自定义函数：自定义函数走词条索引的快速路径，
                // 不经过下方的内置函数分发表，因此在这里先做同一层检查。
                if ctx.dic.func_sandboxed()
                    && crate::security::sandbox::is_blocked_with(
                        &ctx.dic.sandbox_funcs,
                        &ctx.dic.sandbox_allow,
                        fname,
                    )
                {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        fname,
                        &format!("沙箱模式下禁止调用函数：{}", fname),
                        capture_err,
                    )));
                }
                if funcs::has_func(name) && !shadowable_builtin(name) {
                    return Ok(Value::Str(handle_func_error(
                        ctx,
                        name,
                        &format!("禁止覆盖系统内置函数：{}", name),
                        capture_err,
                    )));
                }
                let funcv = pooled_val();
                // 直接取库模块，避免每次调用都先把 owner 克隆成 String。
                let module = if let Some(owner) = entry.owner.as_deref() {
                    Some(crate::runtime::dict::runner::lib_module(owner))
                } else if let Some(lib) = entry.source_lib.as_deref() {
                    Some(crate::runtime::dict::runner::lib_module(lib))
                } else if crate::runtime::dict::runner::path_maybe_lib(&ctx.val.root()) {
                    ctx_lib_name(ctx).map(|name| crate::runtime::dict::runner::lib_module(&name))
                } else {
                    None
                };
                if let Some(m) = &module {
                    funcv.set_parent(Some(m.clone()));
                } else {
                    // 函数不继承调用方执行帧的局部变量：只能读自己的帧与包级（实例根）；
                    // 需要读调用方变量时用 `继承`（`_给出_`）显式带过去。
                    funcv.set_parent(Some(ctx.val.root()));
                }
                let _inherited = if let Some(give) = caller_give(&ctx.val.scope) {
                    for v in give.split(',') {
                        if let Some(Value::Str(set)) = ctx.val.get(v) {
                            funcv.set(v, Value::Str(set));
                        }
                    }
                    ctx.val.scope.set_raw("_继承_", Value::Str(String::new()));
                    true
                } else {
                    false
                };
                let cap_rule = if entry.param_rule.is_empty() {
                    "0"
                } else {
                    entry.param_rule.as_str()
                };
                let named_spec = entry.param_spec();
                let named_rule = named_spec.is_named();
                let has_named = has_named_args(args, named_spec);
                let ordered_args;
                let args: &Args = if has_named {
                    ordered_args = reorder_named_args_spec(args, named_spec);
                    &ordered_args
                } else {
                    args
                };
                let arg_has_bracket = args
                    .list
                    .iter()
                    .skip(1)
                    .any(|v| matches!(v, Value::Str(s) if s.contains('[')));
                let arg_has_nested = args
                    .list
                    .iter()
                    .skip(1)
                    .any(|v| matches!(v, Value::Str(s) if s.contains('$')));
                let fast_call = crate::runtime::core::model::is_plain_trigger(fname)
                    && !fname.contains(['%', '$', '['])
                    && !arg_has_bracket
                    && !arg_has_nested
                    && !has_named;
                let need = entry.var_needs();
                let need_params = need.params || named_rule;
                let argc = args.len();
                let type_bindings;
                if fast_call {
                    let (t_id, tw_id, p0_id, param0_id) = crate::runtime::dict::runner::reserved_call_ids();
                    if need.trigger {
                        funcv.set_id(t_id, Value::Str(fname.to_string()));
                    }
                    if need_params {
                        funcv.set_id(param0_id, Value::Str(fname.to_string()));
                    }
                    let mut paren0 = if need.paren0 {
                        let mut s = String::with_capacity(fname.len() + 8);
                        s.push_str(fname);
                        Some(s)
                    } else {
                        None
                    };
                    let mut has_space = false;
                    let mut rest_values: Vec<Value> = Vec::new();
                    for (i, arg) in args.list.iter().skip(1).enumerate() {
                        let raw = match arg {
                            Value::Str(s) => s.as_str(),
                            _ => "",
                        };
                        let v = match slots.get(i).copied().flatten() {
                            Some(id) => match ctx.val.get_id(id) {
                                Some(Value::Str(s)) => Value::Str(s),
                                Some(v) => v,
                                None => Value::Str(raw.to_string()),
                            },
                            None => match arg {
                                Value::Str(s) => crate::runtime::render::template::val_text_str(
                                    &ctx.val.scope,
                                    Some(&ctx.val.root()),
                                    s.as_str(),
                                ),
                                _ => arg.clone(),
                            },
                        };
                        if let Some(p) = &mut paren0 {
                            p.push(' ');
                            match &v {
                                Value::Str(s) => p.push_str(s),
                                other => p.push_str(&any_to_string(other)),
                            }
                        }
                        if matches!(&v, Value::Str(s) if s.contains(' ')) {
                            has_space = true;
                        }
                        if named_spec.rest.is_some() {
                            rest_values.push(v.clone());
                        }
                        if need_params {
                            let id = crate::runtime::dict::runner::param_id(i + 1);
                            if id != 0 {
                                funcv.set_id(id, v.clone());
                            } else {
                                funcv.set(&format!("参数{}", i + 1), v.clone());
                            }
                        }
                        if need.paren0 {
                            funcv.set(&format!("括号{}", i + 1), v);
                        }
                    }
                    if need_params && has_space {
                        let mut joined = String::from(fname);
                        for i in 1..=argc {
                            joined.push(' ');
                            joined.push_str(&param_text(&funcv, i));
                        }
                        for (i, part) in joined.split(' ').enumerate().skip(argc + 1) {
                            let id = crate::runtime::dict::runner::param_id(i);
                            if id != 0 {
                                funcv.set_id(id, Value::Str(part.to_string()));
                            } else {
                                funcv.set(&format!("参数{}", i), Value::Str(part.to_string()));
                            }
                        }
                    }
                    if let Some(p) = paren0 {
                        funcv.set_id(p0_id, Value::Str(p));
                    }
                    if need.trigger_word {
                        funcv.set_id(tw_id, Value::Str(args.joined()));
                    }
                    if need_params {
                        if let Some(cap) = named_spec.max {
                            for i in (argc + 1)..=cap {
                                let id = crate::runtime::dict::runner::param_id(i);
                                if id != 0 {
                                    funcv.set_id(id, Value::Str(String::new()));
                                } else {
                                    funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                                }
                                if need.paren0 {
                                    funcv.set(&format!("括号{}", i), Value::Str(String::new()));
                                }
                            }
                        }
                    }
                    if named_rule {
                        apply_named_params_spec(ctx, named_spec, &funcv);
                    }
                    if named_spec.rest.is_some() {
                        apply_rest_param_spec(named_spec, &funcv, &rest_values);
                    }
                    match crate::lang::types::check_rule_frame_bind(
                        cap_rule,
                        &funcv,
                        argc,
                        &entry.type_params,
                    ) {
                        Ok(b) => type_bindings = b,
                        Err(err) => {
                            return Ok(Value::Str(handle_func_error(
                                ctx,
                                name,
                                &crate::lang::types::encode_error(&err),
                                capture_err,
                            )))
                        }
                    }
                    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
                    if let Some(res) = crate::runtime::exec::jit::try_call_func(ctx, &entry, &funcv) {
                        if let Some(enc) = entry
                            .ret_type
                            .as_ref()
                            .and_then(|ty| return_type_error_bind(fname, &res, ty, &type_bindings))
                        {
                            recycle_val(funcv);
                            return Ok(Value::Str(handle_func_error(ctx, name, &enc, capture_err)));
                        }
                        recycle_val(funcv);
                        return Ok(Value::Str(res));
                    }
                } else {
                    let text = args.joined();
                    funcv.set("触发", Value::Str(fname.to_string()));
                    funcv.set("触发词", Value::Str(text.clone()));
                    run_trigger_eval(ctx, &text, fname, &funcv);
                    let bound = apply_positional_args_values(ctx, &args.list[1..], &funcv);
                    if let Some(cap) = named_spec.max {
                        for i in args.list.len()..=cap {
                            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
                        }
                    }
                    if need.paren0 {
                        for (i, value) in bound.iter().enumerate() {
                            funcv.set(&format!("括号{}", i + 1), value.clone());
                        }
                        if let Some(cap) = named_spec.max {
                            for i in bound.len() + 1..=cap {
                                funcv.set(&format!("括号{}", i), Value::Str(String::new()));
                            }
                        }
                    }
                    apply_named_params_spec(ctx, named_spec, &funcv);
                    apply_rest_param_spec(named_spec, &funcv, &bound);
                    match crate::lang::types::check_rule_frame_bind(
                        cap_rule,
                        &funcv,
                        argc,
                        &entry.type_params,
                    ) {
                        Ok(b) => type_bindings = b,
                        Err(err) => {
                            return Ok(Value::Str(handle_func_error(
                                ctx,
                                name,
                                &crate::lang::types::encode_error(&err),
                                capture_err,
                            )))
                        }
                    }
                }
                let mut child = PooledFrame::new(
                    ctx.dic.clone(),
                    ctx.val.root().clone(),
                    funcv,
                    entry.owner.clone(),
                );
                if entry.auto_import {
                    child.caller_p = Some(ctx.val.scope.clone());
                }
                let cached = crate::runtime::dict::runner::compiled_instrs_cached(&entry, ctx.dic.fold_env());
                let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
                let _source = crate::runtime::dict::runner::enter_source_path(&entry.source_path);
                let _stack_frame = push_call_frame(name, entry.source_path.as_ref(), ctx.line());
                let res = {
                    let _dbg_frame = DebugFrameGuard::enter(name);
                    let _result_fn = ResultFnGuard::enter();
                    dic_run_instrs_meta_boundary(&child, &cached.instrs, cached.skip_line)
                };
                if child.halted() {
                    if let Some(enc) =
                        result_return_type_error(&child.sys, fname, entry.ret_type.as_ref())
                    {
                        return Ok(Value::Str(handle_func_error(ctx, name, &enc, capture_err)));
                    }
                    return Ok(take_call_result(
                        &child.sys,
                        res,
                        true,
                        force_text_return(entry.ret_type.as_ref()),
                    ));
                }
                if child.stop() {
                    let child_err = child.val.scope.get("报错");
                    if capture_err {
                        let ev = match child_err {
                            Some(Value::Error(e)) => Value::Error(e),
                            Some(v) => Value::Str(any_to_string(&v)),
                            None => Value::Str(res.clone()),
                        };
                        ctx.val.scope.set("报错", ev);
                        return Ok(Value::Str(String::new()));
                    }
                    if let Some(Value::Error(e)) = child_err {
                        return Ok(Value::Str(handle_error_value(ctx, name, e, false)));
                    }
                    let mut err_msg = child.val.scope.get_str("报错");
                    if err_msg.is_empty() {
                        err_msg = res;
                    }
                    return Ok(Value::Str(handle_func_error(ctx, name, &err_msg, false)));
                }
                if let Some(enc) = entry.ret_type.as_ref().and_then(|ty| {
                    check_return_bound(&child.sys, fname, &res, ty, &type_bindings)
                }) {
                    return Ok(Value::Str(handle_func_error(ctx, name, &enc, capture_err)));
                }
                return Ok(bind_return_value(
                    take_call_result(
                        &child.sys,
                        res,
                        false,
                        force_text_return(entry.ret_type.as_ref()),
                    ),
                    entry.ret_type.as_ref(),
                ));
            }
            OwnedLookup::ParamErr(rule) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &format!("参数数量错误(需要{}，实际{})", rule, args.len()),
                    capture_err,
                )));
            }
            OwnedLookup::None => {}
        }
    }

    if let Some(Value::Func(f)) = ctx.val.get(name) {
        let inputs = resolve_call_args(ctx, &reorder_named_args(args, &f.params));
        if let Err(err) = crate::lang::types::check_rule_args_bind(
            &f.params,
            inputs.list.get(1..).unwrap_or(&[]),
            &f.type_params,
        ) {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &crate::lang::types::encode_error(&err),
                capture_err,
            )));
        }
        return Ok(run_func_box(ctx, &f, &inputs, name, capture_err));
    }

    if let Some(Value::Ptr(p)) = ctx.val.get(name) {
        return Ok(Value::Str(crate::runtime::dict::runner::ptr_run(
            &p,
            &args.string_after(1),
        )));
    }

    let inputs = resolve_call_args(ctx, args);

    let func_name = raw_name;
    if func_name.len() > 2 && func_name.starts_with('%') && func_name.ends_with('%') {
        let tstr = args.string_after(1);
        let fname = &func_name[1..func_name.len() - 1];
        if let Some(Value::Func(f)) = ctx.val.get(fname) {
            let inputs = resolve_call_args(ctx, &reorder_named_args(args, &f.params));
            if let Err(err) = crate::lang::types::check_rule_args_bind(
                &f.params,
                inputs.list.get(1..).unwrap_or(&[]),
                &f.type_params,
            ) {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    fname,
                    &crate::lang::types::encode_error(&err),
                    capture_err,
                )));
            }
            return Ok(run_func_box(ctx, &f, &inputs, fname, capture_err));
        }
        if let Some(Value::Ptr(p)) = ctx.val.get(fname) {
            return Ok(Value::Str(crate::runtime::dict::runner::ptr_run(&p, &tstr)));
        }
    }

    if ctx.dic.func_sandboxed() {
        let blocked =
            crate::security::sandbox::is_blocked_with(&ctx.dic.sandbox_funcs, &ctx.dic.sandbox_allow, name);
        if blocked {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &format!("沙箱模式下禁止调用函数：{}", name),
                capture_err,
            )));
        }
    }

    if let Some(f) = ctx.dic.my_func.get(name).cloned() {
        let mut di = DicInputs::new(ctx.dic.clone(), ctx.val.clone(), inputs, ctx.output.clone());
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        match f(&mut di) {
            Ok(res) => return Ok(res),
            Err(e) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &e.message,
                    capture_err,
                )))
            }
        }
    }

    if let Some(def) = funcs::get_func_owned(name, ctx.owner.as_deref()) {
        if let Err(e) = crate::security::sandbox::guard_call(name, &inputs) {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &e.message,
                capture_err,
            )));
        }
        if !def.unlimited && inputs.len() > def.l as usize {
            return Ok(Value::Str(handle_func_error(
                ctx,
                name,
                &format!("参数数量错误(需要{}，实际{})", def.l, inputs.len()),
                capture_err,
            )));
        }
        let mut di = DicInputs::new(ctx.dic.clone(), ctx.val.clone(), inputs, ctx.output.clone());
        di.raw = Some(args.clone());
        di.in_trigger = ctx.trigger;
        di.caller_p = ctx.caller_p.clone();
        match crate::runtime::registry::invoke(&def, name, &mut di) {
            Ok(res) => return Ok(res),
            Err(e) => {
                return Ok(Value::Str(handle_func_error(
                    ctx,
                    name,
                    &e.message,
                    capture_err,
                )))
            }
        }
    }

    Ok(Value::Str(format!("${}$", args.string_list().join(" "))))
}
