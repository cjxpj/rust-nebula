//! 运行时共享总线：定时任务表、控制面板在线连接/广播、机器人运行期注册表。
//!
//! Rust 侧插件不能互相依赖，故统一收敛到引擎，由插件注册、由面板 API 查询/驱动。
//!
//! 定时任务：触发规则支持 `cron:分 时 日 月 周` / `interval:秒` / `time:HH:MM`，
//! 由秒级调度线程到点执行 `crate::runner::dic_run_file`；任务表持久化到
//! `<NEBULA_DATA>/private/system/tasks.json`。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::value::Value;

/// 时间戳格式（`last_run` / `next_run` / `created`）。
const TS_FMT: &str = "%Y-%m-%d %H:%M:%S";

// ===================== 定时任务表 =====================

/// 一条定时任务。
///
/// 触发规则（`rule`）支持三种形式：
/// - `cron:分 时 日 月 周`（5 字段全部生效，支持 `*`、`a,b`、`a-b`、`*/n`、`a-b/n`）
/// - `interval:秒`（每隔 N 秒执行一次）
/// - `time:HH:MM`（每天该时刻执行一次）
///
/// `once` / `run_at_start` / `async_exec` 分别为一次性 / 启动触发一次 / 异步执行。
#[derive(Clone, Debug, Default)]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    pub rule: String,
    pub dic: String,
    pub trigger: String,
    pub enable: bool,
    pub last_run: String,
    pub next_run: String,
    pub created: String,
    pub once: bool,
    pub run_at_start: bool,
    pub async_exec: bool,
}

impl ScheduledTask {
    /// 转控制面板 JSON（字段名对齐前端）。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "rule": self.rule,
            "dic": self.dic,
            "trigger": self.trigger,
            "enable": self.enable,
            "last_run": self.last_run,
            "next_run": self.next_run,
            "created": self.created,
            "once": self.once,
            "run_at_start": self.run_at_start,
            "async": self.async_exec,
        })
    }
}

// ---------- 触发规则 ----------

#[derive(Clone, Debug, PartialEq)]
enum Rule {
    Interval(f64),
    Time(u32, u32),
    Cron(CronSpec),
}

#[derive(Clone, Debug, PartialEq)]
struct CronSpec {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    doms: Vec<u32>,
    months: Vec<u32>,
    dows: Vec<u32>,
}

impl CronSpec {
    fn matches(&self, date: chrono::NaiveDate, time: chrono::NaiveTime) -> bool {
        use chrono::{Datelike, Timelike};
        self.minutes.contains(&time.minute())
            && self.hours.contains(&time.hour())
            && self.months.contains(&date.month())
            && self.doms.contains(&date.day())
            && self.dows.contains(&date.weekday().num_days_from_sunday())
    }
}

