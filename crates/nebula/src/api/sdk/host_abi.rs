use super::*;
use std::os::raw::c_void;
use std::sync::atomic::AtomicUsize;

// ---------------------------------------------------------------------------
// v10/v11: host session（不透明句柄 + 对象方法注入 + 词库运行）
//
// 这些符号只做加法：v9 导出不变。外部宿主（如 Java FFM / C / Rust）通过本会话
// 注册 `世界` 这类对象方法（回调 + user 指针），这是只注入全局函数的
// NebulaInjectFunc 做不到的。
//
// 会话隔离：每个 HostSession 自己持有注入类表（解析期）与运行期实例表，不写进程级
// INJECTED_CLASSES（全局表只保留内置注入类与旧 register_injected_class 的兼容注册）。
// Compile/Load/Reload 通过线程局部作用域（with_scoped_classes）安装本会话的类表；
// Run/Dispatch/CallFunc 通过线程局部宿主变量（with_host_vars）安装本会话的实例表，
// 退出（含 panic）自动恢复。因此多个会话可以在不同线程并发注册同名类而互不干扰；
// 同一句柄仍需宿主串行调用（句柄表无内部锁），回调期间不持 FuncTable 锁，允许重入
// 只读 / 运行类 API，修改会话的 API 在回调期间会被拒绝（见 in_callback）。
// ---------------------------------------------------------------------------

/// 宿主方法回调会写入的 UTF-8 结果缓冲上限缺省值（`outCap`）。
pub(super) const HOST_OUT_CAP: usize = 64 * 1024;

pub(super) const HOST_OUT_CAP_MIN: usize = 1024;

pub(super) const HOST_OUT_CAP_MAX: usize = 16 * 1024 * 1024;

/// 回调显式返回的溢出状态（等价于 `NEBULA_HOST_CB_OVERFLOW`）。
pub(super) const HOST_CB_OVERFLOW: c_longlong = -2;

/// 宿主方法回调：把 UTF-8 结果写进 `out`（容量 `cap`，含结尾 NUL），返回结果字节数。
///
/// 返回值协议（与 `snprintf` 一致，便于引擎判断溢出）：
/// - `0..cap`：实际写入的字节数（不含 NUL）；
/// - `>= cap`：结果被截断，返回完整结果所需字节数 —— 引擎会把它当作显式溢出错误，
///   不再静默截断；
/// - `-1`（`NEBULA_HOST_CB_FAIL`）：失败，沿用旧语义，语言侧得到空串；
/// - `-2`（`NEBULA_HOST_CB_OVERFLOW`）：显式溢出（所需长度未知）。
pub type NebulaHostMethodCallback = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *mut c_char,
    c_longlong,
) -> c_longlong;

/// 从 `cfg_json` 读回调缓冲大小：`{"outCap": 1048576}`。
/// 缺省 64 KiB，夹在 [1 KiB, 16 MiB]；坏 JSON 按缺省处理（不报错，保持 Create 简单）。
pub(super) fn host_out_cap(cfg: &str) -> usize {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(cfg) else {
        return HOST_OUT_CAP;
    };
    let raw = v
        .get("outCap")
        .and_then(|x| x.as_u64())
        .unwrap_or(HOST_OUT_CAP as u64);
    (raw as usize).clamp(HOST_OUT_CAP_MIN, HOST_OUT_CAP_MAX)
}

#[derive(Clone)]
pub(super) struct HostPlugin {
    pub(super) path: String,
    pub(super) dic: Arc<NebulaDic>,
}

