use super::*;

/// 取词条字节码（带最近一次调用缓存）。
pub(crate) fn compiled_instrs_cached(
    entry: &Arc<crate::runtime::core::model::BuildDic>,
    env: Arc<crate::lang::lower::FoldEnv>,
) -> Arc<CallInstrs> {
    let cached = LAST_INSTRS.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(k, _)| Arc::ptr_eq(k, entry))
            .map(|(_, v)| v.clone())
    });
    match cached {
        Some(v) => v,
        None => {
            let instrs = entry.compiled_instrs(env);
            let v = Arc::new(CallInstrs {
                skip_line: !crate::runtime::exec::vm::uses_line_var(&instrs),
                instrs,
            });
            LAST_INSTRS.with(|c| *c.borrow_mut() = Some((entry.clone(), v.clone())));
            v
        }
    }
}

/// 当前变量表里的词库路径是否可能属于库目录（不做字符串克隆）。
pub(crate) fn path_maybe_lib(v: &Val) -> bool {
    v.str_contains_any_id(path_id(), &["/pkg/", "pkg/", "\\pkg\\"])
}

pub(super) static DISK_CACHE_OVERRIDE: AtomicI8 = AtomicI8::new(0);

/// 注入磁盘编译缓存开关。内存编译缓存默认关闭，由全局变量 `DIC_CACHE_MEM` 开启；
/// 这里只控制编译产物是否读写 `private/.dic_cache`。
pub fn set_disk_cache(enabled: Option<bool>) {
    DISK_CACHE_OVERRIDE.store(
        match enabled {
            Some(true) => 1,
            Some(false) => -1,
            None => 0,
        },
        Ordering::Relaxed,
    );
}

/// 当前是否启用磁盘编译缓存（默认关闭，由宿主显式开启）。
pub fn disk_cache_enabled() -> bool {
    DISK_CACHE_OVERRIDE.load(Ordering::Relaxed) == 1
}

/// 初始化编译缓存：关闭磁盘缓存时清掉上次留下的缓存文件，内存层按 `DIC_CACHE_MEM` 重新积累。
pub fn init_dic_cache() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if !disk_cache_enabled() {
            crate::runtime::dict::imports::clear_dic_cache(&crate::runtime::dict::imports::dic_cache_dir());
        }
    });
}

/// 同一词库主键的并发编译单飞状态。
#[derive(Default)]
struct InFlight {
    done: Mutex<bool>,
    cv: Condvar,
}

fn in_flight() -> &'static Mutex<HashMap<String, Arc<InFlight>>> {
    static M: OnceLock<Mutex<HashMap<String, Arc<InFlight>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

struct InFlightGuard {
    key: String,
    entry: Arc<InFlight>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        {
            let mut done = self.entry.done.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
        }
        self.entry.cv.notify_all();
        let mut g = in_flight().lock().unwrap_or_else(|e| e.into_inner());
        if g.get(&self.key)
            .is_some_and(|e| Arc::ptr_eq(e, &self.entry))
        {
            g.remove(&self.key);
        }
    }
}

/// 尝试成为主编译者；若已有其他线程在编译同一键，等待其完成后返回 None。
fn begin_in_flight(key: &str) -> Option<InFlightGuard> {
    let existing = {
        let mut g = in_flight().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = g.get(key) {
            Some(e.clone())
        } else {
            let e = Arc::new(InFlight::default());
            g.insert(key.to_string(), e.clone());
            return Some(InFlightGuard {
                key: key.to_string(),
                entry: e,
            });
        }
    };
    if let Some(e) = existing {
        crate::runtime::dict::compile_cache::record_single_flight_wait();
        let mut done = e.done.lock().unwrap_or_else(|err| err.into_inner());
        while !*done {
            done = e.cv.wait(done).unwrap_or_else(|err| err.into_inner());
        }
    }
    None
}

