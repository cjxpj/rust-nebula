use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::runtime::core::model::BuildValue;
use crate::runtime::core::value::convert::any_to_string;
use crate::base::util::{base64_decode, base64_encode, rand_num};
use crate::runtime::core::value::{DicVal, Val, Value};

type FuncIndex = Arc<HashMap<String, Vec<Arc<crate::runtime::core::model::BuildDic>>>>;

thread_local! {
    /// 当前执行词库的函数表；`%函数@名%` 用它取同词库函数值。
    static FUNC_INDEX: std::cell::RefCell<Option<FuncIndex>> = const { std::cell::RefCell::new(None) };
    /// 当前执行词库；`%名%` 未命中真实变量时用它查找 `[变量]名`。
    static CURRENT_DIC: std::cell::RefCell<Option<Arc<BuildValue>>> = const { std::cell::RefCell::new(None) };
    /// 当前词库的作用域根帧；执行 `[变量]` 正文时作为父帧。
    static CURRENT_ROOT: std::cell::RefCell<Option<Arc<Val>>> = const { std::cell::RefCell::new(None) };
    /// 当前执行词条所属库（None = 主词库）：区分 `[变量]` 与 `[公开变量]` 的可见性。
    static CURRENT_OWNER: std::cell::RefCell<Option<Arc<str>>> = const { std::cell::RefCell::new(None) };
    /// 正在执行的 `[变量]` 键：同名重入直接按未命中处理，避免无限递归。
    static ACTIVE_GETTERS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// 执行器运行子词库时的运行帧：`[变量]` 正文改用它（含注入变量）作父帧。
    static GETTER_ROOT: std::cell::RefCell<Option<(Arc<BuildValue>, Arc<Val>)>> = const { std::cell::RefCell::new(None) };
}

/// 进入执行器子词库作用域：本词库的 `[变量]` 正文以运行帧（含注入变量）为父帧，离开时恢复上一层。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct GetterRootGuard(Option<(Arc<BuildValue>, Arc<Val>)>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for GetterRootGuard {
    fn drop(&mut self) {
        GETTER_ROOT.with(|c| *c.borrow_mut() = self.0.take());
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn enter_getter_root(dic: Arc<BuildValue>, root: Arc<Val>) -> GetterRootGuard {
    GetterRootGuard(GETTER_ROOT.with(|c| c.replace(Some((dic, root)))))
}

/// 进入词库执行作用域时切换当前函数表 / 词库 / 根帧，离开时恢复上一层。
pub(crate) struct FuncIndexGuard {
    index: Option<FuncIndex>,
    dic: Option<Arc<BuildValue>>,
    root: Option<Arc<Val>>,
}

impl Drop for FuncIndexGuard {
    fn drop(&mut self) {
        FUNC_INDEX.with(|c| *c.borrow_mut() = self.index.take());
        CURRENT_DIC.with(|c| *c.borrow_mut() = self.dic.take());
        CURRENT_ROOT.with(|c| *c.borrow_mut() = self.root.take());
    }
}

pub(crate) fn enter_func_index(
    index: FuncIndex,
    dic: Arc<BuildValue>,
    root: Arc<Val>,
) -> FuncIndexGuard {
    FuncIndexGuard {
        index: FUNC_INDEX.with(|c| c.borrow_mut().replace(index)),
        dic: CURRENT_DIC.with(|c| c.borrow_mut().replace(dic)),
        root: CURRENT_ROOT.with(|c| c.borrow_mut().replace(root)),
    }
}

/// 进入词条执行时切换当前库归属，离开时恢复上一层。
pub(crate) struct OwnerGuard(Option<Arc<str>>);

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        CURRENT_OWNER.with(|c| *c.borrow_mut() = self.0.take());
    }
}

pub(crate) fn enter_owner(owner: Option<Arc<str>>) -> OwnerGuard {
    OwnerGuard(CURRENT_OWNER.with(|c| c.replace(owner)))
}

/// 当前执行的词库（未在词库执行作用域内时返回 None）。
fn current_dic() -> Option<Arc<BuildValue>> {
    CURRENT_DIC.with(|c| c.borrow().clone())
}

/// 当前词库的作用域根帧（供函数值回调沿用调用方词库的根帧）。
pub(crate) fn current_root() -> Option<Arc<Val>> {
    CURRENT_ROOT.with(|c| c.borrow().clone())
}

