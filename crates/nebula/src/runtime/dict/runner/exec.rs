use super::*;

pub(super) fn run_init_once(ctx: &mut ExecCtx, d: &NebulaDic) -> String {
    let inits = ctx.dic.lifecycle_entries(INIT_TRIGGER);
    let libs = ctx.dic.lib_init_entries();
    if inits.is_empty() && libs.is_empty() {
        return String::new();
    }
    let key = fingerprint(d);
    if let Some(snap) = init_cache().lock().unwrap().get(&key) {
        for (k, v) in snap.vars.iter() {
            if ctx.val.root().has(k) {
                continue;
            }
            ctx.val.root().set(k, deep_copy(v));
        }
        if snap.halt {
            ctx.set_stop(true);
        }
        return snap.out.clone();
    }

    let mut out = String::new();
    // 引入库把各入口的 `[f]初始化` 并进同一词库：按并入顺序在同一个变量
    // 作用域里逐个执行；同一个文件被多条引入链重复带入时只执行一次。
    let mut seen: HashSet<String> = HashSet::new();
    for entry in inits {
        let src = entry.source_path.to_string();
        if !src.is_empty() && !seen.insert(src.clone()) {
            continue;
        }
        // 直接执行库入口文件（重载 / 沙箱）时，[f]初始化 与库首次引入时是同一份，只跑一次。
        if let Some(lib) = flat_lib_entry(&src) {
            if !entry_init_done().lock().unwrap().insert(lib) {
                continue;
            }
        }
        ctx.owner = entry.owner.clone();
        let o = dic_run_entry(ctx, &entry);
        if !o.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&o);
        }
        if ctx.cancelled() || ctx.stop() {
            break;
        }
    }
    let outer_p = ctx.val.scope.clone();
    // 先跑各库头部（顶层变量 / [JSON] 结构体常量），再跑库 [f]初始化：
    // 初始化里的函数调用会用到头部的结构体常量，头部词条在解析时排在文件末尾，不能只按原顺序。
    let mut ordered: Vec<(String, Arc<crate::runtime::core::model::BuildDic>, bool)> = libs
        .iter()
        .filter(|(_, _, is_header)| *is_header)
        .cloned()
        .collect();
    ordered.extend(libs.iter().filter(|(_, _, is_header)| !*is_header).cloned());
    for (lib, entry, is_header) in ordered {
        ensure_lib_extensions(&lib);
        let body_hash = crate::runtime::dict::imports::dic_hash_bytes(entry.text.join("\n").as_bytes());
        let done_key = if is_header {
            format!("{}::header::{}", lib, body_hash)
        } else {
            format!("{}::{}", lib, body_hash)
        };
        if !init_libs_done().lock().unwrap().insert(done_key) {
            continue;
        }
        // 库入口的初始化已经跑过：之后直接执行该入口文件（重载 / 沙箱）时不再重复。
        if !is_header {
            entry_init_done().lock().unwrap().insert(lib.clone());
        }
        let dir = crate::base::paths::lib_dir(&lib);
        let dir_text = dir.to_string_lossy().into_owned();
        ctx.owner = entry.owner.clone();
        let module = lib_module(&lib);
        module.set("库目录", Value::Str(dir_text));
        ctx.val.scope = module.clone();
        let o = dic_run_entry(ctx, &entry);
        ctx.val.scope = outer_p.clone();
        if !o.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&o);
        }
        if ctx.cancelled() || ctx.stop() {
            break;
        }
    }
    if ctx.cancelled() {
        return out;
    }
    let mut snap_vars = ctx.val.root().clone_deep().get_all();
    snap_vars.remove("库目录");
    let snap = InitSnapshot {
        out: out.clone(),
        vars: snap_vars,
        halt: ctx.stop(),
    };
    init_cache().lock().unwrap().insert(key, snap);
    out
}

/// 构建期装饰器的共享作用域：先执行本文件的 `[f]初始化`，装饰器随后在同一作用域里执行。
///
/// 只跑本文件自己的初始化：引入库的初始化已改名成 `库初始化::<库名>`，不在这里执行。
pub(crate) fn decorator_scope(d: &NebulaDic) -> Arc<Val> {
    let root = d.val.root();
    // 只挂 `库目录`，不接库模块父帧：装饰器是构建期行为，读写都留在本次求值作用域里，
    // 不会把半成品状态写进进程级库模块。
    set_lib_dir_var(&root, &d.path);
    let inits = d.data.lifecycle_entries(INIT_TRIGGER);
    if inits.is_empty() {
        return root;
    }
    let ctx = decorator_ctx(d, None, root.clone());
    let _func_index =
        crate::runtime::render::template::enter_func_index(d.data.get_func_index(), d.data.clone(), root.clone());
    for entry in inits {
        if entry.owner.is_some() {
            continue;
        }
        let _ = dic_run_entry(&ctx, &entry);
    }
    root
}

