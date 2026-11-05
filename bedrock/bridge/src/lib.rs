//! 星云 × LeviLamina 桥接插件（多插件版）。
//!
//! 结构：LeviLamina 事件总线 → Pier（C ABI）→ 本 cdylib → nebula 引擎（同进程 rlib）。
//!
//! 插件约定：服务端工作目录 `nebula/<插件名>/` 的**一个文件夹就是一个插件**，文件夹名即插件名。
//! 入口优先取 `main.n`；没有 `main.n` 时，目录里唯一的一个 `.n` 文件也可作为入口。
//! `_` 或 `.` 开头的文件夹视为禁用，不参与扫描。
//!
//! 事件用词库的 `[事件]玩家聊天` / `[事件]方块破坏` / `[事件]活塞推动` 等接收（完整清单见 README）；
//! 桥接层把游戏能力以**全局对象 `mc`**
//! 提供给词库（直接 `$mc.取方块 …$` / `$mc.破坏方块 …$`，无需 `$new`、无需 `$引入`），业务逻辑
//! 全部写在词库里，Rust 侧只做：扫描/加载插件、注入原子函数、注入事件变量、分发事件、广播词库返回的文本。
//!
//! `/nebula load/reload/unload/debug/undebug <插件名>|--all` 仅管理员（OP）可用；
//! `debug` 会持续监视指定插件的顶层 `.n`，保存后自动热重载。开发/部署说明见同目录 `README.md`。

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use levilamina::command::{self, CommandPermission, Invocation};
use levilamina::event;
use levilamina::prelude::*;
use levilamina::types::PlayerPermission;
use levilamina::world::GameRuleValue;
use levilamina::{Ability, BlockUpdate, Bounds, Difficulty, ItemStack, Weather};

use nebula::imports;
use nebula::inputs::DicInputs;
use nebula::model::{DicClass, NasFunc};
use nebula::runner::{dic_run_event_with_p, NebulaDic};
use nebula::value::{set_system_var, Val, Value};
use nebula::EngineError;

/// 插件根目录（相对服务端 cwd）；可用环境变量覆盖，便于测试或自定义部署。
const PLUGIN_DIR: &str = "nebula";
const PLUGIN_DIR_ENV: &str = "NEBULA_PLUGIN_DIR";
const ENTRY_FILE: &str = "main.n";
const USAGE: &str =
    "/nebula list | load/reload/unload <插件名|--all> | debug/undebug <插件名|--all> | 自检 [插件名|--all]";
/// 调试模式下检查插件文件变化的间隔（tick，20 tick ≈ 1 秒）。
const DEBUG_POLL_TICKS: u32 = 20;

/// 命令层结果：Ok 走 success 通道，Err 走 error 通道（命令方块依赖这个区分）。
type CmdResult<T> = std::result::Result<T, String>;

// ────────────────────────────── 插件注册表 ──────────────────────────────

/// 一个已加载插件：编译后的词库常驻内存，reload 时整体替换，unload 时丢弃。
#[derive(Clone)]
struct Plugin {
    name: String,
    entry: PathBuf,
    dic: Arc<NebulaDic>,
    entries: usize,
    /// 插件常驻变量作用域：`[f]初始化` / 头部声明的变量留在这里，事件执行时作为父作用域。
    state: Arc<Val>,
}

/// 调试监视：记录上次成功加载 / 重载时的词库指纹，以及最近一次看到的变化（用于防抖）。
#[derive(Clone, Copy, Default)]
struct DebugWatch {
    applied: Option<u64>,
    pending: Option<u64>,
}

#[derive(Default)]
struct Registry {
    loaded: BTreeMap<String, Plugin>,
    /// `/nebula debug` 打开监视的插件：文件变化后自动重载。
    debug: BTreeMap<String, DebugWatch>,
}

static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();

fn registry() -> &'static RwLock<Registry> {
    REGISTRY.get_or_init(|| RwLock::new(Registry::default()))
}

/// 词库执行期间若 panic，锁会被毒化；这里继续用内部值，避免整个模组之后一直不可用。
fn reg_read() -> RwLockReadGuard<'static, Registry> {
    registry().read().unwrap_or_else(|e| e.into_inner())
}

fn reg_write() -> RwLockWriteGuard<'static, Registry> {
    registry().write().unwrap_or_else(|e| e.into_inner())
}

// ────────────────────────────── 目录 / 编译 ──────────────────────────────

fn plugin_root() -> PathBuf {
    match std::env::var(PLUGIN_DIR_ENV) {
        Ok(p) if !p.trim().is_empty() => PathBuf::from(p),
        _ => std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(PLUGIN_DIR),
    }
}

fn validate_name(name: &str) -> CmdResult<()> {
    if name.is_empty() {
        return Err("插件名不能为空".into());
    }
    if name.starts_with('-') {
        return Err(format!("插件名不能以 - 开头（--all 是保留字）：{name}"));
    }
    if name.chars().any(|c| matches!(c, '/' | '\\' | '\0')) || name == ".." || name == "." {
        return Err(format!("非法插件名：{name}（不能含路径分隔符）"));
    }
    Ok(())
}

/// 挑出插件入口词库：main.n 优先；否则允许目录里唯一的一个 .n 文件。
fn plugin_entry(dir: &Path) -> CmdResult<PathBuf> {
    let main = dir.join(ENTRY_FILE);
    if main.is_file() {
        return Ok(main);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case("n"))
        })
        .collect();
    files.sort();
    match files.len() {
        0 => Err(format!("插件目录 {} 没有 main.n 或任何 .n 词库", dir.display())),
        1 => Ok(files.remove(0)),
        _ => Err(format!(
            "插件目录 {} 有多个 .n 文件但缺少 main.n，请补 main.n 作入口（同目录其它 .n 会自动合并）",
            dir.display()
        )),
    }
}

/// 扫描插件根目录，返回 (插件名, 目录)；按名字排序，保证 --all 的输出稳定。
fn scan_plugins() -> Vec<(String, PathBuf)> {
    let root = plugin_root();
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path.is_dir() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            // 隐藏目录与 _ 前缀目录 = 手动禁用
            if name.starts_with('.') || name.starts_with('_') {
                return None;
            }
            Some((name, path))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 只数插件自己声明的词条：`nebula::init()` 之后 dic_funcs 会混入引擎内置函数，
/// 它们不属于本插件，按 source_path 的父目录过滤掉。
fn count_entries(dic: &NebulaDic, dir: &Path) -> usize {
    let declared = dic
        .data
        .dic_funcs
        .values()
        .flatten()
        .filter(|e| Path::new(e.source_path.as_ref()).parent() == Some(dir))
        .count();
    dic.data.dic.len() + declared
}

/// 编译插件：有 main.n 时把目录顶层的 .n 全部合并成同一个词库（函数/类/枚举跨文件共享）；
/// 没有 main.n 时只允许单文件插件，按普通词库编译。
fn load_plugin_dic(dir: &Path, entry: &Path) -> CmdResult<NebulaDic> {
    if entry
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(ENTRY_FILE))
    {
        let build = nebula::imports::build_dic_from_dir(dir).map_err(|e| e.to_string())?;
        Ok(NebulaDic::from_build_value(&entry.to_string_lossy(), build))
    } else {
        NebulaDic::from_file(&entry.to_string_lossy()).map_err(|e| e.to_string())
    }
}

fn compile_plugin(name: &str, dir: &Path) -> CmdResult<Plugin> {
    let entry = plugin_entry(dir)?;
    let dic = load_plugin_dic(dir, &entry)
        .map_err(|e| format!("编译插件 {name}（{}）失败：{e}", entry.display()))?;
    let entries = count_entries(&dic, dir);
    let plugin = Plugin {
        name: name.to_string(),
        entry,
        dic: Arc::new(dic),
        entries,
        state: Val::arc(),
    };
    // 头部与 [f]初始化在插件自己的常驻作用域里跑一次；变量供之后的事件读取。
    for trigger in ["@头部", "初始化"] {
        if let Some(out) = run_plugin_trigger(&plugin, trigger) {
            if !out.is_empty() {
                Logger::get().info(&format!("[星云] 插件 {} 的 {trigger}：{out}", plugin.name));
            }
        }
    }
    Ok(plugin)
}

/// 在插件常驻作用域里执行一个 `[f]` / `[g]` 词条。
fn run_plugin_trigger(plugin: &Plugin, trigger: &str) -> Option<String> {
    if !has_trigger(&plugin.dic, trigger) {
        return None;
    }
    for section in ["函数", "公开函数"] {
        if !has_event(&plugin.dic, section, trigger) {
            continue;
        }
        let out = dic_run_event_with_p(&plugin.dic, section, trigger, plugin.state.clone());
        return Some(one_line(&out));
    }
    None
}

/// `[f]X` / `[g]X` 会落在 dic_funcs 的「函数 / 公开函数」段落；普通触发词落在 data.dic。
fn has_trigger(dic: &NebulaDic, trigger: &str) -> bool {
    if dic.data.dic.iter().any(|e| e.trigger == trigger) {
        return true;
    }
    ["函数", "公开函数"].iter().any(|category| {
        dic.data
            .dic_funcs
            .get(*category)
            .is_some_and(|v| v.iter().any(|e| e.owner.is_none() && e.trigger == trigger))
    })
}

/// `[事件]X` 由 dic_run_event_with_p 按段落名取，必须单独判断段落。
fn has_event(dic: &NebulaDic, section: &str, trigger: &str) -> bool {
    dic.data
        .dic_funcs
        .get(section)
        .is_some_and(|v| v.iter().any(|e| e.trigger == trigger))
}

/// 执行插件的可选生命周期词条：加载 / 重载 / 卸载 / 自检。未定义就跳过。
fn run_hook(plugin: &Plugin, trigger: &str) -> Option<String> {
    let out = run_plugin_trigger(plugin, trigger)?;
    (!out.is_empty()).then_some(out)
}

/// 命令输出 / 广播只取单行，避免把换行塞进 `say` 或命令回显。
fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_string()
}

// ────────────────────────────── 命令解析 ──────────────────────────────

#[derive(Debug, PartialEq, Eq)]
enum Target {
    All,
    One(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    List,
    Check(Target),
    Load(Target),
    Reload(Target),
    Unload(Target),
    Debug(Target),
    Undebug(Target),
}

fn is_all(word: &str) -> bool {
    matches!(word, "--all" | "all" | "*" | "全部" | "所有")
}

fn target_of(word: Option<&str>, default_all: bool) -> CmdResult<Target> {
    match word {
        Some(w) if is_all(w) => Ok(Target::All),
        Some(w) => {
            validate_name(w)?;
            Ok(Target::One(w.to_string()))
        }
        None if default_all => Ok(Target::All),
        None => Err("缺少插件名（或用 --all 指定全部）".into()),
    }
}

fn parse_command(raw: &str) -> CmdResult<Action> {
    let mut words = raw.split_whitespace();
    let Some(verb) = words.next() else {
        return Ok(Action::Help);
    };
    let arg = words.next();
    if words.next().is_some() {
        return Err(format!("参数过多。用法：{USAGE}"));
    }
    let verb = verb.to_ascii_lowercase();
    match verb.as_str() {
        "help" | "帮助" | "?" => Ok(Action::Help),
        "list" | "列表" | "status" => Ok(Action::List),
        "check" | "自检" => Ok(Action::Check(target_of(arg, true)?)),
        "load" | "加载" => Ok(Action::Load(target_of(arg, false)?)),
        // 兼容旧版 `/nebula 重载`：不带参数时重载全部已加载插件。
        "reload" | "重载" => Ok(Action::Reload(target_of(arg, true)?)),
        "unload" | "卸载" => Ok(Action::Unload(target_of(arg, false)?)),
        "debug" | "调试" => Ok(Action::Debug(target_of(arg, false)?)),
        "undebug" | "取消调试" => Ok(Action::Undebug(target_of(arg, false)?)),
        other => Err(format!("未知子命令「{other}」。用法：{USAGE}")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Load,
    Reload,
    Unload,
}

impl Op {
    fn label(self) -> &'static str {
        match self {
            Op::Load => "加载",
            Op::Reload => "重载",
            Op::Unload => "卸载",
        }
    }
}

fn execute(action: Action) -> CmdResult<String> {
    match action {
        Action::Help => Ok(format!(
            "星云插件：{USAGE}；仅管理员；插件目录 {}/<名字>/，一个文件夹一个插件",
            plugin_root().display()
        )),
        Action::List => Ok(list_plugins()),
        Action::Check(t) => Ok(check_plugins(t)),
        Action::Load(t) => apply(Op::Load, t),
        Action::Reload(t) => apply(Op::Reload, t),
        Action::Unload(t) => apply(Op::Unload, t),
        Action::Debug(t) => watch_debug(t, true),
        Action::Undebug(t) => watch_debug(t, false),
    }
}

fn loaded_by_target(target: &Target) -> Vec<Plugin> {
    let reg = reg_read();
    match target {
        Target::All => reg.loaded.values().cloned().collect(),
        Target::One(name) => reg.loaded.get(name).cloned().into_iter().collect(),
    }
}

fn list_plugins() -> String {
    let found = scan_plugins();
    let reg = reg_read();
    if found.is_empty() && reg.loaded.is_empty() {
        return format!(
            "插件目录 {} 下没有插件：新建 nebula/<名字>/main.n 后用 /nebula load --all",
            plugin_root().display()
        );
    }
    let mut parts = Vec::new();
    for (name, dir) in &found {
        let state = match reg.loaded.get(name) {
            Some(p) => format!(
                "已加载·{}词条{}",
                p.entries,
                if reg.debug.contains_key(name) {
                    "·调试中"
                } else {
                    ""
                }
            ),
            None => match plugin_entry(dir) {
                Ok(_) => "未加载".to_string(),
                Err(e) => format!("不可用（{e}）"),
            },
        };
        parts.push(format!("{name}[{state}]"));
    }
    for name in reg.loaded.keys() {
        if !found.iter().any(|(n, _)| n == name) {
            parts.push(format!("{name}[已加载·目录缺失]"));
        }
    }
    format!(
        "插件 已加载{}/共{}：{}",
        reg.loaded.len(),
        found.len(),
        parts.join("，")
    )
}

fn check_plugins(target: Target) -> String {
    let plugins = loaded_by_target(&target);
    if plugins.is_empty() {
        return "没有已加载的插件（先 /nebula load --all）".into();
    }
    let parts: Vec<String> = plugins
        .iter()
        .map(|p| {
            let out = run_hook(p, "自检").unwrap_or_else(|| "通过（未定义 [f]自检）".into());
            format!("{}: {}", p.name, out)
        })
        .collect();
    one_line(&parts.join(" | "))
}

/// 单个插件的一次生命周期操作。Ok(None) 表示「状态已满足，跳过」。
fn apply_one(op: Op, name: &str) -> CmdResult<Option<String>> {
    validate_name(name)?;
    match op {
        Op::Load => {
            if reg_read().loaded.contains_key(name) {
                return Ok(None);
            }
            let (_, dir) = scan_plugins()
                .into_iter()
                .find(|(n, _)| n == name)
                .ok_or_else(|| {
                    format!(
                        "找不到插件「{name}」：目录 {}/<名字>/ 不存在或被禁用",
                        plugin_root().display()
                    )
                })?;
            let plugin = compile_plugin(name, &dir)?;
            reg_write().loaded.insert(name.to_string(), plugin.clone());
            reset_watch_baseline(name, &dir);
            let hook = run_hook(&plugin, "加载")
                .map(|s| format!("（{s}）"))
                .unwrap_or_default();
            Ok(Some(format!(
                "已加载 {name}（{} 词条，{}）{hook}",
                plugin.entries,
                plugin.entry.display()
            )))
        }
        Op::Reload => {
            let old = reg_read()
                .loaded
                .get(name)
                .cloned()
                .ok_or_else(|| format!("插件 {name} 未加载：请先 /nebula load {name}"))?;
            let dir = old
                .entry
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            // 先编译成功再替换：词库写坏时旧版本继续可用，不会被清空。
            let plugin = compile_plugin(name, &dir)?;
            reg_write().loaded.insert(name.to_string(), plugin.clone());
            reset_watch_baseline(name, &dir);
            let hook = run_hook(&plugin, "重载")
                .map(|s| format!("（{s}）"))
                .unwrap_or_default();
            Ok(Some(format!(
                "已重载 {name}（{} 词条）{hook}",
                plugin.entries
            )))
        }
        Op::Unload => {
            let plugin = {
                let mut reg = reg_write();
                reg.debug.remove(name);
                reg.loaded.remove(name)
            };
            match plugin {
                None => Ok(None),
                Some(p) => {
                    let hook = run_hook(&p, "卸载")
                        .map(|s| format!("（{s}）"))
                        .unwrap_or_default();
                    Ok(Some(format!("已卸载 {name}{hook}")))
                }
            }
        }
    }
}

/// 统一处理单个目标 / --all：--all 逐个执行，失败不中断，最后汇总。
fn apply(op: Op, target: Target) -> CmdResult<String> {
    let names: Vec<String> = match &target {
        Target::One(name) => vec![name.clone()],
        Target::All => match op {
            // load --all 扫磁盘上的全部插件；reload/unload --all 只作用于已加载的。
            Op::Load => scan_plugins().into_iter().map(|(n, _)| n).collect(),
            Op::Reload | Op::Unload => reg_read().loaded.keys().cloned().collect(),
        },
    };
    let mut done: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    for name in &names {
        match apply_one(op, name) {
            Ok(Some(msg)) => done.push(msg),
            Ok(None) => skipped += 1,
            Err(e) => failed.push(e),
        }
    }
    if matches!(target, Target::One(_)) {
        if let Some(e) = failed.first() {
            return Err(e.clone());
        }
        return Ok(done
            .first()
            .cloned()
            .unwrap_or_else(|| format!("插件 {name} 无需{label}（状态已满足）", name = names[0], label = op.label())));
    }
    let mut summary = format!("{} --all：成功 {} 个", op.label(), done.len());
    if skipped > 0 {
        summary.push_str(&format!("，跳过 {skipped} 个"));
    }
    if !failed.is_empty() {
        summary.push_str(&format!("，失败 {} 个：{}", failed.len(), failed.join("；")));
    }
    Ok(one_line(&summary))
}

// ────────────────────────────── 调试 / 热更新 ──────────────────────────────

/// 插件目录指纹：顶层 .n 的文件名与内容。内容参与哈希，编辑器保留 mtime 时也能发现改动。
fn plugin_fingerprint(dir: &Path) -> Option<u64> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case("n"))
        })
        .collect();
    files.sort();
    let mut hasher = DefaultHasher::new();
    for path in files {
        path.file_name()?.to_string_lossy().hash(&mut hasher);
        let data = std::fs::read(&path).ok()?;
        data.len().hash(&mut hasher);
        data.hash(&mut hasher);
    }
    Some(hasher.finish())
}

