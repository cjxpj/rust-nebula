use super::*;

/// `$创建JSON 结构体名 原数据$`：按 `[JSON]结构体` 的字段类型校验原数据（判断），
/// 通过后返回结构体值；不符抛可捕获的类型错误。
pub(super) fn create_json_struct(ctx: &ExecCtx, args: &Args, capture_err: bool) -> Result<Value> {
    let name = match args.list.get(1) {
        Some(Value::Str(s)) => crate::runtime::core::value::convert::any_to_string(&eval_arg_text(ctx, s)),
        Some(other) => crate::runtime::core::value::convert::any_to_string(other),
        None => {
            let msg = "创建JSON 缺少结构体名".to_string();
            return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
        }
    };
    let name = name.trim().to_string();
    if name.is_empty() {
        let msg = "创建JSON 缺少结构体名".to_string();
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    }
    // 结构体必须是已声明的 [JSON] 常量。
    let Some(template_raw) = ctx.val.get(&name) else {
        let msg = format!("未知的 JSON 结构体：{}", name);
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    };
    // [JSON] 常量以 JSON 文本存储，先解析成值再按字段推断类型。
    let template = match &template_raw {
        Value::Str(s) => match serde_json::from_str::<serde_json::Value>(s.trim()) {
            Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
            Err(_) => template_raw.clone(),
        },
        other => other.clone(),
    };
    let Some(raw) = args.list.get(2) else {
        let msg = "创建JSON 缺少原数据".to_string();
        return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
    };
    // 原数据：JSON 文本 / 变量值 → 值。
    let value = match raw {
        Value::Str(s) => {
            let text = crate::runtime::core::value::convert::any_to_string(&eval_arg_text(ctx, s));
            let trimmed = text.trim();
            match serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
                Err(_) => {
                    let mut shown = trimmed.to_string();
                    if shown.chars().count() > 40 {
                        shown = shown.chars().take(40).collect::<String>() + "…";
                    }
                    let msg = format!("创建JSON 原数据不是合法 JSON：{}", shown);
                    return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
                }
            }
        }
        Value::Map(_) | Value::List(_) => raw.clone(),
        Value::Tuple(items) => Value::list((**items).clone()),
        _ => {
            let msg = "创建JSON 原数据应为 JSON 文本或对象/数组".to_string();
            return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &msg, capture_err)));
        }
    };
    // 结构体字段描述：模板给出默认值，`json_fields` 补全「只声明」字段；
    // 校验通过后挂上结构体类型，后续写入按字段校验。
    let Some(schema) = super::json_ops::build_struct_schema(ctx, &name, &template) else {
        let ty = crate::lang::types::type_of_value(&template);
        if let Err(e) = crate::lang::types::check_value(&value, &ty) {
            let enc =
                crate::lang::types::encode_error(&format!("结构体「{}」校验失败：{}", name, e));
            return Ok(Value::Str(handle_func_error(ctx, "创建JSON", &enc, capture_err)));
        }
        return Ok(value);
    };
    match crate::runtime::core::value::struct_schema::bind_struct_named(value, schema) {
        Ok(bound) => Ok(bound),
        Err(e) => {
            let enc =
                crate::lang::types::encode_error(&format!("结构体「{}」校验失败：{}", name, e));
            Ok(Value::Str(handle_func_error(ctx, "创建JSON", &enc, capture_err)))
        }
    }
}

