use super::*;

/// `//@注入` 的目标。
#[derive(Clone, Debug)]
pub enum InjectionTarget {
    /// 本库库作用域函数列表变量：`//@注入 a [别名 索引]`。
    Local { var: String, index: String },
    /// 目标库公开命名空间：`//@注入 C [别名 方法名]`。
    Library { lib: String, name: String },
    /// 目标库的库作用域函数列表变量：`//@注入 C.A [别名 索引]`。
    LibraryList { lib: String, var: String, index: String },
}

/// 一条编译期注入记录：把源库函数挂到目标位置。
#[derive(Clone, Debug)]
pub struct FuncInjection {
    pub target: InjectionTarget,
    pub entry: Arc<BuildDic>,
}

pub struct TriggerIndex {
    pub plain: HashMap<String, Vec<usize>>,
    pub regex: Vec<usize>,
}

/// 跨进程运行期画像：只保存热点提示（不保存用户值），用于二次启动跳过冷预热阈值。
#[derive(Clone, Debug, Default)]
pub struct ProfileData {
    pub hot_funcs: Vec<String>,
}

pub struct BuildValue {
    pub dic: Vec<Arc<BuildDic>>,
    pub dic_funcs: HashMap<String, Vec<Arc<BuildDic>>>,
    pub class: HashMap<String, Arc<DicClass>>,
    /// 接口声明：只参与编译期校验，不进入运行时方法解析表。
    pub interfaces: HashMap<String, InterfaceDecl>,
    /// `[实现:类]接口` 关系。
    pub interface_impls: Vec<InterfaceImpl>,
    /// 枚举声明：只参与编译期校验与 `$枚举$` 构造，不进入运行时方法解析表。
    pub enums: HashMap<String, EnumDecl>,
    /// `[JSON]` / `[公开JSON]` 结构体的顶层字段（声明顺序）及类型，
    /// 供 `变量:@结构体名 参数...` 按位置填值。
    pub json_fields: HashMap<String, Vec<(String, crate::lang::types::Type)>>,
    /// 本编译产物可见的全部 `[JSON]` / `[公开JSON]` 名称（含引入库的私有结构体）：
    /// 只用于阻止函数内隐式赋值覆盖结构体常量，不参与 `@名称` 解析。
    pub json_names: HashSet<String>,
    /// `[公开JSON]` 结构体常量正文（名称 → （是否加 `名称.` 前缀, 行））：引入完整库时
    /// 并入引入方头部，使其他库也能用 `@名称` 复制这些常量。
    pub public_json: HashMap<String, Vec<(bool, String)>>,
    /// 该编译产物是否是完整目录库（带 `nebula.ini`）：其头部不并入引入方，需单独公开结构体常量。
    pub is_lib: bool,
    pub has_classes: AtomicBool,
    pub my_func: HashMap<String, NasFunc>,
    pub bot_imports: Vec<String>,
    pub warnings: Vec<BuildWarning>,
    pub resources: HashMap<String, Value>,
    pub once_resources: HashSet<String>,
    /// 构建期装饰器收集的函数指针列表：(所属库, 变量名, 函数名列表)。
    /// 运行期在 `[f]初始化` 之后还原成 `Value::Func` 列表写回实例根与对应库模块作用域。
    pub deco_vars: Vec<(Option<String>, String, Vec<String>)>,
    /// `//@注入` 登记项：编译期收集，库初始化完成后写入目标库函数列表 / 库公开命名空间。
    pub injections: Vec<FuncInjection>,
    pub deps: HashMap<String, String>,
    /// 持久化画像（热点函数提示）。
    pub profile: ProfileData,
    pub dir: String,
    pub sandbox: bool,
    /// 是否启用函数黑白名单；与路径/网络沙箱分开，默认 true。
    pub func_sandbox: bool,
    pub sandbox_funcs: HashSet<String>,
    pub sandbox_allow: HashSet<String>,
    pub in_header: AtomicBool,
    /// 严格类型转换策略是否对本词库生效（`//@严格类型` pragma / 清单 `[types] policy = "strict"`）。
    pub strict_types: bool,