/// 解析 cron 单个字段：`*` / `a` / `a-b` / `a,b` / `*/n` / `a-b/n`。
fn parse_field(spec: &str, min: u32, max: u32, name: &str) -> Result<Vec<u32>, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(format!("触发规则：{}字段为空", name));
    }
    let mut out: Vec<u32> = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("触发规则：{}字段含空项", name));
        }
        let (range_part, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .trim()
                    .parse()
                    .map_err(|_| format!("触发规则：{}步长非法 {}", name, s))?;
                if step == 0 {
                    return Err(format!("触发规则：{}步长不能为 0", name));
                }
                (r.trim(), step)
            }
            None => (part, 1),
        };
        let (lo, hi) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let a: u32 = a
                .trim()
                .parse()
                .map_err(|_| format!("触发规则：{}范围非法 {}", name, range_part))?;
            let b: u32 = b
                .trim()
                .parse()
                .map_err(|_| format!("触发规则：{}范围非法 {}", name, range_part))?;
            (a, b)
        } else {
            let v: u32 = range_part
                .parse()
                .map_err(|_| format!("触发规则：{}取值非法 {}", name, range_part))?;
            (v, v)
        };
        if lo < min || hi > max || lo > hi {
            return Err(format!(
                "触发规则：{}超出范围 {}-{}（{}）",
                name, min, max, part
            ));
        }
        let mut v = lo;
        while v <= hi {
            out.push(v);
            v += step;
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn parse_rule_kind(rule: &str) -> Result<Rule, String> {
    let r = rule.trim();
    if let Some(rest) = r.strip_prefix("cron:") {
        let f: Vec<&str> = rest.split_whitespace().collect();
        if f.len() != 5 {
            return Err(format!(
                "触发规则：cron 需要 5 个字段（分 时 日 月 周），实际 {}",
                f.len()
            ));
        }
        Ok(Rule::Cron(CronSpec {
            minutes: parse_field(f[0], 0, 59, "分")?,
            hours: parse_field(f[1], 0, 23, "时")?,
            doms: parse_field(f[2], 1, 31, "日")?,
            months: parse_field(f[3], 1, 12, "月")?,
            dows: parse_field(f[4], 0, 6, "周")?,
        }))
    } else if let Some(rest) = r.strip_prefix("interval:") {
        let sec: f64 = rest
            .trim()
            .parse()
            .map_err(|_| format!("触发规则：interval 秒数非法 {}", rest))?;
        if !sec.is_finite() || sec <= 0.0 {
            return Err("触发规则：interval 秒数必须大于 0".to_string());
        }
        Ok(Rule::Interval(sec))
    } else if let Some(rest) = r.strip_prefix("time:") {
        let rest = rest.trim();
        let mut it = rest.split(':');
        let h: u32 = it
            .next()
            .and_then(|x| x.trim().parse().ok())
            .ok_or_else(|| format!("触发规则：time 格式应为 HH:MM（{}）", rest))?;
        let m: u32 = it
            .next()
            .and_then(|x| x.trim().parse().ok())
            .ok_or_else(|| format!("触发规则：time 格式应为 HH:MM（{}）", rest))?;
        if it.next().is_some() || h > 23 || m > 59 {
            return Err(format!("触发规则：time 非法 {}", rest));
        }
        Ok(Rule::Time(h, m))
    } else {
        Err(format!("触发规则：无法识别的规则 {}", r))
    }
}

/// 校验触发规则是否合法。
pub fn parse_rule(rule: &str) -> Result<(), String> {
    parse_rule_kind(rule).map(|_| ())
}

fn next_of(
    rule: &Rule,
    base: chrono::DateTime<chrono::Local>,
) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::{Duration, TimeZone, Timelike};
    match rule {
        Rule::Interval(sec) => Some(base + Duration::milliseconds((*sec * 1000.0).round() as i64)),
        Rule::Time(h, m) => {
            let today = base.date_naive();
            let cand = today.and_hms_opt(*h, *m, 0)?;
            let cand = chrono::Local.from_local_datetime(&cand).earliest()?;
            if cand > base {
                Some(cand)
            } else {
                let tomorrow = today + Duration::days(1);
                let cand = tomorrow.and_hms_opt(*h, *m, 0)?;
                chrono::Local.from_local_datetime(&cand).earliest()
            }
        }
        Rule::Cron(c) => {
            let mut cur =
                base.naive_local().with_second(0)?.with_nanosecond(0)? + Duration::minutes(1);
            for _ in 0..(366 * 24 * 60) {
                if c.matches(cur.date(), cur.time()) {
                    return chrono::Local.from_local_datetime(&cur).earliest();
                }
                cur += Duration::minutes(1);
            }
            None
        }
    }
}

/// 计算 `base` 之后的下一次运行时刻（用于 `next_run` 回填）。
pub fn next_run_after(
    rule: &str,
    base: chrono::DateTime<chrono::Local>,
) -> Option<chrono::DateTime<chrono::Local>> {
    let r = parse_rule_kind(rule).ok()?;
    next_of(&r, base)
}

/// 将「时间」参数转换为运行时总线的触发规则。
///
/// 支持间隔写法：毫秒数字、`s`/`一秒`、`m`/`一分`、`h`/`一小时`、`d`/`一天`、`整点`、`整分`。
pub fn rule_from_go_interval(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.is_empty() {
        return Err("定时任务：执行间隔不能为空".to_string());
    }
    if let Ok(ms) = t.parse::<i64>() {
        if ms <= 0 {
            return Err("定时任务：执行间隔必须大于 0".to_string());
        }
        return Ok(format!("interval:{}", ms as f64 / 1000.0));
    }
    let rule = match t {
        "s" | "一秒" => "interval:1",
        "m" | "一分" => "interval:60",
        "h" | "一小时" => "interval:3600",
        "d" | "一天" => "interval:86400",
        "整点" => "cron:0 * * * *",
        "整分" => "cron:* * * * *",
        _ => return Err(format!("定时任务：无法识别的执行间隔 {}", t)),
    };
    Ok(rule.to_string())
}

// ---------- 任务存储 / 持久化 ----------

fn tasks_slot() -> &'static Mutex<Vec<ScheduledTask>> {
    static TASKS: OnceLock<Mutex<Vec<ScheduledTask>>> = OnceLock::new();
    TASKS.get_or_init(|| Mutex::new(Vec::new()))
}

fn loaded_flag() -> &'static AtomicBool {
    static LOADED: AtomicBool = AtomicBool::new(false);
    &LOADED
}

/// 任务文件路径覆盖（仅测试使用）。
#[cfg(test)]
fn path_override() -> &'static Mutex<Option<String>> {
    static P: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// 任务持久化文件路径（数据目录下 `private/system/tasks.json`）。
