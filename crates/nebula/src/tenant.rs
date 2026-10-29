//! 多租户命名空间：租户是应用数据根下的一级目录，线程内切换后所有 `layout::app_dir*`
//! 调用都落到该租户根，文件、配置、临时目录、数据库相对路径随隔离。
//!
//! 边界：租户只提供存储与路径隔离，不是身份认证；HTTP 路由用注册时绑定的租户名，
//! 不接受客户端自带租户头。

use std::cell::RefCell;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, VecDeque};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, OnceLock};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

#[cfg(not(target_arch = "wasm32"))]
use crate::http_types::{HttpRequest, HttpResponse};

use crate::error::{EngineError, Result};
use crate::inputs::DicInputs;
use crate::value::Value;

/// 租户根目录名，位于应用数据目录下。
pub const TENANTS_DIR: &str = "tenants";

const MAX_TENANT_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// 只接受 1 到 64 个 ASCII 小写字母、数字、`-`、`_`；大写统一转小写。
    /// 拒绝空、`.`、`..`、路径分隔符、盘符、控制字符与空白。
    pub fn parse(raw: &str) -> std::result::Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("租户名不能为空".to_string());
        }
        if raw.len() > MAX_TENANT_LEN {
            return Err(format!("租户名过长：最多 {MAX_TENANT_LEN} 个字符"));
        }
        let mut out = String::with_capacity(raw.len());
        for ch in raw.chars() {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_' {
                out.push(ch);
            } else if ch.is_ascii_uppercase() {
                out.push(ch.to_ascii_lowercase());
            } else {
                return Err(format!("租户名只能包含小写字母、数字、- 和 _：{raw}"));
            }
        }
        if out.is_empty() {
            return Err("租户名不能为空".to_string());
        }
        Ok(TenantId(out))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

thread_local! {
    static CURRENT: RefCell<Option<TenantId>> = const { RefCell::new(None) };
}

/// 当前线程的租户；没有则为 None。
pub fn current() -> Option<TenantId> {
    CURRENT.with(|c| c.borrow().clone())
}

/// 应用级根目录（不含租户），租户目录都挂在它下面。
pub fn base_root() -> PathBuf {
    crate::layout::base_app_dir_path()
}

/// 租户根目录：`<应用目录>/tenants/<名字>`。
pub fn root_path(id: &TenantId) -> PathBuf {
    base_root().join(TENANTS_DIR).join(id.as_str())
}

/// 确保租户根与私有/公开/临时目录存在。
pub fn ensure(id: &TenantId) -> std::io::Result<PathBuf> {
    let root = root_path(id);
    fs::create_dir_all(root.join("private"))?;
    fs::create_dir_all(root.join("public"))?;
    fs::create_dir_all(root.join("tmp"))?;
    Ok(root)
}

/// 把租户内的相对路径解析到租户根：拒绝绝对路径、盘符、「..」与符号链接逃逸。
///
/// 这是租户密钥、令牌与配额文件的统一入口；调用前租户根必须已由 [ensure] 创建。
/// 检查是逐段的：任何已存在的路径分量是符号链接都会被拒绝；最后再用规范化后的
/// 路径确认仍在租户根内，避免 Windows junction 等重解析点绕过。
pub fn resolve_path(id: &TenantId, raw: &Path) -> std::result::Result<PathBuf, String> {
    if raw.as_os_str().is_empty() {
        return Err("路径不能为空".to_string());
    }
    if raw.is_absolute() {
        return Err("必须是租户目录下的相对路径".to_string());
    }
    let mut rel = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::Normal(p) => rel.push(p),
            Component::CurDir => {}
            Component::ParentDir => return Err("路径不能包含 ..".to_string()),
            Component::RootDir | Component::Prefix(_) => {
                return Err("必须是租户目录下的相对路径".to_string())
            }
        }
    }
    let root = root_path(id);
    let root_meta = fs::symlink_metadata(&root).map_err(|e| format!("租户根不可用：{e}"))?;
    if root_meta.file_type().is_symlink() {
        return Err("租户根目录不能是符号链接".to_string());
    }
    let canon_root = fs::canonicalize(&root).map_err(|e| format!("租户根不可用：{e}"))?;
    let mut cur = root.clone();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(md) if md.file_type().is_symlink() => {
                return Err(format!("路径不能经过符号链接：{}", cur.display()))
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("检查路径失败：{e}")),
        }
    }
    let path = root.join(&rel);
    if path.exists() {
        let canon = fs::canonicalize(&path).map_err(|e| format!("检查路径失败：{e}"))?;
        if !canon.starts_with(&canon_root) {
            return Err("路径逃出租户目录".to_string());
        }
    }
    Ok(path)
}

