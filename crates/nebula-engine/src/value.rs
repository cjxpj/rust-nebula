//! 词库运行时值模型与变量表。
//!
//! `Value` 是 `any` 的 Rust 表示，`Val` 是变量表（含块级作用域 / 外层帧链），
//! `DicVal` 是「当前帧链 + 词库全局表 G」的入口。

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use indexmap::IndexMap;

use crate::model::{ClassInstance, FuncBox};

/// 运行时值（在词库语义范围内）。
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Arc<Vec<u8>>),
    /// 数组。
    List(Arc<Vec<Value>>),
    /// 对象，保留插入顺序。
    Map(Arc<IndexMap<String, Value>>),
    /// 类实例。
    Class(Arc<ClassInstance>),
    /// 函数框。
    Func(Arc<FuncBox>),
    /// 指针：指向某词库文件的函数 / 触发词（可存变量、传参、跨库监听）。
    Ptr(Arc<PtrRef>),
    /// 时间值（`%时间%`）。
    Time(chrono::DateTime<chrono::Local>),
}

/// 指针目标（Go 风格）。
///
/// - 变量指针：`&a` 取得，`*p` 读取、`*p:值` 写入（直接改写 `a` 所在变量表）；
/// - 函数指针：`$指针 <词库文件> [函数名/触发词]` 取得，`$p 参数$` 调用。
#[derive(Clone)]
pub enum PtrRef {
    /// 变量指针：指向某个变量表里的键（`&a`）。
    ///
    /// 以 `Weak` 持有目标变量表：指针本身不延长目标帧的寿命。否则 `p:%&a%` 会把
    /// 指针存进它指向的同一帧（隐式声明写最近定义处 / 本帧），形成 `Val → PtrRef → Arc<Val>`
    /// 的强引用环，导致整个执行帧永不释放。目标帧已释放时解引用视为不存在（`None`）。
    Var { val: Weak<Val>, name: String },
    /// 函数指针：指向词库函数 / 触发词（`$指针 <文件> <函数>`）。
    Func {
        file: String,
        trigger: String,
        /// 编译产物缓存：`(文件指纹, 已编译数据)`；文件变化（mtime / 大小）时自动失效。
        cache: Arc<Mutex<Option<(String, Arc<crate::model::BuildValue>)>>>,
    },
}

impl std::fmt::Debug for PtrRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtrRef::Var { name, .. } => write!(f, "PtrVar({name})"),
            PtrRef::Func { file, trigger, .. } => write!(f, "PtrFunc({file}#{trigger})"),
        }
    }
}

impl PtrRef {
    /// 按词库文件**共享**的函数指针编译缓存。
    ///
    /// 同一文件的多个 `$指针 …$` 共用一份缓存，避免每次创建指针都各自编译；
    /// 注册表只保存 `Weak`，所有指针释放后缓存与编译产物随之回收。
    pub fn shared_cache(file: &str) -> Arc<Mutex<Option<(String, Arc<crate::model::BuildValue>)>>> {
        static MAP: OnceLock<
            Mutex<HashMap<String, Weak<Mutex<Option<(String, Arc<crate::model::BuildValue>)>>>>>,
        > = OnceLock::new();
        let key = file.replace('\\', "/");
        let mut map = MAP
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(&key).and_then(|w| w.upgrade()) {
            return c;
        }
        let c = Arc::new(Mutex::new(None));
        map.insert(key, Arc::downgrade(&c));
        c
    }
}

impl Value {
    pub fn map_empty() -> Value {
        Value::Map(Arc::new(IndexMap::new()))
    }
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(items))
    }
    pub fn map(items: IndexMap<String, Value>) -> Value {
        Value::Map(Arc::new(items))
    }
    /// 值 → JSON（供插件/控制面板序列化；不依赖 serde derive）。
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::json!(*i),
            Value::Float(f) => serde_json::json!(*f),
            Value::Str(s) => serde_json::Value::String(s.clone()),
            Value::Bytes(b) => serde_json::Value::String(String::from_utf8_lossy(b).to_string()),
            Value::Time(t) => serde_json::Value::String(t.format("%Y-%m-%d %H:%M:%S").to_string()),
            Value::List(items) => {
                serde_json::Value::Array(items.iter().map(|v| v.to_json()).collect())
            }
            Value::Map(m) => {
                let mut o = serde_json::Map::new();
                for (k, v) in m.iter() {
                    o.insert(k.clone(), v.to_json());
                }
                serde_json::Value::Object(o)
            }
            Value::Class(_) | Value::Func(_) => serde_json::Value::String("[对象]".to_string()),
            Value::Ptr(_) => serde_json::Value::String("[指针]".to_string()),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

impl Default for Value {
    fn default() -> Self {
        Value::Null
    }
}

/// 解引用一个值：变量指针返回其目标的当前值；其它值返回 `None`。
pub fn value_deref(v: &Value) -> Option<Value> {
    match v {
        Value::Ptr(p) => match &**p {
            PtrRef::Var { val, name } => val.upgrade().and_then(|v| v.get_raw_inner(name)),
            PtrRef::Func { .. } => None,
        },
        _ => None,
    }
}

// ===================== 静态变量名槽（interner） =====================
//
// 编译期把**能静态确定的变量名**映射成 u32 ID 挂在指令上，运行期直接按 ID
// 读写；动态名字（`var AT%n%:值`、`设置变量` 等）只查询、不登记，避免长期运行
// 时 interner 无界增长。ID 0 保留表示「无槽」。

#[derive(Default)]
struct Interner {
    map: HashMap<String, u32>,
    names: Vec<String>,
}

fn interner() -> &'static RwLock<Interner> {
    static I: OnceLock<RwLock<Interner>> = OnceLock::new();
    I.get_or_init(|| RwLock::new(Interner::default()))
}

