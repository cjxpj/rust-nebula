//! 预编译检测：函数值回调（`%函数@名%`）里写模块变量。
//!
//! 引擎的函数值回调（WS 会话、事件监听、UI 动作、高阶函数回调……）每次调用都按注册点
//! 作用域的扁平快照重建回调帧：回调内对模块变量（顶层赋值、`[f]初始化` / `库初始化::库名`
//! 里的赋值，以及 `.变量` / `pub .变量` 库作用域变量）的写入随本次回调结束丢弃，下一次
//! 回调或其它线程读不到。QQ 官方机器人库曾把 WS 就绪标志存进模块 `状态表`，导致心跳
//! 线程永远读不到就绪标志、心跳帧发不出去、网关按心跳超时反复断连（上线 / 下线死循环）。
//!
//! 检查方式：收集本文件（库文件还会扫描同库其它 `.n`）的模块变量名与各函数「直接写了哪些
//! 模块变量 / 调用了哪些函数」，构造近似调用图；再在 `%函数@名%` 注册点看该回调能否沿调用
//! 链写到模块变量。只警告、不报错：同一回调在本次回调内自读自写仍能工作，只是不跨回调保留。

use super::vars::{
    data_block_open, dot_assign_keys, entry_bounds, is_block_key, line_writes_var, loop_head_of,
    DataBlock,
};
use crate::lang::parser::shared::text_box_body_mask;
use crate::lang::syntax::{entry_names, lex_assign, parse_entry_head};
use crate::runtime::core::model::BuildWarning;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

/// 一个函数直接写到的模块变量与调用到的函数名候选（跨文件按库合并）。
#[derive(Default, Clone)]
struct FuncInfo {
    writes: BTreeSet<String>,
    calls: Vec<String>,
}

/// 解析出来的整个词库（或整个库）的近似信息。
#[derive(Default)]
struct DictInfo {
    module_vars: HashSet<String>,
    funcs: HashMap<String, FuncInfo>,
}

/// 跳过掩码：文本框正文之外，再跳过结构块 / 原样 JSON 块 / 值链正文（块内 `键:值` 不是变量赋值）
/// 与 `[JSON]` 结构体正文。
fn skip_mask(lines: &[String]) -> Vec<bool> {
    let text_mask = text_box_body_mask(lines.iter().map(String::as_str));
    let mut out = vec![false; lines.len()];
    // `[JSON]` 类词条的正文是结构体字段声明，不是赋值。
    let mut in_json = false;
    let mut first_head_seen = false;
    let mut stack: Vec<DataBlock> = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        if text_mask.get(idx).copied().unwrap_or(false) {
            out[idx] = true;
            continue;
        }
        let t = raw.trim();
        if let Some(block) = stack.last_mut() {
            out[idx] = true;
            if block.feed(t) {
                stack.pop();
            } else if matches!(stack.last(), Some(DataBlock::Brace(_))) {
                if let Some(nested) = data_block_open(t) {
                    stack.push(nested);
                }
            }
            continue;
        }
        if t.starts_with('[') {
            let (category, _, _, _) = crate::lang::syntax::parse_trigger_prefix(t);
            if crate::toolkit::precompile::lint::indent_width(raw) == 0 && !first_head_seen {
                first_head_seen = true;
            }
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            continue;
        }
        if in_json && first_head_seen {
            out[idx] = true;
            continue;
        }
        if let Some(block) = data_block_open(t) {
            stack.push(block);
        }
    }
    out
}

/// 一行是否是缩进 0 的词条头（与 `entry_bounds` 的口径一致）。
fn is_entry_head_line(lines: &[String], mask: &[bool], k: usize) -> bool {
    !mask.get(k).copied().unwrap_or(false)
        && crate::toolkit::precompile::lint::indent_width(&lines[k]) == 0
        && crate::lang::syntax::is_any_entry_head_line(&lines[k])
}

