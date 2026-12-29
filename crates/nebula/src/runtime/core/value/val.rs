use super::*;

impl Val {
    pub fn new() -> Val {
        Val {
            fast: Mutex::new(FastVars::new()),
            cold: OnceLock::new(),
            class_set: AtomicBool::new(false),
            accessor_depth: AtomicUsize::new(0),
            parent: Mutex::new(None),
            module: AtomicBool::new(false),
            call_frame: AtomicBool::new(false),
            has_scopes: AtomicBool::new(false),
            has_modules: AtomicBool::new(false),
        }
    }

    /// 冷字段容器：首次写入冷字段时分配。
    #[inline]
    pub(super) fn cold(&self) -> &ValCold {
        self.cold.get_or_init(|| Box::new(ValCold::new()))
    }

    /// 只读路径使用：冷字段尚未分配时直接返回 None，避免读操作也触发分配。
    #[inline]
    pub(super) fn cold_opt(&self) -> Option<&ValCold> {
        self.cold.get().map(|b| b.as_ref())
    }

    /// 把库模块变量标记为公开（`pub .变量` 声明）。
    pub fn mark_public_var(&self, key: &str) {
        self.cold()
            .public_vars
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string());
    }

    /// 库模块变量是否已显式公开；未声明 `pub .` 的一律默认私有。
    pub fn is_public_var(&self, key: &str) -> bool {
        self.cold_opt()
            .map(|c| {
                c.public_vars
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(key)
            })
            .unwrap_or(false)
    }

    /// 变量是否已被 `const` 锁定（后续写入被忽略）。
    pub fn is_locked(&self, key: &str) -> bool {
        if let Some(id) = lookup_id(key) {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            return f.has_locked && f.locked.contains(&id);
        }
        self.cold_opt()
            .map(|c| {
                c.objlock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(key)
            })
            .unwrap_or(false)
    }

    pub fn arc() -> Arc<Val> {
        Arc::new(Val::new())
    }

    /// 原始读（按 ID，含一次性消费、块级作用域与外层帧链）。
    pub fn get_raw_id(&self, id: u32) -> Option<Value> {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.get_raw_id_chain(id) {
                    return Some(v);
                }
            }
        }
        self.get_raw_id_chain(id)
    }

    /// 本帧 → 外层帧链（不含块级作用域）。
    pub(super) fn get_raw_id_chain(&self, id: u32) -> Option<Value> {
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
        if let Some(p) = self.parent() {
            if let Some(v) = p.get_raw_id(id) {
                return Some(v);
            }
        }
        None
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
        if let Some(id) = lookup_id(key) {
            self.set_base_id(id, val);
            return;
        }
        let cold = self.cold();
        if cold.objlock.lock().unwrap().contains(key) {
            return;
        }
        cold.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// 整数写入（按 ID）。
    pub fn set_int_id(&self, id: u32, val: i64) {
        self.set_id(id, Value::number(val));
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
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_id(id, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_id(id, val)
    }

    /// 尝试写入本帧及块级作用域里已定义的名字（不沿外层帧链），未定义返回 false。
    pub fn try_assign_id_within_frame(&self, id: u32, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_own_id(id, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_own_id(id, val)
    }

    pub(super) fn assign_if_defined_id(&self, id: u32, val: &Value) -> bool {
        if self.assign_if_defined_own_id(id, val) {
            return true;
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined_id(id, val),
            None => false,
        }
    }

    /// 只写本帧已定义的名字（不查外层帧）。
    pub(super) fn assign_if_defined_own_id(&self, id: u32, val: &Value) -> bool {
        {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if f.has_locked && f.locked.contains(&id) {
                return true;
            }
            if let std::collections::hash_map::Entry::Occupied(mut e) = f.vals.entry(id) {
                e.insert(val.clone());
                return true;
            }
        }
        // obj 为空时直接跳过字符串表回退，避免每次赋值都去查全局 intern 表。
        let Some(cold) = self.cold_opt() else {
            return false;
        };
        if cold.obj.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return false;
        }
        if let Some(name) = name_arc(id) {
            let mut obj = cold.obj.lock().unwrap_or_else(|e| e.into_inner());
            if obj.contains_key(name.as_ref()) {
                obj.insert(name.to_string(), val.clone());
                return true;
            }
        }
        false
    }

    /// 按 ID 读自身字符串表（不向父帧递归）。
    pub(super) fn get_extra_self_by_id(&self, id: u32) -> Option<Value> {
        // obj 为空或冷字段未分配时直接返回，避免每次静态槽未命中都去拿全局 intern 表锁。
        let cold = self.cold_opt()?;
        if cold.obj.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return None;
        }
        let name = name_arc(id)?;
        {
            let mut once = cold.once.lock().unwrap_or_else(|e| e.into_inner());
            if once.contains(name.as_ref()) {
                once.remove(name.as_ref());
                drop(once);
                return cold
                    .obj
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(name.as_ref());
            }
        }
        cold.obj
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name.as_ref())
            .cloned()
    }

    /// 原始读（含一次性消费、块级作用域语义）。未命中再沿外层帧链查找，最后回退会话变量。
    pub fn get_raw_inner(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            return self.get_raw_id(id).or_else(|| session_scope_var_id(id));
        }
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.get_raw_inner(key) {
                    return Some(v);
                }
            }
        }
        if let Some(cold) = self.cold_opt() {
            {
                let mut once = cold.once.lock().unwrap_or_else(|e| e.into_inner());
                if once.contains(key) {
                    once.remove(key);
                    drop(once);
                    return cold.obj.lock().unwrap().remove(key);
                }
            }
            if let Some(v) = cold.obj.lock().unwrap().get(key) {
                return Some(v.clone());
            }
        }
        if let Some(p) = self.parent() {
            if let Some(v) = p.get_raw_inner(key) {
                return Some(v);
            }
        }
        session_scope_var(key)
    }

    /// 原始写：写入本帧（定义/覆盖）。
    pub fn set_raw_inner(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.set_raw_id(id, val);
            return;
        }
        self.cold().obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// 语言层赋值：块级作用域 / 本帧 / 外层帧存在同名则写最近的定义处， 否则在最内层块（无块时本帧）定义。
    pub fn assign(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.assign_id(id, val);
            return;
        }
        if self
            .cold_opt()
            .is_some_and(|c| c.objlock.lock().unwrap().contains(key))
        {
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
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined(key, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined(key, val)
    }

    /// 尝试写入本帧及块级作用域里已定义的名字（不沿外层帧链），未定义返回 false。
    pub fn try_assign_within_frame(&self, key: &str, val: &Value) -> bool {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if s.assign_if_defined_own(key, val) {
                    return true;
                }
            }
        }
        self.assign_if_defined_own(key, val)
    }

    /// 若本帧（或外层帧）已定义 key，则在最近的定义帧写入并返回 true。
    pub(super) fn assign_if_defined(&self, key: &str, val: &Value) -> bool {
        if self.assign_if_defined_own(key, val) {
            return true;
        }
        match self.next_assign_frame() {
            Some(p) => p.assign_if_defined(key, val),
            None => false,
        }
    }

    /// 只写本帧已定义的名字（不查外层帧）。
    pub(super) fn assign_if_defined_own(&self, key: &str, val: &Value) -> bool {
        let cold = self.cold_opt();
        if cold.is_some_and(|c| c.objlock.lock().unwrap().contains(key)) {
            return true;
        }
        // 变量可能已由静态槽（ID）持有，按名字查找时要同时命中 fast.vals，
        // 否则函数内 `x+:值` 会在调用帧新建同名局部变量，外层变量永远不更新。
        if let Some(id) = lookup_id(key) {
            let mut f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if f.has_locked && f.locked.contains(&id) {
                return true;
            }
            if let std::collections::hash_map::Entry::Occupied(mut e) = f.vals.entry(id) {
                e.insert(val.clone());
                return true;
            }
        }
        if let Some(cold) = cold {
            if cold.obj.lock().unwrap().contains_key(key) {
                cold.obj
                    .lock()
                    .unwrap()
                    .insert(key.to_string(), val.clone());
                return true;
            }
        }
        false
    }

    /// 局部变量写入：有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
    pub fn set_local(&self, key: &str, val: Value) {
        if let Some(s) = self.innermost_scope() {
            s.set_local(key, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.set_id(id, val);
            return;
        }
        let cold = self.cold();
        let locked = cold.objlock.lock().unwrap().contains(key);
        if locked {
            return;
        }
        cold.obj.lock().unwrap().insert(key.to_string(), val);
    }

    /// GetRaw：以原始键读取。
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        self.get_raw_inner(key)
    }

    /// SetRaw：以原始键写入。
    pub fn set_raw(&self, key: &str, val: Value) {
        self.set_raw_inner(key, val);
    }

    /// Get：读本表。*p / p 按变量指针解引用（只认指针，不回退成 `*p` 字面键）。
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(rest) = key.strip_prefix('*') {
            return self.get(rest).and_then(|v| value_deref(&v));
        }
        self.get_raw_inner(key)
    }

    /// Set：有块级作用域时写最内层块； 被锁定的键不覆盖；否则在本帧定义。
    pub fn set(&self, key: &str, val: Value) {
        if let Some(s) = self.innermost_scope() {
            s.set(key, val);
            return;
        }
        if let Some(id) = lookup_id(key) {
            self.set_id(id, val);
            return;
        }
        let cold = self.cold();
        let locked = {
            let lock = cold.objlock.lock().unwrap();
            lock.contains(key)
        };
        if !locked {
            cold.obj.lock().unwrap().insert(key.to_string(), val);
        }
    }

    /// SetInt64 等价（内部整数在值边界转 Number）。
    pub fn set_int64(&self, key: &str, val: i64) {
        self.set(key, Value::number(val));
    }

    /// GetInt64：仅整数命中。
    pub fn get_int64(&self, key: &str) -> Option<i64> {
        match self.get(key) {
            Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64(&n),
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
            Some(Value::Number(f)) => {
                crate::runtime::core::value::number::to_i64_lossy(&f).unwrap_or(0)
            }
            _ => 0,
        }
    }

    /// 读本帧键（不触发一次性消费、不查父帧），块级作用域优先。
    pub(super) fn read_local(&self, key: &str) -> Option<Value> {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
            for s in scopes.iter().rev() {
                if let Some(v) = s.read_local(key) {
                    return Some(v);
                }
            }
        }
        self.read_local_own(key)
    }

    /// 只读本帧自身的键。
    pub(super) fn read_local_own(&self, key: &str) -> Option<Value> {
        if let Some(id) = lookup_id(key) {
            let f = self.fast.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = f.vals.get(&id) {
                return Some(v.clone());
            }
        }
        let cold = self.cold_opt()?;
        cold.obj.lock().unwrap().get(key).cloned()
    }

    /// 写键（不检查锁定，供 Add/SetObj 等既有语义使用）：写最近的已定义帧。
    pub(super) fn write_local_unchecked(&self, key: &str, val: Value) {
        if self.has_scopes.load(Ordering::Relaxed) {
            let scopes = self.cold().scopes.lock().unwrap_or_else(|e| e.into_inner());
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
    pub(super) fn write_local_own(&self, key: &str, val: Value) {
        if let Some(id) = lookup_id(key) {
            self.set_raw_id(id, val);
            return;
        }
        self.cold().obj.lock().unwrap().insert(key.to_string(), val);
    }

}