/// 编译期登记变量名（写入 interner）。运行期不应调用此函数。
pub fn intern(name: &str) -> u32 {
    {
        let g = interner().read().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = g.map.get(name) {
            return id;
        }
    }
    let mut g = interner().write().unwrap_or_else(|e| e.into_inner());
    if let Some(&id) = g.map.get(name) {
        return id;
    }
    let id = (g.names.len() + 1) as u32;
    g.names.push(name.to_string());
    g.map.insert(name.to_string(), id);
    id
}

/// 运行期查询：名字不存在时返回 `None`，不登记。
pub fn lookup_id(name: &str) -> Option<u32> {
    interner()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .get(name)
        .copied()
}

/// ID → 名字（用于 `get_all`、动态回退）。
pub fn name_of_id(id: u32) -> Option<String> {
    if id == 0 {
        return None;
    }
    let g = interner().read().unwrap_or_else(|e| e.into_inner());
    g.names.get((id as usize) - 1).cloned()
}

/// 静态槽名（赋值键 / 循环变量）：不含动态插值、指针、类成员、线程变量形式。
pub fn is_static_var_name(name: &str) -> bool {
    !name.is_empty()
        && thread_var_name(name).is_none()
        && name.chars().all(|c| {
            !matches!(
                c,
                '%' | '$' | '*' | '.' | '[' | ']' | ' ' | '\t' | '\r' | '\n'
            )
        })
}

/// 输出行 `%名字%` 可安全按槽渲染的名字。
///
/// `template::render_var` 对 `时间` / `随机数` / `val0..10` / `@json` / `?` / `!` /
/// `TYPE@` / `URL@` 等形态有特殊语义，这些一律不槽化，保证与逐字符解析完全等价。
pub fn is_plain_render_name(name: &str) -> bool {
    if !is_static_var_name(name) {
        return false;
    }
    if name.starts_with('?')
        || name.starts_with('!')
        || name.starts_with('@')
        || name.starts_with('_')
        || name.starts_with("时间")
        || name.starts_with("随机数")
        || name.starts_with("val")
        // `TYPE@名` / `URL@名` / `B64@名` / `URL编码@名` / `B64编码@名`：`@` 在中间的特殊形态。
        || name.contains('@')
    {
        return false;
    }
    !matches!(
        name,
        "空格"
            | "换行"
            | "系统"
            | "版本"
            | "应用目录"
            | "时间戳"
            | "毫秒时间戳"
            | "微秒时间戳"
            | "纳秒时间戳"
    )
}

/// u32 键专用哈希：比字符串 SipHash 快一个数量级。
#[derive(Default)]
struct U32Hasher(u64);

impl Hasher for U32Hasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(5) ^ (*b as u64);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    fn write_u32(&mut self, n: u32) {
        self.0 = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type FastMap<V> = HashMap<u32, V, BuildHasherDefault<U32Hasher>>;
type FastSet = HashSet<u32, BuildHasherDefault<U32Hasher>>;

/// 静态槽存储：与字符串 `obj` 并存。
///
/// 读路径先查槽、再查 `obj`（兼容懒编译前写入的动态值）；写入时若名字已登记则
/// 一律写槽，`obj` 中的旧值被槽值遮蔽。
struct FastVars {
    vals: FastMap<Value>,
    locked: FastSet,
    once: FastSet,
    has_locked: bool,
    has_once: bool,
}

impl FastVars {
    fn new() -> FastVars {
        FastVars {
            vals: FastMap::default(),
            locked: FastSet::default(),
            once: FastSet::default(),
            has_locked: false,
            has_once: false,
        }
    }
}

/// 变量表。
///
/// `objlock` 语义：被锁定的键在 `set` 时不被覆盖。
/// `once` 语义：一次性变量（`//@一次性资源`）读取后即销毁。
pub struct Val {
    /// 静态槽（编译期 ID）。
    fast: Mutex<FastVars>,
    obj: Mutex<HashMap<String, Value>>,
    objlock: Mutex<HashSet<String>>,
    once: Mutex<HashSet<String>>,
    /// 类变量表：类名 -> 类变量，供 `%类名.变量%` 解析。
    class: Mutex<Option<Arc<HashMap<String, Arc<Val>>>>>,
    /// 是否已挂类变量表（免去无类词库每行写锁）。
    class_set: AtomicBool,
    /// 线程变量私有存储：非空时本 Val 上 `_名_` 形式的线程变量路由到该存储。
    thread: Mutex<Option<Arc<Val>>>,
    /// 当前方法所属实例（`自己`）。由引擎在进入方法/构造时设置，**脚本不可写**，
    /// 用于私有成员/方法的内部判定（避免脚本伪造 `Class` 变量越权）。
    self_class: Mutex<Option<Arc<crate::model::ClassInstance>>>,
    /// 类实例/类定义所属的类名（引擎内部使用；显式携带，避免靠 `dic_funcs` 的 `Arc` 同一性反查）。
    class_name: Mutex<Option<String>>,
    /// 该实例的私有成员名集合（引擎内部使用；脚本不可读写，也不进 `get_all`）。
    private_members: Mutex<Vec<String>>,
    /// 外层帧链：本帧未命中的变量向外层帧查找（函数/对象隔离用）。
    parent: Mutex<Option<Arc<Val>>>,
    /// 原生对象载荷：类实例可挂一个外部 Rust 对象（如画布 `Arc<Mutex<Canvas>>`），
    /// 其生命周期随本 `Val`（类实例的局部变量表）回收，无需任何进程级注册表。
    native: Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>,
    /// 是否为库模块作用域（模块级变量的声明落点，类比模块顶层作用域）。
    module: AtomicBool,
    /// 是否为函数 / 闭包调用帧（`var` 声明落本帧；隐式赋值见 `assign_parent`）。
    call_frame: AtomicBool,
    /// 赋值专用外层帧：方法帧的隐式赋值沿此链查找（默认走 `parent`）。
    ///
    /// 方法帧的 `parent` 是调用方作用域（供读取注入变量），而写入应落到库模块 /
    /// 实例根，避免污染调用方局部变量。
    assign_parent: Mutex<Option<Arc<Val>>>,
    /// 块级作用域栈：仅当块内出现 `let` / `const` 声明时非空，栈顶为当前块。
    scopes: Mutex<Vec<Arc<Val>>>,
    /// 是否有块级作用域（无块时读路径免去加锁）。
    has_scopes: AtomicBool,
}

impl Default for Val {
    fn default() -> Self {
        Self::new()
    }
}

impl Val {
    pub fn new() -> Val {
        Val {
            fast: Mutex::new(FastVars::new()),
            obj: Mutex::new(HashMap::new()),
            objlock: Mutex::new(HashSet::new()),
            once: Mutex::new(HashSet::new()),
            class: Mutex::new(None),
            class_set: AtomicBool::new(false),
            thread: Mutex::new(None),
            self_class: Mutex::new(None),
            class_name: Mutex::new(None),
            private_members: Mutex::new(Vec::new()),
            parent: Mutex::new(None),
            native: Mutex::new(None),
            module: AtomicBool::new(false),
            call_frame: AtomicBool::new(false),
            assign_parent: Mutex::new(None),
            scopes: Mutex::new(Vec::new()),
            has_scopes: AtomicBool::new(false),
        }
    }