pub(super) struct HostSession {
    /// 本会话自己的注入类方法表（解析期用）；以 `Arc` 共享给编译作用域，免去每次编译的深拷贝。
    /// 与进程级 `INJECTED_CLASSES`（内置类 + 旧全局注册）合并时本会话同名类优先。
    pub(super) classes: Arc<HashMap<String, HashMap<String, crate::runtime::core::model::NasFunc>>>,
    /// 运行期实例：类名 → `Value::Class(DicClass)`，只在 `Run` 的作用域里生效。
    pub(super) runtime: HashMap<String, crate::runtime::core::value::Value>,
    /// `runtime` 的不可变快照。注册/注销会让它失效，`Run` 命中时直接复用，
    /// 避免每次事件都克隆一张表。
    pub(super) runtime_arc: Option<Arc<HashMap<String, crate::runtime::core::value::Value>>>,
    /// 插件注册表：id → 已编译词库。目录扫描留在宿主侧（它才知道沙箱与布局），
    /// 引擎只负责「按 id 装载/卸载/运行」。
    pub(super) plugins: HashMap<String, HostPlugin>,
    /// 插件注册表的代次：每次装载/卸载/重载 +1。宿主用它判断「要不要重新订阅事件」，
    /// 不要去猜文件时间戳。
    pub(super) epoch: i64,
    /// 主词库（`NebulaHostCompile` 的产物），与插件表分开，便于宿主先跑探针再做装载。
    pub(super) dic: Option<Arc<NebulaDic>>,
    /// 回调结果缓冲字节数；创建会话时由 `cfg_json.outCap` 决定。
    pub(super) out_cap: usize,
    /// 宿主方法的函数值句柄表（与会话共享，见 [`FuncTable`]）。
    pub(super) funcs: FuncTable,
    /// 每个宿主方法声明的函数位次（键是「类名, 方法名」，值是逐位次标记）。
    pub(super) arg_kinds: HashMap<(String, String), Vec<bool>>,
    /// 宿主对象类的签名表：构建「每实例一张方法表」时要用。
    pub(super) specs: ClassSpecs,
    /// 每个宿主方法声明的能力代码（键是「类名, 方法名」）。仅元数据，供宿主 / 沙箱策略放行。
    pub(super) method_caps: HashMap<(String, String), Vec<String>>,
    /// 正在执行的宿主回调深度（>0 时拒绝会修改会话的 API 重入，避免死锁与别名）。
    pub(super) in_callback: Arc<AtomicUsize>,
}

/// 宿主方法的函数值句柄表。
///
/// `host_closure` 的闭包类型是 `Arc<dyn Fn + Send + Sync>`，闭包里拿不到
/// `&mut HostSession`，所以句柄表必须独立共享。只在「把实参里的函数存表」这一瞬间
/// 加锁，回调期间不持锁——宿主在回调里再次调用引擎时不会死锁。
#[derive(Clone, Default)]
pub(super) struct FuncTable {
    pub(super) entries: Arc<Mutex<HashMap<u64, crate::runtime::core::value::Value>>>,
    pub(super) next: Arc<AtomicU64>,
}

impl FuncTable {
    /// 存一个函数值，返回句柄（从 1 开始；0 保留为「无效」）。
    pub(super) fn store(&self, value: crate::runtime::core::value::Value) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut map) = self.entries.lock() {
            map.insert(id, value);
        }
        id
    }

    /// 取一个函数值；句柄无效时返回 `None`。
    pub(super) fn get(&self, id: u64) -> Option<crate::runtime::core::value::Value> {
        self.entries.lock().ok().and_then(|map| map.get(&id).cloned())
    }
}

/// 一个宿主方法的签名：回调 + 位次声明。
///
/// 注册时留一份，宿主方法返回 `\u{1}nebula-obj:<类>:<实例>` 时就靠它把同一个回调
/// 绑到具体实例上，生成一张**独立的方法表**（每个实例各一张）。
#[derive(Clone)]
pub(super) struct MethodSpec {
    pub(super) cb: NebulaHostMethodCallback,
    pub(super) user: usize,
    pub(super) kinds: Vec<bool>,
}

/// 宿主对象类的签名表（类名 → 方法名 → 签名）。
///
/// 与 [`FuncTable`] 同理：`host_closure` 的闭包拿不到 `&mut HostSession`，构建实例时
/// 需要读签名，所以独立共享。只在构建实例那一瞬间加锁，回调期间不持锁。
#[derive(Clone, Default)]
pub(super) struct ClassSpecs {
    pub(super) inner: Arc<Mutex<HashMap<String, HashMap<String, MethodSpec>>>>,
}

/// 宿主方法返回这个前缀时，引擎把它解释成一个**宿主对象**而不是文本。
///
/// 格式：`\u{1}nebula-obj:<类名>:<实例ID>`。`\u{1}` 在词库源文本里无法出现，
/// 所以插件不可能靠字面量伪造一个对象。
pub(super) const OBJ_HANDLE_PREFIX: &str = "\u{1}nebula-obj:";