    pub(crate) func_index: std::sync::OnceLock<Arc<HashMap<String, Vec<Arc<BuildDic>>>>>,
    pub(crate) trigger_index: std::sync::OnceLock<Arc<TriggerIndex>>,
    pub(crate) class_values: std::sync::OnceLock<Arc<HashMap<String, Arc<Val>>>>,
    pub(crate) callable_names: std::sync::OnceLock<Arc<HashSet<String>>>,
    pub(crate) fold_env: std::sync::OnceLock<Arc<crate::lang::lower::FoldEnv>>,
    #[allow(clippy::type_complexity)]
    pub(crate) method_cache: Mutex<HashMap<String, HashMap<String, Option<Arc<BuildDic>>>>>,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) jit_budget: crate::runtime::exec::jit::JitBudget,
    pub(crate) func_gen: AtomicU64,
}

impl Default for BuildValue {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildValue {
    /// 当前执行是否应启用沙箱限制（自身标记或继承自调用方/全局沙箱）。
    pub fn sandboxed(&self) -> bool {
        self.sandbox || crate::security::sandbox::inherit_active()
    }

    /// 当前执行是否应启用函数黑白名单（路径/网络沙箱仍由 `sandboxed` 独立控制）。
    pub fn func_sandboxed(&self) -> bool {
        self.sandboxed() && self.func_sandbox
    }

    pub fn new() -> BuildValue {
        let _ = crate::runtime::core::value::intern("_继承_");
        BuildValue {
            dic: Vec::new(),
            dic_funcs: HashMap::new(),
            class: HashMap::new(),
            interfaces: HashMap::new(),
            interface_impls: Vec::new(),
            enums: HashMap::new(),
            json_fields: HashMap::new(),
            json_names: HashSet::new(),
            public_json: HashMap::new(),
            is_lib: false,
            has_classes: AtomicBool::new(false),
            my_func: HashMap::new(),
            bot_imports: Vec::new(),
            warnings: Vec::new(),
            resources: HashMap::new(),
            once_resources: HashSet::new(),
            deco_vars: Vec::new(),
            injections: Vec::new(),
            deps: HashMap::new(),
            profile: ProfileData::default(),
            dir: String::new(),
            sandbox: false,
            func_sandbox: true,
            sandbox_funcs: HashSet::new(),
            sandbox_allow: HashSet::new(),
            in_header: AtomicBool::new(false),
            strict_types: false,
            func_index: std::sync::OnceLock::new(),
            trigger_index: std::sync::OnceLock::new(),
            class_values: std::sync::OnceLock::new(),
            callable_names: std::sync::OnceLock::new(),
            fold_env: std::sync::OnceLock::new(),
            method_cache: Mutex::new(HashMap::new()),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_budget: crate::runtime::exec::jit::JitBudget::default(),
            func_gen: AtomicU64::new(0),
        }
    }

    /// 合并运行时注入函数（FuncText 继承）。
    pub fn merge_funcs(&mut self, others: &[Arc<BuildDic>]) {
        if others.is_empty() {
            return;
        }
        self.dic_funcs
            .entry("函数".to_string())
            .or_default()
            .extend(others.iter().cloned());
        self.func_index = std::sync::OnceLock::new();
        self.callable_names = std::sync::OnceLock::new();
        self.fold_env = std::sync::OnceLock::new();
        self.func_gen.fetch_add(1, Ordering::Relaxed);
    }

    /// 函数表代次（内联缓存 / JIT 用来判定解析结果是否过期）。
    pub fn func_generation(&self) -> u64 {
        self.func_gen.load(Ordering::Relaxed)
    }

