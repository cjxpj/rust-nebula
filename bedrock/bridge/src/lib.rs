//! 星云 × LeviLamina 桥接插件（多插件版）。
//!
//! 结构：LeviLamina 事件总线 → Pier（C ABI）→ 本 cdylib → nebula 引擎（同进程 rlib）。
//!
//! 插件约定：服务端工作目录 `nebula/<插件名>/` 的**一个文件夹就是一个插件**，文件夹名即插件名。
//! 入口优先取 `main.n`；没有 `main.n` 时，目录里唯一的一个 `.n` 文件也可作为入口。
//! `_` 或 `.` 开头的文件夹视为禁用，不参与扫描。
//!
//! 事件用词库的 `[事件]玩家聊天` / `[事件]方块破坏` 接收；桥接层把游戏能力以**全局对象 `mc`**
//! 提供给词库（直接 `$mc.取方块 …$` / `$mc.破坏方块 …$`，无需 `$new`、无需 `$引入`），业务逻辑
//! 全部写在词库里，Rust 侧只做：扫描/加载插件、注入原子函数、注入事件变量、分发事件、广播词库返回的文本。
//!
//! `/nebula load/reload/unload <插件名>|--all` 仅管理员（OP）可用；开发/部署说明见同目录 `README.md`。

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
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
    Ok(Plugin {
        name: name.to_string(),
        entry,
        dic: Arc::new(dic),
        entries,
    })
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
    if !has_trigger(&plugin.dic, trigger) {
        return None;
    }
    let out = one_line(&nebula::dic_run(&plugin.dic, trigger));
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

/// 物品 → `{"名称":..,"数量":..,"耐久":..,"最大耐久":..}`。
fn item_json(item: &ItemStack) -> String {
    let name = item.type_name().unwrap_or_default();
    let count = item.count().unwrap_or(0);
    let mut s = format!("{{\"名称\":{},\"数量\":{count}", json_str(&name));
    if let Ok(dmg) = item.damage() {
        s.push_str(&format!(",\"耐久\":{dmg}"));
    }
    if let Ok(max) = item.max_damage() {
        s.push_str(&format!(",\"最大耐久\":{max}"));
    }
    s.push('}');
    s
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

    // 破坏方块 维度 X Y Z（设空气 + 原地掉落）
    m.insert(
        "破坏方块".into(),
        Arc::new(|d: &mut DicInputs| -> HookResult {
            let (dim, (x, y, z)) = arg_pos(d);
            let block = Block::at(dim, x, y, z);

            // 掉落物必须在设空气之前读好。物品形态可能为空或数量为 0，
            // 那样 popResource 会静默不生成掉落，所以用方块名兜底。
            let block_name = block.read().map(|i| i.name).unwrap_or_default();
            let drop_item = block
                .as_item()
                .ok()
                .filter(|i| i.count().unwrap_or(0) > 0 && !i.type_name().unwrap_or_default().is_empty())
                .or_else(|| {
                    let name = block_name.trim();
                    (!name.is_empty() && name != "minecraft:air")
                        .then(|| ItemStack::create(name, 1))
                });

            if block.set("minecraft:air").is_ok() {
                if let Some(item) = drop_item {
                    // 物品形态的 SNBT 偶尔不被 popResource 接受，用最小 SNBT 再试一次。
                    if block.pop_resource(&item).is_err() {
                        if let Some(name) = item.type_name().ok().filter(|n| !n.is_empty()) {
                            let _ = block.pop_resource(&ItemStack::create(&name, 1));
                        }
                    }
                }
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

    m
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
    /// 通用变量：任何事件都会注入。
    fn base_vars(&self) -> Vec<(String, String)> {
        vec![
            ("玩家".to_string(), self.player.clone()),
            ("管理员".to_string(), bool_label(self.admin).to_string()),
            ("潜行".to_string(), bool_label(self.sneaking).to_string()),
            ("模式".to_string(), self.mode.clone()),
            ("工具".to_string(), self.tool.clone()),
        ]
    }

    /// 方块破坏事件额外变量；坐标以 `{"x":..,"y":..,"z":..}` 注入，可直接写 `%坐标.x%`。
    fn block_vars(&self) -> Vec<(String, String)> {
        let mut v = self.base_vars();
        let (x, y, z) = self.pos;
        v.push(("方块".to_string(), self.block.clone()));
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
        let p = Val::arc();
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

/// 执行一次事件：分发到词库，广播文本输出，词库调用 `$mc.取消事件$` 时撤销事件。
fn run_event(ev: &mut Event, trigger: &str, vars: &[(String, String)]) {
    CANCEL_EVENT.with(|c| c.set(false));
    let outputs = dispatch(trigger, vars);
    for (plugin, text) in outputs {
        if let Err(e) = Host::get().execute_command(&format!("say [{plugin}] {text}")) {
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
        self.destroy = None;
        self.sneak.clear();
        // 停用后事件不再送达；清掉缓存的潜行状态，避免重载后残留旧会话数据。
        sneaking_set()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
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
    }

    #[test]
    fn rejects_bad_commands() {
        assert!(parse_command("load").is_err());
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

    /// 方法表完整性：新增 / 改名 / 删除方法后必须同步这里，防止词库调用的方法被悄悄改掉。
    #[test]
    fn mc_method_table_is_complete() {
        const EXPECTED: &[&str] = &[
            // 方块
            "取方块",
            "取方块数据",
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
        assert_eq!(
            m.len(),
            EXPECTED.len(),
            "mc 方法数与清单不一致，请同步 EXPECTED（当前 {} 个）",
            m.len()
        );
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
                    "\n[f]加载\n{name}已加载\n\n[事件]玩家聊天\n{body}\n\n[事件]方块破坏\n{body}\n"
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

        // 连锁砍树会调用这两个方法；测试环境没有玩家/背包，按空操作处理。
        for name in ["提示", "扣耐久"] {
            m.insert(name.to_string(), hook(|_d| ok_empty()));
        }

        m.insert(
            "取消事件".into(),
            hook(|_d| {
                CANCEL_EVENT.with(|c| c.set(true));
                ok_empty()
            }),
        );

        publish_mc(m);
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
        p.set("玩家", Value::Str("Steve".into()));
        p.set("管理员", Value::Str("是".into()));
        p.set("潜行", Value::Str("否".into()));
        p.set("模式", Value::Str("生存".into()));
        p.set("工具", Value::Str("minecraft:diamond_axe".into()));
        p.set("维度", Value::Str("0".into()));
        p.set(
            "坐标",
            Value::Str("{\"x\":0,\"y\":64,\"z\":0}".into()),
        );
        p.set("方块", Value::Str("minecraft:oak_log".into()));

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
