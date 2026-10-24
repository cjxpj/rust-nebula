//! 库管理：从 GitHub 拉入的「库」（`<应用数据目录>/pkg/<库名>/`，与私有目录 `private/` **同级**）。
//!
//! **库 = 一组词库（`.n`）**，目录名取仓库名（英文），**不会自动运行**：
//! 在自己的词库里按需引入即可（**目录优先**：先当前词库同目录、再库目录 `pkg/`，每处先目录入口后单文件）：
//!
//! ```text
//! $引入 <库名>$          // 纯名字（不带 .n / 路径）→ 先当前词库同目录、再 pkg/：先目录入口 main.n（回退 index.n）再单文件 <库名>.n
//! ```
//!
//! 与另外两者的分工：
//!   - `lib/`：**全局自动引入**的库（与私有目录同级；引擎自带库亦释放于此，用户可查看 / 修改）；
//!   - `pkg/<库名>/`（本模块管理的库）：**需要引入使用**的词库（`$引入 <库名>$`）。
//!
//! 安装命令（控制面板「库管理」同款 `np` 语法）：
//!
//! ```text
//! np -g <url>   // 全局安装到 <应用数据目录>/pkg（库管理列表）
//! np <url>      // 安装到当前目录（进程工作目录，当前词库可按目录优先 $引入）
//! ```
//!
//! 拉取流程：解析仓库地址 → 下载仓库 zip → 解包并去掉 GitHub 压缩包的顶层目录
//! （`<仓库>-<分支>/`）→ 落到安装目录。

use std::io::Read;
use std::path::{Path, PathBuf};

/// 库根目录：`<应用数据目录>/pkg`（与私有目录同级，**绝对路径**：由宿主下发或
/// `$set_cwd$` 冻结后的数据目录拼出，不受后续工作目录变化影响）。
pub fn root() -> PathBuf {
    nebula_engine::layout::app_dir_path().join(nebula_engine::layout::PACKAGE_DIR_NAME)
}

/// 确保库根目录存在（不存在则创建），返回其路径。
pub fn ensure_root() -> PathBuf {
    let r = root();
    let _ = std::fs::create_dir_all(&r);
    r
}

/// 一个已安装的库。
#[derive(Debug, Clone)]
pub struct Lib {
    /// 目录名（唯一标识，取仓库名，英文）。
    pub name: String,
    /// 展示名称（入口 `词库信息` 的 `名称`，缺省取目录名）。
    pub title: String,
    /// 库版本（入口 `词库信息` 的 `版本`，缺省空）。
    pub version: String,
    /// 库描述（入口 `词库信息` 的 `描述`，缺省空）。
    pub desc: String,
    pub dir: PathBuf,
    /// 入口词库（库根下的 `main.n`，缺失回退 `index.n`；都没有则 None）。
    pub entry: Option<String>,
    /// 库内的词库文件（相对库目录的正斜杠路径，按名排序）。
    pub files: Vec<String>,
    /// 库目录总大小（字节，含全部文件）。
    pub size: u64,
}

impl Lib {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            // 卡片展示用：名称 / 版本 / 描述（来自入口 `词库信息`）
            "title": self.title,
            "version": self.version,
            "desc": self.desc,
            "dir": self.dir.to_string_lossy(),
            "entry": self.entry,
            "count": self.files.len(),
            // 库目录总大小（字节）。
            "size": self.size,
            // 库内词库（相对库目录）：由库入口引入库内子库目录，如 `$引入 工具$`（`工具/main.n`）。
            "files": self.files,
        })
    }
}

/// 扫描全部库（跳过隐藏目录，如安装用的临时目录），按目录名排序。
pub fn scan() -> Vec<Lib> {
    scan_dir(&root())
}

