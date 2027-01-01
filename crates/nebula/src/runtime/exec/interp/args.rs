use super::*;

/// 按 [函数]名 名 名:默认值 / 名=类型 的空格规则把命名参数注入函数帧。
pub(super) fn apply_named_params(ctx: &ExecCtx, rule: &str, funcv: &Val) {
    let spec = crate::runtime::core::inputs::parse_param_spec(rule);
    apply_named_params_spec(ctx, &spec, funcv);
}

/// 用已缓存的参数规则注入命名参数。
pub(super) fn apply_named_params_spec(
    ctx: &ExecCtx,
    spec: &crate::runtime::core::inputs::ParamSpec,
    funcv: &Val,
) {
    if !spec.is_named() {
        return;
    }
    // 参数默认值只在库作用域里插值（`funcv.parent()`：库内是库模块，普通词库是实例根），
    // 不读调用方执行帧的局部变量，也不读同函数其它参数（要传值请显式传参）；
    // `vv` 传 None：不额外回退全局变量，找不到的 `%名%` 原样保留成字面量。
    let lib_scope = funcv.parent();
    let fallback_root = ctx.val.root();
    let default_scope: &Val = lib_scope.as_deref().unwrap_or(fallback_root.as_ref());
    for (i, p) in spec.names.iter().enumerate() {
        let pos = format!("参数{}", i + 1);
        let provided = match funcv.get_raw(&pos) {
            Some(Value::Str(s)) if s.is_empty() => None,
            Some(v) => Some(v),
            None => None,
        };
        let value = match provided {
            Some(v) => v,
            None => match &p.default {
                Some(d) => val_text(default_scope, None, &Value::Str(d.clone())),
                None => Value::Str(String::new()),
            },
        };
        funcv.set(&p.name, value);
    }
}

/// 实参里是否出现与声明参数名匹配的 `名:值`。
pub(super) fn has_named_args(args: &Args, spec: &crate::runtime::core::inputs::ParamSpec) -> bool {
    spec.is_named()
        && args.list.iter().skip(1).any(|v| match v {
            Value::Str(s) => s
                .split_once(':')
                .is_some_and(|(k, _)| spec.names.iter().any(|p| p.name == k)),
            _ => false,
        })
}

/// 按声明顺序重排 `名:值` 具名实参：命中的名字写入对应位置，其余实参按原顺序补位。
pub(super) fn reorder_named_args(args: &Args, rule: &str) -> Args {
    let spec = crate::runtime::core::inputs::parse_param_spec(rule);
    reorder_named_args_spec(args, &spec)
}

/// 用已缓存的参数规则重排具名实参。
pub(super) fn reorder_named_args_spec(
    args: &Args,
    spec: &crate::runtime::core::inputs::ParamSpec,
) -> Args {
    if !spec.is_named() || args.list.len() <= 1 || !has_named_args(args, spec) {
        return args.clone();
    }
    let mut slots: Vec<Option<Value>> = vec![None; spec.names.len()];
    let mut positional: Vec<Value> = Vec::new();
    for arg in args.list.iter().skip(1) {
        if let Value::Str(s) = arg {
            if let Some((key, value)) = s.split_once(':') {
                if let Some(i) = spec.names.iter().position(|p| p.name == key) {
                    slots[i] = Some(Value::Str(value.to_string()));
                    continue;
                }
            }
        }
        positional.push(arg.clone());
    }
    let mut out = Vec::with_capacity(args.list.len());
    out.push(args.list[0].clone());
    let mut pi = 0usize;
    for slot in slots {
        if let Some(v) = slot {
            out.push(v);
        } else if pi < positional.len() {
            out.push(positional[pi].clone());
            pi += 1;
        } else {
            out.push(Value::Str(String::new()));
        }
    }
    out.extend(positional.into_iter().skip(pi));
    Args { list: out }
}

/// 解析函数调用实参：%变量% 保留值、[算术] 求值、其余做变量插值。
pub(super) fn resolve_call_args(ctx: &ExecCtx, args: &Args) -> Args {
    let mut inputs = Args {
        list: vec![Value::Null; args.len() + 1],
    };
    for (i, line) in args.list.iter().enumerate() {
        if let Value::Str(s) = line {
            if let Some(name) = s.strip_prefix('%').and_then(|t| t.strip_suffix('%')) {
                if crate::runtime::core::value::is_plain_render_name(name) && !s.contains('[') {
                    inputs.list[i] = match ctx.val.get(name) {
                        Some(v) => v,
                        None => Value::Str(s.clone()),
                    };
                    continue;
                }
            }
        }
        inputs.list[i] = match line {
            Value::Str(s) => eval_arg_text(ctx, s),
            other => other.clone(),
        };
    }
    inputs
}

