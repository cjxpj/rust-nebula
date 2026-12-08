//! 平台无关的键值存储契约。
//!
//! 需要持久化的内置（目前是经济系统 `db_*`）只依赖 [`Backend`]：
//! 桌面端由 `globaldb`（SQLite）实现，wasm 端由宿主注入。
//!
//! 契约**全同步**。异步后端（浏览器 IndexedDB）由宿主侧用「内存镜像 + 写穿」消化：
//! 初始化时一次全量预载进内存，引擎的读写都打内存，写操作后台异步 flush。
//! 一致性模型由此固定为：单实例内强一致；页面崩溃 / 刷新可能丢最后一次 flush；
//! 多标签页并发不安全（明确不支持）。
//!
//! 命名空间用 **key 前缀** 表达（如 `money/`），不单独传 `ns`：桌面端 `keys(prefix)`
//! 本来就是前缀语义，省一层映射；wasm 端宿主也只需按前缀过滤。

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::error::EngineError;
use crate::value::Value;

/// 键值存储后端。所有方法同步返回。
pub trait Backend: Send + Sync {
    /// 读键；不存在返回 None。
    fn get(&self, key: &str) -> Option<Value>;
    fn put(&self, key: &str, value: &Value) -> Result<(), String>;
    fn del(&self, key: &str) -> Result<(), String>;
    /// 按前缀列出键，升序。
    fn keys(&self, prefix: &str) -> Vec<String>;
    /// 按前缀一次导出全部键值。排名 / 统计必须用它，逐键 `get` 会退化成 N 次往返。
    fn snapshot(&self, prefix: &str) -> Vec<(String, Value)>;
    /// 数据是否只存在于进程内存（降级后端用，供调用方提示「不落盘」）。
    fn volatile(&self) -> bool {
        false
    }
}

/// 进程内后端：wasm 未注入宿主、且策略允许降级时使用。数据不落盘。
#[derive(Default)]
pub struct MemoryBackend {
    data: Mutex<BTreeMap<String, Value>>,
}

impl Backend for MemoryBackend {
    fn get(&self, key: &str) -> Option<Value> {
        self.data.lock().ok()?.get(key).cloned()
    }

    fn put(&self, key: &str, value: &Value) -> Result<(), String> {
        let mut map = self.data.lock().map_err(|_| "存储锁已损坏".to_string())?;
        map.insert(key.to_string(), value.clone());
        Ok(())
    }

    fn del(&self, key: &str) -> Result<(), String> {
        let mut map = self.data.lock().map_err(|_| "存储锁已损坏".to_string())?;
        map.remove(key);
        Ok(())
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        let Ok(map) = self.data.lock() else {
            return Vec::new();
        };
        map.keys()
            .filter(|k| prefix.is_empty() || k.starts_with(prefix))
            .cloned()
            .collect()
    }

    fn snapshot(&self, prefix: &str) -> Vec<(String, Value)> {
        let Ok(map) = self.data.lock() else {
            return Vec::new();
        };
        map.iter()
            .filter(|(k, _)| prefix.is_empty() || k.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn volatile(&self) -> bool {
        true
    }
}

/// wasm 端没有持久化后端时的降级策略。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fallback {
    /// 明确报错。静默写内存比报错更危险：调用方会以为存上了。
    Unsupported,
    /// 退回进程内 map，并打一次警告。
    Memory,
}

/// 读系统变量 `存储降级`：`memory` / `内存` 启用内存后端，其余取默认 `unsupported`。
pub fn fallback() -> Fallback {
    let raw = crate::value::get_system_var("存储降级")
        .map(|v| crate::util::any_to_string(&v))
        .unwrap_or_default();
    match raw.trim().to_ascii_lowercase().as_str() {
        "memory" | "内存" => Fallback::Memory,
        _ => Fallback::Unsupported,
    }
}

/// 取当前平台可用的后端。
#[cfg(not(target_arch = "wasm32"))]
pub fn active() -> Result<std::sync::Arc<dyn Backend>, EngineError> {
    Ok(std::sync::Arc::new(GlobalBackend))
}

#[cfg(target_arch = "wasm32")]
pub fn active() -> Result<std::sync::Arc<dyn Backend>, EngineError> {
    if let Some(be) = host::installed() {
        return Ok(be);
    }
    match fallback() {
        Fallback::Memory => Ok(memory()),
        Fallback::Unsupported => Err(EngineError::new(
            "当前平台未启用持久化存储：请在宿主侧调用 set_storage_backend 注入后端，\
             或用系统变量「存储降级 = memory」显式选择不落盘的内存存储",
        )),
    }
}

#[cfg(target_arch = "wasm32")]
fn memory() -> std::sync::Arc<dyn Backend> {
    use std::sync::OnceLock;
    static MEM: OnceLock<std::sync::Arc<dyn Backend>> = OnceLock::new();
    MEM.get_or_init(|| std::sync::Arc::new(MemoryBackend::default()))
        .clone()
}

/// 桌面端后端：全部委托 `globaldb`，复用它的数据根、连接池与类型标签序列化。
#[cfg(not(target_arch = "wasm32"))]
pub struct GlobalBackend;

#[cfg(not(target_arch = "wasm32"))]
impl Backend for GlobalBackend {
    fn get(&self, key: &str) -> Option<Value> {
        crate::globaldb::get(key)
    }

