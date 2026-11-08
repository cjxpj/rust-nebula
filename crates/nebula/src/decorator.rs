//! 构建期装饰器：`@$名称 参数...$` 在词条注册前运行一次。
//!
//! 装饰器词条 `[装饰器]名称 参数` 的正文输出最后一个非空行作为判定：
//! `true` 保留目标词条，`false` 移除目标词条；其它输出按错误处理并保留词条，
//! 让 `-check` 能报出问题而不至于静默删掉业务函数。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::model::{BuildDic, BuildValue, BuildWarning, DecoratorCall};

const DECORATOR_CATEGORY: &str = "装饰器";

/// 对当前文件已解析出的词条求值全部装饰器调用。
pub(crate) fn apply_decorators(
    dic_path: &str,
    chajian_text: &mut HashMap<String, Vec<Arc<BuildDic>>>,
    dic_text: &mut Vec<Arc<BuildDic>>,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut jobs: Vec<Arc<BuildDic>> = Vec::new();
    for list in chajian_text.values() {
        for entry in list {
            if !entry.decorators.is_empty() {
                jobs.push(entry.clone());
            }
        }
    }
    for entry in dic_text.iter() {
        if !entry.decorators.is_empty() {
            jobs.push(entry.clone());
        }
    }
    if jobs.is_empty() {
        return;
    }

    // 临时词库只包含当前文件已解析的条目；装饰器不能依赖 `[f]初始化` 里的模块状态。
    let mut bv = BuildValue::new();
    bv.dic = dic_text.clone();
    bv.dic_funcs = chajian_text.clone();
    let dic = crate::runner::NebulaDic::from_build_value(dic_path, bv);

    let mut disabled: HashSet<*const BuildDic> = HashSet::new();
    for entry in jobs.iter() {
        for call in entry.decorators.iter() {
            match crate::runner::call_category_func(&dic, DECORATOR_CATEGORY, &call.name, &call.args)
            {
                Some(out) => match verdict(&out) {
                    Some(false) => {
                        disabled.insert(Arc::as_ptr(entry));
                        break;
                    }
                    Some(true) => {}
                    None => warnings.push(result_warning(dic_path, call, &out)),
                },
                None => {
                    let declared = dic
                        .data
                        .dic_funcs
                        .get(DECORATOR_CATEGORY)
                        .and_then(|list| list.iter().find(|e| e.trigger == call.name));
                    match declared {
                        Some(def) => {
                            let rule = if def.param_rule.is_empty() {
                                "0"
                            } else {
                                def.param_rule.as_str()
                            };
                            let max = crate::inputs::rule_max(rule)
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "不限".to_string());
                            warnings.push(BuildWarning::new(
                                crate::diagnostic::code::DECORATOR_INVALID,
                                "error",
                                dic_path,
                                call.line,
                                1,
                                format!(
                                    "装饰器「{}」参数数量不符：最多 {} 个，实际 {} 个",
                                    call.name,
                                    max,
                                    call.args.len()
                                ),
                            ));
                        }
                        None => warnings.push(BuildWarning::new(
                            crate::diagnostic::code::DECORATOR_UNKNOWN,
                            "error",
                            dic_path,
                            call.line,
                            1,
                            format!(
                                "装饰器「{}」未声明：请在词库中写 `[装饰器]{} 参数`",
                                call.name, call.name
                            ),
                        )),
                    }
                }
            }
        }
    }

    // 被拒绝的词条从注册表移除；保留的词条清空装饰器元数据，避免被引入后重复求值。
    for list in chajian_text.values_mut() {
        list.retain(|entry| !disabled.contains(&Arc::as_ptr(entry)));
        for entry in list.iter_mut() {
            if !entry.decorators.is_empty() {
                Arc::make_mut(entry).decorators.clear();
            }
        }
    }
    chajian_text.retain(|_, list| !list.is_empty());

    dic_text.retain(|entry| !disabled.contains(&Arc::as_ptr(entry)));
    for entry in dic_text.iter_mut() {
        if !entry.decorators.is_empty() {
            Arc::make_mut(entry).decorators.clear();
        }
    }
}

/// 取装饰器输出的最后一个非空行作为判定。
fn verdict(out: &str) -> Option<bool> {
    let last = out.lines().rev().find(|line| !line.trim().is_empty())?;
    match last.trim().to_ascii_lowercase().as_str() {
        "true" | "真" | "是" => Some(true),
        "false" | "假" | "否" => Some(false),
        _ => None,
    }
}

fn result_warning(dic_path: &str, call: &DecoratorCall, out: &str) -> BuildWarning {
    let tail: String = out
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(40)
        .collect();
    BuildWarning::new(
        crate::diagnostic::code::DECORATOR_RESULT,
        "error",
        dic_path,
        call.line,
        1,
        format!(
            "装饰器「{}」必须输出 true 或 false，实际输出：{}",
            call.name,
            if tail.is_empty() { "空" } else { tail.as_str() }
        ),
    )
}