/// 绑定变长参数 `...名称`：固定参数之后的实参收成数组写入 `%名称%`。
pub(super) fn apply_rest_param(rule: &str, funcv: &Val, values: &[Value]) {
    let spec = crate::runtime::core::inputs::parse_param_spec(rule);
    apply_rest_param_spec(&spec, funcv, values);
}

/// 用已缓存的参数规则绑定变长参数。
pub(super) fn apply_rest_param_spec(
    spec: &crate::runtime::core::inputs::ParamSpec,
    funcv: &Val,
    values: &[Value],
) {
    let Some(rest) = &spec.rest else {
        return;
    };
    let items: Vec<Value> = values.iter().skip(spec.names.len()).cloned().collect();
    funcv.set(&rest.name, Value::tuple(items));
}

/// 实参是否为展开写法 `...表达式`（`\...` 表示字面量省略号，不展开）。
pub(super) fn is_spread_arg(s: &str) -> bool {
    s.starts_with("...") && s.len() > 3 && !s.starts_with("\\...")
}

/// 实参里是否有需要展开的 `...%数组%`。
pub(super) fn has_spread_args(args: &Args) -> bool {
    args.list
        .iter()
        .skip(1)
        .any(|v| matches!(v, Value::Str(s) if is_spread_arg(s)))
}

/// 展开 `...%值%`：数组元素逐个作为独立实参并保留原始类型，字符串按字符拆分，其它按单个实参处理。
pub(super) fn expand_spread_args(ctx: &ExecCtx, args: &Args) -> Args {
    let mut out = Vec::with_capacity(args.list.len());
    if let Some(first) = args.list.first() {
        out.push(first.clone());
    }
    for arg in args.list.iter().skip(1) {
        let Value::Str(s) = arg else {
            out.push(arg.clone());
            continue;
        };
        if let Some(lit) = s.strip_prefix("\\...") {
            // `\...` 转义：还原成字面量省略号，不做展开。
            out.push(Value::Str(format!("...{}", lit)));
            continue;
        }
        if let Some(rest) = s.strip_prefix("...") {
            if !rest.is_empty() {
                match eval_arg_text(ctx, rest) {
                    Value::List(items) => {
                        // 展开后保留元素原始类型：结构化值（数组 / 对象 / 类等）不转成字符串。
                        out.extend(items.iter());
                    }
                    Value::Tuple(items) => {
                        out.extend(items.iter().cloned());
                    }
                    // 字符串按字符拆分：`$函数 ...%文本%$` 等价于每个字符一个实参。
                    Value::Str(text) => {
                        out.extend(text.chars().map(|c| Value::Str(c.to_string())));
                    }
                    other => out.push(Value::Str(any_to_string(&other))),
                }
                continue;
            }
        }
        out.push(arg.clone());
    }
    Args { list: out }
}

/// 用真实的参数列表覆盖 run_trigger_interp 按空格切分出的 参数1..。
pub(super) fn apply_positional_args(ctx: &ExecCtx, raw_args: &[String], funcv: &Val) -> Vec<Value> {
    let values: Vec<Value> = raw_args.iter().map(|s| Value::Str(s.clone())).collect();
    apply_positional_args_values(ctx, &values, funcv)
}

/// Value 版本：结构化实参（List / Map / Func 等）不再被 `string_after_list` 抹成空串。
pub(super) fn apply_positional_args_values(
    ctx: &ExecCtx,
    values: &[Value],
    funcv: &Val,
) -> Vec<Value> {
    let mut out = Vec::with_capacity(values.len());
    for (i, v) in values.iter().enumerate() {
        let resolved = match v {
            Value::Str(s) => eval_arg_text(ctx, s),
            other => other.clone(),
        };
        funcv.set(&format!("参数{}", i + 1), resolved.clone());
        funcv.set(&format!("括号{}", i + 1), resolved.clone());
        out.push(resolved);
    }
    out
}