    fn put(&self, key: &str, value: &Value) -> Result<(), String> {
        crate::globaldb::set(key, value.clone())
    }

    fn del(&self, key: &str) -> Result<(), String> {
        crate::globaldb::delete(key)
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        crate::globaldb::keys(prefix)
    }

    fn snapshot(&self, prefix: &str) -> Vec<(String, Value)> {
        crate::globaldb::snapshot(prefix)
    }
}

/// wasm 宿主注入的后端。
#[cfg(target_arch = "wasm32")]
pub use host::set_backend;

#[cfg(target_arch = "wasm32")]
mod host {
    use std::sync::{Arc, OnceLock};

    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;

    use super::Backend;
    use crate::value::Value;

    /// 宿主需要实现的五个同步方法（返回 JSON 信封文本）。
    const METHODS: [&str; 5] = ["get", "put", "del", "keys", "snapshot"];

    pub struct HostBackend {
        obj: JsValue,
        /// 宿主是否真的落盘。`volatile() = !persistent`。
        persistent: bool,
    }

    // SAFETY: wasm32-unknown-unknown 目标实际单线程，`JsValue` 只在当前线程创建与调用；
    // 引擎的 `reg` 要求 `Fn + Send + Sync`，故必须满足约束。若将来启用 wasm 线程模型，
    // 这里必须换成按线程隔离的句柄。
    unsafe impl Send for HostBackend {}
    unsafe impl Sync for HostBackend {}

    static BACKEND: OnceLock<Arc<dyn Backend>> = OnceLock::new();

    /// 注册宿主后端。五个方法必须齐全，缺一个就在注册阶段报错，不留到运行期。
    ///
    /// 后端对象可选地带 `persistent: false` 声明「只在内存里、不落盘」，
    /// 引擎据此在 `db_查询` 的返回值上加 `"临时": true`。缺省视为落盘。
    pub fn set_backend(backend: JsValue) -> Result<(), String> {
        if backend.is_null() || backend.is_undefined() {
            return Err("存储后端不能为空".to_string());
        }
        for name in METHODS {
            let f = js_sys_get(&backend, name)?;
            if !f.is_function() {
                return Err(format!("存储后端缺少同步方法 `{}`", name));
            }
        }
        let persistent = js_sys_get(&backend, "persistent")
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let _ = BACKEND.set(Arc::new(HostBackend {
            obj: backend,
            persistent,
        }));
        Ok(())
    }

    pub fn installed() -> Option<Arc<dyn Backend>> {
        BACKEND.get().cloned()
    }

    fn js_sys_get(obj: &JsValue, name: &str) -> Result<JsValue, String> {
        js_sys::Reflect::get(obj, &JsValue::from_str(name))
            .map_err(|e| format!("读取存储后端方法 `{}` 失败：{:?}", name, e))
    }

