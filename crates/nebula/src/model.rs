use std::collections::{HashMap, HashSet};
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use crate::error::EngineError;
use crate::inputs::DicInputs;
use crate::value::{DicVal, Val, Value};

pub const HEADER_TRIGGER: &str = "@头部";
pub const MAIN_TRIGGER: &str = "main";
pub const INIT_TRIGGER: &str = "初始化";
pub const LIB_INIT_PREFIX: &str = "库初始化::";
pub const LIB_INIT_MIDDLEWARE_SUFFIX: &str = "::中间件";

/// 引擎内部属性写块指向当前实例的保留名；用户代码用类名访问自己。
pub const SELF: &str = "_自身_";

/// 词条字节码槽。
///
/// `ready` 是热路径的无锁快读槽：函数 / 词条每次调用只做一次原子读，不再加锁；
/// `lazy` 只保存磁盘缓存带来的待解码载荷，首次调用时取出并解码一次。
#[derive(Debug, Default)]
pub struct CompiledBody {
    ready: std::sync::OnceLock<Arc<Vec<crate::compile::Instr>>>,
    lazy: Mutex<Option<String>>,
}

impl CompiledBody {
    /// 尚未编译的空槽。
    pub fn none() -> Self {
        Self::default()
    }

    /// 由磁盘缓存的编码字节码创建：到首次调用时才解码。
    pub fn lazy(code: String) -> Self {
        Self {
            ready: std::sync::OnceLock::new(),
            lazy: Mutex::new(Some(code)),
        }
    }

    /// 已就绪的字节码（无锁读）。
    fn ready(&self) -> Option<Arc<Vec<crate::compile::Instr>>> {
        self.ready.get().cloned()
    }
}

/// 一条装饰器调用：`@$名称 参数...$` 绑定的目标词条。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorCall {
    pub name: String,
    pub args: Vec<String>,
    /// `@$` 所在行号（1 起算），用于诊断定位。
    pub line: i64,
}

#[derive(Debug, Clone)]
pub struct BuildDic {
    pub trigger: String,
    pub text: Vec<String>,
    pub line_nums: Vec<i64>,
    pub param_rule: String,
    /// 返回值类型标注（`=> 类型`）；None 表示不检查。
    pub ret_type: Option<crate::types::Type>,
    /// 函数头声明的泛型类型变量（`名称<T, U>`）。
    pub type_params: Vec<String>,
    pub desc: String,
    pub trigger_line: i64,
    pub owner: Option<Arc<str>>,
    pub source_lib: Option<Arc<str>>,
    /// 词条来源文件（绝对或词库解析时的路径）；用于导入模块断点定位。
    pub source_path: Arc<str>,

    pub private: bool,
    pub auto_import: bool,
    /// `@$装饰器 参数...$`：构建期求值后清空，不进运行时。
    pub decorators: Vec<DecoratorCall>,
    /// `[装饰器:变量名]名称` 声明的局部变量名：执行装饰器正文前写入当前函数指针。
    pub pointer_var: Option<String>,
    pub compiled: Arc<CompiledBody>,
    pub compiled_lines: Arc<CompiledBody>,
    /// 调试器挂载时的字节码槽（禁用函数折叠）：函数断点与单步进入函数体都依赖它。
    pub compiled_debug: Arc<CompiledBody>,
    pub compiled_lines_debug: Arc<CompiledBody>,
    pub(crate) var_needs: std::sync::OnceLock<VarNeeds>,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) jit: Arc<crate::jit::JitState>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct VarNeeds {
    pub trigger: bool,
    pub trigger_word: bool,
    pub paren0: bool,
    pub params: bool,
}

/// 调试态编译环境：禁用函数折叠，保证 `$函数$` 在运行时真的被调用——
/// 折叠成常量后函数体不产生行事件，函数断点、单步进入与异常栈都会失效。
fn debug_fold_env() -> Arc<crate::lower::FoldEnv> {
    Arc::new(crate::lower::FoldEnv {
        no_func_fold: true,
        ..Default::default()
    })
}

