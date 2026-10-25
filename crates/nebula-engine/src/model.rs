//! 词库编译产物与运行时执行上下文的数据模型。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use crate::error::EngineError;
use crate::inputs::DicInputs;
use crate::value::{ DicVal, Val, Value};

// ===================== 编译产物 =====================

/// 头部词条（隐式中间件）的特殊触发词：由文件开头到第一个块外空行之间的代码生成。
///
/// 用户无法写出该触发词，因此中间件只能由头部承载（不再支持 `[f]中间件`）。
pub const HEADER_TRIGGER: &str = "@头部";
/// 主动执行入口（`[f]main`）：HTTP 访问 .n、网页词库、定时任务、`$执行词库$` 等
/// 无消息匹配场景执行的私有函数。
pub const MAIN_TRIGGER: &str = "main";
/// 初始化生命周期钩子（`[f]初始化`）。
pub const INIT_TRIGGER: &str = "初始化";
/// 库初始化词条前缀。
///
/// `$引入 <库名>$`（库目录里的库）时，库入口的 `初始化` / 头部代码以
/// `库初始化::<库名>` / `库初始化::<库名>::中间件` 并入**引入方**词库 —— 既不覆盖引入方自己的
/// `初始化` / 头部，又能在引入方首次执行时按引入顺序各跑一次（见 `runner::run_init_once`）。
pub const LIB_INIT_PREFIX: &str = "库初始化::";
/// 库初始化里的「头部代码」后缀（见 [`LIB_INIT_PREFIX`]）。
pub const LIB_INIT_MIDDLEWARE_SUFFIX: &str = "::中间件";

/// 面向对象里的**当前实例**（特殊词汇）：类内 `%自己.成员%` 读成员、`$自己.方法 参数$` 调方法。
///
/// 由引擎在进入方法 / 构造时设置（**脚本不可写**，见 `value::Val::set_self_class`），
/// 子类实例调父类方法时 `自己` 仍指向实际实例。
pub const SELF: &str = "自己";

// ===================== 词条与词库 =====================

/// 词条正文字节码的缓存状态。
///
/// `Lazy` 只保存预编译产物里的压缩字节码（gzip+base64）：缓存 / 载荷加载时**不解析**，
/// 首次执行该词条时才解码，避免为整库所有词条付出反序列化代价。
#[derive(Debug)]
pub enum CompiledBody {
    /// 尚未编译（源码编译路径）。
    None,
    /// 压缩字节码（gzip+base64），首次执行时解码。
    Lazy(String),
    /// 已就绪的字节码。
    Ready(Arc<Vec<crate::compile::Instr>>),
}

/// 一条词条（触发词 + 正文行）。
#[derive(Debug, Clone)]
pub struct BuildDic {
    pub trigger: String,
    pub text: Vec<String>,
    pub line_nums: Vec<i64>,
    pub param_rule: String,
    pub desc: String,
    pub trigger_line: i64,
    /// 该词条所属的**库名**（由显式 `$引入 <库名>$` 带入的词条）；非库条目为 `None`。
    /// 运行时按此做**归属隔离**：私有全局函数仅对同 owner 的调用方可见。
    pub owner: Option<Arc<str>>,
    /// 词条**定义文件**所属的库名（`<数据目录>/pkg/<库名>/…`，含库内子包）；非库文件为 `None`。
    ///
    /// 运行期据此给库内函数 / 类方法挂模块作用域：即使子包（如 `pkg/QQ官方机器人/用户端/`）被用户词库
    /// 引入、在用户词库的实例里执行，也能读写库入口 `[f]初始化` 声明的模块级变量
    /// （对齐 Node / Python 模块顶层变量）。
    pub source_lib: Option<Arc<str>>,
    /// 是否为「私有全局函数」（`[函数]X`，无类名）：仅同 owner 调用方可见。
    pub private: bool,
    /// 是否为**自动引入库**（`lib/**`）合并进当前词库的 `[公开函数]` 词条。
    /// 运行时据此把调用方局部变量表透传给执行器快捷函数（`执行词库` / `执行词库文件`）。
    pub auto_import: bool,
    /// 惰性编译缓存：本词条正文的字节码指令（或预编译产物里的压缩字节码）。
    /// 函数/触发词反复执行时免去每轮 `parse_body`+`compile`；预编译产物命中时首次执行只做解码。
    ///
    /// 两套缓存分别对应两条既有执行路径的行号语义：
    /// - `compiled`：不传行号（`compiled_instrs`，函数调用路径，与 `dic_run_line(.., &[])` 一致）；
    /// - `compiled_lines`：带 `line_nums`（`compiled_instrs_lines`，触发词 / 事件 / 中间件路径）。
    pub compiled: Arc<Mutex<CompiledBody>>,
    pub compiled_lines: Arc<Mutex<CompiledBody>>,
    /// 函数调用时需要注入哪些保留变量（惰性按正文扫描一次）。
    pub(crate) var_needs: std::sync::OnceLock<VarNeeds>,
    /// Cranelift JIT 状态（编译计数 + 原生代码；克隆词条共享）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) jit: Arc<crate::jit::JitState>,
}