/// `/nebula debug` / `undebug`：开启 / 关闭指定插件的文件监视；`--all` 作用于全部已加载插件。
fn watch_debug(target: Target, enable: bool) -> CmdResult<String> {
    let names: Vec<String> = match &target {
        Target::One(name) => vec![name.clone()],
        Target::All => reg_read().loaded.keys().cloned().collect(),
    };
    let mut done: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    for name in &names {
        match watch_one(name, enable) {
            Ok(Some(msg)) => done.push(msg),
            Ok(None) => skipped += 1,
            Err(e) => failed.push(e),
        }
    }
    if matches!(target, Target::One(_)) {
        if let Some(e) = failed.first() {
            return Err(e.clone());
        }
        return Ok(done.first().cloned().unwrap_or_else(|| {
            format!(
                "插件 {} 无需{}（状态已满足）",
                names[0],
                if enable { "开启调试" } else { "关闭调试" }
            )
        }));
    }
    let mut summary = format!(
        "{} --all：成功 {} 个",
        if enable { "调试" } else { "取消调试" },
        done.len()
    );
    if skipped > 0 {
        summary.push_str(&format!("，跳过 {skipped} 个"));
    }
    if !failed.is_empty() {
        summary.push_str(&format!("，失败 {} 个：{}", failed.len(), failed.join("；")));
    }
    Ok(one_line(&summary))
}

/// 单个插件的调试开关。`Ok(None)` 表示状态已满足。
fn watch_one(name: &str, enable: bool) -> CmdResult<Option<String>> {
    validate_name(name)?;
    let (dir, watched) = {
        let reg = reg_read();
        let dir = reg
            .loaded
            .get(name)
            .and_then(|p| p.entry.parent().map(Path::to_path_buf));
        (dir, reg.debug.contains_key(name))
    };
    if !enable {
        if reg_write().debug.remove(name).is_none() {
            return Ok(None);
        }
        return Ok(Some(format!("已取消调试 {name}，不再自动热更新")));
    }
    let dir = dir.ok_or_else(|| format!("插件 {name} 未加载：请先 /nebula load {name}"))?;
    if watched {
        return Ok(None);
    }
    let watch = DebugWatch {
        applied: plugin_fingerprint(&dir),
        pending: None,
    };
    reg_write().debug.insert(name.to_string(), watch);
    Ok(Some(format!("已开启调试 {name}：修改 .n 后自动热更新")))
}

/// 手动加载 / 重载成功后对齐调试基线，避免下一次轮询重复重载。
fn reset_watch_baseline(name: &str, dir: &Path) {
    let fp = plugin_fingerprint(dir);
    if let Some(w) = reg_write().debug.get_mut(name) {
        w.applied = fp;
        w.pending = None;
    }
}

/// tick 里周期性检查调试插件：文件稳定变化一次后自动重载（先观察一轮，躲开编辑器半写状态）。
fn poll_debug_watches() {
    let watched: Vec<(String, PathBuf)> = {
        let reg = reg_read();
        reg.debug
            .keys()
            .filter_map(|name| {
                let dir = reg.loaded.get(name)?.entry.parent()?.to_path_buf();
                Some((name.clone(), dir))
            })
            .collect()
    };
    for (name, dir) in watched {
        let Some(fp) = plugin_fingerprint(&dir) else {
            continue;
        };
        let ready = {
            let mut reg = reg_write();
            match reg.debug.get_mut(&name) {
                None => false,
                Some(w) if w.applied == Some(fp) => {
                    w.pending = None;
                    false
                }
                Some(w) if w.pending == Some(fp) => true,
                Some(w) => {
                    w.pending = Some(fp);
                    false
                }
            }
        };
        if !ready {
            continue;
        }
        match apply_one(Op::Reload, &name) {
            Ok(Some(msg)) => {
                let text = format!("[星云] {msg}");
                Logger::get().info(&text);
                notify_players(&text);
            }
            Ok(None) => {}
            Err(e) => {
                let text = format!("[星云] 插件 {name} 热更新失败，保留旧版本：{e}");
                Logger::get().error(&text);
                notify_players(&text);
            }
        }
        // 成功或失败都把基线推到本次内容：失败内容不每秒重试刷屏，下次保存再试。
        if let Some(w) = reg_write().debug.get_mut(&name) {
            w.applied = Some(fp);
            w.pending = None;
        }
    }
}

// ────────────────────────────── 全局对象 `mc` ──────────────────────────────

type HookResult = std::result::Result<Value, EngineError>;

/// 把世界方法表发布成注入类 `mc` 与进程级系统变量 `mc`。
/// 系统变量会让词库直接 `$mc.取方块 …$` 即可用，无需 `$new`、无需 `$引入`。
fn publish_mc(methods: HashMap<String, NasFunc>) {
    imports::register_injected_class("mc", methods.clone());
    let local_value = Val::arc();
    local_value.set_class_name(Some("mc".to_string()));
    let instance = Arc::new(DicClass {
        local_value,
        dic_funcs: Arc::new(HashMap::new()),
        fn_map: Arc::new(methods),
    });
    set_system_var("mc", Value::Class(instance));
    // 事件注入的「方块」对象（字段 + 取相邻方块方法）也在这里注册。
    block_class();
}

/// 当前方块对象对应的坐标，供 `$方块.取相邻方块$` 使用。
static CURRENT_BLOCK: OnceLock<RwLock<Option<(i32, i32, i32, i32)>>> = OnceLock::new();

fn current_block_slot() -> &'static RwLock<Option<(i32, i32, i32, i32)>> {
    CURRENT_BLOCK.get_or_init(|| RwLock::new(None))
}

fn current_block() -> Option<(i32, i32, i32, i32)> {
    *current_block_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

/// 事件注入的「方块」对象：字段随方块破坏事件刷新，方法按当前方块坐标工作。
fn block_class() -> &'static Arc<DicClass> {
    static INSTANCE: OnceLock<Arc<DicClass>> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let mut methods: HashMap<String, NasFunc> = HashMap::new();
        // 取相邻方块 [扫描预算] → 26 邻域非空气方块列表
        methods.insert(
            "取相邻方块".into(),
            hook(|d| {
                let budget = scan_budget(&d.string(1));
                let items = current_block()
                    .map(|(dim, x, y, z)| neighbor_items(dim, x, y, z, budget))
                    .unwrap_or_default();
                ok_str(format!("[{}]", items.join(",")))
            }),
        );
        let local_value = Val::arc();
        local_value.set_class_name(Some("方块".to_string()));
        let instance = Arc::new(DicClass {
            local_value,
            dic_funcs: Arc::new(HashMap::new()),
            fn_map: Arc::new(methods),
        });
        set_system_var("方块", Value::Class(instance.clone()));
        instance
    })
}

/// 扫描预算：缺省 64，夹在 1..4096。
fn scan_budget(s: &str) -> usize {
    s.trim().parse::<i64>().unwrap_or(64).clamp(1, 4096) as usize
}

/// 方块对象（`{"维度":..,"x":..,"y":..,"z":..}`）→ 坐标；缺维度时沿用当前事件的维度。
fn block_pos_from_json(spec: &str) -> Option<(i32, i32, i32, i32)> {
    let v = NbtValue::parse(spec.trim()).ok()?;
    let x = v.path("x").and_then(NbtValue::as_i32)?;
    let y = v.path("y").and_then(NbtValue::as_i32)?;
    let z = v.path("z").and_then(NbtValue::as_i32)?;
    let dim = v
        .path("维度")
        .and_then(NbtValue::as_i32)
        .or_else(|| current_block().map(|(d, _, _, _)| d))
        .unwrap_or(0);
    Some((dim, x, y, z))
}

/// 26 邻域非空气方块列表；`budget` 限制最多读多少格。
fn neighbor_items(dim: i32, x: i32, y: i32, z: i32, budget: usize) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let mut reads = 0usize;
    'outer: for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                if reads >= budget {
                    break 'outer;
                }
                reads += 1;
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                let Ok(info) = Block::at(dim, nx, ny, nz).read() else {
                    continue;
                };
                if info.name == "minecraft:air" {
                    continue;
                }
                items.push(format!(
                    "{{\"名称\":{},\"维度\":{dim},\"x\":{nx},\"y\":{ny},\"z\":{nz}}}",
                    json_str(&info.name)
                ));
            }
        }
    }
    items
}

/// 用方块破坏事件的数据刷新「方块」对象字段（坐标同时留给 `$方块.取相邻方块$`）。
fn update_block_object(dim: i32, x: i32, y: i32, z: i32, name: &str) {
    let inst = block_class();
    let block = Block::at(dim, x, y, z);
    let info = block.read().ok();
    let block_name = {
        let n = name.trim();
        if n.is_empty() {
            info.as_ref().map(|i| i.name.clone()).unwrap_or_default()
        } else {
            n.to_string()
        }
    };
    let tags = block.tags().unwrap_or_default();
    let fields = [
        ("名称", Value::Str(block_name)),
        ("维度", Value::Int(dim as i64)),
        ("x", Value::Int(x as i64)),
        ("y", Value::Int(y as i64)),
        ("z", Value::Int(z as i64)),
        ("坐标", Value::Str(coord_json(x as f64, y as f64, z as f64, Some(dim)))),
        (
            "数据",
            Value::Str(info.as_ref().map(|i| i.snbt.clone()).unwrap_or_default()),
        ),
        (
            "标签",
            Value::Str(format!(
                "[{}]",
                tags.iter().map(|t| json_str(t)).collect::<Vec<_>>().join(",")
            )),
        ),
        (
            "生物群系",
            Value::Str(World::get().biome(dim, x, y, z).unwrap_or_default()),
        ),
    ];
    for (key, value) in fields {
        inst.local_value.set(key, value);
    }
    *current_block_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some((dim, x, y, z));
}

/// 清掉「方块」对象的字段，避免聊天等非方块事件读到上一次的方块。
fn clear_block_object() {
    let inst = block_class();
    for key in [
        "名称",
        "维度",
        "x",
        "y",
        "z",
        "坐标",
        "数据",
        "标签",
        "生物群系",
    ] {
        inst.local_value.set(key, Value::Str(String::new()));
    }
    *current_block_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}


fn ok_empty() -> HookResult {
    Ok(Value::Str(String::new()))
}

fn ok_str(s: impl Into<String>) -> HookResult {
    Ok(Value::Str(s.into()))
}

/// 取第 i 个参数为整数；缺失或非数字按 0。
fn arg_i64(d: &DicInputs, i: usize) -> i64 {
    d.string(i).trim().parse().unwrap_or(0)
}

fn arg_i32(d: &DicInputs, i: usize) -> i32 {
    arg_i64(d, i) as i32
}

fn arg_f64(d: &DicInputs, i: usize) -> f64 {
    d.string(i).trim().parse().unwrap_or(0.0)
}

/// 维度 + X/Y/Z 四参数 → (维度, (x, y, z))。
fn arg_pos(d: &DicInputs) -> (i32, (i32, i32, i32)) {
    (
        arg_i32(d, 1),
        (arg_i32(d, 2), arg_i32(d, 3), arg_i32(d, 4)),
    )
}

/// JSON 字符串字面量（带引号）。
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// JSON 数字：整数值不带小数点。
fn json_num(v: f64) -> String {
    if v.fract() == 0.0 && v.is_finite() {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// 坐标对象 `{"x":..,"y":..,"z":..}`；带维度时追加 `"维度"`。
fn coord_json(x: f64, y: f64, z: f64, dim: Option<i32>) -> String {
    let mut s = format!(
        "{{\"x\":{},\"y\":{},\"z\":{}",
        json_num(x),
        json_num(y),
        json_num(z)
    );
    if let Some(dim) = dim {
        s.push_str(&format!(",\"维度\":{dim}"));
    }
    s.push('}');
    s
}

fn weather_of(s: &str) -> Option<Weather> {
    match s {
        "晴" | "晴天" | "clear" | "0" => Some(Weather::Clear),
        "雨" | "下雨" | "rain" | "1" => Some(Weather::Rain),
        "雷" | "雷雨" | "thunder" | "2" => Some(Weather::Thunder),
        _ => None,
    }
}

fn game_rule_text(v: &GameRuleValue) -> String {
    match v {
        GameRuleValue::Bool(b) => b.to_string(),
        GameRuleValue::Int(n) => n.to_string(),
        GameRuleValue::Float(f) => json_num(*f),
    }
}

/// 把闭包包成注入函数，省掉每处 `Arc::new(..) as NasFunc`。
fn hook(f: impl Fn(&mut DicInputs) -> HookResult + Send + Sync + 'static) -> NasFunc {
    Arc::new(f)
}

/// 是/否 文本（也接受 真/假、开/关、true/false、1/0）。
fn yes(s: &str) -> bool {
    matches!(s.trim(), "是" | "真" | "开" | "true" | "1" | "on")
}

fn permission_of(s: &str) -> Option<PlayerPermission> {
    match s.trim() {
        "访客" | "visitor" | "0" => Some(PlayerPermission::Visitor),
        "成员" | "member" | "1" => Some(PlayerPermission::Member),
        "管理员" | "operator" | "op" | "2" => Some(PlayerPermission::Operator),
        "自定义" | "custom" | "3" => Some(PlayerPermission::Custom),
        _ => None,
    }
}

fn permission_label(p: PlayerPermission) -> &'static str {
    match p {
        PlayerPermission::Visitor => "访客",
        PlayerPermission::Member => "成员",
        PlayerPermission::Operator => "管理员",
        PlayerPermission::Custom => "自定义",
    }
}

fn difficulty_of(s: &str) -> Option<Difficulty> {
    match s.trim() {
        "和平" | "peaceful" | "0" => Some(Difficulty::Peaceful),
        "简单" | "easy" | "1" => Some(Difficulty::Easy),
        "普通" | "normal" | "2" => Some(Difficulty::Normal),
        "困难" | "hard" | "3" => Some(Difficulty::Hard),
        _ => None,
    }
}

fn difficulty_label(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Peaceful => "和平",
        Difficulty::Easy => "简单",
        Difficulty::Normal => "普通",
        Difficulty::Hard => "困难",
    }
}

fn ability_of(s: &str) -> Option<Ability> {
    match s.trim() {
        "建造" | "build" => Some(Ability::Build),
        "挖掘" | "mine" => Some(Ability::Mine),
        "门与开关" | "doors" => Some(Ability::DoorsAndSwitches),
        "打开容器" | "containers" => Some(Ability::OpenContainers),
        "攻击玩家" | "attack_players" => Some(Ability::AttackPlayers),
        "攻击生物" | "attack_mobs" => Some(Ability::AttackMobs),
        "管理员" | "operator" => Some(Ability::Operator),
        "传送" | "teleport" => Some(Ability::Teleport),
        "无敌" | "invulnerable" => Some(Ability::Invulnerable),
        "飞行" | "flying" => Some(Ability::Flying),
        "可飞行" | "mayfly" => Some(Ability::MayFly),
        "瞬间建造" | "instabuild" => Some(Ability::Instabuild),
        "闪电" | "lightning" => Some(Ability::Lightning),
        "飞行速度" | "fly_speed" => Some(Ability::FlySpeed),
        "行走速度" | "walk_speed" => Some(Ability::WalkSpeed),
        "禁言" | "muted" => Some(Ability::Muted),
        "世界建造者" | "world_builder" => Some(Ability::WorldBuilder),
        "穿墙" | "noclip" => Some(Ability::NoClip),
        "特权建造者" | "privileged_builder" => Some(Ability::PrivilegedBuilder),
        "垂直飞行速度" | "vertical_fly_speed" => Some(Ability::VerticalFlySpeed),
        _ => None,
    }
}