const VAR_NEEDS_ALL: VarNeeds = VarNeeds {
    trigger: true,
    trigger_word: true,
    paren0: true,
    params: true,
};

/// 扫描函数正文，得出保留变量需要标记。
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
            ret_type: None,
            type_params: Vec::new(),
            desc: String::new(),
            trigger_line: 0,
            owner: None,
            source_lib: None,
            source_path: Arc::from(""),
            private: false,
            auto_import: false,
            decorators: Vec::new(),
            pointer_var: None,
            compiled: Arc::new(CompiledBody::none()),
            compiled_lines: Arc::new(CompiledBody::none()),
            compiled_debug: Arc::new(CompiledBody::none()),
            compiled_lines_debug: Arc::new(CompiledBody::none()),
            var_needs: std::sync::OnceLock::new(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit: Arc::new(Default::default()),
        }
    }

    /// 本词条函数帧需要注入的保留变量（首次调用时扫描正文并缓存）。
    pub fn var_needs(&self) -> VarNeeds {
        *self.var_needs.get_or_init(|| scan_var_needs(&self.text))
    }

    /// 取本词条正文的编译指令（首次调用时编译并缓存）。
    pub fn compiled_instrs(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        if crate::debug::attached() {
            return Self::cached_instrs(
                &self.compiled_debug,
                debug_fold_env(),
                &self.text,
                &self.line_nums,
            );
        }
        Self::cached_instrs(&self.compiled, env, &self.text, &self.line_nums)
    }

    /// 取本词条正文的编译指令（带词条自身的 line_nums，用于触发词 / 事件 / 中间件路径）。
    pub fn compiled_instrs_lines(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        if crate::debug::attached() {
            return Self::cached_instrs(
                &self.compiled_lines_debug,
                debug_fold_env(),
                &self.text,
                &self.line_nums,
            );
        }
        Self::cached_instrs(&self.compiled_lines, env, &self.text, &self.line_nums)
    }

    pub(crate) fn cached_instrs(
        slot: &Arc<CompiledBody>,
        env: Arc<crate::lower::FoldEnv>,
        text: &[String],
        line_nums: &[i64],
    ) -> Arc<Vec<crate::compile::Instr>> {
        // 热路径：已就绪的字节码只做原子读，不再经过互斥锁。
        if let Some(v) = slot.ready() {
            return v;
        }
        let mut lazy = slot.lazy.lock().unwrap();
        if let Some(v) = slot.ready() {
            return v;
        }
        if let Some(json) = lazy.take() {
            if let Some(mut v) = crate::compile::decode_instrs(&json) {
                for i in &mut v {
                    i.restore_lower();
                }
                let v = Arc::new(v);
                let _ = slot.ready.set(v.clone());
                return v;
            }
        }
        let v = Self::compile_instrs(text, line_nums, env);
        let _ = slot.ready.set(v.clone());
        v
    }

    /// 供预编译产物（磁盘编译缓存 / 单文件运行器载荷）使用的字节码。
    pub fn precompiled_instrs(&self) -> Arc<Vec<crate::compile::Instr>> {
        let env = crate::lower::FoldEnv {
            no_func_fold: true,
            ..Default::default()
        };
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

#[derive(Debug, Clone)]
pub struct BuildWarning {
    pub code: String,
    pub line: i64,
    pub column: i64,
    pub file: String,
    pub text: String,
    pub level: String,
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

pub struct DicClass {
    pub local_value: Arc<Val>,
    pub dic_funcs: Arc<HashMap<String, Vec<Arc<BuildDic>>>>,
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

    /// 构建函数名 -> 词条的索引（去 -> 后缀，跳过保留钩子）。
    pub fn get_func_index(&self) -> HashMap<String, Vec<Arc<BuildDic>>> {
        build_func_index(&self.dic_funcs)
    }
}

pub type ClassInstance = DicClass;

/// 函数值正文来源。
///
/// 词条函数值（`%函数@名%`）只持有词条引用，正文与编译缓存都跟词条共享，
/// 等价于函数指针；只有匿名函数块（`[函数]`）才有自己的一份正文。
#[derive(Debug, Clone)]
pub enum FuncBody {
    Entry(Arc<BuildDic>),
    Text {
        content: Vec<String>,
        line_nums: Vec<i64>,
        compiled: Arc<CompiledBody>,
    },
}

#[derive(Debug, Clone)]
pub struct FuncBox {
    pub default: String,
    pub body: FuncBody,
    /// 命名参数规则（来自 [函数]名 名 名=默认值）；空表示按位置传参。
    pub params: String,
    /// 返回值类型标注（`=> 类型`）；None 表示不检查。
    pub ret_type: Option<crate::types::Type>,
    /// 函数头声明的泛型类型变量（`名称<T, U>`）；引用函数值时沿用。
    pub type_params: Vec<String>,
    pub owner: Option<Arc<str>>,
    /// 函数定义所在源码文件；空表示未知，调试时回退到主词库路径。
    pub source_path: Arc<str>,
    /// 闭包捕获的环境快照（定义时帧内变量）；None 表示按调用方作用域播种。
    pub captured: Option<Arc<HashMap<String, Value>>>,
    /// 函数框定义时绑定的变量名，调用时用于自引用（`$自身$`）；空表示无。
    pub self_name: String,
}

impl FuncBox {
    /// 由词条定义创建函数值（`%函数@名%`）。
    ///
    /// 只保存词条引用，不拷贝正文：同一词条的所有函数值共用词条正文与编译缓存。
    pub fn from_entry(entry: &Arc<BuildDic>) -> Arc<FuncBox> {
        Arc::new(FuncBox {
            default: String::new(),
            body: FuncBody::Entry(entry.clone()),
            params: entry.param_rule.clone(),
            ret_type: entry.ret_type.clone(),
            type_params: entry.type_params.clone(),
            owner: entry.owner.clone(),
            source_path: entry.source_path.clone(),
            captured: None,
            self_name: String::new(),
        })
    }

    /// 取函数框正文的编译指令：词条函数值复用词条缓存，匿名函数块按自身缓存编译。
    pub fn compiled_instrs(
        &self,
        env: Arc<crate::lower::FoldEnv>,
    ) -> Arc<Vec<crate::compile::Instr>> {
        match &self.body {
            FuncBody::Entry(entry) => entry.compiled_instrs(env),
            FuncBody::Text {
                content,
                line_nums,
                compiled,
            } => {
                if crate::debug::attached() {
                    return BuildDic::compile_instrs(content, line_nums, debug_fold_env());
                }
                BuildDic::cached_instrs(compiled, env, content, line_nums)
            }
        }
    }
}

pub type NasFunc = Arc<dyn Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync>;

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

    /// 转为普通 NasFunc：调用前按上限校验参数个数（最多 N 个），超出时返回 「参数数量错误(需要N，实际M)」，由引擎统一走 handle_func_error。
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

pub struct TriggerIndex {
    pub plain: HashMap<String, Vec<usize>>,
    pub regex: Vec<usize>,
}

/// 接口成员签名（编译期契约）。
#[derive(Debug, Clone)]
pub struct InterfaceMethod {
    pub name: String,
    /// `方法(参数1,参数2)` 的参数个数；`方法` 形式为 None，不约束参数。
    pub params: Option<usize>,
    /// `=> 类型` 的原始返回类型文本；未标注为 None，不约束。
    pub ret_type: Option<String>,
}

/// `[接口:名]` 声明及其成员。
#[derive(Debug, Clone)]
pub struct InterfaceDecl {
    pub name: String,
    pub methods: Vec<InterfaceMethod>,
    pub line: i64,
}

/// `[实现:类]接口1,接口2` 关系（编译期校验用）。
#[derive(Debug, Clone)]
pub struct InterfaceImpl {
    pub class: String,
    pub interfaces: Vec<String>,
    pub line: i64,
}

/// 枚举变体：名字 + 载荷字段名（空表示无载荷）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<String>,
}

/// `[枚举:名]` 声明及其变体。
#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub line: i64,
}

