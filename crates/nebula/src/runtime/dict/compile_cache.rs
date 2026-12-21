//! 词库编译缓存的内存分层。
//!
//! 内存层默认关闭，由启动词库通过全局变量 `DIC_CACHE_MEM` 开启；关闭时
//! 命中/写入都不驻留产物，显式开启磁盘缓存的话编译结果直接落盘。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::runtime::core::model::{BuildDic, BuildValue};
use crate::host::settings;

/// 编译缓存内存层配置（默认值来自 [`settings`]）。
#[derive(Debug, Clone)]
pub struct DicCacheConfig {
    /// 临时层条目空闲存活时间；超时即淘汰。
    pub ttl: Duration,
    /// 临时层条目上限。
    pub mem_max_entries: usize,
    /// 临时层估算字节上限。
    pub mem_max_bytes: usize,
    /// 常驻层条目上限。
    pub resident_max_entries: usize,
    /// 常驻层估算字节上限。
    pub resident_max_bytes: usize,
    /// 临时层在存活窗口内命中多少次后提升到常驻层。
    pub promote_hits: u32,
    /// 常驻层命中多少次后写入磁盘缓存。
    pub persist_hits: u32,
    /// 依赖文件签名的复核间隔；命中期间不做重复文件 IO。
    pub dep_check: Duration,
}

impl Default for DicCacheConfig {
    fn default() -> Self {
        Self {
            ttl: Duration::from_secs(settings::DIC_CACHE_MEM_TTL_SECS),
            mem_max_entries: settings::DIC_CACHE_MEM_MAX_ENTRIES,
            mem_max_bytes: settings::DIC_CACHE_MEM_MAX_BYTES,
            resident_max_entries: settings::DIC_CACHE_RESIDENT_MAX_ENTRIES,
            resident_max_bytes: settings::DIC_CACHE_RESIDENT_MAX_BYTES,
            promote_hits: settings::DIC_CACHE_PROMOTE_HITS,
            persist_hits: settings::DIC_CACHE_PERSIST_HITS,
            dep_check: Duration::from_secs(settings::DIC_CACHE_DEP_CHECK_SECS),
        }
    }
}

/// 内存层运行统计（用于观测与测试）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DicCacheStats {
    pub transient_entries: usize,
    pub transient_bytes: usize,
    pub resident_entries: usize,
    pub resident_bytes: usize,
    /// 内存命中次数（临时层 + 常驻层）。
    pub memory_hits: u64,
    /// 内存未命中后从磁盘命中的次数。
    pub disk_hits: u64,
    /// 内存未命中次数（含随后从磁盘命中的情况）。
    pub misses: u64,
    /// 常驻层写入磁盘的次数。
    pub persisted: u64,
}

impl DicCacheStats {
    /// 当前内存层的条目总数。
    pub fn entries(&self) -> usize {
        self.transient_entries + self.resident_entries
    }

    /// 当前内存层的估算字节总数。
    pub fn bytes(&self) -> usize {
        self.transient_bytes + self.resident_bytes
    }
}

/// 依赖文件的轻量签名：长度 + 修改时间。
type DepSig = Option<(u64, Option<SystemTime>)>;

/// 单调时间点，单位秒。
///
/// wasm32-unknown-unknown 没有时钟：`Instant::now()` / `SystemTime::now()` 调用即 panic
/// （std 的 "time not implemented on this platform"）。缓存只需要「过了多久」，
/// 所以统一抽象成秒级浮点：桌面端以首次取值为基准保持单调，wasm 端取 JS 的 `Date.now()`
/// （系统时间被调整时可能不单调，对 TTL 这种粗粒度判断足够）。
#[derive(Clone, Copy, PartialEq, PartialOrd)]
struct Ticks(f64);

impl Ticks {
    fn now() -> Self {
        Ticks(crate::base::util::monotonic_secs())
    }

    /// 距 `earlier` 过去了多少秒；时钟回拨时返回 0。
    fn secs_since(self, earlier: Ticks) -> f64 {
        (self.0 - earlier.0).max(0.0)
    }
}

// `Ticks::now()` 只产出有限值，`Eq` / `Ord` 是安全的；NaN 兜底成相等。
impl Eq for Ticks {}

impl Ord for Ticks {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.partial_cmp(&other.0).unwrap_or(std::cmp::Ordering::Equal)
    }
}

