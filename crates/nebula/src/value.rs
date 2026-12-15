use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use indexmap::IndexMap;

use crate::model::{ClassInstance, FuncBox};

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// 十进制定点数（`$十进制 ...$`），保留十进制精度。
    Decimal(rust_decimal::Decimal),
    Str(String),
    Bytes(Arc<Vec<u8>>),
    List(Arc<Vec<Value>>),
    /// 参数组（元组）：变长参数 `...名称` 收集出的只读序列，JSON 视图等同数组。
    Tuple(Arc<Vec<Value>>),
    Map(Arc<IndexMap<String, Value>>),
    Class(Arc<ClassInstance>),
    Func(Arc<FuncBox>),
    Ptr(Arc<PtrRef>),
    Time(chrono::DateTime<chrono::Local>),
    Error(Arc<ErrorValue>),
    /// 后台任务对象（`异步=变量:语句` 创建），文本形态为 `任务#<id>`。
    Task(Arc<crate::task::TaskHandle>),
}

/// 错误调用栈里的一帧：函数名 + 来源文件 + 出错行（外层在前）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    pub name: String,
    pub path: String,
    pub line: i64,
}

impl StackFrame {
    /// 单帧展示文本：`函数 (文件:行)`；缺函数名时用「顶层」。
    pub fn text(&self) -> String {
        let name = if self.name.is_empty() {
            "顶层"
        } else {
            self.name.as_str()
        };
        if self.path.is_empty() {
            format!("{} (line:{})", name, self.line)
        } else {
            format!("{} ({}:{})", name, self.path, self.line)
        }
    }

    fn to_json(&self) -> serde_json::Value {
        let mut o = serde_json::Map::new();
        o.insert(
            "函数".to_string(),
            serde_json::Value::String(self.name.clone()),
        );
        if !self.path.is_empty() {
            o.insert(
                "文件".to_string(),
                serde_json::Value::String(self.path.clone()),
            );
        }
        o.insert("行号".to_string(), serde_json::json!(self.line));
        serde_json::Value::Object(o)
    }

    fn from_json(j: &serde_json::Value) -> Option<StackFrame> {
        let o = j.as_object()?;
        let text = |k: &str| {
            o.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        Some(StackFrame {
            name: text("函数"),
            path: text("文件"),
            line: o.get("行号").and_then(|v| v.as_i64()).unwrap_or(0),
        })
    }
}

/// 结构化错误值：try 变量 捕获到的对象，也用于 $抛出 的类型化错误。
#[derive(Clone, Debug)]
pub struct ErrorValue {
    pub kind: String,
    pub message: String,
    pub location: String,
    pub details: IndexMap<String, Value>,
    /// 出错时的调用栈（外层在前，最深一帧的行号已被替换成出错行）。
    pub stack: Vec<StackFrame>,
    pub cause: Option<Arc<ErrorValue>>,
}

/// 类型化错误在 EngineError.message 里的私有前缀（不会显示给用户）。
const ERROR_MARK: &str = "\u{1}NEBERR\u{1}";

impl ErrorValue {
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> ErrorValue {
        ErrorValue {
            kind: kind.into(),
            message: message.into(),
            location: String::new(),
            details: IndexMap::new(),
            stack: Vec::new(),
            cause: None,
        }
    }

