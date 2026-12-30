//! 编译产物模型：词条、类、函数框、触发索引与执行上下文。

use std::collections::{HashMap, HashSet};

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use std::sync::{Arc, Mutex};

use crate::base::error::EngineError;

use crate::runtime::core::inputs::DicInputs;

use crate::runtime::core::value::{DicVal, Val, Value};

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
    ready: std::sync::OnceLock<Arc<Vec<crate::lang::compile::Instr>>>,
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
    fn ready(&self) -> Option<Arc<Vec<crate::lang::compile::Instr>>> {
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
    /// 惰性缓存的参数规则解析结果（同一词条多次调用复用）。
    pub(crate) param_spec: std::sync::OnceLock<crate::runtime::core::inputs::ParamSpec>,
    /// 返回值类型标注（`=> 类型`）；None 表示不检查。
    pub ret_type: Option<crate::lang::types::Type>,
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
    pub(crate) jit: Arc<crate::runtime::exec::jit::JitState>,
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
fn debug_fold_env() -> Arc<crate::lang::lower::FoldEnv> {
    Arc::new(crate::lang::lower::FoldEnv {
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
            param_spec: std::sync::OnceLock::new(),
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

    /// 本词条参数规则解析结果（首次调用时解析并缓存）。
    pub fn param_spec(&self) -> &crate::runtime::core::inputs::ParamSpec {
        self.param_spec
            .get_or_init(|| crate::runtime::core::inputs::parse_param_spec(&self.param_rule))
    }

    /// 取本词条正文的编译指令（首次调用时编译并缓存）。
    pub fn compiled_instrs(
        &self,
        env: Arc<crate::lang::lower::FoldEnv>,
    ) -> Arc<Vec<crate::lang::compile::Instr>> {
        if crate::toolkit::debug::attached() {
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
        env: Arc<crate::lang::lower::FoldEnv>,
    ) -> Arc<Vec<crate::lang::compile::Instr>> {
        if crate::toolkit::debug::attached() {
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
        env: Arc<crate::lang::lower::FoldEnv>,
        text: &[String],
        line_nums: &[i64],
    ) -> Arc<Vec<crate::lang::compile::Instr>> {
        // 热路径：已就绪的字节码只做原子读，不再经过互斥锁。
        if let Some(v) = slot.ready() {
            return v;
        }
        let mut lazy = slot.lazy.lock().unwrap();
        if let Some(v) = slot.ready() {
            return v;
        }
        if let Some(json) = lazy.take() {
            if let Some(mut v) = crate::lang::compile::decode_instrs(&json) {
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
    pub fn precompiled_instrs(&self) -> Arc<Vec<crate::lang::compile::Instr>> {
        let env = crate::lang::lower::FoldEnv {
            no_func_fold: true,
            ..Default::default()
        };
        Self::compile_instrs(&self.text, &self.line_nums, Arc::new(env))
    }

    fn compile_instrs(
        text: &[String],
        line_nums: &[i64],
        env: Arc<crate::lang::lower::FoldEnv>,
    ) -> Arc<Vec<crate::lang::compile::Instr>> {
        let nodes = crate::lang::ast::parse_body_with(text, line_nums);
        Arc::new(crate::lang::compile::compile_with(&nodes, env))
    }
}

#[derive(Debug, Clone)]
pub struct BuildWarning {
    pub code: String,
    pub line: i64,
    pub column: i64,
    /// 警告覆盖的字符数；0 表示未知（编辑器按整行高亮）。
    pub length: i64,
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
            length: 0,
            file: file.into(),
            text: text.into(),
            level: level.into(),
        }
    }

    /// 设置警告覆盖的字符数（从 `column` 起算）。
    pub fn with_length(mut self, length: i64) -> Self {
        self.length = length.max(0);
        self
    }
}

mod class;
mod func;
mod dic;
pub use class::DicClass;
pub use class::ClassInstance;
pub use class::InterfaceMethod;
pub use class::InterfaceDecl;
pub use class::InterfaceImpl;
pub use class::EnumVariant;
pub use class::EnumDecl;
pub use class::class_parent;
pub use class::class_chain;
pub use class::class_name_of;
pub use class::instance_named;
pub use class::class_find_method;
pub use class::class_own_new;
pub use class::class_find_static_method;
#[allow(unused_imports)]
use class::static_value;
pub use class::apply_class_metadata;
pub use func::FuncBody;
pub use func::FuncBox;
pub use func::NasFunc;
pub use func::InjectableFunc;
pub use func::build_func_index;
pub use dic::TriggerIndex;
pub use dic::BuildValue;
pub use dic::ProfileData;
pub use dic::FuncInjection;
pub use dic::InjectionTarget;
#[allow(unused_imports)]
use dic::merge_pointer_items;
pub use dic::is_reserved_trigger;
pub use dic::is_merge_reserved;
#[allow(unused_imports)]
use dic::parse_prop_accessor;
pub use dic::is_plain_trigger;
#[allow(unused_imports)]
use dic::build_trigger_index;
pub use dic::SysState;
pub use dic::SingleValue;
pub use dic::ExecCtx;
#[cfg(test)]
mod tests;