fn tasks_file() -> String {
    #[cfg(test)]
    if let Some(p) = path_override().lock().unwrap().clone() {
        return p;
    }
    let base = std::env::var("NEBULA_DATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "NebulaData".to_string());
    std::path::Path::new(&base)
        .join("private/system/tasks.json")
        .to_string_lossy()
        .to_string()
}

fn task_from_json(v: &serde_json::Value) -> ScheduledTask {
    let g = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    ScheduledTask {
        id: g("id"),
        name: g("name"),
        rule: g("rule"),
        dic: v
            .get("dic")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        trigger: g("trigger"),
        enable: v.get("enable").and_then(|x| x.as_bool()).unwrap_or(true),
        last_run: g("last_run"),
        next_run: g("next_run"),
        created: g("created"),
        once: v.get("once").and_then(|x| x.as_bool()).unwrap_or(false),
        run_at_start: v
            .get("run_at_start")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        async_exec: v.get("async").and_then(|x| x.as_bool()).unwrap_or(true),
    }
}

/// 读取任务文件（损坏 / 缺失时返回空表，不 panic）。
fn read_tasks_file(path: &str) -> Vec<ScheduledTask> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let arr = v
        .as_array()
        .cloned()
        .or_else(|| v.get("tasks").and_then(|t| t.as_array()).cloned());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .map(task_from_json)
        .filter(|t| !t.id.is_empty())
        .collect()
}

/// 写出任务文件。
fn write_tasks_file(path: &str, list: &[ScheduledTask]) -> Result<(), String> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let arr = serde_json::Value::Array(list.iter().map(|t| t.to_json()).collect());
    let text = serde_json::to_string_pretty(&arr).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// 从磁盘载入任务表（每进程仅载入一次）。
pub fn load_tasks() {
    if loaded_flag().swap(true, Ordering::SeqCst) {
        return;
    }
    let list = read_tasks_file(&tasks_file());
    *tasks_slot().lock().unwrap() = list;
}

/// 落盘任务表。
pub fn save_tasks() -> Result<(), String> {
    let list = tasks_slot().lock().unwrap().clone();
    write_tasks_file(&tasks_file(), &list)
}

/// 全部任务。
pub fn list_tasks() -> Vec<ScheduledTask> {
    load_tasks();
    tasks_slot().lock().unwrap().clone()
}

/// 新增任务（控制面板语义），返回任务 id。
pub fn add_task(name: &str, rule: &str, dic: &str, trigger: &str) -> Result<String, String> {
    add_task_full(name, rule, dic, trigger, false, false, true)
}

/// 新增任务，`interval` 为间隔写法，自动转换为触发规则。
pub fn add_task_scheduled(
    dic: &str,
    trigger: &str,
    interval: &str,
    once: bool,
    run_at_start: bool,
    async_exec: bool,
) -> Result<String, String> {
    let rule = rule_from_go_interval(interval)?;
    add_task_full("", &rule, dic, trigger, once, run_at_start, async_exec)
}

fn add_task_full(
    name: &str,
    rule: &str,
    dic: &str,
    trigger: &str,
    once: bool,
    run_at_start: bool,
    async_exec: bool,
) -> Result<String, String> {
    parse_rule(rule)?;
    let dic = dic.trim();
    if dic.is_empty() {
        return Err("定时任务：词库路径不能为空".to_string());
    }
    load_tasks();
    let now = chrono::Local::now();
    let trigger = if trigger.trim().is_empty() {
        crate::model::MAIN_TRIGGER.to_string()
    } else {
        trigger.trim().to_string()
    };
    // 启动触发一次的任务视为立即到期；否则按规则计算首次运行时刻。
    let next_run = if run_at_start {
        now.format(TS_FMT).to_string()
    } else {
        next_run_after(rule, now)
            .map(|d| d.format(TS_FMT).to_string())
            .unwrap_or_default()
    };
    let now_str = now.format(TS_FMT).to_string();
    let mut list = tasks_slot().lock().unwrap();
    let mut id = format!("t{}", now.timestamp_millis());
    let mut n = 0;
    while list.iter().any(|t| t.id == id) {
        n += 1;
        id = format!("t{}-{}", now.timestamp_millis(), n);
    }
    list.push(ScheduledTask {
        id: id.clone(),
        name: name.to_string(),
        rule: rule.to_string(),
        dic: dic.to_string(),
        trigger,
        enable: true,
        last_run: String::new(),
        next_run,
        created: now_str,
        once,
        run_at_start,
        async_exec,
    });
    drop(list);
    save_tasks()?;
    start_scheduler();
    Ok(id)
}

