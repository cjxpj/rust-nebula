//! 字节码模式：编译应用目录为预编译载荷，并提供载荷编解码与自身读取。

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use nebula::runtime::core::model::BuildValue;

/// 字节码载荷尾部魔数（16 字节）。
pub const COMPILED_MAGIC: &[u8; 16] = b"NEBULACOMPILED1\0";

/// 尾部固定长度：载荷长度 u64 + 压缩方式 u8 + 魔数 16。
pub(crate) const FOOTER_LEN: usize = 8 + 1 + 16;

/// 载荷格式版本。
const PAYLOAD_VERSION: u32 = 1;

/// 内嵌资源条目（`start/` 与已用库里的非 `.n` 文件）。
#[derive(Debug, Clone)]
pub struct ResourceEntry {
    /// 相对运行目录的路径（`/` 分隔，如 `pkg/管理面板/public/index.html`）。
    pub name: String,
    /// 文件内容。
    pub data: Vec<u8>,
}

/// 解析后的字节码载荷。
#[derive(Debug, Clone)]
pub struct CompiledPayload {
    /// 载荷格式版本。
    pub version: u32,
    /// 启动词库入口虚拟路径（`start/main.n`）。
    pub entry: String,
    /// 预编译产物 JSON 字节（`marshal_build_value` 输出）。
    pub dic: Vec<u8>,
    /// 已编译进产物的库名。
    pub libs: Vec<String>,
    /// 需释放到运行目录的非代码资源。
    pub resources: Vec<ResourceEntry>,
}

/// 编译期内部构建结果。
pub(crate) struct BuiltPayload {
    pub payload: CompiledPayload,
    pub payload_bytes: usize,
    pub resource_count: usize,
}

/// 给定魔数时的尾部载荷长度；不匹配或长度非法返回 None。
pub(crate) fn tail_payload_len(data: &[u8], magic: &[u8; 16]) -> Option<usize> {
    if data.len() < FOOTER_LEN + 1 {
        return None;
    }
    let footer = &data[data.len() - FOOTER_LEN..];
    if &footer[9..] != magic {
        return None;
    }
    let len = u64::from_le_bytes(footer[..8].try_into().ok()?) as usize;
    if len == 0 || len > data.len() - FOOTER_LEN {
        return None;
    }
    Some(len)
}

/// 从给定字节中解析字节码载荷；没有字节码尾部时返回 None。
pub fn parse_compiled(data: &[u8]) -> Result<Option<CompiledPayload>, String> {
    let Some(len) = tail_payload_len(data, COMPILED_MAGIC) else {
        return Ok(None);
    };
    let footer = &data[data.len() - FOOTER_LEN..];
    let method = footer[8];
    let body = &data[data.len() - FOOTER_LEN - len..data.len() - FOOTER_LEN];
    decode_compressed(method, body).map(Some)
}

/// 读取当前可执行文件尾部的字节码载荷（只读尾部，不整文件加载）。
pub fn read_compiled_self() -> Result<Option<CompiledPayload>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("读取自身路径失败：{e}"))?;
    let mut file = File::open(&exe).map_err(|e| format!("读取自身失败：{e}"))?;
    let total = file
        .metadata()
        .map_err(|e| format!("读取自身属性失败：{e}"))?
        .len();
    if total < (FOOTER_LEN + 1) as u64 {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-(FOOTER_LEN as i64)))
        .map_err(|e| format!("定位自身尾部失败：{e}"))?;
    let mut footer = [0u8; FOOTER_LEN];
    file.read_exact(&mut footer)
        .map_err(|e| format!("读取自身尾部失败：{e}"))?;
    if &footer[9..] != COMPILED_MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(footer[..8].try_into().map_err(|_| "载荷长度字段损坏")?) as usize;
    if len == 0 || len as u64 > total - FOOTER_LEN as u64 {
        return Err("字节码载荷长度非法".to_string());
    }
    let method = footer[8];
    let body_start = total - FOOTER_LEN as u64 - len as u64;
    file.seek(SeekFrom::Start(body_start))
        .map_err(|e| format!("定位字节码载荷失败：{e}"))?;
    let mut body = vec![0u8; len];
    file.read_exact(&mut body)
        .map_err(|e| format!("读取字节码载荷失败：{e}"))?;
    decode_compressed(method, &body).map(Some)
}