/// 扫描指定目录下的库（`root` 显式传入，便于测试）。
pub(crate) fn scan_dir(root: &Path) -> Vec<Lib> {
    let mut out: Vec<Lib> = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let mut files: Vec<String> = Vec::new();
        collect_n(&dir, &dir, &mut files);
        files.sort();
        let entry = ["main.n", "index.n"]
            .into_iter()
            .find(|e| dir.join(e).is_file())
            .map(|e| e.to_string());
        // `nebula.ini` 提供卡片展示用的 名称 / 版本 / 描述。
        let meta = crate::meta::read(&dir);
        let size = dir_size(&dir);
        out.push(Lib {
            title: meta.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| name.clone()),
            version: meta.as_ref().map(|m| m.version.clone()).unwrap_or_default(),
            desc: meta.as_ref().map(|m| m.desc.clone()).unwrap_or_default(),
            name,
            dir,
            entry,
            files,
            size,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 目录总大小（字节，递归；不跟随符号链接以免环）。
fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match std::fs::symlink_metadata(e.path()) {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}

/// 已安装的库列表（库管理页用）：磁盘 `pkg/` 里的库 + 系统内置库（内嵌、不落盘）。
pub fn list_json() -> serde_json::Value {
    let installed = scan();
    let mut items: Vec<serde_json::Value> = installed.iter().map(Lib::json).collect();
    for v in items.iter_mut() {
        v["builtin"] = serde_json::json!(false);
    }
    let names: Vec<String> = installed.iter().map(|l| l.name.clone()).collect();
    let builtins = builtin_json(&names);
    let builtin_count = builtins.len();
    items.extend(builtins);
    serde_json::json!({
        "status": "ok",
        "root": root().to_string_lossy(),
        "count": items.len(),
        "builtin_count": builtin_count,
        "libs": items,
    })
}

/// 系统内置库（内嵌、不落盘）：`pkg/<库名>/**` 库种子，需 `$引入 <库名>$`，与磁盘同名库时以磁盘为准（跳过）。
///
/// `lib/*.n` 是**自动并入的内置函数**，不算库，不在库管理页展示。
fn builtin_json(installed: &[String]) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = Vec::new();

    // 内嵌库种子（机器人库等）。
    let mut seeds = nebula_engine::imports::lib_seed_files();
    seeds.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, files) in seeds {
        if name.is_empty() || files.is_empty() || installed.iter().any(|n| n == &name) {
            continue;
        }
        let entry = ["main.n", "index.n"]
            .into_iter()
            .find(|e| files.iter().any(|(rel, _)| rel == e))
            .map(|e| e.to_string());
        let meta = crate::meta::read_files(&files, &name);
        let rel_files: Vec<String> = files.iter().map(|(rel, _)| rel.clone()).collect();
        let size: u64 = files.iter().map(|(_, content)| content.len() as u64).sum();
        out.push(serde_json::json!({
            "name": name,
            "builtin": true,
            "kind": "pkg",
            "title": meta.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| name.clone()),
            "version": meta.as_ref().map(|m| m.version.clone()).unwrap_or_default(),
            "desc": meta.as_ref().map(|m| m.desc.clone()).unwrap_or_default(),
            "dir": root().join(&name).to_string_lossy(),
            "entry": entry,
            "count": rel_files.len(),
            "size": size,
            "files": rel_files,
        }));
    }

    out
}

/// 从 GitHub 拉入（或覆盖更新）一个库到**全局**库目录 `<应用数据目录>/pkg`，返回最新的库列表。
///
/// `spec` 支持 `owner/repo`、`https://github.com/owner/repo(.git)`、
/// `https://github.com/owner/repo/tree/<分支>`、`owner/repo#<分支>`。
pub fn install(spec: &str) -> Result<serde_json::Value, String> {
    install_in(spec, ensure_root(), "global")
}

