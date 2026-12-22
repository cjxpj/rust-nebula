use super::*;

/// 带错误上报的 [算术] 求值。
pub fn count_text(ctx: &ExecCtx, text: &str) -> Value {
    let reporter = |err: &str, raw: &str| {
        ctx.output.clear();
        let path = match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        };
        ctx.output.add(&format!(
            "[{}]算术错误(line:{})：{}（表达式：{}）",
            path,
            ctx.line(),
            err,
            raw
        ));
        ctx.set_stop(true);
    };
    count::run_count_text(&ctx.val, &Value::Str(text.to_string()), Some(&reporter))
}

/// 求值表达式为字符串。
pub fn resolve_expr(ctx: &ExecCtx, expr: &str) -> String {
    let c = count_text(ctx, expr);
    any_to_string(&runs(ctx, &any_to_string(&c)))
}

/// 条件操作数是否为「纯 %变量%」形式（普通变量名），返回变量名。
pub(super) fn pure_var_operand(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() > 2 && b[0] == b'%' && b[b.len() - 1] == b'%' {
        let inner = &s[1..s.len() - 1];
        if !inner.contains('%') {
            return Some(inner);
        }
    }
    None
}

/// 条件整体被一对 `[...]` 包住时剥掉这层括号：`如果:[%x%<0]` 等价于 `如果:%x%<0`。
/// 括号内若还有 `]==[...]` 这类并列片段（第一对方括号没到最后），原样返回。
pub(crate) fn strip_cond_brackets(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b'[' || b[b.len() - 1] != b']' {
        return s;
    }
    let mut depth = 0i32;
    for (i, &c) in b.iter().enumerate() {
        if c == b'[' {
            depth += 1;
        } else if c == b']' {
            depth -= 1;
            if depth == 0 {
                return if i == b.len() - 1 {
                    &s[1..s.len() - 1]
                } else {
                    s
                };
            }
        }
    }
    s
}

/// 方括号条件里出现的逻辑运算符（`&&` / `||` / `!`，`!=` 除外）。
pub(crate) fn bracket_logical_op(s: &str) -> Option<&'static str> {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'&' if b.get(i + 1) == Some(&b'&') => return Some("&&"),
            b'|' if b.get(i + 1) == Some(&b'|') => return Some("||"),
            b'!' if b.get(i + 1) != Some(&b'=') => return Some("!"),
            _ => {}
        }
        i += 1;
    }
    None
}

/// 方括号条件的结果真值：0、空、false/否/假 为假；未被求值的 `[...]` 也按假处理。
pub(super) fn bracket_truthy(text: &str) -> bool {
    let t = text.trim();
    !(t.is_empty() || t == "0" || t == "false" || t == "否" || t == "假" || t.contains('['))
}

/// 条件求值。`[...]` 外壳内按表达式求值（支持 `&&` / `||` / `!` 与位运算），其余走条件解析（带缓存）。
pub fn pd(ctx: &ExecCtx, cond: &str) -> bool {
    let raw = cond.trim();
    let inner = strip_cond_brackets(raw);
    if inner.len() != raw.len() {
        // 方括号里含逻辑 / 位运算时交给统一表达式求值器（结果为 1 / 0）。
        if bracket_logical_op(inner).is_some() || inner.contains('&') || inner.contains('|') {
            return bracket_truthy(&resolve_expr(ctx, raw));
        }
        return cond_eval(ctx, inner);
    }
    cond_eval(ctx, raw)
}

/// 条件表达式求值（操作数走槽/直读快路径，解析结果进程级缓存）。
pub(super) fn cond_eval(ctx: &ExecCtx, cond: &str) -> bool {
    let resolve = |operand: &str| -> String {
        if let Some(name) = pure_var_operand(operand) {
            if let Some(v) = ctx.val.get(name) {
                return any_to_string(&v);
            }
        } else if !operand.contains('%') && !operand.contains('$') && !operand.contains('[') {
            return operand.to_string();
        }
        let c = count_text(ctx, operand);
        any_to_string(&runs(ctx, &any_to_string(&c)))
    };
    match crate::lang::cond::parse_cached(cond) {
        Ok(parsed) => crate::lang::cond::eval_parsed(&parsed, &resolve),
        Err(e) => {
            ctx.output.add(&e);
            ctx.set_stop(true);
            false
        }
    }
}

/// 解析指针写入目标：*p / p → 变量指针（持有真实槽位地址）。
pub(super) fn ptr_target(ctx: &ExecCtx, key: &str) -> Option<std::sync::Arc<crate::runtime::core::value::PtrRef>> {
    let rest = key.strip_prefix('*')?;
    let raw = if rest.starts_with('*') {
        ctx.val.get(rest)?
    } else {
        ctx.val.get_raw(rest)?
    };
    match raw {
        Value::Ptr(p) if p.is_var_ptr() => Some(p),
        _ => None,
    }
}