pub(super) fn new_class_instance(ctx: &ExecCtx, args: &Args, capture_err: bool) -> Result<Value> {
    let class_name = args.string(1);
    if class_name.is_empty() {
        return Err(crate::base::error::EngineError::new(
            "new 参数错误：变量:new $类名 参数...$",
        ));
    }
    let Some(class_data) = ctx.dic.class.get(&class_name).cloned() else {
        return Err(crate::base::error::EngineError::new(format!(
            "非Class：{}",
            class_name
        )));
    };
    // 原生类构造前按同一张守卫表检查参数。ZIP 没有 new 脚本方法，只靠方法内的
    // guard_path_arg 拦不住 `变量:new $ZIP 沙箱外路径$`，所以这里必须先校验。
    if crate::security::sandbox::is_native_class(&class_name)
        && crate::security::sandbox::native_method_spec(&class_name, "new").is_some()
    {
        let mut params = Vec::new();
        for a in args.string_after_list(2) {
            let v = eval_arg_text(ctx, &a);
            params.push(match v {
                Value::Str(s) => s,
                _ => String::new(),
            });
        }
        if let Err(e) = crate::security::sandbox::guard_native(&class_name, "new", &params) {
            return Err(crate::base::error::EngineError::new(e.message));
        }
    }
    let new_val = Val::arc();
    new_val.set_class_name(Some(class_name.clone()));
    let statics: Vec<String> = class_data.local_value.statics();
    for (k, v) in class_data.local_value.get_all() {
        if !statics.iter().any(|s| s == &k) {
            new_val.set(&k, v);
        }
    }
    if let Some(props) = class_data.local_value.props() {
        new_val.set_props(props);
    }
    let extra: Vec<String> = args.string_after_list(2);
    let chain = crate::runtime::core::model::class_chain(&ctx.dic.class, &class_name);
    let instance = Arc::new(ClassInstance {
        local_value: new_val.clone(),
        dic_funcs: class_data.dic_funcs.clone(),
        fn_map: class_data.fn_map.clone(),
    });
    // 构造顺序：父构造 → … → 子构造（逐层）。
    let mut scripted = false;
    for cn in chain.iter().rev() {
        if let Some(entry) = crate::runtime::core::model::class_own_new(&ctx.dic.class, cn) {
            scripted = true;
            let layer = match ctx.dic.class.get(cn) {
                Some(c) if cn != &class_name => Arc::new(ClassInstance {
                    local_value: new_val.clone(),
                    dic_funcs: c.dic_funcs.clone(),
                    fn_map: c.fn_map.clone(),
                }),
                _ => instance.clone(),
            };
            if let Some(err) =
                run_script_ctor(ctx, &layer, &entry, &extra, capture_err, &class_name)
            {
                return Ok(Value::Str(err));
            }
        }
    }
    if !scripted {
        if let Some(f) = instance.fn_map.get("new").cloned() {
            let mut list = vec![Value::Str("new".to_string())];
            for a in extra.iter() {
                list.push(eval_arg_text(ctx, a));
            }
            let inputs = Args { list };
            let funcv = Val::arc();
            funcv.set("触发", Value::Str("new".to_string()));
            funcv.set(
                "触发词",
                Value::Str(if extra.is_empty() {
                    "new".to_string()
                } else {
                    format!("new {}", extra.join(" "))
                }),
            );
            funcv.set("Class", Value::Class(instance.clone()));
            funcv.set_self_class(Some(instance.clone()));
            let child = ctx.child(funcv, false);
            let mut di = DicInputs::new(
                ctx.dic.clone(),
                child.val.clone(),
                inputs,
                ctx.output.clone(),
            );
            di.in_trigger = ctx.trigger;
            di.caller_p = ctx.caller_p.clone();
            f(&mut di)?;
        }
    }
    Ok(Value::Class(instance))
}

pub(super) fn invoke_class_entry(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    entry: &Arc<BuildDic>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let ordered_args = reorder_named_args(&Args::from_strings(method_args.to_vec()), cap_rule);
    let method_args = ordered_args.string_list();
    let method_args = method_args.as_slice();
    let t_str = method_args.join(" ");
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        if method_args.len() - 1 > cap {
            return Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &format!(
                    "参数数量错误(需要{}，实际{})",
                    cap_rule,
                    method_args.len() - 1
                ),
                capture_err,
            )));
        }
    }
    let funcv = pooled_val();
    funcv.set_call_frame(true);
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| entry.source_lib.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
    funcv.set("触发", Value::Str(method_args[0].clone()));
    funcv.set("触发词", Value::Str(t_str.clone()));
    funcv.set("Class", Value::Class(class_data.clone()));
    funcv.set_self_class(Some(class_data.clone()));
    run_trigger_eval(ctx, &t_str, &method_args[0], &funcv);
    let bound = apply_positional_args(ctx, &method_args[1..], &funcv);
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        for i in method_args.len()..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
            funcv.set(&format!("括号{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::lang::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        method_args.len() - 1,
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &crate::lang::types::encode_error(&err),
                capture_err,
            )))
        }
    };
    let child = PooledFrame::new(
        ctx.dic.clone(),
        ctx.val.root(),
        funcv,
        entry.owner.clone(),
    );
    let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
    let _source = crate::runtime::dict::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(&method_args[0], entry.source_path.as_ref(), ctx.line());
    let res = {
        let _dbg_frame = DebugFrameGuard::enter(&method_args[0]);
        let _result_fn = ResultFnGuard::enter();
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    // 方法体内的报错按普通函数调用的方式向调用方传播（含成员类型校验失败）；
    // `返回` 是正常收尾，不算错误。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Some(Value::Str(handle_error_value(
                ctx,
                &method_args[0],
                e,
                capture_err,
            )));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Some(Value::Str(handle_func_error(
            ctx,
            &method_args[0],
            &msg,
            capture_err,
        )));
    }
    if !child.stop() && !child.halted() {
        if let Some(enc) = entry.ret_type.as_ref().and_then(|ty| {
            check_return_bound(&child.sys, &method_args[0], &res, ty, &type_bindings)
        }) {
            return Some(Value::Str(handle_func_error(
                ctx,
                &method_args[0],
                &enc,
                capture_err,
            )));
        }
    }
    if let Some(enc) = result_return_type_error(&child.sys, &method_args[0], entry.ret_type.as_ref())
    {
        return Some(Value::Str(handle_func_error(
            ctx,
            &method_args[0],
            &enc,
            capture_err,
        )));
    }
    Some(bind_return_value(
        take_call_result(
            &child.sys,
            res,
            child.halted(),
            force_text_return(entry.ret_type.as_ref()),
        ),
        entry.ret_type.as_ref(),
    ))
}

