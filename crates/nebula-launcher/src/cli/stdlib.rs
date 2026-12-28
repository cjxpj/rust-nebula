//! `stdlib` 子命令：导出内置能力目录、按分组输出能力矩阵与校验目录快照。

use nebula::builtins::{
    catalog, catalog_json, Availability, BuiltinCategory, BuiltinMeta, Stability,
};

/// 当前构建预设对应的目录基线快照。
const BASELINE_STANDARD: &str = include_str!("../../../nebula/tests/assets/stdlib_catalog.standard.json");
/// 默认（最小特性）构建的目录基线快照。
const BASELINE_DEFAULT: &str = include_str!("../../../nebula/tests/assets/stdlib_catalog.default.json");

/// 选择当前构建预设的基线文本。
fn baseline_text() -> &'static str {
    if cfg!(feature = "standard") {
        BASELINE_STANDARD
    } else {
        BASELINE_DEFAULT
    }
}

/// 解析 `--category` 参数值。
fn parse_category(raw: &str) -> Result<BuiltinCategory, String> {
    BuiltinCategory::parse(raw).ok_or_else(|| {
        let known: Vec<&str> = BuiltinCategory::ALL.iter().map(|c| c.as_str()).collect();
        format!("未知分组：{raw}（可用：{}）", known.join(" / "))
    })
}

/// 参数规则字符串（`N` 或 `N..`）。
fn rule_text(meta: &BuiltinMeta) -> String {
    nebula::runtime::registry::catalog::rule_of(meta.l, meta.unlimited)
}

/// 稳定性展示文本（废弃项附替代名）。
fn stability_text(stability: &Stability) -> String {
    match stability {
        Stability::Deprecated {
            since,
            replacement: Some(replacement),
        } => format!("已废弃（自 {since}，替代 {replacement}）"),
        Stability::Deprecated {
            since,
            replacement: None,
        } => format!("已废弃（自 {since}）"),
        other => other.label().to_string(),
    }
}

/// 可用性展示文本。
fn availability_text(availability: &[Availability]) -> String {
    if availability.is_empty() {
        return "all".to_string();
    }
    availability
        .iter()
        .map(|a| a.as_str())
        .collect::<Vec<_>>()
        .join("+")
}

/// 能力需求展示文本。
fn caps_text(meta: &BuiltinMeta) -> String {
    if meta.caps.is_empty() {
        return "-".to_string();
    }
    meta.caps
        .iter()
        .map(|use_| {
            if use_.arg_indexes.is_empty() {
                use_.cap.to_string()
            } else {
                let args = use_
                    .arg_indexes
                    .iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                let net = if use_.net_resource { "*" } else { "" };
                format!("{}[{}]{}", use_.cap, args, net)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 按分组过滤目录条目。
fn filtered(category: Option<BuiltinCategory>) -> Vec<BuiltinMeta> {
    catalog()
        .into_iter()
        .filter(|meta| category.map_or(true, |c| meta.category == c))
        .collect()
}

/// 过滤 JSON 条目（保持其他字段不变）。
fn filtered_json(category: Option<BuiltinCategory>, value: &serde_json::Value) -> serde_json::Value {
    let Some(category) = category else {
        return value.clone();
    };
    let mut out = value.clone();
    if let Some(entries) = out.get_mut("entries").and_then(|v| v.as_array_mut()) {
        entries.retain(|entry| entry.get("category").and_then(|v| v.as_str()) == Some(category.as_str()));
    }
    out
}

/// 默认表格输出。
fn print_table(entries: &[BuiltinMeta]) {
    println!("名称\t分组\t参数\t稳定性\t可用性\t能力\t别名");
    for meta in entries {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            meta.name,
            meta.category.as_str(),
            rule_text(meta),
            stability_text(&meta.stability),
            availability_text(meta.availability),
            caps_text(meta),
            meta.alias_of.unwrap_or("-"),
        );
    }
    println!("\n共 {} 项（引擎 {} / 适配号 {}）", entries.len(), nebula::VERSION, nebula::LIB_ADAPTER_VERSION);
}

/// Markdown 能力矩阵输出。
fn print_markdown(entries: &[BuiltinMeta], filter: Option<BuiltinCategory>) {
    let mut out = String::new();
    out.push_str("# Nebula 内置能力矩阵\n\n");
    out.push_str(&format!("- 引擎版本：{}\n", nebula::VERSION));
    out.push_str(&format!("- 适配号：{}\n", nebula::LIB_ADAPTER_VERSION));
    let features = nebula::runtime::registry::catalog::build_features();
    out.push_str(&format!(
        "- 构建特性：{}\n\n",
        if features.is_empty() {
            "无（默认最小构建）".to_string()
        } else {
            features.join(", ")
        }
    ));
    out.push_str("| 分组 | 函数数 | 稳定 | 实验 | 内部 | 废弃 | 带能力 |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for category in BuiltinCategory::ALL {
        if filter.is_some() && filter != Some(*category) {
            continue;
        }
        let group: Vec<&BuiltinMeta> = entries.iter().filter(|m| m.category == *category).collect();
        if group.is_empty() {
            continue;
        }
        let count = |pred: &dyn Fn(&Stability) -> bool| {
            group.iter().filter(|m| pred(&m.stability)).count()
        };
        let stable = count(&|s| matches!(s, Stability::Stable));
        let experimental = count(&|s| matches!(s, Stability::Experimental));
        let internal = count(&|s| matches!(s, Stability::Internal));
        let deprecated = count(&|s| matches!(s, Stability::Deprecated { .. }));
        let with_caps = group.iter().filter(|m| !m.caps.is_empty()).count();
        out.push_str(&format!(
            "| {}（{}） | {} | {} | {} | {} | {} | {} |\n",
            category.label(),
            category.as_str(),
            group.len(),
            stable,
            experimental,
            internal,
            deprecated,
            with_caps
        ));
    }
    for category in BuiltinCategory::ALL {
        if filter.is_some() && filter != Some(*category) {
            continue;
        }
        let group: Vec<&BuiltinMeta> = entries.iter().filter(|m| m.category == *category).collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}（{}）\n\n", category.label(), category.as_str()));
        out.push_str("| 函数 | 参数 | 稳定性 | 可用性 | 能力 | 别名 |\n");
        out.push_str("| --- | --- | --- | --- | --- | --- |\n");
        for meta in group {
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} |\n",
                meta.name,
                rule_text(meta),
                stability_text(&meta.stability),
                availability_text(meta.availability),
                caps_text(meta),
                meta.alias_of.unwrap_or("-")
            ));
        }
    }
    print!("{out}");
}