/// 物品名 + 数量（缺省 1）→ 物品；物品名为空返回 None。
fn item_arg(d: &DicInputs, name_i: usize, count_i: usize) -> Option<ItemStack> {
    let name = d.string(name_i);
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let count = d.string(count_i).trim().parse::<u8>().unwrap_or(1).max(1);
    Some(ItemStack::create(name, count))
}

/// 物品字段（不含外层花括号）。
fn item_fields(item: &ItemStack) -> String {
    let name = item.type_name().unwrap_or_default();
    let count = item.count().unwrap_or(0);
    let mut s = format!("\"名称\":{},\"数量\":{count}", json_str(&name));
    if let Ok(dmg) = item.damage() {
        s.push_str(&format!(",\"耐久\":{dmg}"));
    }
    if let Ok(max) = item.max_damage() {
        s.push_str(&format!(",\"最大耐久\":{max}"));
    }
    s
}

/// 物品 → `{"名称":..,"数量":..,"耐久":..,"最大耐久":..}`。
fn item_json(item: &ItemStack) -> String {
    format!("{{{}}}", item_fields(item))
}

/// 玩家状态对象：身份 / 位置 / 模式 / 数值 / 手持 / 背包 / 装备。
/// 离线时只给名称与 `"在线":"否"`，不返回一套全 0 的假数据。
/// `sneaking` 为 `Some` 时用它覆盖缓存的潜行状态（事件 payload 比事件缓存更新）。
fn player_state_json(player: &Player, name: &str, sneaking: Option<bool>) -> String {
    let mut f: Vec<String> = Vec::new();
    let real_name = player
        .real_name()
        .unwrap_or_else(|_| name.trim().to_string());
    f.push(format!("\"名称\":{}", json_str(&real_name)));
    if let Ok(uuid) = player.uuid() {
        if !uuid.is_empty() {
            f.push(format!("\"uuid\":{}", json_str(&uuid)));
        }
    }
    if let Ok(xuid) = player.xuid() {
        if !xuid.is_empty() {
            // uid 是 xuid 的短别名，词库想按「唯一 id」取时不用记两个名字。
            f.push(format!("\"xuid\":{}", json_str(&xuid)));
            f.push(format!("\"uid\":{}", json_str(&xuid)));
        }
    }
    let Ok(((x, y, z), dim)) = player.position() else {
        f.push("\"在线\":\"否\"".to_string());
        return format!("{{{}}}", f.join(","));
    };
    f.push("\"在线\":\"是\"".to_string());
    f.push(format!("\"维度\":{dim}"));
    f.push(format!(
        "\"x\":{},\"y\":{},\"z\":{}",
        json_num(x),
        json_num(y),
        json_num(z)
    ));
    f.push(format!("\"坐标\":{}", coord_json(x, y, z, Some(dim))));
    if let Ok(mode) = player.game_type() {
        f.push(format!("\"模式\":{}", json_str(mode_label(mode))));
    }
    f.push(format!(
        "\"潜行\":{}",
        json_str(bool_label(sneaking.unwrap_or_else(|| is_sneaking(&real_name))))
    ));
    if let Ok(p) = player.permission_level() {
        f.push(format!("\"权限\":{}", json_str(permission_label(p))));
    }
    if let Ok(v) = player.level() {
        f.push(format!("\"等级\":{v}"));
    }
    if let Ok(v) = player.experience() {
        f.push(format!("\"经验\":{}", json_num(v)));
    }
    if let Ok(v) = player.hunger() {
        f.push(format!("\"饥饿\":{}", json_num(v)));
    }
    if let Ok(v) = player
        .as_entity()
        .and_then(|e| e.attribute("minecraft:health"))
    {
        f.push(format!("\"血量\":{}", json_num(v)));
    }
    let item_or_empty = |item: Option<ItemStack>| {
        item.filter(|i| !i.is_null().unwrap_or(false))
            .map(|i| item_json(&i))
            .unwrap_or_else(|| "{}".to_string())
    };
    f.push(format!(
        "\"手持物品\":{}",
        item_or_empty(player.carried_item().ok())
    ));
    f.push(format!(
        "\"副手物品\":{}",
        item_or_empty(player.offhand().ok())
    ));
    // 背包只列非空格；槽位号就是下标，客户端槽位可直接对得上。
    let mut slots: Vec<String> = Vec::new();
    if let Ok(items) = player.inventory().items() {
        for (slot, item) in items.iter().enumerate() {
            if item.is_null().unwrap_or(true) {
                continue;
            }
            slots.push(format!("{{\"槽位\":{slot},{}}}", item_fields(item)));
        }
    }
    f.push(format!("\"背包\":[{}]", slots.join(",")));
    let equip: Vec<String> = player
        .equipment()
        .unwrap_or_default()
        .iter()
        .map(|(slot, item)| format!("{{\"槽位\":{slot},\"物品\":{}}}", item_json(item)))
        .collect();
    f.push(format!("\"装备\":[{}]", equip.join(",")));
    format!("{{{}}}", f.join(","))
}

/// 玩家名或唯一 uid（xuid）→ 玩家句柄：名字查不到且参数全为数字时按 xuid 再查一次。
fn player_by_name_or_uid(key: &str) -> Player {
    let key = key.trim();
    let player = Player::by_name(key);
    if player.is_online() || key.is_empty() || !key.chars().all(|c| c.is_ascii_digit()) {
        return player;
    }
    Player::by_xuid(key)
}

/// 方块状态对象：名称 / 维度 / 坐标 / 完整数据 / 标签 / 生物群系。
/// `name` 非空时优先用它当名称（事件 payload 里的方块名比事件触发后再读更可靠）。
fn block_state_json(dim: i32, x: i32, y: i32, z: i32, name: Option<&str>) -> String {
    let block = Block::at(dim, x, y, z);
    let info = block.read().ok();
    let block_name = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| info.as_ref().map(|i| i.name.clone()))
        .unwrap_or_default();
    let tags = block.tags().unwrap_or_default();
    format!(
        "{{\"名称\":{},\"维度\":{dim},\"x\":{x},\"y\":{y},\"z\":{z},\"坐标\":{},\"数据\":{},\"标签\":[{}],\"生物群系\":{}}}",
        json_str(&block_name),
        coord_json(x as f64, y as f64, z as f64, Some(dim)),
        json_str(info.as_ref().map(|i| i.snbt.as_str()).unwrap_or("")),
        tags.iter().map(|t| json_str(t)).collect::<Vec<_>>().join(","),
        json_str(&World::get().biome(dim, x, y, z).unwrap_or_default())
    )
}

/// 给手持工具扣 `blocks` 点耐久并同步客户端；返回实际扣掉的点数。
fn wear_tool(player: &Player, blocks: i32) -> i32 {
    let Ok(slot) = player.selected_slot() else {
        return 0;
    };
    let Ok(mut item) = player.carried_item() else {
        return 0;
    };
    if !item.has_durability().unwrap_or(false) || item.is_unbreakable().unwrap_or(false) {
        return 0;
    }
    if item.hurt_and_break(blocks).is_err() || player.set_item(slot, &item).is_err() {
        return 0;
    }
    // set_item 只改服务端副本，必须刷新背包，否则客户端还显示旧耐久。
    let _ = player.inventory().refresh();
    blocks
}

fn parse_mode(s: &str) -> Option<GameMode> {
    match s {
        "创造" | "creative" | "1" => Some(GameMode::Creative),
        "生存" | "survival" | "0" => Some(GameMode::Survival),
        "冒险" | "adventure" | "2" => Some(GameMode::Adventure),
        "旁观" | "spectator" | "6" => Some(GameMode::Spectator),
        _ => None,
    }
}

fn mode_label(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "生存",
        GameMode::Creative => "创造",
        GameMode::Adventure => "冒险",
        GameMode::Spectator => "旁观",
    }
}

thread_local! {
    /// 词库调用 `$mc.取消事件$` 后置位；事件回调跑完据此撤销事件。
    static CANCEL_EVENT: Cell<bool> = const { Cell::new(false) };
}

/// 把游戏能力作为原子函数注册为全局对象 `mc`，词库直接 `$mc.方法 …$` 调用。
/// 方法只读参数、无状态；查询类返回字符串，动作类一律返回空串（避免被当成广播文本）。
fn register_real_hooks() {
    publish_mc(mc_methods());
}

