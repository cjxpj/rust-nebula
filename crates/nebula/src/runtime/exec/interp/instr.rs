use super::*;

pub(super) fn dic_run_instrs_inner(ctx: &ExecCtx, instrs: &[Instr], skip_line: Option<bool>) -> String {
    // 运行监听守卫：开启时登记当前执行帧、当前行与运行变量，关闭时为空操作。
    let _monitor = crate::toolkit::monitor::enter(ctx);
    // `%名%` 的 `[变量]` / `[公开变量]` 按当前词条所属库判定可见性。
    let _owner = crate::runtime::render::template::enter_owner(ctx.owner.clone());
    ctx.output.clear();
    if !ctx.dic.has_classes() {
        if ctx.val.scope.class_is_set() {
            ctx.val.scope.set_class(None);
        }
        if ctx.val.root().class_is_set() {
            ctx.val.root().set_class(None);
        }
    } else {
        let classes = ctx.dic.class_values();
        ctx.val.scope.set_class(Some(classes.clone()));
        ctx.val.root().set_class(Some(classes));
    }

    if ctx.trigger {
        let mut trigger = crate::runtime::core::model::MAIN_TRIGGER.to_string();
        let mut get_dic_trigger = crate::runtime::core::model::MAIN_TRIGGER.to_string();
        if let Some(Value::Str(s)) = ctx.val.scope.get("触发词") {
            trigger = s;
        } else {
            ctx.val.scope.set("触发词", Value::Str(trigger.clone()));
        }
        if let Some(Value::Str(s)) = ctx.val.scope.get("触发") {
            get_dic_trigger = s;
        } else {
            ctx.val
                .scope
                .set("触发", Value::Str(get_dic_trigger.clone()));
        }
        run_trigger(&trigger, &get_dic_trigger, &ctx.val.scope);
    }

    // MIR 前缀快路径：仅在无调试/监听/覆盖率劫持时尝试；Deopt 后由 VM 从对应指令继续。
    let mut start_pc = 0usize;
    let mut mir_done: Option<String> = None;
    if crate::runtime::exec::mir::enabled()
        && !crate::toolkit::debug::attached()
        && !crate::toolkit::monitor::active()
        && !crate::toolkit::coverage::is_active()
    {
        if let Some(first) = instrs.first() {
            if let Some(mir) = first.mir_compiled(instrs) {
                match crate::runtime::exec::mir::interpret(ctx, &mir) {
                    crate::runtime::exec::mir::MirOutcome::Done(s) => mir_done = Some(s),
                    crate::runtime::exec::mir::MirOutcome::Deopt { pc, .. } => start_pc = pc,
                }
            }
        }
    }
    let out = match mir_done {
        Some(s) => s,
        None => {
            let mut rt = Interp {
                ctx,
                fe_frames: Vec::new(),
            };
            if start_pc == 0 {
                vm::run_with(instrs, &mut rt, skip_line)
            } else {
                vm::run_from(instrs, &mut rt, start_pc)
            }
        }
    };
    if let Some(kind) = crate::security::quota::take_exceeded() {
        let mut out = out;
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(kind.message());
        out
    } else {
        out
    }
}

/// JSON 点路径的基座：类实例（`类名` 指向自己 / `实例` 变量）时，第一段键是实例字段，
/// 返回字段底层值、剩余键与写回目标；普通变量原样返回。
#[allow(clippy::type_complexity)]
pub(super) fn json_member_base(
    ctx: &ExecCtx,
    base: &str,
    keys: Vec<String>,
) -> Option<(
    Value,
    Vec<String>,
    Option<(Arc<crate::runtime::core::model::ClassInstance>, String)>,
)> {
    let (val, owner) = match ctx.val.get(base) {
        Some(Value::Class(ci)) => {
            let first = keys.first()?.clone();
            let cur = ci.local_value.get_raw(&first).unwrap_or(Value::Null);
            (cur, Some((ci, first)))
        }
        Some(v) => (v, None),
        None => {
            let inst = ctx.val.scope.self_class()?;
            if base != crate::runtime::core::model::SELF
                && !crate::runtime::core::model::instance_named(&ctx.dic.class, &inst, base)
            {
                return None;
            }
            let first = keys.first()?.clone();
            let cur = inst.local_value.get_raw(&first).unwrap_or(Value::Null);
            (cur, Some((inst, first)))
        }
    };
    let rest = if owner.is_some() {
        keys[1..].to_vec()
    } else {
        keys
    };
    Some((val, rest, owner))
}

/// 成员赋值右值：按普通赋值语义求值（`@` 复制 / `[算式]` / `::` 纯文本等）。
/// `seed` 为复合赋值的起点值。返回 None 表示求值中已触发停止，调用方直接收尾。
pub(super) fn eval_member_assign(
    ctx: &ExecCtx,
    line: i64,
    op: &str,
    rhs: &str,
    seed: Option<Value>,
) -> Option<Value> {
    if let Some(s) = seed {
        ctx.val.scope.set(MEMBER_TEMP, s);
    }
    let synthesized = format!("{MEMBER_TEMP}{op}{rhs}");
    run_leaf(ctx, line, &synthesized, None);
    let v = ctx.val.get(MEMBER_TEMP).unwrap_or(Value::Null);
    ctx.val.scope.remove_key(MEMBER_TEMP);
    if let Some(module) = ctx.val.scope.nearest_module() {
        module.remove_key(MEMBER_TEMP);
    }
    if ctx.stop() {
        return None;
    }
    Some(v)
}

/// 运行期 `$引入 <目标>$`（正文 / 任务体，如 `_#:$引入 %库%$`）：
/// 编译库入口并执行初始化、登记广播函数；头部 `$引入` 仍走编译期合并。
pub(super) fn try_runtime_import(ctx: &ExecCtx, text: &str) -> bool {
    let text = text.trim();
    if !text.starts_with("$引入 ") || !text.ends_with('$') {
        return false;
    }
    let Some((_, raw)) = crate::lang::syntax::parse_import_line(text) else {
        return false;
    };
    let target = any_to_string(&runs(ctx, &raw));
    let target = target.trim();
    if target.is_empty() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(e) = crate::runtime::dict::startup::import_library_runtime(target) {
        handle_func_error(ctx, "引入", &e.message, false);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = target;
        handle_func_error(ctx, "引入", "运行期引入不支持当前平台", false);
    }
    true
}