    impl HostBackend {
        /// 调宿主方法：入参转 JSON 文本，返回值按 JSON 信封解析。
        fn call(&self, name: &str, args: &[&str]) -> Result<serde_json::Value, String> {
            let raw = js_sys_get(&self.obj, name)?;
            let f: js_sys::Function = raw
                .dyn_into()
                .map_err(|_| format!("存储后端方法 `{}` 不可调用", name))?;
            let js_args = js_sys::Array::new();
            for a in args {
                js_args.push(&JsValue::from_str(a));
            }
            let out = f
                .apply(&JsValue::NULL, &js_args)
                .map_err(|e| format!("调用存储后端 `{}` 失败：{:?}", name, e))?;
            let text = out
                .as_string()
                .ok_or_else(|| format!("存储后端 `{}` 必须返回 JSON 文本", name))?;
            serde_json::from_str(&text)
                .map_err(|e| format!("存储后端 `{}` 返回的不是合法 JSON：{}", name, e))
        }
    }

    fn value_arg(v: &Value) -> String {
        serde_json::to_string(&crate::util::value_to_json(v))
            .unwrap_or_else(|_| "null".to_string())
    }

    fn json_to_value(j: &serde_json::Value) -> Value {
        crate::util::json_to_value(j)
    }

    fn ok_or_error(reply: &serde_json::Value, name: &str) -> Result<(), String> {
        if reply.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            return Ok(());
        }
        Err(reply
            .get("error")
            .and_then(|e| e.as_str())
            .map(|e| e.to_string())
            .unwrap_or_else(|| format!("存储后端 `{}` 返回失败", name)))
    }

    impl Backend for HostBackend {
        fn get(&self, key: &str) -> Option<Value> {
            let reply = self.call("get", &[key]).ok()?;
            match reply.get("v")? {
                serde_json::Value::Null => None,
                other => Some(json_to_value(other)),
            }
        }

        fn put(&self, key: &str, value: &Value) -> Result<(), String> {
            let payload = value_arg(value);
            let reply = self.call("put", &[key, &payload])?;
            ok_or_error(&reply, "put")
        }

        fn del(&self, key: &str) -> Result<(), String> {
            let reply = self.call("del", &[key])?;
            ok_or_error(&reply, "del")
        }

        fn keys(&self, prefix: &str) -> Vec<String> {
            self.call("keys", &[prefix])
                .ok()
                .and_then(|r| r.get("keys").and_then(|k| k.as_array()).cloned())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default()
        }

        fn snapshot(&self, prefix: &str) -> Vec<(String, Value)> {
            self.call("snapshot", &[prefix])
                .ok()
                .and_then(|r| r.get("items").and_then(|k| k.as_array()).cloned())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|pair| {
                            let p = pair.as_array()?;
                            let key = p.first()?.as_str()?.to_string();
                            Some((key, json_to_value(p.get(1)?)))
                        })
                        .collect()
                })
                .unwrap_or_default()
        }

        fn volatile(&self) -> bool {
            !self.persistent
        }
    }
}

/// 把后端错误转成引擎错误（统一给内置函数用）。
pub fn map_err(e: String) -> EngineError {
    EngineError::new(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_backend_roundtrip_and_prefix() {
        let be = MemoryBackend::default();
        be.put("money/a", &Value::Int(10)).unwrap();
        be.put("money/b", &Value::Int(20)).unwrap();
        be.put("other/x", &Value::Str("y".into())).unwrap();

        assert_eq!(crate::util::any_to_string(&be.get("money/a").unwrap()), "10");
        assert!(be.get("missing").is_none());
        assert_eq!(
            be.keys("money/"),
            vec!["money/a".to_string(), "money/b".to_string()]
        );
        assert_eq!(be.snapshot("money/").len(), 2);
        assert_eq!(be.snapshot("").len(), 3);

        be.del("money/a").unwrap();
        assert!(be.get("money/a").is_none());
        assert!(be.volatile());
    }

    #[test]
    fn fallback_defaults_to_unsupported() {
        // 未设置系统变量时必须报错，而不是静默降级。
        assert_eq!(fallback(), Fallback::Unsupported);
    }
}
