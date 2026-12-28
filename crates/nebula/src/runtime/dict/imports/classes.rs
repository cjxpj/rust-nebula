use super::*;

/// 进程级注入类表：只保留内置注入类（文件 / ZIP / 机器人 / 事件 等）与旧
/// `register_injected_class` 的兼容注册；宿主会话的类存放在各自的 `HostSession` 里，
/// 通过线程局部 `SCOPED_CLASSES` 覆盖层临时生效，不写这张表。
pub(super) static INJECTED_CLASSES: LazyLock<Mutex<HashMap<String, HashMap<String, NasFunc>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 注册一个引擎注入的原生类（类名 -> 方法表）。同名后者覆盖前者。
/// 该全局注册对所有词库生效；宿主会话请用 `NebulaHostRegisterMethod`（会话级隔离）。
pub fn register_injected_class(name: &str, methods: HashMap<String, NasFunc>) {
    INJECTED_CLASSES
        .lock()
        .unwrap()
        .insert(name.to_string(), methods);
}

pub(super) struct ScopedClassesGuard(Option<std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>>);

impl Drop for ScopedClassesGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        SCOPED_CLASSES.with(|c| *c.borrow_mut() = prev);
    }
}

/// 会话作用域内编译：注入类表 = 全局内置类 + 会话自己的类（同名覆盖）。panic 也会恢复。
///
/// 覆盖层是线程局部的：不同会话可在不同线程并发编译而互不干扰；同一线程嵌套会话
/// 调用时按栈恢复外层作用域。会话类表由 `HostSession` 持有，不进入全局表。
pub fn with_scoped_classes<R>(
    classes: std::sync::Arc<HashMap<String, HashMap<String, NasFunc>>>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = SCOPED_CLASSES.with(|c| c.borrow_mut().replace(classes));
    let _guard = ScopedClassesGuard(prev);
    f()
}

/// 当前线程是否处于宿主会话的编译作用域。
///
/// 会话编译产物里嵌着宿主回调闭包，**不能**进编译缓存：两个会话编译同一份文本
/// 会共用同一个缓存键，第二个会话就会拿到第一个会话的方法表。
pub fn scoped_classes_active() -> bool {
    SCOPED_CLASSES.with(|c| c.borrow().is_some())
}

/// 注入原生类的快照（供 parser 每个词库注入），按类名排序以保证确定性。
pub fn injected_classes() -> Vec<(String, HashMap<String, NasFunc>)> {
    let scoped = SCOPED_CLASSES.with(|c| c.borrow().clone());
    let mut v: Vec<(String, HashMap<String, NasFunc>)> = match scoped {
        Some(extra) => {
            let mut merged = INJECTED_CLASSES.lock().unwrap().clone();
            for (k, m) in extra.iter() {
                merged.insert(k.clone(), m.clone());
            }
            merged.into_iter().collect()
        }
        None => INJECTED_CLASSES
            .lock()
            .unwrap()
            .iter()
            .map(|(k, m)| (k.clone(), m.clone()))
            .collect(),
    };
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 清空注入原生类注册表（供测试隔离）。
pub fn clear_injected_classes() {
    INJECTED_CLASSES.lock().unwrap().clear();
}

/// 注入原生类的类名集合（序列化豁免 + 反序列化重建用）。
pub(super) fn injected_class_names() -> HashSet<String> {
    let mut out: HashSet<String> = INJECTED_CLASSES.lock().unwrap().keys().cloned().collect();
    if let Some(extra) = SCOPED_CLASSES.with(|c| c.borrow().clone()) {
        out.extend(extra.keys().cloned());
    }
    out
}

/// 把注入原生类并入一组已构建的类（反序列化缓存命中时调用）： 词库 / 库自身定义的类（dic_funcs 非空）优先，仅对纯注入类补上 fn_map。
pub(super) fn merge_injected_classes(class: &mut HashMap<String, Arc<DicClass>>) {
    for (name, methods) in injected_classes() {
        match class.get(&name) {
            Some(c) if !c.dic_funcs.is_empty() => {}
            Some(c) => {
                let c = c.clone();
                class.insert(
                    name,
                    Arc::new(DicClass {
                        local_value: c.local_value.clone(),
                        dic_funcs: c.dic_funcs.clone(),
                        fn_map: Arc::new(methods),
                    }),
                );
            }
            None => {
                let local_value = Val::arc();
                local_value.set_class_name(Some(name.clone()));
                class.insert(
                    name,
                    Arc::new(DicClass {
                        local_value,
                        dic_funcs: Arc::new(HashMap::new()),
                        fn_map: Arc::new(methods),
                    }),
                );
            }
        }
    }
}