struct Entry {
    /// 归一化词库路径（磁盘缓存与落盘都使用它）。
    path: String,
    /// 依赖文件签名；命中时用于发现依赖变更。
    deps_sig: Vec<(String, DepSig)>,
    /// 上次复核依赖签名的时间；命中期间按配置间隔节流。
    deps_checked: Ticks,
    /// 依赖内容哈希；落盘时写入磁盘缓存的 `deps`。
    deps_hash: HashMap<String, String>,
    /// 落盘目录（插入时确定，避免每次命中重复计算）。
    cache_dir: String,
    data: Arc<BuildValue>,
    /// 估算内存占用字节数。
    size: usize,
    /// 是否已提升到常驻层。
    resident: bool,
    /// 当前 TTL 窗口内的命中次数。
    hits: u32,
    /// 当前 TTL 窗口起点。
    window_start: Ticks,
    last_used: Ticks,
    /// 提升到常驻层后的命中次数。
    resident_hits: u32,
    /// 是否已经写入磁盘缓存。
    persisted: bool,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    memory_hits: u64,
    disk_hits: u64,
    misses: u64,
    persisted: u64,
}

fn config() -> &'static Mutex<DicCacheConfig> {
    static C: OnceLock<Mutex<DicCacheConfig>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(DicCacheConfig::default()))
}

fn inner() -> &'static Mutex<Inner> {
    static C: OnceLock<Mutex<Inner>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Inner::default()))
}

/// 读取当前配置。
pub fn get_config() -> DicCacheConfig {
    config().lock().unwrap().clone()
}

/// 更新配置并按新上限立即回收。
pub fn set_config(cfg: DicCacheConfig) {
    *config().lock().unwrap() = cfg.clone();
    enforce_caps(&cfg);
}

/// 清空内存层与统计。
pub fn clear() {
    *inner().lock().unwrap() = Inner::default();
}

/// 读取运行统计。
pub fn stats() -> DicCacheStats {
    let g = inner().lock().unwrap();
    let mut s = DicCacheStats {
        memory_hits: g.memory_hits,
        disk_hits: g.disk_hits,
        misses: g.misses,
        persisted: g.persisted,
        ..Default::default()
    };
    for e in g.entries.values() {
        if e.resident {
            s.resident_entries += 1;
            s.resident_bytes += e.size;
        } else {
            s.transient_entries += 1;
            s.transient_bytes += e.size;
        }
    }
    s
}

/// 记录一次内存未命中后的磁盘命中。
pub fn record_disk_hit() {
    inner().lock().unwrap().disk_hits += 1;
}

/// 待落盘的编译产物。
struct PersistJob {
    cache_dir: String,
    path: String,
    data: Arc<BuildValue>,
    deps: HashMap<String, String>,
}

/// 已入队但尚未写完的落盘任务数，供 [`flush_persist`] 等待。
static PERSIST_PENDING: AtomicUsize = AtomicUsize::new(0);

/// 后台落盘线程的发送端；线程不可用时返回 None。
#[cfg(not(target_arch = "wasm32"))]
fn persist_sender() -> Option<&'static std::sync::mpsc::Sender<PersistJob>> {
    static TX: OnceLock<Option<std::sync::mpsc::Sender<PersistJob>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<PersistJob>();
        let spawned = std::thread::Builder::new()
            .name("nebula-dic-cache".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    crate::runtime::dict::imports::save_dic_cache(&job.cache_dir, &job.path, &job.data, &job.deps);
                    finish_persist();
                }
            });
        match spawned {
            Ok(_) => Some(tx),
            Err(_) => None,
        }
    })
    .as_ref()
}

#[cfg(target_arch = "wasm32")]
fn persist_sender() -> Option<&'static std::sync::mpsc::Sender<PersistJob>> {
    None
}

/// 序列化与磁盘写入放到后台线程，避免阻塞正在执行词库的线程。
fn enqueue_persist(job: PersistJob) {
    PERSIST_PENDING.fetch_add(1, Ordering::Release);
    let mut fallback = Some(job);
    if let Some(tx) = persist_sender() {
        match tx.send(fallback.take().unwrap()) {
            Ok(()) => return,
            Err(err) => fallback = Some(err.0),
        }
    }
    let job = fallback.unwrap();
    crate::runtime::dict::imports::save_dic_cache(&job.cache_dir, &job.path, &job.data, &job.deps);
    finish_persist();
}

fn finish_persist() {
    inner().lock().unwrap().persisted += 1;
    PERSIST_PENDING.fetch_sub(1, Ordering::Release);
}