impl EnumDecl {
    /// 按名字找变体。
    pub fn variant(&self, name: &str) -> Option<&EnumVariant> {
        self.variants.iter().find(|v| v.name == name)
    }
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
    pub json_fields: HashMap<String, Vec<(String, crate::types::Type)>>,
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
    pub deps: HashMap<String, String>,
    pub dir: String,
    pub sandbox: bool,
    /// 是否启用函数黑白名单；与路径/网络沙箱分开，默认 true。
    pub func_sandbox: bool,
    pub sandbox_funcs: HashSet<String>,
    pub sandbox_allow: HashSet<String>,
    pub in_header: AtomicBool,

    pub(crate) func_index: std::sync::OnceLock<Arc<HashMap<String, Vec<Arc<BuildDic>>>>>,
    pub(crate) trigger_index: std::sync::OnceLock<Arc<TriggerIndex>>,
    pub(crate) class_values: std::sync::OnceLock<Arc<HashMap<String, Arc<Val>>>>,
    pub(crate) callable_names: std::sync::OnceLock<Arc<HashSet<String>>>,
    pub(crate) fold_env: std::sync::OnceLock<Arc<crate::lower::FoldEnv>>,
    pub(crate) method_cache: Mutex<HashMap<String, HashMap<String, Option<Arc<BuildDic>>>>>,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) jit_budget: crate::jit::JitBudget,
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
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
        self.sandbox || crate::sandbox::inherit_active()
    }

    /// 当前执行是否应启用函数黑白名单（路径/网络沙箱仍由 `sandboxed` 独立控制）。
    pub fn func_sandboxed(&self) -> bool {
        self.sandboxed() && self.func_sandbox
    }

    pub fn new() -> BuildValue {
        let _ = crate::value::intern("_继承_");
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
            deps: HashMap::new(),
            dir: String::new(),
            sandbox: false,
            func_sandbox: true,
            sandbox_funcs: HashSet::new(),
            sandbox_allow: HashSet::new(),
            in_header: AtomicBool::new(false),
            func_index: std::sync::OnceLock::new(),
            trigger_index: std::sync::OnceLock::new(),
            class_values: std::sync::OnceLock::new(),
            callable_names: std::sync::OnceLock::new(),
            fold_env: std::sync::OnceLock::new(),
            method_cache: Mutex::new(HashMap::new()),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_budget: crate::jit::JitBudget::default(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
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
        #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
        self.func_gen.fetch_add(1, Ordering::Relaxed);
    }

    /// 函数表代次（JIT 用来判定原生代码是否过期）。
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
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
            deps: self.deps.clone(),
            dir: self.dir.clone(),
            sandbox: self.sandbox,
            func_sandbox: self.func_sandbox,
            sandbox_funcs: self.sandbox_funcs.clone(),
            sandbox_allow: self.sandbox_allow.clone(),
            in_header: AtomicBool::new(self.in_header.load(Ordering::Relaxed)),
            func_index: std::sync::OnceLock::new(),
            trigger_index: std::sync::OnceLock::new(),
            class_values: std::sync::OnceLock::new(),
            callable_names: std::sync::OnceLock::new(),
            fold_env: std::sync::OnceLock::new(),
            method_cache: Mutex::new(HashMap::new()),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
            jit_budget: Default::default(),
            #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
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
    pub fn fold_env(&self) -> Arc<crate::lower::FoldEnv> {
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
                Arc::new(crate::lower::FoldEnv {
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
                let module = crate::runner::lib_module(lib);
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
    fn find_callable_in(&self, name: &str, owner: Option<&str>) -> Option<Arc<BuildDic>> {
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
    fn find_callable(&self, name: &str) -> Option<Arc<BuildDic>> {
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
fn merge_pointer_items(existing: Option<Value>, items: Vec<Value>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    let mut keep = |v: &Value| {
        if !matches!(v, Value::Func(_)) {
            out.push(v.clone());
        }
    };
    match existing {
        Some(Value::List(prev)) => {
            for v in prev.iter() {
                keep(v);
            }
        }
        Some(Value::Str(s)) => {
            let t = s.trim();
            if !t.is_empty() && t != "[]" {
                if let Some(Value::List(prev)) = crate::util::is_json_result(t) {
                    for v in prev.iter() {
                        keep(v);
                    }
                }
            }
        }
        _ => {}
    }
    out.extend(items);
    Value::list(out)
}

/// 从 dic_funcs 的「函数」/「公开函数」类别构建函数名索引（跳过保留钩子）。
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
            idx.entry(item.trigger.clone())
                .or_default()
                .push(item.clone());
        }
    }
    idx
}

pub fn is_reserved_trigger(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER
}

/// 「并入」时仍需保留的词条名：生命周期钩子（初始化 / 头部中间件）与库初始化词条 （库初始化::<库名>，由 [crate::imports::transform_lib_entry] 改名）。
pub fn is_merge_reserved(t: &str) -> bool {
    t == INIT_TRIGGER || t == HEADER_TRIGGER || t.starts_with(LIB_INIT_PREFIX)
}

/// 类的父类名（由 [继承:类名]父类名 声明）。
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

/// 由类实例/类定义反查类名：优先取实例/定义上显式携带的类名，回退按 dic_funcs 的 Arc 同一性。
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

/// 实例能否用 `name` 指向自己：实例所属类名，或继承链上任一祖先类名。
pub fn instance_named(
    classes: &HashMap<String, Arc<DicClass>>,
    inst: &Arc<ClassInstance>,
    name: &str,
) -> bool {
    if name.is_empty() {
        return false;
    }
    if inst.local_value.class_name().as_deref() == Some(name) {
        return true;
    }
    match class_name_of(classes, inst) {
        Some(cn) => class_chain(classes, &cn).iter().any(|c| c == name),
        None => false,
    }
}

/// 沿继承链查找方法（自身优先）。
pub fn class_find_method(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
    method: &str,
) -> Option<Arc<BuildDic>> {
    for cn in class_chain(classes, name) {
        let Some(c) = classes.get(&cn) else { continue };
        for cat in ["函数", "公开函数"] {
            if let Some(list) = c.dic_funcs.get(cat) {
                for e in list {
                    if e.trigger == method && !is_reserved_trigger(&e.trigger) {
                        return Some(e.clone());
                    }
                }
            }
        }
    }
    None
}

/// 只取本层（不含父类）的脚本构造器 new。
pub fn class_own_new(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
) -> Option<Arc<BuildDic>> {
    let c = classes.get(name)?;
    for cat in ["函数", "公开函数"] {
        if let Some(list) = c.dic_funcs.get(cat) {
            for e in list {
                if e.trigger == "new" {
                    return Some(e.clone());
                }
            }
        }
    }
    None
}

/// 沿继承链查找类名注册函数（自身优先）：由 `//@注册 类.方法` 注册的关键字。
pub fn class_find_static_method(
    classes: &HashMap<String, Arc<DicClass>>,
    name: &str,
    method: &str,
    caller_owner: Option<&str>,
) -> Option<Arc<BuildDic>> {
    for cn in class_chain(classes, name) {
        let Some(c) = classes.get(&cn) else { continue };
        if let Some(list) = c.dic_funcs.get("静态函数") {
            for e in list {
                // 注册函数保持原函数可见性：`[函数]` 注册来的只在同库可调。
                if e.trigger == method && (!e.private || e.owner.as_deref() == caller_owner) {
                    return Some(e.clone());
                }
            }
        }
    }
    None
}

/// 静态值正文转值：单行整数/小数按数值，其余按文本（不做插值，动态初始化放 [初始化]）。
fn static_value(text: &[String]) -> crate::value::Value {
    use crate::value::Value;
    let raw = text.join("\n");
    let t = raw.trim();
    if t.is_empty() {
        return Value::Str(String::new());
    }
    if let Ok(i) = t.parse::<i64>() {
        return Value::Int(i);
    }
    if let Ok(f) = t.parse::<f64>() {
        return Value::Float(f);
    }
    Value::Str(t.to_string())
}

/// 解析属性正文：读:/写: 两段缩进块，存正文与源码行号。
fn parse_prop_accessor(text: &[String], lines: &[i64]) -> crate::value::PropAccessor {
    use crate::value::PropAccessor;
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

/// 把 静态/属性 元数据写入类定义 Val：静态值进 local_value（%类.名% 可读），
/// 属性访问器表进 props（实例构造时继承）。parser 建表后与缓存重建后各调用一次。
pub fn apply_class_metadata(classes: &HashMap<String, Arc<DicClass>>) {
    for (name, class) in classes {
        let mut statics: Vec<String> = Vec::new();
        let mut props: HashMap<String, crate::value::PropAccessor> = HashMap::new();
        for cn in class_chain(classes, name).iter().rev() {
            let Some(c) = classes.get(cn) else { continue };
            if let Some(list) = c.dic_funcs.get("静态") {
                for e in list {
                    let key = e.trigger.trim();
                    if key.is_empty() || key.contains('.') {
                        continue;
                    }
                    class.local_value.set(key, static_value(&e.text));
                    if !statics.iter().any(|x| x == key) {
                        statics.push(key.to_string());
                    }
                }
            }
            if let Some(list) = c.dic_funcs.get("属性") {
                for e in list {
                    let key = e.trigger.trim();
                    if key.is_empty() || key.contains('.') {
                        continue;
                    }
                    props.insert(key.to_string(), parse_prop_accessor(&e.text, &e.line_nums));
                }
            }
        }
        class.local_value.set_statics(statics);
        class.local_value.set_props(Arc::new(props));
    }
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

pub struct SysState {
    pub stop: AtomicBool,
    pub halted: AtomicBool,
    pub in_try: AtomicBool,
    pub no_func: AtomicBool,
    /// `返回 <字节值>` 暂存的原始字节；函数调用方据此原样返回字节而不是文本。
    pub ret_bytes: Mutex<Option<Arc<Vec<u8>>>>,
    /// 最近一行表达式输出的原始字节及其文本渲染；函数自然结束且输出只有这一行时按字节返回。
    pub last_out_bytes: Mutex<Option<(String, Arc<Vec<u8>>)>>,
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

    /// 复位以便复用（仅由函数帧池在确认无外部引用时调用）。
    pub fn reset_for_reuse(&self) {
        self.stop.store(false, Ordering::Relaxed);
        self.halted.store(false, Ordering::Relaxed);
        self.in_try.store(false, Ordering::Relaxed);
        self.no_func.store(false, Ordering::Relaxed);
        *self.ret_bytes.lock().unwrap() = None;
        *self.last_out_bytes.lock().unwrap() = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Args;
    use crate::value::DicVal;

    /// 构造带 argc 个字符串参数的入参（list[0] 为函数名占位）。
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
        let f: InjectableFunc = recorder(Arc::new(Mutex::new((0, String::new())))).into();
        for argc in [0usize, 1, 3, 9] {
            let mut d = inputs_with(argc);
            assert!(f.clone().into_nas()(&mut d).is_ok(), "argc={} 应放行", argc);
        }
    }
}
