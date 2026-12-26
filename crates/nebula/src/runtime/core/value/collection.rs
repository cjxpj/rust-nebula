//! 共享可变 JSON 容器：`{}`（有序映射）与 `[]`（有序列表）。
//!
//! 每个容器由 `Arc<Mutex<…>>` 持有，变量赋值、函数传参与异步任务深拷贝都共享同一句柄，
//! 写入原地生效；底层保持插入顺序（`IndexMap` / `Vec`）。

use std::sync::{Arc, Mutex, MutexGuard};

use indexmap::IndexMap;

use crate::runtime::core::value::Value;

/// 取锁，毒化后继续用里面的数据。
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 共享有序映射（`{}`）。
#[derive(Debug)]
pub struct SharedMap {
    inner: Mutex<IndexMap<String, Value>>,
    /// `[JSON]` 结构体实例携带的字段描述；普通 JSON 对象为 None。
    schema: Option<Arc<crate::runtime::core::value::struct_schema::StructSchema>>,
}

impl Default for SharedMap {
    fn default() -> Self {
        SharedMap {
            inner: Mutex::new(IndexMap::new()),
            schema: None,
        }
    }
}

impl SharedMap {
    /// 用已有映射创建共享句柄。
    pub fn from_map(map: IndexMap<String, Value>) -> Arc<SharedMap> {
        Arc::new(SharedMap {
            inner: Mutex::new(map),
            schema: None,
        })
    }

    /// 用已有映射创建带结构体类型的共享句柄。
    pub fn from_map_with_schema(
        map: IndexMap<String, Value>,
        schema: Arc<crate::runtime::core::value::struct_schema::StructSchema>,
    ) -> Arc<SharedMap> {
        Arc::new(SharedMap {
            inner: Mutex::new(map),
            schema: Some(schema),
        })
    }

    /// 新建空映射句柄。
    pub fn empty() -> Arc<SharedMap> {
        Self::from_map(IndexMap::new())
    }

    /// 结构体字段描述（普通 JSON 对象为 None）。
    pub fn schema(
        &self,
    ) -> Option<&Arc<crate::runtime::core::value::struct_schema::StructSchema>> {
        self.schema.as_ref()
    }

    /// 键数量。
    pub fn len(&self) -> usize {
        lock(&self.inner).len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        lock(&self.inner).is_empty()
    }

    /// 读取一个键的当前值（复制值本身，嵌套容器仍是共享句柄）。
    pub fn get(&self, key: &str) -> Option<Value> {
        lock(&self.inner).get(key).cloned()
    }

    /// 键是否存在。
    pub fn contains_key(&self, key: &str) -> bool {
        lock(&self.inner).contains_key(key)
    }

    /// 全部键（插入顺序）。
    pub fn keys(&self) -> Vec<String> {
        lock(&self.inner).keys().cloned().collect()
    }

    /// 全部值（插入顺序）。
    pub fn values(&self) -> Vec<Value> {
        lock(&self.inner).values().cloned().collect()
    }

    /// 键值对快照，按插入顺序。
    pub fn iter(&self) -> std::vec::IntoIter<(String, Value)> {
        let items: Vec<(String, Value)> = lock(&self.inner)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.into_iter()
    }

    /// 键值对快照（有序映射）。
    pub fn snapshot(&self) -> IndexMap<String, Value> {
        lock(&self.inner).clone()
    }

    /// 写入一个键，保持已有键的插入顺序。
    pub fn insert(&self, key: String, value: Value) {
        lock(&self.inner).insert(key, value);
    }

    /// 删除一个键（保持其余键顺序）。
    pub fn remove(&self, key: &str) -> Option<Value> {
        lock(&self.inner).shift_remove(key)
    }

    /// 清空。
    pub fn clear(&self) {
        lock(&self.inner).clear();
    }

    /// 原子加：键不存在按 0 起算，返回加完后的值；非整数或溢出报错。
    pub fn add_int(&self, key: &str, delta: i64) -> Result<i64, String> {
        let mut entries = lock(&self.inner);
        let current = match entries.get(key) {
            None => 0,
            Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64_lossy(n)
                .ok_or_else(|| format!("字典键 {key} 不是整数"))?,
            Some(Value::Str(text)) => text
                .trim()
                .parse::<i64>()
                .map_err(|_| format!("字典键 {key} 不是整数"))?,
            Some(_) => return Err(format!("字典键 {key} 不是整数")),
        };
        let next = current
            .checked_add(delta)
            .ok_or_else(|| "字典原子加溢出".to_string())?;
        entries.insert(key.to_string(), Value::number(next));
        Ok(next)
    }

