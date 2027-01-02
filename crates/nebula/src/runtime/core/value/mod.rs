//! 运行期值模型：Value / Val、作用域槽位与全局变量。

use std::collections::{HashMap, HashSet};

use std::hash::{BuildHasherDefault, Hasher};

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use bigdecimal::Zero;
use indexmap::IndexMap;

use crate::runtime::core::model::{ClassInstance, FuncBox};

/// 数值构造输入：支持整数、f64 与 BigDecimal。
pub trait IntoNumber {
    fn into_decimal(self) -> bigdecimal::BigDecimal;
}

impl IntoNumber for bigdecimal::BigDecimal {
    fn into_decimal(self) -> bigdecimal::BigDecimal {
        self
    }
}

impl IntoNumber for f64 {
    fn into_decimal(self) -> bigdecimal::BigDecimal {
        crate::runtime::core::value::number::from_f64_lossy(self)
    }
}

impl IntoNumber for f32 {
    fn into_decimal(self) -> bigdecimal::BigDecimal {
        crate::runtime::core::value::number::from_f64_lossy(self as f64)
    }
}

macro_rules! impl_into_number_int {
    ($($t:ty),*) => {$(
        impl IntoNumber for $t {
            fn into_decimal(self) -> bigdecimal::BigDecimal {
                bigdecimal::BigDecimal::from(self)
            }
        }
    )*};
}
impl_into_number_int!(i8, i16, i32, i64, u8, u16, u32, u64, i128, u128);

impl IntoNumber for isize {
    fn into_decimal(self) -> bigdecimal::BigDecimal {
        bigdecimal::BigDecimal::from(self as i64)
    }
}

impl IntoNumber for usize {
    fn into_decimal(self) -> bigdecimal::BigDecimal {
        bigdecimal::BigDecimal::from(self as u64)
    }
}

#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(bigdecimal::BigDecimal),
    Str(String),
    Bytes(Arc<Vec<u8>>),
    /// 共享有序列表（`[]`）：赋值 / 传参 / 异步任务共享同一句柄。
    List(Arc<collection::SharedList>),
    /// 参数组（元组）：变长参数 `...名称` 收集出的只读序列，JSON 视图等同数组。
    Tuple(Arc<Vec<Value>>),
    /// 共享有序映射（`{}`）：赋值 / 传参 / 异步任务共享同一句柄。
    Map(Arc<collection::SharedMap>),
    Class(Arc<ClassInstance>),
    Func(Arc<FuncBox>),
    Ptr(Arc<PtrRef>),
    Time(chrono::DateTime<chrono::Local>),
    Error(Arc<ErrorValue>),
    /// 结果值：`$成功 值$` / `$失败 ...$` 构造，配合 `$?函数$` 传播。
    Result(Arc<ResultValue>),
    /// 后台任务对象（`异步=变量:语句` 创建），按对象引用传递。
    Task(Arc<crate::runtime::state::task::TaskHandle>),
    /// 上下文对象（Go 风格 ctx）：取消/超时/请求级键值树，按对象引用传递。
    Ctx(Arc<crate::runtime::state::context::ContextNode>),
}

/// 结果值：`成功` 携带内部值，`失败` 携带结构化错误对象。
#[derive(Clone, Debug)]
pub struct ResultValue {
    pub ok: bool,
    pub value: Value,
    pub error: Option<Arc<ErrorValue>>,
}

impl ResultValue {
    /// 构造成功结果。
    pub fn ok(value: Value) -> Arc<ResultValue> {
        Arc::new(ResultValue {
            ok: true,
            value,
            error: None,
        })
    }

    /// 构造失败结果（错误类型按内建词表归一）。
    pub fn fail(err: Arc<ErrorValue>) -> Arc<ResultValue> {
        Arc::new(ResultValue {
            ok: false,
            value: Value::Null,
            error: Some(err),
        })
    }

    /// 失败结果取错误对象；成功结果返回 None。
    pub fn as_error(&self) -> Option<Arc<ErrorValue>> {
        if self.ok {
            None
        } else {
            self.error.clone()
        }
    }