/// `mc` 的全部方法表：方块 / 坐标 / 玩家 / 世界 / 实体 / 交互。
fn mc_methods() -> HashMap<String, NasFunc> {
    let mut m: HashMap<String, NasFunc> = HashMap::new();

    // ── 方块 ──

    // 取方块 维度 X Y Z → 方块名（读取失败为空串）
    m.insert(
        "取方块".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            ok_str(
                Block::at(dim, x, y, z)
                    .read()
                    .map(|i| i.name)
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 取方块数据 维度 X Y Z → 完整 SNBT（读取失败为空串）
    m.insert(
        "取方块数据".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            ok_str(
                Block::at(dim, x, y, z)
                    .read()
                    .map(|i| i.snbt)
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 获取方块 维度 X Y Z → 方块状态对象（名称 / 坐标 / 数据 / 标签 / 生物群系）
    m.insert(
        "获取方块".into(),
        hook(|d| {
            let (dim, (x, y, z)) = arg_pos(d);
            ok_str(block_state_json(dim, x, y, z, None))
        }),
    );

    // 取相邻方块 方块数据 [扫描预算] → 26 邻域非空气方块列表（预算缺省 64）
    m.insert(
        "取相邻方块".into(),
        hook(|d| {
            let budget = scan_budget(&d.string(2));
            let items = block_pos_from_json(&d.string(1))
                .map(|(dim, x, y, z)| neighbor_items(dim, x, y, z, budget))
                .unwrap_or_default();
            ok_str(format!("[{}]", items.join(",")))
        }),
    );

    // 设方块 维度 X Y Z 方块名/SNBT
    m.insert(
        "设方块".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            let spec = d.string(5);
            if !spec.is_empty() {
                let _ = Block::at(dim, x, y, z).set(&spec);
            }
            ok_empty()
        }) as NasFunc,
    );

    // 破坏方块 维度 X Y Z（按游戏破坏流程设空气并掉落）
    m.insert(
        "破坏方块".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            // Pier 的 Block::popResource 在当前宿主上返回成功却不生成掉落物，
            // 改用 setblock 的 destroy 模式，让游戏自己按方块掉落表生成物品。
            let dimension = match dim {
                0 => Some("overworld".to_string()),
                1 => Some("nether".to_string()),
                2 => Some("the_end".to_string()),
                d if d > 0 => levilamina::dimensions::list()
                    .into_iter()
                    .find(|x| x.dim == d)
                    .map(|x| x.name),
                _ => None,
            };
            let Some(dimension) = dimension else {
                return ok_empty();
            };
            let command =
                format!("execute in {dimension} run setblock {x} {y} {z} minecraft:air destroy");
            if Host::get().execute_command(&command).is_err() {
                // 命令失败时至少把方块清掉，避免连锁卡住。
                let _ = Block::at(dim, x, y, z).set("minecraft:air");
            }
            ok_empty()
        }) as NasFunc,
    );

    // 取生物群系 维度 X Y Z → 群系名（读取失败为空串）
    m.insert(
        "取生物群系".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            ok_str(World::get().biome(dim, x, y, z).unwrap_or_default())
        }) as NasFunc,
    );

    // ── 坐标 ──

    // 取玩家坐标 玩家 → {"x":..,"y":..,"z":..,"维度":..}（离线返回 {}）
    m.insert(
        "取玩家坐标".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let json = Player::by_name(&d.string(1))
                .position()
                .map(|((x, y, z), dim)| coord_json(x, y, z, Some(dim)))
                .unwrap_or_else(|_| "{}".to_string());
            ok_str(json)
        }) as NasFunc,
    );

    // 取复活点坐标 → {"x":..,"y":..,"z":..,"维度":0}（世界未就绪返回 {}）
    m.insert(
        "取复活点坐标".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            let json = World::get()
                .default_spawn()
                .map(|(x, y, z)| coord_json(x as f64, y as f64, z as f64, Some(0)))
                .unwrap_or_else(|_| "{}".to_string());
            ok_str(json)
        }) as NasFunc,
    );

    // 设复活点 X Y Z
    m.insert(
        "设复活点".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = World::get().set_default_spawn(arg_i32(d, 1), arg_i32(d, 2), arg_i32(d, 3));
            ok_empty()
        }) as NasFunc,
    );

    // ── 玩家 ──

    // 取玩家状态 玩家名/xuid → 身份 / 位置 / 模式 / 数值 / 手持 / 背包 / 装备 的状态对象（离线为 {"名称":..,"在线":"否"}）
    m.insert(
        "取玩家状态".into(),
        hook(|d| {
            let key = d.string(1);
            ok_str(player_state_json(&player_by_name_or_uid(&key), &key, None))
        }),
    );

    // 取玩家列表 → [{"名称":..,"x":..,"y":..,"z":..,"维度":..}]，缺失坐标的项省略对应键
    m.insert(
        "取玩家列表".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            let items: Vec<String> = Player::list()
                .iter()
                .map(|p| {
                    let mut s = format!("{{\"名称\":{}", json_str(&p.name));
                    if let Some((x, y, z)) = p.pos {
                        s.push_str(&format!(
                            ",\"x\":{},\"y\":{},\"z\":{}",
                            json_num(x),
                            json_num(y),
                            json_num(z)
                        ));
                    }
                    if let Some(dim) = p.dimension {
                        s.push_str(&format!(",\"维度\":{dim}"));
                    }
                    s.push('}');
                    s
                })
                .collect();
            ok_str(format!("[{}]", items.join(",")))
        }) as NasFunc,
    );

    // 传送玩家 玩家 维度 X Y Z
    m.insert(
        "传送玩家".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let name = d.string(1);
            let dim = arg_i32(d, 2);
            let (x, y, z) = (arg_f64(d, 3), arg_f64(d, 4), arg_f64(d, 5));
            let _ = Player::by_name(&name).teleport(dim, x, y, z);
            ok_empty()
        }) as NasFunc,
    );

    // 设置模式 模式 玩家
    m.insert(
        "设置模式".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let player = d.string(2);
            if let Some(mode) = parse_mode(&d.string(1)) {
                let _ = Player::by_name(&player).set_gamemode(mode);
            }
            ok_empty()
        }) as NasFunc,
    );

    // 取玩家模式 玩家 → 生存 / 创造 / 冒险 / 旁观（离线为空串）
    m.insert(
        "取玩家模式".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            ok_str(
                Player::by_name(&d.string(1))
                    .game_type()
                    .map(mode_label)
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 取玩家血量 玩家 → 数值（离线为空串）
    m.insert(
        "取玩家血量".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let hp = Player::by_name(&d.string(1))
                .as_entity()
                .and_then(|e| e.attribute("minecraft:health"));
            ok_str(hp.map(json_num).unwrap_or_default())
        }) as NasFunc,
    );

    // 扣耐久 N 玩家
    m.insert(
        "扣耐久".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let player = Player::by_name(&d.string(2));
            let _ = wear_tool(&player, arg_i32(d, 1));
            ok_empty()
        }) as NasFunc,
    );

    // ── 世界 ──

    // 取时间 → 世界时刻（tick，读取失败为空串）
    m.insert(
        "取时间".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            ok_str(
                World::get()
                    .time()
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 设时间 时刻
    m.insert(
        "设时间".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = World::get().set_time(arg_i64(d, 1));
            ok_empty()
        }) as NasFunc,
    );

    // 设天气 晴|雨|雷（也接受 clear/rain/thunder 与 0/1/2）
    m.insert(
        "设天气".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            if let Some(w) = weather_of(&d.string(1)) {
                let _ = World::get().set_weather(w);
            }
            ok_empty()
        }) as NasFunc,
    );

    // 取种子 → 世界种子（读取失败为空串）
    m.insert(
        "取种子".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            ok_str(
                World::get()
                    .seed()
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 取游戏规则 名称 → true/false 或数字（规则不存在为空串）
    m.insert(
        "取游戏规则".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let name = d.string(1);
            ok_str(
                World::get()
                    .game_rule(&name)
                    .map(|v| game_rule_text(&v))
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 设游戏规则 名称 值
    m.insert(
        "设游戏规则".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = World::get().set_game_rule(&d.string(1), &d.string(2));
            ok_empty()
        }) as NasFunc,
    );

    // 保存世界
    m.insert(
        "保存世界".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            let _ = World::get().save();
            ok_empty()
        }) as NasFunc,
    );

    // ── 实体 ──

    // 生成生物 维度 类型 X Y Z → 实体 id（失败为空串）
    m.insert(
        "生成生物".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let dim = arg_i32(d, 1);
            let kind = d.string(2);
            let (x, y, z) = (arg_f64(d, 3), arg_f64(d, 4), arg_f64(d, 5));
            ok_str(
                World::get()
                    .spawn_mob(dim, &kind, x, y, z)
                    .map(|e| e.id().to_string())
                    .unwrap_or_default(),
            )
        }) as NasFunc,
    );

    // 生成粒子 维度 效果 X Y Z
    m.insert(
        "生成粒子".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let dim = arg_i32(d, 1);
            let effect = d.string(2);
            let (x, y, z) = (arg_f64(d, 3), arg_f64(d, 4), arg_f64(d, 5));
            let _ = World::get().spawn_particle(dim, &effect, x, y, z);
            ok_empty()
        }) as NasFunc,
    );

    // ── 交互 ──

    // 提示 玩家 文本（私聊）
    m.insert(
        "提示".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = Player::by_name(&d.string(1)).send_message(&d.string(2));
            ok_empty()
        }) as NasFunc,
    );

    // 标题 玩家 文本 [副标题]
    m.insert(
        "标题".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let player = Player::by_name(&d.string(1));
            let sub = d.string(3);
            if !sub.is_empty() {
                let _ = player.set_subtitle(&sub);
            }
            let _ = player.set_title(&d.string(2));
            ok_empty()
        }) as NasFunc,
    );

    // 广播 文本（全服）
    m.insert(
        "广播".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = Player::broadcast(&d.string(1));
            ok_empty()
        }) as NasFunc,
    );

    // 执行命令 命令（控制台权限）
    m.insert(
        "执行命令".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let _ = Host::get().execute_command(&d.string(1));
            ok_empty()
        }) as NasFunc,
    );

    // ── 方块（补齐）──

    // 取方块标签 维度 X Y Z → ["minecraft:stone", ...]
    m.insert(
        "取方块标签".into(),
        hook(|d| {
            let (dim, (x, y, z)) = arg_pos(d);
            let tags = Block::at(dim, x, y, z).tags().unwrap_or_default();
            let list: Vec<String> = tags.iter().map(|t| json_str(t)).collect();
            ok_str(format!("[{}]", list.join(",")))
        }),
    );

    // 设方块状态 维度 X Y Z 名称 [状态SNBT]
    m.insert(
        "设方块状态".into(),
        hook(|d| {
            let (dim, (x, y, z)) = arg_pos(d);
            let name = d.string(5);
            if !name.is_empty() {
                let states = d.string(6);
                let states = if states.is_empty() {
                    None
                } else {
                    Some(states.as_str())
                };
                let _ = Block::at(dim, x, y, z).set_states(&name, states, BlockUpdate::DEFAULT);
            }
            ok_empty()
        }),
    );

    // 设方块数据 维度 X Y Z SNBT
    m.insert(
        "设方块数据".into(),
        hook(|d| {
            let (dim, (x, y, z)) = arg_pos(d);
            let snbt = d.string(5);
            if !snbt.is_empty() {
                let _ = Block::at(dim, x, y, z).set_nbt(&snbt, BlockUpdate::DEFAULT);
            }
            ok_empty()
        }),
    );

    // 设生物群系 维度 X1 Z1 X2 Z2 群系名 → 设置的列数
    m.insert(
        "设生物群系".into(),
        hook(|d| {
            let dim = arg_i32(d, 1);
            let from = (arg_i32(d, 2), arg_i32(d, 3));
            let to = (arg_i32(d, 4), arg_i32(d, 5));
            ok_str(
                World::get()
                    .set_biome(dim, from, to, &d.string(6))
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
        }),
    );

    // 填充区域 维度 X1 Y1 Z1 X2 Y2 Z2 方块 → 写入格数（最多 2^24 格）
    m.insert(
        "填充区域".into(),
        hook(|d| {
            let dim = arg_i32(d, 1);
            let bounds = Bounds {
                min: (arg_i32(d, 2), arg_i32(d, 3), arg_i32(d, 4)),
                max: (arg_i32(d, 5), arg_i32(d, 6), arg_i32(d, 7)),
            };
            ok_str(
                World::get()
                    .fill_region(dim, bounds, &d.string(8), BlockUpdate::DEFAULT)
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
        }),
    );

    // ── 玩家（补齐）──

    // 取玩家数量 → 在线人数
    m.insert(
        "取玩家数量".into(),
        hook(|_d| ok_str(Host::get().player_count().unwrap_or(0).to_string())),
    );

    // 治疗玩家 玩家 数值
    m.insert(
        "治疗玩家".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.heal(arg_f64(d, 2));
            }
            ok_empty()
        }),
    );

    // 伤害玩家 玩家 数值
    m.insert(
        "伤害玩家".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.hurt(arg_f64(d, 2));
            }
            ok_empty()
        }),
    );

    // 击杀玩家 玩家
    m.insert(
        "击杀玩家".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.kill();
            }
            ok_empty()
        }),
    );

    // 踢出玩家 玩家 原因
    m.insert(
        "踢出玩家".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).disconnect(&d.string(2));
            ok_empty()
        }),
    );

    // 动作栏 玩家 文本
    m.insert(
        "动作栏".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_actionbar(&d.string(2));
            ok_empty()
        }),
    );

    // 清空标题 玩家
    m.insert(
        "清空标题".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).clear_title();
            ok_empty()
        }),
    );

    // 设置等级 玩家 等级
    m.insert(
        "设置等级".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_level(arg_i32(d, 2));
            ok_empty()
        }),
    );

    // 加等级 玩家 数量
    m.insert(
        "加等级".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).add_levels(arg_i32(d, 2));
            ok_empty()
        }),
    );

    // 加经验 玩家 数量
    m.insert(
        "加经验".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).add_experience(arg_i32(d, 2));
            ok_empty()
        }),
    );

    // 设置经验进度 玩家 0..1
    m.insert(
        "设置经验进度".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_experience(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 设置饥饿 玩家 数值
    m.insert(
        "设置饥饿".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_hunger(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 设置饱和度 玩家 数值
    m.insert(
        "设置饱和度".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_saturation(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 设置消耗度 玩家 数值
    m.insert(
        "设置消耗度".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_exhaustion(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 取玩家权限 玩家 → 访客 / 成员 / 管理员 / 自定义
    m.insert(
        "取玩家权限".into(),
        hook(|d| {
            ok_str(
                Player::by_name(&d.string(1))
                    .permission_level()
                    .map(permission_label)
                    .unwrap_or_default(),
            )
        }),
    );

    // 设置权限 玩家 等级（访客 / 成员 / 管理员 / 自定义 或 0..3）
    m.insert(
        "设置权限".into(),
        hook(|d| {
            if let Some(level) = permission_of(&d.string(2)) {
                let _ = Player::by_name(&d.string(1)).set_permission_level(level);
            }
            ok_empty()
        }),
    );

    // 设置选中槽 玩家 槽位
    m.insert(
        "设置选中槽".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_selected_slot(arg_i32(d, 2));
            ok_empty()
        }),
    );

    // 给予物品 玩家 物品名 [数量]
    m.insert(
        "给予物品".into(),
        hook(|d| {
            if let Some(item) = item_arg(d, 2, 3) {
                let _ = Player::by_name(&d.string(1)).give_item(&item);
            }
            ok_empty()
        }),
    );

    // 丢弃物品 玩家 物品名 [数量] [随机散落]
    m.insert(
        "丢弃物品".into(),
        hook(|d| {
            if let Some(item) = item_arg(d, 2, 3) {
                let _ = Player::by_name(&d.string(1)).drop_item(&item, yes(&d.string(4)));
            }
            ok_empty()
        }),
    );

    // 取手持物品 玩家 → {"名称":..,"数量":..,"耐久":..}
    m.insert(
        "取手持物品".into(),
        hook(|d| {
            ok_str(
                Player::by_name(&d.string(1))
                    .carried_item()
                    .map(|i| item_json(&i))
                    .unwrap_or_default(),
            )
        }),
    );

    // 取背包物品 玩家 槽位 → 物品对象
    m.insert(
        "取背包物品".into(),
        hook(|d| {
            ok_str(
                Player::by_name(&d.string(1))
                    .item(arg_i32(d, 2))
                    .map(|i| item_json(&i))
                    .unwrap_or_default(),
            )
        }),
    );

    // 设背包物品 玩家 槽位 物品名 [数量]
    m.insert(
        "设背包物品".into(),
        hook(|d| {
            if let Some(item) = item_arg(d, 3, 4) {
                let player = Player::by_name(&d.string(1));
                if player.set_item(arg_i32(d, 2), &item).is_ok() {
                    let _ = player.inventory().refresh();
                }
            }
            ok_empty()
        }),
    );

    // 清空背包 玩家
    m.insert(
        "清空背包".into(),
        hook(|d| {
            let player = Player::by_name(&d.string(1));
            let inv = player.inventory();
            let _ = inv.clear();
            let _ = inv.refresh();
            ok_empty()
        }),
    );

    // 取副手物品 玩家 → 物品对象
    m.insert(
        "取副手物品".into(),
        hook(|d| {
            ok_str(
                Player::by_name(&d.string(1))
                    .offhand()
                    .map(|i| item_json(&i))
                    .unwrap_or_default(),
            )
        }),
    );

    // 设置副手 玩家 物品名 [数量]
    m.insert(
        "设置副手".into(),
        hook(|d| {
            if let Some(item) = item_arg(d, 2, 3) {
                let _ = Player::by_name(&d.string(1)).set_offhand(&item);
            }
            ok_empty()
        }),
    );

    // 取装备 玩家 → [{"槽位":..,"物品":{...}}]
    m.insert(
        "取装备".into(),
        hook(|d| {
            let list = Player::by_name(&d.string(1))
                .equipment()
                .unwrap_or_default()
                .iter()
                .map(|(slot, item)| format!("{{\"槽位\":{slot},\"物品\":{}}}", item_json(item)))
                .collect::<Vec<_>>();
            ok_str(format!("[{}]", list.join(",")))
        }),
    );

    // 加效果 玩家 效果 秒 [等级]
    m.insert(
        "加效果".into(),
        hook(|d| {
            let ticks = arg_i32(d, 3).max(1) * 20;
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.add_effect(&d.string(2), ticks, arg_i32(d, 4), true);
            }
            ok_empty()
        }),
    );

    // 移除效果 玩家 效果
    m.insert(
        "移除效果".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.remove_effect(&d.string(2));
            }
            ok_empty()
        }),
    );

    // 设置能力 玩家 能力 值
    m.insert(
        "设置能力".into(),
        hook(|d| {
            if let Some(a) = ability_of(&d.string(2)) {
                let value = if a.is_float() {
                    arg_f64(d, 3)
                } else if yes(&d.string(3)) {
                    1.0
                } else {
                    0.0
                };
                let _ = Player::by_name(&d.string(1)).set_ability(a, value);
            }
            ok_empty()
        }),
    );

    // 设置飞行 玩家 是/否（同时切 Flying 与 MayFly）
    m.insert(
        "设置飞行".into(),
        hook(|d| {
            let player = Player::by_name(&d.string(1));
            let on = yes(&d.string(2));
            let _ = player.set_ability(Ability::Flying, on);
            let _ = player.set_ability(Ability::MayFly, on);
            ok_empty()
        }),
    );

    // 设置无敌 玩家 是/否
    m.insert(
        "设置无敌".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1))
                .set_ability(Ability::Invulnerable, yes(&d.string(2)));
            ok_empty()
        }),
    );

    // 设置隐身 玩家 是/否
    m.insert(
        "设置隐身".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.set_invisible(yes(&d.string(2)));
            }
            ok_empty()
        }),
    );

    // 设置名牌 玩家 文本
    m.insert(
        "设置名牌".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.set_name_tag(&d.string(2));
            }
            ok_empty()
        }),
    );

    // 设置名牌可见 玩家 是/否
    m.insert(
        "设置名牌可见".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.set_name_tag_visible(yes(&d.string(2)));
            }
            ok_empty()
        }),
    );

    // 设置侧边栏 玩家 标题 行1|行2|...
    m.insert(
        "设置侧边栏".into(),
        hook(|d| {
            let lines: Vec<String> = d
                .string(3)
                .split('|')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            let _ = Player::by_name(&d.string(1)).set_sidebar("nebula", &d.string(2), &lines);
            ok_empty()
        }),
    );

    // 清除侧边栏 玩家
    m.insert(
        "清除侧边栏".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).clear_sidebar("nebula");
            ok_empty()
        }),
    );

    // 玩家加标签 玩家 标签
    m.insert(
        "玩家加标签".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.add_tag(&d.string(2));
            }
            ok_empty()
        }),
    );

    // 玩家移除标签 玩家 标签
    m.insert(
        "玩家移除标签".into(),
        hook(|d| {
            if let Ok(e) = Player::by_name(&d.string(1)).as_entity() {
                let _ = e.remove_tag(&d.string(2));
            }
            ok_empty()
        }),
    );

    // 玩家有标签 玩家 标签 → 是/否
    m.insert(
        "玩家有标签".into(),
        hook(|d| {
            let has = Player::by_name(&d.string(1))
                .as_entity()
                .and_then(|e| e.has_tag(&d.string(2)))
                .unwrap_or(false);
            ok_str(bool_label(has))
        }),
    );

    // 设置玩家出生点 玩家 维度 X Y Z
    m.insert(
        "设置玩家出生点".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_spawn_point(
                arg_i32(d, 2),
                arg_i32(d, 3),
                arg_i32(d, 4),
                arg_i32(d, 5),
            );
            ok_empty()
        }),
    );

    // 设置区块半径 玩家 半径
    m.insert(
        "设置区块半径".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).set_chunk_radius(arg_i32(d, 2));
            ok_empty()
        }),
    );

    // 重发区块 玩家
    m.insert(
        "重发区块".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).resend_all_chunks();
            ok_empty()
        }),
    );

    // 打开背包 玩家
    m.insert(
        "打开背包".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).open_inventory();
            ok_empty()
        }),
    );

    // 播放动作 玩家 动作ID
    m.insert(
        "播放动作".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).play_emote(&d.string(2));
            ok_empty()
        }),
    );

    // 骑乘 玩家 实体id
    m.insert(
        "骑乘".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1))
                .start_riding(Entity::from_id(arg_i64(d, 2)));
            ok_empty()
        }),
    );

    // 取消骑乘 玩家
    m.insert(
        "取消骑乘".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).stop_riding();
            ok_empty()
        }),
    );

    // 攻击 玩家 实体id
    m.insert(
        "攻击".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).attack(Entity::from_id(arg_i64(d, 2)));
            ok_empty()
        }),
    );

    // 交互 玩家 实体id
    m.insert(
        "交互".into(),
        hook(|d| {
            let _ = Player::by_name(&d.string(1)).interact(Entity::from_id(arg_i64(d, 2)));
            ok_empty()
        }),
    );

    // ── 世界 / 服务器（补齐）──

    // 更新天气 雨量 雨tick 闪电量 闪电tick
    m.insert(
        "更新天气".into(),
        hook(|d| {
            let _ = World::get().update_weather(
                arg_f64(d, 1) as f32,
                arg_i32(d, 2),
                arg_f64(d, 3) as f32,
                arg_i32(d, 4),
            );
            ok_empty()
        }),
    );

    // 取难度 → 和平 / 简单 / 普通 / 困难
    m.insert(
        "取难度".into(),
        hook(|_d| {
            ok_str(
                World::get()
                    .difficulty()
                    .map(difficulty_label)
                    .unwrap_or_default(),
            )
        }),
    );

    // 设难度 和平/简单/普通/困难（或 0..3）
    m.insert(
        "设难度".into(),
        hook(|d| {
            if let Some(level) = difficulty_of(&d.string(1)) {
                let _ = World::get().set_difficulty(level);
            }
            ok_empty()
        }),
    );

    // 取睡眠状态 → {"睡眠中":..,"玩家数":..,"睡着人数":..}
    m.insert(
        "取睡眠状态".into(),
        hook(|_d| {
            let json = World::get()
                .sleep_status()
                .map(|s| {
                    format!(
                        "{{\"睡眠中\":{},\"玩家数\":{},\"睡着人数\":{}}}",
                        s.sleeping, s.total_players, s.active_sleeping
                    )
                })
                .unwrap_or_else(|_| "{}".to_string());
            ok_str(json)
        }),
    );

    // 区块已加载 维度 区块X 区块Z → 是/否
    m.insert(
        "区块已加载".into(),
        hook(|d| {
            let dim = arg_i32(d, 1);
            let (cx, cz) = (arg_i32(d, 2), arg_i32(d, 3));
            let loaded = World::get()
                .chunks_loaded(dim, cx, cz, cx, cz)
                .unwrap_or(false);
            ok_str(bool_label(loaded))
        }),
    );

    // 取TPS → 服务器每秒 tick 数
    m.insert(
        "取TPS".into(),
        hook(|_d| ok_str(Server::get().tps().map(|v| format!("{v:.2}")).unwrap_or_default())),
    );

    // 取MSPT → 每 tick 毫秒
    m.insert(
        "取MSPT".into(),
        hook(|_d| ok_str(Server::get().mspt().map(|v| format!("{v:.2}")).unwrap_or_default())),
    );

    // 取服务器tick → 当前 tick
    m.insert(
        "取服务器tick".into(),
        hook(|_d| ok_str(Host::get().current_tick().map(|t| t.to_string()).unwrap_or_default())),
    );

    // 取协议版本 → 数字
    m.insert(
        "取协议版本".into(),
        hook(|_d| ok_str(Host::get().protocol_version().map(|v| v.to_string()).unwrap_or_default())),
    );

    // 取服务器版本 → BDS 版本号
    m.insert(
        "取服务器版本".into(),
        hook(|_d| ok_str(Host::get().bds_version().unwrap_or_default())),
    );

    // 取环境变量 名称
    m.insert(
        "取环境变量".into(),
        hook(|d| ok_str(Host::get().env(&d.string(1)).unwrap_or_default())),
    );

    // 设环境变量 名称 值
    m.insert(
        "设环境变量".into(),
        hook(|d| {
            let _ = Host::get().set_env(&d.string(1), &d.string(2));
            ok_empty()
        }),
    );

    // 取本地时间 → {"年":..,"月":..,"日":..,"时":..,"分":..,"秒":..}
    m.insert(
        "取本地时间".into(),
        hook(|_d| {
            let json = Host::get()
                .local_time()
                .map(|t| {
                    format!(
                        "{{\"年\":{},\"月\":{},\"日\":{},\"时\":{},\"分\":{},\"秒\":{}}}",
                        t.year, t.month, t.day, t.hour, t.minute, t.second
                    )
                })
                .unwrap_or_else(|_| "{}".to_string());
            ok_str(json)
        }),
    );

    // 设置tick冻结 是/否
    m.insert(
        "设置tick冻结".into(),
        hook(|d| {
            let _ = Server::get().set_tick_freeze(yes(&d.string(1)));
            ok_empty()
        }),
    );

    // 步进tick 次数
    m.insert(
        "步进tick".into(),
        hook(|d| {
            let _ = Server::get().step_ticks(arg_i64(d, 1).max(0) as u32);
            ok_empty()
        }),
    );

    // 设置tick加速 倍数
    m.insert(
        "设置tick加速".into(),
        hook(|d| {
            let _ = Server::get().set_tick_warp(arg_f64(d, 1));
            ok_empty()
        }),
    );

    // 取模拟暂停 → 是/否
    m.insert(
        "取模拟暂停".into(),
        hook(|_d| ok_str(bool_label(Server::get().is_sim_paused().unwrap_or(false)))),
    );

    // ── 实体（补齐）──

    // 生成实体 维度 X Y Z SNBT → 实体 id
    m.insert(
        "生成实体".into(),
        hook(|d| {
            let dim = arg_i32(d, 1);
            let pos = (arg_f64(d, 2), arg_f64(d, 3), arg_f64(d, 4));
            ok_str(
                World::get()
                    .spawn_entity_nbt(dim, &d.string(5), Some(pos))
                    .map(|e| e.id().to_string())
                    .unwrap_or_default(),
            )
        }),
    );

    // 取实体列表 [维度] → [{"id":..,"类型":..}]
    m.insert(
        "取实体列表".into(),
        hook(|d| {
            let dim = d.string(1);
            let dim = if dim.trim().is_empty() {
                None
            } else {
                Some(arg_i32(d, 1))
            };
            let list: Vec<String> = Entity::list(dim)
                .iter()
                .map(|a| format!("{{\"id\":{},\"类型\":{}}}", a.id, json_str(&a.type_name)))
                .collect();
            ok_str(format!("[{}]", list.join(",")))
        }),
    );

    // 取实体坐标 实体id → {"x":..,"y":..,"z":..}
    m.insert(
        "取实体坐标".into(),
        hook(|d| {
            ok_str(
                Entity::from_id(arg_i64(d, 1))
                    .pos()
                    .map(|(x, y, z)| coord_json(x, y, z, None))
                    .unwrap_or_else(|_| "{}".to_string()),
            )
        }),
    );

    // 取实体数据 实体id → 快照 SNBT
    m.insert(
        "取实体数据".into(),
        hook(|d| {
            ok_str(
                Entity::from_id(arg_i64(d, 1))
                    .snapshot()
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
        }),
    );

    // 实体传送 实体id 维度 X Y Z
    m.insert(
        "实体传送".into(),
        hook(|d| {
            let e = Entity::from_id(arg_i64(d, 1));
            let _ = e.teleport_to(
                arg_i32(d, 2),
                arg_f64(d, 3),
                arg_f64(d, 4),
                arg_f64(d, 5),
            );
            ok_empty()
        }),
    );

    // 实体伤害 实体id 数值
    m.insert(
        "实体伤害".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).hurt(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 实体治疗 实体id 数值
    m.insert(
        "实体治疗".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).heal(arg_f64(d, 2));
            ok_empty()
        }),
    );

    // 实体击杀 实体id
    m.insert(
        "实体击杀".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).kill();
            ok_empty()
        }),
    );

    // 实体移除 实体id
    m.insert(
        "实体移除".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).despawn();
            ok_empty()
        }),
    );

    // 实体加标签 实体id 标签
    m.insert(
        "实体加标签".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).add_tag(&d.string(2));
            ok_empty()
        }),
    );

    // 实体移除标签 实体id 标签
    m.insert(
        "实体移除标签".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).remove_tag(&d.string(2));
            ok_empty()
        }),
    );

    // 实体有标签 实体id 标签 → 是/否
    m.insert(
        "实体有标签".into(),
        hook(|d| {
            let has = Entity::from_id(arg_i64(d, 1))
                .has_tag(&d.string(2))
                .unwrap_or(false);
            ok_str(bool_label(has))
        }),
    );

    // 取实体属性 实体id 属性名 → 数值
    m.insert(
        "取实体属性".into(),
        hook(|d| {
            ok_str(
                Entity::from_id(arg_i64(d, 1))
                    .attribute(&d.string(2))
                    .map(json_num)
                    .unwrap_or_default(),
            )
        }),
    );

    // 实体隐身 实体id 是/否
    m.insert(
        "实体隐身".into(),
        hook(|d| {
            let _ = Entity::from_id(arg_i64(d, 1)).set_invisible(yes(&d.string(2)));
            ok_empty()
        }),
    );

    // 取消事件（撤销本次聊天 / 方块破坏）
    m.insert(
        "取消事件".into(),
        Arc::new(|_d: &mut DicInputs| -> HookResult {
            CANCEL_EVENT.with(|c| c.set(true));
            ok_empty()
        }) as NasFunc,
    );

    add_getter_aliases(&mut m);
    m
}