/// 删除任务。
pub fn remove_task(id: &str) -> Result<(), String> {
    load_tasks();
    let mut list = tasks_slot().lock().unwrap();
    let before = list.len();
    list.retain(|t| t.id != id);
    if list.len() == before {
        return Err(format!("定时任务：编号不存在 {}", id));
    }
    drop(list);
    save_tasks()
}

/// 启用/停用任务。
pub fn set_task_enabled(id: &str, on: bool) -> Result<(), String> {
    load_tasks();
    let mut list = tasks_slot().lock().unwrap();
    let Some(t) = list.iter_mut().find(|t| t.id == id) else {
        return Err(format!("任务不存在：{}", id));
    };
    t.enable = on;
    drop(list);
    save_tasks()
}

/// 执行任务一次：运行 `dic_run_file`，随后回填 `last_run` / `next_run`（一次性任务自动移除）。
/// 无论执行成功与否都会推进调度，避免失败任务被调度线程每分钟反复重试。
fn run_and_reschedule(id: &str) -> Result<String, String> {
    load_tasks();
    let task = tasks_slot()
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .cloned()
        .ok_or_else(|| format!("任务不存在：{}", id))?;
    let result = crate::runner::dic_run_file(&task.dic, &task.trigger);
    match &result {
        Ok(out) if !out.is_empty() => log_line(&format!("[定时任务] {} 输出：{}", id, out)),
        Ok(_) => log_line(&format!("[定时任务] {} 执行完成", id)),
        Err(e) => log_line(&format!("[定时任务] {} 执行失败：{}", id, e)),
    }
    let now = chrono::Local::now();
    {
        let mut list = tasks_slot().lock().unwrap();
        if task.once {
            list.retain(|t| t.id != id);
        } else if let Some(t) = list.iter_mut().find(|t| t.id == id) {
            t.last_run = now.format(TS_FMT).to_string();
            t.next_run = next_run_after(&t.rule, now)
                .map(|d| d.format(TS_FMT).to_string())
                .unwrap_or_default();
        }
    }
    let _ = save_tasks();
    result.map_err(|e| e.to_string())
}

/// 立即执行任务，返回输出。
pub fn run_task(id: &str) -> Result<String, String> {
    run_and_reschedule(id)
}

/// 定时任务调度线程：秒级轮询，到点执行（`interval:` / `time:` / `cron:` 全部生效）。
///
/// 幂等：进程内仅启动一次。由任务相关入口（任务函数注册、新增任务）触发。
pub fn start_scheduler() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        load_tasks();
        // 回填缺失的 next_run，使调度线程有明确的到期时刻。
        {
            let now = chrono::Local::now();
            let mut list = tasks_slot().lock().unwrap();
            for t in list.iter_mut() {
                if t.next_run.trim().is_empty() {
                    t.next_run = next_run_after(&t.rule, now)
                        .map(|d| d.format(TS_FMT).to_string())
                        .unwrap_or_default();
                }
            }
        }
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            scheduler_tick();
        });
    });
}

fn scheduler_tick() {
    let now = chrono::Local::now();
    let mut due: Vec<ScheduledTask> = Vec::new();
    {
        let list = tasks_slot().lock().unwrap();
        for t in list.iter() {
            if !t.enable || t.next_run.trim().is_empty() {
                continue;
            }
            let due_at = chrono::NaiveDateTime::parse_from_str(&t.next_run, TS_FMT).ok();
            if matches!(due_at, Some(d) if now.naive_local() >= d) {
                due.push(t.clone());
            }
        }
    }
    for t in due {
        if t.async_exec {
            std::thread::spawn(move || {
                let _ = run_and_reschedule(&t.id);
            });
        } else {
            let _ = run_and_reschedule(&t.id);
        }
    }
}

fn log_line(msg: &str) {
    println!("{}", msg);
}

#[cfg(test)]
fn reset_for_test(path: &str) {
    *path_override().lock().unwrap() = Some(path.to_string());
    *tasks_slot().lock().unwrap() = Vec::new();
    loaded_flag().store(false, Ordering::SeqCst);
}

// ===================== 控制面板在线连接 / 广播 =====================

/// 一个控制面板在线连接。
#[derive(Clone, Debug, Default)]
pub struct OnlineClient {
    pub id: String,
    pub ip: String,
    pub login_at: String,
}

impl OnlineClient {
    /// 转控制面板 JSON。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "id": self.id, "ip": self.ip, "login_at": self.login_at })
    }
}

/// 订阅者：`f(type, data)`，由控制面板插件注册（把消息推给自己的 WS 连接）。
pub type Subscriber = Arc<dyn Fn(&str, &serde_json::Value) + Send + Sync>;