#[derive(Clone, Debug)]
pub enum Seg {
    Lit(String),
    Var(String),
    Slot(u32),
}

const SEG_CACHE_CAP: usize = 4096;

fn seg_cache() -> &'static Mutex<HashMap<String, Arc<Vec<Seg>>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<Vec<Seg>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 带缓存的分段：同一模板串在循环中反复渲染时只切分一次。
fn compile_segments_cached(s: &str) -> Arc<Vec<Seg>> {
    if let Some(v) = seg_cache().lock().unwrap().get(s) {
        return v.clone();
    }
    let segs = Arc::new(compile_segments(s));
    let mut c = seg_cache().lock().unwrap();
    if c.len() < SEG_CACHE_CAP {
        c.insert(s.to_string(), segs.clone());
    }
    segs
}

/// 按 %...% 切分模板（不做求值）。
pub(crate) fn compile_segments(s: &str) -> Vec<Seg> {
    if !s.contains('%') {
        return vec![Seg::Lit(s.to_string())];
    }
    let mut segs = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    loop {
        let open = match s[start..].find('%') {
            Some(i) => start + i,
            None => break,
        };
        let close = match s[open + 1..].find('%') {
            Some(i) => open + 1 + i,
            None => break,
        };
        if open > start {
            segs.push(Seg::Lit(s[start..open].to_string()));
        }
        segs.push(Seg::Var(s[open + 1..close].to_string()));
        start = close + 1;
    }
    let _ = bytes;
    if start < s.len() {
        segs.push(Seg::Lit(s[start..].to_string()));
    }
    segs
}

/// Val.Text：对内容做 %变量% 插值。内容非字符串时原样返回。
pub fn val_text(v: &Val, vv: Option<&Val>, content: &Value) -> Value {
    let s = match content {
        Value::Str(s) => s,
        _ => return content.clone(),
    };
    if !s.contains('%') {
        return content.clone();
    }
    let segs = compile_segments_cached(s);
    if segs.len() == 1 {
        if let Seg::Lit(t) = &segs[0] {
            return Value::Str(t.clone());
        }
    }
    render_segments(v, vv, &segs)
}

/// 按字符串内容做 %变量% 插值（避免先构造 Value::Str 再克隆的额外分配）。
pub fn val_text_str(v: &Val, vv: Option<&Val>, s: &str) -> Value {
    if !s.contains('%') {
        return Value::Str(s.to_string());
    }
    val_text(v, vv, &Value::Str(s.to_string()))
}

/// 单段渲染结果规整：只有变量组（元组）需要字符串化，其余保留原类型。
fn single_segment_value(processed: Value) -> Value {
    match processed {
        Value::Tuple(_) => Value::Str(any_to_string(&processed)),
        other => other,
    }
}

/// 标量值是否逐字节等价（用于单槽输出缓存命中判定）。
fn scalar_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => false,
    }
}

/// 单槽输出带内联缓存：值未变化时复用上次渲染文本。
pub(crate) fn render_lower_cached(
    v: &Val,
    vv: Option<&Val>,
    plan: &crate::lang::lower::LowerPlan,
) -> Value {
    if let [Seg::Slot(id)] = plan.segs.as_slice() {
        let Some(cur) = resolve_slot(v, vv, *id) else {
            return match crate::runtime::core::value::name_arc(*id) {
                Some(name) => Value::Str(format!("%{}%", name)),
                None => Value::Str(String::new()),
            };
        };
        if matches!(
            cur,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Str(_)
        ) {
            {
                let g = plan
                    .single_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(c) = g.as_ref() {
                    if c.slot == *id && scalar_same(&cur, &c.value) {
                        crate::runtime::exec::inline_cache::record_out_hit();
                        return Value::Str(c.text.clone());
                    }
                }
            }
            crate::runtime::exec::inline_cache::record_out_miss();
            let text = any_to_string(&cur);
            let mut g = plan
                .single_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *g = Some(crate::lang::lower::SingleSlotCache {
                slot: *id,
                value: cur,
                text: text.clone(),
            });
            return Value::Str(text);
        }
        return single_segment_value(cur);
    }
    render_segments(v, vv, &plan.segs)
}