/// 运行一层脚本构造器；Some 为已按 capture_err 规则处理的错误文本。
pub(super) fn run_script_ctor(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    entry: &Arc<BuildDic>,
    extra: &[String],
    capture_err: bool,
    class_name: &str,
) -> Option<String> {
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    let mut raw_extra = Vec::with_capacity(extra.len() + 1);
    raw_extra.push("new".to_string());
    raw_extra.extend(extra.iter().cloned());
    let ordered_args = reorder_named_args(&Args::from_strings(raw_extra), cap_rule);
    let extra: Vec<String> = ordered_args.string_list().into_iter().skip(1).collect();
    let extra = extra.as_slice();
    let msg = if extra.is_empty() {
        "new".to_string()
    } else {
        format!("new {}", extra.join(" "))
    };
    let funcv = pooled_val();
    funcv.set_call_frame(true);
    let module_name = entry
        .owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| entry.source_lib.as_deref().map(str::to_string))
        .or_else(|| ctx_lib_name(ctx));
    wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
    funcv.set("Class", Value::Class(class_data.clone()));
    funcv.set_self_class(Some(class_data.clone()));
    run_trigger_eval(ctx, &msg, "new", &funcv);
    let bound = apply_positional_args(ctx, extra, &funcv);
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        for i in (extra.len() + 1)..=cap {
            funcv.set(&format!("参数{}", i), Value::Str(String::new()));
            funcv.set(&format!("括号{}", i), Value::Str(String::new()));
        }
    }
    apply_named_params(ctx, cap_rule, &funcv);
    apply_rest_param(cap_rule, &funcv, &bound);
    let type_bindings = match crate::lang::types::check_rule_frame_bind(
        cap_rule,
        &funcv,
        extra.len(),
        &entry.type_params,
    ) {
        Ok(b) => b,
        Err(err) => {
            return Some(handle_func_error(
                ctx,
                class_name,
                &crate::lang::types::encode_error(&err),
                capture_err,
            ))
        }
    };
    let child = PooledFrame::new(
        ctx.dic.clone(),
        ctx.val.root(),
        funcv,
        entry.owner.clone(),
    );
    let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
    let _source = crate::runtime::dict::runner::enter_source_path(&entry.source_path);
    let _stack_frame = push_call_frame(class_name, entry.source_path.as_ref(), ctx.line());
    let out = {
        let _dbg_frame = DebugFrameGuard::enter(class_name);
        let _result_fn = ResultFnGuard::enter();
        dic_run_instrs_boundary(&child, &entry.compiled_instrs(ctx.dic.fold_env()))
    };
    // 构造体内的报错按普通函数调用的方式向调用方传播（含成员类型校验失败）；
    // `返回` 是正常收尾，不算错误。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Some(handle_error_value(ctx, class_name, e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = out;
        }
        return Some(handle_func_error(ctx, class_name, &msg, capture_err));
    }
    if let Some(err) = entry
        .ret_type
        .as_ref()
        .and_then(|ty| return_type_error_bind(class_name, &out, ty, &type_bindings))
    {
        return Some(handle_func_error(ctx, class_name, &err, capture_err));
    }
    ctx.output.add(&out);
    None
}