/// 从 GitHub 拉入（或覆盖更新）一个库到**当前目录**（`np <url>`）。
///
/// 当前目录取进程工作目录：宿主 `$set_cwd$` 后即应用数据目录，
/// 词库从当前词库同目录按目录优先 `$引入 <库名>$` 即可使用。
pub fn install_local(spec: &str) -> Result<serde_json::Value, String> {
    let root = std::env::current_dir().map_err(|e| format!("获取当前目录失败：{}", e))?;
    install_in(spec, root, "local")
}

fn install_in(spec: &str, root: PathBuf, scope: &str) -> Result<serde_json::Value, String> {
    let repo = parse_repo(spec)?;
    let name = repo.dir_name();
    std::fs::create_dir_all(&root).map_err(|e| format!("创建安装目录失败：{}", e))?;
    // 临时目录放在安装目录内（同一分区），解包后可直接改名落位。
    let tmp = root.join(format!(".tmp-{}-{}", name, uniq()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("创建临时目录失败：{}", e))?;
    let out = install_into(&repo, &name, &root, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    out?;
    let mut v = list_json();
    v["scope"] = serde_json::json!(scope);
    v["target"] = serde_json::json!(root.join(&name).to_string_lossy());
    v["installed"] = serde_json::json!(name);
    Ok(v)
}

/// 删除一个库（目录内的词库整包移除）。
pub fn remove(name: &str) -> Result<serde_json::Value, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("缺少库名".to_string());
    }
    if name.contains(['/', '\\']) || name.contains("..") {
        return Err(format!("非法的库名：{}", name));
    }
    let dest = root().join(name);
    if !dest.is_dir() {
        return Err(format!("库不存在：{}", name));
    }
    std::fs::remove_dir_all(&dest).map_err(|e| format!("删除失败：{}", e))?;
    let mut v = list_json();
    v["removed"] = serde_json::json!(name);
    Ok(v)
}

// ===================== 下载 / 解包 =====================

/// 下载并落位：`tmp` 内下载 zip → 解包 → 去掉顶层目录 → 移到 `dest_root/<name>`。
fn install_into(repo: &Repo, name: &str, dest_root: &Path, tmp: &Path) -> Result<(), String> {
    let zip = tmp.join("repo.zip");
    let mut tries: Vec<String> = Vec::new();
    let mut ok = false;
    for url in repo.zip_urls() {
        match download(&url, &zip) {
            Ok(()) => {
                ok = true;
                break;
            }
            Err(e) => tries.push(format!("{}（{}）", url, e)),
        }
    }
    if !ok {
        return Err(format!("下载失败：{}", tries.join("；")));
    }
    let ext = tmp.join("src");
    nebula_engine::archive::unzip(&zip.to_string_lossy(), &ext.to_string_lossy())
        .map_err(|e| format!("解压失败：{}", e))?;
    unpack(&ext, dest_root, name)
}

/// 把解包结果落到 `dest_root/<name>`：去掉 GitHub 压缩包的顶层目录（`<仓库>-<分支>/`）。
///
/// 落位的目录必须含词库文件（`.n`），否则视为「不是词库库」而失败。
pub(crate) fn unpack(ext: &Path, dest_root: &Path, name: &str) -> Result<(), String> {
    let src = single_top_dir(ext).unwrap_or_else(|| ext.to_path_buf());
    let mut files: Vec<String> = Vec::new();
    collect_n(&src, &src, &mut files);
    if files.is_empty() {
        return Err("该仓库不含词库文件（.n）".to_string());
    }
    let dest = dest_root.join(name);
    remove_dir_all_retry(&dest).map_err(|e| format!("清理旧目录失败：{}", e))?;
    move_dir(&src, &dest).map_err(|e| format!("落位失败：{}", e))
}

/// 删除目录（Windows 兼容）：杀毒 / 索引服务可能短暂占用刚解包的文件，
/// `remove_dir_all` 会以 `ERROR_DIR_NOT_EMPTY` 失败；这里短暂重试后再放弃。
/// 目录本就不存在视为成功。
fn remove_dir_all_retry(path: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..8 {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }
    Err(last.expect("至少尝试过一次删除"))
}