    /// 复制一份可独立修改的编译产物：主体容器浅拷贝（共享词条 / 类定义），
    /// 惰性索引与 JIT 配额重置，供共享缓存命中后按需改写 `my_func` / 沙箱等字段。
    pub fn detached(&self) -> BuildValue {
        BuildValue {
            dic: self.dic.clone(),
            dic_funcs: self.dic_funcs.clone(),
            class: self.class.clone(),
            interfaces: self.interfaces.clone(),
            interface_impls: self.interface_impls.clone(),
            enums: self.enums.clone(),
            json_fields: self.json_fields.clone(),
            json_names: self.json_names.clone(),
            public_json: self.public_json.clone(),
            is_lib: self.is_lib,
            has_classes: AtomicBool::new(self.has_classes.load(Ordering::Relaxed)),
            my_func: self.my_func.clone(),
            bot_imports: self.bot_imports.clone(),
            warnings: self.warnings.clone(),
            resources: self.resources.clone(),
            once_resources: self.once_resources.clone(),
            deco_vars: self.deco_vars.clone(),
            injections: self.injections.clone(),
            deps: self.deps.clone(),
            profile: self.profile.clone(),
            dir: self.dir.clone(),
            sandbox: self.sandbox,
            func_sandbox: self.func_sandbox,
            sandbox_funcs: self.sandbox_funcs.clone(),
            sandbox_allow: self.sandbox_allow.clone(),
            in_header: AtomicBool::new(self.in_header.load(Ordering::Relaxed)),
            strict_types: self.strict_types,
            func_index: std::sync::OnceLock::new(),
            trigger_index: std::sync::OnceLock::new(),
            class_values: std::sync::OnceLock::new(),
            callable_names: std::sync::OnceLock::new(),
            fold_env: std::sync::OnceLock::new(),
            method_cache: Mutex::new(HashMap::new()),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_budget: Default::default(),
            func_gen: AtomicU64::new(self.func_gen.load(Ordering::Relaxed)),
        }
    }

    /// 本词库已编译的原生代码块数量（JIT 未启用 / 未编译时为 0）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub fn jit_compiled(&self) -> u32 {
        self.jit_budget.used()
    }

    /// 函数名 -> 词条索引（惰性缓存，命中后无锁）。
    pub fn get_func_index(&self) -> Arc<HashMap<String, Vec<Arc<BuildDic>>>> {
        self.func_index
            .get_or_init(|| Arc::new(build_func_index(&self.dic_funcs)))
            .clone()
    }

    /// 可被 $名 参数$ 调用的名字集合（本地函数 + 注入原生函数），惰性缓存。
    pub fn callable_names(&self) -> Arc<HashSet<String>> {
        self.callable_names
            .get_or_init(|| {
                let mut set = HashSet::new();
                for cat in ["函数", "公开函数"] {
                    let Some(list) = self.dic_funcs.get(cat) else {
                        continue;
                    };
                    for item in list {
                        if is_reserved_trigger(&item.trigger) {
                            continue;
                        }
                        set.insert(item.trigger.clone());
                    }
                }
                for name in self.my_func.keys() {
                    set.insert(name.clone());
                }
                Arc::new(set)
            })
            .clone()
    }

    /// 编译期「可安全折叠」环境（可调用函数名 + 类对象方法名），惰性缓存。
    pub fn fold_env(&self) -> Arc<crate::lang::lower::FoldEnv> {
        self.fold_env
            .get_or_init(|| {
                let mut class_methods: HashMap<String, HashSet<String>> = HashMap::new();
                for cname in self.class.keys() {
                    let mut set = HashSet::new();
                    for cn in class_chain(&self.class, cname) {
                        let Some(c) = self.class.get(&cn) else {
                            continue;
                        };
                        for cat in ["函数", "公开函数"] {
                            if let Some(list) = c.dic_funcs.get(cat) {
                                for e in list {
                                    if !is_reserved_trigger(&e.trigger) {
                                        set.insert(e.trigger.clone());
                                    }
                                }
                            }
                        }
                        for k in c.fn_map.keys() {
                            set.insert(k.clone());
                        }
                    }
                    class_methods.insert(cname.clone(), set);
                }
                Arc::new(crate::lang::lower::FoldEnv {
                    funcs: (*self.callable_names()).clone(),
                    class_methods,
                    no_func_fold: false,
                })
            })
            .clone()
    }

