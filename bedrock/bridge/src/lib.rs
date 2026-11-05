//! 星云 × LeviLamina 桥接插件（多插件版）。
//!
//! 结构：LeviLamina 事件总线 → Pier（C ABI）→ 本 cdylib → nebula 引擎（同进程 rlib）。
//!
//! 插件约定：服务端工作目录 `nebula/<插件名>/` 的**一个文件夹就是一个插件**，文件夹名即插件名。
//! 入口优先取 `main.n`；没有 `main.n` 时，目录里唯一的一个 `.n` 文件也可作为入口。
//! `_` 或 `.` 开头的文件夹视为禁用，不参与扫描。
//!
//! `/nebula load/reload/unload <插件名>|--all` 仅管理员（OP）可用；开发/部署说明见同目录 `README.md`。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use levilamina::command::{self, CommandPermission, Invocation};
use levilamina::event;
use levilamina::prelude::*;
use levilamina::types::PlayerPermission;

use nebula::runner::{dic_run_event_with_p, NebulaDic};
use nebula::value::{Val, Value};

/// 插件根目录（相对服务端 cwd）；可用环境变量覆盖，便于测试或自定义部署。
const PLUGIN_DIR: &str = "nebula";
const PLUGIN_DIR_ENV: &str = "NEBULA_PLUGIN_DIR";
const ENTRY_FILE: &str = "main.n";
const USAGE: &str = "/nebula list | load/reload/unload <插件名|--all> | 自检 [插件名|--all]";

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
}

#[derive(Default)]
struct Registry {
    loaded: BTreeMap<String, Plugin>,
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
            "插件目录 {} 有多个 .n 文件但缺少 main.n，请用 main.n 作入口并 $引入 其它词库",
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

fn compile_plugin(name: &str, dir: &Path) -> CmdResult<Plugin> {
    let entry = plugin_entry(dir)?;
    let dic = NebulaDic::from_file(&entry.to_string_lossy())
        .map_err(|e| format!("编译插件 {name}（{}）失败：{e}", entry.display()))?;
    let entries = dic.data.dic.len();
    Ok(Plugin {
        name: name.to_string(),
        entry,
        dic: Arc::new(dic),
        entries,
    })
}

/// `[f]X` / `[g]X` 会落在 dic_funcs 的「函数 / 公开函数」段落；普通触发词落在 data.dic。
/// 与 `nebula::dic_run` 的查找范围保持一致，避免钩子未定义时误跑一遍词库头部。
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
    if !has_trigger(&plugin.dic, trigger) {
        return None;
    }
    let out = one_line(&nebula::dic_run(&plugin.dic, trigger));
    (!out.is_empty()).then_some(out)
}

