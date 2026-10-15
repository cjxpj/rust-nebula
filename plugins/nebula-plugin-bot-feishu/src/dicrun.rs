//! 「事件 → 触发词 → 逐词库执行 → 动作回传」执行器。
//!
//!   - `[内部]` / `$调用$` 延迟回调已按引擎导出能力等价实现：向词库注入原生函数 `调用`
//!     （`my_func`，`$调用 延迟毫秒 触发词$` 时异步等待后按 `[内部]触发词` 执行并回发），
//!     内部触发复用引擎的 `runner::dic_run_event(dic, "内部", trigger)`；
//!   - 外部词库（`ExtraDic`，宿主下发）已支持：`list_dic_files` 会追加该机器人的外部词库
//!     （执行路径 `virtual`，内容取自 `real`）。

use std::sync::{Arc, OnceLock};

use nebula_engine::inputs::DicInputs;
use nebula_engine::runner::{dic_run_timeout, NebulaDic};
use nebula_engine::Value;

use crate::config::{self, FeishuConfig};
use crate::lark;

/// 词库执行超时（毫秒）。`0` 表示不限时。
const DIC_TIMEOUT_MS: u64 = 0;

/// 结果回传目标。
#[derive(Debug, Clone)]
pub enum ReplyTarget {
    /// 群聊：chat_id。
    Group(String),
    /// 私聊：open_id。
    Private(String),
}

/// 遍历词库目录，注入全局变量并以 `trigger` 逐个执行；输出经 `\\r`→换行后回传。
pub fn run_bot_dic(
    cfg: &FeishuConfig,
    vars: Vec<(String, String)>,
    trigger: &str,
    target: ReplyTarget,
) {
    for (path, real) in list_dic_files(cfg) {
        let cfg = cfg.clone();
        let vars = vars.clone();
        let trigger = trigger.to_string();
        let target = target.clone();
        std::thread::spawn(move || run_one(&cfg, &vars, &trigger, &target, &path, real.as_deref()));
    }
}

fn run_one(
    cfg: &FeishuConfig,
    vars: &[(String, String)],
    trigger: &str,
    target: &ReplyTarget,
    path: &str,
    real: Option<&str>,
) {
    // 外部词库：内容取自真实路径 `real`，但执行路径仍用虚拟路径 `path`（账号上下文归属该账号）。
    let mut dic = match real {
        Some(r) => match std::fs::read_to_string(r) {
            Ok(t) => NebulaDic::from_text(path, &t),
            Err(_) => return,
        },
        None => match NebulaDic::from_file(path) {
            Ok(d) => d,
            Err(_) => return,
        },
    };
    for (k, v) in vars {
        dic.val.g.set(k, Value::Str(v.clone()));
    }
    // 注入「调用」延迟回调（`$调用 延迟毫秒 触发词$`）。
    // 词库尚在构建时无法取得自身句柄，用 OnceLock 回填，函数执行时句柄必已就绪。
    let holder: Arc<OnceLock<Arc<NebulaDic>>> = Arc::new(OnceLock::new());
    if let Some(bv) = Arc::get_mut(&mut dic.data) {
        let h = holder.clone();
        let c = cfg.clone();
        let t = target.clone();
        bv.my_func.insert(
            "调用".to_string(),
            Arc::new(move |d: &mut DicInputs| {
                let delay = d.int(1).max(0) as u64;
                let trig = d.inputs.string_after(2);
                let h = h.clone();
                let c = c.clone();
                let t = t.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    let Some(dic) = h.get() else { return };
                    // `[内部]触发词` 执行。
                    let out = nebula_engine::runner::dic_run_event(dic.as_ref(), "内部", &trig);
                    let msg = out.replace("\\r", "\n");
                    if !msg.is_empty() {
                        let _ = deliver(&c, &t, &msg);
                    }
                });
                Ok(Value::Str(String::new()))
            }),
        );
    }
    let arc = Arc::new(dic);
    let _ = holder.set(arc.clone());
    let outcome = dic_run_timeout(&arc, trigger, DIC_TIMEOUT_MS);
    let out = outcome.output.replace("\\r", "\n");
    if out.is_empty() {
        return;
    }
    let _ = deliver(cfg, target, &out);
}

fn deliver(cfg: &FeishuConfig, target: &ReplyTarget, msg: &str) -> Result<String, String> {
    match target {
        ReplyTarget::Group(chat_id) => lark::send_group_text(cfg, chat_id, msg),
        ReplyTarget::Private(open_id) => lark::send_private_text(cfg, open_id, msg),
    }
}

/// 判断用户是否在主人（管理员）列表中，是则返回匹配到的条目，否则返回 `null`。
/// 读取 `<账号路径>/admin.txt`，逗号分隔。
pub fn is_admin(dic_root: &str, user_id: &str) -> String {
    let p = config::app_dir().join(dic_root).join("admin.txt");
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    for s in text.split(',') {
        let id = s.trim();
        if !id.is_empty() && id == user_id {
            return id.to_string();
        }
    }
    "null".to_string()
}

/// 列出待执行的词库来源：优先 `<账号路径>/dic/*.n`，否则 `<账号路径>/*.n` 或单个 `.n`，
/// 并追加该机器人已注册的外部词库。
/// 返回 `(执行路径, 内容真实路径)`；`real` 为 `Some` 时表示外部词库（内容在账号目录之外）。
pub fn list_dic_files(cfg: &FeishuConfig) -> Vec<(String, Option<String>)> {
    let base = config::app_dir().join(cfg.dic_root());
    let dir = if base.join("dic").is_dir() {
        base.join("dic")
    } else {
        base
    };

    let mut out: Vec<(String, Option<String>)> = Vec::new();
    if dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.to_ascii_lowercase().ends_with(".n") {
                    out.push((e.path().to_string_lossy().to_string(), None));
                }
            }
        }
    } else if dir
        .extension()
        .map(|e| e.eq_ignore_ascii_case("n"))
        .unwrap_or(false)
    {
        out.push((dir.to_string_lossy().to_string(), None));
    }
    out.sort();
    // 追加宿主下发的外部词库（不落盘到账号目录）。
    for (virtual_path, real) in nebula_engine::runtime_bus::extra_dics(&cfg.dic_root()) {
        out.push((virtual_path, Some(real)));
    }
    out
}