/// 在装饰器共享作用域里执行 `[装饰器]名称`，返回正文输出。
///
/// `[装饰器:变量名]` 声明的变量是装饰器局部变量：执行正文前写入当前被装饰函数指针，
/// 与 `[f]初始化` 里的同名模块变量（如 `.f:[]`）互不覆盖；正文需要收集时自行写 `.f+:%变量名%`。
pub(crate) fn call_decorator(
    d: &NebulaDic,
    func: &str,
    args: &[String],
    target: &Arc<crate::runtime::core::model::BuildDic>,
) -> Option<String> {
    let entry = lookup_func_in(&d.data, func, args.len(), "装饰器", d.lib_name(), &d.path)?;
    let root = d.val.root();
    bind_decorator_params(&root, &entry, func, args);
    let frame = Val::arc();
    frame.set_call_frame(true);
    frame.set_parent(Some(root.clone()));
    if let Some(var) = entry.pointer_var.as_deref() {
        frame.set(var, Value::Func(crate::runtime::core::model::FuncBox::from_entry(target)));
    }
    let ctx = decorator_ctx(d, entry.owner.clone(), frame.clone());
    let _func_index =
        crate::runtime::render::template::enter_func_index(d.data.get_func_index(), d.data.clone(), root.clone());
    let _dbg_src = crate::toolkit::debug::enter_source(&entry.source_path);
    let _source = enter_source_path(&entry.source_path);
    let out = dic_run_entry(&ctx, &entry);
    // 装饰器正文新建到局部的普通变量仍回写到共享作用域（指针变量本身除外）。
    for (k, v) in frame.get_all() {
        if k == "_成员值_" || entry.pointer_var.as_deref() == Some(k.as_str()) {
            continue;
        }
        root.set(&k, v);
    }
    Some(out)
}

/// 装饰器实参按 `参数N` 落位，并按声明把命名参数写进共享作用域。
pub(super) fn bind_decorator_params(
    scope: &Arc<Val>,
    entry: &crate::runtime::core::model::BuildDic,
    func: &str,
    args: &[String],
) {
    scope.set("触发词", Value::Str(func.to_string()));
    scope.set("触发", Value::Str(func.to_string()));
    scope.set("括号0", Value::Str(args.join(" ")));
    for (i, a) in args.iter().enumerate() {
        let id = param_id(i + 1);
        if id != 0 {
            scope.set_id(id, Value::Str(a.clone()));
        } else {
            scope.set(&format!("参数{}", i + 1), Value::Str(a.clone()));
        }
    }
    // 共享作用域跨调用复用：声明了但没传的位置补空，避免读到上一个装饰器的实参。
    let cap_rule = if entry.param_rule.is_empty() {
        "0"
    } else {
        entry.param_rule.as_str()
    };
    if let Some(cap) = crate::runtime::core::inputs::rule_max(cap_rule) {
        for i in (args.len() + 1)..=cap {
            let id = param_id(i);
            if id != 0 {
                scope.set_id(id, Value::Str(String::new()));
            } else {
                scope.set(&format!("参数{}", i), Value::Str(String::new()));
            }
        }
    }
    let spec = crate::runtime::core::inputs::parse_param_spec(&entry.param_rule);
    if !spec.is_named() {
        return;
    }
    for (i, p) in spec.names.iter().enumerate() {
        let pos = format!("参数{}", i + 1);
        let provided = scope.get(&pos);
        let value = provided.unwrap_or_else(|| Value::Str(p.default.clone().unwrap_or_default()));
        scope.set(&p.name, value);
    }
    if let Some(rest) = &spec.rest {
        let items: Vec<Value> = args
            .iter()
            .skip(spec.names.len())
            .cloned()
            .map(Value::Str)
            .collect();
        scope.set(&rest.name, Value::list(items));
    }
}

/// 装饰器求值用的执行上下文：局部帧用于局部指针变量，父帧是共享作用域。
pub(super) fn decorator_ctx(d: &NebulaDic, owner: Option<Arc<str>>, scope: Arc<Val>) -> ExecCtx {
    ExecCtx {
        dic: d.data.clone(),
        val: DicVal { scope },
        sys: SysState::new(),
        output: crate::runtime::core::model::SingleValue::arc(),
        trigger: false,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner,
        caller_p: None,
    }
}