    /// 文本展示：成功取内部值文本，失败取错误文本。
    pub fn text(&self) -> String {
        if self.ok {
            crate::runtime::core::value::convert::any_to_string(&self.value)
        } else {
            self.error
                .as_ref()
                .map(|e| e.chain_text())
                .unwrap_or_default()
        }
    }

    /// 字段读取：`成功` / `值` / `错误` / `类型`；失败时访问 `值` 返回「类型」错误值。
    pub fn field(&self, key: &str) -> Option<Value> {
        match key {
            "成功" => Some(Value::Bool(self.ok)),
            "值" => Some(if self.ok {
                self.value.clone()
            } else {
                Value::Error(Arc::new(ErrorValue::new(
                    error_kind::TYPE,
                    "失败结果没有值，请先检查 成功",
                )))
            }),
            "错误" => Some(match &self.error {
                Some(e) if !self.ok => Value::Error(e.clone()),
                _ => Value::Null,
            }),
            "类型" => Some(Value::Str("结果".to_string())),
            _ => None,
        }
    }

    /// JSON 视图：`{"成功": bool, "值": ...}` 或 `{"成功": false, "错误": {...}}`。
    pub fn to_json(&self) -> serde_json::Value {
        let mut o = serde_json::Map::new();
        o.insert(
            "成功".to_string(),
            serde_json::Value::Bool(self.ok),
        );
        if self.ok {
            o.insert(
                "值".to_string(),
                crate::runtime::core::value::convert::value_to_json(&self.value),
            );
        } else if let Some(e) = &self.error {
            o.insert("错误".to_string(), e.to_json());
        }
        serde_json::Value::Object(o)
    }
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
            kind: error_kind::normalize(&kind.into()),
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
                    m.insert("行号".to_string(), Value::number(f.line as f64));
                    Value::map(m)
                })
                .collect(),
        )
    }

    /// 面向用户的文本：运行时错误只显示信息，其它类型加「类型：」前缀。
    pub fn text(&self) -> String {
        let kind = self.kind.trim();
        if kind.is_empty()
            || kind == "运行时"
            || (kind == error_kind::PERMISSION && self.message.starts_with("权限不足"))
        {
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
                details.insert(k.clone(), crate::runtime::core::value::convert::json_to_value(v));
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
    /// `*变量:初值` 创建的指针变量自带目标槽位，不依赖任何执行帧存活。
    Cell {
        value: Arc<Mutex<Value>>,
    },
    Func {
        file: String,
        trigger: String,
        #[allow(clippy::type_complexity)]
        cache: Arc<Mutex<Option<(String, Arc<crate::runtime::core::model::BuildValue>)>>>,
    },
}

impl std::fmt::Debug for PtrRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtrRef::Var { name, .. } => write!(f, "PtrVar({name})"),
            PtrRef::Cell { .. } => write!(f, "PtrCell"),
            PtrRef::Func { file, trigger, .. } => write!(f, "PtrFunc({file}#{trigger})"),
        }
    }
}

impl PtrRef {
    /// 是否为可读写的变量 / 自有槽位指针（函数指针返回 false）。
    pub fn is_var_ptr(&self) -> bool {
        matches!(self, PtrRef::Var { .. } | PtrRef::Cell { .. })
    }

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
            PtrRef::Cell { value } => Some(value.lock().unwrap_or_else(|e| e.into_inner()).clone()),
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
            PtrRef::Cell { value: cell } => {
                *cell.lock().unwrap_or_else(|e| e.into_inner()) = value;
                true
            }
            PtrRef::Func { .. } => false,
        }
    }

    /// 按词库文件共享的函数指针编译缓存。
    #[allow(clippy::type_complexity)]
    pub fn shared_cache(file: &str) -> Arc<Mutex<Option<(String, Arc<crate::runtime::core::model::BuildValue>)>>> {
        #[allow(clippy::type_complexity)]
        static MAP: OnceLock<
            Mutex<HashMap<String, Weak<Mutex<Option<(String, Arc<crate::runtime::core::model::BuildValue>)>>>>>,
        > = OnceLock::new();
        let key = file.replace('\\', "/");
        let mut map = MAP
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(c) = map.get(&key).and_then(|w| w.upgrade()) {
            return c;
        }
        if map.len() >= 64 {
            map.retain(|_, w| w.strong_count() > 0);
        }
        let c = Arc::new(Mutex::new(None));
        map.insert(key, Arc::downgrade(&c));
        c
    }
}