fn bus_slot() -> &'static Mutex<(HashMap<String, OnlineClient>, Vec<(u64, Subscriber)>)> {
    static BUS: OnceLock<Mutex<(HashMap<String, OnlineClient>, Vec<(u64, Subscriber)>)>> =
        OnceLock::new();
    BUS.get_or_init(|| Mutex::new((HashMap::new(), Vec::new())))
}

/// 注册广播订阅者（控制面板插件在启动时调用一次）。
pub fn register_subscriber(f: Subscriber) {
    let _ = register_subscriber_with_id(f);
}

/// 注册广播订阅者并返回订阅 id（供动态插件取消订阅）。
pub fn register_subscriber_with_id(f: Subscriber) -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let id = SEQ.fetch_add(1, Ordering::SeqCst);
    bus_slot().lock().unwrap().1.push((id, f));
    id
}

/// 取消广播订阅（id 由 [`register_subscriber_with_id`] 返回）。
pub fn unregister_subscriber(id: u64) {
    bus_slot().lock().unwrap().1.retain(|(x, _)| *x != id);
}

/// 记录一个在线连接。
pub fn add_client(id: &str, ip: &str) {
    let mut g = bus_slot().lock().unwrap();
    g.0.insert(
        id.to_string(),
        OnlineClient {
            id: id.to_string(),
            ip: ip.to_string(),
            login_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        },
    );
}

/// 移除在线连接。
pub fn remove_client(id: &str) {
    bus_slot().lock().unwrap().0.remove(id);
}

/// 在线连接列表。
pub fn clients() -> Vec<OnlineClient> {
    bus_slot().lock().unwrap().0.values().cloned().collect()
}

/// 向所有在线控制面板广播一条消息。
pub fn broadcast(type_name: &str, data: &serde_json::Value) {
    let subs: Vec<Subscriber> = bus_slot()
        .lock()
        .unwrap()
        .1
        .iter()
        .map(|(_, f)| f.clone())
        .collect();
    for f in subs {
        f(type_name, data);
    }
}

// ===================== 事件订阅（游戏引擎式监听） =====================

/// 事件监听器：收到事件数据，返回可选结果。
///
/// 返回值用于「面板发事件、同步取回执行结果」的链路；纯通知型监听器返回 `None` 即可。
pub type EventListener = Arc<dyn Fn(&serde_json::Value) -> Option<serde_json::Value> + Send + Sync>;

fn event_listeners_slot() -> &'static Mutex<HashMap<String, EventListener>> {
    static L: OnceLock<Mutex<HashMap<String, EventListener>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 订阅事件（游戏引擎式的 `on`）：同名事件后注册者覆盖先注册者，便于库重载时刷新监听。
pub fn on(event: &str, listener: EventListener) {
    event_listeners_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(event.to_string(), listener);
}

/// 取消订阅。
pub fn off(event: &str) {
    event_listeners_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(event);
}

/// 是否存在监听器。
pub fn has_listener(event: &str) -> bool {
    event_listeners_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(event)
}

/// 发布事件（游戏引擎式的 `emit`）：同步调用监听器，返回其执行结果（无监听者返回空）。
///
/// 调用监听器前已释放注册表锁，监听器内部可安全地再次订阅 / 发布事件。
pub fn emit(event: &str, data: &serde_json::Value) -> Vec<serde_json::Value> {
    let listener = event_listeners_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(event)
        .cloned();
    match listener {
        Some(f) => f(data).into_iter().collect(),
        None => Vec::new(),
    }
}

/// 广播一条通知（登录事件、IP 黑名单变更、安装进度等）。
pub fn notify(kind: &str, detail: &str) {
    broadcast(
        "opui_notify",
        &serde_json::json!({ "kind": kind, "detail": detail, "time": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string() }),
    );
}

/// 广播登录事件。
pub fn broadcast_login_event(event_type: &str, detail: &str, ip: &str) {
    broadcast(
        "login_event",
        &serde_json::json!({ "type": event_type, "detail": detail, "ip": ip, "time": chrono::Local::now().format("%m-%d %H:%M:%S").to_string() }),
    );
}

// ===================== 机器人运行期注册表 =====================

/// 机器人运行期状态。
#[derive(Clone, Debug, Default)]
pub struct BotStatus {
    pub platform: String,
    pub account: String,
    pub running: bool,
    pub online: bool,
    pub nickname: String,
    pub avatar: String,
    pub last_error: String,
}

impl BotStatus {
    /// 转控制面板 JSON。
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "platform": self.platform,
            "account": self.account,
            "running": self.running,
            "online": self.online,
            "nickname": self.nickname,
            "avatar": self.avatar,
            "last_error": self.last_error,
        })
    }
}

/// 重载回调（面板保存配置后调用）。
pub type ReloadFn = Arc<dyn Fn(&serde_json::Value) -> Result<(), String> + Send + Sync>;
/// 停止/移除回调。
pub type StopFn = Arc<dyn Fn() + Send + Sync>;
/// 沙箱运行回调。
pub type SandboxFn =
    Arc<dyn Fn(&serde_json::Value) -> Result<serde_json::Value, String> + Send + Sync>;