fn decode_compressed(method: u8, body: &[u8]) -> Result<CompiledPayload, String> {
    let raw = match method {
        0 => body.to_vec(),
        1 => zstd::stream::decode_all(body).map_err(|e| format!("解压字节码载荷失败：{e}"))?,
        other => return Err(format!("未知的字节码载荷压缩方式 {other}")),
    };
    decode_payload(&raw)
}

/// 编码载荷容器（未压缩）。
pub(crate) fn encode_compiled_payload(payload: &CompiledPayload) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    out.extend(payload.version.to_le_bytes());
    write_str(&mut out, &payload.entry)?;
    write_bytes(&mut out, &payload.dic)?;
    if payload.libs.len() > u32::MAX as usize {
        return Err("库数量过大".to_string());
    }
    out.extend((payload.libs.len() as u32).to_le_bytes());
    for lib in &payload.libs {
        write_str(&mut out, lib)?;
    }
    if payload.resources.len() > u32::MAX as usize {
        return Err("资源数量过大".to_string());
    }
    out.extend((payload.resources.len() as u32).to_le_bytes());
    for res in &payload.resources {
        write_str(&mut out, &safe_rel(&res.name)?)?;
        write_bytes(&mut out, &res.data)?;
    }
    Ok(out)
}

fn decode_payload(raw: &[u8]) -> Result<CompiledPayload, String> {
    let mut rd = Reader { data: raw, cur: 0 };
    let version = rd.u32()?;
    if version != PAYLOAD_VERSION {
        return Err(format!(
            "字节码载荷版本不匹配：期望 {PAYLOAD_VERSION}，实际 {version}"
        ));
    }
    let entry = rd.string()?;
    let dic = rd.bytes()?.to_vec();
    let lib_count = rd.count()?;
    let mut libs = Vec::with_capacity(lib_count.min(1024));
    for _ in 0..lib_count {
        libs.push(rd.string()?);
    }
    let res_count = rd.count()?;
    let mut resources = Vec::with_capacity(res_count.min(4096));
    for _ in 0..res_count {
        let name = safe_rel(&rd.string()?)?;
        let data = rd.bytes()?.to_vec();
        resources.push(ResourceEntry { name, data });
    }
    if rd.cur != raw.len() {
        return Err("字节码载荷含多余字节".to_string());
    }
    Ok(CompiledPayload {
        version,
        entry,
        dic,
        libs,
        resources,
    })
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    if s.len() > u16::MAX as usize {
        return Err(format!("字符串过长：{}", s.len()));
    }
    out.extend((s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), String> {
    if b.len() > u32::MAX as usize {
        return Err(format!("数据块过大：{}", b.len()));
    }
    out.extend((b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    cur: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self.cur.checked_add(len).ok_or("载荷偏移溢出")?;
        if end > self.data.len() {
            return Err("字节码载荷被截断".to_string());
        }
        let s = &self.data[self.cur..end];
        self.cur = end;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn string(&mut self) -> Result<String, String> {
        let len = self.u16()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| "载荷字符串不是 UTF-8".to_string())
    }
    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let len = self.u32()? as usize;
        self.take(len)
    }
    fn count(&mut self) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n > 1_000_000 {
            return Err(format!("载荷条目数非法：{n}"));
        }
        Ok(n)
    }
}

/// 资源路径必须是安全的相对路径（拒绝绝对路径、`..`、盘符）。
pub(crate) fn safe_rel(name: &str) -> Result<String, String> {
    let rel = name.replace('\\', "/");
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains(':')
        || rel.split('/').any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(format!("载荷内路径非法：{name}"));
    }
    Ok(rel)
}

/// 编译应用目录为字节码载荷：`start/main.n` 为入口，源码经 AST 编译为字节码并序列化。
pub(crate) fn build_payload(source: &Path) -> Result<BuiltPayload, String> {
    let source = crate::compile::absolutize(source)?;
    let start_dir = source.join("start");
    if !start_dir.join("main.n").is_file() {
        return Err(format!(
            "应用目录缺少启动入口：{}（需要 start/main.n）",
            start_dir.join("main.n").display()
        ));
    }
    let old_cwd = std::env::current_dir().ok();
    nebula::base::paths::set_program_dir(&source.to_string_lossy());
    std::env::set_current_dir(&source)
        .map_err(|e| format!("切换编译工作目录失败（{}）：{e}", source.display()))?;
    let result = build_payload_in_source(&source);
    if let Some(old) = old_cwd {
        let _ = std::env::set_current_dir(old);
    }
    result
}