/// 按已编译分段渲染（编译期 lowering 用，跳过全局分段缓存与字符串重扫）。
pub(crate) fn render_segments(v: &Val, vv: Option<&Val>, segs: &[Seg]) -> Value {
    // 热点常见形态是单个 `%变量%` / 槽位：直接返回原值，跳过 String 分配与逐段拼接。
    if segs.len() == 1 {
        return match &segs[0] {
            Seg::Lit(t) => Value::Str(t.clone()),
            Seg::Var(name) => single_segment_value(render_var(v, vv, name)),
            Seg::Slot(id) => match resolve_slot(v, vv, *id) {
                Some(processed) => single_segment_value(processed),
                None => match crate::runtime::core::value::name_arc(*id) {
                    Some(name) => Value::Str(format!("%{}%", name)),
                    None => Value::Str(String::new()),
                },
            },
        };
    }
    let cap: usize = segs
        .iter()
        .map(|s| match s {
            Seg::Lit(t) => t.len(),
            Seg::Var(name) => name.len(),
            Seg::Slot(_) => 8,
        })
        .sum();
    let mut result = String::with_capacity(cap);
    // 整段只有一个变量时保留原始类型（函数参数/类型化值），混合字面量时统一转文本。
    let single = segs.len() == 1;
    for seg in segs.iter() {
        match seg {
            Seg::Lit(t) => result.push_str(t),
            Seg::Var(name) => {
                let processed = render_var(v, vv, name);
                match &processed {
                    Value::Str(s) => result.push_str(s),
                    Value::Map(_) | Value::List(_) if single => return processed,
                    Value::Map(_) | Value::List(_) | Value::Tuple(_) => {
                        result.push_str(&any_to_string(&processed))
                    }
                    _ if single => return processed,
                    _ => result.push_str(&any_to_string(&processed)),
                }
            }
            Seg::Slot(id) => match resolve_slot(v, vv, *id) {
                Some(processed) => match &processed {
                    Value::Str(s) => result.push_str(s),
                    Value::Map(_) | Value::List(_) if single => return processed,
                    Value::Map(_) | Value::List(_) | Value::Tuple(_) => {
                        result.push_str(&any_to_string(&processed))
                    }
                    _ if single => return processed,
                    _ => result.push_str(&any_to_string(&processed)),
                },
                None => {
                    if let Some(name) = crate::runtime::core::value::name_arc(*id) {
                        result.push('%');
                        result.push_str(&name);
                        result.push('%');
                    }
                }
            },
        }
    }
    Value::Str(result)
}

/// DicVal.Text。
pub fn dic_val_text(dv: &DicVal, content: &Value) -> Value {
    val_text(&dv.scope, Some(&dv.root()), content)
}

/// 原始读取（不解引用指针；优先当前帧，再实例根，最后全局变量）。
fn resolve_raw(p: &Val, g: Option<&Val>, key: &str) -> Option<Value> {
    if let Some(v) = p
        .get_raw_inner(key)
        .or_else(|| g.and_then(|g| g.get_raw_inner(key)))
    {
        return Some(v);
    }
    if g.is_some() {
        return crate::runtime::core::value::get_global_var(key);
    }
    None
}

/// 显式 `*变量` 解析：每个 `*` 解引用一层。
fn resolve_explicit(p: &Val, g: Option<&Val>, key: &str) -> Option<Value> {
    if let Some(rest) = key.strip_prefix('*') {
        let inner = resolve_explicit(p, g, rest)?;
        return crate::runtime::core::value::value_deref(&inner);
    }
    resolve_raw(p, g, key)
}

/// 解析变量名（优先当前帧，再实例根）。普通读取透明解引用变量指针；
/// `*p` 每星解引用一层；`&p` 取指针本身（已是变量指针时返回该指针）。
fn resolve(p: &Val, g: Option<&Val>, key: &str) -> Option<Value> {
    if key.starts_with('*') {
        return resolve_explicit(p, g, key);
    }
    if let Some(name) = key.strip_prefix('&') {
        if let Some(Value::Ptr(ptr)) = resolve_raw(p, g, name) {
            return Some(Value::Ptr(ptr));
        }
        return None;
    }
    resolve_raw(p, g, key).map(crate::runtime::core::value::transparent_value)
}

