use super::*;

impl Val {
    /// GetAll：返回全部键值（含锁信息不导出），块级作用域覆盖本帧。
    pub fn get_all(&self) -> HashMap<String, Value> {
        let slots: Vec<(u32, Value)> = {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            f.vals.iter().map(|(&k, v)| (k, v.clone())).collect()
        };
        let mut res = self
            .cold_opt()
            .map(|c| c.obj.lock().unwrap().clone())
            .unwrap_or_default();
        for (id, v) in slots {
            if let Some(name) = name_of_id(id) {
                res.insert(name, v);
            }
        }
        if self.has_scopes.load(Ordering::Relaxed) {
            for s in self.cold().scopes.lock().unwrap().iter() {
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

    /// 回调作用域快照：只收集锚点之下的局部帧变量，并返回锚点本身。
    ///
    /// 锚点 = 最近的库模块作用域（库词库）或实例根帧（普通词库）。锚点上的库作用域 /
    /// 实例级变量**不压平进快照**：宿主构造回调种子帧时应把锚点挂成父帧，回调里对
    /// 这些变量的读写实时落到真实模块 / 实例根，跨回调、跨线程共享；否则压平副本会
    /// 遮蔽真实模块（读旧值、写副本在回调结束后丢弃）。
    pub fn snapshot_locals_and_anchor(self: &Arc<Self>) -> (HashMap<String, Value>, Arc<Val>) {
        let anchor = self
            .nearest_module()
            .unwrap_or_else(|| self.scope_base());
        let mut frames: Vec<Arc<Val>> = Vec::new();
        let mut cur = Some(self.clone());
        while let Some(v) = cur {
            if Arc::ptr_eq(&v, &anchor) || frames.len() > 128 {
                break;
            }
            frames.push(v.clone());
            cur = v.parent();
        }
        let mut res = HashMap::new();
        for v in frames.into_iter().rev() {
            res.extend(v.get_all());
        }
        (res, anchor)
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
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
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
        self.cold_opt()
            .is_some_and(|c| c.obj.lock().unwrap().contains_key(key))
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
        let cold = self.cold_opt()?;
        {
            let mut once = cold.once.lock().unwrap();
            if once.contains(key) {
                once.remove(key);
                drop(once);
                return cold.obj.lock().unwrap().remove(key);
            }
        }
        cold.obj.lock().unwrap().get(key).cloned()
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
        let cold = self.cold();
        cold.obj.lock().unwrap().insert(key.to_string(), val);
        cold.once.lock().unwrap().insert(key.to_string());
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
        let mut lock = self.cold().objlock.lock().unwrap();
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
        if let Some(cold) = self.cold_opt() {
            cold.obj.lock().unwrap().clear();
        }
        for (k, v) in val {
            self.write_local_unchecked(&k, v);
        }
    }

    /// 记录本帧某绑定的声明类型（T-G2）；`None` 表示清除约束（`任意` 逃生口 / 新无标注绑定）。
    pub fn set_own_var_type(&self, key: &str, ty: Option<&crate::lang::types::Type>) {
        let mut map = self
            .cold()
            .var_types
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match ty {
            Some(t) if !matches!(t, crate::lang::types::Type::Any) => {
                map.insert(key.to_string(), Arc::new(t.clone()));
            }
            _ => {
                map.remove(key);
            }
        }
    }

    /// 本帧自身记录的绑定类型标注。
    pub fn own_var_type(&self, key: &str) -> Option<Arc<crate::lang::types::Type>> {
        let cold = self.cold_opt()?;
        cold.var_types.lock().ok()?.get(key).cloned()
    }

    /// 按静态槽 ID 查本帧自身的绑定类型标注。
    pub fn own_var_type_id(&self, id: u32) -> Option<Arc<crate::lang::types::Type>> {
        let key = name_of_id(id)?;
        self.own_var_type(&key)
    }

    /// 写入本帧的绑定类型标注（语义同 [Self::set_local]：有块级作用域时写最内层块）。
    pub fn set_local_type(&self, key: &str, ty: Option<&crate::lang::types::Type>) {
        if let Some(s) = self.innermost_scope() {
            s.set_own_var_type(key, ty);
            return;
        }
        self.set_own_var_type(key, ty);
    }

    /// 查找变量当前绑定的声明类型：块级作用域 → 本帧 → 赋值外层链（命中第一个持有该绑定的帧）。
    ///
    /// 阴影绑定时新绑定没有类型记录，直接返回 `None`（不再继承外层约束）。
    pub fn binding_type(self: &Arc<Self>, key: &str) -> Option<Arc<crate::lang::types::Type>> {
        if let Some(scope) = self.scope_owning(key) {
            return scope.own_var_type(key);
        }
        if self.has_own(key) {
            return self.own_var_type(key);
        }
        let mut cur = self.next_assign_frame();
        let mut depth = 0usize;
        while let Some(frame) = cur {
            depth += 1;
            if depth > 128 {
                return None;
            }
            if let Some(scope) = frame.scope_owning(key) {
                return scope.own_var_type(key);
            }
            if frame.has_own(key) {
                return frame.own_var_type(key);
            }
            cur = frame.next_assign_frame();
        }
        None
    }

    /// 类实例字段 schema（`实例.字段=类型:值` 首次带类型写入时挂接）。
    pub fn field_schema(&self) -> Option<Arc<crate::runtime::core::value::struct_schema::StructSchema>> {
        self.cold_opt()?
            .field_schema
            .lock()
            .ok()?
            .clone()
    }

    /// 设置类实例字段 schema。
    pub fn set_field_schema(
        &self,
        schema: Option<Arc<crate::runtime::core::value::struct_schema::StructSchema>>,
    ) {
        *self
            .cold()
            .field_schema
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = schema;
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
        if let Some(cold) = self.cold_opt() {
            cold.obj.lock().unwrap().clear();
            cold.scopes.lock().unwrap().clear();
        }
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
        if let Some(cold) = self.cold_opt() {
            {
                let mut obj = cold.obj.lock().unwrap_or_else(|e| e.into_inner());
                obj.clear();
                if obj.capacity() > 64 {
                    obj.shrink_to(16);
                }
            }
            cold.objlock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            cold.once.lock().unwrap_or_else(|e| e.into_inner()).clear();
            *cold.class.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *cold.self_class.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *cold.class_name.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *cold.props.lock().unwrap_or_else(|e| e.into_inner()) = None;
            cold.statics
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *cold.native.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *cold.assign_parent.lock().unwrap_or_else(|e| e.into_inner()) = None;
            cold.scopes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *cold.modules.lock().unwrap_or_else(|e| e.into_inner()) = None;
            cold.public_vars
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            cold.var_types
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            *cold
                .field_schema
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.class_set.store(false, Ordering::Relaxed);
        self.accessor_depth.store(0, Ordering::Relaxed);
        *self.parent.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.has_scopes.store(false, Ordering::Relaxed);
        self.has_modules.store(false, Ordering::Relaxed);
        self.module.store(false, Ordering::Relaxed);
        self.call_frame.store(false, Ordering::Relaxed);
    }

    pub fn set_class(&self, class: Option<Arc<HashMap<String, Arc<Val>>>>) {
        let set = class.is_some();
        *self.cold().class.lock().unwrap() = class;
        self.class_set.store(set, Ordering::Relaxed);
    }

    /// 是否已挂类变量表（无类词库可据此跳过每行写入）。
    pub fn class_is_set(&self) -> bool {
        self.class_set.load(Ordering::Relaxed)
    }

    pub fn class_map(&self) -> Option<Arc<HashMap<String, Arc<Val>>>> {
        self.cold_opt()?.class.lock().unwrap().clone()
    }

    /// 挂载一个外部原生对象（如画布）。生命周期随本 Val。
    pub fn set_native(&self, obj: Arc<dyn std::any::Any + Send + Sync>) {
        *self.cold().native.lock().unwrap() = Some(obj);
    }

    /// 取原生对象载荷（共享同一 Arc，不复制内容）。
    pub fn native_arc(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.cold_opt()?.native.lock().unwrap().clone()
    }

    /// 清空原生对象载荷：显式关闭句柄时释放底层连接 / 文件。
    pub fn clear_native(&self) {
        if let Some(cold) = self.cold_opt() {
            *cold.native.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// 设置当前方法所属实例（引擎内部使用；脚本不可写）。
    pub fn set_self_class(&self, c: Option<Arc<crate::runtime::core::model::ClassInstance>>) {
        *self.cold().self_class.lock().unwrap() = c;
    }

    /// 当前方法所属实例（自己）。
    pub fn self_class(&self) -> Option<Arc<crate::runtime::core::model::ClassInstance>> {
        self.cold_opt()?.self_class.lock().unwrap().clone()
    }

    /// 设置所属类名（引擎内部使用；脚本不可写）。显式携带，避免靠 dic_funcs Arc 同一性反查类名。
    pub fn set_class_name(&self, name: Option<String>) {
        *self.cold().class_name.lock().unwrap() = name;
    }

    /// 所属类名。
    pub fn class_name(&self) -> Option<String> {
        self.cold_opt()?.class_name.lock().unwrap().clone()
    }

    /// 设置属性访问器表（引擎内部使用；实例在构造时从类定义继承）。
    pub fn set_props(&self, props: Arc<HashMap<String, PropAccessor>>) {
        *self.cold().props.lock().unwrap() = Some(props);
    }

    /// 属性访问器表。
    pub fn props(&self) -> Option<Arc<HashMap<String, PropAccessor>>> {
        self.cold_opt()?.props.lock().unwrap().clone()
    }

    /// 单个属性的访问器。
    pub fn prop(&self, name: &str) -> Option<PropAccessor> {
        let cold = self.cold_opt()?;
        let p = cold.props.lock().unwrap();
        p.as_ref().and_then(|m| m.get(name).cloned())
    }

    /// 写本帧自有存储：绕过块级作用域与锁定（属性写块/字段 直写用）。
    pub fn set_field(&self, key: &str, val: Value) {
        self.write_local_own(key, val);
    }

    /// 设置静态成员名集合（引擎内部使用）。
    pub fn set_statics(&self, names: Vec<String>) {
        *self.cold().statics.lock().unwrap() = names;
    }

    /// 静态成员名集合。
    pub fn statics(&self) -> Vec<String> {
        self.cold_opt()
            .map(|c| c.statics.lock().unwrap().clone())
            .unwrap_or_default()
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
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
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
        if let Some(cold) = self.cold_opt() {
            cold.obj.lock().unwrap().remove(key);
            cold.once.lock().unwrap().remove(key);
        }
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
        if let Some(src) = self.cold_opt() {
            let dst = nv.cold();
            {
                let obj = src.obj.lock().unwrap();
                let mut n = dst.obj.lock().unwrap();
                for (k, v) in obj.iter() {
                    n.insert(k.clone(), deep_copy(v));
                }
            }
            *dst.objlock.lock().unwrap() = src.objlock.lock().unwrap().clone();
            *dst.once.lock().unwrap() = src.once.lock().unwrap().clone();
            *dst.class.lock().unwrap() = src.class.lock().unwrap().clone();
            *dst.native.lock().unwrap() = src.native.lock().unwrap().clone();
            *dst.class_name.lock().unwrap() = src.class_name.lock().unwrap().clone();
            *dst.var_types.lock().unwrap() = src.var_types.lock().unwrap().clone();
            *dst.field_schema.lock().unwrap() = src.field_schema.lock().unwrap().clone();
        }
        nv.class_set.store(self.class_is_set(), Ordering::Relaxed);
        if self.has_scopes.load(Ordering::Relaxed) {
            if let Some(src) = self.cold_opt() {
                for s in src.scopes.lock().unwrap().iter() {
                    for (k, v) in s.get_all() {
                        nv.set_raw(&k, deep_copy(&v));
                    }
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
        self.cold()
            .scopes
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
        let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.push(frame);
        let depth = scopes.len();
        self.has_scopes.store(true, Ordering::Relaxed);
        depth
    }

    /// 弹出最内层块级作用域。
    pub fn pop_scope(&self) {
        let mut scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
        scopes.pop();
        self.has_scopes.store(!scopes.is_empty(), Ordering::Relaxed);
    }

    /// 当前块级作用域深度。
    pub fn scope_depth(&self) -> usize {
        if !self.has_scopes.load(Ordering::Relaxed) {
            return 0;
        }
        self.cold()
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 截断块级作用域到指定深度（break / 跳行 等跳转后复位）。
    pub fn truncate_scopes(&self, depth: usize) {
        if !self.has_scopes.load(Ordering::Relaxed) {
            return;
        }
        let mut scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
        if scopes.len() > depth {
            scopes.truncate(depth);
        }
        self.has_scopes.store(!scopes.is_empty(), Ordering::Relaxed);
    }

    /// 挂载「库名 → 库模块作用域」映射（根帧专用）：只用于 `%库名.变量%` 显式读取。
    pub fn set_modules(&self, mods: Vec<(String, Arc<Val>)>) {
        let on = !mods.is_empty();
        *self.cold().modules.lock().unwrap_or_else(|e| e.into_inner()) =
            if on { Some(Arc::new(mods)) } else { None };
        self.has_modules.store(on, Ordering::Relaxed);
    }

    /// 按库名取库模块作用域（不存在返回 None）。
    pub fn module_named(&self, name: &str) -> Option<Arc<Val>> {
        if !self.has_modules.load(Ordering::Relaxed) {
            return None;
        }
        let mods = self
            .cold_opt()?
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
        *self.cold().assign_parent.lock().unwrap() = p.as_ref().map(Arc::downgrade);
    }

    /// 赋值专用外层帧；已释放时返回 `None`。
    pub fn assign_parent(&self) -> Option<Arc<Val>> {
        self.cold_opt()?
            .assign_parent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// 取赋值链上的下一帧。
    pub(super) fn next_assign_frame(&self) -> Option<Arc<Val>> {
        let weak = self
            .cold_opt()
            .and_then(|c| c.assign_parent.lock().unwrap().clone());
        weak.and_then(|w| w.upgrade())
            .or_else(|| self.parent())
    }
}
