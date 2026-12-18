use super::*;

pub(super) const DEFAULT_ACCOUNT_CORES: i32 = 1;

pub(super) const MAX_ACCOUNT_CORES: i32 = 64;

#[derive(Clone)]
pub(super) struct AcctState {
    pub(super) cores: i32,
    pub(super) active: i32,
    pub(super) percent: f64,
    pub(super) vip_expire: i64,
}

pub(super) fn accts() -> &'static Mutex<HashMap<String, AcctState>> {
    static ACCTS: OnceLock<Mutex<HashMap<String, AcctState>>> = OnceLock::new();
    ACCTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn set_user_cores(uid: &str, cores: i32) {
    let uid = uid.trim().to_string();
    if uid.is_empty() {
        return;
    }
    let cores = if cores < 1 {
        DEFAULT_ACCOUNT_CORES
    } else {
        cores.min(MAX_ACCOUNT_CORES)
    };
    let mut m = accts().lock().unwrap();
    let e = m.entry(uid).or_insert(AcctState {
        cores: DEFAULT_ACCOUNT_CORES,
        active: 0,
        percent: 0.0,
        vip_expire: 0,
    });
    e.cores = cores;
}

pub(super) fn set_user_vip(uid: &str, expire: i64) {
    let uid = uid.trim().to_string();
    if uid.is_empty() {
        return;
    }
    let mut m = accts().lock().unwrap();
    let e = m.entry(uid).or_insert(AcctState {
        cores: DEFAULT_ACCOUNT_CORES,
        active: 0,
        percent: 0.0,
        vip_expire: 0,
    });
    e.vip_expire = expire;
}

pub(super) fn account_stats() -> serde_json::Value {
    let m = accts().lock().unwrap();
    let mut obj = serde_json::Map::new();
    for (k, s) in m.iter() {
        obj.insert(
            k.clone(),
            serde_json::json!({
                "cores": s.cores,
                "active": s.active,
                "percent": s.percent,
                "vipExpire": s.vip_expire,
            }),
        );
    }
    serde_json::Value::Object(obj)
}

pub(super) const EV_QUEUE_MAX: usize = 10000;

pub(super) fn ev_queue() -> &'static Mutex<VecDeque<String>> {
    static Q: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 入队一个事件（超过上限时丢弃最旧事件）。
#[allow(dead_code)]
pub(super) fn push_event(raw: String) {
    let mut q = ev_queue().lock().unwrap();
    if q.len() >= EV_QUEUE_MAX {
        q.pop_front();
    }
    q.push_back(raw);
}

pub(super) fn poll_event() -> String {
    ev_queue().lock().unwrap().pop_front().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 账号配额与事件
// ---------------------------------------------------------------------------

/// 下发某账号可用的词库执行并发上限（核）。
#[no_mangle]
pub extern "C" fn NebulaSetUserCores(cores: c_int, uid: *const c_char) -> *mut c_char {
    guard(|| {
        let uid = unsafe { cstr(uid) };
        set_user_cores(&uid, cores);
        ok_env(serde_json::Value::Null)
    })
}

/// 下发某账号的会员到期时间（unix 秒）。
#[no_mangle]
pub extern "C" fn NebulaSetUserVip(expire: c_longlong, uid: *const c_char) -> *mut c_char {
    guard(|| {
        let uid = unsafe { cstr(uid) };
        set_user_vip(&uid, expire);
        ok_env(serde_json::Value::Null)
    })
}

/// 返回各账号的 CPU 占用快照（JSON 信封）。
#[no_mangle]
pub extern "C" fn NebulaAccountStats() -> *mut c_char {
    guard(|| ok_env(account_stats()))
}

/// 取出一个事件（空串表示暂无事件）。
#[no_mangle]
pub extern "C" fn NebulaPollEvent() -> *mut c_char {
    guard(poll_event)
}