    pub fn arc() -> Arc<Val> {
        Arc::new(Val::new())
    }

    // ---------- 静态槽读写（编译期 ID，跳过字符串哈希） ----------

    /// 原始读（按 ID，含一次性消费、块级作用域与外层帧链）。
    pub fn get_raw_id(&self, id: u32) -> Option<Value> {
        // 块级作用域由内向外逐层查找（嵌套块必须能看到外层块的 let/const）。
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.get_raw_id_chain(id) {
                    return Some(v);
                }
            }
        }
        self.get_raw_id_chain(id)
    }

    /// 本帧 → 外层帧链（不含块级作用域）。
    fn get_raw_id_chain(&self, id: u32) -> Option<Value> {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        if f.has_once && f.once.remove(&id) {
            let v = f.vals.remove(&id);
            if f.once.is_empty() {
                f.has_once = false;
            }
            return v;
        }
        if let Some(v) = f.vals.get(&id) {
            return Some(v.clone());
        }
        drop(f);
        // 兼容：名字在懒编译登记前被动态写入时，值还在字符串表里。
        if let Some(v) = self.get_extra_self_by_id(id) {
            return Some(v);
        }
        let parent = self.parent.lock().unwrap().clone();
        parent.and_then(|p| p.get_raw_id(id))
    }

    /// 原始写（按 ID，不检查锁定）。
    pub fn set_raw_id(&self, id: u32, val: Value) {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        f.vals.insert(id, val);
    }

    /// 语言层 `Set`（按 ID，检查锁定；有块级作用域时写最内层块）。
    pub fn set_id(&self, id: u32, val: Value) {
        if let Some(s) = self.innermost_scope() {
            s.set_id(id, val);
            return;
        }
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        if f.has_locked && f.locked.contains(&id) {
            return;
        }
        f.vals.insert(id, val);
    }

    /// 写入**本帧**（忽略块级作用域；函数内新变量的落点）。
    pub fn set_base_id(&self, id: u32, val: Value) {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        if f.has_locked && f.locked.contains(&id) {
            return;
        }
        f.vals.insert(id, val);
    }

    /// 写入**本帧**（按名字，忽略块级作用域）。
    pub fn set_base_local(&self, key: &str, val: Value) {
        if let Some(name) = thread_var_name(key) {
            self.target_thread().set_raw_inner(&name, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.set_base_id(id, val);
            return;
        }
        if self.objlock.lock().unwrap().contains(key) {
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// 整数写入（按 ID）。
    pub fn set_int_id(&self, id: u32, val: i64) {
        self.set_id(id, Value::Int(val));
    }

    /// 整数读取（按 ID，返回原始值）。
    pub fn get_int_id(&self, id: u32) -> Option<Value> {
        self.get_raw_id(id)
    }

    /// 判断槽内字符串是否等于 `expected`（不克隆值）。
    pub fn str_eq_id(&self, id: u32, expected: &str) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        matches!(f.vals.get(&id), Some(Value::Str(s)) if s == expected)
    }

    /// 判断槽内字符串是否包含 `needle`（不克隆值）。
    pub fn str_contains_id(&self, id: u32, needle: &str) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        matches!(f.vals.get(&id), Some(Value::Str(s)) if s.contains(needle))
    }

    /// 判断槽内字符串是否包含任一 `needle`（只取一次锁）。
    pub fn str_contains_any_id(&self, id: u32, needles: &[&str]) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        match f.vals.get(&id) {
            Some(Value::Str(s)) => needles.iter().any(|n| s.contains(n)),
            _ => false,
        }
    }

    /// 仅按静态槽读取本帧值（不查字符串表、不沿外层帧链）。
    ///
    /// 供「名字在编译期已登记、且运行时写入一定走槽」的引擎保留变量使用。
    pub fn get_slot(&self, id: u32) -> Option<Value> {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        f.vals.get(&id).cloned()
    }

    /// 语言层赋值（按 ID）：块级作用域 / 本帧 / 外层帧已定义则写最近的**定义处**，
    /// 否则在最内层块（无块时本帧）定义。
    pub fn assign_id(&self, id: u32, val: Value) {
        if self.try_assign_id(id, &val) {
            return;
        }
        self.set_id(id, val);
    }

    /// 尝试写入最近的已定义帧（块级作用域 → 本帧 → 外层帧），未定义返回 `false`。
    pub fn try_assign_id(&self, id: u32, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_id(id, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_id(id, val)
    }

    fn assign_if_defined_id(&self, id: u32, val: &Value) -> bool {
        {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            // `const`：锁定后同名赋值一律忽略（视为已处理）。
            if f.has_locked && f.locked.contains(&id) {
                return true;
            }
            if f.vals.contains_key(&id) {
                f.vals.insert(id, val.clone());
                return true;
            }
        }
        if let Some(name) = name_of_id(id) {
            let mut obj = self.obj.lock().unwrap_or_else(|e| e.into_inner());
            if obj.contains_key(&name) {
                obj.insert(name, val.clone());
                return true;
            }
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined_id(id, val),
            None => false,
        }
    }

    /// 按 ID 读自身字符串表（不向父帧递归）。
    fn get_extra_self_by_id(&self, id: u32) -> Option<Value> {
        let name = name_of_id(id)?;
        {
            let mut once = self.once.lock().unwrap_or_else(|e| e.into_inner());
            if once.contains(&name) {
                once.remove(&name);
                drop(once);
                return self
                    .obj
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&name);
            }
        }
        self.obj
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&name)
            .cloned()
    }

    // ---------- 原始读写（字符串接口，动态名字） ----------

    /// 原始读（含一次性消费、块级作用域语义）。未命中再沿外层帧链查找。
    pub fn get_raw_inner(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            return self.get_raw_id(id);
        }
        // 块级作用域由内向外逐层查找。
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.get_raw_inner(key) {
                    return Some(v);
                }
            }
        }
        {
            let mut once = self.once.lock().unwrap();
            if once.contains(key) {
                once.remove(key);
                drop(once);
                return self.obj.lock().unwrap().remove(key);
            }
        }
        if let Some(v) = self.obj.lock().unwrap().get(key) {
            return Some(v.clone());
        }
        // 外层帧链：向外查找。
        let parent = self.parent.lock().unwrap().clone();
        parent.and_then(|p| p.get_raw_inner(key))
    }

    /// 原始写：写入**本帧**（定义/覆盖）。
    pub fn set_raw_inner(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.set_raw_id(id, val);
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// 语言层赋值：块级作用域 / 本帧 / 外层帧存在同名则写最近的**定义处**，
    /// 否则在最内层块（无块时本帧）定义。
    pub fn assign(&self, key: &str, val: Value) {
        if let Some(name) = thread_var_name(key) {
            self.target_thread().set_raw_inner(&name, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.assign_id(id, val);
            return;
        }
        if self.objlock.lock().unwrap().contains(key) {
            return;
        }
        if self.try_assign(key, &val) {
            return;
        }
        // 未定义：在当前帧定义。
        self.set_local(key, val);
    }

    /// 尝试写入最近的已定义帧（块级作用域 → 本帧 → 外层帧），未定义返回 `false`。
    pub fn try_assign(&self, key: &str, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined(key, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined(key, val)
    }

    /// 若本帧或外层帧已定义 `key`，则在最近的定义帧写入并返回 true。
    fn assign_if_defined(&self, key: &str, val: &Value) -> bool {
        if self.objlock.lock().unwrap().contains(key) {
            return true;
        }
        if self.obj.lock().unwrap().contains_key(key) {
            self.obj
                .lock()
                .unwrap()
                .insert(key.to_string(), val.clone());
            return true;
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined(key, val),
            None => false,
        }
    }

    // ---------- 局部写入（线程变量 / 锁定 / 本帧定义） ----------

    /// 局部变量写入：线程变量走线程存储；有块级作用域时写最内层块；
    /// 被锁定的键不覆盖；否则在**本帧**定义。
    pub fn set_local(&self, key: &str, val: Value) {
        if let Some(name) = thread_var_name(key) {
            self.target_thread().set_raw_inner(&name, val);
            return;
        }
        if let Some(s) = self.innermost_scope() {
            s.set_local(key, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.set_id(id, val);
            return;
        }
        let locked = self.objlock.lock().unwrap().contains(key);
        if locked {
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// `GetRaw`：以原始键读取。
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        self.get_raw_inner(key)
    }

    /// `SetRaw`：以原始键写入。
    pub fn set_raw(&self, key: &str, val: Value) {
        self.set_raw_inner(key, val);
    }

    // ---------- 线程变量 ----------

    fn target_thread(&self) -> Arc<Val> {
        if let Some(t) = self.thread.lock().unwrap().as_ref() {
            return t.clone();
        }
        global_var().clone()
    }

    fn get_thread(&self, key: &str) -> Option<Value> {
        if let Some(t) = self.thread.lock().unwrap().as_ref() {
            if let Some(v) = t.get_raw_inner(key) {
                return Some(v);
            }
        }
        global_var().get_raw_inner(key)
    }

    pub fn set_thread_store(&self, store: Arc<Val>) {
        *self.thread.lock().unwrap() = Some(store);
    }

    pub fn set_thread_raw(&self, key: &str, val: Value) {
        self.target_thread().set_raw_inner(key, val);
    }

    pub fn get_thread_raw(&self, key: &str) -> Option<Value> {
        self.get_thread(key)
    }

    // ---------- 常规读写 ----------

    /// `Get`：线程变量走线程存储，否则读本表。`*p` / `**p` 按变量指针解引用。
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            if let Some(v) = self.get(rest).and_then(|v| value_deref(&v)) {
                return Some(v);
            }
        }
        if let Some(name) = thread_var_name(key) {
            return self.get_thread(&name);
        }
        self.get_raw_inner(key)
    }

    /// `Set`：线程变量走线程存储；有块级作用域时写最内层块；
    /// 被锁定的键不覆盖；否则在**本帧**定义。
    pub fn set(&self, key: &str, val: Value) {
        if let Some(name) = thread_var_name(key) {
            self.target_thread().set_raw_inner(&name, val);
            return;
        }
        if let Some(s) = self.innermost_scope() {
            s.set(key, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.set_id(id, val);
            return;
        }
        let locked = {
            let lock = self.objlock.lock().unwrap();
            lock.contains(key)
        };
        if !locked {
            self.obj.lock().unwrap().insert(key.to_string(), val);
        }
    }

    /// `SetInt64` 等价（本实现用 Int 统一表示）。
    pub fn set_int64(&self, key: &str, val: i64) {
        self.set(key, Value::Int(val));
    }

    /// `GetInt64`：仅整数命中。
    pub fn get_int64(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(Value::Int(n)) => Some(n),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> String {
        match self.get(key) {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        }
    }

    pub fn get_int(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(Value::Int(n)) => n,
            Some(Value::Float(f)) => f as i64,
            _ => 0,
        }
    }

    pub fn get_obj(&self, key: &str) -> IndexMap<String, Value> {
        match self.get(key) {
            Some(Value::Map(m)) => (*m).clone(),
            _ => IndexMap::new(),
        }
    }

    /// 读本帧键（不触发一次性消费、不查父帧），块级作用域优先。
    fn read_local(&self, key: &str) -> Option<Value> {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.read_local(key) {
                    return Some(v);
                }
            }
        }
        self.read_local_own(key)
    }

    /// 只读本帧自身的键。
    fn read_local_own(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = f.vals.get(&id) {
                return Some(v.clone());
            }
        }
        self.obj.lock().unwrap().get(key).cloned()
    }

    /// 写键（不检查锁定，供 Add/SetObj 等既有语义使用）：写最近的已定义帧。
    fn write_local_unchecked(&self, key: &str, val: Value) {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.read_local_own(key).is_some() {
                    s.write_local_own(key, val);
                    return;
                }
            }
        }
        if self.read_local_own(key).is_some() {
            self.write_local_own(key, val);
        } else {
            self.set_local(key, val);
        }
    }

    /// 只写本帧自身的键（不检查锁定）。
    fn write_local_own(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.set_raw_id(id, val);
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// `GetAll`：返回全部键值（含锁信息不导出），块级作用域覆盖本帧。
    pub fn get_all(&self) -> HashMap<String, Value> {
        let slots: Vec<(u32, Value)> = {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            f.vals.iter().map(|(&k, v)| (k, v.clone())).collect()
        };
        let mut res = self.obj.lock().unwrap().clone();
        for (id, v) in slots {
            if let Some(name) = name_of_id(id) {
                res.insert(name, v);
            }
        }
        if self.has_scopes.load(Ordering::Relaxed) {
            for s in self.scopes.lock().unwrap().iter() {
                res.extend(s.get_all());
            }
        }
        res
    }

    /// 整条作用域链合并：外层先、内层覆盖。
    pub fn get_all_chain(self: &Arc<Self>) -> HashMap<String, Value> {
        let mut chain: Vec<Arc<Val>> = Vec::new();
        let mut cur = Some(self.clone());
        while let Some(v) = cur {
            if chain.len() > 128 {
                break;
            }
            chain.push(v.clone());
            cur = v.parent();
        }
        let mut res = HashMap::new();
        for v in chain.into_iter().rev() {
            res.extend(v.get_all());
        }
        res
    }

    /// 作用域基座：沿 `parent` 链向上，库内止于模块作用域，普通词库止于根帧。
    pub fn scope_base(self: &Arc<Self>) -> Arc<Val> {
        let mut cur = self.clone();
        let mut depth = 0usize;
        loop {
            depth += 1;
            if depth > 128 {
                return cur;
            }
            let next = cur.parent();
            match next {
                Some(p) if Arc::ptr_eq(&p, &cur) => return cur,
                Some(p) if !p.is_module() => cur = p,
                Some(p) if cur.is_call_frame() => return p,
                _ => return cur,
            }
        }
    }

    /// 最近的模块作用域（库内顶层变量的声明 / 写入落点）。
    pub fn nearest_module(self: &Arc<Self>) -> Option<Arc<Val>> {
        let mut cur = Some(self.clone());
        let mut depth = 0usize;
        while let Some(v) = cur {
            depth += 1;
            if depth > 128 {
                return None;
            }
            if v.is_module() {
                return Some(v);
            }
            cur = v.parent();
        }
        None
    }

    /// `Has`：不触发一次性消费；块级作用域优先。
    pub fn has(&self, key: &str) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.has(key) {
                    return true;
                }
            }
        }
        self.has_own(key)
    }

    /// 只检查本帧自身的键。
    pub fn has_own(&self, key: &str) -> bool {
        if let Some(id) = lookup_id(key) {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if f.vals.contains_key(&id) {
                return true;
            }
        }
        self.obj.lock().unwrap().contains_key(key)
    }

    /// `SetOnce`：写入一次性变量，读取一次后销毁。
    pub fn set_once(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            f.vals.insert(id, val);
            f.once.insert(id);
            f.has_once = true;
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
        self.once.lock().unwrap().insert(key.to_string());
    }

    /// `SetLock`：设置锁定状态。
    pub fn set_lock(&self, key: &str, val: bool) {
        if let Some(s) = self.innermost_scope() {
            s.set_lock(key, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if val {
                f.locked.insert(id);
                f.has_locked = true;
            } else {
                f.locked.remove(&id);
                if f.locked.is_empty() {
                    f.has_locked = false;
                }
            }
            return;
        }
        let mut lock = self.objlock.lock().unwrap();
        if val {
            lock.insert(key.to_string());
        } else {
            lock.remove(key);
        }
    }

    /// `SetObj`：在键对应的对象内设置子键。
    pub fn set_obj(&self, key: &str, objkey: &str, val: Value) -> bool {
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(Value::Map(m)) = f.vals.get(&id) {
                let mut new_map: IndexMap<String, Value> = (**m).clone();
                new_map.insert(objkey.to_string(), val);
                f.vals.insert(id, Value::map(new_map));
                return true;
            }
        }
        let mut obj = self.obj.lock().unwrap();
        if let Some(Value::Map(m)) = obj.get(key) {
            let mut new_map: IndexMap<String, Value> = (**m).clone();
            new_map.insert(objkey.to_string(), val);
            obj.insert(key.to_string(), Value::map(new_map));
            return true;
        }
        false
    }

    /// `AddObjs`：向键对应的对象数组追加。
    pub fn add_objs(&self, key: &str, map_v: Vec<IndexMap<String, Value>>) {
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = f.vals.get(&id) {
                let mut list: Vec<Value> = match v {
                    Value::List(l) => (**l).clone(),
                    _ => Vec::new(),
                };
                for m in map_v {
                    list.push(Value::map(m));
                }
                f.vals.insert(id, Value::list(list));
                return;
            }
        }
        let mut obj = self.obj.lock().unwrap();
        let mut list: Vec<Value> = match obj.get(key) {
            Some(Value::List(l)) => (**l).clone(),
            _ => Vec::new(),
        };
        for m in map_v {
            list.push(Value::map(m));
        }
        obj.insert(key.to_string(), Value::list(list));
    }

    /// `NewObj`：批量写入。
    pub fn new_obj(&self, val: HashMap<String, Value>) {
        for (k, v) in val {
            self.write_local_unchecked(&k, v);
        }
    }

    /// `Reset`：清空后以给定键值重置。
    pub fn reset(&self, val: HashMap<String, Value>) {
        self.fast
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .vals
            .clear();
        self.obj.lock().unwrap().clear();
        for (k, v) in val {
            self.write_local_unchecked(&k, v);
        }
    }

    /// `Add`：字符串追加（非字符串则覆盖）。
    pub fn add(&self, key: &str, val: Value) {
        let existing = self.read_local(key);
        match (existing, &val) {
            (Some(Value::Str(a)), Value::Str(b)) => {
                self.write_local_unchecked(key, Value::Str(a + b));
            }
            _ => {
                self.write_local_unchecked(key, val);
            }
        }
    }

    /// `HeaderAdd`：字符串前插。
    pub fn header_add(&self, key: &str, val: Value) {
        let existing = self.read_local(key);
        match (existing, &val) {
            (Some(Value::Str(a)), Value::Str(b)) => {
                self.write_local_unchecked(key, Value::Str(b.clone() + &a));
            }
            _ => {
                self.write_local_unchecked(key, val);
            }
        }
    }

    /// 清空全部变量。
    pub fn clear(&self) {
        self.fast
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .vals
            .clear();
        self.obj.lock().unwrap().clear();
        self.scopes.lock().unwrap().clear();
        self.has_scopes.store(false, Ordering::Relaxed);
    }

    /// 复位以便复用（仅由函数帧池在确认无外部引用时调用）。
    ///
    /// 与 [`Self::clear`] 不同，这里连锁定 / 一次性变量 / 类表 / 外层帧 / 原生载荷
    /// 等全部状态一并清空，保证复用后的帧与新建帧完全等价；小容量容器保留容量以减少
    /// 后续分配，异常膨胀时收缩。
    pub fn reset_for_reuse(&self) {
        {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            f.vals.clear();
            f.locked.clear();
            f.once.clear();
            f.has_locked = false;
            f.has_once = false;
            if f.vals.capacity() > 64 {
                f.vals.shrink_to(16);
            }
        }
        {
            let mut obj = self.obj.lock().unwrap_or_else(|e| e.into_inner());
            obj.clear();
            if obj.capacity() > 64 {
                obj.shrink_to(16);
            }
        }
        self.objlock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.once.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.class.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.class_set.store(false, Ordering::Relaxed);
        *self.thread.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.self_class.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.class_name.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.private_members
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.parent.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.has_scopes.store(false, Ordering::Relaxed);
        self.module.store(false, Ordering::Relaxed);
        self.call_frame.store(false, Ordering::Relaxed);
    }

    // ---------- Class 变量表 ----------

    pub fn set_class(&self, class: Option<Arc<HashMap<String, Arc<Val>>>>) {
        let set = class.is_some();
        *self.class.lock().unwrap() = class;
        self.class_set.store(set, Ordering::Relaxed);
    }

    /// 是否已挂类变量表（无类词库可据此跳过每行写入）。
    pub fn class_is_set(&self) -> bool {
        self.class_set.load(Ordering::Relaxed)
    }

    pub fn class_map(&self) -> Option<Arc<HashMap<String, Arc<Val>>>> {
        self.class.lock().unwrap().clone()
    }

    // ---------- 原生对象载荷 ----------

    /// 挂载一个外部原生对象（如画布）。生命周期随本 `Val`。
    pub fn set_native(&self, obj: Arc<dyn std::any::Any + Send + Sync>) {
        *self.native.lock().unwrap() = Some(obj);
    }

    /// 取原生对象载荷（共享同一 `Arc`，不复制内容）。
    pub fn native_arc(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.native.lock().unwrap().clone()
    }

    // ---------- 当前实例（自己） ----------

    /// 设置当前方法所属实例（引擎内部使用；脚本不可写）。
    pub fn set_self_class(&self, c: Option<Arc<crate::model::ClassInstance>>) {
        *self.self_class.lock().unwrap() = c;
    }

    /// 当前方法所属实例（`自己`）。
    pub fn self_class(&self) -> Option<Arc<crate::model::ClassInstance>> {
        self.self_class.lock().unwrap().clone()
    }

    /// 设置所属类名（引擎内部使用；脚本不可写）。显式携带，避免靠 `dic_funcs` Arc 同一性反查类名。
    pub fn set_class_name(&self, name: Option<String>) {
        *self.class_name.lock().unwrap() = name;
    }

    /// 所属类名。
    pub fn class_name(&self) -> Option<String> {
        self.class_name.lock().unwrap().clone()
    }

    /// 设置私有成员名集合（引擎内部使用；脚本不可读写、也不进 `get_all`）。
    pub fn set_private_members(&self, members: Vec<String>) {
        *self.private_members.lock().unwrap() = members;
    }

    /// 私有成员名集合。
    pub fn private_members(&self) -> Vec<String> {
        self.private_members.lock().unwrap().clone()
    }

    /// 按 ID 读线程变量（未命中槽/字符串表后的兜底）。
    pub fn get_thread_by_id(&self, id: u32) -> Option<Value> {
        let name = name_of_id(id)?;
        self.get_thread(&name)
    }

    /// 删除本帧键（槽 + 字符串表）；块级作用域有同名绑定时只删内层。
    pub fn remove_key(&self, key: &str) {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.has_own(key) {
                    s.remove_key(key);
                    return;
                }
            }
        }
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            f.vals.remove(&id);
            if f.has_once {
                f.once.remove(&id);
                if f.once.is_empty() {
                    f.has_once = false;
                }
            }
        }
        self.obj.lock().unwrap().remove(key);
        self.once.lock().unwrap().remove(key);
    }

    /// `Clone`：深拷贝变量表（快照）。
    pub fn clone_deep(&self) -> Arc<Val> {
        let nv = Val::new();
        {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            let mut nf = nv.fast.lock().unwrap_or_else(|e| e.into_inner());
            for (&id, v) in f.vals.iter() {
                nf.vals.insert(id, deep_copy(v));
            }
            nf.locked = f.locked.clone();
            nf.once = f.once.clone();
            nf.has_locked = f.has_locked;
            nf.has_once = f.has_once;
        }
        {
            let obj = self.obj.lock().unwrap();
            let mut n = nv.obj.lock().unwrap();
            for (k, v) in obj.iter() {
                n.insert(k.clone(), deep_copy(v));
            }
        }
        *nv.objlock.lock().unwrap() = self.objlock.lock().unwrap().clone();
        *nv.once.lock().unwrap() = self.once.lock().unwrap().clone();
        *nv.class.lock().unwrap() = self.class.lock().unwrap().clone();
        nv.class_set.store(self.class_is_set(), Ordering::Relaxed);
        *nv.thread.lock().unwrap() = self.thread.lock().unwrap().clone();
        // 原生对象载荷按 `Arc` 共享（不复制内容），与「类实例成员共享同一底层对象」一致。
        *nv.native.lock().unwrap() = self.native.lock().unwrap().clone();
        // 类元信息随实例副本保留（类名 / 私有成员名单），供继承与私有判定。
        *nv.class_name.lock().unwrap() = self.class_name.lock().unwrap().clone();
        *nv.private_members.lock().unwrap() = self.private_members.lock().unwrap().clone();
        // 块级作用域内的变量一并深拷贝（扁平化到快照帧，内层覆盖外层）。
        if self.has_scopes.load(Ordering::Relaxed) {
            for s in self.scopes.lock().unwrap().iter() {
                for (k, v) in s.get_all() {
                    nv.set_raw(&k, deep_copy(&v));
                }
            }
        }
        // 快照是独立帧：不继承作用域链（其变量已全部深拷贝到本帧）。
        nv.set_module(self.is_module());
        Arc::new_cyclic(|_| nv)
    }

    /// 设置词法作用域父帧。
    pub fn set_parent(&self, parent: Option<Arc<Val>>) {
        *self.parent.lock().unwrap() = parent;
    }

    /// 词法作用域父帧。
    pub fn parent(&self) -> Option<Arc<Val>> {
        self.parent.lock().unwrap().clone()
    }

    /// 是否存在词法作用域父帧（不克隆 `Arc`）。
    pub fn has_parent(&self) -> bool {
        self.parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    // ---------- 块级作用域 / 模块作用域 ----------

    /// 最内层块级作用域（无块时 `None`）。
    pub fn innermost_scope(&self) -> Option<Arc<Val>> {
        if !self.has_scopes.load(Ordering::Relaxed) {
            return None;
        }
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
    }

    /// 拥有该变量绑定的块级作用域（由内向外查找）。
    pub fn scope_owning(&self, key: &str) -> Option<Arc<Val>> {
        if !self.has_scopes.load(Ordering::Relaxed) {
            return None;
        }
        let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.iter().rev().find(|s| s.has_own(key)).cloned()
    }

    /// 压入一个块级作用域并返回当前深度。
    ///
    /// 作用域以扁平栈保存，读取 / 赋值时由 [`Val::get_raw_id`] 等按栈由内向外查找
    /// （`has_scopes` 为假时完全跳过加锁，普通词库无额外开销）。
    pub fn push_scope(&self) -> usize {
        let frame = Val::arc();
        let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.push(frame);
        let depth = scopes.len();
        self.has_scopes.store(true, Ordering::Relaxed);
        depth
    }

    /// 弹出最内层块级作用域。
    pub fn pop_scope(&self) {
        let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.pop();
        self.has_scopes.store(!scopes.is_empty(), Ordering::Relaxed);
    }

    /// 当前块级作用域深度。
    pub fn scope_depth(&self) -> usize {
        if !self.has_scopes.load(Ordering::Relaxed) {
            return 0;
        }
        self.scopes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// 截断块级作用域到指定深度（`break` / `跳行` 等跳转后复位）。
    pub fn truncate_scopes(&self, depth: usize) {
        let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        if scopes.len() > depth {
            scopes.truncate(depth);
        }
        self.has_scopes.store(!scopes.is_empty(), Ordering::Relaxed);
    }

    /// 标记 / 取消库模块作用域。
    pub fn set_module(&self, on: bool) {
        self.module.store(on, Ordering::Relaxed);
    }

    /// 是否为库模块作用域。
    pub fn is_module(&self) -> bool {
        self.module.load(Ordering::Relaxed)
    }

    /// 标记 / 取消函数（闭包）调用帧。
    pub fn set_call_frame(&self, on: bool) {
        self.call_frame.store(on, Ordering::Relaxed);
    }

    /// 是否为函数（闭包）调用帧。
    pub fn is_call_frame(&self) -> bool {
        self.call_frame.load(Ordering::Relaxed)
    }

    /// 设置赋值专用外层帧（`None` 时回退 `parent`）。
    pub fn set_assign_parent(&self, p: Option<Arc<Val>>) {
        *self.assign_parent.lock().unwrap() = p;
    }

    /// 取赋值链上的下一帧。
    fn next_assign_frame(&self) -> Option<Arc<Val>> {
        self.assign_parent
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.parent.lock().unwrap().clone())
    }
}