/// 等待后台落盘队列清空（测试与宿主退出前使用）。
#[cfg(not(target_arch = "wasm32"))]
pub fn flush_persist() {
    let deadline = Ticks::now().0 + 10.0;
    while PERSIST_PENDING.load(Ordering::Acquire) > 0 && Ticks::now().0 < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// wasm 单线程、没有后台落盘队列，无需（也无法）等待。
#[cfg(target_arch = "wasm32")]
pub fn flush_persist() {}

/// 缓存格式版本：内部行表示（如匹配块标记）变更时递增，旧缓存自动失效。
/// 只按内容指纹做键时，引擎升级后仍会命中改动前写下的字节码，容易出现新旧表示混用。
const CACHE_FORMAT: &str = "3";

/// 内存键：格式版本 + 归一化路径 + 主词库内容指纹（内容变化时自然换键）。
fn cache_key(path: &str, main_hash: &str) -> String {
    let mut k = String::with_capacity(CACHE_FORMAT.len() + path.len() + main_hash.len() + 2);
    k.push_str(CACHE_FORMAT);
    k.push('\u{1}');
    k.push_str(path);
    k.push('\u{1}');
    k.push_str(main_hash);
    k
}

fn dep_sig(path: &str) -> DepSig {
    // 依赖键可能是虚拟路径（private/... / pkg/...），与读取时使用同一套解析。
    let abs = crate::runtime::dict::imports::abs_path_of(path);
    std::fs::metadata(abs)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

fn deps_unchanged(sigs: &[(String, DepSig)]) -> bool {
    sigs.iter().all(|(p, sig)| dep_sig(p) == *sig)
}

/// 内存层是否启用：全局变量 `DIC_CACHE_MEM`，默认关闭。
pub fn memory_enabled() -> bool {
    crate::host::settings::dic_cache_mem_enabled()
}

/// 查询编译产物：临时层过期或依赖变化时会直接淘汰后按未命中处理。
pub fn lookup(path: &str, main_hash: &str) -> Option<Arc<BuildValue>> {
    if !memory_enabled() {
        return None;
    }
    let cfg = get_config();
    let key = cache_key(path, main_hash);
    let now = Ticks::now();
    let mut persist = None;

    let data = {
        let mut g = inner().lock().unwrap();
        let stale = g
            .entries
            .get(&key)
            .map(|e| {
                if !e.resident && now.secs_since(e.last_used) > cfg.ttl.as_secs_f64() {
                    return true;
                }
                // 依赖复核按间隔节流：绝大多数命中不产生文件 IO。
                now.secs_since(e.deps_checked) >= cfg.dep_check.as_secs_f64() && !deps_unchanged(&e.deps_sig)
            })
            .unwrap_or(false);
        if stale {
            g.entries.remove(&key);
        }
        let Some(e) = g.entries.get_mut(&key) else {
            g.misses += 1;
            return None;
        };
        if now.secs_since(e.deps_checked) >= cfg.dep_check.as_secs_f64() {
            e.deps_checked = now;
        }

        e.last_used = now;
        if now.secs_since(e.window_start) > cfg.ttl.as_secs_f64() {
            e.window_start = now;
            e.hits = 0;
        }
        e.hits = e.hits.saturating_add(1);
        if !e.resident && e.hits >= cfg.promote_hits {
            e.resident = true;
            e.resident_hits = 0;
        } else if e.resident {
            e.resident_hits = e.resident_hits.saturating_add(1);
        }
        // 磁盘落盘受宿主开关控制：关闭时内存层仍然复用，只是不再写 private/.dic_cache。
        if e.resident
            && !e.persisted
            && e.resident_hits >= cfg.persist_hits
            && crate::runtime::dict::runner::disk_cache_enabled()
        {
            e.persisted = true;
            persist = Some((
                e.path.clone(),
                e.cache_dir.clone(),
                e.data.clone(),
                e.deps_hash.clone(),
            ));
        }
        let data = e.data.clone();
        g.memory_hits += 1;
        data
    };

    if let Some((p, dir, d, deps)) = persist {
        enqueue_persist(PersistJob {
            cache_dir: dir,
            path: p,
            data: d,
            deps,
        });
    }
    Some(data)
}

/// 按主词库路径与内容指纹淘汰单个缓存条目（引入失败的结果不保留，补装库后要重新诊断）。
pub fn remove(path: &str, main_hash: &str) {
    inner().lock().unwrap().entries.remove(&cache_key(path, main_hash));
}

/// 淘汰归属某个库的全部内存编译缓存条目（运行期回收库时释放常驻的 `Arc<BuildValue>`）。
/// 返回被淘汰的条目数。
pub fn evict_library(name: &str) -> usize {
    let name = name.trim();
    if name.is_empty() {
        return 0;
    }
    let mut g = inner().lock().unwrap();
    let before = g.entries.len();
    g.entries.retain(|_, e| {
        crate::runtime::dict::runner::lib_name_of_path(&e.path).as_deref() != Some(name)
    });
    before - g.entries.len()
}

/// 写入内存层（新编译产物 `persisted=false`，磁盘命中产物 `persisted=true`）。
pub fn insert(
    path: &str,
    main_hash: &str,
    cache_dir: &str,
    data: Arc<BuildValue>,
    persisted: bool,
) {
    if !memory_enabled() {
        // 内存层关闭时不驻留产物；磁盘缓存显式开启时直接落盘，
        // 否则磁盘层永远等不到常驻层热度，写路径会完全失效。
        if !persisted && crate::runtime::dict::runner::disk_cache_enabled() {
            enqueue_persist(PersistJob {
                cache_dir: cache_dir.to_string(),
                path: path.to_string(),
                data: data.clone(),
                deps: data.deps.clone(),
            });
        }
        return;
    }
    let cfg = get_config();
    let now = Ticks::now();
    let size = estimate_size(&data);
    let deps_sig = data.deps.keys().map(|p| (p.clone(), dep_sig(p))).collect();
    let key = cache_key(path, main_hash);
    let entry = Entry {
        path: path.to_string(),
        deps_sig,
        deps_checked: now,
        deps_hash: data.deps.clone(),
        cache_dir: cache_dir.to_string(),
        data,
        size,
        resident: false,
        hits: 0,
        window_start: now,
        last_used: now,
        resident_hits: 0,
        persisted,
    };
    {
        let mut g = inner().lock().unwrap();
        // 同一路径的旧内容版本直接淘汰，避免常驻层长期保留历史版本。
        g.entries.retain(|k, e| k == &key || e.path != path);
        g.entries.insert(key, entry);
    }
    enforce_caps(&cfg);
}

/// 按配置回收过期条目并执行 LRU 淘汰。
fn enforce_caps(cfg: &DicCacheConfig) {
    let now = Ticks::now();
    let mut g = inner().lock().unwrap();
    let expired: Vec<String> = g
        .entries
        .iter()
        .filter(|(_, e)| !e.resident && now.secs_since(e.last_used) > cfg.ttl.as_secs_f64())
        .map(|(k, _)| k.clone())
        .collect();
    for k in expired {
        g.entries.remove(&k);
    }
    evict_lru(&mut g, cfg, false);
    evict_lru(&mut g, cfg, true);
}

fn evict_lru(g: &mut Inner, cfg: &DicCacheConfig, resident: bool) {
    loop {
        let (count, bytes) = tier_usage(g, resident);
        let (max_entries, max_bytes) = if resident {
            (cfg.resident_max_entries, cfg.resident_max_bytes)
        } else {
            (cfg.mem_max_entries, cfg.mem_max_bytes)
        };
        if count <= max_entries && bytes <= max_bytes {
            return;
        }
        let victim = g
            .entries
            .iter()
            .filter(|(_, e)| e.resident == resident)
            .min_by_key(|(_, e)| e.last_used)
            .map(|(k, _)| k.clone());
        let Some(victim) = victim else {
            return;
        };
        g.entries.remove(&victim);
    }
}

fn tier_usage(g: &Inner, resident: bool) -> (usize, usize) {
    let mut count = 0;
    let mut bytes = 0;
    for e in g.entries.values() {
        if e.resident == resident {
            count += 1;
            bytes += e.size;
        }
    }
    (count, bytes)
}

/// 估算编译产物驻留内存的字节数（正文与行号占大头，结构与容器只计固定开销）。
fn estimate_size(v: &BuildValue) -> usize {
    let mut n = std::mem::size_of::<BuildValue>();
    for d in &v.dic {
        n += dic_size(d);
    }
    for (k, list) in &v.dic_funcs {
        n += k.len() + list.len() * std::mem::size_of::<Arc<BuildDic>>();
    }
    for k in v.class.keys() {
        n += k.len() + std::mem::size_of::<Arc<crate::runtime::core::model::DicClass>>();
    }
    for (k, d) in &v.enums {
        n += k.len() + d.name.len() + d.variants.len() * 32;
    }
    for k in v.resources.keys() {
        n += k.len();
    }
    for k in v.deps.keys() {
        n += k.len() + 64;
    }
    n += v.dir.len();
    n
}

fn dic_size(d: &BuildDic) -> usize {
    let mut n = std::mem::size_of::<BuildDic>() + d.trigger.len() + d.param_rule.len();
    n += d.desc.len();
    n += d
        .text
        .iter()
        .map(|s| s.len() + std::mem::size_of::<String>())
        .sum::<usize>();
    n += d.line_nums.len() * std::mem::size_of::<i64>();
    if let Some(o) = &d.owner {
        n += o.len();
    }
    if let Some(s) = &d.source_lib {
        n += s.len();
    }
    n + d.source_path.len()
}
