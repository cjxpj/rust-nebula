use super::*;

pub struct RunOutcome {
    pub output: String,
    pub timed_out: bool,
    pub fell_back: bool,
}

/// 带超时执行。timeout_ms == 0 表示不限制。
pub fn dic_run_timeout(d: &Arc<NebulaDic>, trigger: &str, timeout_ms: u64) -> RunOutcome {
    let fell_back = !trigger_hit(d, trigger);
    if timeout_ms == 0 {
        return RunOutcome {
            output: dic_run(d, trigger),
            timed_out: false,
            fell_back,
        };
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let out = dic_run_with_p_cancel(&d2, &trigger2, Val::arc(), &cancel2);
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(out) => RunOutcome {
            output: out,
            timed_out: false,
            fell_back,
        },
        Err(_) => {
            cancel.cancel();
            RunOutcome {
                output: String::new(),
                timed_out: true,
                fell_back,
            }
        }
    }
}

/// 执行特殊事件（`[事件]`触发词）。
pub fn dic_run_event(d: &NebulaDic, event: &str, trigger: &str) -> String {
    dic_run_event_with_p(d, event, trigger, Val::arc())
}

/// 同 [dic_run_event]，但复用调用方传入的局部变量表 p（供执行器读取事件执行后的变量）。
pub fn dic_run_event_with_p(d: &NebulaDic, event: &str, trigger: &str, p: Arc<Val>) -> String {
    let data = d.data.clone();
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root().set_raw_id(pid, Value::Str(d.path.clone()));
    }
    let dv = DicVal { scope: p };
    let entry = run_for(
        data.dic_funcs
            .get(event)
            .map(|v| v.as_slice())
            .unwrap_or(&[]),
        trigger,
        0,
    );
    let hit = entry
        .as_ref()
        .and_then(|(_, _, i)| data.dic_funcs.get(event).and_then(|v| v.get(*i)).cloned());
    let owner = hit.as_ref().and_then(|e| e.owner.clone());
    let module_name = owner
        .as_deref()
        .map(str::to_string)
        .or_else(|| {
            hit.as_ref()
                .and_then(|e| e.source_lib.as_deref())
                .map(str::to_string)
        })
        .or_else(|| lib_name_of_path(&d.path));
    let root = d.val.root();
    set_lib_dir_var(&root, &d.path);
    if let Some(o) = module_name.as_deref() {
        let module = lib_module(o);
        // 根帧就是库模块时跳过，避免父帧自引用。
        if !Arc::ptr_eq(&root, &module) {
            root.set_parent(Some(module));
        }
    }
    if dv.scope.parent().is_none() && !Arc::ptr_eq(&dv.scope, &root) {
        dv.scope.set_parent(Some(root));
    }
    let mt = match &entry {
        Some((_, tt, _)) => tt.clone(),
        None => String::new(),
    };
    dv.scope.set("触发词", Value::Str(trigger.to_string()));
    dv.scope.set("触发", Value::Str(mt.clone()));
    crate::runtime::exec::interp::run_trigger(trigger, &mt, &dv.scope);
    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys: SysState::new(),
        output: crate::runtime::core::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner,
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);
    match &hit {
        Some(e) => {
            let _dbg_src = crate::toolkit::debug::enter_source(&e.source_path);
            let _source = enter_source_path(&e.source_path);
            dic_run_instrs_boundary(&ctx, &e.compiled_instrs(data.fold_env()))
        }
        None => String::new(),
    }
}

