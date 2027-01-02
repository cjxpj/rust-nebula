use super::*;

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
    /// 命名参数规则（来自 `[函数]`名 名 名:默认值 / 名=类型）；空表示按位置传参。
    pub params: String,
    /// 返回值类型标注（`=> 类型`）；None 表示不检查。
    pub ret_type: Option<crate::lang::types::Type>,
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
        env: Arc<crate::lang::lower::FoldEnv>,
    ) -> Arc<Vec<crate::lang::compile::Instr>> {
        match &self.body {
            FuncBody::Entry(entry) => entry.compiled_instrs(env),
            FuncBody::Text {
                content,
                line_nums,
                compiled,
            } => {
                if crate::toolkit::debug::attached() {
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
