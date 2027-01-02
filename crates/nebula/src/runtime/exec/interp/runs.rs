use super::*;

/// 显式 `返回 <字节值>` 暂存的字节；取走时顺带清掉自然结束用的末行字节记录。
pub(super) fn take_explicit_bytes(sys: &SysState) -> Option<Arc<Vec<u8>>> {
    let _ = sys.take_last_out_bytes();
    let bytes = sys.take_ret_bytes();
    if bytes.is_some() {
        let _ = sys.take_last_out_value();
    }
    bytes
}

/// 函数自然结束时取回原始字节：仅当整个输出恰好是最后一行字节表达式的渲染结果。
pub(super) fn take_out_bytes(sys: &SysState, res: &str) -> Option<Arc<Vec<u8>>> {
    let (rendered, bytes) = sys.take_last_out_bytes()?;
    if res == rendered {
        Some(bytes)
    } else {
        None
    }
}

/// 是否按结构化值跨函数传递：对象（函数列表除外）、数组、类实例、结果、指针。
/// 函数返回值默认是文本；这些值直接输出会退化成 JSON 文本 / `[指针]`，导致方法不可用或指针失效。
pub(super) fn is_structured_out(v: &Value) -> bool {
    match v {
        Value::Map(_) => !crate::runtime::core::value::is_func_list(v),
        Value::List(_) | Value::Class(_) | Value::Result(_) | Value::Ptr(_) => true,
        _ => false,
    }
}

/// 登记一行输出的结构化值（附带它的文本渲染），供函数边界按原值返回。
pub(crate) fn record_out_value(sys: &SysState, rendered: &str, value: &Value) {
    if rendered.is_empty() || !is_structured_out(value) {
        return;
    }
    sys.set_last_out_value(rendered.to_string(), value.clone());
}

/// 函数自然结束时取回结构化值：仅当整个输出恰好是最后一行该值的渲染结果。
pub(super) fn take_out_struct(sys: &SysState, res: &str) -> Option<Value> {
    let (rendered, value) = sys.take_last_out_value()?;
    if res == rendered {
        Some(value)
    } else {
        None
    }
}

/// 返回类型显式标注为 `文本` 时按文本返回，不把结构化值原样返回。
pub(super) fn force_text_return(ret: Option<&crate::lang::types::Type>) -> bool {
    matches!(ret, Some(crate::lang::types::Type::Text))
}

/// 返回值声明为结构体 / 结构体数组时，给返回的结构化值挂上结构类型。
pub(super) fn bind_return_value(value: Value, ret: Option<&crate::lang::types::Type>) -> Value {
    let Some(ty) = ret else {
        return value;
    };
    let needs = match ty {
        crate::lang::types::Type::Record(f) => !f.is_empty(),
        crate::lang::types::Type::List(inner) => matches!(
            inner.as_ref(),
            crate::lang::types::Type::Record(f) if !f.is_empty()
        ),
        _ => false,
    };
    if !needs {
        return value;
    }
    match &value {
        Value::Map(_) | Value::List(_) => {
            crate::runtime::core::value::struct_schema::bind_typed_value(value.clone(), ty)
                .unwrap_or(value)
        }
        // 函数输出是 JSON 文本：声明返回结构体时解析成真实结构，调用方拿到的就是结构体值。
        Value::Str(s) => match crate::runtime::core::value::convert::is_json_result(s) {
            Some(parsed) => {
                crate::runtime::core::value::struct_schema::bind_typed_value(parsed.clone(), ty)
                    .unwrap_or(value)
            }
            None => value,
        },
        _ => value,
    }
}

/// 函数 / 类方法 / 自定义类型方法统一收尾：显式字节 → 末行字节 → 末行结构化值 → 文本。
pub(crate) fn take_call_result(
    sys: &SysState,
    res: String,
    halted: bool,
    force_text: bool,
) -> Value {
    // `$?函数$` 传播的失败结果优先返回（不转成文本）。
    if let Some(r) = sys.take_ret_result() {
        return Value::Result(r);
    }
    if halted {
        if let Some(bytes) = take_explicit_bytes(sys) {
            return Value::Bytes(bytes);
        }
    } else if let Some(bytes) = take_out_bytes(sys, &res) {
        return Value::Bytes(bytes);
    }
    if !force_text {
        if let Some(v) = take_out_struct(sys, &res) {
            return v;
        }
    }
    Value::Str(res)
}

pub fn runs(ctx: &ExecCtx, text: &str) -> Value {
    if let Some(raw) = crate::lang::syntax::parse_raw_literal(text) {
        return Value::Str(raw);
    }
    if is_plain_text(text) {
        return Value::Str(unescape_brackets(text));
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    let res_a: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let res_a2 = res_a.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            Ok(Value::Null) => (String::new(), false),
            Ok(other) => (any_to_string(&other), false),
            Err(e) => (e.message, false),
        },
        // 只还原源码字面量里的 `\[` / `\]`，变量与函数返回值原样保留（JSON 里的 `\\[` 不能被吃成 `\[`）。
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
            Value::Str(st) => (st, false),
            other => {
                *res_a2.borrow_mut() = Some(other);
                (String::new(), true)
            }
        },
    );
    if let Some(a) = res_a.borrow().clone() {
        return a;
    }
    Value::Str(output)
}