/// 深拷贝值：递归拷贝 map/slice/类实例成员变量；基本类型与只读对象保持引用。
pub fn deep_copy(v: &Value) -> Value {
    match v {
        Value::List(l) => Value::list(l.iter().map(deep_copy).collect()),
        Value::Map(m) => {
            let mut nm = IndexMap::with_capacity(m.len());
            for (k, val) in m.iter() {
                nm.insert(k.clone(), deep_copy(val));
            }
            Value::map(nm)
        }
        Value::Class(c) => Value::Class(Arc::new(ClassInstance {
            local_value: c.local_value.clone_deep(),
            dic_funcs: c.dic_funcs.clone(),
            fn_map: c.fn_map.clone(),
        })),
        _ => v.clone(),
    }
}

/// 线程变量名规范化：`_名_` / `__名__` → 去掉一层下划线。
pub fn thread_var_name(key: &str) -> Option<String> {
    let bytes = key.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'_' && bytes[bytes.len() - 1] == b'_' {
        let inner = &key[1..key.len() - 1];
        if !inner.is_empty() {
            return Some(inner.to_string());
        }
    }
    None
}

/// 全局线程变量表 GV。
pub fn global_var() -> &'static Arc<Val> {
    static GV: OnceLock<Arc<Val>> = OnceLock::new();
    GV.get_or_init(Val::arc)
}