    /// 解析类脚本方法（函数/公开函数，沿继承链），带 类名 -> 方法名 缓存。
    pub fn resolve_class_method(&self, class_name: &str, method: &str) -> Option<Arc<BuildDic>> {
        {
            let cache = self.method_cache.lock().unwrap();
            if let Some(inner) = cache.get(class_name) {
                if let Some(v) = inner.get(method) {
                    return v.clone();
                }
            }
        }
        let found = class_find_method(&self.class, class_name, method);
        self.method_cache
            .lock()
            .unwrap()
            .entry(class_name.to_string())
            .or_default()
            .insert(method.to_string(), found.clone());
        found
    }

    /// 返回生命周期钩子（初始化）与头部中间件词条。
    pub fn lifecycle_func(&self, name: &str) -> Option<Arc<BuildDic>> {
        for e in self
            .dic_funcs
            .get("函数")
            .map(|v| v.as_slice())
            .unwrap_or(&[])
        {
            if e.trigger == name {
                return Some(e.clone());
            }
        }
        None
    }

    /// 返回同名的全部生命周期词条（按并入顺序）：引入库的各入口会把
    /// `[f]初始化` 并进同一词库，这些初始化要一起执行。
    pub fn lifecycle_entries(&self, name: &str) -> Vec<Arc<BuildDic>> {
        self.dic_funcs
            .get("函数")
            .map(|v| v.iter().filter(|e| e.trigger == name).cloned().collect())
            .unwrap_or_default()
    }

    /// 库初始化词条（按并入顺序）：(库名, 词条, 是否头部代码)。
    pub fn lib_init_entries(&self) -> Vec<(String, Arc<BuildDic>, bool)> {
        let mut out = Vec::new();
        for e in self
            .dic_funcs
            .get("函数")
            .map(|v| v.as_slice())
            .unwrap_or(&[])
        {
            let Some(rest) = e.trigger.strip_prefix(LIB_INIT_PREFIX) else {
                continue;
            };
            match rest.strip_suffix(LIB_INIT_MIDDLEWARE_SUFFIX) {
                Some(name) => out.push((name.to_string(), e.clone(), true)),
                None => out.push((rest.to_string(), e.clone(), false)),
            }
        }
        out
    }

    /// 本词库引入 / 带入的库名（去重）：来自词条 owner、子包 source_lib 与库初始化词条。
    pub fn lib_names(&self) -> Vec<String> {
        let mut set: HashSet<String> = HashSet::new();
        let mut collect = |list: &Vec<Arc<BuildDic>>| {
            for e in list {
                if let Some(o) = &e.owner {
                    set.insert(o.to_string());
                }
                if let Some(s) = &e.source_lib {
                    set.insert(s.to_string());
                }
            }
        };
        for list in self.dic_funcs.values() {
            collect(list);
        }
        for class in self.class.values() {
            for list in class.dic_funcs.values() {
                collect(list);
            }
        }
        for (name, _, _) in self.lib_init_entries() {
            set.insert(name);
        }
        let mut out: Vec<String> = set.into_iter().collect();
        out.sort();
        out
    }

    /// 触发词匹配索引（惰性缓存，命中后无锁）。
    pub fn get_trigger_index(&self) -> Arc<TriggerIndex> {
        self.trigger_index
            .get_or_init(|| Arc::new(build_trigger_index(&self.dic)))
            .clone()
    }

    /// 是否存在类（无类时运行期跳过 class 表写入）。
    pub fn has_classes(&self) -> bool {
        self.has_classes.load(Ordering::Relaxed)
    }

    /// 类表发生变化后同步标记（类注册 / 引入库）。
    pub fn refresh_has_classes(&self) {
        self.has_classes
            .store(!self.class.is_empty(), Ordering::Relaxed);
    }