    /// 按点路径写入叶子值（原地）：缺中间层时按下一段键是否为数字建列表 / 对象。
    pub fn set_path(&self, keys: &[String], leaf: Value) -> bool {
        if keys.is_empty() {
            return false;
        }
        if keys.len() == 1 {
            self.insert(keys[0].clone(), leaf);
            return true;
        }
        let child = {
            let mut entries = lock(&self.inner);
            let key = &keys[0];
            match entries.get(key) {
                Some(v @ (Value::Map(_) | Value::List(_))) => v.clone(),
                Some(Value::Null) | None => {
                    let new = new_container(&keys[1]);
                    entries.insert(key.clone(), new.clone());
                    new
                }
                Some(_) => return false,
            }
        };
        match child {
            Value::Map(m) => m.set_path(&keys[1..], leaf),
            Value::List(l) => l.set_path(&keys[1..], leaf),
            _ => false,
        }
    }

    /// 按点路径追加：末端容器原地追加，标量按文本拼接；缺中间层时新建容器。
    pub fn append_path(&self, keys: &[String], leaf: Value) -> bool {
        if keys.is_empty() {
            return false;
        }
        let key = &keys[0];
        if keys.len() == 1 {
            let cur = self.get(key).unwrap_or(Value::Null);
            let next = append_into(cur, leaf);
            self.insert(key.clone(), next);
            return true;
        }
        let child = {
            let mut entries = lock(&self.inner);
            match entries.get(key) {
                Some(v @ (Value::Map(_) | Value::List(_))) => v.clone(),
                Some(Value::Null) | None => {
                    let new = new_container(&keys[1]);
                    entries.insert(key.clone(), new.clone());
                    new
                }
                Some(_) => return false,
            }
        };
        match child {
            Value::Map(m) => m.append_path(&keys[1..], leaf),
            Value::List(l) => l.append_path(&keys[1..], leaf),
            _ => false,
        }
    }

    /// 按点路径删除键；返回是否删除成功 / 路径错误。
    pub fn remove_path(&self, keys: &[String]) -> Result<bool, String> {
        if keys.is_empty() {
            return Ok(false);
        }
        let key = &keys[0];
        if keys.len() == 1 {
            return Ok(self.remove(key).is_some());
        }
        let Some(child) = self.get(key) else {
            return Err("路径不存在".to_string());
        };
        match child {
            Value::Map(m) => m.remove_path(&keys[1..]),
            Value::List(l) => l.remove_path(&keys[1..]),
            _ => Err("路径中存在非对象类型".to_string()),
        }
    }
}

/// 共享有序列表（`[]`）。
#[derive(Debug, Default)]
pub struct SharedList {
    inner: Mutex<Vec<Value>>,
}

impl SharedList {
    /// 用已有数组创建共享句柄。
    pub fn from_vec(items: Vec<Value>) -> Arc<SharedList> {
        Arc::new(SharedList {
            inner: Mutex::new(items),
        })
    }

    /// 新建空列表句柄。
    pub fn empty() -> Arc<SharedList> {
        Self::from_vec(Vec::new())
    }

    /// 元素个数。
    pub fn len(&self) -> usize {
        lock(&self.inner).len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        lock(&self.inner).is_empty()
    }

    /// 读取指定下标（越界返回 None）。
    pub fn get(&self, index: usize) -> Option<Value> {
        lock(&self.inner).get(index).cloned()
    }

    /// 读取指定下标，支持负索引（`-1` 为最后一个）；越界报错。
    pub fn get_signed(&self, index: i64) -> Result<Value, String> {
        let items = lock(&self.inner);
        let len = items.len() as i64;
        let idx = if index < 0 { len + index } else { index };
        if idx < 0 || idx >= len {
            return Err(format!("列表取：索引越界：{index}（长度 {len}）"));
        }
        Ok(items[idx as usize].clone())
    }

    /// 元素快照（复制，顺序不变）。
    pub fn snapshot(&self) -> Vec<Value> {
        lock(&self.inner).clone()
    }

    /// 元素快照迭代（按顺序）。
    pub fn iter(&self) -> std::vec::IntoIter<Value> {
        self.snapshot().into_iter()
    }

    /// 末尾追加一个元素。
    pub fn push(&self, value: Value) {
        lock(&self.inner).push(value);
    }

