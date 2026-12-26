use super::*;

#[derive(Default)]
pub(super) struct Interner {
    pub(super) map: HashMap<String, u32>,
    pub(super) names: Vec<Arc<str>>,
}

pub(super) fn interner() -> &'static RwLock<Interner> {
    static I: OnceLock<RwLock<Interner>> = OnceLock::new();
    I.get_or_init(|| RwLock::new(Interner::default()))
}

/// 编译期登记变量名（写入 interner）。运行期不应调用此函数。
pub fn intern(name: &str) -> u32 {
    {
        let g = interner().read().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = g.map.get(name) {
            return id;
        }
    }
    let mut g = interner().write().unwrap_or_else(|e| e.into_inner());
    if let Some(&id) = g.map.get(name) {
        return id;
    }
    let id = (g.names.len() + 1) as u32;
    g.names.push(Arc::from(name));
    g.map.insert(name.to_string(), id);
    id
}

/// 运行期查询：名字不存在时返回 None，不登记。
pub fn lookup_id(name: &str) -> Option<u32> {
    interner()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .map
        .get(name)
        .copied()
}

/// ID → 名字（用于 get_all、动态回退）。
pub fn name_of_id(id: u32) -> Option<String> {
    name_arc(id).map(|s| s.to_string())
}

/// ID → 共享名字（热路径只做一次 Arc 引用计数，避免每次分配 String）。
pub fn name_arc(id: u32) -> Option<Arc<str>> {
    if id == 0 {
        return None;
    }
    let g = interner().read().unwrap_or_else(|e| e.into_inner());
    g.names.get((id as usize) - 1).cloned()
}

/// 在不克隆名字的前提下判断 ID 是否等于指定名字。
pub fn name_is(id: u32, expected: &str) -> bool {
    if id == 0 {
        return false;
    }
    let g = interner().read().unwrap_or_else(|e| e.into_inner());
    g.names
        .get((id as usize) - 1)
        .is_some_and(|name| &**name == expected)
}

/// 是否为占位符 `_` 的静态槽 ID（赋值热路径用，避免每次查全局 intern 表）。
pub fn id_is_underscore(id: u32) -> bool {
    static UNDERSCORE_ID: OnceLock<u32> = OnceLock::new();
    id != 0 && id == *UNDERSCORE_ID.get_or_init(|| intern("_"))
}

#[derive(Default)]
pub(super) struct U32Hasher(u64);

impl Hasher for U32Hasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(5) ^ (*b as u64);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    fn write_u32(&mut self, n: u32) {
        self.0 = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub(super) type FastMap<V> = HashMap<u32, V, BuildHasherDefault<U32Hasher>>;

pub(super) type FastSet = HashSet<u32, BuildHasherDefault<U32Hasher>>;

pub(super) struct FastVars {
    pub(super) vals: FastMap<Value>,
    pub(super) locked: FastSet,
    pub(super) once: FastSet,
    pub(super) has_locked: bool,
    pub(super) has_once: bool,
}

impl FastVars {
    pub(super) fn new() -> FastVars {
        FastVars {
            vals: FastMap::default(),
            locked: FastSet::default(),
            once: FastSet::default(),
            has_locked: false,
            has_once: false,
        }
    }
}