impl Value {
    /// 唯一数值构造器：把 `-0` 归一为 `0`。
    pub fn number<T: IntoNumber>(v: T) -> Value {
        let v = v.into_decimal();
        if v.is_zero() {
            Value::Number(bigdecimal::BigDecimal::zero())
        } else {
            Value::Number(v)
        }
    }
    pub fn map_empty() -> Value {
        Value::Map(collection::SharedMap::empty())
    }
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(collection::SharedList::from_vec(items))
    }
    pub fn tuple(items: Vec<Value>) -> Value {
        Value::Tuple(Arc::new(items))
    }
    pub fn map(items: IndexMap<String, Value>) -> Value {
        Value::Map(collection::SharedMap::from_map(items))
    }
    pub fn is_tuple(&self) -> bool {
        matches!(self, Value::Tuple(_))
    }
    /// 值 → JSON（供插件/控制面板序列化；不依赖 serde derive）。
    pub fn to_json(&self) -> serde_json::Value {
        self.to_json_at(0)
    }

    fn to_json_at(&self, depth: usize) -> serde_json::Value {
        if depth > 128 {
            return serde_json::Value::String("[循环]".to_string());
        }
        if is_func_list(self) {
            return serde_json::Value::String("[JSON{函数}]".to_string());
        }
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Number(n) => crate::runtime::core::value::number::to_json(n),
            Value::Str(s) => serde_json::Value::String(s.clone()),
            Value::Bytes(b) => serde_json::Value::String(String::from_utf8_lossy(b).to_string()),
            Value::Time(t) => serde_json::Value::String(t.format("%Y-%m-%d %H:%M:%S").to_string()),
            Value::List(items) => serde_json::Value::Array(
                items.iter().map(|v| v.to_json_at(depth + 1)).collect(),
            ),
            Value::Tuple(items) => serde_json::Value::Array(
                items.iter().map(|v| v.to_json_at(depth + 1)).collect(),
            ),
            Value::Map(m) => {
                let mut o = serde_json::Map::new();
                for (k, v) in m.iter() {
                    o.insert(k, v.to_json_at(depth + 1));
                }
                serde_json::Value::Object(o)
            }
            Value::Error(e) => e.to_json(),
            Value::Result(r) => r.to_json(),
            Value::Class(_) | Value::Func(_) => serde_json::Value::String("[对象]".to_string()),
            Value::Ptr(_) => serde_json::Value::String("[指针]".to_string()),
            Value::Task(_) => serde_json::Value::String("[任务]".to_string()),
            Value::Ctx(_) => serde_json::Value::String("[上下文]".to_string()),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

/// 函数列表在映射里的类型标记键：只有带该标记的映射才是库作用域函数列表。
pub const FUNC_LIST_MARKER: &str = "\u{1}函数列表";
/// 目标库公开命名空间里保存 `//@注入 库名` 导出函数的内部键。
pub const LIB_EXPORTS_KEY: &str = "\u{1}注入导出";

/// 新建空的函数列表值。
pub fn func_list_empty() -> Value {
    let mut m = IndexMap::new();
    m.insert(FUNC_LIST_MARKER.to_string(), Value::Bool(true));
    Value::map(m)
}

/// 值是否为库作用域函数列表。
pub fn is_func_list(v: &Value) -> bool {
    matches!(v, Value::Map(m) if matches!(m.get(FUNC_LIST_MARKER), Some(Value::Bool(true))))
}

/// 读取函数列表里的指定索引（标记键不可读）。
pub fn func_list_get(v: &Value, key: &str) -> Option<Value> {
    if key == FUNC_LIST_MARKER {
        return None;
    }
    match v {
        Value::Map(m) if is_func_list(v) => m.get(key),
        _ => None,
    }
}

/// 向函数列表写入/替换指定索引，返回新的列表值；原值不是函数列表时返回 None。
pub fn func_list_insert(v: &Value, key: &str, item: Value) -> Option<Value> {
    if key == FUNC_LIST_MARKER || key.is_empty() {
        return None;
    }
    match v {
        Value::Map(m) if is_func_list(v) => {
            let mut mm = m.snapshot();
            mm.insert(key.to_string(), item);
            Some(Value::map(mm))
        }
        _ => None,
    }
}

/// 解引用一个值：变量指针返回其目标的当前值；其它值返回 None。
pub fn value_deref(v: &Value) -> Option<Value> {
    match v {
        Value::Ptr(p) => p.read_target(),
        _ => None,
    }
}

/// 透明读取：变量指针自动逐层解引用到目标值；函数指针与普通值原样返回。
pub fn transparent_value(mut v: Value) -> Value {
    for _ in 0..16 {
        let next = match &v {
            Value::Ptr(p) => p.read_target(),
            _ => None,
        };
        match next {
            Some(next) => v = next,
            None => break,
        }
    }
    v
}

/// 把指针值写入目标槽位前检查是否会形成循环引用（如 `*p:%&p%`），避免 Arc 环泄漏。
pub fn ptr_write_creates_cycle(target: &Arc<PtrRef>, value: &Value) -> bool {
    fn walk(
        v: &Value,
        target: &Arc<PtrRef>,
        seen: &mut HashSet<usize>,
        depth: usize,
    ) -> bool {
        if depth > 64 {
            return false;
        }
        match v {
            Value::Ptr(p) => {
                if Arc::ptr_eq(p, target) {
                    return true;
                }
                if !seen.insert(Arc::as_ptr(p) as usize) {
                    return false;
                }
                match p.read_target() {
                    Some(inner) => walk(&inner, target, seen, depth + 1),
                    None => false,
                }
            }
            Value::List(items) => items
                .iter()
                .any(|item| walk(&item, target, seen, depth + 1)),
            Value::Tuple(items) => {
                items.iter().any(|item| walk(item, target, seen, depth + 1))
            }
            Value::Map(map) => map
                .iter()
                .any(|(_, item)| walk(&item, target, seen, depth + 1)),
            _ => false,
        }
    }
    walk(value, target, &mut HashSet::new(), 0)
}

thread_local! {
    /// 当前线程的会话级变量（WS 连接注入的 `ws` / `访问数据`）。
    /// 库函数的调用帧父链只到库模块、走不到会话词库根，按名字读不到时回退到这里；
    /// 一个连接一个线程，连接结束时清空。
    static SESSION_SCOPE: std::cell::RefCell<Option<HashMap<String, Value>>> =
        const { std::cell::RefCell::new(None) };
}

/// 属性访问器：读块/写块正文（None 表示缺该块），写块附带源码行号。
#[derive(Clone, Debug, Default)]
pub struct PropAccessor {
    pub read: Option<Vec<String>>,
    pub write: Option<Vec<String>>,
    pub write_lines: Vec<i64>,
}

/// `Val` 的冷字段：普通变量帧很少用到，首次写入时再装箱分配，避免每个帧对象都背上全部锁与容器。
struct ValCold {
    obj: Mutex<HashMap<String, Value>>,
    objlock: Mutex<HashSet<String>>,
    once: Mutex<HashSet<String>>,
    #[allow(clippy::type_complexity)]
    class: Mutex<Option<Arc<HashMap<String, Arc<Val>>>>>,
    self_class: Mutex<Option<Arc<crate::runtime::core::model::ClassInstance>>>,
    class_name: Mutex<Option<String>>,
    props: Mutex<Option<Arc<HashMap<String, PropAccessor>>>>,
    statics: Mutex<Vec<String>>,
    native: Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>,
    /// 赋值专用外层帧（同 `parent`，弱引用）。
    assign_parent: Mutex<Option<Weak<Val>>>,
    scopes: Mutex<Vec<Arc<Val>>>,
    /// 库名 → 库模块作用域：只供 `%库名.变量%` 显式读取，不参与裸名查找。
    #[allow(clippy::type_complexity)]
    modules: Mutex<Option<Arc<Vec<(String, Arc<Val>)>>>>,
    /// 库模块里显式公开的变量名（`pub .变量` 声明）；默认私有。
    public_vars: Mutex<HashSet<String>>,
    /// 绑定级类型标注：变量名 → 声明的类型（`let x=数值:1` 等）；后续写入按此校验。
    var_types: Mutex<HashMap<String, Arc<crate::lang::types::Type>>>,
    /// 类实例字段 schema（`实例.字段=类型:值` 首次带类型写入时挂接）。
    field_schema: Mutex<Option<Arc<crate::runtime::core::value::struct_schema::StructSchema>>>,
}

impl ValCold {
    fn new() -> ValCold {
        ValCold {
            obj: Mutex::new(HashMap::new()),
            objlock: Mutex::new(HashSet::new()),
            once: Mutex::new(HashSet::new()),
            class: Mutex::new(None),
            self_class: Mutex::new(None),
            class_name: Mutex::new(None),
            props: Mutex::new(None),
            statics: Mutex::new(Vec::new()),
            native: Mutex::new(None),
            assign_parent: Mutex::new(None),
            scopes: Mutex::new(Vec::new()),
            modules: Mutex::new(None),
            public_vars: Mutex::new(HashSet::new()),
            var_types: Mutex::new(HashMap::new()),
            field_schema: Mutex::new(None),
        }
    }
}

pub struct Val {
    fast: Mutex<FastVars>,
    /// 冷字段按需分配（首次写入冷字段时才装箱）。
    cold: OnceLock<Box<ValCold>>,
    class_set: AtomicBool,
    accessor_depth: AtomicUsize,
    /// 词法作用域父帧。**弱引用**：父帧 → 子帧（`scopes` / `obj` / `class`）是强引用，
    /// 子帧 → 父帧若也用 `Arc` 就形成环，实例根与库模块会互相续命、永不释放。
    /// 正常查找时父帧一定被调用栈 / 实例表持有，`upgrade` 不会失败。
    parent: Mutex<Option<Weak<Val>>>,
    module: AtomicBool,
    call_frame: AtomicBool,
    has_scopes: AtomicBool,
    has_modules: AtomicBool,
}

impl Default for Val {
    fn default() -> Self {
        Self::new()
    }
}

/// 深拷贝值：类实例成员按值复制；`{}` / `[]` 共享可变句柄按引用保留（跨任务共享同一份数据）。
pub fn deep_copy(v: &Value) -> Value {
    match v {
        Value::Class(c) => Value::Class(Arc::new(ClassInstance {
            local_value: c.local_value.clone_deep(),
            dic_funcs: c.dic_funcs.clone(),
            fn_map: c.fn_map.clone(),
        })),
        _ => v.clone(),
    }
}

/// 结构复制：为 `{}` / `[]` 新建独立句柄并递归复制内容（`@结构体` / `@%变量%` 取值用）。
pub fn copy_value(v: &Value) -> Value {
    match v {
        Value::List(l) => Value::list(l.iter().map(|x| copy_value(&x)).collect()),
        Value::Map(m) => {
            let mut nm = IndexMap::with_capacity(m.len());
            for (k, val) in m.iter() {
                nm.insert(k, copy_value(&val));
            }
            match m.schema() {
                Some(schema) => {
                    Value::Map(collection::SharedMap::from_map_with_schema(nm, schema.clone()))
                }
                None => Value::map(nm),
            }
        }
        Value::Class(c) => Value::Class(Arc::new(ClassInstance {
            local_value: c.local_value.clone_deep(),
            dic_funcs: c.dic_funcs.clone(),
            fn_map: c.fn_map.clone(),
        })),
        _ => v.clone(),
    }
}

// 宿主会话的变量覆盖层（线程局部）。
//
// 为什么需要它：`$世界.方法$` 的接收者在运行期是按名字查全局变量的。
// 如果两个宿主会话注册了同名类，全局变量只会留下最后一个 —— 会话隔离
// 就必须在这里再挡一层。作用域只在 `NebulaHostRunResult` 内部生效，退出即恢复，
// 不写任何全局状态。
thread_local! {
    static HOST_VARS: std::cell::RefCell<Option<std::sync::Arc<std::collections::HashMap<String, Value>>>> =
        const { std::cell::RefCell::new(None) };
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

    /// 读取原始槽值（不解引用指针）。
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        self.scope
            .get_raw_inner(key)
            .or_else(|| get_global_var(key))
    }

    /// 按静态槽 ID 读取原始槽值（不解引用指针）。
    pub fn get_raw_id(&self, id: u32) -> Option<Value> {
        self.scope
            .get_raw_id(id)
            .or_else(|| name_arc(id).and_then(|name| get_global_var(&name)))
    }

    /// 显式 `*变量` 读取：每个 `*` 解引用一层，不做额外透明解引用。
    fn get_explicit_deref(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            let inner = self.get_explicit_deref(rest)?;
            return value_deref(&inner);
        }
        self.get_raw(key)
    }

    /// Get：普通读取自动解引用变量指针；`*名` 每星一层显式解引用；仍未命中回退全局变量。
    pub fn get(&self, key: &str) -> Option<Value> {
        if key.starts_with('*') {
            return self.get_explicit_deref(key);
        }
        self.get_raw(key).map(transparent_value)
    }

    /// 按静态槽 ID 读取，语义同 [Self::get]。
    pub fn get_id(&self, id: u32) -> Option<Value> {
        self.get_raw_id(id).map(transparent_value)
    }

    /// 整数快读：作用域链命中安全整数 Number 时直接返回；否则 None 交回通用路径。
    pub fn get_int_id(&self, id: u32) -> Option<i64> {
        let raw = self.scope.get_raw_id(id)?;
        let v = match raw {
            Value::Ptr(_) => transparent_value(raw),
            other => other,
        };
        match v {
            Value::Number(n) if crate::runtime::core::value::number::is_safe_int(&n) => {
                crate::runtime::core::value::number::to_i64(&n)
            }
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
            Some(Value::Number(n)) if crate::runtime::core::value::number::is_safe_int(&n) => {
                crate::runtime::core::value::number::to_i64(&n)
            }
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

pub mod collection;
pub mod convert;
pub mod error_kind;
pub mod number;
pub mod struct_schema;
mod interner;
mod scope;
mod val;
mod val_scope;
#[allow(unused_imports)]
use interner::Interner;
#[allow(unused_imports)]
use interner::interner;
pub use interner::intern;
pub use interner::lookup_id;
pub use interner::name_of_id;
pub use interner::name_arc;
pub use interner::name_is;
pub use interner::id_is_underscore;
#[allow(unused_imports)]
use interner::U32Hasher;
#[allow(unused_imports)]
use interner::FastMap;
#[allow(unused_imports)]
use interner::FastSet;
#[allow(unused_imports)]
use interner::FastVars;
pub use scope::set_session_scope;
pub use scope::clear_session_scope;
pub use scope::session_scope_var;
#[allow(unused_imports)]
use scope::session_scope_var_id;
pub use scope::session_scope_snapshot;
pub use scope::SessionScopeGuard;
pub use scope::enter_session_scope;
pub use scope::is_static_var_name;
pub use scope::is_plain_render_name;
pub use scope::global_var;
#[allow(unused_imports)]
use scope::tenant_global_key;
#[allow(unused_imports)]
use scope::HostVarsGuard;
pub use scope::with_host_vars;
pub use scope::get_global_var;
pub use scope::set_global_var;