/// 查询类方法的别名：去掉开头的「取」（`取消*` 除外）；纯 ASCII 缩写再加小写形式。
fn aliases_of(name: &str) -> Vec<String> {
    if name.starts_with("取消") {
        return Vec::new();
    }
    let Some(base) = name.strip_prefix('取') else {
        return Vec::new();
    };
    if base.is_empty() {
        return Vec::new();
    }
    let mut out = vec![base.to_string()];
    if base.chars().all(|c| c.is_ascii_alphabetic()) {
        let lower = base.to_ascii_lowercase();
        if lower != base {
            out.push(lower);
        }
    }
    out
}

/// 为所有查询类方法注册别名，旧名保留；例如 `取TPS` → `TPS` / `tps`。
fn add_getter_aliases(m: &mut HashMap<String, NasFunc>) {
    let canonical: Vec<(String, NasFunc)> =
        m.iter().map(|(name, f)| (name.clone(), f.clone())).collect();
    for (name, f) in &canonical {
        for alias in aliases_of(name) {
            m.entry(alias).or_insert_with(|| f.clone());
        }
    }
}

// ────────────────────────────── 事件上下文 / 分发 ──────────────────────────────

/// 一次游戏事件的上下文；用于构造注入给词库的变量。
#[derive(Clone, Debug)]
struct EventCtx {
    player: String,
    admin: bool,
    sneaking: bool,
    mode: String,
    tool: String,
    dim: i32,
    pos: (i32, i32, i32),
    block: String,
}

fn bool_label(b: bool) -> &'static str {
    if b {
        "是"
    } else {
        "否"
    }
}

impl EventCtx {
    /// 通用变量：任何事件都会注入。`玩家` 是当前玩家的状态对象，用 `%玩家.名称%` /
    /// `%玩家.手持物品.名称%` 读取；只要名字时用 `%玩家名%`。
    fn base_vars(&self) -> Vec<(String, String)> {
        // 非方块事件清掉上一次的方块字段，避免聊天插件的 `%方块.*` 读到旧值。
        clear_block_object();
        vec![
            (
                "玩家".to_string(),
                player_state_json(&Player::by_name(&self.player), &self.player, Some(self.sneaking)),
            ),
            ("玩家名".to_string(), self.player.clone()),
            ("管理员".to_string(), bool_label(self.admin).to_string()),
            ("潜行".to_string(), bool_label(self.sneaking).to_string()),
            ("模式".to_string(), self.mode.clone()),
            ("工具".to_string(), self.tool.clone()),
        ]
    }

    /// 方块破坏事件额外变量；`方块` 是带字段与 `取相邻方块` 方法的对象，可直接写
    /// `%方块.名称%` / `%方块.x%` / `$方块.取相邻方块 64$`；`坐标` / `维度` 保留给旧词库。
    fn block_vars(&self) -> Vec<(String, String)> {
        let mut v = self.base_vars();
        let (x, y, z) = self.pos;
        update_block_object(self.dim, x, y, z, &self.block);
        v.push(("维度".to_string(), self.dim.to_string()));
        v.push((
            "坐标".to_string(),
            format!("{{\"x\":{x},\"y\":{y},\"z\":{z}}}"),
        ));
        v
    }
}

/// 把一次事件依次交给所有已加载插件，返回各插件的文本输出（用于广播）。
/// 注册表快照先取好再执行词库，避免执行期间长期持锁或递归进入命令。
fn dispatch(trigger: &str, vars: &[(String, String)]) -> Vec<(String, String)> {
    let plugins: Vec<Plugin> = reg_read().loaded.values().cloned().collect();
    let mut out = Vec::new();
    for plugin in &plugins {
        if !has_event(&plugin.dic, "事件", trigger) {
            continue;
        }
        // 事件用独立调用帧：注入变量与事件临时变量不跨事件残留；
        // 父作用域是插件常驻 state，`[f]初始化` 里的计数等变量可直接读写。
        let p = Val::arc();
        p.set_parent(Some(plugin.state.clone()));
        p.set_call_frame(true);
        p.set("插件", Value::Str(plugin.name.clone()));
        for (k, v) in vars {
            p.set(k, Value::Str(v.clone()));
        }
        let raw = one_line(&dic_run_event_with_p(&plugin.dic, "事件", trigger, p));
        if !raw.is_empty() {
            out.push((plugin.name.clone(), raw));
        }
    }
    out
}

/// 广播命令：用 tellraw 发送纯文本，避免 `say` 把开头的 `[` 当成 JSON / 选择器。
fn broadcast_command(plugin: &str, text: &str) -> String {
    tellraw_all(&format!("[{plugin}] {text}"))
}

/// 全服广播一行纯文本。
fn tellraw_all(text: &str) -> String {
    format!(
        "tellraw @a {{\"rawtext\":[{{\"text\":{}}}]}}",
        json_str(text)
    )
}

/// 广播给全服；失败只写日志，不影响调用方。
fn notify_players(text: &str) {
    if let Err(e) = Host::get().execute_command(&tellraw_all(text)) {
        Logger::get().warn(&format!("[星云] 广播失败：{e}"));
    }
}

/// 执行一次事件：分发到词库，广播文本输出，词库调用 `$mc.取消事件$` 时撤销事件。
fn run_event(ev: &mut Event, trigger: &str, vars: &[(String, String)]) {
    CANCEL_EVENT.with(|c| c.set(false));
    let outputs = dispatch(trigger, vars);
    for (plugin, text) in outputs {
        if let Err(e) = Host::get().execute_command(&broadcast_command(&plugin, &text)) {
            Logger::get().error(&format!("[星云] 插件 {plugin} 广播失败：{e}"));
        }
    }
    if CANCEL_EVENT.with(|c| c.get()) {
        if let Err(e) = ev.cancel() {
            Logger::get().error(&format!("[星云] 取消事件失败：{e}"));
        }
    }
}

// ── 事件字段与权限 ──

/// 不同事件的坐标形状不一样：先试平铺 x/y/z，再试嵌套对象和 `[x,y,z]` 列表。
fn event_coords(ev: &mut Event) -> Option<(i32, i32, i32)> {
    if let Ok(p) = ev.pos() {
        return Some(p);
    }
    for (px, py, pz) in [
        ("blockPos.x", "blockPos.y", "blockPos.z"),
        ("pos.x", "pos.y", "pos.z"),
        ("block.x", "block.y", "block.z"),
        ("blockPosition.x", "blockPosition.y", "blockPosition.z"),
    ] {
        if let (Ok(x), Ok(y), Ok(z)) = (ev.i32_at(px), ev.i32_at(py), ev.i32_at(pz)) {
            return Some((x, y, z));
        }
    }
    // PlayerDestroyBlockEvent 的 pos 是 `[x,y,z]` 列表。
    let value = ev.value().ok()?;
    for key in ["pos", "blockPos", "blockPosition", "block"] {
        if let Some(p) = value.path(key).and_then(coord_triple) {
            return Some(p);
        }
    }
    None
}

/// `[x,y,z]` 列表 / 整型数组转成方块坐标。
fn coord_triple(v: &NbtValue) -> Option<(i32, i32, i32)> {
    match v {
        NbtValue::List(items) if items.len() == 3 => Some((
            items[0].as_i32()?,
            items[1].as_i32()?,
            items[2].as_i32()?,
        )),
        NbtValue::IntArray(a) if a.len() == 3 => Some((a[0], a[1], a[2])),
        NbtValue::LongArray(a) if a.len() == 3 => Some((
            i32::try_from(a[0]).ok()?,
            i32::try_from(a[1]).ok()?,
            i32::try_from(a[2]).ok()?,
        )),
        _ => None,
    }
}