/// 若整段文本是 %&变量%，返回指向该变量的指针；变量本身已是指针时返回该指针本身。
pub(super) fn addr_of_text(ctx: &ExecCtx, text: &str) -> Option<Value> {
    let name = text
        .trim()
        .strip_prefix("%&")?
        .strip_suffix('%')?
        .trim()
        .to_string();
    if name.is_empty() || crate::base::util::scan_key_prefix(&name) != name.len() {
        return None;
    }
    if let Some(Value::Ptr(p)) = ctx.val.get_raw(&name) {
        return Some(Value::Ptr(p));
    }
    Some(var_pointer(ctx, &name))
}

/// 当前执行所属库的模块作用域（不存在返回 None）。
pub(super) fn current_module(ctx: &ExecCtx) -> Option<Arc<Val>> {
    let name = ctx.owner.as_deref().map(str::to_string).or_else(|| {
        match ctx.val.root().get_raw("_词库路径_") {
            Some(Value::Str(p)) => crate::runtime::dict::runner::lib_name_of_path(&p),
            _ => None,
        }
    })?;
    crate::runtime::dict::runner::lib_module_get(&name)
}

/// 取变量地址：&a → 变量指针（记录所属帧与静态槽 ID）。
pub(super) fn var_pointer(ctx: &ExecCtx, name: &str) -> Value {
    let slot = ctx
        .val
        .scope
        .owner_of(name)
        .or_else(|| current_module(ctx).filter(|m| m.has_own(name)))
        // 目标尚未定义时，落到隐式赋值的落点（库内为库模块，普通词库为当前帧）。
        .or_else(|| current_module(ctx))
        .unwrap_or_else(|| ctx.val.scope.clone());
    Value::Ptr(std::sync::Arc::new(crate::runtime::core::value::PtrRef::Var {
        val: std::sync::Arc::downgrade(&slot),
        id: crate::runtime::core::value::lookup_id(name),
        name: name.to_string(),
    }))
}

/// 指针解引用失败：非致命告警（追加一行诊断到输出，不终止执行）。
pub(super) fn warn_deref_failed(ctx: &ExecCtx, key: &str) {
    let path = match ctx.val.root().get_raw("_词库路径_") {
        Some(Value::Str(s)) => s,
        _ => String::new(),
    };
    ctx.output.add(&format!(
        "[{}]指针错误(line:{})：无法解引用 `{}`（指针未定义、指向函数，或目标帧已释放）\n",
        path,
        ctx.line(),
        key
    ));
}

/// 执行 *p:值 指针写入：指针已存在则改写目标槽位；单级且变量未定义时创建自带目标槽位的指针变量。
pub(super) fn put_ptr_var(ctx: &ExecCtx, decl: Decl, key: &str, val: Value) {
    let Some(rest) = key.strip_prefix('*') else {
        return;
    };
    if !rest.starts_with('*') {
        match ctx.val.get_raw(rest) {
            Some(Value::Ptr(p)) if p.is_var_ptr() => {
                write_ptr_target(ctx, key, &p, val);
                return;
            }
            Some(_) => {
                warn_deref_failed(ctx, key);
                return;
            }
            None => {
                let ptr = Value::Ptr(std::sync::Arc::new(
                    crate::runtime::core::value::PtrRef::Cell {
                        value: std::sync::Arc::new(std::sync::Mutex::new(val)),
                    },
                ));
                put_var(ctx, decl, rest, ptr);
                return;
            }
        }
    }
    match ptr_target(ctx, key) {
        Some(p) => write_ptr_target(ctx, key, &p, val),
        None => warn_deref_failed(ctx, key),
    }
}

/// 写入指针目标；若写入值会形成指针循环引用则忽略，避免内存无法释放。
fn write_ptr_target(
    ctx: &ExecCtx,
    key: &str,
    ptr: &std::sync::Arc<crate::runtime::core::value::PtrRef>,
    val: Value,
) {
    if crate::runtime::core::value::ptr_write_creates_cycle(ptr, &val) {
        return;
    }
    if !ptr.write_target(val) {
        warn_deref_failed(ctx, key);
    }
}

/// 词库顶层声明 let / const / var 的落点：实例根帧 （库初始化期间作用域直接切到模块，因此自然写模块）。
pub(super) fn decl_frame(ctx: &ExecCtx) -> Arc<Val> {
    if ctx.val.scope.innermost_scope().is_none() && !ctx.val.scope.is_call_frame() {
        ctx.val
            .scope
            .nearest_module()
            .unwrap_or_else(|| ctx.val.root())
    } else {
        ctx.val.scope.clone()
    }
}