/// 记录一行赋值（含多值 / 字段写入 / 显式 `.变量:`）里的变量基名。
fn collect_assign_names(t: &str, out: &mut HashSet<String>) {
    for key in dot_assign_keys(t) {
        out.insert(key);
    }
    let Some(a) = lex_assign(t) else {
        return;
    };
    for key in a.key.split(',') {
        let key = key.trim().trim_start_matches('*');
        if key.is_empty() || key.contains('%') {
            continue;
        }
        let base = key.split(['.', '[']).next().unwrap_or("").trim();
        // `_` / `忽` 是丢弃占位（`忽:$函数$` 丢弃返回值），`_名` / `名_` 是引擎魔术变量名，不算模块变量。
        if !base.is_empty()
            && !is_block_key(base)
            && base != "忽"
            && !base.starts_with('_')
            && !base.ends_with('_')
        {
            out.insert(base.to_string());
        }
    }
}

/// 收集本文件的模块变量名：第一个词条前的顶层赋值（含 `.变量:` / `pub .变量:` 声明）与
/// `[f]初始化` 词条里的赋值。函数 / `库初始化::库名` 词条里的赋值不算声明（其中的局部临时名
/// 与模块变量同名时会与普通局部赋值混淆，只作为「写入」在扫描函数时识别）。
fn collect_module_var_names(lines: &[String], mask: &[bool]) -> HashSet<String> {
    let mut vars = HashSet::new();
    let first_head = (0..lines.len())
        .find(|&k| is_entry_head_line(lines, mask, k))
        .unwrap_or(lines.len());
    for (idx, raw) in lines[..first_head].iter().enumerate() {
        if mask.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        collect_assign_names(t, &mut vars);
    }
    for idx in 0..lines.len() {
        if !is_entry_head_line(lines, mask, idx) {
            continue;
        }
        let Some(head) = parse_entry_head(lines[idx].trim()) else {
            continue;
        };
        // `[f]初始化` 是库模块变量的主要声明处；`库初始化::库名` 词条常拿 `.临时变量` 当
        // 过程临时名（如 `.如:`），不计入模块变量候选，避免把同名局部赋值误判成写模块变量。
        let init_entry = entry_names(&head).iter().any(|n| *n == "初始化");
        if !init_entry {
            continue;
        }
        let (_, end) = entry_bounds(lines, idx);
        for j in (idx + 1)..end {
            if mask.get(j).copied().unwrap_or(false) {
                continue;
            }
            let t = lines[j].trim();
            if t.is_empty() || t.starts_with("//") {
                continue;
            }
            collect_assign_names(t, &mut vars);
        }
    }
    vars
}

/// 词条头是否是可当作函数值传出的函数定义（`[函数]` / `[公开函数]` / `[广播函数]`，含类函数）。
fn is_func_entry(head: &crate::lang::syntax::EntryHead) -> bool {
    matches!(head.category.as_str(), "函数" | "公开函数" | "广播函数")
}

/// 函数头 / 函数框头声明的参数名（参数遮蔽同名模块变量，写参数不算写模块变量）。
fn add_param_shadows(param_rule: &str, shadow: &mut HashSet<String>) {
    let spec = crate::runtime::core::inputs::parse_param_spec(param_rule);
    for p in &spec.names {
        shadow.insert(p.name.clone());
    }
    if let Some(rest) = &spec.rest {
        shadow.insert(rest.name.clone());
    }
}

/// 一行里 `$...$` 调用到的函数名候选（近似调用图用，解析不到的名字直接忽略）。
fn line_call_targets(t: &str) -> Vec<String> {
    let chars: Vec<char> = t.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < chars.len() && chars[j] != '$' {
            j += 1;
        }
        if j >= chars.len() {
            break;
        }
        let seg: String = chars[start..j].iter().collect();
        i = j + 1;
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        let mut tokens = seg.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };
        let first = first.trim_start_matches(['!', '?']);
        if first.is_empty() || first.contains('%') || first.starts_with('[') {
            continue;
        }
        if let Some(rest) = first.strip_prefix('.') {
            // `$.变量 方法`：方法名是下一个 token；`.对象.方法`：取末段。
            let method = if rest.contains('.') {
                rest.rsplit('.').next().unwrap_or("")
            } else {
                tokens.next().unwrap_or("")
            };
            let m = method.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            if !m.is_empty() && m.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.push(m.to_string());
            }
            continue;
        }
        let token = first.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '.');
        if token.is_empty() {
            continue;
        }
        // `库.函数` / `对象.方法` 取末段；裸名原样保留。
        let last = token.rsplit('.').next().unwrap_or(token);
        if !last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_') {
            out.push(last.to_string());
        }
    }
    out
}