/// 任务对象方法：执行 / 等待 / 取消 / 状态。
pub(super) fn run_task_method(
    ctx: &ExecCtx,
    task: &Arc<crate::runtime::state::task::TaskHandle>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    let method = method_args.first()?.as_str();
    match method {
        "执行" => {
            if let Err(e) = task.execute() {
                return Some(Value::Str(handle_func_error(ctx, method, &e, capture_err)));
            }
            Some(Value::Task(task.clone()))
        }
        "等待" => {
            let timeout_ms = match method_args.get(1) {
                Some(raw) => {
                    let text = any_to_string(&eval_arg_text(ctx, raw));
                    let text = text.trim();
                    if text.is_empty() {
                        None
                    } else {
                        match text.parse::<i64>() {
                            Ok(ms) if ms >= 0 => (ms > 0).then_some(ms as u64),
                            Ok(_) => {
                                return Some(Value::Str(handle_func_error(
                                    ctx,
                                    method,
                                    "超时毫秒不能为负数",
                                    capture_err,
                                )))
                            }
                            Err(_) => {
                                return Some(Value::Str(handle_func_error(
                                    ctx,
                                    method,
                                    &format!("超时毫秒需要非负整数，实际为：{text}"),
                                    capture_err,
                                )))
                            }
                        }
                    }
                }
                None => None,
            };
            match task.wait(timeout_ms) {
                Ok(out) => Some(Value::Str(out)),
                Err(msg) => Some(Value::Str(handle_func_error(ctx, method, &msg, capture_err))),
            }
        }
        "取消" => {
            task.request_cancel();
            Some(Value::Str("true".to_string()))
        }
        "状态" => Some(Value::Str(task.status_name().to_string())),
        _ => None,
    }
}

/// 上下文对象方法：取消 / 已取消 / 原因 / 检查 / 截止 / 剩余 / 值 / 有 / 全部值 / 带取消 / 带超时 / 带值。
pub(super) fn run_ctx_method(
    ctx: &ExecCtx,
    node: &Arc<crate::runtime::state::context::ContextNode>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    let method = method_args.first()?.as_str();
    let text_arg = |ctx: &ExecCtx, i: usize| -> Option<String> {
        method_args
            .get(i)
            .map(|raw| any_to_string(&eval_arg_text(ctx, raw)))
    };
    match method {
        "取消" => {
            let reason = text_arg(ctx, 1).filter(|s| !s.is_empty());
            Some(Value::Bool(node.cancel(reason)))
        }
        "已取消" => Some(Value::Bool(node.is_cancelled())),
        "原因" => Some(Value::Str(node.error_text().unwrap_or_default())),
        "检查" => match node.error_text() {
            Some(msg) => Some(Value::Str(handle_func_error(ctx, method, &msg, capture_err))),
            None => Some(Value::Str(String::new())),
        },
        "截止" => Some(match node.deadline_ms() {
            Some(ms) => Value::number(ms),
            None => Value::Null,
        }),
        "剩余" => Some(Value::number(node.remaining_ms().unwrap_or(-1))),
        "值" => {
            let key = text_arg(ctx, 1).unwrap_or_default();
            if key.is_empty() {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    method,
                    "缺少键名",
                    capture_err,
                )));
            }
            Some(node.value(&key).unwrap_or(Value::Null))
        }
        "有" => {
            let key = text_arg(ctx, 1).unwrap_or_default();
            Some(Value::Bool(!key.is_empty() && node.value(&key).is_some()))
        }
        "全部值" => Some(Value::map(node.all_values())),
        "带取消" => Some(Value::Ctx(node.derive_cancel())),
        "带超时" => {
            let raw = match text_arg(ctx, 1) {
                Some(s) => s,
                None => {
                    return Some(Value::Str(handle_func_error(
                        ctx,
                        method,
                        "需要超时毫秒",
                        capture_err,
                    )))
                }
            };
            let trimmed = raw.trim();
            match trimmed.parse::<i64>() {
                Ok(ms) if ms >= 0 => Some(Value::Ctx(node.derive_timeout(ms as u64))),
                Ok(_) => Some(Value::Str(handle_func_error(
                    ctx,
                    method,
                    "超时毫秒不能为负数",
                    capture_err,
                ))),
                Err(_) => Some(Value::Str(handle_func_error(
                    ctx,
                    method,
                    &format!("超时毫秒需要非负整数，实际为：{trimmed}"),
                    capture_err,
                ))),
            }
        }
        "带值" => {
            let key = match text_arg(ctx, 1) {
                Some(k) => k.trim().to_string(),
                None => {
                    return Some(Value::Str(handle_func_error(
                        ctx,
                        method,
                        "需要键名",
                        capture_err,
                    )))
                }
            };
            if key.is_empty() {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    method,
                    "键名不能为空",
                    capture_err,
                )));
            }
            let value = match method_args.get(2) {
                Some(raw) => eval_arg_text(ctx, raw),
                None => Value::Str(String::new()),
            };
            Some(Value::Ctx(node.derive_value(key, value)))
        }
        _ => None,
    }
}