impl HostSession {
    /// 把类的方法表同时装成运行期实例，供 `$类.方法$` 解析。
    /// 不写全局变量：两个会话注册同名类时，各查各的。
    pub(super) fn publish_class(&mut self, class: &str) {
        let methods = self.classes.get(class).cloned().unwrap_or_default();
        let local_value = crate::runtime::core::value::Val::arc();
        local_value.set_class_name(Some(class.to_string()));
        let instance = Arc::new(crate::runtime::core::model::DicClass {
            local_value,
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: Arc::new(methods),
        });
        self.runtime
            .insert(class.to_string(), crate::runtime::core::value::Value::Class(instance));
        self.runtime_arc = None;
    }

    /// 从会话类表与运行期实例表移除一个类。
    pub(super) fn drop_class(&mut self, class: &str) {
        Arc::make_mut(&mut self.classes).remove(class);
        self.runtime.remove(class);
        self.runtime_arc = None;
    }

    /// 运行期表的快照；没有变更时复用同一个 Arc（`Run` 不克隆表）。
    pub(super) fn runtime_snapshot(&mut self) -> Arc<HashMap<String, crate::runtime::core::value::Value>> {
        if let Some(arc) = &self.runtime_arc {
            return arc.clone();
        }
        let arc = Arc::new(self.runtime.clone());
        self.runtime_arc = Some(arc.clone());
        arc
    }
}

pub(super) fn host_session<'a>(h: *mut c_void) -> Option<&'a mut HostSession> {
    if h.is_null() {
        return None;
    }
    Some(unsafe { &mut *(h as *mut HostSession) })
}

/// 取会话用于「会修改会话状态」的 API：宿主回调执行期间（in_callback > 0）拒绝重入，
/// 避免回调里改类表 / 插件表 / 销毁句柄造成别名或 UAF。
pub(super) fn host_session_exclusive<'a>(h: *mut c_void) -> Option<&'a mut HostSession> {
    if h.is_null() {
        return None;
    }
    let p = h as *mut HostSession;
    if unsafe { (*p).in_callback.load(Ordering::SeqCst) } > 0 {
        return None;
    }
    Some(unsafe { &mut *p })
}

/// 宿主回调的原始回复（区分正常文本、显式溢出与失败）。
pub(super) enum HostReply {
    Text(String),
    /// 回调返回的所需长度超出 `outCap`（`needed` = 回调返回的完整长度；`-2` 时为 None）。
    Overflow { needed: Option<usize> },
    /// 回调返回 -1（兼容旧语义：语言侧结果为空串）。
    Failed,
}

/// 调一次宿主回调并解释其返回协议；失败 / 溢出分开报告。
pub(super) fn invoke_host(
    cb: NebulaHostMethodCallback,
    user: usize,
    cargs: &CStr,
    out_cap: usize,
) -> HostReply {
    CALLBACK_BUF.with(|cell| {
        if let Ok(mut buf) = cell.try_borrow_mut() {
            if buf.len() < out_cap {
                buf.resize(out_cap, 0);
            }
            let written = unsafe {
                cb(
                    user as *mut c_void,
                    cargs.as_ptr(),
                    buf.as_mut_ptr() as *mut c_char,
                    out_cap as c_longlong,
                )
            };
            return take_reply(&buf, written, out_cap);
        }
        // 重入：外层还借着缓冲，本次退回临时分配。
        let mut buf = vec![0u8; out_cap];
        let written = unsafe {
            cb(
                user as *mut c_void,
                cargs.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                out_cap as c_longlong,
            )
        };
        take_reply(&buf, written, out_cap)
    })
}