struct BotEntry {
    status: BotStatus,
    reload: ReloadFn,
    stop: StopFn,
    sandbox: Option<SandboxFn>,
}

fn bots_slot() -> &'static Mutex<HashMap<String, BotEntry>> {
    static BOTS: OnceLock<Mutex<HashMap<String, BotEntry>>> = OnceLock::new();
    BOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bot_key(platform: &str, account: &str) -> String {
    format!("{}|{}", platform, account)
}

/// 注册一个机器人（插件启动时调用）。
pub fn register_bot(
    platform: &str,
    account: &str,
    running: bool,
    reload: ReloadFn,
    stop: StopFn,
    sandbox: Option<SandboxFn>,
) {
    let mut g = bots_slot().lock().unwrap();
    let entry = g
        .entry(bot_key(platform, account))
        .or_insert_with(|| BotEntry {
            status: BotStatus {
                platform: platform.to_string(),
                account: account.to_string(),
                ..Default::default()
            },
            reload: reload.clone(),
            stop: stop.clone(),
            sandbox: None,
        });
    entry.status.running = running;
    entry.reload = reload;
    entry.stop = stop;
    if sandbox.is_some() {
        entry.sandbox = sandbox;
    }
}

/// 更新机器人状态（连接/昵称/头像/错误）。
pub fn set_bot_status(
    platform: &str,
    account: &str,
    online: bool,
    nickname: &str,
    avatar: &str,
    last_error: &str,
) {
    let mut g = bots_slot().lock().unwrap();
    if let Some(e) = g.get_mut(&bot_key(platform, account)) {
        e.status.online = online;
        if !nickname.is_empty() {
            e.status.nickname = nickname.to_string();
        }
        if !avatar.is_empty() {
            e.status.avatar = avatar.to_string();
        }
        if !last_error.is_empty() {
            e.status.last_error = last_error.to_string();
        }
    }
}

/// 全部机器人状态。
pub fn bot_statuses() -> Vec<BotStatus> {
    bots_slot()
        .lock()
        .unwrap()
        .values()
        .map(|e| e.status.clone())
        .collect()
}

/// 重载某平台机器人的配置（传 `config` 为该平台配置节；空对象表示重读文件）。
pub fn reload_bot(platform: &str, config: &serde_json::Value) -> Result<(), String> {
    let g = bots_slot().lock().unwrap();
    let mut hit = false;
    for e in g.values() {
        if e.status.platform == platform {
            (e.reload)(config)?;
            hit = true;
        }
    }
    if hit {
        Ok(())
    } else {
        Err(format!("未找到运行中的机器人：{}", platform))
    }
}

/// 从运行中移除某机器人。
pub fn remove_bot(platform: &str, account: &str) -> Result<(), String> {
    let mut g = bots_slot().lock().unwrap();
    let key = if account.is_empty() {
        None
    } else {
        Some(bot_key(platform, account))
    };
    let mut removed = Vec::new();
    match key {
        Some(k) => {
            if let Some(e) = g.remove(&k) {
                removed.push(e);
            }
        }
        None => {
            let keys: Vec<String> = g
                .keys()
                .filter(|k| k.starts_with(&format!("{}|", platform)))
                .cloned()
                .collect();
            for k in keys {
                if let Some(e) = g.remove(&k) {
                    removed.push(e);
                }
            }
        }
    }
    drop(g);
    if removed.is_empty() {
        return Err(format!("未找到运行中的机器人：{} {}", platform, account));
    }
    for e in removed {
        (e.stop)();
    }
    Ok(())
}

/// 运行机器人沙箱（面板调试用）。
pub fn bot_sandbox(
    platform: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let g = bots_slot().lock().unwrap();
    for e in g.values() {
        if e.status.platform == platform {
            if let Some(f) = &e.sandbox {
                return f(payload);
            }
        }
    }
    Err(format!("{} 未提供沙箱运行能力", platform))
}

/// 设置机器人调试开关。
pub fn set_bot_debug(platform: &str, on: bool) {
    broadcast(
        "bot_debug",
        &serde_json::json!({ "platform": platform, "debug": on }),
    );
}

/// 供内置函数使用：按平台取状态（不存在返回 None）。
pub fn bot_status(platform: &str, account: &str) -> Option<BotStatus> {
    bots_slot()
        .lock()
        .unwrap()
        .get(&bot_key(platform, account))
        .map(|e| e.status.clone())
}

/// 便于插件读取 KV 形式的全局变量（与内置函数共享）。
pub fn set_var(key: &str, v: Value) {
    crate::value::set_thread_var_raw(key, v);
}

