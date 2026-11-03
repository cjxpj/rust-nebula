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
    Map(Arc<IndexMap<String, Value>>),
    Class(Arc<ClassInstance>),
    Func(Arc<FuncBox>),
    Ptr(Arc<PtrRef>),
    Time(chrono::DateTime<chrono::Local>),
    Error(Arc<ErrorValue>),
    /// 后台任务句柄（`变量: #: 语句` 创建），文本形态为 `任务#<id>`。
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
            Value::Decimal(d) => crate::decimal::to_json(d),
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
        Value::Ptr(p) => match &**p {
            PtrRef::Var { val, name } => val.upgrade().and_then(|v| v.get_raw_inner(name)),
            PtrRef::Func { .. } => None,
        },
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

/// 静态槽名（赋值键 / 循环变量）：不含动态插值、指针、类成员、线程变量形式，也不含多值解构的逗号。
pub fn is_static_var_name(name: &str) -> bool {
    !name.is_empty()
        && thread_var_name(name).is_none()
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
            | "应用目录"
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
    thread: Mutex<Option<Arc<Val>>>,
    self_class: Mutex<Option<Arc<crate::model::ClassInstance>>>,
    class_name: Mutex<Option<String>>,
    private_members: Mutex<Vec<String>>,
    props: Mutex<Option<Arc<HashMap<String, PropAccessor>>>>,
    statics: Mutex<Vec<String>>,
    accessor_depth: AtomicUsize,
    parent: Mutex<Option<Arc<Val>>>,
    native: Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>,
    module: AtomicBool,
    call_frame: AtomicBool,
    assign_parent: Mutex<Option<Arc<Val>>>,
    scopes: Mutex<Vec<Arc<Val>>>,
    has_scopes: AtomicBool,
    imports: Mutex<Option<Arc<Vec<Arc<Val>>>>>,
    has_imports: AtomicBool,
}

impl Default for Val {
    fn default() -> Self {
        Self::new()
    }
}