/// 调用类命名空间里的原生可调用名（`fn_map`，注入类方法）：构造方法输入并执行。
/// `inputs` 为预先求值好的参数（已过原生守卫）；为空时按 `method_args` 现场求值。
pub(super) fn call_native_class_method(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    method_args: &[String],
    inputs: Option<Args>,
    capture_err: bool,
) -> Value {
    let Some(f) = class_data.fn_map.get(&method_args[0]).cloned() else {
        return Value::Str(String::new());
    };
    let inputs = match inputs {
        Some(inputs) => inputs,
        None => {
            let mut list = vec![Value::Str(method_args[0].clone())];
            for a in &method_args[1..] {
                list.push(eval_arg_text(ctx, a));
            }
            Args { list }
        }
    };
    let funcv = Val::arc();
    funcv.set("触发", Value::Str(method_args[0].clone()));
    funcv.set("触发词", Value::Str(method_args.join(" ")));
    funcv.set("Class", Value::Class(class_data.clone()));
    funcv.set_self_class(Some(class_data.clone()));
    let child = ctx.child(funcv, false);
    let mut di = DicInputs::new(
        ctx.dic.clone(),
        child.val.clone(),
        inputs,
        ctx.output.clone(),
    );
    di.in_trigger = ctx.trigger;
    di.caller_p = ctx.caller_p.clone();
    match f(&mut di) {
        Ok(res) => res,
        Err(e) => Value::Str(handle_func_error(ctx, &method_args[0], &e.message, capture_err)),
    }
}

/// 类名限定调用：经 类名.名 访问原生类方法表，不绑定实例。
pub(super) fn run_static_method(
    ctx: &ExecCtx,
    class_name: &str,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    let cd = ctx.dic.class.get(class_name)?.clone();
    // 注入类（原生类）只有方法表：类名限定调用直接落到 fn_map，
    // 让 `$输出.打印 …$` 这种写法不必先 `new` 一次。
    if cd.fn_map.contains_key(&method_args[0]) {
        let mut list = vec![Value::Str(method_args[0].clone())];
        for a in &method_args[1..] {
            list.push(eval_arg_text(ctx, a));
        }
        let inputs = Args { list };
        if crate::security::sandbox::is_native_class(class_name) {
            if let Err(e) = crate::security::sandbox::guard_native(
                class_name,
                &method_args[0],
                &inputs.string_after_list(1),
            ) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    &method_args[0],
                    &e.message,
                    capture_err,
                )));
            }
        }
        return Some(call_native_class_method(
            ctx,
            &cd,
            method_args,
            Some(inputs),
            capture_err,
        ));
    }
    None
}

/// 父.方法(...)：显式调用父类实现，沿用当前实例。
pub(super) fn run_parent_method(ctx: &ExecCtx, method_args: &[String], capture_err: bool) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    let inst = ctx.val.scope.self_class()?;
    let cn = crate::runtime::core::model::class_name_of(&ctx.dic.class, &inst)?;
    let chain = crate::runtime::core::model::class_chain(&ctx.dic.class, &cn);
    let parent = chain.get(1)?.clone();
    let entry = crate::runtime::core::model::class_find_method(&ctx.dic.class, &parent, &method_args[0])?;
    invoke_class_entry(ctx, &inst, &entry, method_args, capture_err)
}