    /// 类名 -> 类变量表（惰性缓存，命中后无锁）。
    pub fn class_values(&self) -> Arc<HashMap<String, Arc<Val>>> {
        self.class_values
            .get_or_init(|| {
                let mut m = HashMap::new();
                for (name, c) in self.class.iter() {
                    m.insert(name.clone(), c.local_value.clone());
                }
                Arc::new(m)
            })
            .clone()
    }

    /// 解析类标识（类名字符串或类实例）为类数据。
    pub fn resolve_class_data(&self, class: &Value) -> Option<Arc<DicClass>> {
        match class {
            Value::Str(name) if !name.is_empty() => self.class.get(name).cloned(),
            Value::Class(c) => Some(c.clone()),
            _ => None,
        }
    }

    /// 注入编译期资源变量（//@资源）。
    pub fn apply_resources(&self, val: &Arc<Val>) {
        for (name, content) in &self.resources {
            if self.once_resources.contains(name) {
                val.set_once(name, content.clone());
            } else {
                val.set(name, content.clone());
            }
        }
    }

    /// 还原装饰器收集的函数指针列表：按所属库与函数名找回词条，写成 `Value::Func` 列表。
    ///
    /// 必须在 `[f]初始化` 之后调用：初始化里的 `.f:[]` / `f:[]` 会先占位，再由这里填入真实指针。
    /// 带所属库的收集结果写入该库的模块作用域（对应库内 `.f` 变量），不依赖调用方根变量遮蔽关系；
    /// 同时按变量名合并写一份到实例根，兼容直接引用 `%f%` 的写法。
    pub fn apply_deco_vars(&self, val: &Arc<Val>) {
        if self.deco_vars.is_empty() {
            return;
        }
        let mut root_vars: Vec<(String, Vec<Value>)> = Vec::new();
        for (owner, name, funcs) in &self.deco_vars {
            let mut items = Vec::with_capacity(funcs.len());
            for f in funcs {
                if let Some(entry) = self.find_callable_in(f, owner.as_deref()) {
                    items.push(Value::Func(FuncBox::from_entry(&entry)));
                }
            }
            if let Some(lib) = owner {
                let module = crate::runtime::dict::runner::lib_module(lib);
                let merged = merge_pointer_items(module.get_raw(name), items.clone());
                module.set(name, merged);
            }
            match root_vars.iter_mut().find(|(n, _)| n == name) {
                Some((_, list)) => list.extend(items),
                None => root_vars.push((name.clone(), items)),
            }
        }
        for (name, items) in root_vars {
            let merged = merge_pointer_items(val.get_raw(&name), items);
            val.set(&name, merged);
        }
    }

    /// 按所属库过滤后按函数名找可调用词条；所属库未命中时退回全局查找。
    pub(super) fn find_callable_in(&self, name: &str, owner: Option<&str>) -> Option<Arc<BuildDic>> {
        if let Some(lib) = owner {
            let mut suffix = None;
            for cat in ["函数", "公开函数"] {
                let Some(list) = self.dic_funcs.get(cat) else {
                    continue;
                };
                for e in list.iter() {
                    if e.owner.as_deref() != Some(lib) && e.source_lib.as_deref() != Some(lib) {
                        continue;
                    }
                    if e.trigger == name {
                        return Some(e.clone());
                    }
                    if suffix.is_none() && e.trigger.ends_with(&format!(".{name}")) {
                        suffix = Some(e.clone());
                    }
                }
            }
            if let Some(e) = suffix {
                return Some(e);
            }
        }
        self.find_callable(name)
    }

    /// 按函数名找可调用词条（精确名优先，其次匹配合并后的 `别名.名`）。
    pub(super) fn find_callable(&self, name: &str) -> Option<Arc<BuildDic>> {
        let mut suffix = None;
        for cat in ["函数", "公开函数"] {
            let Some(list) = self.dic_funcs.get(cat) else {
                continue;
            };
            for e in list.iter() {
                if e.trigger == name {
                    return Some(e.clone());
                }
                if suffix.is_none() && e.trigger.ends_with(&format!(".{name}")) {
                    suffix = Some(e.clone());
                }
            }
        }
        suffix
    }
}