    /// 末尾批量追加，返回追加后的长度。
    pub fn extend(&self, values: Vec<Value>) -> usize {
        let mut items = lock(&self.inner);
        items.extend(values);
        items.len()
    }

    /// 写入指定下标（不足时用 Null 补齐）。
    pub fn set_index(&self, index: usize, value: Value) {
        let mut items = lock(&self.inner);
        while index >= items.len() {
            items.push(Value::Null);
        }
        items[index] = value;
    }

    /// 删除指定下标元素，返回被删值。
    pub fn remove(&self, index: usize) -> Option<Value> {
        let mut items = lock(&self.inner);
        if index < items.len() {
            Some(items.remove(index))
        } else {
            None
        }
    }

    /// 截断到指定长度（保留前 `len` 个元素）。
    pub fn truncate(&self, len: usize) {
        lock(&self.inner).truncate(len);
    }

    /// 清空。
    pub fn clear(&self) {
        lock(&self.inner).clear();
    }

    /// 按点路径写入叶子值（原地）。
    pub fn set_path(&self, keys: &[String], leaf: Value) -> bool {
        if keys.is_empty() {
            return false;
        }
        let Ok(index) = keys[0].parse::<usize>() else {
            return false;
        };
        if keys.len() == 1 {
            self.set_index(index, leaf);
            return true;
        }
        let child = {
            let mut items = lock(&self.inner);
            while index >= items.len() {
                items.push(Value::Null);
            }
            match &items[index] {
                v @ (Value::Map(_) | Value::List(_)) => v.clone(),
                Value::Null => {
                    let new = new_container(&keys[1]);
                    items[index] = new.clone();
                    new
                }
                _ => return false,
            }
        };
        match child {
            Value::Map(m) => m.set_path(&keys[1..], leaf),
            Value::List(l) => l.set_path(&keys[1..], leaf),
            _ => false,
        }
    }

    /// 按点路径追加（原地）。
    pub fn append_path(&self, keys: &[String], leaf: Value) -> bool {
        if keys.is_empty() {
            return false;
        }
        let Ok(index) = keys[0].parse::<usize>() else {
            return false;
        };
        if keys.len() == 1 {
            let cur = {
                let items = lock(&self.inner);
                items.get(index).cloned().unwrap_or(Value::Null)
            };
            self.set_index(index, append_into(cur, leaf));
            return true;
        }
        let child = {
            let mut items = lock(&self.inner);
            while index >= items.len() {
                items.push(Value::Null);
            }
            match &items[index] {
                v @ (Value::Map(_) | Value::List(_)) => v.clone(),
                Value::Null => {
                    let new = new_container(&keys[1]);
                    items[index] = new.clone();
                    new
                }
                _ => return false,
            }
        };
        match child {
            Value::Map(m) => m.append_path(&keys[1..], leaf),
            Value::List(l) => l.append_path(&keys[1..], leaf),
            _ => false,
        }
    }

    /// 按点路径删除元素。
    pub fn remove_path(&self, keys: &[String]) -> Result<bool, String> {
        if keys.is_empty() {
            return Ok(false);
        }
        let Ok(index) = keys[0].parse::<usize>() else {
            return Err("数组索引无效".to_string());
        };
        if keys.len() == 1 {
            return self
                .remove(index)
                .map(|_| true)
                .ok_or_else(|| "数组索引无效".to_string());
        }
        let child = self.get(index).ok_or_else(|| "数组索引无效".to_string())?;
        match child {
            Value::Map(m) => m.remove_path(&keys[1..]),
            Value::List(l) => l.remove_path(&keys[1..]),
            _ => Err("路径中存在非对象类型".to_string()),
        }
    }
}

/// 缺中间层时按下一段键创建容器：数字键建列表，其余建对象。
fn new_container(next_key: &str) -> Value {
    if next_key.parse::<i64>().is_ok() {
        Value::list(Vec::new())
    } else {
        Value::map_empty()
    }
}

/// 追加到已有值：列表 / 对象原地追加、标量转文本拼接、空值新建单元素列表。
fn append_into(cur: Value, add: Value) -> Value {
    match cur {
        Value::Null => Value::list(vec![add]),
        Value::List(l) => {
            l.push(add);
            Value::List(l)
        }
        Value::Map(m) => {
            let key = m.len().to_string();
            m.insert(key, add);
            Value::Map(m)
        }
        other => Value::Str(format!(
            "{}{}",
            crate::runtime::core::value::convert::any_to_string(&other),
            crate::runtime::core::value::convert::any_to_string(&add)
        )),
    }
}