/// 扫描本文件里的函数定义，返回（可调用名列表, 直接写的模块变量与调用到的函数名）。
fn scan_file_funcs(
    lines: &[String],
    mask: &[bool],
    module_vars: &HashSet<String>,
) -> Vec<(Vec<String>, FuncInfo)> {
    let mut out = Vec::new();
    for idx in 0..lines.len() {
        if !is_entry_head_line(lines, mask, idx) {
            continue;
        }
        let Some(head) = parse_entry_head(lines[idx].trim()) else {
            continue;
        };
        if !is_func_entry(&head) {
            continue;
        }
        let names: Vec<String> = entry_names(&head)
            .into_iter()
            .filter(|n| !n.is_empty() && !n.starts_with("库初始化"))
            .map(str::to_string)
            .collect();
        if names.is_empty() {
            continue;
        }
        let (_, end) = entry_bounds(lines, idx);
        let mut shadow: HashSet<String> = HashSet::new();
        add_param_shadows(&head.param, &mut shadow);
        // 局部 `let` / `const`、循环变量、`try=` 捕获会遮蔽同名模块变量。
        for j in (idx + 1)..end {
            if mask.get(j).copied().unwrap_or(false) {
                continue;
            }
            let t = lines[j].trim();
            if t.is_empty() || t.starts_with("//") {
                continue;
            }
            if let Some(a) = lex_assign(t) {
                if matches!(
                    a.decl,
                    crate::lang::syntax::Decl::Let | crate::lang::syntax::Decl::Const
                ) {
                    for key in a.key.split(',') {
                        let base = key
                            .trim()
                            .trim_start_matches('*')
                            .split(['.', '['])
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !base.is_empty() {
                            shadow.insert(base.to_string());
                        }
                    }
                }
            }
            if let Some((kind, rest)) = loop_head_of(t) {
                match kind {
                    "each" => {
                        if let Some((names_part, _)) = rest.split_once('=') {
                            for n in names_part.split(',') {
                                let n = n.trim();
                                if !n.is_empty() {
                                    shadow.insert(n.to_string());
                                }
                            }
                        }
                    }
                    "loop" => {
                        if let Some((n, _)) = rest.split_once('=') {
                            let n = n.trim();
                            if !n.is_empty() {
                                shadow.insert(n.to_string());
                            }
                        }
                    }
                    _ => {
                        let n = rest.trim();
                        if !n.is_empty() {
                            shadow.insert(n.to_string());
                        }
                    }
                }
            }
            if let Some(rest) = t.strip_prefix("try=") {
                let n = rest.trim().trim_end_matches(':').trim();
                if !n.is_empty() {
                    shadow.insert(n.to_string());
                }
            }
        }
        let mut info = FuncInfo::default();
        for j in (idx + 1)..end {
            if mask.get(j).copied().unwrap_or(false) {
                continue;
            }
            let t = lines[j].trim();
            if t.is_empty() || t.starts_with("//") {
                continue;
            }
            for key in dot_assign_keys(t) {
                if !shadow.contains(&key) {
                    info.writes.insert(key);
                }
            }
            for name in module_vars {
                if shadow.contains(name) || info.writes.contains(name) {
                    continue;
                }
                if t.contains(name.as_str()) && line_writes_var(t, name) {
                    info.writes.insert(name.clone());
                }
            }
            // 异步任务派发（`#:$函数$` / `_#:$函数$`）不在当前回调的同步调用链里，不追。
            let async_spawn = t.starts_with("#:") || t.starts_with("_#:");
            if !async_spawn {
                info.calls.extend(line_call_targets(t));
            }
        }
        out.push((names, info));
    }
    out
}