/// 函数帧保留变量的静态需要标记。
///
/// 本地函数调用按正文静态扫描决定是否注入 `触发` / `触发词` / `括号0` / `参数N`，
/// 避免热路径上为函数体根本不读的变量付出字符串分配与变量表写入。
#[derive(Clone, Copy, Debug, Default)]
pub struct VarNeeds {
    pub trigger: bool,
    pub trigger_word: bool,
    pub paren0: bool,
    pub params: bool,
}

/// 无法静态判定时保守地注入全部保留变量。
const VAR_NEEDS_ALL: VarNeeds = VarNeeds {
    trigger: true,
    trigger_word: true,
    paren0: true,
    params: true,
};

/// 扫描函数正文，得出保留变量需要标记。
///
/// 词库语言允许在运行期按名字读取变量（`$模板$` / `$存在变量$` / `$变量文本$` /
/// `$执行词库$` 家族等），这类词条一律按「全都需要」处理，保证语义不变。
fn scan_var_needs(text: &[String]) -> VarNeeds {
    let mut need = VarNeeds::default();
    for line in text {
        if line.contains("模板")
            || line.contains("存在变量")
            || line.contains("变量文本")
            || line.contains("执行")
            || line.contains("回调")
            || line.contains("继续执行")
        {
            return VAR_NEEDS_ALL;
        }
        if line.contains("参数") {
            need.params = true;
        }
        if line.contains("括号") {
            need.paren0 = true;
        }
        if line.contains("触发") {
            need.trigger = true;
            need.trigger_word = true;
        }
    }
    need
}

impl BuildDic {
    pub fn new(trigger: impl Into<String>) -> Self {
        BuildDic {
            trigger: trigger.into(),
            text: Vec::new(),
            line_nums: Vec::new(),
            param_rule: String::new(),
            desc: String::new(),
            trigger_line: 0,
            owner: None,
            source_lib: None,
            private: false,
            auto_import: false,
            compiled: Arc::new(Mutex::new(CompiledBody::None)),
            compiled_lines: Arc::new(Mutex::new(CompiledBody::None)),
            var_needs: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit: Arc::new(Default::default()),
        }
    }

    /// 本词条函数帧需要注入的保留变量（首次调用时扫描正文并缓存）。
    pub fn var_needs(&self) -> VarNeeds {
        *self
            .var_needs
            .get_or_init(|| scan_var_needs(&self.text))
    }

    /// 取本词条正文的编译指令（首次调用时编译并缓存）。
    /// 行号沿用函数调用路径的既有语义（不传行号），保证与 `dic_run_line(.., &[])` 完全一致。
    ///
    /// `env` 为所属词库的折叠环境，用于编译期对函数/类方法调用的参数做常量算术折叠。
    /// 预编译产物命中时（[`CompiledBody::Lazy`]）首次调用只做一次解压解码。
    pub fn compiled_instrs(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        Self::cached_instrs(&self.compiled, env, &self.text, &[])
    }

    /// 取本词条正文的编译指令（带词条自身的 `line_nums`，用于触发词 / 事件 / 中间件路径）。
    pub fn compiled_instrs_lines(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        Self::cached_instrs(&self.compiled_lines, env, &self.text, &self.line_nums)
    }

    pub(crate) fn cached_instrs(
        slot: &Arc<Mutex<CompiledBody>>,
        env: Arc<crate::lower::FoldEnv>,
        text: &[String],
        line_nums: &[i64],
    ) -> Arc<Vec<crate::compile::Instr>> {
        let mut cache = slot.lock().unwrap();
        let state = std::mem::replace(&mut *cache, CompiledBody::None);
        match state {
            CompiledBody::Ready(v) => {
                *cache = CompiledBody::Ready(v.clone());
                return v;
            }
            CompiledBody::Lazy(json) => {
                if let Some(mut v) = crate::compile::decode_instrs(&json) {
                    for i in &mut v {
                        i.restore_lower();
                    }
                    let v = Arc::new(v);
                    *cache = CompiledBody::Ready(v.clone());
                    return v;
                }
                // 预编译字节码损坏 / 版本不符：回退到源码编译（语义不变）。
            }
            CompiledBody::None => {}
        }
        let v = Self::compile_instrs(text, line_nums, env);
        *cache = CompiledBody::Ready(v.clone());
        v
    }

