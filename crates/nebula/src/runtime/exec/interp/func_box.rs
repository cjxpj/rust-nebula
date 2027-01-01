use super::*;

/// 调用函数框值：以调用方变量表为种子执行框内正文，返回输出。
///
/// 深度计数由调用它的 funcs_impl 统一负责；这里再计一次会让函数值调用
/// 在普通函数一半的层级就失败。
pub(super) fn run_func_box(
    ctx: &ExecCtx,
    f: &Arc<FuncBox>,
    args: &Args,
    fname: &str,
    capture_err: bool,
) -> Value {
    debug_assert!(current_call_depth() > 0, "函数值调用必须经 funcs_impl 计数");
    // 调用方词库根帧：用户函数值经库回调时仍要能访问引入的模块对象与全局变量。
    let outer_root = crate::runtime::render::template::current_root();
    let guard_root = if f.owner.is_some() {
        ctx.val.root()
    } else {
        outer_root.clone().unwrap_or_else(|| ctx.val.root())
    };
    // 函数体内 `%函数@名%` 应解析到该函数所属词库的函数表。
    let _func_index = crate::runtime::render::template::enter_func_index(
        ctx.dic.get_func_index(),
        ctx.dic.clone(),
        guard_root,
    );
    let spec = crate::runtime::core::inputs::parse_param_spec(&f.params);
    // 声明了参数时与普通函数一致：多传实参报「参数数量错误」。
    if !f.params.trim().is_empty() {
        if let Some(max) = spec.max {
            let argc = args.len();
            if argc > max {
                return Value::Str(handle_func_error(
                    ctx,
                    fname,
                    &format!("参数数量错误(需要{}，实际{})", f.params, argc),
                    capture_err,
                ));
            }
        }
    }
    // 函数值也可能声明泛型：返回类型校验前先按实参绑定类型变量。
    let type_bindings = crate::lang::types::check_rule_args_bind(
        &f.params,
        args.list.get(1..).unwrap_or(&[]),
        &f.type_params,
    )
    .unwrap_or_default();
    let funcv = pooled_val();
    funcv.set_call_frame(true);
    // 闭包按定义时的快照播种；普通函数值（%函数@名%）仍按调用方作用域播种。
    match &f.captured {
        Some(env) => funcv.reset((**env).clone()),
        None => funcv.reset(ctx.val.scope.get_all()),
    }
    // 自引用：函数框定义时的变量名在调用帧里补一份，支持 `$自身$` 递归。
    if !f.self_name.is_empty() && funcv.get_raw(&f.self_name).is_none() {
        funcv.set(&f.self_name, Value::Func(f.clone()));
    }
    // 库函数值沿用自己的库模块；用户函数值优先挂到调用方词库根帧，保证回调能访问模块对象与全局变量。
    let own_owner = f.owner.as_deref().map(str::to_string);
    if let Some(owner) = own_owner.as_deref() {
        funcv.set_parent(Some(crate::runtime::dict::runner::lib_module(owner)));
    } else if let Some(root) = outer_root.clone() {
        funcv.set_parent(Some(root));
    } else {
        let module_name = ctx
            .owner
            .as_deref()
            .map(str::to_string)
            .or_else(|| ctx_lib_name(ctx));
        if let Some(owner) = module_name.as_deref() {
            funcv.set_parent(Some(crate::runtime::dict::runner::lib_module(owner)));
        } else if let Some(parent) = ctx.val.scope.parent() {
            // 宿主构造的回调种子帧把真实库模块 / 实例根挂在父帧上：沿用这条链，
            // 让普通词库的模块变量也能在回调里实时读写（跨回调保留）。
            funcv.set_parent(Some(parent));
        }
    }
    // 调用元变量与普通函数一致：函数名取调用点，`触发词` / `括号0` 为完整调用文本。
    let mut call_text = fname.to_string();
    for value in args.list.iter().skip(1) {
        call_text.push(' ');
        call_text.push_str(&any_to_string(value));
    }
    funcv.set("参数0", Value::Str(fname.to_string()));
    funcv.set("触发", Value::Str(fname.to_string()));
    funcv.set("触发词", Value::Str(call_text.clone()));
    funcv.set("括号0", Value::Str(call_text));
    for (i, value) in args.list.iter().enumerate().skip(1) {
        funcv.set(&format!("参数{}", i), value.clone());
        funcv.set(&format!("括号{}", i), value.clone());
    }
    apply_named_params(ctx, &f.params, &funcv);
    if let Err(err) = crate::lang::types::check_rule_ptr_frame(&f.params, &funcv) {
        return Value::Str(handle_func_error(
            ctx,
            fname,
            &crate::lang::types::encode_error(&err),
            capture_err,
        ));
    }
    let bound: Vec<Value> = args.list.iter().skip(1).cloned().collect();
    apply_rest_param(&f.params, &funcv, &bound);
    // 声明的参数个数内，未传的位置补空串（与普通函数的 `参数1..N` 一致）。
    if let Some(max) = spec.max {
        for i in 1..=max {
            let key = format!("参数{}", i);
            if funcv.get_raw(&key).is_none() {
                funcv.set(&key, Value::Str(String::new()));
            }
            let brace = format!("括号{}", i);
            if funcv.get_raw(&brace).is_none() {
                funcv.set(&brace, Value::Str(String::new()));
            }
        }
    }
    // 词条函数值（%函数@名%）属于定义它的库：执行帧沿用函数自身的 owner，
    // 否则库内私有函数调用会因 caller_owner 不匹配而解析失败（WS 回调里整段变字面文本）。
    let child = PooledFrame::new(ctx.dic.clone(), ctx.val.root(), funcv, f.owner.clone());
    let _dbg_src = crate::toolkit::debug::enter_source(&f.source_path);
    let _source = crate::runtime::dict::runner::enter_source_path(&f.source_path);
    // 词条函数值（%函数@名%）的 default 为空，帧名回退到词条真实名称。
    let frame_name = match &f.body {
        crate::runtime::core::model::FuncBody::Entry(entry) if f.default.trim().is_empty() => {
            entry.trigger.as_str()
        }
        _ => f.default.as_str(),
    };
    let _dbg_frame = DebugFrameGuard::enter(frame_name);
    let _stack_frame = push_call_frame(frame_name, f.source_path.as_ref(), ctx.line());
    let res = {
        let _result_fn = ResultFnGuard::enter();
        dic_run_instrs_boundary(&child, &f.compiled_instrs(ctx.dic.fold_env()))
    };
    // 函数值体内的报错按普通函数调用的方式向调用方传播（`返回` 是正常收尾）。
    if child.stop() && !child.halted() {
        if let Some(Value::Error(e)) = child.val.scope.get("报错") {
            return Value::Str(handle_error_value(ctx, fname, e, capture_err));
        }
        let mut msg = child.val.scope.get_str("报错");
        if msg.is_empty() {
            msg = res;
        }
        return Value::Str(handle_func_error(ctx, fname, &msg, capture_err));
    }
    if !child.sys.has_ret_result() {
        if let Some(enc) = f
            .ret_type
            .as_ref()
            .and_then(|ty| check_return_bound(&child.sys, fname, &res, ty, &type_bindings))
        {
            return Value::Str(handle_func_error(ctx, fname, &enc, capture_err));
        }
    }
    if let Some(enc) = result_return_type_error(&child.sys, fname, f.ret_type.as_ref()) {
        return Value::Str(handle_func_error(ctx, fname, &enc, capture_err));
    }
    bind_return_value(
        take_call_result(
            &child.sys,
            res,
            child.halted(),
            force_text_return(f.ret_type.as_ref()),
        ),
        f.ret_type.as_ref(),
    )
}

