use super::*;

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
pub(super) fn static_value(text: &[String]) -> crate::runtime::core::value::Value {
    use crate::runtime::core::value::Value;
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

/// 把 静态/属性 元数据写入类定义 Val：静态值进 local_value（%类.名% 可读），
/// 属性访问器表进 props（实例构造时继承）。parser 建表后与缓存重建后各调用一次。
pub fn apply_class_metadata(classes: &HashMap<String, Arc<DicClass>>) {
    for (name, class) in classes {
        let mut statics: Vec<String> = Vec::new();
        let mut props: HashMap<String, crate::runtime::core::value::PropAccessor> = HashMap::new();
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

impl std::fmt::Debug for DicClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DicClass")
            .field("dic_funcs", &self.dic_funcs.keys().collect::<Vec<_>>())
            .finish()
    }
}