    /// 供**预编译产物**（磁盘编译缓存 / 单文件运行器载荷）使用的字节码。
    ///
    /// 编译时关闭 `$...$` 参数的常量折叠（`FoldEnv::no_func_fold`）：产物可能在另一个
    /// 进程执行，可调用名字集合（脚本函数 / 插件注入函数）未必相同，折叠结果不能依赖它。
    /// 条件 / 循环里的纯常量算术与 `%变量%` lowering 与运行期无关，仍照常折叠。
    ///
    /// 使用词条自身的 `line_nums`（与触发词 / 事件路径一致），故缓存命中后
    /// `dic_run_entry` 无需再编译即可直接执行。
    pub fn precompiled_instrs(&self) -> Arc<Vec<crate::compile::Instr>> {
        let env = crate::lower::FoldEnv {
            no_func_fold: true,
            ..Default::default()
        };
        // lowering 计划不序列化（可由 `text` 重建），解码后由 `restore_lower` 补齐。
        Self::compile_instrs(&self.text, &self.line_nums, Arc::new(env))
    }

    fn compile_instrs(
        text: &[String],
        line_nums: &[i64],
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        let nodes = crate::ast::parse_body_with(text, line_nums);
        Arc::new(crate::compile::compile_with(&nodes, env))
    }
}

/// 编译警告/错误。
#[derive(Debug, Clone)]
pub struct BuildWarning {
    /// 稳定诊断码（`NEBnnnn`，见 [`crate::diagnostic::code`]）。
    pub code: String,
    pub line: i64,
    /// 1 起算的字符列号。
    pub column: i64,
    pub file: String,
    pub text: String,
    pub level: String, // "error" | "warning"
}

impl BuildWarning {
    pub fn new(
        code: impl Into<String>,
        level: impl Into<String>,
        file: impl Into<String>,
        line: i64,
        column: i64,
        text: impl Into<String>,
    ) -> Self {
        BuildWarning {
            code: code.into(),
            line,
            column,
            file: file.into(),
            text: text.into(),
            level: level.into(),
        }
    }
}

/// 类（面对象）：既是编译期的类定义，也是运行期的类实例。
pub struct DicClass {
    /// 类变量表（实例成员变量）。
    pub local_value: Arc<Val>,
    /// 类内词条：类别 -> 词条（如 "函数"/"内部"/"new"）。
    pub dic_funcs: Arc<HashMap<String, Vec<Arc<BuildDic>>>>,
    /// 类内原生函数（Fn）。
    pub fn_map: Arc<HashMap<String, NasFunc>>,
}

impl DicClass {
    pub fn new() -> Arc<DicClass> {
        Arc::new(DicClass {
            local_value: Val::arc(),
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: Arc::new(HashMap::new()),
        })
    }

    /// 构建函数名 -> 词条的索引（去 `->` 后缀，跳过保留钩子）。
    pub fn get_func_index(&self) -> HashMap<String, Vec<Arc<BuildDic>>> {
        build_func_index(&self.dic_funcs)
    }
}

/// 类实例 = 类定义的数据（局部值深拷贝后）。语义上与 `DicClass` 同型。
pub type ClassInstance = DicClass;

/// 函数框：`变量:函数>` 存储的可调用体。
#[derive(Debug, Clone)]
pub struct FuncBox {
    pub default: String,
    pub content: Vec<String>,
    pub line_nums: Vec<i64>,
    /// 正文编译缓存：函数框在循环 / 请求热路径反复调用时免去每轮 `parse_body`+`compile`。
    pub compiled: Arc<Mutex<CompiledBody>>,
}

impl FuncBox {
    /// 取函数框正文的编译指令（首次调用时编译并缓存；行号沿用函数框自身的 `line_nums`）。
    pub fn compiled_instrs(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        BuildDic::cached_instrs(&self.compiled, env, &self.content, &self.line_nums)
    }
}

/// 原生（Rust）函数签名（函数值，非执行上下文）。
pub type NasFunc = Arc<dyn Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync>;

/// 注入原生函数 + 参数规则。
///
/// `l` 为**最多参数个数**，`unlimited` 为无上限开关（为真时不校验参数个数）。
/// 仅当实际参数个数**超过上限**时才报「参数数量错误(需要N，实际M)」；不足上限
/// 不再拦截，由函数内部自行判断。
#[derive(Clone)]
pub struct InjectableFunc {
    pub l: u32,
    pub unlimited: bool,
    pub f: NasFunc,
}

impl InjectableFunc {
    pub fn new(l: u32, unlimited: bool, f: NasFunc) -> Self {
        InjectableFunc { l, unlimited, f }
    }

    /// 转为普通 `NasFunc`：调用前按上限校验参数个数（最多 N 个），超出时返回
    /// 「参数数量错误(需要N，实际M)」，由引擎统一走 `handle_func_error`。
    /// `unlimited` 为真时不校验，与未提供规则完全一致。
    pub fn into_nas(self) -> NasFunc {
        if self.unlimited {
            return self.f;
        }
        let l = self.l;
        let f = self.f;
        Arc::new(move |d: &mut DicInputs| -> Result<Value, EngineError> {
            if d.len() > l as usize {
                return Err(EngineError::new(format!(
                    "参数数量错误(需要{}，实际{})",
                    l,
                    d.len()
                )));
            }
            f(d)
        })
    }
}