pub(super) fn run_middleware(ctx: &mut ExecCtx) -> String {
    // 词库包（一个目录 = 一个包）里每个 `.n` 都可能带自己的头部；
    // 按包语义全部执行，否则只有排序最前的那个文件的顶层声明生效。
    let entries = ctx.dic.lifecycle_entries(HEADER_TRIGGER);
    if entries.is_empty() {
        return String::new();
    }
    ctx.dic
        .in_header
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut out = String::new();
    // 包内多个文件常带同一份引入头（例如都 `$引入 数据结构$`）：同 owner + 同文本的纯引入头只执行一次。
    // 含普通语句的头部不去重，保证每个文件里的顶层声明都按包语义各执行一次。
    let mut seen: HashSet<(Option<Arc<str>>, String)> = HashSet::new();
    for entry in entries {
        let import_only = entry.text.iter().all(|l| {
            let t = l.trim();
            t.is_empty() || t.starts_with("//") || t.contains("$引入")
        });
        if import_only && !seen.insert((entry.owner.clone(), entry.text.join("\n"))) {
            continue;
        }
        ctx.owner = entry.owner.clone();
        out.push_str(&dic_run_entry(ctx, &entry));
    }
    ctx.dic
        .in_header
        .store(false, std::sync::atomic::Ordering::Relaxed);
    out
}

/// 执行词库正文（不含超时）。
pub fn dic_run(d: &NebulaDic, trigger: &str) -> String {
    dic_run_with_p(d, trigger, Val::arc())
}

/// 直接执行词库脚本：不做任何触发词匹配，只执行 初始化 与头部（中间件）代码。
pub fn dic_run_script(d: &NebulaDic) -> String {
    let ctx = prepare_script(d, Val::arc()).ctx;
    run_ctx_with(ctx, d, false)
}

pub struct SnapshotRun {
    pub output: String,
    /// 执行帧（函数 / 顶层词条）的变量表。
    pub p: HashMap<String, Value>,
    /// 文件作用域（词库实例根）的变量表。
    pub globals: HashMap<String, Value>,
    /// 所属库模块（pkg/库名）的变量表；不在库里时为空。
    pub lib: HashMap<String, Value>,
    /// 执行的函数 / 触发词名，调试变量列表用它给函数作用域分组。
    pub func: String,
    pub warnings: Vec<crate::runtime::core::model::BuildWarning>,
    pub fell_back: bool,
    pub timed_out: bool,
}

/// 词库所属库模块的变量表（不在 pkg 库里时返回空表）。
pub(super) fn lib_scope_vars(d: &NebulaDic) -> HashMap<String, Value> {
    lib_name_of_path(&d.path)
        .and_then(|lib| lib_module_get(&lib))
        .map(|module| module.get_all())
        .unwrap_or_default()
}

/// 本次执行实际跑到的函数 / 触发词名（执行帧里的「触发」由引擎写入）。
pub(super) fn snapshot_func(p: &Arc<Val>, trigger: &str) -> String {
    let name = p.get_str("触发");
    if name.trim().is_empty() {
        trigger.to_string()
    } else {
        name
    }
}

/// 触发词是否有可执行入口：命中正文触发词、本词库自身的主动执行入口 [f]main， 或同名全局函数（[函数]X / [公开函数]X）。
pub(super) fn trigger_hit(d: &NebulaDic, trigger: &str) -> bool {
    if run_for(&d.data.dic, trigger, 0).is_some() {
        return true;
    }
    if find_global_func(&d.data, trigger).is_some() {
        return true;
    }
    trigger == MAIN_TRIGGER
        && d.data
            .dic_funcs
            .get("函数")
            .map(|v| {
                v.iter()
                    .any(|e| e.trigger == MAIN_TRIGGER && e.owner.is_none())
            })
            .unwrap_or(false)
}

/// 按名查找本词库自身的全局函数词条（[函数]X / [公开函数]X）。
pub(super) fn find_global_func(data: &BuildValue, name: &str) -> Option<Arc<crate::runtime::core::model::BuildDic>> {
    for category in ["函数", "公开函数"] {
        if let Some(list) = data.dic_funcs.get(category) {
            if let Some(e) = list.iter().find(|e| e.owner.is_none() && e.trigger == name) {
                return Some(e.clone());
            }
        }
    }
    None
}