// ===================== 机器人外部词库 =====================

/// 外部词库映射：`file_path`（机器人账号词库根）→ `[(virtual, real)]`。
/// `virtual` 为执行路径（位于账号布局内，决定私有目录 / 数据库 / 文件边界等上下文），
/// `real` 为内容所在的真实绝对路径（位于账号目录之外，如平台公共目录）。
fn extra_dics_slot() -> &'static Mutex<HashMap<String, Vec<(String, String)>>> {
    static E: OnceLock<Mutex<HashMap<String, Vec<(String, String)>>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 为某机器人设置外部词库（按 `file_path` 标识，覆盖旧值；传空即清除）。
///
/// 商城 / 云词库等由宿主下发，执行不落盘到账号目录。
pub fn set_extra_dics(file_path: &str, dics: Vec<(String, String)>) {
    if file_path.is_empty() {
        return;
    }
    let filtered: Vec<(String, String)> = dics
        .into_iter()
        .filter(|(v, r)| !v.is_empty() && !r.is_empty())
        .collect();
    let mut g = extra_dics_slot().lock().unwrap();
    if filtered.is_empty() {
        g.remove(file_path);
    } else {
        g.insert(file_path.to_string(), filtered);
    }
}

/// 某机器人当前的外部词库 `(virtual, real)`。
pub fn extra_dics(file_path: &str) -> Vec<(String, String)> {
    if file_path.is_empty() {
        return Vec::new();
    }
    extra_dics_slot()
        .lock()
        .unwrap()
        .get(file_path)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// 串行化会改动全局任务表的测试。
    static LOCK: Mutex<()> = Mutex::new(());

    fn temp_file(tag: &str) -> String {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nebula_tasks_{}_{}_{}", tag, std::process::id(), n));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("tasks.json").to_string_lossy().to_string()
    }

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> chrono::DateTime<chrono::Local> {
        chrono::Local.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    // ---------- 触发规则解析 ----------

    #[test]
    fn parse_rule_accepts_and_rejects() {
        assert!(parse_rule("cron:*/5 0-23 1,15 * 1-5").is_ok());
        assert!(parse_rule("cron:0 0 1-10/2 * *").is_ok());
        assert!(parse_rule("cron:0 0 * *").is_err(), "4 字段应报错");
        assert!(parse_rule("cron:0 0 * * 7").is_err(), "周字段越界应报错");
        assert!(parse_rule("cron:60 0 * * *").is_err(), "分字段越界应报错");
        assert!(parse_rule("cron:*/0 0 * * *").is_err(), "步长 0 应报错");
        assert!(parse_rule("interval:30").is_ok());
        assert!(parse_rule("interval:0").is_err());
        assert!(parse_rule("interval:-1").is_err());
        assert!(parse_rule("time:08:30").is_ok());
        assert!(parse_rule("time:24:00").is_err());
        assert!(parse_rule("time:8").is_err());
        assert!(parse_rule("不存在的规则").is_err());
    }

    // ---------- next_run 计算 ----------

    #[test]
    fn cron_next_run() {
        // 每天 08:30：当天未到则当天，已过则次日
        assert_eq!(
            next_run_after("cron:30 8 * * *", at(2026, 1, 1, 8, 0))
                .unwrap()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2026-01-01 08:30:00"
        );
        assert_eq!(
            next_run_after("cron:30 8 * * *", at(2026, 1, 1, 8, 45))
                .unwrap()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2026-01-02 08:30:00"
        );
        // */15：下一分钟落到 15 的倍数
        let n = next_run_after("cron:*/15 * * * *", at(2026, 1, 1, 0, 1)).unwrap();
        assert_eq!(n.format("%M").to_string(), "15");
        // 指定星期（2026-01-01 是周四 = 4）
        let n = next_run_after("cron:0 12 * * 4", at(2026, 1, 1, 0, 0)).unwrap();
        assert_eq!(n.format("%Y-%m-%d").to_string(), "2026-01-01");
    }

    #[test]
    fn time_and_interval_next_run() {
        assert_eq!(
            next_run_after("time:08:30", at(2026, 1, 1, 6, 0))
                .unwrap()
                .format("%H:%M")
                .to_string(),
            "08:30"
        );
        assert_eq!(
            next_run_after("time:08:30", at(2026, 1, 1, 9, 0))
                .unwrap()
                .format("%Y-%m-%d")
                .to_string(),
            "2026-01-02"
        );
        let base = at(2026, 1, 1, 0, 0);
        let n = next_run_after("interval:5", base).unwrap();
        assert_eq!((n - base).num_seconds(), 5);
        assert_eq!(rule_from_go_interval("5000").unwrap(), "interval:5");
        assert_eq!(rule_from_go_interval("m").unwrap(), "interval:60");
        assert_eq!(rule_from_go_interval("整点").unwrap(), "cron:0 * * * *");
        assert!(rule_from_go_interval("xx").is_err());
    }

    // ---------- 任务增删改查 + 持久化往返 ----------

    #[test]
    fn task_crud_and_persistence_roundtrip() {
        let _g = LOCK.lock().unwrap();
        let path = temp_file("crud");
        reset_for_test(&path);

        let id = add_task_scheduled("private/a.n", "main", "h", false, false, true).unwrap();
        let list = list_tasks();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].rule, "interval:3600");
        assert!(!list[0].next_run.is_empty(), "next_run 应回填");
        assert_eq!(list[0].dic, "private/a.n");

        // 词库路径不能为空
        assert!(add_task_scheduled("", "main", "10", false, false, true).is_err());
        // 非法规则
        assert!(add_task("x", "bad-rule", "d.n", "main").is_err());

        // 启停
        set_task_enabled(&id, false).unwrap();
        assert!(!list_tasks()[0].enable);

        // 删除
        remove_task(&id).unwrap();
        assert!(list_tasks().is_empty());
        assert!(remove_task(&id).is_err(), "重复删除应报错");

        // 持久化往返（含 next_run / once / async）
        let mut t = ScheduledTask {
            id: "x1".to_string(),
            name: "n".to_string(),
            rule: "cron:0 * * * *".to_string(),
            dic: "d.n".to_string(),
            trigger: "main".to_string(),
            enable: true,
            once: true,
            run_at_start: false,
            async_exec: false,
            ..Default::default()
        };
        t.next_run = "2026-01-01 00:00:00".to_string();
        write_tasks_file(&path, &[t]).unwrap();
        let back = read_tasks_file(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].rule, "cron:0 * * * *");
        assert!(back[0].once);
        assert!(!back[0].async_exec);
        assert_eq!(back[0].next_run, "2026-01-01 00:00:00");

        // 损坏文件不 panic，返回空表
        std::fs::write(&path, "{ not json").unwrap();
        assert!(read_tasks_file(&path).is_empty());
        assert!(read_tasks_file(&path.replace("tasks.json", "missing.json")).is_empty());
    }

    /// 执行任务：写到临时词库的文件被真实运行，输出写入 `last_run` 并推进 `next_run`。
    #[test]
    fn run_task_executes_dic() {
        let _g = LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("nebula_tasks_run_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dic = dir.join("t.n");
        std::fs::write(&dic, "\n[f]main\n你好\n").unwrap();
        let path = temp_file("run");
        reset_for_test(&path);

        let dic_arg = dic.to_string_lossy().replace('\\', "/");
        let id = add_task_scheduled(&dic_arg, "main", "h", false, false, true).unwrap();
        let out = run_task(&id).unwrap();
        assert_eq!(out, "你好");
        let t = &list_tasks()[0];
        assert!(!t.last_run.is_empty());
        // 一次性的执行后自动移除
        let id2 = add_task_scheduled(&dic_arg, "main", "h", true, false, false).unwrap();
        let _ = run_task(&id2).unwrap();
        assert!(list_tasks().iter().all(|t| t.id != id2));
    }

    // ---------- 广播 / 注册表空态不 panic ----------

    #[test]
    fn bus_empty_state_is_safe() {
        broadcast("no_subscribers", &serde_json::json!({ "x": 0 }));
        notify("kind", "detail");
        broadcast_login_event("login", "detail", "127.0.0.1");
        let _ = clients();
        let _ = bot_statuses();
        assert!(bot_status("none", "none").is_none());
    }

    // ---------- 机器人外部词库 ----------

    #[test]
    fn extra_dics_set_get_clear() {
        // 设置 → 读取（空项被过滤）
        set_extra_dics(
            "/acct/extra_a",
            vec![
                ("a/b.n".to_string(), "C:/real/b.n".to_string()),
                ("".to_string(), "C:/real/skip".to_string()),
            ],
        );
        assert_eq!(
            extra_dics("/acct/extra_a"),
            vec![("a/b.n".to_string(), "C:/real/b.n".to_string())]
        );
        // 传空即清除
        set_extra_dics("/acct/extra_a", vec![]);
        assert!(extra_dics("/acct/extra_a").is_empty());
        // 全为非法项同样视为清除
        set_extra_dics("/acct/extra_b", vec![("v".to_string(), "r".to_string())]);
        set_extra_dics("/acct/extra_b", vec![("".to_string(), "r".to_string())]);
        assert!(extra_dics("/acct/extra_b").is_empty());
        // 空 key 忽略
        set_extra_dics("", vec![("v".to_string(), "r".to_string())]);
        assert!(extra_dics("").is_empty());
    }
}
