//! `types` 子命令：类型表达式转 TypeScript 类型。

use super::print_help;

pub(super) fn cmd_types(args: &[String]) -> Result<i32, String> {
    let mut name: Option<String> = None;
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
            other => exprs.push(other),
        }
        i += 1;
    }
    if exprs.is_empty() {
        return Err("用法：nebula types [--name 名称] '<类型表达式>'".to_string());
    }
    if let Some(n) = name {
        if exprs.len() != 1 {
            return Err("--name 只能配合一个类型表达式".to_string());
        }
        let ty = nebula::types::parse_type(exprs[0])?;
        println!("export type {n} = {};", ts_type(&ty));
        return Ok(0);
    }
    for raw in exprs {
        let ty = nebula::types::parse_type(raw)?;
        println!("{}", ts_type(&ty));
    }
    Ok(0)
}

/// Nebula 类型 → TypeScript 类型表达式。
fn ts_type(ty: &nebula::types::Type) -> String {
    use nebula::types::Type;
    match ty {
        Type::Any | Type::Json => "any".to_string(),
        Type::Text | Type::Bytes => "string".to_string(),
        Type::Int | Type::Float | Type::Time => "number".to_string(),
        Type::Decimal => "string".to_string(),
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