/// 从词库路径找所属库根目录：向上找 `pkg` / `cloud-pkg`，再取下一级库目录。
fn library_root_dir(dic_path: &str) -> Option<PathBuf> {
    let path = Path::new(dic_path);
    let comps: Vec<Component<'_>> = path.components().collect();
    let mut root_idx = None;
    for (i, comp) in comps.iter().enumerate() {
        let Component::Normal(s) = comp else {
            continue;
        };
        let s = s.to_string_lossy();
        if (s == "pkg" || s == "cloud-pkg") && i + 1 < comps.len() {
            root_idx = Some(i);
        }
    }
    let idx = root_idx?;
    let mut root = PathBuf::new();
    for comp in &comps[..=idx + 1] {
        root.push(comp.as_os_str());
    }
    Some(root)
}

/// 递归列出库目录下的 `.n` 源码（跳过 `扩展` / `public` / `node_modules`、`_` / `.` 开头的目录与文件）。
fn list_lib_n_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if out.len() > 400 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if matches!(name.as_str(), "扩展" | "public" | "node_modules")
                || name.starts_with('.')
                || name.starts_with('_')
            {
                continue;
            }
            list_lib_n_files(&p, out);
            continue;
        }
        if !p.is_file() || name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        if name.to_ascii_lowercase().ends_with(".n") {
            out.push(p);
        }
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if let (Ok(x), Ok(y)) = (a.canonicalize(), b.canonicalize()) {
        return x == y;
    }
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
    norm(a) == norm(b)
}

/// 汇总当前文件与同库其它 `.n` 源码：模块变量名取并集，函数信息按可调用名合并（同名取并集）。
fn build_dict_info(lines: &[String], dic_path: &str) -> DictInfo {
    let mut files: Vec<Vec<String>> = vec![lines.to_vec()];
    if crate::lang::parser::shared::is_library_path(dic_path) {
        if let Some(root) = library_root_dir(dic_path) {
            let cur = Path::new(dic_path);
            let mut paths = Vec::new();
            list_lib_n_files(&root, &mut paths);
            for p in paths {
                if same_path(&p, cur) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&p) else {
                    continue;
                };
                files.push(crate::base::util::split_lines(&bytes));
            }
        }
    }
    let mut info = DictInfo::default();
    let masks: Vec<Vec<bool>> = files.iter().map(|f| skip_mask(f)).collect();
    for (f, m) in files.iter().zip(masks.iter()) {
        info.module_vars.extend(collect_module_var_names(f, m));
    }
    for (f, m) in files.iter().zip(masks.iter()) {
        for (names, fi) in scan_file_funcs(f, m, &info.module_vars) {
            for name in names {
                let slot = info.funcs.entry(name).or_default();
                slot.writes.extend(fi.writes.iter().cloned());
                slot.calls.extend(fi.calls.iter().cloned());
            }
        }
    }
    info
}

/// 按可调用名找函数（去 `库.` 前缀后精确匹配）。
fn resolve_func<'a>(name: &str, info: &'a DictInfo) -> Option<&'a FuncInfo> {
    if let Some(f) = info.funcs.get(name) {
        return Some(f);
    }
    let last = name.rsplit('.').next()?;
    info.funcs.get(last)
}

/// 从回调函数出发 BFS 找第一条能写到模块变量的调用链：返回（调用链, 写到的模块变量）。
///
/// `follow_calls` 为真时沿调用链追踪（WS 会话 / `事件.监听` 这类回调帧是全新的扁平快照，
/// 父链上没有真实模块帧，连被调函数里的模块变量写入也会丢）；为假时只看回调函数自己
/// 直接写的模块变量（UI 动作 / 高阶函数等宿主沿用调用方根帧，被调函数可能写回真实模块）。
fn writer_chain(
    start: &str,
    info: &DictInfo,
    follow_calls: bool,
) -> Option<(Vec<String>, BTreeSet<String>)> {
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, Vec<String>)> = VecDeque::new();
    queue.push_back((start.to_string(), vec![start.to_string()]));
    visited.insert(start.to_string());
    while let Some((name, path)) = queue.pop_front() {
        let Some(fi) = resolve_func(&name, info) else {
            continue;
        };
        if !fi.writes.is_empty() {
            return Some((path, fi.writes.clone()));
        }
        if !follow_calls {
            continue;
        }
        for call in &fi.calls {
            if !visited.insert(call.clone()) {
                continue;
            }
            // 只沿本词库 / 本库里定义过的函数继续追踪，内置函数忽略。
            if resolve_func(call, info).is_none() {
                continue;
            }
            let mut next = path.clone();
            next.push(call.clone());
            queue.push_back((call.clone(), next));
        }
    }
    None
}