impl From<NasFunc> for InjectableFunc {
    /// 缺省（无上限）= 与现状完全相同的默认行为（不校验参数个数）。
    fn from(f: NasFunc) -> Self {
        InjectableFunc {
            l: 0,
            unlimited: true,
            f,
        }
    }
}

/// 触发词匹配索引。
pub struct TriggerIndex {
    pub plain: HashMap<String, Vec<usize>>,
    pub regex: Vec<usize>,
}

/// 词库编译结果。
pub struct BuildValue {
    pub dic: Vec<Arc<BuildDic>>,
    pub dic_funcs: HashMap<String, Vec<Arc<BuildDic>>>,
    pub class: HashMap<String, Arc<DicClass>>,
    /// 是否存在类（免去无类词库每行解析 class_values 的锁）。
    pub has_classes: AtomicBool,
    /// 自定义函数（含 bot 注入的原生函数）。
    pub my_func: HashMap<String, NasFunc>,
    pub bot_imports: Vec<String>,
    pub warnings: Vec<BuildWarning>,
    /// 编译期资源变量（`//@资源`）。
    pub resources: HashMap<String, Value>,
    /// 一次性资源变量名集合（`//@一次性资源`）。
    pub once_resources: HashSet<String>,
    /// 依赖文件 -> 内容 hash（编译缓存指纹）。
    pub deps: HashMap<String, String>,
    /// 词库文件所在目录（绝对路径）。
    pub dir: String,
    /// 沙箱模式标记。
    pub sandbox: bool,
    /// 沙箱函数黑名单/白名单。
    pub sandbox_funcs: HashSet<String>,
    pub sandbox_allow: HashSet<String>,
    /// 运行时标记：是否正在执行词库头部。
    pub in_header: AtomicBool,

    pub(crate) func_index: Mutex<Option<Arc<HashMap<String, Vec<Arc<BuildDic>>>>>>,
    pub(crate) trigger_index: Mutex<Option<Arc<TriggerIndex>>>,
    pub(crate) class_values: Mutex<Option<Arc<HashMap<String, Arc<Val>>>>>,
    /// 可被 `$名 参数$` 调用的名字集合（本地函数 + 注入原生函数），惰性缓存。
    /// 供编译期判定「函数必然解析」以安全折叠其参数常量算术。
    pub(crate) callable_names: Mutex<Option<Arc<HashSet<String>>>>,
    /// 编译期折叠环境（可调用函数名 + 类对象方法名）惰性缓存。
    pub(crate) fold_env: Mutex<Option<Arc<crate::lower::FoldEnv>>>,
    /// 类脚本方法解析缓存：`类名 -> 方法名 -> 解析结果`。
    /// `class` 在构建后不再变化，且键为稳定字符串（非 `Arc` 指针），故缓存安全；
    /// 嵌套结构使**命中路径无分配**（直接按 `&str` 查找）。
    pub(crate) method_cache: Mutex<HashMap<String, HashMap<String, Option<(Arc<BuildDic>, bool)>>>>,
    /// Cranelift JIT 编译额度（**每词库一份**：超出只禁用本词库）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) jit_budget: crate::jit::JitBudget,
    /// 函数表代次：`merge_funcs` / 注入原生函数时递增，供 JIT 判定原生代码是否过期。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) func_gen: AtomicU64,
}

impl Default for BuildValue {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildValue {
    pub fn new() -> BuildValue {
        // `_继承_` 为引擎保留变量：词库构建时提前登记，保证运行期动态写入也落在静态槽上
        // （`$函数$` 热路径按槽读取，见 `interp::funcs`）。
        let _ = crate::value::intern("_继承_");
        BuildValue {
            dic: Vec::new(),
            dic_funcs: HashMap::new(),
            class: HashMap::new(),
            has_classes: AtomicBool::new(false),
            my_func: HashMap::new(),
            bot_imports: Vec::new(),
            warnings: Vec::new(),
            resources: HashMap::new(),
            once_resources: HashSet::new(),
            deps: HashMap::new(),
            dir: String::new(),
            sandbox: false,
            sandbox_funcs: HashSet::new(),
            sandbox_allow: HashSet::new(),
            in_header: AtomicBool::new(false),
            func_index: Mutex::new(None),
            trigger_index: Mutex::new(None),
            class_values: Mutex::new(None),
            callable_names: Mutex::new(None),
            fold_env: Mutex::new(None),
            method_cache: Mutex::new(HashMap::new()),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_budget: crate::jit::JitBudget::default(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            func_gen: AtomicU64::new(0),
        }
    }

    /// 合并运行时注入函数（`FuncText` 继承）。
    pub fn merge_funcs(&mut self, others: &[Arc<BuildDic>]) {
        if others.is_empty() {
            return;
        }
        self.dic_funcs
            .entry("函数".to_string())
            .or_default()
            .extend(others.iter().cloned());
        *self.func_index.lock().unwrap() = None;
        *self.callable_names.lock().unwrap() = None;
        *self.fold_env.lock().unwrap() = None;
        // 函数表变了：既有原生代码可能解析到别的词条，推进代次使其立即失效。
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        self.func_gen.fetch_add(1, Ordering::Relaxed);
    }

    /// 函数表代次（JIT 用来判定原生代码是否过期）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub fn func_generation(&self) -> u64 {
        self.func_gen.load(Ordering::Relaxed)
    }