fn build_payload_in_source(source: &Path) -> Result<BuiltPayload, String> {
    nebula::init();
    // 用户自带 lib/ 时按本地文件登记自动引入；内置 lib 由 init 的资源词库提供。
    let user_lib = source.join("lib");
    if user_lib.is_dir() {
        let _ = nebula::runtime::dict::imports::add_auto_import_dir(&user_lib, nebula::base::paths::LIB_DIR_NAME);
    }
    let bv = nebula::runtime::dict::imports::build_dic_from_dir(Path::new("start"))
        .map_err(|e| format!("启动词库编译失败：{}", e.message))?;
    let errors: Vec<String> = bv
        .warnings
        .iter()
        .filter(|w| w.level == "error")
        .map(|w| {
            let file = if w.file.is_empty() { "<未知>" } else { w.file.as_str() };
            format!("{}:{} {}", file, w.line, w.text)
        })
        .collect();
    if !errors.is_empty() {
        return Err(format!(
            "编译失败（{} 处错误）：\n{}",
            errors.len(),
            errors.join("\n")
        ));
    }
    let dic = nebula::runtime::dict::imports::marshal_build_value(&bv)
        .map_err(|e| format!("序列化编译产物失败：{}", e.message))?;

    let mut libs: BTreeSet<String> = BTreeSet::new();
    for (name, _) in nebula::runtime::dict::imports::imported_libs() {
        if !name.trim().is_empty() {
            libs.insert(name);
        }
    }
    collect_build_libs(&bv, &mut libs);

    let mut resources: Vec<ResourceEntry> = Vec::new();
    collect_resources(&source.join("start"), "start", &mut resources)?;
    for lib in &libs {
        let dir = source.join("pkg").join(lib);
        if dir.is_dir() {
            collect_resources(&dir, &format!("pkg/{lib}"), &mut resources)?;
        }
    }
    resources.sort_by(|a, b| a.name.cmp(&b.name));
    let payload = CompiledPayload {
        version: PAYLOAD_VERSION,
        entry: "start/main.n".to_string(),
        dic,
        libs: libs.into_iter().collect(),
        resources,
    };
    let payload_bytes = encode_compiled_payload(&payload)?.len();
    let resource_count = payload.resources.len();
    Ok(BuiltPayload {
        payload,
        payload_bytes,
        resource_count,
    })
}

fn collect_build_libs(bv: &BuildValue, libs: &mut BTreeSet<String>) {
    let mut add = |d: &nebula::runtime::core::model::BuildDic| {
        if let Some(owner) = d.owner.as_deref() {
            if !owner.trim().is_empty() {
                libs.insert(owner.to_string());
            }
        }
        if let Some(lib) = d.source_lib.as_deref() {
            if !lib.trim().is_empty() {
                libs.insert(lib.to_string());
            }
        }
    };
    for d in bv.dic.iter() {
        add(d);
    }
    for list in bv.dic_funcs.values() {
        for d in list {
            add(d);
        }
    }
    for class in bv.class.values() {
        for list in class.dic_funcs.values() {
            for d in list {
                add(d);
            }
        }
    }
}

/// 收集目录下全部非 `.n` 资源（跳过点文件与符号链接），条目名带顶层前缀。
fn collect_resources(dir: &Path, top: &str, out: &mut Vec<ResourceEntry>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut stack: Vec<(PathBuf, String)> = vec![(dir.to_path_buf(), top.to_string())];
    while let Some((cur, prefix)) = stack.pop() {
        let rd = fs::read_dir(&cur).map_err(|e| format!("读取目录失败（{}）：{e}", cur.display()))?;
        let mut items: Vec<_> = rd.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for entry in items {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(md) = fs::symlink_metadata(&path) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            let rel = format!("{prefix}/{name}");
            if md.is_dir() {
                stack.push((path, rel));
            } else if md.is_file() {
                let is_n = path
                    .extension()
                    .map(|ext| ext.eq_ignore_ascii_case("n"))
                    .unwrap_or(false);
                if is_n {
                    continue;
                }
                let data =
                    fs::read(&path).map_err(|e| format!("读取资源失败（{}）：{e}", path.display()))?;
                out.push(ResourceEntry { name: rel, data });
            }
        }
    }
    Ok(())
}