pub fn runs_any(ctx: &ExecCtx, text: &str) -> Value {
    if let Some(raw) = crate::lang::syntax::parse_raw_literal(text) {
        return Value::Str(raw);
    }
    if is_plain_text(text) {
        return Value::Str(unescape_brackets(text));
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    // 只有整段就是单个 `$函数$` 调用或单个 `%变量%` 模板时才保留原始值；
    // 与普通文本混排时非文本值按统一规则字符串化后拼接。
    let whole_call = crate::runtime::exec::interp::whole_call_args(text).is_some();
    let has_call = text.contains('$');
    let res_a: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let res_a1 = res_a.clone();
    let res_a2 = res_a.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Null) => (String::new(), false),
            Ok(Value::Str(s)) => (s, false),
            Ok(other) if whole_call => {
                *res_a1.borrow_mut() = Some(other);
                (String::new(), true)
            }
            Ok(other) => (any_to_string(&other), false),
            Err(e) => (e.message, false),
        },
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
            Value::Str(st) => (st, false),
            other if !has_call => {
                *res_a2.borrow_mut() = Some(other);
                (String::new(), true)
            }
            other => (any_to_string(&other), false),
        },
    );
    if let Some(a) = res_a.borrow().clone() {
        return a;
    }
    Value::Str(output)
}

pub fn runs_val(ctx: &ExecCtx, text: &str, set_val: &str, decl: Decl) -> (String, bool) {
    runs_val_typed(ctx, text, set_val, decl, None)
}

/// 同 [runs_val]，非文本结果写回时按类型标注校验。
pub(super) fn runs_val_typed(
    ctx: &ExecCtx,
    text: &str,
    set_val: &str,
    decl: Decl,
    ty: Option<&str>,
) -> (String, bool) {
    if let Some(raw) = crate::lang::syntax::parse_raw_literal(text) {
        put_var_typed(ctx, decl, set_val, Value::Str(raw), ty);
        return (String::new(), false);
    }
    if is_plain_text(text) {
        return (unescape_brackets(text), false);
    }
    let expanded = expand_brackets(ctx, text);
    let text = expanded.as_str();
    // 只有整段就是单个 `$函数$` 调用时才保留结构化返回值；
    // 与字面量或其他段混排（`前缀$函数$`）时按文本拼接，不能把整个变量赋成对象。
    let whole_call = crate::runtime::exec::interp::whole_call_args(text).is_some();
    let has_call = text.contains('$');
    let str_no = Rc::new(Cell::new(false));
    let str_no1 = str_no.clone();
    let str_no2 = str_no.clone();
    let output = build_func_str(
        text,
        |val_str| match funcs(ctx, &Args::from_strings(val_str.to_vec())) {
            Ok(Value::Str(s)) => (s, false),
            Ok(other) if whole_call || !has_call => {
                put_var_typed(ctx, decl, set_val, other, ty);
                str_no1.set(true);
                (String::new(), false)
            }
            Ok(other) => (any_to_string(&other), false),
            Err(e) => (e.message, false),
        },
        |s| match val_text(
            &ctx.val.scope,
            Some(&ctx.val.root()),
            &Value::Str(unescape_brackets(s)),
        ) {
            Value::Str(st) => (st, false),
            other => {
                str_no2.set(true);
                put_var_typed(ctx, decl, set_val, other, ty);
                (String::new(), true)
            }
        },
    );
    (output, str_no.get())
}

/// 当前执行源码文件：优先导入模块/函数体压栈的路径，退回主词库路径。
pub(super) fn current_dic_path(ctx: &ExecCtx) -> String {
    crate::toolkit::debug::current_source().unwrap_or_else(|| {
        match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        }
    })
}

/// 把异常交给调试器（命中异常过滤器时由解释器线程暂停）。
pub(super) fn report_exception(ctx: &ExecCtx, ev: &Arc<ErrorValue>, text: &str, caught: bool) {
    if !crate::toolkit::debug::attached() || text.is_empty() {
        return;
    }
    let key = (Arc::as_ptr(ev) as usize, ev.kind.clone());
    let fresh = LAST_REPORTED_EXC.with(|last| {
        let mut slot = last.borrow_mut();
        let fresh = slot.as_ref() != Some(&key);
        if fresh {
            *slot = Some(key);
        }
        fresh
    });
    if !fresh {
        return;
    }
    let path = current_dic_path(ctx);
    crate::toolkit::debug::on_exception_with(
        &ev.kind,
        text,
        caught,
        &path,
        ctx.line(),
        &ev.stack,
        Some(&crate::toolkit::debug::vars::CtxHost(ctx)),
    );
}

/// 把错误文本转成结构化错误值；未带类型的普通错误归为「运行时」。
pub(super) fn error_value_from_text(ctx: &ExecCtx, err: &str) -> Arc<ErrorValue> {
    let mut ev = ErrorValue::decode(err).unwrap_or_else(|| ErrorValue::new("运行时", err));
    if ev.location.is_empty() {
        ev.location = format!("{}:{}", current_dic_path(ctx), ctx.line());
    }
    Arc::new(ev)
}