/// 调试快照运行：执行词库文本并返回输出、局部变量表与实例根变量、编译诊断。
pub fn dic_run_snapshot_timeout(text: &str, trigger: &str, timeout_ms: u64) -> SnapshotRun {
    let d = Arc::new(NebulaDic::from_text("debug.n", text));
    let fell_back = !trigger_hit(&d, trigger);
    let warnings = d.data.warnings.clone();

    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(&d, trigger, p.clone());
        let func = snapshot_func(&p, trigger);
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            globals: d.val.get_all(),
            lib: lib_scope_vars(&d),
            func,
            warnings,
            fell_back,
            timed_out: false,
        };
    }

    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let p = Val::arc();
        let out = dic_run_with_p_cancel(&d2, &trigger2, p.clone(), &cancel2);
        let func = snapshot_func(&p, &trigger2);
        let _ = tx.send((out, p.get_all(), d2.val.get_all(), lib_scope_vars(&d2), func));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, globals, lib, func)) => SnapshotRun {
            output,
            p,
            globals,
            lib,
            func,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                globals: HashMap::new(),
                lib: HashMap::new(),
                func: trigger.to_string(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 与 `dic_run_timeout` 相同的执行流程，额外返回执行帧与实例根的变量快照。
/// 供已编译并注入过全局变量的词库使用（面板「调试运行」）。
pub fn dic_run_snapshot_timeout_dic(
    d: &Arc<NebulaDic>,
    trigger: &str,
    timeout_ms: u64,
) -> SnapshotRun {
    let fell_back = !trigger_hit(d, trigger);
    let warnings = d.data.warnings.clone();
    if timeout_ms == 0 {
        let p = Val::arc();
        let out = dic_run_with_p(d, trigger, p.clone());
        let func = snapshot_func(&p, trigger);
        return SnapshotRun {
            output: out,
            p: p.get_all(),
            globals: d.val.get_all(),
            lib: lib_scope_vars(d),
            func,
            warnings,
            fell_back,
            timed_out: false,
        };
    }
    let cancel = RunCancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = d.clone();
    let trigger2 = trigger.to_string();
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let p = Val::arc();
        let out = dic_run_with_p_cancel(&d2, &trigger2, p.clone(), &cancel2);
        let func = snapshot_func(&p, &trigger2);
        let _ = tx.send((out, p.get_all(), d2.val.get_all(), lib_scope_vars(&d2), func));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok((output, p, globals, lib, func)) => SnapshotRun {
            output,
            p,
            globals,
            lib,
            func,
            warnings,
            fell_back,
            timed_out: false,
        },
        Err(_) => {
            cancel.cancel();
            SnapshotRun {
                output: String::new(),
                p: HashMap::new(),
                globals: HashMap::new(),
                lib: HashMap::new(),
                func: trigger.to_string(),
                warnings,
                fell_back,
                timed_out: true,
            }
        }
    }
}

/// 调试运行：按文本执行并返回（输出, 执行帧变量, 实例根变量）。无超时限制。
pub fn dic_run_snapshot(
    text: &str,
    trigger: &str,
) -> Result<(String, HashMap<String, Value>, HashMap<String, Value>)> {
    let r = dic_run_snapshot_timeout(text, trigger, 0);
    Ok((r.output, r.p, r.globals))
}

/// 运行一个词库文件（触发词为空时用 main），返回输出。
pub fn dic_run_file(path: &str, trigger: &str) -> Result<String> {
    let text = std::fs::read_to_string(path).or_else(|e| {
        crate::runtime::dict::imports::read_app_text(path)
            .ok_or_else(|| crate::base::error::EngineError::new(format!("读取词库失败 {}：{}", path, e)))
    })?;
    let trig = if trigger.trim().is_empty() {
        MAIN_TRIGGER
    } else {
        trigger
    };
    Ok(dic_run(&NebulaDic::from_text(path, &text), trig))
}

/// 以指定的局部变量表 P 执行词库正文。
pub fn dic_run_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> String {
    let ctx = prepare_with_p(d, trigger, p).ctx;
    run_ctx(ctx, d)
}

/// 以外部取消令牌执行词库正文：超时入口用它，取消后解释器在下一个检查点退出。
pub fn dic_run_with_p_cancel(
    d: &NebulaDic,
    trigger: &str,
    p: Arc<Val>,
    cancel: &RunCancel,
) -> String {
    let ctx = prepare_with_p_sys(d, trigger, p, cancel.sys.clone()).ctx;
    run_ctx(ctx, d)
}

/// 执行已准备的上下文：初始化 + 中间件 + 正文。
pub(super) fn run_ctx(ctx: ExecCtx, d: &NebulaDic) -> String {
    run_ctx_with(ctx, d, true)
}

pub(super) fn run_ctx_with(ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    let module_name = lib_name_of_path(&d.path);
    let p = ctx.val.scope.clone();
    if let Some(name) = module_name.as_deref() {
        let m = lib_module(name);
        let root = p.scope_base();
        if root.parent().is_none() && !std::sync::Arc::ptr_eq(&root, &m) {
            root.set_parent(Some(m));
        }
    }
    run_ctx_inner(ctx, d, run_body)
}

pub(super) fn run_ctx_inner(mut ctx: ExecCtx, d: &NebulaDic, run_body: bool) -> String {
    // 顶层执行创建默认配额；嵌套词库/函数/执行器复用同一份预算。
    let _quota = crate::security::quota::enter_default();
    // `%函数@名%` 取当前词库的函数值；嵌套执行时随栈恢复上一层函数表。
    let _func_index =
        crate::runtime::render::template::enter_func_index(d.data.get_func_index(), d.data.clone(), ctx.val.root());
    // 取消令牌随执行栈叠加：宿主取消后，阻塞等待（延迟/子进程）在下一个检查点返回。
    let _cancel = crate::base::cancel::enter(ctx.sys.cancel.clone());
    // 沙箱随调用栈继承：父词库或全局沙箱启用时，派生执行的子词库（执行器/网页词库/指针/函数调用）
    // 在本线程内一律保持路径/网络沙箱态，不能通过新建词库或 设置沙箱 false 降级。
    // 注意：全局沙箱（路径/网络限制）由 guard_call 单独执行，不在这里并入函数禁用名单，
    // 否则 Engine 默认开启全局沙箱会让 创建服务器 等正常启动流程全部被拦。
    let _inherit = crate::security::sandbox::enter_inherit(d.data.sandbox);
    // 头部（顶层声明 / [JSON] 结构体常量）先于 [f]初始化：初始化里的函数调用会用到这些常量。
    // 头部必须在切到调用帧之前执行，写入才会落到最近的模块作用域。
    // 触发词未命中只表示「没有正文可跑」，头部与 [f]初始化 照常执行：只要词库被执行，它们就在执行范围内。
    let run_middleware = run_middleware(&mut ctx);
    let run_init = run_init_once(&mut ctx, d);
    // 装饰器按 `[装饰器:变量名]` 收集的函数指针列表：初始化里的 `f:[]` 之后填入真实指针。
    d.data.apply_deco_vars(&ctx.val.root());
    // 库正文使用独立调用帧：否则 put_var_slot 会把词条局部变量写进库的共享模块作用域，
    // 同一库的并发请求（如面板静态资源路由）会互相覆盖 `%请求路径%` 这类中间变量。
    if run_body && lib_name_of_path(&d.path).is_some() && !ctx.val.scope.is_call_frame() {
        ctx.val.scope.set_call_frame(true);
    }

    let mut run_dic = String::new();
    if run_body && !ctx.stop() {
        let data = d.data.clone();
        let dv = ctx.val.clone();
        let trigger_now = dv.scope.get_str("触发词");
        let idx = data.get_trigger_index();
        let matched = run_for_indexed(&idx, &data.dic, &trigger_now, 0);
        if let Some((_text, mt, i)) = matched {
            dv.scope.set("触发", Value::Str(mt));
            dv.scope.set_raw("_触发词下标_", Value::Int(i as i64));
            ctx.owner = data.dic.get(i).and_then(|e| e.owner.clone());
            run_dic = match data.dic.get(i) {
                Some(entry) => dic_run_entry(&ctx, entry),
                None => String::new(),
            };
        } else if trigger_now == MAIN_TRIGGER {
            if let Some(entry) = data.dic_funcs.get("函数").and_then(|v| {
                v.iter()
                    .find(|e| e.trigger == MAIN_TRIGGER && e.owner.is_none())
            }) {
                dv.scope.set("触发", Value::Str(MAIN_TRIGGER.to_string()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, entry);
            }
        } else if !crate::runtime::core::model::is_merge_reserved(&trigger_now) {
            if let Some(entry) = find_global_func(&data, &trigger_now) {
                dv.scope.set("触发", Value::Str(trigger_now.clone()));
                ctx.owner = entry.owner.clone();
                run_dic = dic_run_entry(&ctx, &entry);
            }
        }
    }

    format!("{}{}{}", run_middleware, run_init, run_dic)
}
