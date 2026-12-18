use super::*;

pub(super) struct Prepared {
    pub(super) ctx: ExecCtx,
}

#[derive(Clone)]
pub struct RunCancel {
    pub(super) sys: Arc<SysState>,
}

impl Default for RunCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl RunCancel {
    pub fn new() -> RunCancel {
        RunCancel {
            sys: SysState::new(),
        }
    }
    /// 置位取消标志。
    pub fn cancel(&self) {
        self.sys.cancel.store(true, Ordering::Relaxed);
    }
    /// 是否已取消。
    pub fn cancelled(&self) -> bool {
        self.sys.cancel.load(Ordering::Relaxed)
    }
}

/// 以指定局部变量表 P 准备执行实例（dic_run 传入全新的 P；「继承/互通」由 dic_run_with_p 注入调用方变量）。
pub(super) fn prepare_with_p(d: &NebulaDic, trigger: &str, p: Arc<Val>) -> Prepared {
    prepare_with_p_sys(d, trigger, p, SysState::new())
}

/// 以指定局部变量表 P 与外部系统状态（携带取消标志）准备执行实例。
pub(super) fn prepare_with_p_sys(d: &NebulaDic, trigger: &str, p: Arc<Val>, sys: Arc<SysState>) -> Prepared {
    let data = d.data.clone();
    let idx = data.get_trigger_index();
    let matched_trigger = run_for_indexed(&idx, &data.dic, trigger, 0)
        .map(|(_, mt, _)| mt)
        .unwrap_or_default();
    prepare_ctx(d, trigger, &matched_trigger, p, sys)
}

/// 准备直接执行脚本的实例：不查触发词表，触发 恒为空串。
pub(super) fn prepare_script(d: &NebulaDic, p: Arc<Val>) -> Prepared {
    prepare_ctx(d, "", "", p, SysState::new())
}

/// 构造执行上下文：写入 触发词 / 触发 并应用资源。
pub(super) fn prepare_ctx(
    d: &NebulaDic,
    trigger: &str,
    matched_trigger: &str,
    p: Arc<Val>,
    sys: Arc<SysState>,
) -> Prepared {
    let data = d.data.clone();
    let pid = path_id();
    if !d.val.root().str_eq_id(pid, &d.path) {
        d.val.root().set_raw_id(pid, Value::Str(d.path.clone()));
    }

    let root = d.val.root();
    let own_lib = lib_name_of_path(&d.path);
    if let Some(lib) = &own_lib {
        ensure_lib_extensions(lib);
        let module = lib_module(lib);
        // 根帧就是库模块时跳过，避免父帧自引用导致变量查找无限递归。
        if !Arc::ptr_eq(&root, &module) {
            root.set_parent(Some(module));
        }
    }
    // 库内词库逐个直写 `库目录`，供 `%库目录%` 在路由 / 面板事件 / 子包里直接使用。
    set_lib_dir_var(&root, &d.path);
    let mut modules: Vec<(String, Arc<Val>)> = Vec::new();
    for lib in d.data.lib_names() {
        ensure_lib_extensions(&lib);
        let m = lib_module(&lib);
        if !std::sync::Arc::ptr_eq(&m, &root) {
            modules.push((lib.clone(), m));
        }
    }
    root.set_modules(modules);
    if p.parent().is_none() {
        p.set_parent(Some(root));
    }

    let dv = DicVal { scope: p };

    dv.scope.set("触发词", Value::Str(trigger.to_string()));
    dv.scope
        .set("触发", Value::Str(matched_trigger.to_string()));

    let ctx = ExecCtx {
        dic: data.clone(),
        val: dv,
        sys,
        output: crate::runtime::core::model::SingleValue::arc(),
        trigger: true,
        cur_line: std::sync::atomic::AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    data.apply_resources(&ctx.val.scope);

    Prepared { ctx }
}

pub(super) fn fingerprint(d: &NebulaDic) -> String {
    if d.data.deps.is_empty() {
        return d.path.clone();
    }
    let mut keys: Vec<&String> = d.data.deps.keys().collect();
    keys.sort();
    let mut b = String::new();
    for k in keys {
        b.push_str(k);
        b.push('=');
        b.push_str(&d.data.deps[k]);
        b.push(';');
    }
    b
}
