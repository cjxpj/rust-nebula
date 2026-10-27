//! 会话 Cookie、CSRF 与请求 Cookie 读取。

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::inputs::DicInputs;
use crate::session;
use crate::value::Value;

use super::{err, reg};

const LOGIN_MAX_FAILS: usize = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(300);
const LOGIN_LOCK: Duration = Duration::from_secs(300);
const MAX_LOGIN_STATES: usize = 4096;

struct LoginState {
    fails: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

fn login_states() -> &'static Mutex<HashMap<String, LoginState>> {
    static STATES: OnceLock<Mutex<HashMap<String, LoginState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn login_key(account: &str) -> String {
    let ip = crate::httpd::request_info()
        .map(|r| r.remote_addr)
        .unwrap_or_else(|| "local".to_string());
    format!("{}|{}", ip, account)
}

fn prune_login_states(map: &mut HashMap<String, LoginState>, now: Instant, window: Duration) {
    if map.len() < MAX_LOGIN_STATES {
        return;
    }
    map.retain(|_, s| {
        if s.locked_until.map(|u| u > now).unwrap_or(false) {
            return true;
        }
        s.fails
            .back()
            .map(|t| now.duration_since(*t) <= window)
            .unwrap_or(false)
    });
    if map.len() >= MAX_LOGIN_STATES {
        map.clear();
    }
}

fn lock_remaining(state: &LoginState, now: Instant) -> u64 {
    match state.locked_until {
        Some(until) if until > now => (until - now).as_secs() + 1,
        _ => 0,
    }
}

fn cookie_name(d: &DicInputs, idx: usize, default: &str) -> Result<String, String> {
    let raw = d.inputs.string_default(idx, default).trim().to_string();
    let name = if raw.is_empty() {
        default.to_string()
    } else {
        raw
    };
    if !crate::httpd::valid_cookie_name(&name) {
        return Err(format!("Cookie 名称不合法：{}", name));
    }
    Ok(name)
}

fn save_session(d: &mut DicInputs) -> crate::Result<Value> {
    let name = cookie_name(d, 1, session::SESSION_COOKIE).map_err(err)?;
    let value = d.inputs.string(2);
    let ttl = if d.inputs.len() >= 3 {
        d.inputs.int(3)
    } else {
        0
    };
    let token = session::sign_session(&value, ttl).map_err(err)?;
    let max_age = if ttl > 0 { ttl.min(31_536_000) } else { 0 };
    crate::httpd::push_cookie(
        &name,
        &token,
        max_age,
        "/",
        true,
        "Lax",
        crate::httpd::request_is_secure(),
    )
    .map_err(err)?;
    Ok(Value::Str(String::new()))
}

fn read_session(d: &mut DicInputs) -> crate::Result<Value> {
    let name = cookie_name(d, 1, session::SESSION_COOKIE).map_err(err)?;
    let Some(raw) = crate::httpd::request_cookie(&name) else {
        return Ok(Value::Str(String::new()));
    };
    let value = session::verify_session(&raw)
        .map_err(err)?
        .unwrap_or_default();
    Ok(Value::Str(value))
}

fn delete_session(d: &mut DicInputs) -> crate::Result<Value> {
    let name = cookie_name(d, 1, session::SESSION_COOKIE).map_err(err)?;
    crate::httpd::push_cookie(
        &name,
        "",
        -1,
        "/",
        true,
        "Lax",
        crate::httpd::request_is_secure(),
    )
    .map_err(err)?;
    Ok(Value::Str(String::new()))
}

fn csrf_token(d: &mut DicInputs) -> crate::Result<Value> {
    if crate::httpd::request_info().is_none() {
        return Err(err("CSRF令牌只能在 HTTP 请求处理中使用"));
    }
    let _ = d;
    let token = session::ensure_csrf_token().map_err(err)?;
    Ok(Value::Str(token))
}

fn csrf_check(d: &mut DicInputs) -> crate::Result<Value> {
    let token = d.inputs.string(1);
    Ok(Value::Str(
        if session::verify_csrf(token.trim()) {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ))
}

fn csrf_check_request(_d: &mut DicInputs) -> crate::Result<Value> {
    Ok(Value::Str(
        if session::verify_csrf_request() {
            "true"
        } else {
            "false"
        }
        .to_string(),
    ))
}

fn login_check(d: &mut DicInputs) -> crate::Result<Value> {
    let account = d.inputs.string(1).trim().to_string();
    if account.is_empty() {
        return Err(err("登录检查：账号不能为空"));
    }
    let max = if d.inputs.len() >= 2 {
        d.inputs.int(2).clamp(1, 100) as usize
    } else {
        LOGIN_MAX_FAILS
    };
    let window = if d.inputs.len() >= 3 {
        Duration::from_secs(d.inputs.int(3).clamp(1, 86_400) as u64)
    } else {
        LOGIN_WINDOW
    };
    let key = login_key(&account);
    let now = Instant::now();
    let mut map = login_states()
        .lock()
        .map_err(|_| err("登录检查：状态锁失败"))?;
    if !map.contains_key(&key) {
        prune_login_states(&mut map, now, window);
    }
    let state = map.entry(key).or_insert_with(|| LoginState {
        fails: VecDeque::new(),
        locked_until: None,
    });
    if let Some(until) = state.locked_until {
        if until <= now {
            state.locked_until = None;
            state.fails.clear();
        } else {
            return Ok(Value::Str(format!(
                "请 {} 秒后重试",
                lock_remaining(state, now)
            )));
        }
    }
    while let Some(t) = state.fails.front() {
        if now.duration_since(*t) > window {
            state.fails.pop_front();
        } else {
            break;
        }
    }
    if state.fails.len() >= max {
        state.locked_until = Some(now + LOGIN_LOCK);
        state.fails.clear();
        return Ok(Value::Str(format!(
            "请 {} 秒后重试",
            LOGIN_LOCK.as_secs() + 1
        )));
    }
    Ok(Value::Str(String::new()))
}

fn login_failed(d: &mut DicInputs) -> crate::Result<Value> {
    let account = d.inputs.string(1).trim().to_string();
    if account.is_empty() {
        return Err(err("登录失败：账号不能为空"));
    }
    let max = if d.inputs.len() >= 2 {
        d.inputs.int(2).clamp(1, 100) as usize
    } else {
        LOGIN_MAX_FAILS
    };
    let key = login_key(&account);
    let now = Instant::now();
    let mut map = login_states()
        .lock()
        .map_err(|_| err("登录失败：状态锁失败"))?;
    if !map.contains_key(&key) {
        prune_login_states(&mut map, now, LOGIN_WINDOW);
    }
    let state = map.entry(key).or_insert_with(|| LoginState {
        fails: VecDeque::new(),
        locked_until: None,
    });
    if let Some(until) = state.locked_until {
        if until > now {
            return Ok(Value::Str(lock_remaining(state, now).to_string()));
        }
        state.locked_until = None;
        state.fails.clear();
    }
    while let Some(t) = state.fails.front() {
        if now.duration_since(*t) > LOGIN_WINDOW {
            state.fails.pop_front();
        } else {
            break;
        }
    }
    state.fails.push_back(now);
    if state.fails.len() >= max {
        state.locked_until = Some(now + LOGIN_LOCK);
        state.fails.clear();
        return Ok(Value::Str((LOGIN_LOCK.as_secs() + 1).to_string()));
    }
    Ok(Value::Str("0".to_string()))
}

fn login_success(d: &mut DicInputs) -> crate::Result<Value> {
    let account = d.inputs.string(1).trim().to_string();
    if account.is_empty() {
        return Err(err("登录成功：账号不能为空"));
    }
    let key = login_key(&account);
    let mut map = login_states()
        .lock()
        .map_err(|_| err("登录成功：状态锁失败"))?;
    map.remove(&key);
    Ok(Value::Str(String::new()))
}

fn read_cookie(d: &mut DicInputs) -> crate::Result<Value> {
    let name = d.inputs.string(1);
    let default = d.inputs.string_default(2, "");
    match crate::httpd::request_cookie(&name) {
        Some(v) => Ok(Value::Str(v)),
        None => Ok(Value::Str(default)),
    }
}

pub fn register() {
    reg("设置会话", 3, false, save_session);
    reg("轮换会话", 3, false, save_session);
    reg("读取会话", 1, false, read_session);
    reg("删除会话", 1, false, delete_session);
    reg("CSRF令牌", 0, false, csrf_token);
    reg("CSRF校验", 1, false, csrf_check);
    reg("CSRF校验请求", 0, false, csrf_check_request);
    reg("cookie", 2, false, read_cookie);
    reg("登录检查", 3, false, login_check);
    reg("登录失败", 2, false, login_failed);
    reg("登录成功", 1, false, login_success);
}