    /// 调用栈文本：外层在前，每帧一行。
    pub fn stack_text(&self) -> String {
        self.stack
            .iter()
            .map(StackFrame::text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn stack_json(&self) -> Value {
        Value::list(
            self.stack
                .iter()
                .map(|f| {
                    let mut m = IndexMap::new();
                    m.insert("函数".to_string(), Value::Str(f.name.clone()));
                    m.insert("文件".to_string(), Value::Str(f.path.clone()));
                    m.insert("行号".to_string(), Value::Int(f.line));
                    Value::map(m)
                })
                .collect(),
        )
    }

    /// 面向用户的文本：运行时错误只显示信息，其它类型加「类型：」前缀。
    pub fn text(&self) -> String {
        let kind = self.kind.trim();
        if kind.is_empty() || kind == "运行时" {
            self.message.clone()
        } else {
            format!("{}：{}", kind, self.message)
        }
    }

    /// 错误链文本，外层在前。
    pub fn chain_text(&self) -> String {
        let mut parts = vec![self.text()];
        let mut cur = self.cause.as_deref();
        while let Some(c) = cur {
            parts.push(c.text());
            cur = c.cause.as_deref();
        }
        parts.join(" <- ")
    }

    /// 按字段名取错误成员，供 %错误.信息% 使用。
    pub fn field(&self, key: &str) -> Option<Value> {
        match key {
            "类型" | "类型名" => Some(Value::Str(self.kind.clone())),
            "信息" | "消息" => Some(Value::Str(self.message.clone())),
            "位置" => Some(Value::Str(self.location.clone())),
            "详情" => Some(Value::map(self.details.clone())),
            "堆栈" => Some(Value::Str(self.stack_text())),
            "堆栈列表" => Some(self.stack_json()),
            "原因" => Some(match &self.cause {
                Some(c) => Value::Error(c.clone()),
                None => Value::Null,
            }),
            _ => None,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut o = serde_json::Map::new();
        o.insert(
            "类型".to_string(),
            serde_json::Value::String(self.kind.clone()),
        );
        o.insert(
            "信息".to_string(),
            serde_json::Value::String(self.message.clone()),
        );
        if !self.location.is_empty() {
            o.insert(
                "位置".to_string(),
                serde_json::Value::String(self.location.clone()),
            );
        }
        if !self.details.is_empty() {
            let mut d = serde_json::Map::new();
            for (k, v) in &self.details {
                d.insert(k.clone(), v.to_json());
            }
            o.insert("详情".to_string(), serde_json::Value::Object(d));
        }
        if !self.stack.is_empty() {
            o.insert(
                "堆栈".to_string(),
                serde_json::Value::Array(self.stack.iter().map(StackFrame::to_json).collect()),
            );
        }
        if let Some(c) = &self.cause {
            o.insert("原因".to_string(), c.to_json());
        }
        serde_json::Value::Object(o)
    }

    fn from_json(j: &serde_json::Value) -> Option<ErrorValue> {
        let o = j.as_object()?;
        let text = |k: &str| {
            o.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let mut details = IndexMap::new();
        if let Some(d) = o.get("详情").and_then(|v| v.as_object()) {
            for (k, v) in d {
                details.insert(k.clone(), crate::util::json_to_value(v));
            }
        }
        let stack = o
            .get("堆栈")
            .and_then(|v| v.as_array())
            .map(|items| items.iter().filter_map(StackFrame::from_json).collect())
            .unwrap_or_default();
        let cause = o.get("原因").and_then(ErrorValue::from_json).map(Arc::new);
        Some(ErrorValue {
            kind: text("类型"),
            message: text("信息"),
            location: text("位置"),
            details,
            stack,
            cause,
        })
    }

    /// 编码为可穿过 EngineError.message 的私有文本。
    pub fn encode(&self) -> String {
        format!(
            "{}{}",
            ERROR_MARK,
            serde_json::to_string(&self.to_json()).unwrap_or_default()
        )
    }

    pub fn decode(raw: &str) -> Option<ErrorValue> {
        let body = raw.strip_prefix(ERROR_MARK)?;
        let j: serde_json::Value = serde_json::from_str(body).ok()?;
        ErrorValue::from_json(&j)
    }
}

#[derive(Clone)]
pub enum PtrRef {
    Var {
        val: Weak<Val>,
        /// 静态槽 ID；动态键名（含 `%` 插值）为 None，按 `name` 定位。
        id: Option<u32>,
        name: String,
    },
    Func {
        file: String,
        trigger: String,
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
    /// 读取指针目标的当前值：直接读目标帧自己的槽位，不再按名字重新解析作用域。
    pub fn read_target(&self) -> Option<Value> {
        match self {
            PtrRef::Var { val, id, name } => {
                let frame = val.upgrade()?;
                match id {
                    Some(id) => frame.get_own_id(*id),
                    None => frame.get_own(name),
                }
            }
            PtrRef::Func { .. } => None,
        }
    }

    /// 写入指针目标：直接改目标帧自己的槽位；目标帧已释放时返回 false。
    pub fn write_target(&self, value: Value) -> bool {
        match self {
            PtrRef::Var { val, id, name } => {
                let Some(frame) = val.upgrade() else {
                    return false;
                };
                match id {
                    Some(id) => frame.set_base_id(*id, value),
                    None => frame.set_base_local(name, value),
                }
                true
            }
            PtrRef::Func { .. } => false,
        }
    }

    /// 按词库文件共享的函数指针编译缓存。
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
    pub fn tuple(items: Vec<Value>) -> Value {
        Value::Tuple(Arc::new(items))
    }
    pub fn map(items: IndexMap<String, Value>) -> Value {
        Value::Map(Arc::new(items))
    }
    /// 序列（列表 / 参数组）的元素切片视图。
    pub fn as_seq(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) | Value::Tuple(items) => Some(items.as_slice()),
            _ => None,
        }
    }
    pub fn is_tuple(&self) -> bool {
        matches!(self, Value::Tuple(_))
    }
    /// 值 → JSON（供插件/控制面板序列化；不依赖 serde derive）。
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::json!(*i),
            Value::Float(f) => serde_json::json!(*f),
            Value::Decimal(d) => crate::decimal::to_json(d),
            Value::Str(s) => serde_json::Value::String(s.clone()),
            Value::Bytes(b) => serde_json::Value::String(String::from_utf8_lossy(b).to_string()),
            Value::Time(t) => serde_json::Value::String(t.format("%Y-%m-%d %H:%M:%S").to_string()),
            Value::List(items) => {
                serde_json::Value::Array(items.iter().map(|v| v.to_json()).collect())
            }
            Value::Tuple(items) => {
                serde_json::Value::Array(items.iter().map(|v| v.to_json()).collect())
            }
            Value::Map(m) => {
                let mut o = serde_json::Map::new();
                for (k, v) in m.iter() {
                    o.insert(k.clone(), v.to_json());
                }
                serde_json::Value::Object(o)
            }
            Value::Error(e) => e.to_json(),
            Value::Class(_) | Value::Func(_) => serde_json::Value::String("[对象]".to_string()),
            Value::Ptr(_) => serde_json::Value::String("[指针]".to_string()),
            Value::Task(handle) => serde_json::Value::String(handle.display()),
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

/// 解引用一个值：变量指针返回其目标的当前值；其它值返回 None。
pub fn value_deref(v: &Value) -> Option<Value> {
    match v {
        Value::Ptr(p) => p.read_target(),
        _ => None,
    }
}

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

/// 运行期查询：名字不存在时返回 None，不登记。
pub fn lookup_id(name: &str) -> Option<u32> {
    interner()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .get(name)
        .copied()
}

/// ID → 名字（用于 get_all、动态回退）。
pub fn name_of_id(id: u32) -> Option<String> {
    if id == 0 {
        return None;
    }
    let g = interner().read().unwrap_or_else(|e| e.into_inner());
    g.names.get((id as usize) - 1).cloned()
}

thread_local! {
    /// 当前线程的会话级变量（WS 连接注入的 `ws` / `访问数据`）。
    /// 库函数的调用帧父链只到库模块、走不到会话词库根，按名字读不到时回退到这里；
    /// 一个连接一个线程，连接结束时清空。
    static SESSION_SCOPE: std::cell::RefCell<Option<HashMap<String, Value>>> =
        const { std::cell::RefCell::new(None) };
}

/// 设置当前线程的会话变量（整表替换）。
pub fn set_session_scope(vars: HashMap<String, Value>) {
    SESSION_SCOPE.with(|s| *s.borrow_mut() = Some(vars));
}

/// 清空当前线程的会话变量（连接结束时调用）。
pub fn clear_session_scope() {
    SESSION_SCOPE.with(|s| *s.borrow_mut() = None);
}

/// 按名字读会话变量；非会话线程返回 None。
pub fn session_scope_var(key: &str) -> Option<Value> {
    SESSION_SCOPE.with(|s| s.borrow().as_ref().and_then(|m| m.get(key).cloned()))
}

fn session_scope_var_id(id: u32) -> Option<Value> {
    session_scope_var(&name_of_id(id)?)
}

/// 当前线程会话变量的快照；非会话线程返回 None。
pub fn session_scope_snapshot() -> Option<HashMap<String, Value>> {
    SESSION_SCOPE.with(|s| s.borrow().clone())
}

/// 会话作用域守卫：Drop 时恢复进入前的值。
///
/// 线程池线程会被复用，任务结束必须还原，否则下一条任务会读到上一条连接的变量。
pub struct SessionScopeGuard {
    previous: Option<HashMap<String, Value>>,
}

impl Drop for SessionScopeGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        SESSION_SCOPE.with(|s| *s.borrow_mut() = previous);
    }
}

/// 在当前线程安装会话变量快照；返回的守卫离开作用域时恢复进入前的值。
pub fn enter_session_scope(vars: HashMap<String, Value>) -> SessionScopeGuard {
    let previous = SESSION_SCOPE.with(|s| s.replace(Some(vars)));
    SessionScopeGuard { previous }
}

/// 静态槽名（赋值键 / 循环变量）：不含动态插值、指针、类成员，也不含多值解构的逗号。
pub fn is_static_var_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            !matches!(
                c,
                '%' | '$' | '*' | '.' | '[' | ']' | ',' | ' ' | '\t' | '\r' | '\n'
            )
        })
}