/// 注册点宿主是否把回调放在「全新快照帧」里执行（父链不回真实模块）：WS 会话与 `事件.监听`。
/// 这类宿主连被调函数里的模块变量写入也会丢，检查时沿调用链继续追踪。
///
/// `.监听` 只有内置 `事件` 总线（`$对象.监听 事件名 %函数@回调%$`）与 WS 对象
/// （`$W.监听 %函数@会话%$`）是全新快照帧；词库自定义的 `$库.监听 角色 事件 目标 ... %函数@%$`
/// （如 2D 游戏引擎）参数更多、调用帧沿用库模块根，不沿调用链追踪。
fn lossy_chain_host(line: &str) -> bool {
    for seg in line.split('$').skip(1).step_by(2) {
        if !seg.contains("%函数@") {
            continue;
        }
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let Some(first) = tokens.first() else {
            continue;
        };
        let name = first
            .trim_start_matches(['!', '?'])
            .trim_start_matches('.')
            .rsplit('.')
            .next()
            .unwrap_or("");
        if matches!(name, "创建WS" | "注册WS") {
            return true;
        }
        if name == "监听" && tokens.len().saturating_sub(1) <= 2 {
            return true;
        }
    }
    false
}

/// 找出一行里所有 `%函数@名%` 引用：返回（字节下标, 函数名）。
fn func_value_refs(line: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = line[from..].find("%函数@") {
        let start = from + rel;
        let name_start = start + "%函数@".len();
        let Some(end_rel) = line[name_start..].find('%') else {
            break;
        };
        let name = line[name_start..name_start + end_rel].trim();
        if !name.is_empty() {
            out.push((start, name.to_string()));
        }
        from = name_start + end_rel + 1;
    }
    out
}