/// 比较当前目录与基线，返回差异描述（空表示一致）。
fn diff_catalog(current: &serde_json::Value, baseline: &serde_json::Value) -> Vec<String> {
    let mut diffs = Vec::new();
    for key in ["engine_version", "adapter_version", "build_features"] {
        if current.get(key) != baseline.get(key) {
            diffs.push(format!(
                "{key}：当前 {}，基线 {}",
                current.get(key).cloned().unwrap_or(serde_json::Value::Null),
                baseline.get(key).cloned().unwrap_or(serde_json::Value::Null)
            ));
        }
    }
    let current_entries = current
        .get("entries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let baseline_entries = baseline
        .get("entries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let map_of = |entries: &[serde_json::Value]| -> std::collections::BTreeMap<String, serde_json::Value> {
        entries
            .iter()
            .filter_map(|entry| {
                let name = entry.get("name").and_then(|v| v.as_str())?.to_string();
                Some((name, entry.clone()))
            })
            .collect()
    };
    let cur = map_of(&current_entries);
    let base = map_of(&baseline_entries);
    for (name, value) in &cur {
        match base.get(name) {
            None => diffs.push(format!("新增：{name}")),
            Some(old) if old != value => diffs.push(format!("变更：{name}")),
            Some(_) => {}
        }
    }
    for name in base.keys() {
        if !cur.contains_key(name) {
            diffs.push(format!("移除：{name}"));
        }
    }
    diffs
}

/// 把 `--check` 结果输出为 JSON。
fn check_json(current: &serde_json::Value, baseline: &serde_json::Value, diffs: &[String]) -> String {
    let value = serde_json::json!({
        "ok": diffs.is_empty(),
        "preset": if cfg!(feature = "standard") { "standard" } else { "default" },
        "entries": current.get("entries").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0),
        "differences": diffs,
    });
    let _ = baseline;
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
}

/// `stdlib` 子命令入口。
pub(super) fn cmd_stdlib(args: &[String]) -> Result<i32, String> {
    let mut json = false;
    let mut md = false;
    let mut check = false;
    let mut category: Option<BuiltinCategory> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "--json" => json = true,
            "--md" => md = true,
            "--check" => check = true,
            "--category" => {
                i += 1;
                let Some(value) = args.get(i) else {
                    return Err("--category 需要一个分组名".to_string());
                };
                category = Some(parse_category(value)?);
            }
            "-h" | "--help" => {
                print_stdlib_help();
                return Ok(0);
            }
            s if s.starts_with("--category=") => {
                category = Some(parse_category(&s["--category=".len()..])?);
            }
            s if s.starts_with('-') => return Err(format!("未知参数：{s}")),
            other => return Err(format!("未知参数：{other}")),
        }
        i += 1;
    }
    nebula::init();
    let current = filtered_json(category, &catalog_json());
    if check {
        let baseline_text = baseline_text();
        let baseline: serde_json::Value = serde_json::from_str(baseline_text)
            .map_err(|e| format!("内置目录基线解析失败：{e}"))?;
        let baseline = filtered_json(category, &baseline);
        let diffs = diff_catalog(&current, &baseline);
        if json {
            println!("{}", check_json(&current, &baseline, &diffs));
        } else if diffs.is_empty() {
            println!(
                "内置能力目录与基线一致（{} 项）",
                current
                    .get("entries")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0)
            );
        } else {
            println!("内置能力目录与基线不一致：");
            for diff in &diffs {
                println!("  {diff}");
            }
        }
        return Ok(if diffs.is_empty() { 0 } else { 1 });
    }
    let entries = filtered(category);
    if json {
        let rendered =
            serde_json::to_string_pretty(&current).map_err(|e| format!("生成 JSON 失败：{e}"))?;
        println!("{rendered}");
    } else if md {
        print_markdown(&entries, category);
    } else {
        print_table(&entries);
    }
    Ok(0)
}

/// `stdlib` 帮助文本。
fn print_stdlib_help() {
    println!("用法：nebula stdlib [--json] [--md] [--category <分组>] [--check]");
    println!("  默认输出表格：名称 / 分组 / 参数 / 稳定性 / 可用性 / 能力 / 别名。");
    println!("  --json      输出机器可读目录 JSON（engine_version / adapter_version / build_features / entries）。");
    println!("  --md        按分组输出 Markdown 能力矩阵。");
    println!("  --category  只看指定分组（core / text / math / codec / io / net / data / media / system / class / runtime）。");
    println!("  --check     与当前构建预设的基线快照比对，不一致退出码 1。");
    println!("  -h, --help  显示本帮助。");
}