/// 把装饰器收集的函数指针追加进已有变量值：保留初始化的非指针内容，替换上一次还原的指针项，
/// 使重复执行保持幂等（等价于 `.f+:%f%` 的自动追加效果）。
pub(super) fn merge_pointer_items(existing: Option<Value>, items: Vec<Value>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut keep = |v: &Value| {
        if !matches!(v, Value::Func(_)) {
            out.push(v.clone());
        }
    };
    match existing {
        Some(Value::List(prev)) => {
            for v in prev.iter() {
                keep(&v);
            }
        }
        Some(Value::Str(s)) => {
            let t = s.trim();
            if !t.is_empty() && t != "[]" {
                if let Some(Value::List(prev)) = crate::runtime::core::value::convert::is_json_result(t) {
                    for v in prev.iter() {
                        keep(&v);
                    }
                }
            }
        }
        _ => {}
    }
    out.extend(items);
    Value::list(out)
}

pub fn is_reserved_trigger(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER
}

/// 「并入」时仍需保留的词条名：生命周期钩子（初始化 / 头部中间件）与库初始化词条 （库初始化::<库名>，由 [crate::runtime::dict::imports::transform_lib_entry] 改名）。
pub fn is_merge_reserved(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER || t.starts_with(LIB_INIT_PREFIX)
}

/// 解析属性正文：读:/写: 两段缩进块，存正文与源码行号。
pub(super) fn parse_prop_accessor(text: &[String], lines: &[i64]) -> crate::runtime::core::value::PropAccessor {
    use crate::runtime::core::value::PropAccessor;
    let mut acc = PropAccessor::default();
    let mut mode = 0u8;
    for (i, line) in text.iter().enumerate() {
        let t = line.trim();
        let (head, rest) = match t.find(':') {
            Some(p) => (t[..p].trim(), t[p + 1..].trim()),
            None => (t, ""),
        };
        if head == "读" || head == "读块" {
            mode = 1;
            if !rest.is_empty() {
                acc.read.get_or_insert_with(Vec::new).push(rest.to_string());
            }
            continue;
        }
        if head == "写" || head == "写块" {
            mode = 2;
            if !rest.is_empty() {
                acc.write
                    .get_or_insert_with(Vec::new)
                    .push(rest.to_string());
                acc.write_lines.push(lines.get(i).copied().unwrap_or(0));
            }
            continue;
        }
        if t.is_empty() {
            continue;
        }
        match mode {
            1 => acc.read.get_or_insert_with(Vec::new).push(t.to_string()),
            2 => {
                acc.write.get_or_insert_with(Vec::new).push(t.to_string());
                acc.write_lines.push(lines.get(i).copied().unwrap_or(0));
            }
            _ => {}
        }
    }
    acc
}

/// 判断触发词是否为纯文本（不含正则元字符）。
pub fn is_plain_trigger(t: &str) -> bool {
    !t.bytes().any(|b| {
        matches!(
            b,
            b'.' | b'*'
                | b'+'
                | b'?'
                | b'('
                | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'|'
                | b'^'
                | b'$'
                | b'\\'
        )
    })
}

pub(super) fn build_trigger_index(list: &[Arc<BuildDic>]) -> TriggerIndex {
    let mut idx = TriggerIndex {
        plain: HashMap::new(),
        regex: Vec::new(),
    };
    for (i, item) in list.iter().enumerate() {
        if item.trigger == HEADER_TRIGGER {
            continue;
        }
        if is_plain_trigger(&item.trigger) {
            idx.plain.entry(item.trigger.clone()).or_default().push(i);
        } else {
            idx.regex.push(i);
        }
    }
    idx
}