/// 预编译检查：`%函数@名%` 传出的回调若（沿调用链）写模块变量，写入不会跨回调保留。
pub(crate) fn check_callback_module_writes(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    // 快速预筛：没有函数值引用就不必扫描。
    if !lines.iter().any(|l| l.contains("%函数@")) {
        return;
    }
    let mask = skip_mask(lines);
    let info = build_dict_info(lines, dic_path);
    if info.funcs.is_empty() || info.module_vars.is_empty() {
        return;
    }
    // 同一个回调注册多次只在第一处警告一次（避免事件总线成排重复）。
    let mut reported: HashSet<String> = HashSet::new();
    for (idx, raw) in lines.iter().enumerate() {
        if mask.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if !t.contains("%函数@") {
            continue;
        }
        let follow_calls = lossy_chain_host(t);
        for (byte_pos, cb) in func_value_refs(raw) {
            if reported.contains(&cb) {
                continue;
            }
            let Some((chain, vars)) = writer_chain(&cb, &info, follow_calls) else {
                continue;
            };
            reported.insert(cb.clone());
            let vars_text = {
                let mut names: Vec<&str> = vars.iter().map(String::as_str).collect();
                let total = names.len();
                names.truncate(4);
                let mut s = names
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join("、");
                if total > names.len() {
                    s.push_str(&format!(" 等 {total} 个"));
                }
                s
            };
            let chain_text = chain
                .iter()
                .map(|n| format!("`{n}`"))
                .collect::<Vec<_>>()
                .join(" → ");
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::CALLBACK_MODULE_WRITE,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, byte_pos),
                format!(
                    "回调函数 `{cb}` 通过 `%函数@{cb}%` 注册后每次按注册点作用域的快照重建回调帧，其调用链{}会写模块变量 {}：写入随本次回调结束丢弃，下一次回调或其它线程读不到。跨回调 / 跨线程共享状态请改用 `$临时写$` / `$临时读$`（可带过期秒数）或 `$全局变量$`；只在回调内临时用的变量请用 `let` 声明在回调里",
                    if chain.len() > 1 {
                        format!("（{chain_text}）")
                    } else {
                        String::new()
                    },
                    vars_text
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::diagnostic::code;

    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        crate::lang::parser::build_dic(
            "测试.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings
    }

    fn hits(warnings: &[BuildWarning]) -> Vec<&BuildWarning> {
        warnings.iter().filter(|w| w.code == code::CALLBACK_MODULE_WRITE).collect()
    }

    /// `$.变量 方法` 取下一段方法名，`$库.函数` 取末段，`$对象.方法` 取末段。
    #[test]
    fn call_targets_parse_method_and_module_calls() {
        let t = line_call_targets("N:new $QQ协议 %节%$\n$.N WS心跳$");
        assert!(t.iter().any(|x| x == "WS心跳"), "{t:?}");
        let t = line_call_targets("$QQ协议.WS事件 %编%$");
        assert!(t.iter().any(|x| x == "WS事件"), "{t:?}");
        let t = line_call_targets("$!状态存 键 值$");
        assert!(t.iter().any(|x| x == "状态存"), "{t:?}");
    }

    /// WS 会话回调链写模块变量（顶层状态变量）→ 在 `%函数@` 注册点报 NEB0131。
    #[test]
    fn callback_chain_writing_module_var_warns() {
        let src = "\
状态:初始

[函数]处理
$状态存 就绪 1$

[函数]状态存 键 值
状态:$JSON设置文本 %状态% %键% %值%$

[f]main
W:$WS连接 ws://127.0.0.1:1/ false 100$
$W.监听 %函数@处理%$
";
        let w = build(src);
        let h = hits(&w);
        assert_eq!(h.len(), 1, "{:?}", h.iter().map(|x| &x.text).collect::<Vec<_>>());
        assert!(h[0].text.contains("`处理`"), "{}", h[0].text);
        assert!(h[0].text.contains("`状态`"), "{}", h[0].text);
        assert!(h[0].text.contains("`状态存`"), "调用链应经过状态存：{}", h[0].text);
        assert!(h[0].line >= 8, "警告应落在 %函数@ 所在行：{:?}", h[0]);
        assert_eq!(h[0].column, 7, "列号应指向 %函数@：{:?}", h[0]);
    }

    /// 只读模块变量 / 写本地变量 / 用 `$临时写$` / 用 `$全局变量$` 的回调不报。
    #[test]
    fn safe_callbacks_do_not_warn() {
        let ok_read = "\
状态:初始

[函数]处理
%状态%

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(ok_read)).is_empty());

        let ok_local = "\
状态:初始

[函数]处理
表:{}
表:改%状态%

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(ok_local)).is_empty());

        let ok_temp = "\
状态:初始

[函数]处理
$临时写 就绪 1$

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(ok_temp)).is_empty());

        let ok_global = "\
状态:初始

[函数]处理
$全局变量 状态 1$

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(ok_global)).is_empty());
    }

    /// 局部 `let` / 参数遮蔽同名模块变量时，写它不算写模块变量，不报。
    #[test]
    fn shadowed_module_var_does_not_warn() {
        let by_param = "\
状态:初始

[函数]处理 状态
状态:改%状态%

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(by_param)).is_empty());

        let by_let = "\
状态:初始

[函数]处理
let 状态:改
状态:再改

