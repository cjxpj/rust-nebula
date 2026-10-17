//! 插件注入的原生类 `词库函数`（读取目标词库的函数清单）。
//!
//! 由库加载器在启动时经 [`nebula_engine::imports::register_injected_class`] 登记到
//! 「插件注入原生类」注册表，**任何词库无需 `$引入`** 即可：
//! ```text
//! P:$new 词库函数$
//! $P.列表 <词库文件>$
//! ```
//!
//! 语义：读 `<词库文件>`（`NebulaDic::from_file`）→ 取其 `函数` 与 `公开函数` 两个类别 →
//! 输出 JSON 数组 `[{"name":函数名,"rule":参数规则}]`（面板「沙箱按函数调用」的选单数据源）。
//! 文件缺失 / 读取失败 → 返回 `[]`（不报错）。
//!
//! **入参约定**：类方法的原生 `fn_map` 收到的是 `[方法名, 参数1, …]`
//! （见 `interp::run_class_method`），故 `d.inputs.string(1)` 即第一个方法参数。

use std::collections::HashMap;
use std::sync::Arc;

use nebula_engine::inputs::DicInputs;
use nebula_engine::model::NasFunc;
use nebula_engine::{EngineError, Value};

/// 读词库文件并列出其全局函数（`函数` / `公开函数`）：`[{"name":…,"rule":…}]`。
fn list_funcs(path: &str) -> String {
    if path.trim().is_empty() {
        return "[]".to_string();
    }
    let Ok(dic) = nebula_engine::runner::NebulaDic::from_file(path) else {
        return "[]".to_string();
    };
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for cat in ["函数", "公开函数"] {
        let Some(list) = dic.data.dic_funcs.get(cat) else {
            continue;
        };
        for it in list {
            if nebula_engine::model::is_reserved_trigger(&it.trigger) {
                continue;
            }
            // 去掉 `->出参` 后缀（与函数索引同规则）。
            let name = match it.trigger.rfind("->") {
                Some(i) => it.trigger[..i].to_string(),
                None => it.trigger.clone(),
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(serde_json::json!({ "name": name, "rule": it.param_rule }));
        }
    }
    serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_string())
}

/// 注册注入类 `词库函数`（幂等：重复调用覆盖同名方法表）。
pub fn register() {
    let mut methods: HashMap<String, NasFunc> = HashMap::new();

    // 列表 <词库文件>：输出该词库的函数清单 JSON。
    methods.insert(
        "列表".to_string(),
        Arc::new(|d: &mut DicInputs| -> Result<Value, EngineError> {
            Ok(Value::Str(list_funcs(&d.inputs.string(1))))
        }) as NasFunc,
    );

    nebula_engine::imports::register_injected_class("词库函数", methods);
}