/// 编译词库并接入分层缓存：内存临时层 → 常驻层 → 磁盘；命中即复用，未命中则编译。
/// 内存层由全局变量 `DIC_CACHE_MEM` 控制（默认关闭），磁盘层由 [disk_cache_enabled] 控制。
pub(super) fn build_dic_cached(
    path: &str,
    lines: &[String],
    main_hash: &str,
    allow_cache: bool,
    keep_tests: bool,
) -> Arc<BuildValue> {
    init_dic_cache();

    let norm_path = crate::runtime::dict::imports::import_file_path(path, &crate::base::paths::private_root_rel(path));
    let package_main = crate::runtime::dict::imports::package_main_dir(path).is_some();
    let build = || {
        let mut v = if keep_tests {
            crate::lang::parser::build_dic_with_tests(path, lines)
        } else if package_main {
            // main.n 所在目录是词库包：按包语义并入同目录全部顶层 .n。
            crate::runtime::dict::imports::build_package_from_main(path).unwrap_or_else(|_| build_dic(path, lines))
        } else {
            build_dic(path, lines)
        };
        v.deps.insert(norm_path.clone(), main_hash.to_string());
        v
    };

    // 测试构建不进发布缓存：缓存产物必须是不含 `[测试]` 的发布版本。
    // 宿主会话构建同样不进缓存：产物里嵌着该会话的回调闭包，跨会话复用会让
    // 同名类的实现串到另一个会话去。
    if keep_tests || !allow_cache || crate::runtime::dict::imports::scoped_classes_active() {
        return Arc::new(build());
    }

    let cache_dir = crate::runtime::dict::imports::dic_cache_dir_for(path);
    let cache_active =
        crate::runtime::dict::compile_cache::memory_enabled() || disk_cache_enabled();
    let key = format!("{norm_path}\u{1}{main_hash}");

    loop {
        if let Some(v) = crate::runtime::dict::compile_cache::lookup(&norm_path, main_hash) {
            return v;
        }
        if disk_cache_enabled() {
            if let Some(v) =
                crate::runtime::dict::imports::load_dic_cache(&cache_dir, &norm_path, main_hash)
            {
                crate::runtime::dict::compile_cache::record_disk_hit();
                let data = Arc::new(v);
                crate::runtime::dict::compile_cache::insert(
                    &norm_path,
                    main_hash,
                    &cache_dir,
                    data.clone(),
                    true,
                );
                return data;
            }
        }

        let _guard = if cache_active {
            match begin_in_flight(&key) {
                Some(g) => Some(g),
                // 其他线程完成编译/落盘后重新走一遍缓存查询。
                None => continue,
            }
        } else {
            None
        };

        // 成为主编译者后再次确认缓存（等待期间可能已有结果）。
        if let Some(v) = crate::runtime::dict::compile_cache::lookup(&norm_path, main_hash) {
            return v;
        }
        if disk_cache_enabled() {
            if let Some(v) =
                crate::runtime::dict::imports::load_dic_cache(&cache_dir, &norm_path, main_hash)
            {
                crate::runtime::dict::compile_cache::record_disk_hit();
                let data = Arc::new(v);
                crate::runtime::dict::compile_cache::insert(
                    &norm_path,
                    main_hash,
                    &cache_dir,
                    data.clone(),
                    true,
                );
                return data;
            }
        }

        let data = Arc::new(build());
        if has_import_error(&data) {
            // 引入目标缺失/损坏的结果既不复用也不落盘：补装库后同样的源码必须重新诊断。
            crate::runtime::dict::compile_cache::remove(&norm_path, main_hash);
            crate::runtime::dict::imports::remove_dic_cache(&cache_dir, &norm_path);
            return data;
        }
        crate::runtime::dict::compile_cache::insert(
            &norm_path,
            main_hash,
            &cache_dir,
            data.clone(),
            false,
        );
        // 仅磁盘缓存启用时，落盘是异步的；等落盘完成再释放单飞，避免等待线程重复编译。
        if !crate::runtime::dict::compile_cache::memory_enabled() && disk_cache_enabled() {
            crate::runtime::dict::compile_cache::flush_persist();
        }
        return data;
    }
}

/// 编译结果是否含引入失败（缺库 / 缺入口 / 目标损坏）。
pub(super) fn has_import_error(v: &BuildValue) -> bool {
    v.warnings.iter().any(|w| {
        w.level == "error"
            && matches!(
                w.code.as_str(),
                crate::lang::diagnostic::code::IMPORT_FAILED | crate::lang::diagnostic::code::IMPORT_ERROR
            )
    })
}

/// 文件指纹未变且内存编译缓存命中时直接复用产物；未命中返回 None 走完整加载。
pub(super) fn reuse_cached_file(path: &str) -> Option<NebulaDic> {
    let (file_hash, lines) = crate::runtime::dict::imports::memoized_file_hash(path)?;
    // 单行文件可能是加密词库，与 from_file_opts 一致：不进缓存。
    if lines == 1 {
        return None;
    }
    init_dic_cache();
    let mut main_hash = file_hash;
    if let Some(extra) = crate::runtime::dict::imports::package_hash(path) {
        main_hash = crate::runtime::dict::imports::dic_hash(&format!("{main_hash}{extra}"));
    }
    let dic_path = if crate::runtime::dict::imports::package_main_dir(path).is_some() {
        crate::runtime::dict::imports::abs_path_of(path)
            .to_string_lossy()
            .into_owned()
    } else {
        path.to_string()
    };
    // 缓存键与 build_dic_cached 保持完全一致，否则永远命不中。
    let norm_path =
        crate::runtime::dict::imports::import_file_path(&dic_path, &crate::base::paths::private_root_rel(&dic_path));
    let data = crate::runtime::dict::compile_cache::lookup(&norm_path, &main_hash)?;
    Some(NebulaDic::from_shared(&dic_path, data))
}