/// 命令输出只取单行，避免把换行塞进 `say` 或命令回显。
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
            Some(p) => format!("已加载·{}词条", p.entries),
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
            let hook = run_hook(&plugin, "重载")
                .map(|s| format!("（{s}）"))
                .unwrap_or_default();
            Ok(Some(format!(
                "已重载 {name}（{} 词条）{hook}",
                plugin.entries
            )))
        }
        Op::Unload => {
            let plugin = reg_write().loaded.remove(name);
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

// ────────────────────────────── 事件分发 ──────────────────────────────

/// 把一次聊天事件依次交给所有已加载插件；返回 (插件名, 输出)。
/// 注册表快照先取好再执行词库，避免执行期间长期持锁或递归进入命令。
fn dispatch_chat(message: &str, player: &str) -> Vec<(String, String)> {
    let plugins: Vec<Plugin> = reg_read().loaded.values().cloned().collect();
    let mut out = Vec::new();
    for plugin in &plugins {
        if !has_event(&plugin.dic, "事件", "玩家聊天") {
            continue;
        }
        let p = Val::arc();
        p.set("消息", Value::Str(message.to_string()));
        p.set("玩家", Value::Str(player.to_string()));
        p.set("插件", Value::Str(plugin.name.clone()));
        let r = one_line(&dic_run_event_with_p(
            &plugin.dic,
            "事件",
            "玩家聊天",
            p,
        ));
        if !r.is_empty() {
            out.push((plugin.name.clone(), r));
        }
    }
    out
}

/// 注册层已用 GameDirectors 拦住普通玩家；这里再按在线玩家权限挡一层。
/// `register` 型命令拿不到 origin kind（-1）：查不到在线玩家就视为控制台 / Host。
fn is_admin(inv: &Invocation<'_>) -> bool {
    let name = inv.origin().name;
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

// ────────────────────────────── 模组生命周期 ──────────────────────────────

struct NebulaBridge {
    chat: Option<Listener>,
}

impl LeviMod for NebulaBridge {
    fn on_load(_ctx: &ModContext) -> Result<Self> {
        nebula::init();
        Logger::get().info("[星云] 引擎已加载");
        Ok(Self { chat: None })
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

        // 事件通路自检：不依赖玩家进服，走完整的多插件分发链路（不广播、不取消）。
        let probe = dispatch_chat("星云测试", "控制台");
        let probe = if probe.is_empty() {
            "无插件响应".to_string()
        } else {
            probe
                .iter()
                .map(|(n, o)| format!("{n}→{o}"))
                .collect::<Vec<_>>()
                .join(" | ")
        };
        log.info(&format!("[星云] 事件自检：{probe}"));

        // 事件订阅只有一条：卸载插件不注销订阅，分发时按注册表过滤即可。
        self.chat = Some(event::subscribe(event::names::PLAYER_CHAT, |ev| {
            let Ok(raw) = ev.str_at("message") else {
                return;
            };
            let message = raw.to_owned();
            let player = ev.player().map(|p| p.name).unwrap_or_default();

            let mut cancelled = false;
            for (name, out) in dispatch_chat(&message, &player) {
                if out == "取消" {
                    cancelled = true;
                    continue;
                }
                if let Err(e) = Host::get().execute_command(&format!("say [{name}] {out}")) {
                    Logger::get().error(&format!("[星云] 插件 {name} 广播失败：{e}"));
                }
            }
            if cancelled {
                if let Err(e) = ev.cancel() {
                    Logger::get().error(&format!("[星云] 取消聊天事件失败：{e}"));
                }
            }
        })?);

        // 仅管理员(OP)可用：GameDirectors=1。普通玩家在命令系统层即被拒绝。
        command::register(
            "nebula",
            "星云插件管理：list / load / reload / unload（仅管理员）",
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
        let plugins: Vec<Plugin> = {
            let mut reg = reg_write();
            let v: Vec<Plugin> = reg.loaded.values().cloned().collect();
            reg.loaded.clear();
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
        // 兼容旧行为：/nebula 重载 == reload --all
        assert_eq!(
            parse_command("重载").unwrap(),
            Action::Reload(Target::All)
        );
        assert_eq!(
            parse_command("自检").unwrap(),
            Action::Check(Target::All)
        );
    }

    #[test]
    fn rejects_bad_commands() {
        assert!(parse_command("load").is_err()); // 必须给插件名或 --all
        assert!(parse_command("unload").is_err());
        assert!(parse_command("load a b").is_err());
        assert!(parse_command("frobnicate").is_err());
        assert!(parse_command("load ../evil").is_err());
        assert!(parse_command("load --all extra").is_err());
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
        let dir = std::env::temp_dir().join(format!("nebula_bridge_entry_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.n"), "[f]自检\na").unwrap();
        std::fs::write(dir.join("b.n"), "[f]自检\nb").unwrap();
        assert!(plugin_entry(&dir).is_err(), "多文件且无 main.n 应报错");
        std::fs::write(dir.join("main.n"), "[f]自检\nmain").unwrap();
        assert_eq!(plugin_entry(&dir).unwrap(), dir.join("main.n"));
        std::fs::remove_dir_all(&dir).ok();

        let single = std::env::temp_dir().join(format!("nebula_bridge_single_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&single);
        std::fs::write(single.join("only.n"), "[f]自检\nonly").unwrap();
        assert_eq!(plugin_entry(&single).unwrap(), single.join("only.n"));
        std::fs::remove_dir_all(&single).ok();
    }

    #[test]
    fn detects_triggers_without_running() {
        let lines: Vec<String> = "[f]自检\n好\n\n[事件]玩家聊天\n你好"
            .lines()
            .map(str::to_string)
            .collect();
        let dic = NebulaDic::from_lines("test.n", &lines);
        assert!(has_trigger(&dic, "自检"));
        assert!(has_event(&dic, "事件", "玩家聊天"));
        assert!(!has_trigger(&dic, "玩家聊天"));
        assert!(!has_event(&dic, "事件", "卸载"));
        assert!(!has_trigger(&dic, "卸载"));
    }
}
