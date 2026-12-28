use super::*;

/// 设置当前线程的会话变量（整表替换）。
pub fn set_session_scope(vars: HashMap<String, Value>) {
    SESSION_SCOPE.with(|s| *s.borrow_mut() = Some(vars));
}

/// 清空当前线程的会话变量（连接结束时调用）。
pub fn clear_session_scope() {
    SESSION_SCOPE.with(|s| *s.borrow_mut() = None);
}

/// 按名字读会话变量；非会话线程返回 None。
pub fn session_scope_var(key: &str) -> Option<Value> {
    SESSION_SCOPE.with(|s| s.borrow().as_ref().and_then(|m| m.get(key).cloned()))
}

pub(super) fn session_scope_var_id(id: u32) -> Option<Value> {
    session_scope_var(&name_arc(id)?)
}

/// 当前线程会话变量的快照；非会话线程返回 None。
pub fn session_scope_snapshot() -> Option<HashMap<String, Value>> {
    SESSION_SCOPE.with(|s| s.borrow().clone())
}

/// 会话作用域守卫：Drop 时恢复进入前的值。
///
/// 线程池线程会被复用，任务结束必须还原，否则下一条任务会读到上一条连接的变量。
pub struct SessionScopeGuard {
    pub(super) previous: Option<HashMap<String, Value>>,
}

impl Drop for SessionScopeGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        SESSION_SCOPE.with(|s| *s.borrow_mut() = previous);
    }
}

/// 在当前线程安装会话变量快照；返回的守卫离开作用域时恢复进入前的值。
pub fn enter_session_scope(vars: HashMap<String, Value>) -> SessionScopeGuard {
    let previous = SESSION_SCOPE.with(|s| s.replace(Some(vars)));
    SessionScopeGuard { previous }
}

/// 静态槽名（赋值键 / 循环变量）：不含动态插值、指针、类成员，也不含多值解构的逗号。
pub fn is_static_var_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            !matches!(
                c,
                '%' | '$' | '*' | '.' | '[' | ']' | ',' | ' ' | '\t' | '\r' | '\n'
            )
        })
}

/// 输出行 %名字% 可安全按槽渲染的名字。
pub fn is_plain_render_name(name: &str) -> bool {
    if !is_static_var_name(name) {
        return false;
    }
    if name.starts_with('?')
        || name.starts_with('!')
        || name.starts_with('@')
        || name.starts_with('&')
        || name.starts_with('_')
        || name.starts_with("时间")
        || name.starts_with("随机数")
        || name.starts_with("val")
        || name.contains('@')
    {
        return false;
    }
    !matches!(
        name,
        "空格"
            | "换行"
            | "系统"
            | "版本"
            | "适配版本"
            | "本机IP"
            | "工作目录"
            | "程序目录"
            | "时间戳"
            | "毫秒时间戳"
            | "微秒时间戳"
            | "纳秒时间戳"
    )
}

/// 进程级全局变量（版本等），只读共享。
pub fn global_var() -> &'static Arc<Val> {
    static GLOBAL_VARS: OnceLock<Arc<Val>> = OnceLock::new();
    GLOBAL_VARS.get_or_init(Val::arc)
}

/// 当前租户在全局变量表中的隔离键；无租户时返回 None。
///
/// 用 U+001F 作分隔符，普通词库键不会包含它；宿主启动项（版本等）
/// 直接用 global_var() 写入无前缀的全局键，租户读取时仍可回退到全局。
pub(super) fn tenant_global_key(key: &str) -> Option<String> {
    crate::security::tenant::current().map(|id| format!("\u{1f}tenant\u{1f}{}\u{1f}{}", id.as_str(), key))
}

pub(super) struct HostVarsGuard(
    Option<std::sync::Arc<std::collections::HashMap<String, Value>>>,
);

impl Drop for HostVarsGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        HOST_VARS.with(|c| *c.borrow_mut() = prev);
    }
}

/// 在当前线程内把一组变量盖在全局变量之上执行 `f`；panic 时也会恢复。
pub fn with_host_vars<R>(
    vars: std::sync::Arc<std::collections::HashMap<String, Value>>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = HOST_VARS.with(|c| c.borrow_mut().replace(vars));
    let _guard = HostVarsGuard(prev);
    f()
}

/// 读取全局变量：宿主会话覆盖层 → 当前租户分区 → 全局。
pub fn get_global_var(key: &str) -> Option<Value> {
    if let Some(v) = HOST_VARS.with(|c| {
        c.borrow()
            .as_ref()
            .and_then(|m| m.get(key))
            .cloned()
    }) {
        return Some(v);
    }
    if let Some(scoped) = tenant_global_key(key) {
        if let Some(v) = global_var().get_raw_inner(&scoped) {
            return Some(v);
        }
    }
    global_var().get_raw_inner(key)
}

/// 全局变量：租户内写入租户分区，无租户时写全局；写入后立即应用策略项的运行时副作用。
pub fn set_global_var(key: &str, val: Value) {
    match tenant_global_key(key) {
        Some(scoped) => global_var().set_raw_inner(&scoped, val),
        None => global_var().set_raw_inner(key, val),
    }
    crate::host::settings_effects::apply_runtime_side_effects(key);
}