fn event_block(ev: &mut Event, dim: i32, pos: (i32, i32, i32)) -> String {
    for key in ["block", "blockName", "blockType", "blockId", "block.name"] {
        if let Some(v) = ev.opt_str(key) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    Block::at(dim, pos.0, pos.1, pos.2)
        .read()
        .map(|i| i.name)
        .unwrap_or_default()
}

fn event_dim(ev: &mut Event, player: &str) -> i32 {
    if let Ok(d) = ev.dim() {
        return d;
    }
    Player::by_name(player)
        .position()
        .map(|(_, d)| d)
        .unwrap_or(0)
}

/// 按顺序取第一个非空字符串字段；不同事件 / 版本的字段名可能不一样。
fn first_event_str(ev: &mut Event, keys: &[&str]) -> String {
    for key in keys {
        if let Some(v) = ev.opt_str(key) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    String::new()
}

/// 事件字符串字段；缺失按空串处理。
fn event_str(ev: &mut Event, key: &str) -> String {
    ev.opt_str(key).unwrap_or_default()
}

/// 事件整数字段 → 文本；缺失按空串处理。
fn event_i32(ev: &mut Event, key: &str) -> String {
    ev.i32_at(key).map(|v| v.to_string()).unwrap_or_default()
}

/// 事件浮点字段 → JSON 数字文本；缺失按空串处理。
fn event_f64(ev: &mut Event, key: &str) -> String {
    ev.f64_at(key).map(json_num).unwrap_or_default()
}

/// 事件布尔字段 → `是` / `否`；缺失按空串处理。
fn event_bool(ev: &mut Event, key: &str) -> String {
    ev.bool_at(key)
        .map(bool_label)
        .unwrap_or_default()
        .to_string()
}

/// payload 里的 `[x,y,z]` 三元组；整数列和浮点列都接受（朝向可能是浮点）。
fn payload_triple(v: &NbtValue, key: &str) -> Option<(i32, i32, i32)> {
    if let Some(p) = v.path(key).and_then(coord_triple) {
        return Some(p);
    }
    let items = v.path(key)?.as_list()?;
    if items.len() != 3 {
        return None;
    }
    Some((
        items[0].as_f64()? as i32,
        items[1].as_f64()? as i32,
        items[2].as_f64()? as i32,
    ))
}

/// payload 字段 → 三元组列表；字段缺失返回空。
fn payload_coords(v: &NbtValue, key: &str) -> Vec<(i32, i32, i32)> {
    v.path(key).map(coords_of).unwrap_or_default()
}

/// payload 里的三元组列表 → `[{"x":..,"y":..,"z":..},...]`（测试用）。
#[cfg(test)]
fn payload_triple_list(v: &NbtValue, key: &str) -> String {
    coords_json(&payload_coords(v, key))
}

/// 坐标列表 → `[{"x":..,"y":..,"z":..},...]`。
fn coords_json(coords: &[(i32, i32, i32)]) -> String {
    let list: Vec<String> = coords
        .iter()
        .map(|&(x, y, z)| coord_json(x as f64, y as f64, z as f64, None))
        .collect();
    format!("[{}]", list.join(","))
}

/// 把任意坐标形状拆成三元组：嵌套列表、`{x,y,z}` 复合、扁平整型数组。
fn coords_of(v: &NbtValue) -> Vec<(i32, i32, i32)> {
    match v {
        NbtValue::List(items) => {
            if items.iter().all(|i| i.as_i64().is_some()) {
                let flat: Vec<i64> = items.iter().filter_map(NbtValue::as_i64).collect();
                return chunks_of(flat);
            }
            items.iter().flat_map(coords_of).collect()
        }
        NbtValue::IntArray(a) => chunks_of(a.iter().map(|&x| x as i64).collect()),
        NbtValue::LongArray(a) => chunks_of(a.clone()),
        NbtValue::Compound(m) => {
            if let (Some(x), Some(y), Some(z)) = (
                m.get("x").and_then(NbtValue::as_i32),
                m.get("y").and_then(NbtValue::as_i32),
                m.get("z").and_then(NbtValue::as_i32),
            ) {
                return vec![(x, y, z)];
            }
            m.values().flat_map(coords_of).collect()
        }
        _ => Vec::new(),
    }
}

/// 扁平整数按 3 个一组转坐标；不足 3 个或越界的部分丢弃。
fn chunks_of(values: Vec<i64>) -> Vec<(i32, i32, i32)> {
    values
        .chunks_exact(3)
        .filter_map(|c| {
            Some((
                i32::try_from(c[0]).ok()?,
                i32::try_from(c[1]).ok()?,
                i32::try_from(c[2]).ok()?,
            ))
        })
        .collect()
}

/// 事件里的 `[x,y,z]` 三元组（如活塞朝向）。
fn event_triple(ev: &mut Event, key: &str) -> Option<(i32, i32, i32)> {
    ev.value_opt().and_then(|v| payload_triple(v, key))
}

/// 事件里的三元组列表；按顺序尝试多个字段名，返回第一个非空结果。
fn event_triple_list(ev: &mut Event, keys: &[&str]) -> String {
    coords_json(&event_triple_coords(ev, keys))
}

/// 事件里的三元组列表；按顺序尝试多个字段名，返回第一个非空结果。
fn event_triple_coords(ev: &mut Event, keys: &[&str]) -> Vec<(i32, i32, i32)> {
    let Some(v) = ev.value_opt() else {
        return Vec::new();
    };
    for key in keys {
        let coords = payload_coords(v, key);
        if !coords.is_empty() {
            return coords;
        }
    }
    Vec::new()
}

/// 事件里的三个平铺整数字段（如液体来源 fromX/fromY/fromZ）。
fn event_flat_triple(ev: &mut Event, x: &str, y: &str, z: &str) -> Option<(i32, i32, i32)> {
    Some((ev.i32_at(x).ok()?, ev.i32_at(y).ok()?, ev.i32_at(z).ok()?))
}

/// 方块事件的公共变量：`%维度%` / `%坐标%`。
/// `refresh` 为真时按坐标刷新 `%方块%`，否则清空，避免读到上一次事件的方块；
/// 液体流动这类每 tick 触发的热路径事件用 `false`，省掉多次世界读取。
fn block_event_vars(
    ev: &mut Event,
    refresh: bool,
    block_name: &str,
) -> Option<Vec<(String, String)>> {
    let (x, y, z) = event_coords(ev)?;
    let dim = ev.i32_at("dim").unwrap_or_default();
    if refresh {
        update_block_object(dim, x, y, z, block_name);
    } else {
        clear_block_object();
    }
    Some(vec![
        ("维度".to_string(), dim.to_string()),
        (
            "坐标".to_string(),
            coord_json(x as f64, y as f64, z as f64, None),
        ),
    ])
}

/// 单个方块的 JSON 对象，字段与事件注入的「方块」对象一致。
fn block_json(dim: i32, x: i32, y: i32, z: i32) -> String {
    let block = Block::at(dim, x, y, z);
    let info = block.read().ok();
    let tags = block.tags().unwrap_or_default();
    let name = info.as_ref().map(|i| i.name.clone()).unwrap_or_default();
    let snbt = info.as_ref().map(|i| i.snbt.clone()).unwrap_or_default();
    let biome = World::get().biome(dim, x, y, z).unwrap_or_default();
    format!(
        "{{\"名称\":{},\"维度\":{dim},\"x\":{x},\"y\":{y},\"z\":{z},\"坐标\":{},\"数据\":{},\"标签\":[{}],\"生物群系\":{}}}",
        json_str(&name),
        coord_json(x as f64, y as f64, z as f64, Some(dim)),
        json_str(&snbt),
        tags.iter()
            .map(|t| json_str(t))
            .collect::<Vec<_>>()
            .join(","),
        json_str(&biome),
    )
}

/// 坐标列表 → 方块对象列表（字段同 `%方块%`）。
fn block_list_json(dim: i32, coords: &[(i32, i32, i32)]) -> String {
    let list: Vec<String> = coords
        .iter()
        .map(|&(x, y, z)| block_json(dim, x, y, z))
        .collect();
    format!("[{}]", list.join(","))
}

/// 活塞朝向的前一格；空气或读取失败返回 `None`。
fn piston_front_block(
    dim: i32,
    pos: (i32, i32, i32),
    facing: (i32, i32, i32),
) -> Option<(i32, i32, i32)> {
    let (x, y, z) = (pos.0 + facing.0, pos.1 + facing.1, pos.2 + facing.2);
    let info = Block::at(dim, x, y, z).read().ok()?;
    if info.name == "minecraft:air" {
        return None;
    }
    Some((x, y, z))
}

/// 漏斗 / 发射器类事件的公共字段：物品、数量、槽位、朝向。
fn hopper_fields(ev: &mut Event) -> Vec<(String, String)> {
    vec![
        ("物品".to_string(), event_str(ev, "item")),
        ("数量".to_string(), event_i32(ev, "count")),
        ("槽位".to_string(), event_i32(ev, "slot")),
        ("朝向".to_string(), event_i32(ev, "face")),
    ]
}

/// 订阅一个方块事件并登记监听句柄；单个事件订阅失败只告警，不影响其它事件。
fn subscribe_block(
    list: &mut Vec<Listener>,
    id: &str,
    trigger: &str,
    handler: impl FnMut(&mut Event<'_>) + Send + 'static,
) {
    match event::subscribe(id, handler) {
        Ok(listener) => list.push(listener),
        Err(e) => Logger::get().warn(&format!("[星云] 订阅 {trigger} 事件失败：{e}")),
    }
}

/// 潜行状态：pier-rs 没有 is_sneaking 属性，用开始/结束潜行事件自己维护一份。
static SNEAKING: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn sneaking_set() -> &'static RwLock<HashSet<String>> {
    SNEAKING.get_or_init(|| RwLock::new(HashSet::new()))
}

fn is_sneaking(name: &str) -> bool {
    sneaking_set()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .contains(name)
}

/// 用事件里的最新状态覆盖缓存，供 `%潜行%` / `$mc.取玩家状态$` 读取。
fn set_sneaking(name: &str, on: bool) {
    if name.is_empty() {
        return;
    }
    let mut set = sneaking_set()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if on {
        set.insert(name.to_string());
    } else {
        set.remove(name);
    }
}

/// 注册层已用 GameDirectors 拦住普通玩家；这里再按在线玩家权限挡一层。
/// 查不到在线玩家（控制台 / Host）时放行。
fn player_admin(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return true;
    }
    let player = Player::by_name(name);
    if !player.is_online() {
        return true;
    }
    matches!(
        player.permission_level(),
        Ok(PlayerPermission::Operator | PlayerPermission::Custom)
    )
}

fn is_admin(inv: &Invocation<'_>) -> bool {
    player_admin(&inv.origin().name)
}

// ────────────────────────────── 模组生命周期 ──────────────────────────────

struct NebulaBridge {
    chat: Option<Listener>,
    destroy: Option<Listener>,
    sneak: Vec<Listener>,
    /// 其它方块事件（活塞 / 爆炸 / 液体 / 漏斗等）的监听句柄。
    blocks: Vec<Listener>,
    /// 服务器 tick：用于调试插件的文件变化轮询。
    tick: Option<Listener>,
}

impl LeviMod for NebulaBridge {
    fn on_load(_ctx: &ModContext) -> Result<Self> {
        nebula::init();
        // 必须在加载任何插件词库之前注册，词库里的 `$mc.方法$` 执行时才能取到全局对象。
        register_real_hooks();
        Logger::get().info("[星云] 引擎已加载，全局对象「mc」已注册");
        Ok(Self {
            chat: None,
            destroy: None,
            sneak: Vec::new(),
            blocks: Vec::new(),
            tick: None,
        })
    }

    fn on_enable(&mut self, _ctx: &ModContext) -> Result<()> {
        let log = Logger::get();
        log.info(&format!("[星云] 插件目录：{}", plugin_root().display()));

        // 启动即加载所有插件文件夹，之后由 /nebula 命令管理。
        match execute(Action::Load(Target::All)) {
            Ok(summary) => log.info(&format!("[星云] 自动{summary}")),
            Err(e) => log.warn(&format!("[星云] 自动加载失败：{e}")),
        }
        log.info(&format!("[星云] 自检：{}", check_plugins(Target::All)));

        // 聊天事件：卸载插件不注销订阅，分发时按注册表过滤即可。
        match event::subscribe(event::names::PLAYER_CHAT, |ev| {
            let Ok(raw) = ev.str_at("message") else {
                return;
            };
            let message = raw.to_owned();
            let player = ev.player().map(|p| p.name).unwrap_or_default();
            let ctx = EventCtx {
                player: player.clone(),
                admin: player_admin(&player),
                sneaking: is_sneaking(&player),
                mode: Player::by_name(&player)
                    .game_type()
                    .map(mode_label)
                    .unwrap_or("")
                    .to_string(),
                tool: Player::by_name(&player)
                    .carried_item()
                    .ok()
                    .and_then(|i| i.type_name().ok())
                    .unwrap_or_default(),
                dim: 0,
                pos: (0, 0, 0),
                block: String::new(),
            };
            let mut vars = ctx.base_vars();
            vars.push(("消息".to_string(), message));
            run_event(ev, "玩家聊天", &vars);
        }) {
            Ok(listener) => self.chat = Some(listener),
            // 聊天触发词不是核心功能，订阅失败也继续启用方块破坏等事件。
            Err(e) => log.warn(&format!("[星云] 订阅玩家聊天事件失败，聊天触发词不可用：{e}")),
        }

        // 方块破坏事件：连锁砍树靠它。订阅失败只告警，不影响其它功能。
        match event::subscribe(event::names::PLAYER_DESTROY_BLOCK, |ev| {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                Logger::get().info(&format!("[星云] 方块破坏事件字段：{}", ev.snbt()));
            }
            let player = ev.player().map(|p| p.name).unwrap_or_default();
            let Some(pos) = event_coords(ev) else {
                Logger::get().warn("[星云] 方块破坏事件缺少坐标，已跳过");
                return;
            };
            let dim = event_dim(ev, &player);
            let block = event_block(ev, dim, pos);
            let sneaking = ev
                .bool_at("isSneaking")
                .unwrap_or_else(|_| is_sneaking(&player));
            set_sneaking(&player, sneaking);
            let ctx = EventCtx {
                player: player.clone(),
                admin: player_admin(&player),
                sneaking,
                mode: Player::by_name(&player)
                    .game_type()
                    .map(mode_label)
                    .unwrap_or("")
                    .to_string(),
                tool: Player::by_name(&player)
                    .carried_item()
                    .ok()
                    .and_then(|i| i.type_name().ok())
                    .unwrap_or_default(),
                dim,
                pos,
                block,
            };
            let vars = ctx.block_vars();
            run_event(ev, "方块破坏", &vars);
        }) {
            Ok(listener) => self.destroy = Some(listener),
            Err(e) => log.warn(&format!("[星云] 订阅方块破坏事件失败：{e}")),
        }

        // ── 其它方块事件（命名与语义对齐 LSE 方块事件页）──
        // 统一注入 %维度% / %坐标%，多数事件刷新 %方块%；可取消事件支持 $mc.取消事件$。

        // 活塞推动：推动 / 拉回前触发，可取消（对应 LSE 的 onPistonTryPush）。
        subscribe_block(
            &mut self.blocks,
            event::names::PISTON_PUSH,
            "活塞推动",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 活塞推动事件缺少坐标，已跳过");
                    return;
                };
                // 首次触发打印原始 payload，便于核对 attached 的真实字段名与形状。
                static LOGGED: AtomicBool = AtomicBool::new(false);
                if !LOGGED.swap(true, Ordering::Relaxed) {
                    Logger::get().info(&format!("[星云] 活塞推动事件字段：{}", ev.snbt()));
                }
                let facing = event_triple(ev, "facing")
                    .map(|(x, y, z)| coord_json(x as f64, y as f64, z as f64, None))
                    .unwrap_or_else(|| "{}".to_string());
                vars.push(("朝向".to_string(), facing));
                let dim = ev.i32_at("dim").unwrap_or_default();
                let mut pushed = event_triple_coords(
                    ev,
                    &[
                        "attached",
                        "attachedBlocks",
                        "attached_blocks",
                        "blocks",
                        "moved",
                        "push",
                        "pushed",
                    ],
                );
                // attached 为空时退回「活塞朝向的前一格」：普通活塞推动单块不会出现在 attached 里。
                if pushed.is_empty() {
                    if let (Some(pos), Some(face)) = (event_coords(ev), event_triple(ev, "facing")) {
                        if let Some(front) = piston_front_block(dim, pos, face) {
                            pushed.push(front);
                        }
                    }
                }
                vars.push(("推动方块".to_string(), block_list_json(dim, &pushed)));
                run_event(ev, "活塞推动", &vars);
            },
        );

        // 方块改变：观察型事件，不可取消；字段名在不同版本可能不同，取不到时留空。
        subscribe_block(
            &mut self.blocks,
            event::names::BLOCK_CHANGED,
            "方块改变",
            |ev| {
                let new_block = first_event_str(
                    ev,
                    &[
                        "newBlock",
                        "newBlock.name",
                        "after",
                        "afterBlock",
                        "afterBlock.name",
                        "block",
                        "block.name",
                        "blockName",
                        "name",
                    ],
                );
                let Some(mut vars) = block_event_vars(ev, true, &new_block) else {
                    Logger::get().warn("[星云] 方块改变事件缺少坐标，已跳过");
                    return;
                };
                let old_block = first_event_str(
                    ev,
                    &[
                        "oldBlock",
                        "oldBlock.name",
                        "before",
                        "beforeBlock",
                        "beforeBlock.name",
                        "previousBlock",
                        "previousBlock.name",
                    ],
                );
                vars.push(("新方块".to_string(), new_block));
                vars.push(("旧方块".to_string(), old_block));
                vars.push(("事件数据".to_string(), ev.snbt().to_string()));
                run_event(ev, "方块改变", &vars);
            },
        );

        // 爆炸：整个爆炸发生前触发，可整体取消。
        subscribe_block(
            &mut self.blocks,
            event::names::EXPLOSION,
            "爆炸",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 爆炸事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("半径".to_string(), event_f64(ev, "radius")));
                vars.push(("最大抗性".to_string(), event_f64(ev, "maxResistance")));
                vars.push(("产生火焰".to_string(), event_bool(ev, "fire")));
                vars.push(("破坏方块".to_string(), event_bool(ev, "breaksBlocks")));
                vars.push(("水下".to_string(), event_bool(ev, "underwater")));
                vars.push(("来源玩家".to_string(), event_bool(ev, "sourceIsPlayer")));
                vars.push(("来源".to_string(), event_str(ev, "source")));
                vars.push(("来源ID".to_string(), event_i32(ev, "sourceId")));
                run_event(ev, "爆炸", &vars);
            },
        );

        // 爆炸破坏方块：爆炸已算出波及范围，可整体取消或只保留部分方块。
        subscribe_block(
            &mut self.blocks,
            event::names::EXPLOSION_BLOCKS,
            "爆炸破坏方块",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 爆炸破坏方块事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("半径".to_string(), event_f64(ev, "radius")));
                vars.push(("来源玩家".to_string(), event_bool(ev, "sourceIsPlayer")));
                vars.push(("来源".to_string(), event_str(ev, "source")));
                vars.push(("来源ID".to_string(), event_i32(ev, "sourceId")));
                vars.push(("方块数量".to_string(), event_i32(ev, "count")));
                vars.push(("截断".to_string(), event_bool(ev, "truncated")));
                vars.push(("方块列表".to_string(), event_triple_list(ev, &["blocks", "list", "cells"])));
                run_event(ev, "爆炸破坏方块", &vars);
            },
        );

        // 液体流动：每 tick 都可能触发，跳过 %方块% 刷新，避免热路径上的世界读取。
        subscribe_block(
            &mut self.blocks,
            event::names::LIQUID_FLOW,
            "液体流动",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, false, "") else {
                    Logger::get().warn("[星云] 液体流动事件缺少坐标，已跳过");
                    return;
                };
                let from = event_flat_triple(ev, "fromX", "fromY", "fromZ")
                    .map(|(x, y, z)| coord_json(x as f64, y as f64, z as f64, None))
                    .unwrap_or_else(|| "{}".to_string());
                vars.push(("来源坐标".to_string(), from));
                let direction = first_event_str(ev, &["direction"]);
                vars.push((
                    "方向".to_string(),
                    if direction.is_empty() {
                        event_i32(ev, "direction")
                    } else {
                        direction
                    },
                ));
                vars.push(("液体".to_string(), event_str(ev, "liquid")));
                run_event(ev, "液体流动", &vars);
            },
        );

        // 火焰蔓延：字段未在 pier-rs 文档中固定，附原始 SNBT 便于调试。
        subscribe_block(
            &mut self.blocks,
            event::names::FIRE_SPREAD,
            "火焰蔓延",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 火焰蔓延事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("事件数据".to_string(), ev.snbt().to_string()));
                run_event(ev, "火焰蔓延", &vars);
            },
        );

        // 耕地退化：实体踩踏导致。
        subscribe_block(
            &mut self.blocks,
            event::names::FARMLAND_DECAY,
            "耕地退化",
            |ev| {
                let player = ev.player().map(|p| p.name).unwrap_or_default();
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 耕地退化事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("下落距离".to_string(), event_f64(ev, "fallDistance")));
                vars.push(("玩家造成".to_string(), event_bool(ev, "byPlayer")));
                vars.push(("实体".to_string(), event_str(ev, "actor")));
                if !player.is_empty() {
                    vars.push(("玩家名".to_string(), player));
                }
                run_event(ev, "耕地退化", &vars);
            },
        );

        // 箱子配对：两个箱子即将拼成双箱，可取消。
        subscribe_block(
            &mut self.blocks,
            event::names::CHEST_PAIR,
            "箱子配对",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 箱子配对事件缺少坐标，已跳过");
                    return;
                };
                let other = event_flat_triple(ev, "otherX", "otherY", "otherZ")
                    .map(|(x, y, z)| coord_json(x as f64, y as f64, z as f64, None))
                    .unwrap_or_else(|| "{}".to_string());
                vars.push(("另一坐标".to_string(), other));
                run_event(ev, "箱子配对", &vars);
            },
        );

        // 漏斗吸取：即将从上方容器或掉落物里吸走一个物品，可取消。
        subscribe_block(
            &mut self.blocks,
            event::names::HOPPER_SEARCH_ITEM,
            "漏斗吸取",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 漏斗吸取事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("矿车".to_string(), event_bool(ev, "minecart")));
                vars.push(("来自实体".to_string(), event_bool(ev, "fromEntity")));
                vars.extend(hopper_fields(ev));
                run_event(ev, "漏斗吸取", &vars);
            },
        );

        // 漏斗输出：即将把一个物品送进面前的容器，可取消。
        subscribe_block(
            &mut self.blocks,
            event::names::HOPPER_PUSH_OUT,
            "漏斗输出",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 漏斗输出事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("矿车".to_string(), event_bool(ev, "minecart")));
                vars.extend(hopper_fields(ev));
                run_event(ev, "漏斗输出", &vars);
            },
        );

        // 发射器发射：发射器 / 投掷器即将把普通物品弹出，可取消。
        subscribe_block(
            &mut self.blocks,
            event::names::DISPENSE_ITEM,
            "发射器发射",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 发射器发射事件缺少坐标，已跳过");
                    return;
                };
                vars.extend(hopper_fields(ev));
                run_event(ev, "发射器发射", &vars);
            },
        );

        // 命令方块执行：命令方块 / 命令方块矿车即将执行命令，可取消。
        subscribe_block(
            &mut self.blocks,
            event::names::COMMAND_BLOCK_EXECUTE,
            "命令方块执行",
            |ev| {
                let Some(mut vars) = block_event_vars(ev, true, "") else {
                    Logger::get().warn("[星云] 命令方块执行事件缺少坐标，已跳过");
                    return;
                };
                vars.push(("命令".to_string(), event_str(ev, "command")));
                vars.push(("矿车".to_string(), event_bool(ev, "minecart")));
                run_event(ev, "命令方块执行", &vars);
            },
        );

        // 方块交互：玩家右键门 / 按钮 / 容器等，可取消；带完整玩家状态变量。
        subscribe_block(
            &mut self.blocks,
            event::names::BLOCK_INTERACTED,
            "方块交互",
            |ev| {
                let player = ev.player().map(|p| p.name).unwrap_or_default();
                let Some(pos) = event_coords(ev) else {
                    Logger::get().warn("[星云] 方块交互事件缺少坐标，已跳过");
                    return;
                };
                let dim = ev.i32_at("dim").unwrap_or_default();
                let block = event_str(ev, "block");
                let ctx = EventCtx {
                    player: player.clone(),
                    admin: player_admin(&player),
                    sneaking: is_sneaking(&player),
                    mode: Player::by_name(&player)
                        .game_type()
                        .map(mode_label)
                        .unwrap_or("")
                        .to_string(),
                    tool: Player::by_name(&player)
                        .carried_item()
                        .ok()
                        .and_then(|i| i.type_name().ok())
                        .unwrap_or_default(),
                    dim,
                    pos,
                    block,
                };
                let mut vars = ctx.block_vars();
                vars.push(("面".to_string(), event_i32(ev, "face")));
                run_event(ev, "方块交互", &vars);
            },
        );

        // 潜行状态：用开始/结束潜行事件维护，供 %潜行% 变量用。
        for (id, entering) in [
            (event::names::PLAYER_SNEAKING, true),
            (event::names::PLAYER_SNEAKED, false),
        ] {
            match event::subscribe(id, move |ev| {
                let Some(p) = ev.player() else {
                    return;
                };
                let mut set = sneaking_set()
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                if entering {
                    set.insert(p.name);
                } else {
                    set.remove(&p.name);
                }
            }) {
                Ok(listener) => self.sneak.push(listener),
                Err(e) => log.warn(&format!("[星云] 订阅 {id} 失败，潜行判定可能不准：{e}")),
            }
        }
        // 重进服时清掉上次会话可能残留的潜行标记。
        match event::subscribe(event::names::PLAYER_JOIN, |ev| {
            if let Some(p) = ev.player() {
                sneaking_set()
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&p.name);
            }
        }) {
            Ok(listener) => self.sneak.push(listener),
            Err(e) => log.warn(&format!("[星云] 订阅 PLAYER_JOIN 失败：{e}")),
        }

        // 调试插件轮询：tick 很频繁，只在计数器到点时读一次磁盘。
        let mut ticks: u32 = 0;
        match event::subscribe(event::names::SERVER_LEVEL_TICK, move |_ev| {
            ticks = ticks.wrapping_add(1);
            if ticks % DEBUG_POLL_TICKS == 0 {
                poll_debug_watches();
            }
        }) {
            Ok(listener) => self.tick = Some(listener),
            Err(e) => log.warn(&format!(
                "[星云] 订阅服务器 tick 失败，/nebula debug 的自动热更新不可用：{e}"
            )),
        }

        // 仅管理员(OP)可用：GameDirectors=1。普通玩家在命令系统层即被拒绝。
        command::register(
            "nebula",
            "星云插件管理：list / load / reload / unload / debug / undebug（仅管理员）",
            CommandPermission::GameDirectors,
            |inv| {
                if !is_admin(inv) {
                    inv.error("权限不足：/nebula 仅管理员（OP）可用");
                    return;
                }
                let result = parse_command(inv.raw().trim()).and_then(execute);
                match result {
                    Ok(text) => inv.success(&one_line(&text)),
                    Err(e) => inv.error(&one_line(&e)),
                }
            },
        )?;

        log.info(&format!(
            "[星云] 插件已启用；{USAGE}（仅管理员），启动时自动加载全部插件"
        ));
        Ok(())
    }

    fn on_disable(&mut self, _ctx: &ModContext) -> Result<()> {
        self.chat = None;
        self.destroy = None;
        self.sneak.clear();
        self.blocks.clear();
        self.tick = None;
        // 停用后事件不再送达；清掉缓存的潜行状态，避免重载后残留旧会话数据。
        sneaking_set()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let plugins: Vec<Plugin> = {
            let mut reg = reg_write();
            let v: Vec<Plugin> = reg.loaded.values().cloned().collect();
            reg.loaded.clear();
            reg.debug.clear();
            v
        };
        for p in &plugins {
            let _ = run_hook(p, "卸载");
        }
        Logger::get().info(&format!(
            "[星云] 插件已停用，卸载 {} 个词库插件",
            plugins.len()
        ));
        Ok(())
    }
}