    /// 本词库已编译的原生代码块数量（JIT 未启用 / 未编译时为 0）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub fn jit_compiled(&self) -> u32 {
        self.jit_budget.used()
    }

    /// 函数名 -> 词条索引（惰性缓存）。
    pub fn get_func_index(&self) -> Arc<HashMap<String, Vec<Arc<BuildDic>>>> {
        let mut cache = self.func_index.lock().unwrap();
        if let Some(idx) = cache.as_ref() {
            return idx.clone();
        }
        let idx = Arc::new(build_func_index(&self.dic_funcs));
        *cache = Some(idx.clone());
        idx
    }

    /// 可被 `$名 参数$` 调用的名字集合（本地函数 + 注入原生函数），惰性缓存。
    ///
    /// 编译期据此判定「该 `$...$` 必然解析到函数」——只有必然解析时，其参数的 `[算术]`
    /// 才会被引擎求值，折叠常数算术才与运行期等价（未知函数会原样回显 `$...$`）。
    pub fn callable_names(&self) -> Arc<HashSet<String>> {
        let mut cache = self.callable_names.lock().unwrap();
        if let Some(v) = cache.as_ref() {
            return v.clone();
        }
        let mut set = HashSet::new();
        // 本地函数：`[函数]名`（本词库私有）/ `[公开函数]名`（对外公开），
        // 均可带 `->出参`（与 `build_func_index` 同规则、同保留词过滤）。
        for cat in ["函数", "公开函数"] {
            let Some(list) = self.dic_funcs.get(cat) else {
                continue;
            };
            for item in list {
                if is_reserved_trigger(&item.trigger) {
                    continue;
                }
                let name = match item.trigger.rfind("->") {
                    Some(i) => &item.trigger[..i],
                    None => item.trigger.as_str(),
                };
                set.insert(name.to_string());
            }
        }
        // 注入的原生函数。
        for name in self.my_func.keys() {
            set.insert(name.clone());
        }
        let v = Arc::new(set);
        *cache = Some(v.clone());
        v
    }