/// 解释回调返回值：`>= outCap` 或 `-2` 视为溢出，`-1` 视为失败，其余为文本。
pub(super) fn take_reply(buf: &[u8], written: c_longlong, out_cap: usize) -> HostReply {
    if written == HOST_CB_OVERFLOW {
        return HostReply::Overflow { needed: None };
    }
    if written < 0 {
        return HostReply::Failed;
    }
    let n = written as usize;
    if n >= out_cap {
        return HostReply::Overflow { needed: Some(n) };
    }
    if n == 0 {
        return HostReply::Text(String::new());
    }
    HostReply::Text(String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// 溢出错误文本（宿主回调结果超出 outCap 时交给语言层的显式错误）。
fn overflow_text(out_cap: usize, needed: Option<usize>) -> String {
    match needed {
        Some(n) => format!(
            "宿主回调结果超出缓冲上限（outCap={out_cap}，需要 {n} 字节）：请缩小结果或改用后续的引用/二次取数接口"
        ),
        None => format!(
            "宿主回调结果超出缓冲上限（outCap={out_cap}，宿主返回溢出状态 -2）：请缩小结果或改用后续的引用/二次取数接口"
        ),
    }
}

/// 函数值在 `args_json` 里的表示前缀：后面跟十进制句柄。
///
/// 用 `\u{1}` 开头是因为它不可能出现在正常的词库文本里，宿主一眼就能区分
/// 「这是句柄」还是「这是一段文本」。
pub(super) const FUNC_HANDLE_PREFIX: &str = "\u{1}nebula-func:";

#[allow(clippy::too_many_arguments)]
pub(super) fn host_closure(
    _name: String,
    cb: NebulaHostMethodCallback,
    user: usize,
    out_cap: usize,
    kinds: Vec<bool>,
    funcs: FuncTable,
    specs: ClassSpecs,
    in_callback: Arc<AtomicUsize>,
    instance: Option<String>,
) -> crate::runtime::core::model::NasFunc {
    Arc::new(move |d: &mut crate::runtime::core::inputs::DicInputs| {
        let mut args: Vec<String> = Vec::with_capacity(d.inputs.len() + 1);
        // 对象方法：实例 ID 永远排在实参最前面。词条侧看到的位次不变，
        // 因为宿主回调是「实例 + 原实参」一起收，Java 侧按 [0] 取实例。
        if let Some(id) = instance.as_deref() {
            args.push(id.to_string());
        }
        args.extend(
            d
            .inputs
            .list
            .iter()
            .skip(1)
            .enumerate()
            .map(|(index, value)| {
                // 只有注册时声明为「函数」的位次才转句柄，其余继续按文本拍平。
                if kinds.get(index).copied().unwrap_or(false) {
                    if let crate::runtime::core::value::Value::Func(_) = value {
                        return format!("{FUNC_HANDLE_PREFIX}{}", funcs.store(value.clone()));
                    }
                }
                crate::runtime::core::value::convert::any_to_string(value)
            }),
        );
        let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "[]".to_string());
        let cargs = CString::new(args_json).unwrap_or_default();
        // 回调期间标深度：只读 / 运行类 API 允许重入，修改会话的 API 会被拒绝。
        in_callback.fetch_add(1, Ordering::SeqCst);
        let reply = invoke_host(cb, user, cargs.as_c_str(), out_cap);
        in_callback.fetch_sub(1, Ordering::SeqCst);
        let out = match reply {
            HostReply::Text(s) => s,
            // 旧语义：回调返回 -1 视为失败，语言侧得到空串。
            HostReply::Failed => String::new(),
            HostReply::Overflow { needed } => {
                return Err(crate::EngineError::new(overflow_text(out_cap, needed)));
            }
        };
        // 宿主可以「返回一个对象」：约定前缀 + 类名 + 实例 ID。
        // 我们在这里就地换成一个带独立方法表的 `Value::Class`，词条侧拿到的
        // 就是一个普通对象，`$怪.设 血量 20$` 与内建对象写法完全一致。
        if let Some(rest) = out.strip_prefix(OBJ_HANDLE_PREFIX) {
            if let Some((class, id)) = rest.rsplit_once(':') {
                if let Some(value) = host_object(class, id, &specs, &funcs, out_cap, &in_callback) {
                    return Ok(value);
                }
            }
        }
        Ok(crate::runtime::core::value::Value::Str(out))
    })
}

/// 用某个类的签名表构造一个**宿主对象实例**（每个实例一张方法表）。
///
/// 方法体仍然是同一条宿主回调，只是把实例 ID 预置在实参最前面；对象自身不存字段，
/// 状态由宿主按 ID 保管——这样宿主 GC 与对象生命周期可以分开处理。
pub(super) fn host_object(
    class: &str,
    instance: &str,
    specs: &ClassSpecs,
    funcs: &FuncTable,
    out_cap: usize,
    in_callback: &Arc<AtomicUsize>,
) -> Option<crate::runtime::core::value::Value> {
    let methods = specs.inner.lock().ok()?.get(class)?.clone();
    if methods.is_empty() {
        return None;
    }
    let mut fn_map = HashMap::with_capacity(methods.len());
    for (name, spec) in methods {
        let bound = host_closure(
            name.clone(),
            spec.cb,
            spec.user,
            out_cap,
            spec.kinds,
            funcs.clone(),
            specs.clone(),
            in_callback.clone(),
            Some(instance.to_string()),
        );
        fn_map.insert(name, bound);
    }
    let local = crate::runtime::core::value::Val::arc();
    local.set_class_name(Some(class.to_string()));
    Some(crate::runtime::core::value::Value::Class(Arc::new(crate::runtime::core::model::DicClass {
        local_value: local,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(fn_map),
    })))
}

/// 创建宿主会话。`cfg_json` 支持 `{"outCap": <字节>}`（回调结果缓冲，
/// 缺省 64 KiB，夹在 [1 KiB, 16 MiB]）；其余字段保留给后续阶段。
#[no_mangle]
pub extern "C" fn NebulaHostCreate(cfg_json: *const c_char) -> *mut c_void {
    crate::init();
    let cfg = unsafe { cstr(cfg_json) };
    let s = Box::new(HostSession {
        classes: Arc::new(HashMap::new()),
        runtime: HashMap::new(),
        runtime_arc: None,
        plugins: HashMap::new(),
        epoch: 0,
        dic: None,
        out_cap: host_out_cap(&cfg),
        funcs: FuncTable::default(),
        arg_kinds: HashMap::new(),
        specs: ClassSpecs::default(),
        method_caps: HashMap::new(),
        in_callback: Arc::new(AtomicUsize::new(0)),
    });
    Box::into_raw(s) as *mut c_void
}

/// 释放句柄。会话的类只存在于句柄内部（解析期表 + 运行期实例），
/// 不写任何全局表，所以这里不需要“回收全局状态”，drop 就够。
/// 回调执行期间调用会被忽略（避免释放正在使用的会话）。
#[no_mangle]
pub extern "C" fn NebulaHostDestroy(h: *mut c_void) {
    if h.is_null() {
        return;
    }
    let p = h as *mut HostSession;
    if unsafe { (*p).in_callback.load(Ordering::SeqCst) } > 0 {
        return;
    }
    unsafe { drop(Box::from_raw(p)) };
}

/// 在宿主会话上注册（或覆盖）一个注入对象方法。
/// 返回 1 成功；-1 表示句柄无效 / 名称为空 / 回调为空 / 处于回调重入期间。
#[no_mangle]
pub extern "C" fn NebulaHostRegisterMethod(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
    cb: Option<NebulaHostMethodCallback>,
    user: *mut c_void,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else { return -1 };
    let Some(cb) = cb else { return -1 };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if class.is_empty() || name.is_empty() {
        return -1;
    }
    // 先取出闭包要带走的三个值，避免在 `classes` 的可变借用期间再读 session。
    let kinds = session
        .arg_kinds
        .get(&(class.clone(), name.clone()))
        .cloned()
        .unwrap_or_default();
    let funcs = session.funcs.clone();
    let specs = session.specs.clone();
    let out_cap = session.out_cap;
    let in_callback = session.in_callback.clone();
    // 留一份签名：宿主方法返回对象时，用它把同一个回调绑到具体实例上。
    if let Ok(mut table) = specs.inner.lock() {
        table.entry(class.clone()).or_default().insert(
            name.clone(),
            MethodSpec {
                cb,
                user: user as usize,
                kinds: kinds.clone(),
            },
        );
    }
    Arc::make_mut(&mut session.classes)
        .entry(class.clone())
        .or_default()
        .insert(
            name.clone(),
            host_closure(
                name,
                cb,
                user as usize,
                out_cap,
                kinds,
                funcs,
                specs,
                in_callback,
                None,
            ),
        );
    session.publish_class(&class);
    1
}

/// 注册宿主方法，并声明哪些实参位次是「词库函数」。
///
/// `kinds` 是逐字符标记串（`'1'` = 该位次是函数，`'0'` = 普通值），位次从 0 起、不含方法名。
/// 本符号目前只做**登记**：实参转句柄、宿主回点（`NebulaHostCallFunc`）在后续版本接入，
/// 参见 `HostSession.funcs`。没有声明位次时，行为与 `NebulaHostRegisterMethod` 完全一致。
#[no_mangle]
pub extern "C" fn NebulaHostRegisterMethodEx(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
    cb: Option<NebulaHostMethodCallback>,
    user: *mut c_void,
    kinds: *const c_char,
) -> c_int {
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    let flags: Vec<bool> = unsafe { cstr(kinds) }.chars().map(|c| c == '1').collect();
    {
        let Some(session) = host_session_exclusive(h) else {
            return -1;
        };
        session.arg_kinds.insert((class, name), flags);
    }
    // 先登记位次再注册：`NebulaHostRegisterMethod` 会从 `arg_kinds` 里取这份标记，
    // 交给 `host_closure` 决定哪些实参转句柄。
    NebulaHostRegisterMethod(h, class_name, method_name, cb, user)
}

/// 宿主回点一个函数值句柄。
///
/// 句柄来自 [`NebulaHostRegisterMethodEx`] 声明的函数位次：注册时引擎把实参里的
/// `Value::Func` 存表，把 `\u{1}nebula-func:<句柄>` 交给宿主；宿主在点击等时机用它回调。
///
/// `args_json` 是字符串数组。返回调用结果文本；句柄/词库无效、实参不是数组或调用失败时
/// 返回 `NULL`。输出由 `NebulaFreeString` 释放。
#[no_mangle]
pub extern "C" fn NebulaHostCallFunc(
    h: *mut c_void,
    handle: u64,
    args_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let Some(dic) = session.dic.clone() else {
        return std::ptr::null_mut();
    };
    let Some(crate::runtime::core::value::Value::Func(f)) = session.funcs.get(handle) else {
        return std::ptr::null_mut();
    };
    // 作用域与 `NebulaHostDispatch` 保持同一套：宿主变量走 `with_host_vars`，
    // 父帧开一个 call frame。`FuncBox.captured` 会自动还原定义时的局部变量，
    // 但模块 / 实例根沿父帧实时读取——所以这里不能省成空作用域。
    let host_vars = session.runtime_snapshot();
    let raw = unsafe { cstr(args_json) };
    let args: Vec<crate::runtime::core::value::Value> = serde_json::from_str::<Vec<String>>(&raw)
        .map(|list| list.into_iter().map(crate::runtime::core::value::Value::Str).collect())
        .unwrap_or_default();
    let scope = crate::runtime::core::value::DicVal::new();
    scope.scope.set_call_frame(true);
    let result = crate::runtime::core::value::with_host_vars(host_vars, || {
        crate::runtime::exec::interp::call_func_value(&dic.data, &scope, &f, args)
    });
    match result {
        Ok(value) => CString::new(crate::runtime::core::value::convert::any_to_string(&value))
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            eprintln!("[nebula] 宿主函数回调失败：{message}");
            std::ptr::null_mut()
        }
    }
}