levilamina::register_mod!(NebulaBridge);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn parses_commands() {
        assert_eq!(parse_command("").unwrap(), Action::Help);
        assert_eq!(parse_command("list").unwrap(), Action::List);
        assert_eq!(
            parse_command("load --all").unwrap(),
            Action::Load(Target::All)
        );
        assert_eq!(
            parse_command("RELOAD 示例").unwrap(),
            Action::Reload(Target::One("示例".into()))
        );
        assert_eq!(
            parse_command("unload 全部").unwrap(),
            Action::Unload(Target::All)
        );
        assert_eq!(
            parse_command("重载").unwrap(),
            Action::Reload(Target::All)
        );
        assert_eq!(
            parse_command("自检").unwrap(),
            Action::Check(Target::All)
        );
        assert_eq!(
            parse_command("debug 示例").unwrap(),
            Action::Debug(Target::One("示例".into()))
        );
        assert_eq!(
            parse_command("UNDEBUG 示例").unwrap(),
            Action::Undebug(Target::One("示例".into()))
        );
        assert_eq!(
            parse_command("取消调试 --all").unwrap(),
            Action::Undebug(Target::All)
        );
    }

    #[test]
    fn rejects_bad_commands() {
        assert!(parse_command("load").is_err());
        assert!(parse_command("unload").is_err());
        assert!(parse_command("load a b").is_err());
        assert!(parse_command("frobnicate").is_err());
        assert!(parse_command("load ../evil").is_err());
        assert!(parse_command("load --all extra").is_err());
        assert!(parse_command("debug").is_err());
        assert!(parse_command("undebug").is_err());
    }

    #[test]
    fn rejects_path_traversal() {
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("a\\b").is_err());
        assert!(validate_name("-x").is_err());
        assert!(validate_name("示例插件").is_ok());
    }

    #[test]
    fn entry_prefers_main_n() {
        let dir =
            std::env::temp_dir().join(format!("nebula_bridge_entry_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.n"), "[f]自检\na").unwrap();
        std::fs::write(dir.join("b.n"), "[f]自检\nb").unwrap();
        assert!(plugin_entry(&dir).is_err(), "多文件且无 main.n 应报错");
        std::fs::write(dir.join("main.n"), "[f]自检\nmain").unwrap();
        assert_eq!(plugin_entry(&dir).unwrap(), dir.join("main.n"));
        std::fs::remove_dir_all(&dir).ok();

        let single =
            std::env::temp_dir().join(format!("nebula_bridge_single_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&single);
        std::fs::write(single.join("only.n"), "[f]自检\nonly").unwrap();
        assert_eq!(plugin_entry(&single).unwrap(), single.join("only.n"));
        std::fs::remove_dir_all(&single).ok();
    }

    /// 调试指纹：内容不变时稳定；改 .n 后变化；子目录不参与（与合并规则一致）。
    #[test]
    fn plugin_fingerprint_tracks_top_level_n_files() {
        let dir =
            std::env::temp_dir().join(format!("nebula_bridge_fp_{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("子目录"));
        std::fs::write(dir.join("main.n"), "\n[f]自检\n甲\n").unwrap();
        std::fs::write(dir.join("说明.md"), "忽略").unwrap();
        let first = plugin_fingerprint(&dir).unwrap();
        assert_eq!(first, plugin_fingerprint(&dir).unwrap());

        std::fs::write(dir.join("子目录").join("x.n"), "\n[f]自检\n子\n").unwrap();
        assert_eq!(first, plugin_fingerprint(&dir).unwrap());

        std::fs::write(dir.join("main.n"), "\n[f]自检\n乙\n").unwrap();
        assert_ne!(first, plugin_fingerprint(&dir).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn formats_json_and_labels() {
        assert_eq!(
            coord_json(1.0, 64.5, -3.0, Some(0)),
            "{\"x\":1,\"y\":64.5,\"z\":-3,\"维度\":0}"
        );
        assert_eq!(coord_json(1.0, 2.0, 3.0, None), "{\"x\":1,\"y\":2,\"z\":3}");
        assert_eq!(json_str("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
        assert_eq!(json_num(2.0), "2");
        assert_eq!(json_num(2.5), "2.5");
        assert!(matches!(weather_of("雷"), Some(Weather::Thunder)));
        assert!(weather_of("雪").is_none());
        assert_eq!(game_rule_text(&GameRuleValue::Bool(true)), "true");
        assert_eq!(game_rule_text(&GameRuleValue::Int(-3)), "-3");
    }

    /// 广播用 tellraw，开头的 `[` 不会被 `say` 当成 JSON / 选择器。
    #[test]
    fn builds_tellraw_broadcast() {
        assert_eq!(
            broadcast_command("测试", "ok"),
            "tellraw @a {\"rawtext\":[{\"text\":\"[测试] ok\"}]}"
        );
        assert_eq!(
            broadcast_command("甲", "a\"b\\c"),
            "tellraw @a {\"rawtext\":[{\"text\":\"[甲] a\\\"b\\\\c\"}]}"
        );
    }

    /// 方块破坏事件的 `pos` 是 `[x,y,z]` 列表（也可能是整型数组），必须能解析成坐标。
    #[test]
    fn parses_list_coordinates() {
        assert_eq!(
            coord_triple(&NbtValue::List(vec![
                NbtValue::Int(-5),
                NbtValue::Int(64),
                NbtValue::Int(100)
            ])),
            Some((-5, 64, 100))
        );
        assert_eq!(
            coord_triple(&NbtValue::IntArray(vec![-5, 64, 100])),
            Some((-5, 64, 100))
        );
        assert_eq!(
            coord_triple(&NbtValue::LongArray(vec![-5, 64, 100])),
            Some((-5, 64, 100))
        );
        // 长度不对、非整数或根本不是列表时一律判为无效，避免误读。
        assert_eq!(
            coord_triple(&NbtValue::List(vec![NbtValue::Int(1), NbtValue::Int(2)])),
            None
        );
        assert_eq!(
            coord_triple(&NbtValue::List(vec![
                NbtValue::Float(1.5),
                NbtValue::Int(2),
                NbtValue::Int(3)
            ])),
            None
        );
        assert_eq!(coord_triple(&NbtValue::String("1,2,3".into())), None);
    }

    /// 真实 `PlayerDestroyBlockEvent` payload 里 `pos:[x,y,z]`，整条 SNBT 必须能解析出坐标。
    #[test]
    fn parses_real_destroy_payload_coords() {
        let payload = r#"{_player:{name:CJXPJ,pos:{x:215,y:73,z:121},uuid:"7aed9b0e-85bd-3121-9d12-3f96234345f9",xuid:"2535463022794834"},cancelled:0b,dim:0,eventId:"ll::event::PlayerDestroyBlockEvent",item:"minecraft:copper_axe",pos:[215,74,122],self:{_isconst_:0b,_nullable_:0b,_pointer_:2761230716928l,_type_:Player}}"#;
        let v = NbtValue::parse(payload).expect("payload 应能解析");
        assert_eq!(v.path("pos").and_then(coord_triple), Some((215, 74, 122)));
    }

    /// 「方块」对象：字段可读、`$方块.取相邻方块$` 可调用（无当前坐标时返回空列表）。
    #[test]
    fn block_object_exposes_fields_and_method() {
        nebula::init();
        imports::clear_injected_classes();
        publish_mc(mc_methods());
        let inst = block_class();
        inst.local_value.set("名称", Value::Str("minecraft:oak_log".into()));
        inst.local_value.set("x", Value::Int(0));
        inst.local_value.set("y", Value::Int(64));
        inst.local_value.set("z", Value::Int(0));
        *current_block_slot()
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let dir = std::env::temp_dir().join(format!("nebula_bridge_block_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("main.n");
        std::fs::write(
            &file,
            "\n[f]自检\n名=%方块.名称%\n坐=%方块.x%,%方块.y%,%方块.z%\n邻=$方块.取相邻方块$\n队::[]\n队+:%方块%\n队=%队%\n",
        )
        .unwrap();
        let dic = NebulaDic::from_file(&file.to_string_lossy()).unwrap();
        let out = nebula::dic_run(&dic, "自检");
        assert!(out.contains("名=minecraft:oak_log"), "{out}");
        assert!(out.contains("坐=0,64,0"), "{out}");
        assert!(out.contains("邻=[]"), "{out}");
        assert!(
            out.contains(r#"队=[{"x":0,"y":64,"z":0,"名称":"minecraft:oak_log"}]"#),
            "{out}"
        );
        imports::clear_injected_classes();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 方法表完整性：新增 / 改名 / 删除方法后必须同步这里，防止词库调用的方法被悄悄改掉。
    #[test]
    fn mc_method_table_is_complete() {
        const EXPECTED: &[&str] = &[
            // 方块
            "取方块",
            "取方块数据",
            "获取方块",
            "取相邻方块",
            "取方块标签",
            "设方块",
            "设方块状态",
            "设方块数据",
            "破坏方块",
            "取生物群系",
            "设生物群系",
            "填充区域",
            // 坐标
            "取玩家坐标",
            "取复活点坐标",
            "设复活点",
            // 玩家
            "取玩家状态",
            "取玩家列表",
            "取玩家数量",
            "传送玩家",
            "设置模式",
            "取玩家模式",
            "取玩家血量",
            "治疗玩家",
            "伤害玩家",
            "击杀玩家",
            "踢出玩家",
            "提示",
            "标题",
            "动作栏",
            "清空标题",
            "扣耐久",
            "设置等级",
            "加等级",
            "加经验",
            "设置经验进度",
            "设置饥饿",
            "设置饱和度",
            "设置消耗度",
            "取玩家权限",
            "设置权限",
            "设置选中槽",
            "给予物品",
            "丢弃物品",
            "取手持物品",
            "取背包物品",
            "设背包物品",
            "清空背包",
            "取副手物品",
            "设置副手",
            "取装备",
            "加效果",
            "移除效果",
            "设置能力",
            "设置飞行",
            "设置无敌",
            "设置隐身",
            "设置名牌",
            "设置名牌可见",
            "设置侧边栏",
            "清除侧边栏",
            "玩家加标签",
            "玩家移除标签",
            "玩家有标签",
            "设置玩家出生点",
            "设置区块半径",
            "重发区块",
            "打开背包",
            "播放动作",
            "骑乘",
            "取消骑乘",
            "攻击",
            "交互",
            // 世界 / 服务器
            "取时间",
            "设时间",
            "设天气",
            "更新天气",
            "取难度",
            "设难度",
            "取种子",
            "取游戏规则",
            "设游戏规则",
            "保存世界",
            "取睡眠状态",
            "区块已加载",
            "取TPS",
            "取MSPT",
            "取服务器tick",
            "取协议版本",
            "取服务器版本",
            "取环境变量",
            "设环境变量",
            "取本地时间",
            "设置tick冻结",
            "步进tick",
            "设置tick加速",
            "取模拟暂停",
            // 实体
            "生成生物",
            "生成实体",
            "生成粒子",
            "取实体列表",
            "取实体坐标",
            "取实体数据",
            "实体传送",
            "实体伤害",
            "实体治疗",
            "实体击杀",
            "实体移除",
            "实体加标签",
            "实体移除标签",
            "实体有标签",
            "取实体属性",
            "实体隐身",
            // 交互 / 事件
            "广播",
            "执行命令",
            "取消事件",
        ];
        let m = mc_methods();
        let missing: Vec<&&str> = EXPECTED.iter().filter(|n| !m.contains_key(**n)).collect();
        assert!(missing.is_empty(), "mc 缺少方法：{missing:?}");
        let alias_count: usize = EXPECTED.iter().map(|n| aliases_of(n).len()).sum();
        assert_eq!(
            m.len(),
            EXPECTED.len() + alias_count,
            "mc 方法数与清单 / 别名不一致，请同步 EXPECTED（当前 {} 个）",
            m.len()
        );
        assert!(m.contains_key("tps") && m.contains_key("mspt"));
        assert!(m.contains_key("玩家数量"));
        assert!(!m.contains_key("消事件"));
    }

    #[test]
    fn detects_triggers_and_runs_hook() {
        nebula::init();
        let dir =
            std::env::temp_dir().join(format!("nebula_bridge_dic_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("main.n");
        // 开头必须留空行：星云会把「第一个块外空行之前」的内容并入头部，不注册为词条。
        std::fs::write(&file, "\n[f]自检\n好\n\n[事件]玩家聊天\n你好\n").unwrap();
        let dic = NebulaDic::from_file(&file.to_string_lossy()).unwrap();

        assert!(has_trigger(&dic, "自检"));
        assert!(has_event(&dic, "事件", "玩家聊天"));
        assert!(!has_trigger(&dic, "卸载"));
        assert!(!has_event(&dic, "事件", "卸载"));
        assert_eq!(one_line(&nebula::dic_run(&dic, "自检")), "好");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 活塞 / 爆炸类事件的三元组字段解析。
    #[test]
    fn reads_block_event_payload_lists() {
        let v = NbtValue::parse("{facing:[1,0,-1],attached:[[1,2,3],[4,5,6]]}").unwrap();
        assert_eq!(payload_triple(&v, "facing"), Some((1, 0, -1)));
        let f = NbtValue::parse("{facing:[1.0,0.0,-1.0]}").unwrap();
        assert_eq!(payload_triple(&f, "facing"), Some((1, 0, -1)));
        assert_eq!(
            payload_triple_list(&v, "attached"),
            "[{\"x\":1,\"y\":2,\"z\":3},{\"x\":4,\"y\":5,\"z\":6}]"
        );
        let c = NbtValue::parse("{attached:[{x:1,y:2,z:3},{x:4,y:5,z:6}]}").unwrap();
        assert_eq!(
            payload_triple_list(&c, "attached"),
            "[{\"x\":1,\"y\":2,\"z\":3},{\"x\":4,\"y\":5,\"z\":6}]"
        );
        let flat = NbtValue::parse("{attached:[1,2,3,4,5,6]}").unwrap();
        assert_eq!(
            payload_triple_list(&flat, "attached"),
            "[{\"x\":1,\"y\":2,\"z\":3},{\"x\":4,\"y\":5,\"z\":6}]"
        );
        assert_eq!(payload_triple_list(&v, "missing"), "[]");
        assert_eq!(payload_triple(&v, "missing"), None);
    }

    /// 全流程：扫描 → load --all → 事件分发 → 单个 unload → reload --all → 重新 load。
    #[test]
    fn lifecycle_end_to_end() {
        nebula::init();
        let root =
            std::env::temp_dir().join(format!("nebula_bridge_e2e_{}", std::process::id()));
        for (name, body) in [("甲", "甲输出"), ("乙", "乙输出")] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("main.n"),
                format!(
                    "\n[f]加载\n{name}已加载\n\n[事件]玩家聊天\n{body}\n\n[事件]方块破坏\n{body}\n\n[事件]活塞推动\n{body}\n"
                ),
            )
            .unwrap();
        }
        std::env::set_var(PLUGIN_DIR_ENV, &root);
        reg_write().loaded.clear();

        let r = execute(Action::Load(Target::All)).unwrap();
        assert!(r.contains("成功 2 个"), "{r}");
        assert!(list_plugins().contains("甲[已加载"));
        assert_eq!(reg_read().loaded.len(), 2);
        assert!(reg_read().loaded.values().all(|p| (2..=6).contains(&p.entries)));

        let vars = vec![("消息".to_string(), "任意消息".to_string())];
        assert_eq!(dispatch("玩家聊天", &vars).len(), 2);
        assert_eq!(dispatch("方块破坏", &vars).len(), 2);
        assert_eq!(dispatch("活塞推动", &vars).len(), 2);

        assert!(execute(Action::Load(Target::One("甲".into())))
            .unwrap()
            .contains("无需"));
        assert!(execute(Action::Unload(Target::One("甲".into())))
            .unwrap()
            .contains("已卸载"));
        assert_eq!(dispatch("玩家聊天", &vars).len(), 1);

        let r = execute(Action::Reload(Target::All)).unwrap();
        assert!(r.contains("成功 1 个"), "{r}");
        assert!(execute(Action::Load(Target::One("甲".into())))
            .unwrap()
            .contains("已加载"));

        execute(Action::Unload(Target::All)).unwrap();
        assert_eq!(dispatch("玩家聊天", &vars).len(), 0);
        assert!(execute(Action::Unload(Target::All))
            .unwrap()
            .contains("成功 0 个"));

        std::env::remove_var(PLUGIN_DIR_ENV);
        std::fs::remove_dir_all(&root).ok();
    }

    // ── 注入类 + 词库业务逻辑的联测 ──

    /// 用一个内存假世界替换 `mc` 的方块读写，让词库能在无 Minecraft 环境下跑通。
    /// 以真实方法表为底，只覆盖会碰世界的两个方法；没被调用的方法不会触到游戏 API。
    fn register_fake_hooks(world: Arc<Mutex<HashMap<(i32, i32, i32), String>>>) {
        let mut m = mc_methods();

        let w = world.clone();
        m.insert(
            "取方块".into(),
            hook(move |d| {
                let x: i32 = d.string(2).trim().parse().unwrap_or(0);
                let y: i32 = d.string(3).trim().parse().unwrap_or(0);
                let z: i32 = d.string(4).trim().parse().unwrap_or(0);
                let name = w
                    .lock()
                    .unwrap()
                    .get(&(x, y, z))
                    .cloned()
                    .unwrap_or_else(|| "minecraft:air".to_string());
                ok_str(name)
            }),
        );

        let w = world.clone();
        m.insert(
            "破坏方块".into(),
            hook(move |d| {
                let x: i32 = d.string(2).trim().parse().unwrap_or(0);
                let y: i32 = d.string(3).trim().parse().unwrap_or(0);
                let z: i32 = d.string(4).trim().parse().unwrap_or(0);
                w.lock().unwrap().remove(&(x, y, z));
                ok_empty()
            }),
        );

        let w = world.clone();
        m.insert(
            "取相邻方块".into(),
            hook(move |d| {
                let spec = d.string(1);
                let budget = d
                    .string(2)
                    .trim()
                    .parse::<usize>()
                    .unwrap_or(64)
                    .clamp(1, 4096);
                let parsed = NbtValue::parse(spec.trim()).ok();
                let coord = |key: &str| {
                    parsed
                        .as_ref()
                        .and_then(|v| v.path(key))
                        .and_then(NbtValue::as_i32)
                        .unwrap_or(0)
                };
                let (x, y, z) = (coord("x"), coord("y"), coord("z"));
                let g = w.lock().unwrap();
                let mut items: Vec<String> = Vec::new();
                let mut reads = 0usize;
                'outer: for dx in -1..=1 {
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            if dx == 0 && dy == 0 && dz == 0 {
                                continue;
                            }
                            if reads >= budget {
                                break 'outer;
                            }
                            reads += 1;
                            let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                            if let Some(name) = g.get(&(nx, ny, nz)) {
                                if name != "minecraft:air" {
                                    items.push(format!(
                                        "{{\"名称\":{},\"x\":{nx},\"y\":{ny},\"z\":{nz}}}",
                                        json_str(name)
                                    ));
                                }
                            }
                        }
                    }
                }
                ok_str(format!("[{}]", items.join(",")))
            }),
        );

        // 连锁砍树会调用这两个方法；测试环境没有玩家/背包，按空操作处理。
        for name in ["提示", "扣耐久"] {
            m.insert(name.to_string(), hook(|_d| ok_empty()));
        }

        // 测试环境没有真实玩家：给一份固定的状态对象（维度 / 潜行 / 模式 / 手持物品）。
        m.insert(
            "取玩家状态".into(),
            hook(|d| {
                ok_str(format!(
                    "{{\"名称\":{},\"在线\":\"是\",\"维度\":0,\"x\":0,\"y\":64,\"z\":0,\
                     \"坐标\":{{\"x\":0,\"y\":64,\"z\":0,\"维度\":0}},\"模式\":\"生存\",\
                     \"潜行\":\"否\",\"手持物品\":{{\"名称\":\"minecraft:diamond_axe\",\"数量\":1}}}}",
                    json_str(&d.string(1))
                ))
            }),
        );

        m.insert(
            "取消事件".into(),
            hook(|_d| {
                CANCEL_EVENT.with(|c| c.set(true));
                ok_empty()
            }),
        );

        publish_mc(m);
    }

    /// 初始化变量留在常驻 state，事件调用帧里的临时变量不残留。
    #[test]
    fn shared_scope_keeps_vars_between_events() {
        nebula::init();
        let dir = std::env::temp_dir().join(format!("nebula_bridge_scope_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.n");
        std::fs::write(
            &file,
            "\n[f]初始化\na:0\n\n[事件]测试\n临时:局部\na+:1\n%a%\n",
        )
        .unwrap();
        let dic = NebulaDic::from_file(&file.to_string_lossy()).unwrap();

        let state = Val::arc();
        dic_run_event_with_p(&dic, "函数", "初始化", state.clone());
        let run_event = || {
            let p = Val::arc();
            p.set_parent(Some(state.clone()));
            p.set_call_frame(true);
            dic_run_event_with_p(&dic, "事件", "测试", p)
        };
        let first = run_event();
        let second = run_event();
        assert_eq!(first.trim(), "1", "first={first:?}");
        assert_eq!(second.trim(), "2", "second={second:?}");
        assert!(state.get("临时").is_none(), "事件临时变量不应写回常驻 state");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 词库里写 `$mc.取消事件$` 必须真的置位，事件回调据此撤销事件。
    #[test]
    fn cancel_event_method_sets_flag() {
        nebula::init();
        imports::clear_injected_classes();
        register_fake_hooks(Arc::new(Mutex::new(HashMap::new())));

        let dir = std::env::temp_dir().join(format!("nebula_bridge_cancel_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.n");
        std::fs::write(&file, "\n[f]自检\n$mc.取消事件$\n").unwrap();
        let dic = NebulaDic::from_file(&file.to_string_lossy()).unwrap();

        CANCEL_EVENT.with(|c| c.set(false));
        nebula::dic_run(&dic, "自检");
        assert!(CANCEL_EVENT.with(|c| c.get()));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 用真实 `连锁砍树/main.n` 词库砍光一棵模拟树：验证连锁逻辑由词库实现且正确。
    #[test]
    fn chain_felling_dic_clears_tree() {
        nebula::init();
        let path = PathBuf::from("../server/nebula/连锁砍树/main.n");
        if !path.is_file() {
            return; // server 目录不入库，缺失就跳过
        }

        let mut world_map: HashMap<(i32, i32, i32), String> = HashMap::new();
        // 树干 (0,64..70,0) + 顶部一根横枝，模拟一棵橡树。
        for y in 64..=70 {
            world_map.insert((0, y, 0), "minecraft:oak_log".to_string());
        }
        world_map.insert((1, 68, 0), "minecraft:oak_log".to_string());
        world_map.insert((0, 70, 1), "minecraft:oak_log".to_string());
        // 去皮同树种也要连锁；旁边另一棵树与树叶不动（默认 砍树叶=否）。
        world_map.insert((0, 70, 2), "minecraft:stripped_oak_wood".to_string());
        world_map.insert((2, 68, 0), "minecraft:birch_log".to_string());
        world_map.insert((0, 71, 0), "minecraft:oak_leaves".to_string());
        // 起点由游戏本身破坏：事件回调前 (0,64,0) 已经是空气，词库只应从它向外扩散。
        world_map.remove(&(0, 64, 0));

        imports::clear_injected_classes();
        let world = Arc::new(Mutex::new(world_map));
        register_fake_hooks(world.clone());

        let dir = path.parent().expect("插件目录");
        let dic = load_plugin_dic(dir, &path).expect("词库应能编译");
        let p = Val::arc();
        p.set("插件", Value::Str("连锁砍树".into()));
        // 事件分发会把当前玩家注入成状态对象，插件按 %玩家.字段% 读取。
        p.set(
            "玩家",
            Value::Str(
                "{\"名称\":\"Steve\",\"在线\":\"是\",\"维度\":0,\"模式\":\"生存\",\"潜行\":\"否\",\"手持物品\":{\"名称\":\"minecraft:diamond_axe\"}}"
                    .into(),
            ),
        );
        p.set("玩家名", Value::Str("Steve".into()));
        p.set("管理员", Value::Str("是".into()));
        p.set("潜行", Value::Str("否".into()));
        p.set("模式", Value::Str("生存".into()));
        p.set("工具", Value::Str("minecraft:diamond_axe".into()));
        p.set("维度", Value::Str("0".into()));
        p.set(
            "坐标",
            Value::Str("{\"x\":0,\"y\":64,\"z\":0}".into()),
        );
        // 方块破坏事件会把被破坏的方块注入成状态对象（真实运行时是带字段的类实例）。
        let block = block_class().clone();
        for (key, value) in [
            ("名称", "minecraft:oak_log"),
            ("维度", "0"),
            ("x", "0"),
            ("y", "64"),
            ("z", "0"),
        ] {
            block.local_value.set(key, Value::Str(value.to_string()));
        }
        p.set("方块", Value::Class(block));

        // 配置写在 [f]初始化 里，事件前先跑一次让库模块变量就位。
        dic_run_event_with_p(&dic, "函数", "初始化", p.clone());
        let out = dic_run_event_with_p(&dic, "事件", "方块破坏", p);
        let g = world.lock().unwrap();
        let leftover: Vec<_> = g
            .iter()
            .filter(|(_, v)| {
                matches!(v.as_str(), "minecraft:oak_log" | "minecraft:stripped_oak_wood")
            })
            .map(|(k, _)| *k)
            .collect();
        assert!(
            leftover.is_empty(),
            "连锁砍树词库没砍完整棵树，残留原木 {leftover:?}；词库输出：{out}"
        );
        assert_eq!(
            g.get(&(2, 68, 0)).map(String::as_str),
            Some("minecraft:birch_log"),
            "不同树种的原木不应被连锁"
        );
        assert_eq!(
            g.get(&(0, 71, 0)).map(String::as_str),
            Some("minecraft:oak_leaves"),
            "默认识不开树叶"
        );

        imports::clear_injected_classes();
    }
}