pub struct SysState {
    pub stop: AtomicBool,
    pub halted: AtomicBool,
    pub in_try: AtomicBool,
    pub no_func: AtomicBool,
    /// `返回 <字节值>` 暂存的原始字节；函数调用方据此原样返回字节而不是文本。
    pub ret_bytes: Mutex<Option<Arc<Vec<u8>>>>,
    /// 最近一行表达式输出的原始字节及其文本渲染；函数自然结束且输出只有这一行时按字节返回。
    pub last_out_bytes: Mutex<Option<(String, Arc<Vec<u8>>)>>,
    /// 最近一行表达式输出的结构化值（对象 / 列表 / 类实例）及其文本渲染；
    /// 函数输出只有这一行时按原值返回，避免跨函数退化成 JSON 文本。
    pub last_out_value: Mutex<Option<(String, Value)>>,
    /// `$?函数$` 传播的失败结果：当前函数提前返回该结果值。
    pub ret_result: Mutex<Option<Arc<crate::runtime::core::value::ResultValue>>>,
    /// 取消令牌；多个执行上下文可共享同一个令牌（异步 #: 会克隆）。
    pub cancel: Arc<AtomicBool>,
}

impl SysState {
    pub fn new() -> Arc<SysState> {
        Arc::new(SysState {
            stop: AtomicBool::new(false),
            halted: AtomicBool::new(false),
            in_try: AtomicBool::new(false),
            no_func: AtomicBool::new(false),
            ret_bytes: Mutex::new(None),
            last_out_bytes: Mutex::new(None),
            last_out_value: Mutex::new(None),
            ret_result: Mutex::new(None),
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 登记 `返回` 的原始字节（仅字节值；其他值仍按文本返回）。
    pub fn set_ret_bytes(&self, bytes: Arc<Vec<u8>>) {
        *self.ret_bytes.lock().unwrap() = Some(bytes);
    }

    /// 取走 `返回` 暂存的原始字节。
    pub fn take_ret_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.ret_bytes.lock().unwrap().take()
    }

    /// 登记一行表达式输出的字节值与其文本渲染。
    pub fn set_last_out_bytes(&self, rendered: String, bytes: Arc<Vec<u8>>) {
        *self.last_out_bytes.lock().unwrap() = Some((rendered, bytes));
    }

    /// 取走最近一行表达式输出的字节值与其文本渲染。
    pub fn take_last_out_bytes(&self) -> Option<(String, Arc<Vec<u8>>)> {
        self.last_out_bytes.lock().unwrap().take()
    }

    /// 登记一行表达式输出的结构化值与其文本渲染。
    pub fn set_last_out_value(&self, rendered: String, value: Value) {
        *self.last_out_value.lock().unwrap() = Some((rendered, value));
    }

    /// 取走最近一行表达式输出的结构化值与其文本渲染。
    pub fn take_last_out_value(&self) -> Option<(String, Value)> {
        self.last_out_value.lock().unwrap().take()
    }

    /// 读取最近一行表达式输出的结构化值（不取走），供返回类型校验使用。
    pub fn peek_last_out_value(&self) -> Option<(String, Value)> {
        self.last_out_value
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 登记 `$?函数$` 传播的失败结果。
    pub fn set_ret_result(&self, value: Arc<crate::runtime::core::value::ResultValue>) {
        *self
            .ret_result
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(value);
    }

    /// 取走 `$?函数$` 传播的失败结果。
    pub fn take_ret_result(&self) -> Option<Arc<crate::runtime::core::value::ResultValue>> {
        self.ret_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// 是否已有传播中的失败结果（不取走）。
    pub fn has_ret_result(&self) -> bool {
        self.ret_result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// 复位以便复用（仅由函数帧池在确认无外部引用时调用）。
    pub fn reset_for_reuse(&mut self) {
        self.stop.store(false, Ordering::Relaxed);
        self.halted.store(false, Ordering::Relaxed);
        self.in_try.store(false, Ordering::Relaxed);
        self.no_func.store(false, Ordering::Relaxed);
        *self.ret_bytes.lock().unwrap() = None;
        *self.last_out_bytes.lock().unwrap() = None;
        *self.last_out_value.lock().unwrap() = None;
        *self.ret_result.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // 取消令牌可能被异步子任务共享，必须换新而不是原地清零，否则会抹掉子任务收到的取消信号。
        self.cancel = Arc::new(AtomicBool::new(false));
    }
}

pub struct SingleValue {
    pub(super) inner: Mutex<String>,
}

impl Default for SingleValue {
    fn default() -> Self {
        Self::new()
    }
}

impl SingleValue {
    pub fn new() -> SingleValue {
        SingleValue {
            inner: Mutex::new(String::new()),
        }
    }
    pub fn arc() -> Arc<SingleValue> {
        Arc::new(SingleValue::new())
    }
    pub fn clear(&self) {
        self.inner.lock().unwrap().clear();
    }
    pub fn add(&self, s: &str) {
        self.inner.lock().unwrap().push_str(s);
    }
    pub fn get(&self) -> String {
        self.inner.lock().unwrap().clone()
    }

    /// 复位以便复用（仅由函数帧池在确认无外部引用时调用）；超大缓冲不保留。
    pub fn reset_for_reuse(&self) {
        let mut s = self.inner.lock().unwrap();
        s.clear();
        if s.capacity() > 64 * 1024 {
            s.shrink_to(256);
        }
    }
}

pub struct ExecCtx {
    pub dic: Arc<BuildValue>,
    pub val: DicVal,
    pub sys: Arc<SysState>,
    pub output: Arc<SingleValue>,
    pub trigger: bool,
    pub cur_line: AtomicI64,
    pub owner: Option<Arc<str>>,
    pub caller_p: Option<Arc<Val>>,
}

impl ExecCtx {
    /// 新建一个词库执行实例。
    pub fn new(dic: Arc<BuildValue>) -> ExecCtx {
        ExecCtx {
            dic,
            val: DicVal::new(),
            sys: SysState::new(),
            output: SingleValue::arc(),
            trigger: true,
            cur_line: AtomicI64::new(0),
            owner: None,
            caller_p: None,
        }
    }

    pub fn line(&self) -> i64 {
        self.cur_line.load(Ordering::Relaxed)
    }

    pub fn set_line(&self, line: i64) {
        self.cur_line.store(line, Ordering::Relaxed);
    }

    pub fn stop(&self) -> bool {
        self.sys.stop.load(Ordering::Relaxed) || self.sys.cancel.load(Ordering::Relaxed)
    }

    /// 是否已被外部取消（超时放弃等待）。用于避免把不完整的初始化快照写入缓存。
    pub fn cancelled(&self) -> bool {
        self.sys.cancel.load(Ordering::Relaxed)
    }

    pub fn set_stop(&self, v: bool) {
        self.sys.stop.store(v, Ordering::Relaxed);
    }

    pub fn halted(&self) -> bool {
        self.sys.halted.load(Ordering::Relaxed)
    }

    pub fn in_try(&self) -> bool {
        self.sys.in_try.load(Ordering::Relaxed)
    }

    /// 新建与之共享作用域基座的子执行实例（独立 Sys/Output/局部表）。
    pub fn child_with_val(&self, val: Arc<Val>) -> ExecCtx {
        if val.parent().is_none() {
            val.set_parent(Some(self.val.root()));
        }
        ExecCtx {
            dic: self.dic.clone(),
            val: DicVal { scope: val },
            sys: SysState::new(),
            output: SingleValue::arc(),
            trigger: false,
            cur_line: AtomicI64::new(0),
            owner: self.owner.clone(),
            caller_p: None,
        }
    }

    /// 同 [ExecCtx::child_with_val]，但把 owner 显式设为传入值。
    pub fn child_owned(&self, val: Arc<Val>, trigger: bool, owner: Option<Arc<str>>) -> ExecCtx {
        if val.parent().is_none() {
            val.set_parent(Some(self.val.root()));
        }
        ExecCtx {
            dic: self.dic.clone(),
            val: DicVal { scope: val },
            sys: SysState::new(),
            output: SingleValue::arc(),
            trigger,
            cur_line: AtomicI64::new(0),
            owner,
            caller_p: None,
        }
    }
}