pub(super) fn run_class_method(
    ctx: &ExecCtx,
    class_data: &Arc<ClassInstance>,
    method_args: &[String],
    capture_err: bool,
) -> Option<Value> {
    if method_args.is_empty() {
        return None;
    }
    // 原生类方法不经过函数名分发表（guard_call），必须在分派前走统一守卫表。
    // 未登记的方法会被 guard_native 拒绝：新增原生方法漏补表时不会静默放行。
    let native_class = crate::runtime::core::model::class_name_of(&ctx.dic.class, class_data)
        .filter(|n| crate::security::sandbox::is_native_class(n));
    let mut native_inputs: Option<Args> = None;
    if let Some(class_name) = native_class.as_deref() {
        if method_args[0] != "回调" {
            let mut list = vec![Value::Str(method_args[0].clone())];
            for a in &method_args[1..] {
                list.push(eval_arg_text(ctx, a));
            }
            let inputs = Args { list };
            if let Err(e) = crate::security::sandbox::guard_native(
                class_name,
                &method_args[0],
                &inputs.string_after_list(1),
            ) {
                return Some(Value::Str(handle_func_error(
                    ctx,
                    &method_args[0],
                    &e.message,
                    capture_err,
                )));
            }
            native_inputs = Some(inputs);
        }
    }
    if method_args[0] == "回调" {
        let trigger = method_args[1..].join(" ");
        let m = run_for(
            class_data
                .dic_funcs
                .get("内部")
                .map(|v| v.as_slice())
                .unwrap_or(&[]),
            &trigger,
            0,
        );
        let m_idx = m.as_ref().map(|(_, _, i)| *i);
        let (text, tstr) = match m {
            Some((t, tt, _)) => (t, tt),
            None => (Vec::new(), String::new()),
        };
        let cb_entry = m_idx.and_then(|i| class_data.dic_funcs.get("内部").and_then(|v| v.get(i)));
        let cb_owner = cb_entry
            .and_then(|e| e.owner.clone())
            .or_else(|| ctx.owner.clone());
        let funcv = pooled_val();
        funcv.set_call_frame(true);
        let module_name = cb_owner
            .as_deref()
            .map(str::to_string)
            .or_else(|| {
                cb_entry
                    .and_then(|e| e.source_lib.as_deref())
                    .map(str::to_string)
            })
            .or_else(|| ctx_lib_name(ctx));
        wire_lib_method_frame(ctx, &funcv, module_name.as_deref());
        funcv.set("触发", Value::Str(tstr.clone()));
        funcv.set("触发词", Value::Str(trigger.clone()));
        funcv.set("Class", Value::Class(class_data.clone()));
        funcv.set_self_class(Some(class_data.clone()));
        run_trigger_eval(ctx, &method_args.join(" "), &tstr, &funcv);
        let child = PooledFrame::new(ctx.dic.clone(), ctx.val.root(), funcv, cb_owner);
        let _stack_frame = push_call_frame(&trigger, "", ctx.line());
        let res = {
            let _dbg_frame = DebugFrameGuard::enter(&trigger);
            dic_run_line_boundary(&child, &text, &[])
        };
        if capture_err && child.stop() {
            let ev = child
                .val
                .scope
                .get("报错")
                .unwrap_or(Value::Str(res.clone()));
            ctx.val.scope.set("报错", ev);
            return Some(Value::Str(String::new()));
        }
        return Some(take_call_result(
            &child.sys,
            res,
            child.halted(),
            force_text_return(cb_entry.and_then(|e| e.ret_type.as_ref())),
        ));
    }
    if class_data.fn_map.contains_key(&method_args[0]) {
        return Some(call_native_class_method(
            ctx,
            class_data,
            method_args,
            native_inputs,
            capture_err,
        ));
    }
    let found = crate::runtime::core::model::class_name_of(&ctx.dic.class, class_data)
        .and_then(|cn| ctx.dic.resolve_class_method(&cn, &method_args[0]));
    match found {
        Some(entry) => invoke_class_entry(ctx, class_data, &entry, method_args, capture_err),
        None => None,
    }
}

/// 连接库类方法 / 构造函数的作用域链：方法帧 → 包级作用域（库模块 / 实例根）。
pub(super) fn wire_lib_method_frame(ctx: &ExecCtx, funcv: &Arc<Val>, module_name: Option<&str>) {
    let mut assign_target = ctx.val.root();
    if let Some(owner) = module_name {
        let m = crate::runtime::dict::runner::lib_module(owner);
        let root = ctx.val.root();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m.clone()));
        }
        if let Some(v) = m.get("库目录") {
            funcv.set("库目录", v);
        }
        assign_target = m;
    }
    if assign_target.is_module() {
        funcv.set_parent(Some(assign_target.clone()));
    } else {
        // 非库类方法同样不继承调用方执行帧的局部变量。
        funcv.set_parent(Some(assign_target));
    }
}