/// 在**指定插件**的词库里回点一个函数值句柄（宿主 GUI 点击用）。
///
/// `id` 是 `NebulaHostLoadPlugin` 装载进来的插件名；`handle` 来自宿主方法收到的
/// `\u{1}nebula-func:<n>` 实参。作用域与 `NebulaHostDispatchPlugin` 同构：
/// 父帧开 call frame、宿主变量走 `with_host_vars`，`FuncBox.captured` 负责还原闭包局部量。
///
/// 插件或句柄无效返回 `NULL`；成功返回回调结果的文本（`NebulaFreeString` 释放）。
#[no_mangle]
pub extern "C" fn NebulaHostCallFuncPlugin(
    h: *mut c_void,
    id: *const c_char,
    handle: u64,
    args_json: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let id = unsafe { cstr(id) };
    let Some(plugin) = session.plugins.get(&id).cloned() else {
        return std::ptr::null_mut();
    };
    let Some(crate::runtime::core::value::Value::Func(f)) = session.funcs.get(handle) else {
        return std::ptr::null_mut();
    };
    let host_vars = session.runtime_snapshot();
    let raw = unsafe { cstr(args_json) };
    let args: Vec<crate::runtime::core::value::Value> = serde_json::from_str::<Vec<String>>(&raw)
        .map(|list| list.into_iter().map(crate::runtime::core::value::Value::Str).collect())
        .unwrap_or_default();
    let scope = crate::runtime::core::value::DicVal::new();
    scope.scope.set_call_frame(true);
    let result = crate::runtime::core::value::with_host_vars(host_vars, || {
        crate::runtime::exec::interp::call_func_value(&plugin.dic.data, &scope, &f, args)
    });
    match result {
        Ok(value) => CString::new(crate::runtime::core::value::convert::any_to_string(&value))
            .map(CString::into_raw)
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            eprintln!("[nebula] 插件 {} 的函数回调失败：{message}", id);
            std::ptr::null_mut()
        }
    }
}