[f]main
$W.监听 %函数@处理%$
";
        assert!(hits(&build(by_let)).is_empty());
    }

    /// 只在函数内部 `$JSON设置 %状态表%` / 字段写入模块变量的回调同样报。
    #[test]
    fn json_and_field_writes_to_module_var_warn() {
        let src = "\
状态表:{}

[函数]处理
状态表.就绪:1

[f]main
$W.监听 %函数@处理%$
";
        let w = build(src);
        let h = hits(&w);
        assert_eq!(h.len(), 1, "{:?}", h.iter().map(|x| &x.text).collect::<Vec<_>>());
        assert!(h[0].text.contains("`状态表`"), "{}", h[0].text);
    }

    /// 非「全新快照」宿主（UI 动作 / 高阶函数）：回调自己直接写模块变量报；
    /// 只经被调函数写模块变量的不报（宿主沿用调用方根帧，被调函数可写回真实模块）。
    #[test]
    fn direct_write_warns_for_ui_host_but_chain_does_not() {
        let direct = "\
状态:初始

[函数]处理
状态:改

[f]main
$H.设置按钮 登录 - 主要 靠右 %函数@处理%$
";
        let w = build(direct);
        assert_eq!(hits(&w).len(), 1, "{:?}", hits(&w).iter().map(|x| &x.text).collect::<Vec<_>>());

        let chain = "\
状态:初始

[函数]处理
$写状态$

[函数]写状态
状态:改

[f]main
$H.设置按钮 登录 - 主要 靠右 %函数@处理%$
";
        let w = build(chain);
        assert!(
            hits(&w).is_empty(),
            "{:?}",
            hits(&w).iter().map(|x| &x.text).collect::<Vec<_>>()
        );

        // 同样的调用链换成 WS 会话 / 事件监听宿主：被调函数的写入也会丢 → 报。
        let ws = "\
状态:初始

[函数]处理
$写状态$

[函数]写状态
状态:改

[f]main
$W.监听 %函数@处理%$
";
        let w = build(ws);
        assert_eq!(
            hits(&w).len(),
            1,
            "{:?}",
            hits(&w).iter().map(|x| &x.text).collect::<Vec<_>>()
        );
    }

    /// 同一回调注册多行（事件总线成排监听）只警告一次。
    #[test]
    fn repeated_registration_warns_once() {
        let src = "\
状态:初始

[函数]处理
状态:改

[f]main
$事.监听 甲 %函数@处理%$
$事.监听 乙 %函数@处理%$
";
        let w = build(src);
        let h = hits(&w);
        assert_eq!(h.len(), 1, "{:?}", h.iter().map(|x| &x.text).collect::<Vec<_>>());
    }

    /// 库文件：`.变量` 库作用域变量由 `库初始化::库名` 词条声明，回调经跨文件调用链写入 → 报。
    #[test]
    fn library_cross_file_chain_warns() {
        let root = std::env::temp_dir().join(format!("nebula_cb_check_{}", std::process::id()));
        let lib = root.join("cloud-pkg").join("回调测试库");
        let _ = std::fs::remove_dir_all(&lib);
        std::fs::create_dir_all(lib.join("协议")).unwrap();
        std::fs::write(
            lib.join("状态.n"),
            "// 状态层\n.状态表:{}\n\n[函数]库初始化::回调测试库\n.状态表:{}\n\n[函数]状态存 键 值\n状态表:$JSON设置文本 %状态表% %键% %值%$\n\n[函数]连接存 键 值\n$状态存 %键% %值%$\n",
        )
        .unwrap();
        let entry = lib.join("入口.n");
        let main_src = "\
[函数]会话 帧
$心跳发送$

[函数]心跳发送
$连接存 就绪 1$

[f]启动
W:$WS连接 ws://127.0.0.1:1/ false 100$
$W.监听 %函数@会话%$
";
        std::fs::write(&entry, main_src).unwrap();
        crate::init();
        let warnings = crate::runtime::dict::runner::check_dic(
            &entry.to_string_lossy(),
            main_src,
        )
        .unwrap();
        let h = hits(&warnings);
        assert_eq!(
            h.len(),
            1,
            "跨文件调用链写库作用域变量应报：{:?}",
            warnings.iter().map(|x| &x.text).collect::<Vec<_>>()
        );
        assert!(h[0].text.contains("`状态表`"), "{}", h[0].text);
        assert!(h[0].text.contains("`连接存`"), "{}", h[0].text);
        let _ = std::fs::remove_dir_all(&root);
    }
}