/// 静态槽解析：顺序与 [resolve] 一致（当前帧 → 实例根 → 全局变量兜底），透明解引用变量指针。
fn resolve_slot(p: &Val, g: Option<&Val>, id: u32) -> Option<Value> {
    let v = p
        .get_raw_id(id)
        .or_else(|| g.and_then(|g| g.get_raw_id(id)))
        .or_else(|| {
            let name = crate::runtime::core::value::name_arc(id);
            if g.is_some() {
                if let Some(v) = name
                    .as_deref()
                    .and_then(crate::runtime::core::value::get_global_var)
                {
                    return Some(v);
                }
            }
            name.as_deref().and_then(getter_value)
        })?;
    Some(crate::runtime::core::value::transparent_value(v))
}

/// `%名%` 未命中真实变量时，执行当前词库 `[变量]名` 的正文，把输出作为值返回。
///
/// 真实变量（当前帧 / 根帧 / 全局变量）优先，找不到时才落到变量函数；
/// 同名 `[变量]` 正在执行时直接返回 None，避免 getter 互相递归。
fn getter_value(name: &str) -> Option<Value> {
    let dic = current_dic()?;
    let owner = CURRENT_OWNER.with(|c| c.borrow().clone());
    // 裸名只认当前词条所属库自己的变量：`[变量]` 与 `[公开变量]` 都能本库读。
    let entry = var_entry(&dic, "变量", name, owner.as_deref())
        .or_else(|| var_entry(&dic, "公开变量", name, owner.as_deref()))?;
    run_getter(dic, entry, &format!("变量:{}", name), None)
}

/// 在指定类别里找属于 `owner` 的变量词条（owner 相等才算可见）。
fn var_entry(
    dic: &BuildValue,
    category: &str,
    name: &str,
    owner: Option<&str>,
) -> Option<Arc<crate::runtime::core::model::BuildDic>> {
    dic.dic_funcs
        .get(category)?
        .iter()
        .find(|e| e.trigger == name && e.owner.as_deref() == owner)
        .cloned()
}

/// 执行 `[变量]` 正文：普通变量以库模块 / 根帧为父帧，类成员以实例为 `自己`。
fn run_getter(
    dic: Arc<BuildValue>,
    entry: Arc<crate::runtime::core::model::BuildDic>,
    active_key: &str,
    inst: Option<Arc<crate::runtime::core::model::ClassInstance>>,
) -> Option<Value> {
    let _active = enter_active(active_key)?;
    let frame = crate::runtime::exec::interp::pooled_val();
    frame.set_call_frame(true);
    if let Some(ci) = &inst {
        frame.set("Class", Value::Class(ci.clone()));
        frame.set_self_class(Some(ci.clone()));
    }
    let parent = match GETTER_ROOT.with(|c| {
        c.borrow().as_ref().and_then(|(d, root)| {
            // 只对执行器正在运行的那份子词库生效，嵌套执行别的词库仍按各自作用域取。
            Arc::ptr_eq(d, &dic).then(|| root.clone())
        })
    }) {
        Some(root) => Some(root),
        None => match entry.owner.as_deref() {
            Some(owner) => Some(crate::runtime::dict::runner::lib_module(owner)),
            None => CURRENT_ROOT.with(|c| c.borrow().clone()),
        },
    };
    if let Some(p) = parent {
        frame.set_parent(Some(p));
    }
    let ctx = crate::runtime::exec::interp::PooledFrame::new(
        dic,
        frame.clone(),
        frame,
        entry.owner.clone(),
    );
    Some(Value::Str(crate::runtime::exec::interp::dic_run_entry(&ctx, &entry)))
}

/// 正在执行的变量 getter 守卫；Drop 时从活动表弹出。
struct ActiveGuard {
    depth: usize,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE_GETTERS.with(|s| {
            let mut s = s.borrow_mut();
            if s.len() >= self.depth {
                s.truncate(self.depth.saturating_sub(1));
            } else {
                s.pop();
            }
        });
    }
}

/// 登记正在执行的变量键；同名重入返回 None（调用方按未命中处理）。
fn enter_active(key: &str) -> Option<ActiveGuard> {
    let depth = ACTIVE_GETTERS.with(|s| {
        let mut s = s.borrow_mut();
        if s.iter().any(|n| n == key) {
            return None;
        }
        s.push(key.to_string());
        Some(s.len())
    })?;
    Some(ActiveGuard { depth })
}