/// 内置高阶函数调用函数值：以闭包捕获环境为种子，注入实参后执行。
///
/// 返回结构化结果（输出文本能解析成 JSON 时转成对应值）；函数体内报错返回 Err。
pub fn call_func_value(
    dic: &Arc<crate::runtime::core::model::BuildValue>,
    scope: &DicVal,
    f: &Arc<FuncBox>,
    args: Vec<Value>,
) -> std::result::Result<Value, String> {
    let ctx = ExecCtx {
        dic: dic.clone(),
        val: scope.clone(),
        sys: SysState::new(),
        output: crate::runtime::core::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    let mut list = vec![Value::Str(f.default.clone())];
    list.extend(args);
    let inputs = Args { list };
    let out = run_func_box(&ctx, f, &inputs, "高阶函数", false);
    if ctx.stop() {
        let mut msg = match ctx.val.scope.get("报错") {
            Some(Value::Error(e)) => e.text(),
            Some(v) => any_to_string(&v),
            None => String::new(),
        };
        if msg.is_empty() {
            msg = any_to_string(&out);
        }
        return Err(msg);
    }
    if is_structured_out(&out) {
        return Ok(out);
    }
    Ok(callback_result_value(&any_to_string(&out)))
}

/// 回调输出 → 结构化值：JSON 对象/数组按结构，标量（数字/布尔/null/带引号字符串）
/// 按 JSON 标量解析，其余保持文本（避免把 `001` 之类的文本误转成数字）。
pub(super) fn callback_result_value(text: &str) -> Value {
    if let Some(v) = is_json_result(text) {
        return v;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Value::Str(text.to_string());
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(j) => crate::runtime::core::value::convert::json_to_value(&j),
        Err(_) => Value::Str(text.to_string()),
    }
}

/// 由函数框块体构造函数框值；`tail` 是 `[函数]` 后面的参数 / 返回类型文本。
pub(super) fn make_func_box(
    ctx: &ExecCtx,
    self_name: &str,
    tail: &str,
    lines: &[String],
    line_nums: &[i64],
) -> FuncBox {
    // `[函数]<T> 甲 乙:默认值 => 类型`：参数、泛型与返回类型。
    let header = crate::lang::syntax::parse_func_box_header(tail);
    let ret_type = header
        .ret
        .as_deref()
        .and_then(|r| func_box_ret_type(ctx, r, &header.type_params));
    // 值捕获：在函数帧里定义的函数框，记住定义时的局部变量快照，
    // 之后被带出该帧调用时仍能看到这些变量（模块 / 实例根仍沿父帧实时读取）。
    let captured = if ctx.val.scope.is_call_frame() {
        Some(Arc::new(ctx.val.scope.get_all()))
    } else {
        None
    };
    FuncBox {
        // 函数框没有默认参数：不带实参调用时沿用历来的占位值 "0"。
        default: "0".to_string(),
        body: crate::runtime::core::model::FuncBody::Text {
            content: lines.to_vec(),
            line_nums: line_nums.to_vec(),
            compiled: Arc::new(crate::runtime::core::model::CompiledBody::none()),
        },
        params: header.params,
        ret_type,
        type_params: header.type_params,
        owner: ctx.owner.clone(),
        source_path: Arc::<str>::from(""),
        captured,
        self_name: self_name.to_string(),
    }
}

pub(super) fn func_block(ctx: &ExecCtx, text: &str, lines: &[String], line_nums: &[i64]) -> String {
    // `_#:[函数] … 结尾`：函数框任务立即执行、丢弃句柄，任务体不打印结果。
    if let Some(params) = crate::lang::syntax::discard_async_func_header(text) {
        let key = "__丢弃异步任务";
        let f = make_func_box(ctx, key, &params, lines, line_nums);
        ctx.val.scope.set(key, Value::Func(Arc::new(f)));
        let task = create_task(ctx, Decl::None, key, &format!("${key}$"));
        let _ = task.execute();
        ctx.val.scope.remove_key(key);
        return String::new();
    }
    // `异步=变量:[函数] … 结尾`：块体先做成函数框，再包成任务对象；调用 `.执行` 才运行。
    if let Some((name, params)) = crate::lang::syntax::async_func_header(text) {
        let f = make_func_box(ctx, &name, &params, lines, line_nums);
        ctx.val.scope.set(&name, Value::Func(Arc::new(f)));
        create_task(ctx, Decl::None, &name, &format!("${name}$"));
        return String::new();
    }
    let (_, value_name, value_text) = val_text_test(text);
    let tail = value_text
        .trim()
        .strip_prefix(crate::lang::syntax::FUNC_OPEN)
        .or_else(|| value_text.trim().strip_prefix("[函数]"))
        .unwrap_or("");
    let f = make_func_box(ctx, &value_name, tail, lines, line_nums);
    ctx.val.scope.set(&value_name, Value::Func(Arc::new(f)));
    String::new()
}

/// 函数框 `=>` 返回类型：内置类型 / 泛型变量 / 顶层逗号多值 / 已声明的 JSON 结构体。
pub(super) fn func_box_ret_type(
    ctx: &ExecCtx,
    raw: &str,
    vars: &[String],
) -> Option<crate::lang::types::Type> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let groups = crate::lang::types::split_type_top_level(raw, ',');
    if groups.len() > 1 {
        let mut ts = Vec::with_capacity(groups.len());
        for group in groups {
            ts.push(func_box_ret_type(ctx, group, vars)?);
        }
        return Some(crate::lang::types::Type::Tuple(ts));
    }
    // 返回类型后缀 `?` / `？`：可空（结构体名与指针类型同样适用）；先于 `*` 处理。
    if let Some(inner) = crate::lang::types::strip_optional_mark(raw) {
        let inner = inner.trim();
        if inner.is_empty() {
            return None;
        }
        return func_box_ret_type(ctx, inner, vars)
            .map(|t| crate::lang::types::Type::Optional(Box::new(t)));
    }
    // 顶层 `|` 联合：先于 `*` 拆分，联合成员各自声明指针（`=> *文本|数值`）。
    let parts = crate::lang::types::split_type_top_level(raw, '|');
    if parts.len() > 1 {
        let mut ts = Vec::with_capacity(parts.len());
        for p in parts {
            ts.push(func_box_ret_type(ctx, p, vars)?);
        }
        return crate::lang::types::make_union_type(ts).ok();
    }
    // `*T` 指针返回类型（单独 `*` 为任意指针）；`T` 可为结构体名。
    if let Some(rest) = raw.strip_prefix('*') {
        let rest = rest.trim();
        if rest.is_empty() {
            return Some(crate::lang::types::Type::Ptr(Box::new(
                crate::lang::types::Type::Any,
            )));
        }
        return func_box_ret_type(ctx, rest, vars)
            .and_then(|t| crate::lang::types::make_ptr_type(t).ok());
    }
    if let Ok(t) = crate::lang::types::parse_type_in(raw, vars) {
        return Some(t);
    }
    ctx.dic
        .json_fields
        .get(raw)
        .map(|fields| crate::lang::types::Type::Record(fields.clone()))
}