/// 构造可被 try 捕获的递归错误（NEB0055），带上限/当前层级/诊断码。
pub(super) fn depth_error_value(ctx: &ExecCtx, limit: usize, depth: usize) -> Arc<ErrorValue> {
    let mut ev = ErrorValue::new(
        "递归",
        format!("函数调用层级超过上限 {}（可能存在无限递归）", limit),
    );
    let to_i64 = |n: usize| Value::number(n.min(i64::MAX as usize) as f64);
    ev.details.insert("上限".to_string(), to_i64(limit));
    ev.details.insert("当前".to_string(), to_i64(depth));
    ev.details
        .insert("诊断码".to_string(), Value::Str("NEB0055".to_string()));
    if ev.location.is_empty() {
        ev.location = format!("{}:{}", current_dic_path(ctx), ctx.line());
    }
    Arc::new(ev)
}

/// 返回值类型校验（泛型）：把已绑定的类型变量替换成实际类型再检查。
pub(super) fn return_type_error_bind(
    fname: &str,
    res: &str,
    ty: &crate::lang::types::Type,
    bindings: &crate::lang::types::TypeBindings,
) -> Option<String> {
    crate::lang::types::check_return_text_with(fname, res, ty, bindings)
        .err()
        .map(|e| crate::lang::types::encode_error(&e))
}

/// `?` 传播失败结果时校验函数声明的返回类型：只有 `结果` / 未标注才允许。
pub(super) fn result_return_type_error(
    sys: &SysState,
    fname: &str,
    ret: Option<&crate::lang::types::Type>,
) -> Option<String> {
    if !sys.has_ret_result() {
        return None;
    }
    match ret {
        None
        | Some(crate::lang::types::Type::Result(_))
        | Some(crate::lang::types::Type::Var(_)) => None,
        Some(ty) => Some(crate::lang::types::encode_error(&format!(
            "函数「{}」声明返回 {}，不能用 ? 返回失败结果",
            fname,
            ty.display()
        ))),
    }
}

/// 函数边界返回类型校验：末行结构化值（结果 / 对象 / 列表 / 类）按原值校验，否则按文本校验。
pub(super) fn check_return_bound(
    sys: &SysState,
    fname: &str,
    res: &str,
    ty: &crate::lang::types::Type,
    bindings: &crate::lang::types::TypeBindings,
) -> Option<String> {
    if let Some((rendered, value)) = sys.peek_last_out_value() {
        if rendered == res
            && is_structured_out(&value)
            && !matches!(ty, crate::lang::types::Type::Text)
        {
            let expected = crate::lang::types::substitute(ty, bindings);
            return match crate::lang::types::check_value(&value, &expected) {
                Ok(()) => None,
                Err(e) => Some(crate::lang::types::encode_error(&format!(
                    "函数「{}」返回值不符：{}",
                    fname, e
                ))),
            };
        }
    }
    return_type_error_bind(fname, res, ty, bindings)
}

pub(super) fn handle_func_error(ctx: &ExecCtx, name: &str, err: &str, capture_err: bool) -> String {
    let ev = error_value_from_text(ctx, err);
    handle_error_value(ctx, name, ev, capture_err)
}

pub(super) fn handle_error_value(
    ctx: &ExecCtx,
    name: &str,
    ev: Arc<ErrorValue>,
    capture_err: bool,
) -> String {
    // $STOP$ 是静默终止信号，不是需要展示给用户的错误。
    if ev.kind == "运行时" && ev.message == "STOP" {
        ctx.val.scope.set("报错", Value::Str(String::new()));
        ctx.set_stop(true);
        return String::new();
    }
    // 只在最深处（还没有栈）时抓取快照；error 向上传播时不再覆盖。
    let ev = if ev.stack.is_empty() {
        let mut fixed = (*ev).clone();
        fixed.stack = capture_stack(ctx);
        Arc::new(fixed)
    } else {
        ev
    };
    let text = ev.text();
    let caught = capture_err || ctx.in_try();
    ctx.val.scope.set("报错", Value::Error(ev.clone()));
    report_exception(ctx, &ev, &text, caught);
    #[cfg(not(target_arch = "wasm32"))]
    if !caught {
        crate::host::engine::notify_uncaught(&ev);
    }
    if capture_err {
        ctx.set_stop(false);
        return String::new();
    }
    ctx.set_stop(true);
    if !text.is_empty() {
        if ctx.in_try() {
            return String::new();
        }
        ctx.output.clear();
        let path = current_dic_path(ctx);
        let mut shown = text.clone();
        if crate::lang::strict::enabled() && !ev.stack.is_empty() {
            shown.push_str("\n调用栈：\n");
            shown.push_str(&ev.stack_text());
        }
        ctx.output.add(&format!(
            "[{}]{}(line:{})：{}",
            path,
            name,
            ctx.line(),
            shown
        ));
    }
    String::new()
}