fn render_var(v: &Val, vv: Option<&Val>, val: &str) -> Value {
    if let Some(name) = val.strip_prefix("函数@") {
        let name = name.trim();
        if name.is_empty() {
            return Value::Str(String::new());
        }
        // 与 `$函数$` 同一套可见性：只取当前词条所属库自己的词条，
        // 引入库的私有函数拿不到指针（`[公开函数]` 也按同库取，跨库请直接 `$名$` 调用）。
        let owner = CURRENT_OWNER.with(|c| c.borrow().clone());
        return FUNC_INDEX.with(|idx| {
            idx.borrow()
                .as_ref()
                .and_then(|idx| idx.get(name))
                .and_then(|list| {
                    list.iter()
                        .find(|e| e.owner.as_deref() == owner.as_deref())
                        .cloned()
                })
                .map(|entry| Value::Func(crate::runtime::core::model::FuncBox::from_entry(&entry)))
                .unwrap_or_else(|| Value::Str(String::new()))
        });
    }
    if let Some(name) = val.strip_prefix("URL编码@") {
        if let Some(Value::Str(s)) = resolve(v, vv, name) {
            return Value::Str(
                percent_encoding::utf8_percent_encode(&s, percent_encoding::NON_ALPHANUMERIC)
                    .to_string(),
            );
        }
        return Value::Str(String::new());
    }
    if let Some(name) = val.strip_prefix("B64编码@") {
        if let Some(Value::Str(s)) = resolve(v, vv, name) {
            return Value::Str(base64_encode(s.as_bytes()));
        }
        return Value::Str(String::new());
    }
    if let Some(name) = val.strip_prefix("URL@") {
        if let Some(Value::Str(s)) = resolve(v, vv, name) {
            return Value::Str(
                percent_encoding::percent_decode_str(&s)
                    .decode_utf8_lossy()
                    .to_string(),
            );
        }
        return Value::Str(String::new());
    }
    if let Some(name) = val.strip_prefix("B64@") {
        if let Some(Value::Str(s)) = resolve(v, vv, name) {
            match base64_decode(&s) {
                Some(b) => return Value::Str(String::from_utf8_lossy(&b).to_string()),
                None => return Value::Str(String::new()),
            }
        }
        return Value::Str(String::new());
    }

    if let Some(name) = val.strip_prefix("TYPE@") {
        if let Some(value) = resolve(v, vv, name) {
            return Value::Str(go_type_name(&value));
        }
        return Value::Str(String::new());
    }

    // 可选链：%用户?.昵称%。只在映射/列表/类/JSON 文本上生效；
    // 缺失或中间遇到 Null 返回 Null，而不是空文本（NEB0044 的运行时表现）。
    if let Some((base, path)) = val.split_once("?.") {
        if !base.is_empty() && !path.is_empty() {
            return optional_path_value(v, vv, base, path).unwrap_or(Value::Null);
        }
    }

    if let Some(rest) = val.strip_prefix('@') {
        if let Some(value) = json_path_value(v, vv, rest) {
            return value;
        }
        // `%@a%`：不带字段路径时取 a 本身的结构，JSON 文本解析成对象 / 数组。
        if !rest.is_empty() && !rest.contains('.') {
            return match resolve(v, vv, rest) {
                Some(Value::Str(s)) => crate::runtime::core::value::convert::is_json_result(&s).unwrap_or(Value::Str(s)),
                Some(other) => other,
                None => Value::Str(String::new()),
            };
        }
    }

    if let Some(name) = val.strip_prefix('?') {
        if let Some(value) = resolve(v, vv, name) {
            if !value.is_null() {
                return match value {
                    Value::Str(s) => Value::Str(s),
                    other => other,
                };
            }
        }
        return Value::Str(String::new());
    }

    if let Some(name) = val.strip_prefix('!') {
        if let Some(Value::Str(s)) = resolve(v, vv, name) {
            return Value::Str(
                match s.as_str() {
                    "true" => "false",
                    "false" => "true",
                    "1" => "0",
                    "0" => "1",
                    _ => return Value::Str(s),
                }
                .to_string(),
            );
        }
        return Value::Str(String::new());
    }

    match val {
        "时间" => return Value::Time(chrono::Local::now()),
        "时间戳" => return Value::Str(chrono::Local::now().timestamp().to_string()),
        "毫秒时间戳" => {
            return Value::Str(chrono::Local::now().timestamp_millis().to_string())
        }
        "微秒时间戳" => {
            return Value::Str(chrono::Local::now().timestamp_micros().to_string())
        }
        "纳秒时间戳" => {
            return Value::Str(
                (chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)).to_string(),
            )
        }
        "空格" => return Value::Str(" ".to_string()),
        "换行" => return Value::Str("\n".to_string()),
        "系统" => return Value::Str(std::env::consts::OS.to_string()),
        "版本" => return Value::Str(crate::VERSION.to_string()),
        "适配版本" => return Value::Str(crate::LIB_ADAPTER_VERSION.to_string()),
        "本机IP" => return Value::Str(crate::base::util::local_ip()),
        _ => {}
    }

    if let Some(value) = resolve(v, vv, val) {
        return value;
    }

    if val == "工作目录" {
        return Value::Str(crate::base::paths::app_dir());
    }

    if val == "程序目录" {
        return Value::Str(crate::base::paths::program_dir());
    }

    if let Some(fmt) = val.strip_prefix("时间") {
        if !fmt.is_empty() {
            return Value::Str(format_time(fmt));
        }
    }

    if let Some(rest) = val.strip_prefix("随机数") {
        if let Some(dash) = rest.find('-') {
            if let (Ok(min), Ok(max)) =
                (rest[..dash].parse::<i64>(), rest[dash + 1..].parse::<i64>())
            {
                let n = rand_num(min, max);
                if n == min - 1 {
                    return Value::Str(String::new());
                }
                return Value::Str(n.to_string());
            }
        }
    }

    if let Some(num) = val.strip_prefix("val") {
        match num {
            "0" => return Value::Str("$".to_string()),
            "1" => return Value::Str("%".to_string()),
            "2" => return Value::Str(":".to_string()),
            "3" => return Value::Str(" ".to_string()),
            "4" => return Value::Str("\t".to_string()),
            "5" => return Value::Str("\n".to_string()),
            "6" => return Value::Str(";".to_string()),
            "7" => return Value::Str("[".to_string()),
            "8" => return Value::Str("]".to_string()),
            "9" => return Value::Str("\r\n".to_string()),
            "10" => return Value::Str("\r".to_string()),
            _ => {}
        }
    }

    if let Some(dot) = val.find('.') {
        if dot > 0 {
            let key = &val[dot + 1..];
            let class_name = &val[..dot];
            let class_map = v.class_map().or_else(|| vv.and_then(|x| x.class_map()));
            let mut cv: Option<Arc<Val>> = None;
            let mut inst: Option<Arc<crate::runtime::core::model::ClassInstance>> = None;
            let is_field = class_name == "字段";
            let self_inst = self_instance(v, class_name);
            if is_field {
                // 字段：直接访问底层存储，绕过属性访问器（防递归）。
                if let Some(c) = v.self_class() {
                    cv = Some(c.local_value.clone());
                }
            } else if let Some(ci) = self_inst.clone() {
                // 类名（实例所属类 / 任一祖先类）指向当前实例。
                cv = Some(ci.local_value.clone());
                inst = Some(ci);
            } else if class_name == crate::runtime::core::model::SELF {
                match resolve(v, vv, "Class").unwrap_or(Value::Null) {
                    Value::Str(c) if !c.is_empty() => {
                        cv = class_map.as_ref().and_then(|m| m.get(&c).cloned());
                    }
                    Value::Class(c) => {
                        cv = Some(c.local_value.clone());
                        inst = Some(c);
                    }
                    _ => {}
                }
            } else if let Some(m) = &class_map {
                cv = m.get(class_name).cloned();
            }
            let self_member = !is_field && self_inst.is_some();
            if cv.is_none() {
                if let Some(value) = resolve(v, vv, class_name) {
                    match value {
                        Value::Str(inst) if !inst.is_empty() && inst != class_name => {
                            cv = class_map.as_ref().and_then(|m| m.get(&inst).cloned());
                        }
                        Value::Class(c) => {
                            cv = Some(c.local_value.clone());
                            inst = Some(c);
                        }
                        _ => {}
                    }
                }
            }
            if let Some(cv) = cv {
                // 属性访问器：外部 对象.名 读取触发读块；只写属性读取报错。
                if !is_field {
                    if let Some(ci) = &inst {
                        if let Some(acc) = ci.local_value.prop(key) {
                            if ci.local_value.in_accessor() {
                                if let Some(value) = resolve(&ci.local_value, None, key) {
                                    return value;
                                }
                            }
                            match acc.read {
                                Some(lines) => {
                                    let temp = Val::arc();
                                    temp.set_self_class(Some(ci.clone()));
                                    ci.local_value.enter_accessor();
                                    let res = val_text(&temp, None, &Value::Str(lines.join("\n")));
                                    ci.local_value.leave_accessor();
                                    return res;
                                }
                                None => {
                                    return Value::Str(format!("属性不可读（只写）：{}", key));
                                }
                            }
                        }
                    }
                }
                if let Some(value) = resolve(&cv, None, key) {
                    return value;
                }
                // 类名指向自己时，实例没有的键回退到类定义上的静态 / 默认值。
                if self_member {
                    if let Some(def) = class_map.as_ref().and_then(|m| m.get(class_name)) {
                        if let Some(value) = resolve(def, None, key) {
                            return value;
                        }
                    }
                }
                // 类成员变量函数：`%对象.名%` 命中 `[变量:类]名`，按实例执行正文。
                if !is_field {
                    if let Some(ci) = &inst {
                        let entry = ci
                            .dic_funcs
                            .get("变量")
                            .and_then(|list| list.iter().find(|e| e.trigger == key).cloned());
                        if let (Some(entry), Some(dic)) = (entry, current_dic()) {
                            let active = format!("类{:p}:{}", Arc::as_ptr(ci), key);
                            if let Some(value) = run_getter(dic, entry, &active, Some(ci.clone())) {
                                return value;
                            }
                        }
                    }
                }
            }
            // 库命名空间：`%库名.变量%` 显式读引入库的模块变量（裸名不会回退到库模块）。
            // 同名文本 / 映射 / 列表（JSON）优先，命名空间只在基名不是这些值时才生效。
            let base_is_json = matches!(
                resolve(v, vv, class_name),
                Some(Value::Str(_)) | Some(Value::Map(_)) | Some(Value::List(_)) | Some(Value::Tuple(_))
            );
            if !base_is_json {
                if let Some(m) = v.module_named_chain(class_name) {
                    // 库模块变量默认私有：只有目标库自己或显式 `pub .变量` 公开的才能读。
                    let same_lib = CURRENT_OWNER.with(|c| c.borrow().as_deref() == Some(class_name))
                        || matches!(
                            v.get("_词库路径_").or_else(|| vv.and_then(|x| x.get("_词库路径_"))),
                            Some(Value::Str(p)) if crate::runtime::dict::runner::lib_name_of_path(&p).as_deref() == Some(class_name)
                        );
                    if same_lib || m.is_public_var(key) {
                        if let Some(value) = resolve(&m, None, key) {
                            return value;
                        }
                    }
                    // 引入库的公开变量函数：`%库名.名%` 执行该库 `[公开变量]名` 的正文。
                    if let Some(dic) = current_dic() {
                        if let Some(entry) = var_entry(&dic, "公开变量", key, Some(class_name))
                        {
                            let active = format!("公开变量:{}:{}", class_name, key);
                            if let Some(value) = run_getter(dic, entry, &active, None) {
                                return value;
                            }
                        }
                    }
                }
            }
        }
    }

    if val.contains('.') {
        return json_path_value(v, vv, val).unwrap_or_else(|| Value::Str(String::new()));
    }

    if let Some(value) = getter_value(val) {
        return value;
    }

    Value::Str(format!("%{}%", val))
}