/// 租户配额覆盖项；None 表示沿用全局上限，Some 只能把上限收紧。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TenantQuotaLimits {
    pub fuel: Option<u64>,
    pub wall_ms: Option<u64>,
    pub output_bytes: Option<usize>,
    pub memory_bytes: Option<usize>,
}

/// 读取租户根下 tenant.ini 的「配额」段；文件缺失或格式无效时返回 None。
///
/// 只接受四类键：指令数、执行毫秒、输出字节、内存字节（也接受 fuel / wall_ms /
/// output_bytes / memory_bytes 别名）。值为 0 或无法解析的项忽略，表示不覆盖。
pub fn quota_limits(id: &TenantId) -> Option<TenantQuotaLimits> {
    let path = resolve_path(id, Path::new(crate::settings::TENANT_QUOTA_FILE)).ok()?;
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > crate::settings::TENANT_KEY_MAX_BYTES as u64 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    parse_quota_ini(&text)
}

fn parse_quota_ini(text: &str) -> Option<TenantQuotaLimits> {
    let mut out = TenantQuotaLimits::default();
    let mut in_quota = false;
    let mut seen = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let name = name.trim();
            in_quota = name.eq_ignore_ascii_case("配额") || name.eq_ignore_ascii_case("quota");
            continue;
        }
        if !in_quota {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let Some(n) = parse_quota_number(value.trim()) else {
            continue;
        };
        if n == 0 {
            continue;
        }
        match key {
            "指令数" | "fuel" => {
                out.fuel = Some(n);
                seen = true;
            }
            "执行毫秒" | "wall_ms" => {
                out.wall_ms = Some(n);
                seen = true;
            }
            "输出字节" | "output_bytes" => {
                if let Ok(n) = usize::try_from(n) {
                    out.output_bytes = Some(n);
                    seen = true;
                }
            }
            "内存字节" | "memory_bytes" => {
                if let Ok(n) = usize::try_from(n) {
                    out.memory_bytes = Some(n);
                    seen = true;
                }
            }
            _ => {}
        }
    }
    seen.then_some(out)
}

fn parse_quota_number(raw: &str) -> Option<u64> {
    let text: String = raw
        .chars()
        .filter(|c| *c != '_' && !c.is_whitespace())
        .collect();
    text.parse().ok()
}

/// 进入租户作用域；Drop 时恢复进入前的租户。
pub struct TenantGuard {
    prev: Option<TenantId>,
}

impl Drop for TenantGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        CURRENT.with(|c| *c.borrow_mut() = prev);
    }
}

/// 切换到租户并返回恢复守卫；不创建目录，调用方可用 `ensure`。
pub fn enter(id: TenantId) -> TenantGuard {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(id));
    TenantGuard { prev }
}

/// 解析并创建租户目录后进入；HTTP 路由与脚本共用。
pub fn enter_name(raw: &str) -> std::result::Result<TenantGuard, String> {
    let id = TenantId::parse(raw)?;
    ensure(&id).map_err(|e| format!("创建租户目录失败：{e}"))?;
    Ok(enter(id))
}

/// 直接设置当前线程租户（不返回守卫），供 `$设置租户$` 使用。
pub fn set_current(id: TenantId) {
    CURRENT.with(|c| *c.borrow_mut() = Some(id));
}

/// 清除当前线程租户。
pub fn clear_current() {
    CURRENT.with(|c| *c.borrow_mut() = None);
}

// HTTP 租户认证：默认关闭，租户根下存在 auth.token 才对该租户的绑定路由启用。