/// 设置线程变量（原始键）。
pub fn set_thread_var_raw(key: &str, val: Value) {
    global_var().set_raw_inner(key, val);
}

/// 读取线程变量（原始键）。
pub fn get_thread_var_raw(key: &str) -> Option<Value> {
    global_var().get_raw_inner(key)
}

/// 删除线程变量。
pub fn delete_thread_var(key: &str) {
    global_var().remove_key(key);
}

/// 清空全部线程变量。
pub fn clear_thread_vars() {
    global_var().clear();
}

/// 词库作用域入口：当前执行帧，沿 `parent` 链回溯到词库根 / 库模块。
///
/// 不再区分「全局表 G / 局部表 P」：全局与局部只是同一条作用域链上的不同帧。
#[derive(Clone)]
pub struct DicVal {
    /// 当前执行帧。
    pub scope: Arc<Val>,
}

impl Default for DicVal {
    fn default() -> Self {
        Self::new()
    }
}

impl DicVal {
    pub fn new() -> DicVal {
        DicVal { scope: Val::arc() }
    }

    /// 作用域基座：库内为模块作用域，普通词库为实例根帧。
    pub fn root(&self) -> Arc<Val> {
        self.scope.scope_base()
    }

    /// `Get`：沿作用域链读取；仍未命中按原样名读线程变量（不限 `_` 开头结尾）。
    /// `*p` / `**p` 按变量指针解引用。
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            if let Some(v) = self.get(rest).and_then(|v| value_deref(&v)) {
                return Some(v);
            }
        }
        let root = self.root();
        if let Some(name) = thread_var_name(key) {
            return root.get_thread(&name);
        }
        if let Some(v) = self.scope.get_raw_inner(key) {
            return Some(v);
        }
        // 线程变量按原样名读取：`$线程变量 服务器WS 值$` → `%服务器WS%`。
        root.get_thread(key)
    }

    /// 按静态槽 ID 读取（沿作用域链，线程变量兜底），语义同 [`Self::get`]。
    pub fn get_id(&self, id: u32) -> Option<Value> {
        self.scope
            .get_raw_id(id)
            .or_else(|| self.scope.get_thread_by_id(id))
    }

    /// 整数快读：作用域链命中 `Int` 时直接返回；非 Int 返回 `None` 交回通用路径。
    pub fn get_int_id(&self, id: u32) -> Option<i64> {
        match self.scope.get_raw_id(id) {
            Some(Value::Int(n)) => Some(n),
            _ => None,
        }
    }

    /// `GetAll`：整条作用域链合并（内层覆盖外层）。
    pub fn get_all(&self) -> HashMap<String, Value> {
        self.scope.get_all_chain()
    }

    /// `GetInt64`：沿作用域链读取。
    pub fn get_int64(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(Value::Int(n)) => Some(n),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> String {
        match self.get(key) {
            Some(Value::Str(s)) => s,
            _ => String::new(),
        }
    }

    /// 以新的当前帧复用同一作用域基座。
    pub fn with_p(&self, p: Arc<Val>) -> DicVal {
        if p.parent().is_none() {
            p.set_parent(Some(self.root()));
        }
        DicVal { scope: p }
    }
}