    /// 编译期「可安全折叠」环境（可调用函数名 + 类对象方法名），惰性缓存。
    ///
    /// 供编译期判定 `$名 参数$` 是否必然解析到函数/方法——只有必然解析时其参数才会被
    /// 引擎 `count` 求值，折叠常量算术才与运行期等价。
    pub fn fold_env(&self) -> Arc<crate::lower::FoldEnv> {
        let mut cache = self.fold_env.lock().unwrap();
        if let Some(v) = cache.as_ref() {
            return v.clone();
        }
        // 类对象调用可解析的方法集：类名 -> 方法名（继承链的脚本方法 + 原生 fn_map 方法）。
        let mut class_methods: HashMap<String, HashSet<String>> = HashMap::new();
        for cname in self.class.keys() {
            let mut set = HashSet::new();
            for cn in class_chain(&self.class, cname) {
                let Some(c) = self.class.get(&cn) else {
                    continue;
                };
                for cat in ["函数", "私有函数"] {
                    if let Some(list) = c.dic_funcs.get(cat) {
                        for e in list {
                            let m = match e.trigger.rfind("->") {
                                Some(i) => &e.trigger[..i],
                                None => e.trigger.as_str(),
                            };
                            if !is_reserved_trigger(m) {
                                set.insert(m.to_string());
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
        let v = Arc::new(crate::lower::FoldEnv {
            funcs: (*self.callable_names()).clone(),
            class_methods,
            no_func_fold: false,
        });
        *cache = Some(v.clone());
        v
    }

    /// 解析类脚本方法（`函数`/`私有函数`，沿继承链），带 `类名 -> 方法名` 缓存。
    ///
    /// 结果只依赖构建后不再变化的 `class`，故可安全缓存；对同一实例方法的重复调用省去
    /// `class_find_method` 的线性扫描。命中/未命中都缓存（未命中亦为稳定结论）。
    pub fn resolve_class_method(
        &self,
        class_name: &str,
        method: &str,
    ) -> Option<(Arc<BuildDic>, bool)> {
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

    /// 返回生命周期钩子（`初始化`）与头部中间件词条。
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

    /// 返回头部词块。
    pub fn header_entry(&self) -> Option<Arc<BuildDic>> {
        self.dic
            .iter()
            .find(|e| e.trigger == HEADER_TRIGGER)
            .cloned()
    }

    /// 库初始化词条（按并入顺序）：`(库名, 词条, 是否头部代码)`。
    ///
    /// 由 `$引入 <库名>$` 从库入口带入（见 [`LIB_INIT_PREFIX`]），在词库首次执行时各跑一次。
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

    /// 本词库引入 / 带入的库名（去重）：来自词条 owner、子包 `source_lib` 与库初始化词条。
    ///
    /// 供运行时在首次执行前加载各库的私有扩展；不依赖库是否有 `[f]初始化`。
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

    /// 触发词匹配索引（惰性缓存）。
    pub fn get_trigger_index(&self) -> Arc<TriggerIndex> {
        let mut cache = self.trigger_index.lock().unwrap();
        if let Some(idx) = cache.as_ref() {
            return idx.clone();
        }
        let idx = Arc::new(build_trigger_index(&self.dic));
        *cache = Some(idx.clone());
        idx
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

    /// 类名 -> 类变量表（惰性缓存）。
    pub fn class_values(&self) -> Arc<HashMap<String, Arc<Val>>> {
        let mut cache = self.class_values.lock().unwrap();
        if let Some(v) = cache.as_ref() {
            return v.clone();
        }
        let mut m = HashMap::new();
        for (name, c) in self.class.iter() {
            m.insert(name.clone(), c.local_value.clone());
        }
        let v = Arc::new(m);
        *cache = Some(v.clone());
        v
    }

    /// 解析类标识（类名字符串或类实例）为类数据。
    pub fn resolve_class_data(&self, class: &Value) -> Option<Arc<DicClass>> {
        match class {
            Value::Str(name) if !name.is_empty() => self.class.get(name).cloned(),
            Value::Class(c) => Some(c.clone()),
            _ => None,
        }
    }

    /// 注入编译期资源变量（`//@资源`）。
    pub fn apply_resources(&self, val: &Arc<Val>) {
        for (name, content) in &self.resources {
            if self.once_resources.contains(name) {
                val.set_once(name, content.clone());
            } else {
                val.set(name, content.clone());
            }
        }
    }
}

/// 从 `dic_funcs` 的「函数」/「公开函数」类别构建函数名索引（去掉 `->` 后缀，跳过保留钩子）。
///
/// 同一名字在两类都出现时，「函数」（本词库私有，含自身定义）排在「公开函数」前，
/// 保证「词库自身定义优先于自动引入/被引入的公开函数」。
pub fn build_func_index(
    dic_funcs: &HashMap<String, Vec<Arc<BuildDic>>>,
) -> HashMap<String, Vec<Arc<BuildDic>>> {
    let mut idx: HashMap<String, Vec<Arc<BuildDic>>> = HashMap::new();
    for cat in ["函数", "公开函数"] {
        let Some(list) = dic_funcs.get(cat) else {
            continue;
        };
        for item in list {
            if is_reserved_trigger(&item.trigger) {
                continue;
            }
            let name = match item.trigger.rfind("->") {
                Some(i) => item.trigger[..i].to_string(),
                None => item.trigger.clone(),
            };
            idx.entry(name).or_default().push(item.clone());
        }
    }
    idx
}

pub fn is_reserved_trigger(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER
}

/// 「并入」时仍需保留的词条名：生命周期钩子（`初始化` / 头部中间件）与库初始化词条
/// （`库初始化::<库名>`，由 [`crate::imports::transform_lib_entry`] 改名）。
///
/// 供 [`crate::parser`] 自动引入与 [`crate::imports::merge_import_value`] 过滤：
/// 私有全局 `[函数]` 其余词条不并入，仅这些保留钩子随库入口带入。
pub fn is_merge_reserved(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER || t.starts_with(LIB_INIT_PREFIX)
}

/// 类的父类名（由 `[继承:类名]父类名` 声明）。
pub fn class_parent(classes: &HashMap<String, Arc<DicClass>>, name: &str) -> Option<String> {
    let c = classes.get(name)?;
    let first = c.dic_funcs.get("继承")?.first()?;
    let p = first.trigger.trim();
    if p.is_empty() {
        None
    } else {
        Some(p.to_string())
    }
}

/// 类的继承链：自身在前、祖先在后（去环、限深）。
pub fn class_chain(classes: &HashMap<String, Arc<DicClass>>, name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = Some(name.to_string());
    while let Some(n) = cur {
        if n.is_empty() || out.iter().any(|x| x == &n) || out.len() > 64 {
            break;
        }
        out.push(n.clone());
        cur = class_parent(classes, &n);
    }
    out
}

/// 由类实例/类定义反查类名：优先取实例/定义上**显式携带**的类名，回退按 `dic_funcs` 的 `Arc` 同一性。
pub fn class_name_of(
    classes: &HashMap<String, Arc<DicClass>>,
    class_data: &Arc<DicClass>,
) -> Option<String> {
    if let Some(n) = class_data.local_value.class_name() {
        if classes.contains_key(&n) {
            return Some(n);
        }
    }
    classes
        .iter()
        .find(|(_, c)| Arc::ptr_eq(&c.dic_funcs, &class_data.dic_funcs))
        .map(|(n, _)| n.clone())
}

/// 类的实例成员默认值（父类在前、子类覆盖）：(名, 默认正文, 是否私有)。
pub fn class_member_defaults(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
) -> Vec<(String, String, bool)> {
    let mut map: HashMap<String, (String, bool)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for cn in class_chain(classes, name).iter().rev() {
        let Some(c) = classes.get(cn) else { continue };
        for (cat, private) in [("成员", false), ("私有成员", true)] {
            if let Some(list) = c.dic_funcs.get(cat) {
                for e in list {
                    if !map.contains_key(&e.trigger) {
                        order.push(e.trigger.clone());
                    }
                    map.insert(e.trigger.clone(), (e.text.join("\n"), private));
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|k| map.get(&k).map(|(b, p)| (k.clone(), b.clone(), *p)))
        .collect()
}

/// 沿继承链查找方法（自身优先）：返回 (词条, 是否私有)。
pub fn class_find_method(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
    method: &str,
) -> Option<(Arc<BuildDic>, bool)> {
    for cn in class_chain(classes, name) {
        let Some(c) = classes.get(&cn) else { continue };
        for (cat, private) in [("函数", false), ("私有函数", true)] {
            if let Some(list) = c.dic_funcs.get(cat) {
                for e in list {
                    let m = match e.trigger.rfind("->") {
                        Some(i) => &e.trigger[..i],
                        None => &e.trigger[..],
                    };
                    if m == method && !is_reserved_trigger(m) {
                        return Some((e.clone(), private));
                    }
                }
            }
        }
    }
    None
}

/// 成员是否私有（沿继承链查 `私有成员`）。
pub fn class_member_private(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
    member: &str,
) -> bool {
    for cn in class_chain(classes, name) {
        let Some(c) = classes.get(&cn) else { continue };
        if let Some(list) = c.dic_funcs.get("私有成员") {
            if list.iter().any(|e| e.trigger == member) {
                return true;
            }
        }
    }
    false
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

fn build_trigger_index(list: &[Arc<BuildDic>]) -> TriggerIndex {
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

// ===================== 运行时执行上下文 =====================

/// 系统状态：Stop / Halted / InTry / NoFunc / Cancel。
pub struct SysState {
    pub stop: AtomicBool,
    pub halted: AtomicBool,
    pub in_try: AtomicBool,
    pub no_func: AtomicBool,
    /// 外部取消标志：超时入口放弃等待后置位，使仍在运行的解释器在下一个检查点退出，
    /// 避免被放弃的子线程（及其持有的词库/变量表）长期驻留。
    pub cancel: AtomicBool,
}

impl SysState {
    pub fn new() -> Arc<SysState> {
        Arc::new(SysState {
            stop: AtomicBool::new(false),
            halted: AtomicBool::new(false),
            in_try: AtomicBool::new(false),
            no_func: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        })
    }

    /// 复位以便复用（仅由函数帧池在确认无外部引用时调用）。
    pub fn reset_for_reuse(&self) {
        self.stop.store(false, Ordering::Relaxed);
        self.halted.store(false, Ordering::Relaxed);
        self.in_try.store(false, Ordering::Relaxed);
        self.no_func.store(false, Ordering::Relaxed);
        self.cancel.store(false, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for DicClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DicClass")
            .field("dic_funcs", &self.dic_funcs.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// 输出缓冲。
pub struct SingleValue {
    inner: Mutex<String>,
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

/// 一次执行实例的上下文。
pub struct ExecCtx {
    pub dic: Arc<BuildValue>,
    pub val: DicVal,
    pub sys: Arc<SysState>,
    pub output: Arc<SingleValue>,
    /// 当前执行是否来自正文触发词匹配。
    pub trigger: bool,
    /// 当前语句行号（1-based）。
    pub cur_line: AtomicI64,
    /// 当前执行所在词条的**库归属**（见 [`BuildDic::owner`]）：`None` = 引入方自身 /
    /// 非库上下文。进入被调词条正文时切换为该词条的 owner，供私有全局函数过滤使用。
    pub owner: Option<Arc<str>>,
    /// 调用方的局部变量表（仅**自动引入库**的 `[公开函数]` 帧填写）。
    ///
    /// 自动引入库里的执行器快捷函数（`lib/词库执行.n` 的 `执行词库` / `执行词库文件`）
    /// 自身有独立函数帧，需要据此还原真正的调用方变量表，使 `创建执行` 的
    /// `继承` / `互通` 模式仍作用于调用方而不是包装函数帧。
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

    /// 同 [`ExecCtx::child_with_val`]，但把 owner 显式设为传入值。
    /// 供「进入某条 `BuildDic` 正文」时把执行归属切换到该词条的库。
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

/// 供需要写入输出/读取变量的辅助逻辑使用。
pub fn current_path(ctx: &ExecCtx) -> String {
    ctx.val
        .root()
        .get_raw("_词库路径_")
        .and_then(|v| match v {
            Value::Str(s) => Some(s),
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Args;
    use crate::value::DicVal;

    /// 构造带 `argc` 个字符串参数的入参（`list[0]` 为函数名占位）。
    fn inputs_with(argc: usize) -> DicInputs {
        let mut list = vec!["测试函数".to_string()];
        for i in 0..argc {
            list.push(format!("a{}", i + 1));
        }
        DicInputs::new(
            Arc::new(BuildValue::new()),
            DicVal::new(),
            Args::from_strings(list),
            SingleValue::arc(),
        )
    }

    /// 返回一个记录「实际收到的参数个数与内容」的注入函数。
    fn recorder(seen: Arc<Mutex<(usize, String)>>) -> NasFunc {
        Arc::new(move |d: &mut DicInputs| {
            *seen.lock().unwrap() = (d.len(), d.inputs.string_after(1));
            Ok(Value::Str(String::new()))
        })
    }

    #[test]
    fn inject_l_caps_at_max_number() {
        // 新机制：`l` 为「最多参数个数」；不足上限放行，超出上限报错。
        let f = InjectableFunc::new(4, false, recorder(Arc::new(Mutex::new((0, String::new())))));
        let mut d3 = inputs_with(3);
        assert!(f.clone().into_nas()(&mut d3).is_ok(), "3 个参数应通过");
        let mut d4 = inputs_with(4);
        assert!(f.clone().into_nas()(&mut d4).is_ok(), "4 个参数应通过");
        let mut d2 = inputs_with(2);
        assert!(
            f.clone().into_nas()(&mut d2).is_ok(),
            "2 个参数不足上限应放行"
        );
        let mut d5 = inputs_with(5);
        let err = f.into_nas()(&mut d5).unwrap_err();
        assert!(
            err.message.contains("参数数量错误(需要4，实际5)"),
            "got {}",
            err.message
        );
    }

    #[test]
    fn inject_l_dotdot_has_no_upper_bound() {
        // unlimited=true：无上限，任意个数（含 0）都放行；剩余参数按空格拆分后原样传入。
        let seen = Arc::new(Mutex::new((0usize, String::new())));
        let f = InjectableFunc::new(1, true, recorder(seen.clone()));
        let mut d3 = inputs_with(3);
        assert!(f.into_nas()(&mut d3).is_ok());
        let (n, joined) = seen.lock().unwrap().clone();
        assert_eq!(n, 3, "应原样收到 3 个参数");
        assert_eq!(joined, "a1 a2 a3", "剩余参数应完整拆分传入");

        let mut d0 = inputs_with(0);
        assert!(
            InjectableFunc::new(1, true, recorder(seen.clone())).into_nas()(&mut d0).is_ok(),
            "无上限规则不应拦截 0 参数调用"
        );
    }

    #[test]
    fn inject_unlimited_ignores_l() {
        // unlimited=true 时忽略 `l`：实参个数超过 `l` 也不报错（与旧规则 `N..` 一致）。
        let seen = Arc::new(Mutex::new((0usize, String::new())));
        let f = InjectableFunc::new(1, true, recorder(seen.clone()));
        let mut d5 = inputs_with(5);
        assert!(f.into_nas()(&mut d5).is_ok(), "无上限时不应按 l 拦截");
        assert_eq!(seen.lock().unwrap().0, 5);
    }

    #[test]
    fn inject_l_exact_number_is_upper_bound() {
        let f = InjectableFunc::new(3, false, recorder(Arc::new(Mutex::new((0, String::new())))));
        let mut d3 = inputs_with(3);
        assert!(f.clone().into_nas()(&mut d3).is_ok());
        let mut d2 = inputs_with(2);
        assert!(f.clone().into_nas()(&mut d2).is_ok(), "不足上限应放行");
        let mut d4 = inputs_with(4);
        assert!(f.into_nas()(&mut d4).is_err(), "超出上限应报错");
    }

    #[test]
    fn inject_default_l_from_nasfunc_keeps_old_behavior() {
        // 未提供规则（From<NasFunc>）→ 不校验参数个数，与旧注入完全一致。
        let f: InjectableFunc = recorder(Arc::new(Mutex::new((0, String::new())))).into();
        for argc in [0usize, 1, 3, 9] {
            let mut d = inputs_with(argc);
            assert!(f.clone().into_nas()(&mut d).is_ok(), "argc={} 应放行", argc);
        }
    }
}