/// 读取租户令牌；Ok(None) 表示未配置认证，Err 表示配置了但不可用（失败关闭）。
#[cfg(not(target_arch = "wasm32"))]
fn tenant_token(id: &TenantId) -> std::result::Result<Option<String>, String> {
    let root = root_path(id);
    match fs::symlink_metadata(&root) {
        Ok(md) if md.file_type().is_symlink() => {
            return Err("租户根目录不能是符号链接".to_string())
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取租户目录失败：{e}")),
    }
    let path = resolve_path(id, Path::new(crate::settings::TENANT_AUTH_FILE))?;
    let meta = match fs::symlink_metadata(&path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取租户令牌失败：{e}")),
    };
    if meta.file_type().is_symlink() {
        return Err("租户令牌文件不能是符号链接".to_string());
    }
    if !meta.is_file() {
        return Err("租户令牌不是普通文件".to_string());
    }
    if meta.len() > crate::settings::TENANT_AUTH_TOKEN_MAX_BYTES {
        return Err("租户令牌文件过大".to_string());
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("读取租户令牌失败：{e}"))?;
    let token = raw.trim();
    if token.is_empty() {
        return Err("租户令牌为空".to_string());
    }
    Ok(Some(token.to_string()))
}

/// 常量时间比较：长度不同也走完整循环，避免按字节提前返回。
#[cfg(not(target_arch = "wasm32"))]
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let n = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(not(target_arch = "wasm32"))]
struct AuthFailState {
    fails: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

#[cfg(not(target_arch = "wasm32"))]
fn auth_states() -> &'static Mutex<HashMap<String, AuthFailState>> {
    static STATES: OnceLock<Mutex<HashMap<String, AuthFailState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 返回剩余锁定秒数；锁定到期时顺带清理失败窗口。
#[cfg(not(target_arch = "wasm32"))]
fn auth_lock_remaining(key: &str) -> Option<u64> {
    let mut map = auth_states().lock().unwrap_or_else(|e| e.into_inner());
    let state = map.get_mut(key)?;
    if let Some(until) = state.locked_until {
        let now = Instant::now();
        if now < until {
            return Some((until - now).as_secs().max(1));
        }
        state.locked_until = None;
        state.fails.clear();
    }
    None
}

/// 记录一次失败；达到次数上限时开始锁定并返回锁定秒数。
#[cfg(not(target_arch = "wasm32"))]
fn auth_record_failure(key: &str) -> Option<u64> {
    let now = Instant::now();
    let window = Duration::from_secs(crate::settings::TENANT_AUTH_WINDOW_SECS.max(1));
    let max_fails = crate::settings::TENANT_AUTH_MAX_FAILS.max(1);
    let lock = Duration::from_secs(crate::settings::TENANT_AUTH_LOCK_SECS.max(1));
    let max_states = crate::settings::TENANT_AUTH_MAX_STATES.max(1);
    let mut map = auth_states().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= max_states && !map.contains_key(key) {
        if let Some(old) = map.keys().next().cloned() {
            map.remove(&old);
        }
    }
    let state = map.entry(key.to_string()).or_insert_with(|| AuthFailState {
        fails: VecDeque::new(),
        locked_until: None,
    });
    while let Some(front) = state.fails.front() {
        if now.duration_since(*front) > window {
            state.fails.pop_front();
        } else {
            break;
        }
    }
    state.fails.push_back(now);
    if state.fails.len() >= max_fails {
        state.fails.clear();
        state.locked_until = Some(now + lock);
        return Some(lock.as_secs().max(1));
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn auth_clear_failures(key: &str) {
    let mut map = auth_states().lock().unwrap_or_else(|e| e.into_inner());
    map.remove(key);
}

#[cfg(not(target_arch = "wasm32"))]
fn request_header<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
    req.headers
        .get(name)
        .map(|s| s.as_str())
        .or_else(|| {
            req.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        })
}

#[cfg(not(target_arch = "wasm32"))]
fn bearer_token(req: &HttpRequest) -> Option<String> {
    let raw = request_header(req, "authorization")?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn cookie_value(req: &HttpRequest, name: &str) -> Option<String> {
    let raw = request_header(req, "cookie")?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == name {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// 已签名会话 Cookie 的租户声明；只有签名有效且形如 tenant:<名字> 才算数。
#[cfg(not(target_arch = "wasm32"))]
fn session_tenant(req: &HttpRequest) -> Option<TenantId> {
    let raw = cookie_value(req, crate::session::SESSION_COOKIE)?;
    let payload = match crate::session::verify_session(&raw) {
        Ok(Some(v)) => v,
        _ => return None,
    };
    let name = payload.strip_prefix("tenant:")?;
    TenantId::parse(name).ok()
}

/// 在已配置令牌的租户中查找持有者；只用于把跨租户访问区分为 403。
#[cfg(not(target_arch = "wasm32"))]
fn find_tenant_by_token(token: &str) -> Option<TenantId> {
    let dir = base_root().join(TENANTS_DIR);
    let entries = fs::read_dir(&dir).ok()?;
    let mut found = None;
    for entry in entries.flatten() {
        let Ok(entry_type) = entry.file_type() else {
            continue;
        };
        if !entry_type.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(id) = TenantId::parse(&name) else {
            continue;
        };
        if let Ok(Some(candidate)) = tenant_token(&id) {
            if ct_eq(candidate.as_bytes(), token.as_bytes()) {
                found = Some(id);
            }
        }
    }
    found
}

#[cfg(not(target_arch = "wasm32"))]
fn audit_auth(id: &TenantId, req: &HttpRequest, outcome: &str, reason: &str) {
    let remote = req.remote_addr.as_str();
    let _ = crate::audit::record(
        "tenant.auth",
        outcome,
        crate::settings::AUDIT_ACTOR,
        &[
            ("tenant", id.as_str()),
            ("remote", remote),
            ("reason", reason),
        ],
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn auth_error(status: u16, body: &str) -> HttpResponse {
    let mut response = HttpResponse::text(body);
    response.status = status;
    response
}

/// 记录失败并按需升级为 429；401 带 WWW-Authenticate，429 带 Retry-After。
#[cfg(not(target_arch = "wasm32"))]
fn auth_reject(id: &TenantId, req: &HttpRequest, key: &str, reason: &str) -> HttpResponse {
    match auth_record_failure(key) {
        Some(secs) => {
            audit_auth(id, req, "locked", reason);
            crate::httpd::set_response_header("Retry-After", &secs.to_string());
            auth_error(429, "认证失败次数过多：请稍后重试")
        }
        None => {
            audit_auth(id, req, "deny", reason);
            crate::httpd::set_response_header("WWW-Authenticate", "Bearer realm=\"tenant\"");
            auth_error(401, "未认证：需要租户令牌")
        }
    }
}

/// 绑定租户的 HTTP 路由在进入词库执行前调用。
///
/// - 未配置 auth.token 且未开启 TENANT_AUTH_REQUIRED 时直接放行（默认关闭）；
/// - Bearer 或已签名的 nebula_session Cookie（载荷 tenant:<名字>）二选一；
/// - 凭据有效但不属于该租户返回 403，缺失或错误返回 401，失败过多返回 429；
/// - 失败按「租户 + 来源 IP」计数，未知租户与错误令牌使用同一响应，避免泄漏存在性。
#[cfg(not(target_arch = "wasm32"))]
pub fn authorize_http(id: &TenantId, req: &HttpRequest) -> std::result::Result<(), HttpResponse> {
    let token = match tenant_token(id) {
        Ok(Some(token)) => token,
        Ok(None) if !crate::settings::TENANT_AUTH_REQUIRED => return Ok(()),
        Ok(None) => {
            let key = auth_key(id, req);
            return Err(auth_reject(id, req, &key, "missing-token-file"));
        }
        Err(reason) => {
            let key = auth_key(id, req);
            return Err(auth_reject(id, req, &key, &reason));
        }
    };
    let key = auth_key(id, req);
    if let Some(secs) = auth_lock_remaining(&key) {
        audit_auth(id, req, "locked", "rate-limited");
        crate::httpd::set_response_header("Retry-After", &secs.to_string());
        return Err(auth_error(429, "认证失败次数过多：请稍后重试"));
    }

    let mut other_tenant = false;
    if let Some(presented) = bearer_token(req) {
        if ct_eq(token.as_bytes(), presented.as_bytes()) {
            auth_clear_failures(&key);
            audit_auth(id, req, "allow", "bearer");
            return Ok(());
        }
        if find_tenant_by_token(&presented).is_some() {
            other_tenant = true;
        }
    }
    if let Some(cookie_tenant) = session_tenant(req) {
        if &cookie_tenant == id {
            auth_clear_failures(&key);
            audit_auth(id, req, "allow", "cookie");
            return Ok(());
        }
        other_tenant = true;
    }
    if other_tenant {
        audit_auth(id, req, "deny", "cross-tenant");
        return Err(auth_error(403, "越权：凭据不属于该租户"));
    }
    Err(auth_reject(id, req, &key, "bad-credential"))
}

#[cfg(not(target_arch = "wasm32"))]
fn auth_key(id: &TenantId, req: &HttpRequest) -> String {
    let raw = req.remote_addr.trim();
    // 请求的 remote_addr 通常带临时端口；限速必须按 IP 聚合，否则每次连接都是新桶。
    let remote = raw
        .parse::<std::net::SocketAddr>()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| {
            if raw.is_empty() {
                "unknown".to_string()
            } else {
                raw.to_string()
            }
        });
    format!("{}|{}", id.as_str(), remote)
}

fn tenant_arg(d: &DicInputs, name: &str) -> Result<TenantId> {
    let raw = d.inputs.string(1);
    TenantId::parse(&raw).map_err(|e| EngineError::new(format!("{name}：{e}")))
}

/// `$设置租户 <名字>$`：切换当前线程并返回名字。
fn builtin_set(d: &mut DicInputs) -> Result<Value> {
    let id = tenant_arg(d, "设置租户")?;
    ensure(&id).map_err(|e| EngineError::new(format!("设置租户：创建目录失败：{e}")))?;
    let name = id.as_str().to_string();
    set_current(id);
    Ok(Value::Str(name))
}

/// `$当前租户$`：没有租户时返回空串。
fn builtin_current(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(
        current()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default(),
    ))
}

/// `$租户目录$`：返回当前租户根；没有租户时返回应用根。
fn builtin_dir(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(crate::layout::app_dir()))
}

/// `$清除租户$`：恢复为无租户；返回空串。
fn builtin_clear(_d: &mut DicInputs) -> Result<Value> {
    clear_current();
    Ok(Value::Str(String::new()))
}

/// 租户密钥：只读取当前租户根下的相对路径，拒绝越界与符号链接。
fn builtin_key(d: &mut DicInputs) -> Result<Value> {
    let id =
        current().ok_or_else(|| EngineError::new("租户密钥：当前没有租户"))?;
    let raw = d.inputs.string(1);
    let path = resolve_path(&id, Path::new(&raw))
        .map_err(|e| EngineError::new(format!("租户密钥：{e}")))?;
    let meta = fs::metadata(&path)
        .map_err(|_| EngineError::new(format!("租户密钥不存在：{raw}")))?;
    if !meta.is_file() {
        return Err(EngineError::new(format!("租户密钥不是普通文件：{raw}")));
    }
    if meta.len() > crate::settings::TENANT_KEY_MAX_BYTES as u64 {
        return Err(EngineError::new(format!(
            "租户密钥过大：{raw}（上限 {} 字节）",
            crate::settings::TENANT_KEY_MAX_BYTES
        )));
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| EngineError::new(format!("读取租户密钥失败：{e}")))?;
    Ok(Value::Str(text.trim_end_matches(['\r', '\n']).to_string()))
}

/// 注册租户相关内置函数。
pub fn register() {
    crate::funcs::register("设置租户", 1, false, builtin_set);
    crate::funcs::register("当前租户", 0, false, builtin_current);
    crate::funcs::register("租户目录", 0, false, builtin_dir);
    crate::funcs::register("清除租户", 0, false, builtin_clear);
    crate::funcs::register("租户密钥", 1, false, builtin_key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_names_are_strict() {
        assert_eq!(TenantId::parse("Acme_01").unwrap().as_str(), "acme_01");
        assert!(TenantId::parse("").is_err());
        assert!(TenantId::parse("..").is_err());
        assert!(TenantId::parse("a/b").is_err());
        assert!(TenantId::parse("a b").is_err());
        assert!(TenantId::parse(&"a".repeat(65)).is_err());
    }

    #[test]
    fn quota_ini_parses_known_keys_only() {
        let parsed = parse_quota_ini(
            "[配额]\n指令数 = 500\n执行毫秒=10\n输出字节=100\n内存字节=4_096\n",
        )
        .unwrap();
        assert_eq!(parsed.fuel, Some(500));
        assert_eq!(parsed.wall_ms, Some(10));
        assert_eq!(parsed.output_bytes, Some(100));
        assert_eq!(parsed.memory_bytes, Some(4096));

        let alias = parse_quota_ini("[quota]\nfuel=7\nwall_ms=3\noutput_bytes=9\nmemory_bytes=11\n")
            .unwrap();
        assert_eq!(alias.fuel, Some(7));
        assert_eq!(alias.wall_ms, Some(3));
        assert_eq!(alias.output_bytes, Some(9));
        assert_eq!(alias.memory_bytes, Some(11));

        // 0、非法值与未知键都表示不覆盖；没有有效键时返回 None。
        assert!(parse_quota_ini("[配额]\n指令数=0\n执行毫秒=abc\n未知=1\n").is_none());
        assert!(parse_quota_ini("[其它]\n指令数=5\n").is_none());
    }

    #[test]
    fn tenant_paths_reject_escapes_before_disk() {
        let id = TenantId::parse("pathcheck").unwrap();
        assert!(resolve_path(&id, Path::new("../x")).unwrap_err().contains(".."));
        assert!(resolve_path(&id, Path::new("/etc/passwd"))
            .unwrap_err()
            .contains("必须是租户目录下的相对路径"));
    }

    #[test]
    fn constant_time_compare_checks_length_and_bytes() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"ab", b"abc"));
    }

    #[test]
    fn enter_restores_previous_tenant() {
        let a = TenantId::parse("a").unwrap();
        let b = TenantId::parse("b").unwrap();
        set_current(a.clone());
        {
            let _g = enter(b.clone());
            assert_eq!(current(), Some(b));
        }
        assert_eq!(current(), Some(a));
        clear_current();
        assert!(current().is_none());
    }
}