/// 输出行 %名字% 可安全按槽渲染的名字。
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
            | "适配版本"
            | "本机IP"
            | "工作目录"
            | "程序目录"
            | "时间戳"
            | "毫秒时间戳"
            | "微秒时间戳"
            | "纳秒时间戳"
    )
}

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

/// 属性访问器：读块/写块正文（None 表示缺该块），写块附带源码行号。
#[derive(Clone, Debug, Default)]
pub struct PropAccessor {
    pub read: Option<Vec<String>>,
    pub write: Option<Vec<String>>,
    pub write_lines: Vec<i64>,
}

pub struct Val {
    fast: Mutex<FastVars>,
    obj: Mutex<HashMap<String, Value>>,
    objlock: Mutex<HashSet<String>>,
    once: Mutex<HashSet<String>>,
    class: Mutex<Option<Arc<HashMap<String, Arc<Val>>>>>,
    class_set: AtomicBool,
    self_class: Mutex<Option<Arc<crate::model::ClassInstance>>>,
    class_name: Mutex<Option<String>>,
    props: Mutex<Option<Arc<HashMap<String, PropAccessor>>>>,
    statics: Mutex<Vec<String>>,
    accessor_depth: AtomicUsize,
    /// 词法作用域父帧。**弱引用**：父帧 → 子帧（`scopes` / `obj` / `class`）是强引用，
    /// 子帧 → 父帧若也用 `Arc` 就形成环，实例根与库模块会互相续命、永不释放。
    /// 正常查找时父帧一定被调用栈 / 实例表持有，`upgrade` 不会失败。
    parent: Mutex<Option<Weak<Val>>>,
    native: Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>,
    module: AtomicBool,
    call_frame: AtomicBool,
    /// 赋值专用外层帧（同 `parent`，弱引用）。
    assign_parent: Mutex<Option<Weak<Val>>>,
    scopes: Mutex<Vec<Arc<Val>>>,
    has_scopes: AtomicBool,
    /// 库名 → 库模块作用域：只供 `%库名.变量%` 显式读取，不参与裸名查找。
    modules: Mutex<Option<Arc<Vec<(String, Arc<Val>)>>>>,
    has_modules: AtomicBool,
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
            self_class: Mutex::new(None),
            class_name: Mutex::new(None),
            props: Mutex::new(None),
            statics: Mutex::new(Vec::new()),
            accessor_depth: AtomicUsize::new(0),
            parent: Mutex::new(None),
            native: Mutex::new(None),
            module: AtomicBool::new(false),
            call_frame: AtomicBool::new(false),
            assign_parent: Mutex::new(None),
            scopes: Mutex::new(Vec::new()),
            has_scopes: AtomicBool::new(false),
            modules: Mutex::new(None),
            has_modules: AtomicBool::new(false),
        }
    }

    pub fn arc() -> Arc<Val> {
        Arc::new(Val::new())
    }

    /// 原始读（按 ID，含一次性消费、块级作用域与外层帧链）。
    pub fn get_raw_id(&self, id: u32) -> Option<Value> {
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
        if let Some(v) = self.get_extra_self_by_id(id) {
            return Some(v);
        }
        if let Some(p) = self.parent() {
            if let Some(v) = p.get_raw_id(id) {
                return Some(v);
            }
        }
        None
    }

    /// 原始写（按 ID，不检查锁定）。
    pub fn set_raw_id(&self, id: u32, val: Value) {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        f.vals.insert(id, val);
    }

    /// 语言层 Set（按 ID，检查锁定；有块级作用域时写最内层块）。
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

    /// 写入本帧（忽略块级作用域；函数内新变量的落点）。
    pub fn set_base_id(&self, id: u32, val: Value) {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        if f.has_locked && f.locked.contains(&id) {
            return;
        }
        f.vals.insert(id, val);
    }

    /// 写入本帧（按名字，忽略块级作用域）。
    pub fn set_base_local(&self, key: &str, val: Value) {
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

    /// 判断槽内字符串是否等于 expected（不克隆值）。
    pub fn str_eq_id(&self, id: u32, expected: &str) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        matches!(f.vals.get(&id), Some(Value::Str(s)) if s == expected)
    }

    /// 判断槽内字符串是否包含任一 needle（只取一次锁）。
    pub fn str_contains_any_id(&self, id: u32, needles: &[&str]) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        match f.vals.get(&id) {
            Some(Value::Str(s)) => needles.iter().any(|n| s.contains(n)),
            _ => false,
        }
    }

    /// 仅按静态槽读取本帧值（不查字符串表、不沿外层帧链）。
    pub fn get_slot(&self, id: u32) -> Option<Value> {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        f.vals.get(&id).cloned()
    }

    /// 语言层赋值（按 ID）：块级作用域 / 本帧 / 外层帧已定义则写最近的定义处， 否则在最内层块（无块时本帧）定义。
    pub fn assign_id(&self, id: u32, val: Value) {
        if self.try_assign_id(id, &val) {
            return;
        }
        self.set_id(id, val);
    }

    /// 尝试写入最近的已定义帧（块级作用域 → 本帧 → 外层帧），未定义返回 false。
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

    /// 尝试写入本帧及块级作用域里已定义的名字（不沿外层帧链），未定义返回 false。
    pub fn try_assign_id_within_frame(&self, id: u32, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_own_id(id, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_own_id(id, val)
    }

    fn assign_if_defined_id(&self, id: u32, val: &Value) -> bool {
        if self.assign_if_defined_own_id(id, val) {
            return true;
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined_id(id, val),
            None => false,
        }
    }

    /// 只写本帧已定义的名字（不查外层帧）。
    fn assign_if_defined_own_id(&self, id: u32, val: &Value) -> bool {
        {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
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
        false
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

    /// 原始读（含一次性消费、块级作用域语义）。未命中再沿外层帧链查找，最后回退会话变量。
    pub fn get_raw_inner(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            return self.get_raw_id(id).or_else(|| session_scope_var_id(id));
        }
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
        if let Some(p) = self.parent() {
            if let Some(v) = p.get_raw_inner(key) {
                return Some(v);
            }
        }
        session_scope_var(key)
    }

    /// 原始写：写入本帧（定义/覆盖）。
    pub fn set_raw_inner(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.set_raw_id(id, val);
            return;
        }
        self.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// 语言层赋值：块级作用域 / 本帧 / 外层帧存在同名则写最近的定义处， 否则在最内层块（无块时本帧）定义。
    pub fn assign(&self, key: &str, val: Value) {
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
        self.set_local(key, val);
    }

    /// 尝试写入最近的已定义帧（块级作用域 → 本帧 → 外层帧），未定义返回 false。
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

    /// 尝试写入本帧及块级作用域里已定义的名字（不沿外层帧链），未定义返回 false。
    pub fn try_assign_within_frame(&self, key: &str, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_own(key, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_own(key, val)
    }

    /// 若本帧（或外层帧）已定义 key，则在最近的定义帧写入并返回 true。
    fn assign_if_defined(&self, key: &str, val: &Value) -> bool {
        if self.assign_if_defined_own(key, val) {
            return true;
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined(key, val),
            None => false,
        }
    }

    /// 只写本帧已定义的名字（不查外层帧）。
    fn assign_if_defined_own(&self, key: &str, val: &Value) -> bool {
        if self.objlock.lock().unwrap().contains(key) {
            return true;
        }
        // 变量可能已由静态槽（ID）持有，按名字查找时要同时命中 fast.vals，
        // 否则函数内 `x+:值` 会在调用帧新建同名局部变量，外层变量永远不更新。
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if f.has_locked && f.locked.contains(&id) {
                return true;
            }
            if f.vals.contains_key(&id) {
                f.vals.insert(id, val.clone());
                return true;
            }
        }
        if self.obj.lock().unwrap().contains_key(key) {
            self.obj
                .lock()
                .unwrap()
                .insert(key.to_string(), val.clone());
            return true;
        }
        false
    }

    /// 局部变量写入：有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
    pub fn set_local(&self, key: &str, val: Value) {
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

    /// GetRaw：以原始键读取。
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        self.get_raw_inner(key)
    }

    /// SetRaw：以原始键写入。
    pub fn set_raw(&self, key: &str, val: Value) {
        self.set_raw_inner(key, val);
    }

    /// Get：读本表。*p / p 按变量指针解引用（只认指针，不回退成 `*p` 字面键）。
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            return self.get(rest).and_then(|v| value_deref(&v));
        }
        self.get_raw_inner(key)
    }

    /// Set：有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
    pub fn set(&self, key: &str, val: Value) {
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

    /// SetInt64 等价（本实现用 Int 统一表示）。
    pub fn set_int64(&self, key: &str, val: i64) {
        self.set(key, Value::Int(val));
    }

    /// GetInt64：仅整数命中。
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

    /// GetAll：返回全部键值（含锁信息不导出），块级作用域覆盖本帧。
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

    /// 作用域基座：沿 parent 链向上，库内止于模块作用域，普通词库止于根帧。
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

    /// Has：不触发一次性消费；块级作用域优先。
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

    /// 只读本帧自身的静态槽（不查块级作用域 / 外层帧），一次性变量按读取消费。
    pub fn get_own_id(&self, id: u32) -> Option<Value> {
        let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        if f.has_once && f.once.remove(&id) {
            let v = f.vals.remove(&id);
            if f.once.is_empty() {
                f.has_once = false;
            }
            return v;
        }
        f.vals.get(&id).cloned()
    }

    /// 只读本帧自身的变量（静态槽或动态键名）。
    pub fn get_own(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            return self.get_own_id(id);
        }
        {
            let mut once = self.once.lock().unwrap();
            if once.contains(key) {
                once.remove(key);
                drop(once);
                return self.obj.lock().unwrap().remove(key);
            }
        }
        self.obj.lock().unwrap().get(key).cloned()
    }

    /// SetOnce：写入一次性变量，读取一次后销毁。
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

    /// SetLock：设置锁定状态。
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

    /// Reset：清空后以给定键值重置。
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

    /// Add：字符串追加（非字符串则覆盖）。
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
        *self.self_class.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.class_name.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.parent.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.has_scopes.store(false, Ordering::Relaxed);
        *self.modules.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.has_modules.store(false, Ordering::Relaxed);
        self.module.store(false, Ordering::Relaxed);
        self.call_frame.store(false, Ordering::Relaxed);
    }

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

    /// 挂载一个外部原生对象（如画布）。生命周期随本 Val。
    pub fn set_native(&self, obj: Arc<dyn std::any::Any + Send + Sync>) {
        *self.native.lock().unwrap() = Some(obj);
    }

    /// 取原生对象载荷（共享同一 Arc，不复制内容）。
    pub fn native_arc(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.native.lock().unwrap().clone()
    }

    /// 清空原生对象载荷：显式关闭句柄时释放底层连接 / 文件。
    pub fn clear_native(&self) {
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// 设置当前方法所属实例（引擎内部使用；脚本不可写）。
    pub fn set_self_class(&self, c: Option<Arc<crate::model::ClassInstance>>) {
        *self.self_class.lock().unwrap() = c;
    }

    /// 当前方法所属实例（自己）。
    pub fn self_class(&self) -> Option<Arc<crate::model::ClassInstance>> {
        self.self_class.lock().unwrap().clone()
    }

    /// 设置所属类名（引擎内部使用；脚本不可写）。显式携带，避免靠 dic_funcs Arc 同一性反查类名。
    pub fn set_class_name(&self, name: Option<String>) {
        *self.class_name.lock().unwrap() = name;
    }

    /// 所属类名。
    pub fn class_name(&self) -> Option<String> {
        self.class_name.lock().unwrap().clone()
    }

    /// 设置属性访问器表（引擎内部使用；实例在构造时从类定义继承）。
    pub fn set_props(&self, props: Arc<HashMap<String, PropAccessor>>) {
        *self.props.lock().unwrap() = Some(props);
    }

    /// 属性访问器表。
    pub fn props(&self) -> Option<Arc<HashMap<String, PropAccessor>>> {
        self.props.lock().unwrap().clone()
    }

    /// 单个属性的访问器。
    pub fn prop(&self, name: &str) -> Option<PropAccessor> {
        let p = self.props.lock().unwrap();
        p.as_ref().and_then(|m| m.get(name).cloned())
    }

    /// 写本帧自有存储：绕过块级作用域与锁定（属性写块/字段 直写用）。
    pub fn set_field(&self, key: &str, val: Value) {
        self.write_local_own(key, val);
    }

    /// 设置静态成员名集合（引擎内部使用）。
    pub fn set_statics(&self, names: Vec<String>) {
        *self.statics.lock().unwrap() = names;
    }

    /// 静态成员名集合。
    pub fn statics(&self) -> Vec<String> {
        self.statics.lock().unwrap().clone()
    }

    /// 进入属性访问器（防递归：读块/写块内部再读同一属性时直接取底层值）。
    pub fn enter_accessor(&self) {
        self.accessor_depth.fetch_add(1, Ordering::Relaxed);
    }

    /// 退出属性访问器。
    pub fn leave_accessor(&self) {
        self.accessor_depth.fetch_sub(1, Ordering::Relaxed);
    }

    /// 当前是否已在属性访问器内部。
    pub fn in_accessor(&self) -> bool {
        self.accessor_depth.load(Ordering::Relaxed) > 0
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

    /// Clone：深拷贝变量表（快照）。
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
        *nv.native.lock().unwrap() = self.native.lock().unwrap().clone();
        *nv.class_name.lock().unwrap() = self.class_name.lock().unwrap().clone();
        if self.has_scopes.load(Ordering::Relaxed) {
            for s in self.scopes.lock().unwrap().iter() {
                for (k, v) in s.get_all() {
                    nv.set_raw(&k, deep_copy(&v));
                }
            }
        }
        nv.set_module(self.is_module());
        Arc::new_cyclic(|_| nv)
    }

    /// 设置词法作用域父帧（只保存弱引用，不延长父帧寿命）。
    ///
    /// 忽略「把自己设成自己的父帧」：`get_raw_id_chain` / `get_raw_inner` 沿父链
    /// 递归查找，自引用会无限递归直接打爆线程栈（栈溢出不可捕获）。
    /// 触发场景：异步任务的帧直接挂在库模块上，此时 `root()` 就是模块本身，
    /// 执行器 / 执行词库函数再把「所属库模块」设成 root 的父帧就会自指。
    pub fn set_parent(&self, parent: Option<Arc<Val>>) {
        if let Some(p) = parent.as_ref() {
            if std::ptr::eq(Arc::as_ptr(p), self as *const Val) {
                // 自指是无意义且致命的：保持原父帧不变。
                return;
            }
        }
        *self.parent.lock().unwrap_or_else(|e| e.into_inner()) =
            parent.as_ref().map(Arc::downgrade);
    }

    /// 词法作用域父帧。父帧已释放时返回 `None`。
    pub fn parent(&self) -> Option<Arc<Val>> {
        self.parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// 是否存在仍存活的词法作用域父帧（弱引用已失效时视为没有父帧）。
    pub fn has_parent(&self) -> bool {
        self.parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|w| w.strong_count() > 0)
    }

    /// 最内层块级作用域（无块时 None）。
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

    /// 变量绑定的真实所属帧：块级作用域 → 本帧 → 赋值 / 词法外层链。
    ///
    /// 取地址时用它确定槽位，避免指针写入再按名字重新解析到别的帧。
    pub fn owner_of(self: &Arc<Self>, key: &str) -> Option<Arc<Val>> {
        if let Some(scope) = self.scope_owning(key) {
            return Some(scope);
        }
        if self.has_own(key) {
            return Some(self.clone());
        }
        let mut cur = self.next_assign_frame();
        let mut depth = 0usize;
        while let Some(frame) = cur {
            depth += 1;
            if depth > 128 {
                return None;
            }
            if let Some(scope) = frame.scope_owning(key) {
                return Some(scope);
            }
            if frame.has_own(key) {
                return Some(frame);
            }
            cur = frame.next_assign_frame();
        }
        None
    }

    /// 压入一个块级作用域并返回当前深度。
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

    /// 截断块级作用域到指定深度（break / 跳行 等跳转后复位）。
    pub fn truncate_scopes(&self, depth: usize) {
        let mut scopes = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        if scopes.len() > depth {
            scopes.truncate(depth);
        }
        self.has_scopes.store(!scopes.is_empty(), Ordering::Relaxed);
    }

    /// 挂载「库名 → 库模块作用域」映射（根帧专用）：只用于 `%库名.变量%` 显式读取。
    pub fn set_modules(&self, mods: Vec<(String, Arc<Val>)>) {
        let on = !mods.is_empty();
        *self.modules.lock().unwrap_or_else(|e| e.into_inner()) =
            if on { Some(Arc::new(mods)) } else { None };
        self.has_modules.store(on, Ordering::Relaxed);
    }

    /// 按库名取库模块作用域（不存在返回 None）。
    pub fn module_named(&self, name: &str) -> Option<Arc<Val>> {
        if !self.has_modules.load(Ordering::Relaxed) {
            return None;
        }
        let mods = self
            .modules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        mods.iter()
            .find(|(n, _)| n == name)
            .map(|(_, m)| m.clone())
    }

    /// 沿 parent 链查找「库名 → 库模块」绑定（挂载在根帧上）。
    pub fn module_named_chain(&self, name: &str) -> Option<Arc<Val>> {
        if let Some(m) = self.module_named(name) {
            return Some(m);
        }
        let mut cur = self.parent();
        let mut depth = 0usize;
        while let Some(v) = cur {
            depth += 1;
            if depth > 128 {
                return None;
            }
            if let Some(m) = v.module_named(name) {
                return Some(m);
            }
            cur = v.parent();
        }
        None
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

    /// 设置赋值专用外层帧（None 时回退 parent；只保存弱引用）。
    pub fn set_assign_parent(&self, p: Option<Arc<Val>>) {
        *self.assign_parent.lock().unwrap() = p.as_ref().map(Arc::downgrade);
    }

    /// 赋值专用外层帧；已释放时返回 `None`。
    pub fn assign_parent(&self) -> Option<Arc<Val>> {
        self.assign_parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// 取赋值链上的下一帧。
    fn next_assign_frame(&self) -> Option<Arc<Val>> {
        let weak = self.assign_parent.lock().unwrap().clone();
        weak.and_then(|w| w.upgrade())
            .or_else(|| self.parent())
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

/// 进程级全局变量（版本等），只读共享。
pub fn global_var() -> &'static Arc<Val> {
    static GLOBAL_VARS: OnceLock<Arc<Val>> = OnceLock::new();
    GLOBAL_VARS.get_or_init(Val::arc)
}

/// 当前租户在全局变量表中的隔离键；无租户时返回 None。
///
/// 用 U+001F 作分隔符，普通词库键不会包含它；宿主启动项（版本等）
/// 直接用 global_var() 写入无前缀的全局键，租户读取时仍可回退到全局。
fn tenant_global_key(key: &str) -> Option<String> {
    crate::tenant::current().map(|id| format!("\u{1f}tenant\u{1f}{}\u{1f}{}", id.as_str(), key))
}

// 宿主会话的变量覆盖层（线程局部）。
//
// 为什么需要它：`$世界.方法$` 的接收者在运行期是按名字查全局变量的。
// 如果两个宿主会话注册了同名类，全局变量只会留下最后一个 —— 会话隔离
// 就必须在这里再挡一层。作用域只在 `NebulaHostRun` 内部生效，退出即恢复，
// 不写任何全局状态。
thread_local! {
    static HOST_VARS: std::cell::RefCell<Option<std::sync::Arc<std::collections::HashMap<String, Value>>>> =
        const { std::cell::RefCell::new(None) };
}

struct HostVarsGuard(
    Option<std::sync::Arc<std::collections::HashMap<String, Value>>>,
);

impl Drop for HostVarsGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        HOST_VARS.with(|c| *c.borrow_mut() = prev);
    }
}

/// 在当前线程内把一组变量盖在全局变量之上执行 `f`；panic 时也会恢复。
pub fn with_host_vars<R>(
    vars: std::sync::Arc<std::collections::HashMap<String, Value>>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = HOST_VARS.with(|c| c.borrow_mut().replace(vars));
    let _guard = HostVarsGuard(prev);
    f()
}

/// 读取全局变量：宿主会话覆盖层 → 当前租户分区 → 全局。
pub fn get_global_var(key: &str) -> Option<Value> {
    if let Some(v) = HOST_VARS.with(|c| {
        c.borrow()
            .as_ref()
            .and_then(|m| m.get(key))
            .cloned()
    }) {
        return Some(v);
    }
    if let Some(scoped) = tenant_global_key(key) {
        if let Some(v) = global_var().get_raw_inner(&scoped) {
            return Some(v);
        }
    }
    global_var().get_raw_inner(key)
}

/// 全局变量：租户内写入租户分区，无租户时写全局。
pub fn set_global_var(key: &str, val: Value) {
    match tenant_global_key(key) {
        Some(scoped) => global_var().set_raw_inner(&scoped, val),
        None => global_var().set_raw_inner(key, val),
    }
}

#[derive(Clone)]
pub struct DicVal {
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

    /// Get：沿作用域链读取；仍未命中回退进程级全局变量。
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            return self.get(rest).and_then(|v| value_deref(&v));
        }
        self.scope
            .get_raw_inner(key)
            .or_else(|| get_global_var(key))
    }

    /// 按静态槽 ID 读取（沿作用域链，全局变量兜底），语义同 [Self::get]。
    pub fn get_id(&self, id: u32) -> Option<Value> {
        self.scope
            .get_raw_id(id)
            .or_else(|| name_of_id(id).and_then(|name| get_global_var(&name)))
    }

    /// 整数快读：作用域链命中 Int 时直接返回；非 Int 返回 None 交回通用路径。
    pub fn get_int_id(&self, id: u32) -> Option<i64> {
        match self.scope.get_raw_id(id) {
            Some(Value::Int(n)) => Some(n),
            _ => None,
        }
    }

    /// GetAll：整条作用域链合并（内层覆盖外层）。
    pub fn get_all(&self) -> HashMap<String, Value> {
        self.scope.get_all_chain()
    }

    /// GetInt64：沿作用域链读取。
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

}