/// 递归收集 `.n`（相对 `root` 的正斜杠路径）。
fn collect_n(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            // `.git` / 安装临时目录等隐藏目录不参与。
            if name.starts_with('.') {
                continue;
            }
            collect_n(&p, root, out);
        } else if p.extension().map(|x| x == "n").unwrap_or(false) {
            let rel = p.strip_prefix(root).unwrap_or(&p);
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// 解包目录里唯一的顶层目录（GitHub 的 `<仓库>-<分支>/`）；夹带文件时不认。
fn single_top_dir(ext: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(ext).ok()?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files = 0usize;
    for e in rd.flatten() {
        if e.path().is_dir() {
            dirs.push(e.path());
        } else {
            files += 1;
        }
    }
    if dirs.len() == 1 && files == 0 {
        dirs.pop()
    } else {
        None
    }
}

/// 目录改名落位（同分区直接改名，跨分区退化为复制后删除）。
fn move_dir(src: &Path, dest: &Path) -> Result<(), String> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    if std::fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    copy_dir(src, dest)?;
    remove_dir_all_retry(src).map_err(|e| format!("清理解包目录失败：{}", e))
}

/// 递归复制目录。
fn copy_dir(src: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        let to = dest.join(e.file_name());
        if p.is_dir() {
            copy_dir(&p, &to)?;
        } else {
            std::fs::copy(&p, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 下载 URL 到文件（跟随重定向；非 2xx 视为失败，供分支候选逐个尝试）。
fn download(url: &str, out: &Path) -> Result<(), String> {
    let resp = ureq::get(url).call().map_err(|e| e.to_string())?;
    let mut buf: Vec<u8> = Vec::new();
    resp.into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.is_empty() {
        return Err("响应为空".to_string());
    }
    std::fs::write(out, &buf).map_err(|e| e.to_string())?;
    Ok(())
}

/// 时间戳（临时目录唯一后缀）。
fn uniq() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ===================== 仓库地址 =====================

/// GitHub 仓库定位（`owner/repo` + 可选分支）。
#[derive(Debug, Clone, PartialEq)]
pub struct Repo {
    pub owner: String,
    pub repo: String,
    pub branch: Option<String>,
}

impl Repo {
    /// 库目录名（英文）：取仓库名，非 `[A-Za-z0-9._-]` 的字符替换为 `_`。
    ///
    /// 结果还要能安全地拼到 `pkg/` 下：去掉结尾的点 / 空格（Windows 会静默去掉），
    /// `.` / `..` 归一为 `lib`，隐藏名加前缀，Windows 设备名加前缀。
    pub fn dir_name(&self) -> String {
        let mut s: String = self
            .repo
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        s.truncate(80);
        let s = s.trim_end_matches([' ', '.']);
        if s.is_empty() {
            return "lib".to_string();
        }
        // 隐藏目录不会被库扫描识别，且可能与安装临时目录（`.tmp-*`）混淆。
        let s = if s.starts_with('.') {
            format!("lib{s}")
        } else {
            s.to_string()
        };
        // Windows 设备名（CON / NUL / COM1 …）无法作为目录名。
        const RESERVED: &[&str] = &[
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        if RESERVED
            .iter()
            .any(|r| s.eq_ignore_ascii_case(r))
        {
            return format!("_{s}");
        }
        s
    }

    /// 候选下载地址：分支未指明时依次尝试 `main` / `master`。
    fn zip_urls(&self) -> Vec<String> {
        let mut branches: Vec<String> = Vec::new();
        if let Some(b) = &self.branch {
            branches.push(b.clone());
        }
        for b in ["main", "master"] {
            if !branches.iter().any(|x| x == b) {
                branches.push(b.to_string());
            }
        }
        branches
            .into_iter()
            .map(|b| {
                format!(
                    "https://codeload.github.com/{}/{}/zip/refs/heads/{}",
                    self.owner, self.repo, b
                )
            })
            .collect()
    }
}

/// 解析仓库地址（见 [`install`]）。
pub fn parse_repo(spec: &str) -> Result<Repo, String> {
    let mut s = spec.trim().to_string();
    if s.is_empty() {
        return Err("请填写 GitHub 仓库地址（owner/repo）".to_string());
    }
    // `#分支`
    let mut branch: Option<String> = None;
    if let Some((a, b)) = s.rsplit_once('#') {
        let b = b.trim().trim_matches('/');
        if !b.is_empty() {
            branch = Some(b.to_string());
        }
        s = a.trim().to_string();
    }
    // 去协议与域名
    for p in ["https://", "http://"] {
        if let Some(r) = s.strip_prefix(p) {
            s = r.to_string();
        }
    }
    for host in ["www.github.com/", "github.com/"] {
        if let Some(r) = s.strip_prefix(host) {
            s = r.to_string();
        }
    }
    // `/tree/<分支>`
    if let Some((a, b)) = s.split_once("/tree/") {
        let b = b.trim().trim_matches('/');
        if branch.is_none() && !b.is_empty() {
            branch = Some(b.to_string());
        }
        s = a.to_string();
    }
    if let Some(r) = s.strip_suffix(".git") {
        s = r.to_string();
    }
    let parts: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
    if parts.len() < 2 {
        return Err(format!("无法解析仓库地址：{}（应为 owner/repo）", spec));
    }
    // 分支名会拼进下载 URL：拒绝 `..` 与控制字符，避免 URL 路径穿越。
    if let Some(b) = &branch {
        if b.contains("..") || b.chars().any(|c| c.is_control()) {
            return Err(format!("分支名不合法：{}", b));
        }
    }
    Ok(Repo {
        owner: parts[0].to_string(),
        repo: parts[1].to_string(),
        branch,
    })
}

/// 解析库管理安装命令（`np` 语法）。
///
/// - `np -g <url>` / `np --global <url>` → 全局安装（`<应用数据目录>/pkg`）；
/// - `np <url>` → 当前目录安装；
/// - 不含 `np` 前缀 → 原文当作仓库地址，返回 `None` 表示不指定作用域（由调用方决定）。
pub fn parse_np_command(input: &str) -> Result<(String, Option<bool>), String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("请输入安装命令（np -g <url> 或 np <url>）".to_string());
    }
    let mut parts = s.split_whitespace();
    if parts.next() != Some("np") {
        return Ok((s.to_string(), None));
    }
    let mut global = None;
    let mut url: Option<String> = None;
    for p in parts {
        match p {
            "-g" | "--global" => global = Some(true),
            x if x.starts_with('-') => return Err(format!("未知参数：{}", x)),
            x => {
                if url.is_some() {
                    return Err("参数过多：一次只能安装一个库".to_string());
                }
                url = Some(x.to_string());
            }
        }
    }
    let url = url.ok_or_else(|| "缺少仓库地址（np -g <url> 或 np <url>）".to_string())?;
    Ok((url, Some(global.unwrap_or(false))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 仓库地址的常见写法都能解析出 `owner/repo`（并按需取分支）。
    #[test]
    fn parse_repo_forms() {
        let cases = [
            (
                "cjxpj/nebula-plugin-template",
                "cjxpj",
                "nebula-plugin-template",
                None,
            ),
            ("https://github.com/cjxpj/MyLib.git", "cjxpj", "MyLib", None),
            ("https://github.com/cjxpj/MyLib/", "cjxpj", "MyLib", None),
            (
                "https://github.com/cjxpj/MyLib/tree/dev",
                "cjxpj",
                "MyLib",
                Some("dev"),
            ),
            ("cjxpj/MyLib#v2", "cjxpj", "MyLib", Some("v2")),
        ];
        for (spec, owner, repo, branch) in cases {
            let r = parse_repo(spec).unwrap_or_else(|e| panic!("{} 应能解析：{}", spec, e));
            assert_eq!(r.owner, owner, "{}", spec);
            assert_eq!(r.repo, repo, "{}", spec);
            assert_eq!(r.branch.as_deref(), branch, "{}", spec);
        }
        assert!(parse_repo("").is_err());
        assert!(parse_repo("只有仓库名").is_err());
    }

    /// 库目录名必须能安全拼到 `pkg/` 下（`..` / `.` / 设备名等不得越权）。
    #[test]
    fn dir_name_is_safe() {
        let cases = [
            ("..", "lib"),
            (".", "lib"),
            ("a..", "a"),
            (".hidden", "lib.hidden"),
            ("CON", "_CON"),
            ("my-lib", "my-lib"),
        ];
        for (repo, expect) in cases {
            let r = Repo {
                owner: "o".to_string(),
                repo: repo.to_string(),
                branch: None,
            };
            assert_eq!(r.dir_name(), expect, "repo={repo}");
        }
    }

    /// `np` 安装命令：`-g/--global` 走全局，默认当前目录；裸地址不指定作用域。
    #[test]
    fn parse_np_command_scopes() {
        let g = Some(true);
        let l = Some(false);
        assert_eq!(
            parse_np_command("np -g owner/repo").unwrap(),
            ("owner/repo".to_string(), g)
        );
        assert_eq!(
            parse_np_command("  np   https://github.com/a/b#dev  ").unwrap(),
            ("https://github.com/a/b#dev".to_string(), l)
        );
        assert_eq!(
            parse_np_command("np --global a/b").unwrap(),
            ("a/b".to_string(), g)
        );
        // 裸仓库地址：保持旧行为（作用域交由调用方决定）。
        assert_eq!(parse_np_command("a/b").unwrap(), ("a/b".to_string(), None));
        assert!(parse_np_command("").is_err());
        assert!(parse_np_command("np").is_err());
        assert!(parse_np_command("np -g").is_err());
        assert!(parse_np_command("np -x a/b").is_err());
        assert!(parse_np_command("np a/b c/d").is_err());
    }

    /// 目录名取仓库名（英文）；分支未指明时按 `main` / `master` 依次尝试；库目录与私有目录同级。
    #[test]
    fn repo_dir_name_urls_and_root() {
        let r = parse_repo("https://github.com/cjxpj/词库包").unwrap();
        assert_eq!(r.dir_name(), "___", "非英文仓库名不应直接作目录名");
        let r = parse_repo("cjxpj/MyLib").unwrap();
        assert_eq!(r.dir_name(), "MyLib");
        let urls = r.zip_urls();
        assert_eq!(
            urls,
            vec![
                "https://codeload.github.com/cjxpj/MyLib/zip/refs/heads/main".to_string(),
                "https://codeload.github.com/cjxpj/MyLib/zip/refs/heads/master".to_string(),
            ]
        );
        assert_eq!(
            parse_repo("cjxpj/MyLib#dev").unwrap().zip_urls()[0],
            "https://codeload.github.com/cjxpj/MyLib/zip/refs/heads/dev"
        );
        // 库目录 = `<应用数据目录>/pkg`（与私有目录同级，不在 private 之下）。
        let root = root().to_string_lossy().replace('\\', "/");
        assert!(root.ends_with("pkg"), "{root}");
        let private = nebula_engine::layout::private_dir_name();
        assert!(
            !root.contains(&format!("/{private}/")),
            "不应在私有目录内：{root}"
        );
    }

    /// 解包落位：去掉 GitHub 顶层的 `<仓库>-<分支>/`，目录名用英文库名。
    #[test]
    fn unpack_strips_top_dir_and_names_folder() {
        let base =
            std::env::temp_dir().join(format!("nebula_pkg_{}_{}", std::process::id(), uniq()));
        let ext = base.join("src");
        std::fs::create_dir_all(&ext).unwrap();

        let zip = base.join("repo.zip");
        let bytes = nebula_engine::archive::zip_files(&[
            ("MyLib-main/工具.n".to_string(), b"\n[f]main\nhello\n".to_vec()),
            ("MyLib-main/dic/子库.n".to_string(), b"\nlib\n".to_vec()),
            ("MyLib-main/readme.md".to_string(), b"x".to_vec()),
        ])
        .unwrap();
        std::fs::write(&zip, &bytes).unwrap();
        nebula_engine::archive::unzip(&zip.to_string_lossy(), &ext.to_string_lossy()).unwrap();

        unpack(&ext, &base, "MyLib").expect("应落位成功");
        assert!(base.join("MyLib").join("工具.n").is_file());
        assert!(base.join("MyLib").join("dic").join("子库.n").is_file());

        // 再次落位 = 覆盖更新（旧目录被整包替换）；改名落位会吃掉解包目录，故重新解一次。
        std::fs::write(base.join("MyLib").join("旧.n"), b"x").unwrap();
        nebula_engine::archive::unzip(&zip.to_string_lossy(), &ext.to_string_lossy()).unwrap();
        unpack(&ext, &base, "MyLib").expect("应覆盖更新");
        assert!(!base.join("MyLib").join("旧.n").exists(), "旧文件应被替换");

        // 库里没有任何 `.n` 时不算词库库。
        let ext2 = base.join("src2");
        std::fs::create_dir_all(ext2.join("Other-main")).unwrap();
        std::fs::write(ext2.join("Other-main").join("readme.md"), b"x").unwrap();
        assert!(unpack(&ext2, &base, "Other").is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 扫描一个库目录：列出词库文件（相对路径排序）、入口；隐藏目录不参与。
    #[test]
    fn scan_dir_lists_files_and_entry() {
        let dir = std::env::temp_dir().join(format!("nebula_pkgscan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("MyLib");
        std::fs::create_dir_all(lib.join("dic")).unwrap();
        std::fs::write(lib.join("main.n"), b"x").unwrap();
        std::fs::write(lib.join("dic").join("子库.n"), b"x").unwrap();
        std::fs::write(lib.join("readme.md"), b"x").unwrap();
        // 隐藏目录不参与（安装临时目录）。
        std::fs::create_dir_all(dir.join(".tmp-MyLib-1")).unwrap();
        std::fs::write(dir.join(".tmp-MyLib-1").join("x.n"), b"x").unwrap();

        let libs = scan_dir(&dir);
        assert_eq!(libs.len(), 1, "隐藏目录应被跳过：{libs:?}");
        assert_eq!(libs[0].name, "MyLib");
        assert_eq!(libs[0].entry.as_deref(), Some("main.n"));
        // 入口没有 `词库信息` 时，展示名称回退目录名，版本 / 描述为空。
        assert_eq!(libs[0].title, "MyLib");
        assert!(libs[0].version.is_empty());
        assert!(libs[0].desc.is_empty());
        assert!(libs[0].size > 0, "库大小应统计到文件字节数");
        assert_eq!(
            libs[0].files,
            vec!["dic/子库.n".to_string(), "main.n".to_string()]
        );
        assert_eq!(libs[0].json()["entry"], serde_json::json!("main.n"));

        // 没有入口时 `entry` 为空（页面提示无法按库名引入）。
        let no_entry = dir.join("NoEntry");
        std::fs::create_dir_all(&no_entry).unwrap();
        std::fs::write(no_entry.join("x.n"), b"x").unwrap();
        let libs = scan_dir(&dir);
        let l = libs
            .iter()
            .find(|l| l.name == "NoEntry")
            .expect("应列出无入口的库");
        assert!(l.entry.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