/// 库模块里可被引入方按裸名读写的键：排除执行上下文 / 生命周期内部变量。
fn import_visible_key(key: &str) -> bool {
    if key.starts_with('_') {
        return false;
    }
    match key {
        "库名" | "库短名" | "库作者" | "库目录" | "触发" | "触发词" | "报错" | "当前行" =>
        {
            return false;
        }
        _ => {}
    }
    if let Some(rest) = key
        .strip_prefix("参数")
        .or_else(|| key.strip_prefix("括号"))
    {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    true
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
            imports: Mutex::new(None),
            has_imports: AtomicBool::new(false),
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
        let parent = self.parent.lock().unwrap().clone();
        if let Some(p) = parent {
            if let Some(v) = p.get_raw_id(id) {
                return Some(v);
            }
        }
        self.import_raw_id(id)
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

    /// 判断槽内字符串是否等于 expected（不克隆值）。
    pub fn str_eq_id(&self, id: u32, expected: &str) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        matches!(f.vals.get(&id), Some(Value::Str(s)) if s == expected)
    }

    /// 判断槽内字符串是否包含 needle（不克隆值）。
    pub fn str_contains_id(&self, id: u32, needle: &str) -> bool {
        let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
        matches!(f.vals.get(&id), Some(Value::Str(s)) if s.contains(needle))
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

    fn assign_if_defined_id(&self, id: u32, val: &Value) -> bool {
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
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined_id(id, val),
            None => self.assign_import_id(id, val),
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

    /// 原始读（含一次性消费、块级作用域语义）。未命中再沿外层帧链查找。
    pub fn get_raw_inner(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            return self.get_raw_id(id);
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
        let parent = self.parent.lock().unwrap().clone();
        if let Some(p) = parent {
            if let Some(v) = p.get_raw_inner(key) {
                return Some(v);
            }
        }
        self.import_raw(key)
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

    /// 若本帧或外层帧已定义 key，则在最近的定义帧写入并返回 true。
    fn assign_if_defined(&self, key: &str, val: &Value) -> bool {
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
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined(key, val),
            None => self.assign_import(key, val),
        }
    }

    /// 局部变量写入：线程变量走线程存储；有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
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

    /// GetRaw：以原始键读取。
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        self.get_raw_inner(key)
    }

    /// SetRaw：以原始键写入。
    pub fn set_raw(&self, key: &str, val: Value) {
        self.set_raw_inner(key, val);
    }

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
        global_var()
            .get_raw_inner(key)
            .or_else(|| get_system_var(key))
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

    /// Get：线程变量走线程存储，否则读本表。*p / p 按变量指针解引用。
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

    /// Set：线程变量走线程存储；有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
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

    /// SetObj：在键对应的对象内设置子键。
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

    /// AddObjs：向键对应的对象数组追加。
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

    /// NewObj：批量写入。
    pub fn new_obj(&self, val: HashMap<String, Value>) {
        for (k, v) in val {
            self.write_local_unchecked(&k, v);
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

    /// HeaderAdd：字符串前插。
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
        *self.imports.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.has_imports.store(false, Ordering::Relaxed);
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

    /// 设置私有成员名集合（引擎内部使用；脚本不可读写、也不进 get_all）。
    pub fn set_private_members(&self, members: Vec<String>) {
        *self.private_members.lock().unwrap() = members;
    }

    /// 私有成员名集合。
    pub fn private_members(&self) -> Vec<String> {
        self.private_members.lock().unwrap().clone()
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

    /// 名是否为静态成员。
    pub fn is_static(&self, name: &str) -> bool {
        self.statics.lock().unwrap().iter().any(|x| x == name)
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
        *nv.thread.lock().unwrap() = self.thread.lock().unwrap().clone();
        *nv.native.lock().unwrap() = self.native.lock().unwrap().clone();
        *nv.class_name.lock().unwrap() = self.class_name.lock().unwrap().clone();
        *nv.private_members.lock().unwrap() = self.private_members.lock().unwrap().clone();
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

    /// 设置词法作用域父帧。
    pub fn set_parent(&self, parent: Option<Arc<Val>>) {
        *self.parent.lock().unwrap() = parent;
    }

    /// 词法作用域父帧。
    pub fn parent(&self) -> Option<Arc<Val>> {
        self.parent.lock().unwrap().clone()
    }

    /// 是否存在词法作用域父帧（不克隆 Arc）。
    pub fn has_parent(&self) -> bool {
        self.parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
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

    /// 挂载导入库的模块作用域（根帧专用）：裸变量名可读写这些模块中唯一的同名变量。
    pub fn set_imports(&self, mods: Vec<Arc<Val>>) {
        let mods: Vec<Arc<Val>> = mods
            .into_iter()
            .filter(|m| !std::ptr::eq(Arc::as_ptr(m), self))
            .collect();
        let on = !mods.is_empty();
        *self.imports.lock().unwrap_or_else(|e| e.into_inner()) =
            if on { Some(Arc::new(mods)) } else { None };
        self.has_imports.store(on, Ordering::Relaxed);
    }

    fn imports_snapshot(&self) -> Option<Arc<Vec<Arc<Val>>>> {
        if !self.has_imports.load(Ordering::Relaxed) {
            return None;
        }
        self.imports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 唯一持有该名字的导入模块；多个库同名时不暴露，避免静默串库。
    pub fn import_owning(&self, key: &str) -> Option<Arc<Val>> {
        if !import_visible_key(key) {
            return None;
        }
        let mods = self.imports_snapshot()?;
        let mut found: Option<Arc<Val>> = None;
        for m in mods.iter() {
            if m.has_own(key) {
                if found.is_some() {
                    return None;
                }
                found = Some(m.clone());
            }
        }
        found
    }

    fn import_raw_id(&self, id: u32) -> Option<Value> {
        let name = name_of_id(id)?;
        let owner = self.import_owning(&name)?;
        owner.get_raw_id_chain(id)
    }

    fn import_raw(&self, key: &str) -> Option<Value> {
        let owner = self.import_owning(key)?;
        owner.get_raw_inner(key)
    }

    fn assign_import_id(&self, id: u32, val: &Value) -> bool {
        let Some(name) = name_of_id(id) else {
            return false;
        };
        let Some(owner) = self.import_owning(&name) else {
            return false;
        };
        if crate::strict::enabled() {
            crate::strict::note_scope_violation(&name);
            return false;
        }
        owner.assign_if_defined_id(id, val)
    }

    fn assign_import(&self, key: &str, val: &Value) -> bool {
        let Some(owner) = self.import_owning(key) else {
            return false;
        };
        if crate::strict::enabled() {
            crate::strict::note_scope_violation(key);
            return false;
        }
        owner.assign_if_defined(key, val)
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

    /// 设置赋值专用外层帧（None 时回退 parent）。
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

/// 线程变量名规范化：_名_ / __名__ → 去掉一层下划线。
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

thread_local! {
    /// 真正的线程局部变量表：每个 OS 线程（HTTP 连接线程、定时任务线程等）各自一份。
    static THREAD_VARS: Arc<Val> = Val::arc();
}

/// 进程级系统变量（版本等），只读共享；与用户可写的线程变量分开。
pub fn system_var() -> &'static Arc<Val> {
    static SYS: OnceLock<Arc<Val>> = OnceLock::new();
    SYS.get_or_init(Val::arc)
}

/// 当前线程的变量表。
pub fn global_var() -> Arc<Val> {
    THREAD_VARS.with(|v| v.clone())
}

/// 当前租户在系统变量表中的隔离键；无租户时返回 None。
///
/// 用 U+001F 作分隔符，普通词库键不会包含它；宿主启动项（版本等）
/// 直接用 system_var() 写入无前缀的全局键，租户读取时仍可回退到全局。
fn tenant_system_key(key: &str) -> Option<String> {
    crate::tenant::current().map(|id| format!("\u{1f}tenant\u{1f}{}\u{1f}{}", id.as_str(), key))
}

/// 读取系统变量：先看当前租户分区，再回退到全局（版本等）。
pub fn get_system_var(key: &str) -> Option<Value> {
    if let Some(scoped) = tenant_system_key(key) {
        if let Some(v) = system_var().get_raw_inner(&scoped) {
            return Some(v);
        }
    }
    system_var().get_raw_inner(key)
}

/// 系统变量：租户内写入租户分区，无租户时写全局。
pub fn set_system_var(key: &str, val: Value) {
    match tenant_system_key(key) {
        Some(scoped) => system_var().set_raw_inner(&scoped, val),
        None => system_var().set_raw_inner(key, val),
    }
}

/// 设置线程变量（原始键）。
pub fn set_thread_var_raw(key: &str, val: Value) {
    global_var().set_raw_inner(key, val);
}

/// 读取线程变量（原始键），找不到时回退到进程级系统变量。
pub fn get_thread_var_raw(key: &str) -> Option<Value> {
    global_var()
        .get_raw_inner(key)
        .or_else(|| get_system_var(key))
}

/// 删除线程变量。
pub fn delete_thread_var(key: &str) {
    global_var().remove_key(key);
}

/// 清空当前线程的全部线程变量。
pub fn clear_thread_vars() {
    global_var().clear();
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

    /// Get：沿作用域链读取；仍未命中按原样名读线程变量（不限 _ 开头结尾）。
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
        root.get_thread(key)
    }

    /// 按静态槽 ID 读取（沿作用域链，线程变量兜底），语义同 [Self::get]。
    pub fn get_id(&self, id: u32) -> Option<Value> {
        self.scope
            .get_raw_id(id)
            .or_else(|| self.scope.get_thread_by_id(id))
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

    /// 以新的当前帧复用同一作用域基座。
    pub fn with_p(&self, p: Arc<Val>) -> DicVal {
        if p.parent().is_none() {
            p.set_parent(Some(self.root()));
        }
        DicVal { scope: p }
    }
}
