//! `types` 子命令：类型表达式转 TypeScript 类型；整库模式校验类型表达式并导出接口签名。

use super::print_help;

/// 解析输出版本的类型表达式；`--lib` 整库模式批量校验并导出签名。
pub(super) fn cmd_types(args: &[String]) -> Result<i32, String> {
    let mut name: Option<String> = None;
    let mut lib: Option<String> = None;
    let mut json = false;
    let mut check = false;
    let mut exprs: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(0);
            }
            "--name" => {
                i += 1;
                let Some(n) = args.get(i) else {
                    return Err("--name 缺少名称".to_string());
                };
                name = Some(n.clone());
            }
            "--lib" | "--dir" => {
                i += 1;
                let Some(d) = args.get(i) else {
                    return Err("--lib 缺少目录".to_string());
                };
                lib = Some(d.clone());
            }
            "--json" => json = true,
            "--check" => check = true,
            other => exprs.push(other),
        }
        i += 1;
    }
    if let Some(dir) = lib {
        return cmd_types_lib(&dir, json, check);
    }
    if exprs.is_empty() {
        return Err(
            "用法：nebula types [--name 名称] '<类型表达式>' 或 nebula types --lib <目录> [--json] [--check]"
                .to_string(),
        );
    }
    if let Some(n) = name {
        if exprs.len() != 1 {
            return Err("--name 只能配合一个类型表达式".to_string());
        }
        let ty = nebula::lang::types::parse_type(exprs[0])?;
        println!("export type {n} = {};", ts_type(&ty));
        return Ok(0);
    }
    for raw in exprs {
        let ty = nebula::lang::types::parse_type(raw)?;
        println!("{}", ts_type(&ty));
    }
    Ok(0)
}

/// 整库模式：递归扫描目录里的 `.n` 词库，校验类型表达式并导出各文件的接口签名。
fn cmd_types_lib(dir: &str, json: bool, check: bool) -> Result<i32, String> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return Err(format!("--lib 目录不存在：{dir}"));
    }
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    collect_n_files(root, &mut files);
    files.sort();
    if files.is_empty() {
        return Err(format!("目录里没有 .n 词库：{dir}"));
    }
    let mut sigs: Vec<nebula::toolkit::precompile::signatures::LibrarySignatures> = Vec::new();
    let mut issues: Vec<String> = Vec::new();
    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let rel = file
            .strip_prefix(root)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        let sig = nebula::toolkit::precompile::signatures::signatures_from_text(&rel, &text);
        // 类型表达式校验：编译告警里的未知类型 / 类型不符属于整库类型问题。
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let warnings = nebula::lang::parser::build_dic(&rel, &lines).warnings;
        for w in warnings {
            if matches!(
                w.code.as_str(),
                "NEB0051" | "NEB0052" | "NEB0053" | "NEB0054"
            ) {
                issues.push(format!(
                    "{}:{} [{}] {}",
                    w.file, w.line, w.code, w.text
                ));
            }
        }
        sigs.push(sig);
    }
    if json {
        let arr: Vec<serde_json::Value> = sigs.iter().map(|s| s.to_json()).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "library": dir, "files": arr, "issues": issues }))
                .unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        for sig in &sigs {
            println!("{}", sig.brief());
            for f in &sig.functions {
                println!("  {}", f.summary());
            }
            for c in &sig.classes {
                println!("  [类]{}", c.name);
                for ctor in &c.constructors {
                    println!("    {}", ctor.summary());
                }
                for m in &c.methods {
                    println!("    {}", m.summary());
                }
            }
            for s in &sig.structs {
                let fields: Vec<String> = s
                    .fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {t}"))
                    .collect();
                println!("  [结构体]{} {{{}}}", s.name, fields.join(", "));
            }
            for iface in &sig.interfaces {
                let methods: Vec<String> = iface
                    .methods
                    .iter()
                    .map(|m| match (&m.params, &m.ret) {
                        (Some(n), Some(r)) => format!("{}({}) => {}", m.name, n, r),
                        (Some(n), None) => format!("{}({})", m.name, n),
                        (None, Some(r)) => format!("{} => {}", m.name, r),
                        (None, None) => m.name.clone(),
                    })
                    .collect();
                println!("  [接口]{} {{{}}}", iface.name, methods.join(", "));
            }
        }
        for issue in &issues {
            eprintln!("{issue}");
        }
    }
    if check && !issues.is_empty() {
        return Ok(1);
    }
    Ok(0)
}

/// 递归收集目录里的 `.n` 词库文件（跳过隐藏目录与 `node_modules`）。
fn collect_n_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        if path.is_dir() {
            collect_n_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "n") {
            out.push(path);
        }
    }
}

/// Nebula 类型 → TypeScript 类型表达式。
fn ts_type(ty: &nebula::lang::types::Type) -> String {
    use nebula::lang::types::Type;
    match ty {
        Type::Any | Type::Json => "any".to_string(),
        Type::Text | Type::Bytes => "string".to_string(),
        Type::Number | Type::Time | Type::Integer => "number".to_string(),
        Type::Bool => "boolean".to_string(),
        Type::Null => "null".to_string(),
        Type::List(t) => format!("Array<{}>", ts_type(t)),
        Type::Map(_, v) => format!("Record<string, {}>", ts_type(v)),
        Type::Record(fields) => {
            let body = fields
                .iter()
                .map(|(n, t)| format!("{}: {};", ts_key(n), ts_type(t)))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{{ {body} }}")
        }
        Type::Tuple(ts) => format!(
            "[{}]",
            ts.iter().map(ts_type).collect::<Vec<_>>().join(", ")
        ),
        Type::Optional(t) => format!("{} | null", ts_type(t)),
        Type::Union(ts) => ts.iter().map(ts_type).collect::<Vec<_>>().join(" | "),
        Type::Enum => "{ 枚举: string; 变体: string }".to_string(),
        Type::FuncList => "Record<string, Function>".to_string(),
        // 结果值对应 `{ 成功: boolean; 值?: T; 错误?: unknown }`。
        Type::Result(inner) => match inner.as_ref() {
            Type::Any => "{ 成功: boolean; 值?: any; 错误?: unknown }".to_string(),
            other => format!(
                "{{ 成功: boolean; 值?: {}; 错误?: unknown }}",
                ts_type(other)
            ),
        },
        Type::Error => "{ 类型: string; 信息: string }".to_string(),
        // 泛型变量在 CLI 的单类型表达式里没有绑定上下文，按 any 导出。
        Type::Var(_) => "any".to_string(),
    }
}

/// 合法 TS 标识符原样输出，其余字段名按字符串字面量转义。
fn ts_key(name: &str) -> String {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
    let rest_ok = name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if first_ok && rest_ok {
        name.to_string()
    } else {
        format!("{:?}", name)
    }
}