/// 向词库注入一个带参数规则 L 的原生函数。
pub fn inject_func(
    dic: &mut NebulaDic,
    name: &str,
    l: u32,
    unlimited: bool,
    f: crate::runtime::core::model::NasFunc,
) -> Result<()> {
    let bv = Arc::get_mut(&mut dic.data).ok_or_else(|| {
        EngineError::new("注入原生函数失败：词库编译产物已被共享（Arc 引用数 > 1）")
    })?;
    bv.my_func.insert(
        name.to_string(),
        crate::runtime::core::model::InjectableFunc::new(l, unlimited, f).into_nas(),
    );
    bv.callable_names = std::sync::OnceLock::new();
    bv.fold_env = std::sync::OnceLock::new();
    bv.func_gen.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// 以私有局部变量表运行 `[内部]`触发词。
pub fn dic_run_private(dic: &NebulaDic, trigger: &str) -> String {
    dic_run_event(dic, "内部", trigger)
}

/// 一条 `[测试]` 词条的执行结果。
#[derive(Debug, Clone)]
pub struct TestOutcome {
    pub name: String,
    pub passed: bool,
    pub output: String,
    pub error: String,
    pub duration_ms: u128,
}

/// 列出词库中的 `[测试]` 词条（发布编译已剥离时返回空）。
pub fn dic_list_tests(d: &NebulaDic) -> Vec<String> {
    d.data
        .dic_funcs
        .get("测试")
        .map(|list| {
            list.iter()
                .map(|e| test_entry_name(&e.trigger))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 运行一条 `[测试]` 词条；不存在时返回 None。
pub fn dic_run_test(d: &NebulaDic, name: &str) -> Option<TestOutcome> {
    let entry = d
        .data
        .dic_funcs
        .get("测试")?
        .iter()
        .find(|e| test_entry_name(&e.trigger) == name)?
        .clone();

    let p = Val::arc();
    // 用统一的单调秒：wasm 目标没有 Instant，直接调会 panic。
    let started = crate::base::util::monotonic_secs();
    let mut ctx = prepare_ctx(d, name, name, p.clone(), SysState::new()).ctx;
    // 测试正文与普通执行一致：`%函数@名%` 取当前词库的函数值。
    let _func_index = crate::runtime::render::template::enter_func_index(
        d.data.get_func_index(),
        d.data.clone(),
        ctx.val.root(),
    );
    ctx.cur_line
        .store(entry.trigger_line, std::sync::atomic::Ordering::Relaxed);
    let mut output = run_init_once(&mut ctx, d);
    for err in crate::runtime::dict::runner::apply_injections(&d.data) {
        output.push_str(&crate::runtime::exec::interp::report_runner_error(
            &ctx, "注入", &err,
        ));
    }
    d.data.apply_deco_vars(&ctx.val.root());
    output.push_str(&run_middleware(&mut ctx));
    output.push_str(&dic_run_entry(&ctx, &entry));
    let passed = !ctx.stop();
    let error = if passed {
        String::new()
    } else {
        match p.get("报错") {
            Some(Value::Error(e)) => e.message.clone(),
            Some(Value::Str(s)) => s,
            _ => String::new(),
        }
    };
    Some(TestOutcome {
        name: name.to_string(),
        passed,
        output,
        error,
        duration_ms: ((crate::base::util::monotonic_secs() - started).max(0.0) * 1000.0) as u128,
    })
}

/// `[测试]名称` 的名称部分。
pub(super) fn test_entry_name(trigger: &str) -> String {
    trigger.trim().to_string()
}

/// 在已编译词库内按名调用全局函数，返回其输出。
pub fn call_func(d: &NebulaDic, func: &str, args: &[String]) -> String {
    call_func_with_p(d, func, args, Val::arc())
}

/// 指针目标文件指纹：mtime（纳秒）+ 文件大小；任一变化即视为文件已更新。
pub(super) fn ptr_file_fingerprint(md: &std::fs::Metadata) -> String {
    let t = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}:{}", t, md.len())
}

/// 调用一个指针：执行目标词库文件的函数 / 触发词，arg 注入 %参数1% / %参数%。
pub fn ptr_run(p: &crate::runtime::core::value::PtrRef, arg: &str) -> String {
    ptr_run_with(p, arg, None, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针：额外注入 %事件名% / %事件数据%（arg 仍作为实参）。
pub fn ptr_run_event(
    p: &crate::runtime::core::value::PtrRef,
    event: &str,
    data: &serde_json::Value,
) -> String {
    ptr_run_event_vars(p, event, data, &[]).unwrap_or_default()
}

/// 以事件上下文调用指针，并额外注入 extra 中的全局变量；失败原因通过 Err 返回。
pub fn ptr_run_event_vars(
    p: &crate::runtime::core::value::PtrRef,
    event: &str,
    data: &serde_json::Value,
    extra: &[(&str, &str)],
) -> std::result::Result<String, String> {
    ptr_run_with(p, &data.to_string(), Some((event, data)), extra)
}

pub(super) fn ptr_run_with(
    p: &crate::runtime::core::value::PtrRef,
    arg: &str,
    event: Option<(&str, &serde_json::Value)>,
    extra: &[(&str, &str)],
) -> std::result::Result<String, String> {
    let (file, trigger, cache) = match p {
        crate::runtime::core::value::PtrRef::Func {
            file,
            trigger,
            cache,
        } => (file, trigger, cache),
        crate::runtime::core::value::PtrRef::Var { .. }
        | crate::runtime::core::value::PtrRef::Cell { .. } => {
            return Err("指针目标不是函数".to_string())
        }
    };
    // 指针分派早于普通函数分发，必须在加载目标词库前单独做路径能力检查。
    if !crate::security::sandbox::check_path(std::path::Path::new(file)) {
        return Err(format!("沙箱模式禁止访问路径：{file}"));
    }
    let md = std::fs::metadata(file).map_err(|_| format!("词库文件缺失：{file}"))?;
    let fp = ptr_file_fingerprint(&md);
    let cached = {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().filter(|(h, _)| h == &fp).map(|(_, d)| d.clone())
    };
    let data = match cached {
        Some(d) => d,
        None => {
            let dic =
                NebulaDic::from_file(file).map_err(|e| format!("词库加载失败：{file}（{e}）"))?;
            let d = dic.data.clone();
            *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((fp, d.clone()));
            d
        }
    };
    let d = NebulaDic::from_shared(file, data);
    d.val.root().set("参数", Value::Str(arg.to_string()));
    d.val.root().set("参数1", Value::Str(arg.to_string()));
    if let Some((name, data)) = event {
        d.val.root().set("事件名", Value::Str(name.to_string()));
        d.val.root().set("事件数据", Value::Str(data.to_string()));
    }
    for (k, v) in extra {
        d.val.root().set(k, Value::Str((*v).to_string()));
    }
    let has_func = d
        .data
        .dic_funcs
        .values()
        .flatten()
        .any(|e| e.trigger == *trigger && !e.auto_import);
    if has_func {
        let args: Vec<String> = if arg.is_empty() {
            Vec::new()
        } else {
            vec![arg.to_string()]
        };
        Ok(call_func_with_p(&d, trigger, &args, Val::arc()))
    } else {
        Ok(dic_run(&d, trigger))
    }
}

/// 在指定词条类别里按名调用函数（如 `[装饰器]` 只由构建期求值器调用）。
pub fn call_category_func(
    d: &NebulaDic,
    category: &str,
    func: &str,
    args: &[String],
) -> Option<String> {
    let entry = lookup_func_in(&d.data, func, args.len(), category, d.lib_name(), &d.path)?;
    let values: Vec<Value> = args.iter().cloned().map(Value::Str).collect();
    Some(call_entry_with_values_p(
        d,
        &entry,
        func,
        &values,
        Val::arc(),
    ))
}

/// 同 [call_func]，但把调用方传入的变量表 p 作为种子复制进新的函数帧 （如 WS 链路预置的 类型）；函数内赋值不会回写调用方变量表。
pub fn call_func_with_p(d: &NebulaDic, func: &str, args: &[String], p: Arc<Val>) -> String {
    let Some(entry) = lookup_func(&d.data, func, args.len()) else {
        return String::new();
    };
    let values: Vec<Value> = args.iter().cloned().map(Value::Str).collect();
    call_entry_with_values_p(d, &entry, func, &values, p)
}

/// 执行 `[广播函数]` 类别的函数（仅由 `广播 $名称 数据$` 广播使用，返回值丢弃）。
pub fn call_broadcast_func(d: &NebulaDic, func: &str, data: &str, p: Arc<Val>) -> String {
    call_broadcast_func_value(d, func, &Value::Str(data.to_string()), p)
}

/// 同 [call_broadcast_func]，但数据按值传递：`%参数1%` 保留原类型（如服务器对象）。
pub fn call_broadcast_func_value(d: &NebulaDic, func: &str, data: &Value, p: Arc<Val>) -> String {
    call_broadcast_func_value_at(d, func, data, p, &d.path)
}

/// 同 [call_broadcast_func_value]，但优先执行来源文件为 `prefer_path` 的广播词条。
pub fn call_broadcast_func_value_at(
    d: &NebulaDic,
    func: &str,
    data: &Value,
    p: Arc<Val>,
    prefer_path: &str,
) -> String {
    // 广播数据可选：无参广播函数按 0 个实参匹配，接收数据的按 1 个实参匹配。
    let Some(entry) = lookup_func_in(&d.data, func, 1, "广播函数", d.lib_name(), prefer_path)
        .or_else(|| lookup_func_in(&d.data, func, 0, "广播函数", d.lib_name(), prefer_path))
    else {
        return String::new();
    };
    call_entry_with_values_p(d, &entry, func, std::slice::from_ref(data), p)
}

pub(super) fn call_entry_with_values_p(
    d: &NebulaDic,
    entry: &Arc<crate::runtime::core::model::BuildDic>,
    func: &str,
    args: &[Value],
    p: Arc<Val>,
) -> String {
    call_entry_values_impl(&d.data, &d.path, d.val.root(), entry, func, args, p).0
}

/// 在内置函数里按名调用当前词库函数：实参按值传递（保留对象 / 映射 / 上下文句柄等结构化值），
/// 返回值同样保留结构化值（函数只输出一行对象 / 列表 / 类实例时原样返回）。
/// 找不到函数或函数体报错时返回可 try 捕获的错误文本。
pub fn call_func_values(
    data: &Arc<crate::runtime::core::model::BuildValue>,
    root: &Arc<Val>,
    func: &str,
    args: &[Value],
) -> std::result::Result<Value, String> {
    let Some(entry) = lookup_func(data, func, args.len()) else {
        return Err(format!("函数不存在：{func}"));
    };
    let path = match root.get("_词库路径_") {
        Some(Value::Str(p)) => p,
        _ => String::new(),
    };
    let (_out, err, value) = call_entry_values_impl(
        data,
        &path,
        root.clone(),
        &entry,
        func,
        args,
        Val::arc(),
    );
    match err {
        Some(e) => Err(e),
        None => Ok(value),
    }
}

fn call_entry_values_impl(
    data: &Arc<crate::runtime::core::model::BuildValue>,
    path: &str,
    root: Arc<Val>,
    entry: &Arc<crate::runtime::core::model::BuildDic>,
    func: &str,
    args: &[Value],
    p: Arc<Val>,
) -> (String, Option<String>, Value) {
    let data = data.clone();
    let instrs = compiled_instrs_cached(entry, data.fold_env());
    let pid = path_id();
    if !root.str_eq_id(pid, path) {
        root.set_raw_id(pid, Value::Str(path.to_string()));
    }
    let frame = crate::runtime::exec::interp::pooled_val();
    frame.set_call_frame(true);
    for (k, v) in p.get_all() {
        frame.set_raw(&k, v);
    }
    if entry.owner.is_some() {
        if let Some(o) = entry.owner.as_deref() {
            frame.set_parent(Some(lib_module(o)));
        }
    } else {
        let lib_name = crate::runtime::dict::runner::lib_name_of_path(path);
        if let Some(o) = entry.source_lib.as_deref().or(lib_name.as_deref()) {
            let module = lib_module(o);
            // 根帧就是库模块时不能再把父帧指向自己，否则变量查找会沿自引用无限递归。
            if root.parent().is_none() && !Arc::ptr_eq(&root, &module) {
                root.set_parent(Some(module));
            }
        }
        frame.set_parent(Some(root.clone()));
    }
    let (trigger_id, trigger_word_id, paren0_id, param0_id) = reserved_call_ids();
    let name_val = Value::Str(func.to_string());
    let args_joined = args
        .iter()
        .map(crate::runtime::core::value::convert::any_to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let call_text = if args_joined.is_empty() {
        func.to_string()
    } else {
        format!("{} {}", func, args_joined)
    };
    frame.set_id(trigger_id, name_val.clone());
    if param0_id != 0 {
        frame.set_id(param0_id, name_val.clone());
    } else {
        frame.set("参数0", name_val.clone());
    }
    frame.set_id(trigger_word_id, Value::Str(call_text));
    frame.set_id(paren0_id, Value::Str(args_joined));
    for (i, a) in args.iter().enumerate() {
        let id = param_id(i + 1);
        if id != 0 {
            frame.set_id(id, a.clone());
        } else {
            frame.set(&format!("参数{}", i + 1), a.clone());
        }
        frame.set(&format!("括号{}", i + 1), a.clone());
    }
    let spec = entry.param_spec();
    if let Some(cap) = spec.max {
        for i in (args.len() + 1)..=cap {
            let id = param_id(i);
            if id != 0 {
                frame.set_id(id, Value::Str(String::new()));
            } else {
                frame.set(&format!("参数{}", i), Value::Str(String::new()));
            }
            frame.set(&format!("括号{}", i), Value::Str(String::new()));
        }
    }
    if spec.is_named() {
        for (i, p) in spec.names.iter().enumerate() {
            let pos = format!("参数{}", i + 1);
            let provided = match frame.get_raw(&pos) {
                Some(Value::Str(s)) if s.is_empty() => None,
                Some(v) => Some(v),
                None => None,
            };
            let value =
                provided.unwrap_or_else(|| Value::Str(p.default.clone().unwrap_or_default()));
            frame.set(&p.name, value);
        }
        if let Some(rest) = &spec.rest {
            let items: Vec<Value> = args.iter().skip(spec.names.len()).cloned().collect();
            frame.set(&rest.name, Value::list(items));
        }
    }
    if frame.parent().is_none() {
        if let Some(o) = entry.owner.as_deref() {
            frame.set_parent(Some(lib_module(o)));
        } else {
            frame.set_parent(Some(root.clone()));
        }
    }
    let ctx = crate::runtime::exec::interp::PooledFrame::new(
        data.clone(),
        root.clone(),
        frame,
        entry.owner.clone(),
    );
    data.apply_resources(&ctx.val.scope);
    // 广播函数 / 函数值入口也要切换函数表：否则函数体里的 `%函数@名%` 取不到同库函数。
    let _func_index = crate::runtime::render::template::enter_func_index(
        data.get_func_index(),
        data.clone(),
        ctx.val.root(),
    );
    let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
    let _source = enter_source_path(&entry.source_path);
    let out = dic_run_instrs_meta_boundary(&ctx, &instrs.instrs, instrs.skip_line);
    let halted = ctx.halted();
    let value = crate::runtime::exec::interp::take_call_result(&ctx.sys, out.clone(), halted, false);
    let err = if ctx.stop() {
        let msg = match ctx.val.scope.get("报错") {
            Some(Value::Error(e)) => e.text(),
            Some(Value::Str(text)) if !text.is_empty() => text,
            Some(Value::Null) | None => String::new(),
            Some(other) => crate::runtime::core::value::convert::any_to_string(&other),
        };
        Some(if msg.is_empty() { out.clone() } else { msg })
    } else {
        None
    };
    (out, err, value)
}

/// 按函数名与实参个数查找词条（[call_func] 专用）。
pub(super) fn lookup_func(
    data: &BuildValue,
    func: &str,
    argc: usize,
) -> Option<Arc<crate::runtime::core::model::BuildDic>> {
    let idx = data.get_func_index();
    let items = idx.get(func)?;
    let first = items.first().cloned();
    for item in items.iter() {
        let t_name = item.trigger.as_str();
        if t_name != func {
            continue;
        }
        if item.private && item.owner.is_some() {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = crate::runtime::core::inputs::rule_max(rule) {
            if argc > cap {
                return first;
            }
        }
        return Some(item.clone());
    }
    first
}

/// 在指定函数类别（`广播函数` 等）里按名查找词条。
pub(super) fn lookup_func_in(
    data: &BuildValue,
    func: &str,
    argc: usize,
    category: &str,
    prefer_owner: Option<&str>,
    prefer_path: &str,
) -> Option<Arc<crate::runtime::core::model::BuildDic>> {
    let items = data.dic_funcs.get(category)?;
    let mut fallback = None;
    let mut by_owner = None;
    for item in items {
        let t_name = item.trigger.as_str();
        if t_name != func {
            continue;
        }
        if item.private && item.owner.is_some() {
            continue;
        }
        let rule: &str = if item.param_rule.is_empty() {
            "0"
        } else {
            item.param_rule.as_str()
        };
        if let Some(cap) = crate::runtime::core::inputs::rule_max(rule) {
            if argc > cap {
                continue;
            }
        }
        // 载入某个库的入口文件时，优先执行该文件自己的广播词条：
        // 文件里可能先引入了子库，子库广播词条不能顶替父词条。
        if item.source_path.as_ref() == prefer_path
            || crate::runtime::dict::imports::abs_path_of(item.source_path.as_ref())
                == crate::runtime::dict::imports::abs_path_of(prefer_path)
        {
            return Some(item.clone());
        }
        let owner = item.owner.as_deref();
        if owner.is_some() && owner == prefer_owner {
            if by_owner.is_none() {
                by_owner = Some(item.clone());
            }
            continue;
        }
        if fallback.is_none() && owner.is_none() {
            fallback = Some(item.clone());
        }
    }
    by_owner.or(fallback)
}

/// 编译检测：返回诊断列表。
pub fn check_dic(path: &str, text: &str) -> Result<Vec<crate::runtime::core::model::BuildWarning>> {
    if text.trim().is_empty() {
        return Err(EngineError::new("词库内容为空"));
    }
    let d = NebulaDic::from_text(path, text);
    Ok(d.data.warnings.clone())
}

/// 严格检测：把“默认静默通过”的告警提升为错误。
///
/// 提升的码：未定义变量 / 未知函数 / 正则字符类误写 / 字符串内嵌调用 /
/// finally 位置错误，以及编译期可证明的类型不匹配 / 缺字段 / 多余字段。
/// 拼写类（NEB0019）仍保持警告，避免把风格问题当成阻断。
pub fn check_dic_strict(
    path: &str,
    text: &str,
) -> Result<Vec<crate::runtime::core::model::BuildWarning>> {
    use crate::lang::diagnostic::code;
    const STRICT: &[&str] = &[
        code::UNDEFINED_VAR,
        code::UNDEFINED_FUNC,
        code::REGEX_CHAR_CLASS,
        code::STRING_CALL,
        code::FINALLY_USAGE,
        code::TYPE_MISMATCH,
        code::MISSING_FIELD,
        code::EXTRA_FIELD,
    ];
    let mut warnings = check_dic(path, text)?;
    for w in &mut warnings {
        if w.level == "warning" && STRICT.iter().any(|c| *c == w.code) {
            w.level = "error".to_string();
        }
    }
    Ok(warnings)
}