/// 注销一个方法；类空了就整类回收（本会话类表 + 运行期实例表）。
/// 返回 1 成功，-1 表示句柄/名字无效、该方法不存在或处于回调重入期间。
#[no_mangle]
pub extern "C" fn NebulaHostUnregisterMethod(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else { return -1 };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if class.is_empty() || name.is_empty() {
        return -1;
    }

    let remaining = match Arc::make_mut(&mut session.classes).get_mut(&class) {
        Some(methods) => {
            if methods.remove(&name).is_none() {
                return -1;
            }
            methods.clone()
        }
        None => return -1,
    };

    if remaining.is_empty() {
        session.drop_class(&class);
    } else {
        session.publish_class(&class);
    }
    session.method_caps.remove(&(class, name));
    1
}

/// 为已注册的宿主方法声明所需能力（元数据，供宿主 / 沙箱策略放行判定）。
///
/// `caps_json` 是 JSON 字符串数组，元素为稳定能力代码（如 `["net.out","fs.read"]`，
/// 与内置目录 `CapUse.cap` 同一套词表）。返回 1 成功；-1 表示句柄无效 / 方法不存在 /
/// JSON 非法或处于回调重入期间。能力声明只是元数据，引擎不会代替宿主强制执行。
#[no_mangle]
pub extern "C" fn NebulaHostSetMethodCaps(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
    caps_json: *const c_char,
) -> c_int {
    let Some(session) = host_session_exclusive(h) else {
        return -1;
    };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if class.is_empty() || name.is_empty() {
        return -1;
    }
    if !session
        .classes
        .get(&class)
        .map(|methods| methods.contains_key(&name))
        .unwrap_or(false)
    {
        return -1;
    }
    let raw = unsafe { cstr(caps_json) };
    let parsed: Option<Vec<String>> = serde_json::from_str::<Vec<String>>(&raw)
        .ok()
        .and_then(|list| {
            if list.iter().all(|c| !c.trim().is_empty()) {
                Some(list)
            } else {
                None
            }
        });
    let Some(caps) = parsed else { return -1 };
    session.method_caps.insert((class, name), caps);
    1
}

/// 读取某个宿主方法声明的能力代码（JSON 字符串数组，`NebulaFreeString` 释放）。
/// 句柄无效或方法不存在返回 `NULL`；未声明时返回 `[]`。
#[no_mangle]
pub extern "C" fn NebulaHostGetMethodCaps(
    h: *mut c_void,
    class_name: *const c_char,
    method_name: *const c_char,
) -> *mut c_char {
    let Some(session) = host_session(h) else {
        return std::ptr::null_mut();
    };
    let class = unsafe { cstr(class_name) };
    let name = unsafe { cstr(method_name) };
    if !session
        .classes
        .get(&class)
        .map(|methods| methods.contains_key(&name))
        .unwrap_or(false)
    {
        return std::ptr::null_mut();
    }
    let caps = session
        .method_caps
        .get(&(class, name))
        .cloned()
        .unwrap_or_default();
    let out = serde_json::to_string(&caps).unwrap_or_else(|_| "[]".to_string());
    CString::new(out)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