/// 当前实例：内部保留名 `_自身_`，或类名（实例所属类 / 任一祖先类）指向自己。
fn self_instance(v: &Val, base: &str) -> Option<Arc<crate::runtime::core::model::ClassInstance>> {
    let inst = v.self_class()?;
    if base == crate::runtime::core::model::SELF {
        return Some(inst);
    }
    let matched = current_dic()
        .map(|d| crate::runtime::core::model::instance_named(&d.class, &inst, base))
        .unwrap_or(false);
    matched.then_some(inst)
}

/// 变量.键.键 的 JSON 路径取值（文本视图）；分隔符统一为 `.`。
fn json_path_value(v: &Val, vv: Option<&Val>, path: &str) -> Option<Value> {
    let mut parts = path.split('.');
    let base = parts.next()?;
    let keys: Vec<&str> = parts.collect();
    if keys.is_empty() {
        return None;
    }
    let value = match self_instance(v, base) {
        Some(ci) => Value::Class(ci),
        None => resolve(v, vv, base)?,
    };
    let mut cur = match &value {
        Value::Str(s) => crate::runtime::core::value::convert::is_json_result(s)?,
        Value::Map(_)
        | Value::List(_)
        | Value::Tuple(_)
        | Value::Error(_)
        | Value::Result(_)
        | Value::Class(_) => value.clone(),
        _ => return None,
    };
    for key in keys {
        match nav_json(&cur, key) {
            Some(next) => cur = next,
            None => return Some(Value::Str(String::new())),
        }
    }
    // 保留 JSON null / 字节 / 容器句柄 / 错误 / 结果的类型，嵌套对象与数组保持共享引用。
    if matches!(
        cur,
        Value::Null
            | Value::Bytes(_)
            | Value::Map(_)
            | Value::List(_)
            | Value::Error(_)
            | Value::Result(_)
    ) {
        return Some(cur);
    }
    Some(Value::Str(any_to_string(&cur)))
}

/// 可选链取值：缺失返回 None（调用方转成 Null），保留最终值的类型。
fn optional_path_value(v: &Val, vv: Option<&Val>, base: &str, path: &str) -> Option<Value> {
    let mut cur = match self_instance(v, base) {
        Some(c) => Value::Class(c),
        None => resolve(v, vv, base)?,
    };
    let normalized = path.replace("?.", ".");
    for key in normalized.split('.') {
        if key.is_empty() {
            return None;
        }
        cur = match cur {
            Value::Map(m) => m.get(key)?,
            Value::List(l) => l.get(key.parse::<usize>().ok()?)?,
            Value::Tuple(l) => l.get(key.parse::<usize>().ok()?).cloned()?,
            Value::Class(c) => resolve(&c.local_value, None, key)?,
            Value::Str(s) => {
                let parsed = crate::runtime::core::value::convert::is_json_result(&s)?;
                nav_json(&parsed, key)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

fn nav_json(v: &Value, key: &str) -> Option<Value> {
    match v {
        Value::Map(m) => m.get(key),
        Value::List(l) => l.get(key.parse().ok()?),
        Value::Tuple(l) => {
            let idx: usize = key.parse().ok()?;
            l.get(idx).cloned()
        }
        Value::Class(c) => resolve(&c.local_value, None, key),
        Value::Str(s) => crate::runtime::core::value::convert::is_json_result(s).and_then(|v| nav_json(&v, key)),
        Value::Error(e) => e.field(key),
        Value::Result(r) => r.field(key),
        _ => None,
    }
}

fn go_type_name(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_string(),
        Value::Bool(_) => "bool".to_string(),
        Value::Number(_) => "number".to_string(),
        Value::Str(_) => "string".to_string(),
        Value::Bytes(_) => "[]uint8".to_string(),
        Value::List(_) | Value::Tuple(_) => "[]interface {}".to_string(),
        Value::Map(_) => "map[string]interface {}".to_string(),
        Value::Class(_) => "*dto.DicClass".to_string(),
        Value::Func(_) => "*dto.FuncBox".to_string(),
        Value::Ptr(_) => "*dto.PtrRef".to_string(),
        Value::Time(_) => "time.Time".to_string(),
        Value::Error(_) => "error".to_string(),
        Value::Result(_) => "result".to_string(),
        Value::Task(_) => "task.Handle".to_string(),
    }
}

/// 时间格式化：把布局占位替换为 chrono 格式。
fn format_time(layout: &str) -> String {
    let mut fmt = layout.to_string();
    for (k, v) in [
        ("yyyy", "%Y"),
        ("MM", "%m"),
        ("dd", "%d"),
        ("hh", "%I"),
        ("HH", "%H"),
        ("mm", "%M"),
        ("ss", "%S"),
        ("Monday", "%A"),
        ("Mon", "%a"),
    ] {
        if k == "Mon" && fmt.contains("%a") {
            continue;
        }
        fmt = fmt.replace(k, v);
    }
    if chrono::format::StrftimeItems::new(&fmt).any(|i| matches!(i, chrono::format::Item::Error)) {
        // 非法 chrono 格式项会 panic（Display 返回 Err 后 unwrap），模板里原样保留。
        return layout.to_string();
    }
    chrono::Local::now().format(&fmt).to_string()
}
