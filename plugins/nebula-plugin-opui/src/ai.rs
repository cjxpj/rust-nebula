//! AI 域。
//!
//! 已实现：AI 任务会话（增删改查 / 持久化 / 发送消息 / 压缩 / 导入导出）、技能、智能体、
//! 项目记忆与任务布局、文件改动记录（列出 / 回撤 / 确认）、内联补全，以及工具子集
//! （文件读写、词库编译/运行/IR 生成、网页词库 `.wn` 读写检查与运行、图片信息、技能读取、
//! 智能体交接、文档检索）。
//!
//! 协作链路：上游 SSE 流式增量 → `ai_stream_*` 广播；工具执行审批闸门（`ai_tool_approval`）；
//! 文件改动快照 / 逐行 diff（`ai_file_changed` / `ai_file_diff`）；生成终止（`cancel_ai_chat`）；
//! 上游限流 / 过载自动重试退避。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use once_cell::sync::Lazy;
use serde_json::{json, Value};

use nebula_engine::{dic_run_timeout, NebulaDic, PluginContext};

use crate::common::{app_dir, arr, b, data_dir, err, i, ok, reg, s};

// ===================== 常量 =====================

const DEFAULT_AI_MODEL: &str = "deepseek-flash";
const DEFAULT_AI_CONTEXT_LENGTH: i64 = 512 * 1024;
const DEFAULT_AI_PERMISSION_MODE: &str = "auto";
const DEFAULT_AI_AUTO_CONTINUE_MAX: i64 = 8;

const SESSION_KEEP_MESSAGES: usize = 20;
const SESSION_MEMORY_MAX_RUNES: usize = 4000;
const SESSION_TITLE_MAX_RUNES: usize = 40;
const TITLE_MAX_RUNES: usize = 40;
const SKILL_NAME_MAX_RUNES: usize = 40;
const SKILL_DESC_MAX_RUNES: usize = 500;
const SKILL_CONTENT_MAX_RUNES: usize = 40000;
const AGENT_NAME_MAX_RUNES: usize = 40;
const AGENT_SYSTEM_MAX_RUNES: usize = 20000;
const AGENT_PROMPT_MAX_RUNES: usize = 8000;
const IMAGE_MAX_BYTES: usize = 20 << 20;
const IMAGE_MAX_PER_MESSAGE: usize = 6;

const TOOL_MAX_ROUNDS: usize = 16;
const TOOL_READ_MAX_RUNES: usize = 60000;
const TOOL_OUTPUT_MAX_RUNES: usize = 20000;
const DIC_LIST_MAX: usize = 300;

const BUILTIN_SKILL_ID_PREFIX: &str = "builtin:";
const BUILTIN_AGENT_ID_PREFIX: &str = "builtin:";
const BUILTIN_SKILL_TOOLS: &str = "词库工具能力";
const BUILTIN_SKILL_SYNTAX: &str = "词库语法结构";

const AI_DIC_SYSTEM_PROMPT: &str = "你是 Nebula 词库（.n / .wn 文件）开发助手。回答必须以本次对话实际提供的信息为准，不得臆造。\n\
可以调用工具读写应用目录下的文件、编译与运行词库；写或修改词库代码前先读取相关语法文档并逐条复核，严格按文档原文书写。\n\
修改词库时：小范围改动必须用 edit_dic 做精确局部替换（old_string 带足上下文并确保唯一），只有新建文件或整体重写才用 save_dic；每次改动后检查返回的编译诊断，有 error 必须继续修正，不要声称已完成。\n\
【Nebula2 语法速查（必须遵守，禁止使用 JavaScript / Python 语法）】\n\
- 缩进块：不用大括号、不用分号、不写闭合行；顶层语句不能有前导缩进。\n\
- 变量：`名字:值`；引用 `%名字%`；算术 `[a+b]`；取余 `$计算 a 除余 b$`。\n\
- 入口与函数：`[f]main` 为入口；`[公开函数]名称(参数1)` 定义函数，参数用 `%参数1%`；调用 `$名称 参数值$`；返回 `>返回 文案`。\n\
- 条件：`如果 %x% < 2:` + 缩进正文；分支写 `否则如果 条件:` / `否则:`；相等用 `==`。\n\
- 循环：`循环 i=1~60:`（含两端）、`循环 i=3:`、`遍历 k,v=%JSON%:`；退出用 `>终止循环`。\n\
- 捕获：`try 错:` + 缩进正文，主动抛错用 `$报错 文案$`。\n\
- 输出：直接写一行文本（可含 `%变量%` / `[...]`），不要用 print/out 等函数。\n\
- 写 .n/.wn 必须用 save_dic 或 edit_dic（write_file 不能写词库文件）。\n\
输出要求：只输出与词库开发相关的内容，简洁直接；需要给出代码时使用 Markdown 围栏代码块包裹；若用户提供了编译错误或警告信息，优先逐条修复并说明原因。";

const AI_COMPLETE_SYSTEM_PROMPT: &str = "你是 Nebula 词库（.n 文件）代码补全引擎。根据用户给出的上下文，在【光标处】续写最符合语境的词库代码。\n\
要求：1. 只输出需要插入到【光标处】的代码，禁止输出任何解释、注释说明或 Markdown 代码围栏；2. 保持与上下文一致的语言风格与缩进；3. 无法确定时输出空字符串。";

// ===================== 基础工具 =====================

fn now_secs() -> i64 {
    chrono::Local::now().timestamp()
}

fn now_millis() -> i64 {
    chrono::Local::now().timestamp_millis()
}

/// AI 数据目录：`private/ai`（智能体 / 会话 / 技能 / 记忆 /
/// 任务布局 / 文件改动 / 图片统一放这里）。
fn ai_dir() -> PathBuf {
    static DIR: Lazy<PathBuf> = Lazy::new(|| {
        let dir = data_dir().join("private").join("ai");
        // 兼容早期 Rust 版本误写在 `<数据目录>/ai` 的数据：新目录尚未建立时整体搬过去，
        // 避免升级后丢失智能体 / 会话 / 记忆等。
        let legacy = data_dir().join("ai");
        if legacy.is_dir() && !dir.exists() {
            if let Some(parent) = dir.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::rename(&legacy, &dir);
        }
        dir
    });
    DIR.clone()
}

fn images_dir() -> PathBuf {
    ai_dir().join("images")
}

fn read_json_file(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&text).ok()
}

fn write_json_file(path: &Path, v: &Value) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(v) {
        let _ = std::fs::write(path, text);
    }
}

fn write_text_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
}

fn new_id(prefix: &str) -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("{}{}{}", prefix, now_millis(), &raw[..12])
}

fn clip_runes(s: &str, max: usize) -> String {
    let rs: Vec<char> = s.chars().collect();
    if rs.len() <= max {
        s.to_string()
    } else {
        let head: String = rs[..max].iter().collect();
        format!("{}\n…(内容过长已截断)", head)
    }
}

fn rune_len(s: &str) -> usize {
    s.chars().count()
}

/// 取可选字段：键缺失或值非字符串时返回 None（「未提供即不改」的语义）。
fn opt_str(d: &Value, k: &str) -> Option<String> {
    d.get(k).and_then(|v| v.as_str()).map(|x| x.to_string())
}

// ===================== 路径安全校验 =====================

fn check_rel_path(rel: &str) -> bool {
    let p = rel.trim().replace('\\', "/");
    if p.is_empty() {
        return true;
    }
    if p.starts_with('/') {
        return false;
    }
    if p.len() >= 2 && p.as_bytes()[1] == b':' {
        return false;
    }
    !p.split('/').any(|seg| seg == "..")
}

fn abs_of(rel: &str) -> PathBuf {
    app_dir().join(rel.trim().replace('\\', "/"))
}

fn check_dic_path(p: &str) -> bool {
    check_rel_path(p) && p.trim().to_lowercase().ends_with(".n")
}

fn check_web_dic_path(p: &str) -> bool {
    check_rel_path(p) && p.trim().to_lowercase().ends_with(".wn")
}

fn check_dic_or_web_path(p: &str) -> bool {
    check_dic_path(p) || check_web_dic_path(p)
}

// ===================== AI 配置 =====================

#[derive(Clone)]
struct AiCfg {
    open: bool,
    base_url: String,
    api_key: String,
    model: String,
    timeout: i64,
    inline_complete: bool,
    vision: bool,
    max_tokens: i64,
    reasoning: bool,
    reasoning_effort: String,
    reasoning_model: String,
    approval_mode: String,
    auto_continue: bool,
    auto_continue_max: i64,
    default_agent_id: String,
}

impl Default for AiCfg {
    fn default() -> Self {
        AiCfg {
            open: false,
            base_url: String::new(),
            api_key: String::new(),
            model: DEFAULT_AI_MODEL.to_string(),
            timeout: 120,
            inline_complete: true,
            vision: false,
            max_tokens: 0,
            reasoning: false,
            reasoning_effort: String::new(),
            reasoning_model: String::new(),
            approval_mode: DEFAULT_AI_PERMISSION_MODE.to_string(),
            auto_continue: true,
            auto_continue_max: DEFAULT_AI_AUTO_CONTINUE_MAX,
            default_agent_id: String::new(),
        }
    }
}

fn unquote(v: &str) -> String {
    let t = v.trim();
    let t = t.split(" #").next().unwrap_or(t).trim();
    let t = t.trim_matches('"').trim_matches('\'');
    t.trim().to_string()
}

fn ai_bool(v: &str) -> Option<bool> {
    match unquote(v).to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// 从 `private/system/config.yaml` 的 [AI] 段做 best-effort 读取（无 YAML 依赖，只认简单 key: value）。
fn apply_cfg_file(cfg: &mut AiCfg) {
    let path = app_dir().join("private/system/config.yaml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let mut in_ai = false;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if trimmed.ends_with(':') && !trimmed.contains(' ') {
            in_ai = trimmed.eq_ignore_ascii_case("AI:");
            continue;
        }
        if indent == 0 && trimmed.ends_with(':') {
            in_ai = false;
            continue;
        }
        if !in_ai {
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim().to_lowercase();
        match key.as_str() {
            "open" => {
                if let Some(x) = ai_bool(v) {
                    cfg.open = x;
                }
            }
            "base_url" => cfg.base_url = unquote(v),
            "api_key" | "apikey" | "key" => cfg.api_key = unquote(v),
            "model" => {
                let m = unquote(v);
                if !m.is_empty() {
                    cfg.model = m;
                }
            }
            "timeout" => {
                if let Ok(n) = unquote(v).parse::<i64>() {
                    cfg.timeout = n;
                }
            }
            "inline_complete" => {
                if let Some(x) = ai_bool(v) {
                    cfg.inline_complete = x;
                }
            }
            "vision" => {
                if let Some(x) = ai_bool(v) {
                    cfg.vision = x;
                }
            }
            "max_tokens" => {
                if let Ok(n) = unquote(v).parse::<i64>() {
                    cfg.max_tokens = n;
                }
            }
            "approval_mode" => {
                let m = unquote(v);
                if !m.is_empty() {
                    cfg.approval_mode = m;
                }
            }
            "auto_continue" => {
                if let Some(x) = ai_bool(v) {
                    cfg.auto_continue = x;
                }
            }
            "auto_continue_max" => {
                if let Ok(n) = unquote(v).parse::<i64>() {
                    cfg.auto_continue_max = n;
                }
            }
            "default_agent_id" => cfg.default_agent_id = unquote(v),
            "reasoning" => {
                if let Some(x) = ai_bool(v) {
                    cfg.reasoning = x;
                }
            }
            "reasoning_effort" => cfg.reasoning_effort = unquote(v),
            "reasoning_model" => cfg.reasoning_model = unquote(v),
            _ => {}
        }
    }
}

fn env_str(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// 读取管理面板「基础配置 → AI」维护的模型列表（当前选中模型）。
/// 面板把模型写在 `AI.模型列表` JSON 里，旧版平铺键读取不到，这里统一桥接。
fn apply_panel_ai_config(cfg: &mut AiCfg) {
    let Some(v) = crate::sys::ai_runtime_config() else {
        return;
    };
    let st = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    if let Some(x) = v.get("open").and_then(|x| x.as_bool()) {
        cfg.open = x;
    }
    if let Some(x) = v.get("inline_complete").and_then(|x| x.as_bool()) {
        cfg.inline_complete = x;
    }
    if let Some(x) = v.get("auto_continue").and_then(|x| x.as_bool()) {
        cfg.auto_continue = x;
    }
    if let Some(x) = v.get("auto_continue_max").and_then(|x| x.as_i64()) {
        cfg.auto_continue_max = x.max(0);
    }
    if let Some(x) = v.get("timeout").and_then(|x| x.as_i64()) {
        if x > 0 {
            cfg.timeout = x;
        }
    }
    if let Some(x) = v.get("max_tokens").and_then(|x| x.as_i64()) {
        cfg.max_tokens = x;
    }
    if let Some(x) = v.get("vision").and_then(|x| x.as_bool()) {
        cfg.vision = x;
    }
    if let Some(x) = v.get("reasoning").and_then(|x| x.as_bool()) {
        cfg.reasoning = x;
    }
    let approval = st("approval_mode");
    if !approval.is_empty() {
        cfg.approval_mode = normalize_permission_mode(&approval);
    }
    let agent = st("default_agent_id");
    if !agent.is_empty() {
        cfg.default_agent_id = agent;
    }
    let base = st("base_url");
    if !base.is_empty() {
        cfg.base_url = base;
    }
    let key = st("api_key");
    if !key.is_empty() {
        cfg.api_key = key;
    }
    let model = st("model");
    if !model.is_empty() {
        cfg.model = model;
    }
    cfg.reasoning_effort = st("reasoning_effort");
    cfg.reasoning_model = st("reasoning_model");
}

fn load_config_ai() -> AiCfg {
    let mut cfg = AiCfg::default();
    apply_cfg_file(&mut cfg);
    apply_panel_ai_config(&mut cfg);
    if let Some(v) = env_str("NEBULA_AI_BASE_URL") {
        cfg.base_url = v;
    }
    if let Some(v) = env_str("NEBULA_AI_API_KEY") {
        cfg.api_key = v;
    }
    if let Some(v) = env_str("NEBULA_AI_MODEL") {
        cfg.model = v;
    }
    if let Some(v) = env_str("NEBULA_AI_OPEN") {
        if let Some(x) = ai_bool(&v) {
            cfg.open = x;
        }
    }
    // 未显式开启但已配置接口地址时，按可用处理（配置体系未完整移植，避免一律报「AI 未启用」）
    if !cfg.base_url.trim().is_empty() {
        cfg.open = true;
    }
    cfg
}

/// 新任务的默认模型：当前面板选中的模型优先，未配置时回退内置默认值。
fn default_session_model() -> String {
    let m = load_config_ai().model.trim().to_string();
    if m.is_empty() {
        DEFAULT_AI_MODEL.to_string()
    } else {
        m
    }
}

fn cfg_from_request(req: &nebula_engine::ApiRequest) -> AiCfg {
    let mut cfg = load_config_ai();
    if let Some(v) = req.data.get("base_url").and_then(|x| x.as_str()) {
        if !v.trim().is_empty() {
            cfg.base_url = v.trim().to_string();
        }
    }
    if let Some(v) = req.data.get("api_key").and_then(|x| x.as_str()) {
        if !v.trim().is_empty() {
            cfg.api_key = v.trim().to_string();
        }
    }
    if let Some(v) = req.data.get("model").and_then(|x| x.as_str()) {
        if !v.trim().is_empty() {
            cfg.model = v.trim().to_string();
        }
    }
    if let Some(v) = req.data.get("timeout").and_then(|x| x.as_i64()) {
        if v > 0 {
            cfg.timeout = v;
        }
    }
    if let Some(v) = req.data.get("max_tokens").and_then(|x| x.as_i64()) {
        cfg.max_tokens = v;
    }
    if let Some(v) = req.data.get("vision").and_then(|x| x.as_bool()) {
        cfg.vision = v;
    }
    if let Some(v) = req.data.get("open").and_then(|x| x.as_bool()) {
        cfg.open = v;
    }
    cfg
}

fn check_ready(cfg: &AiCfg, for_complete: bool) -> Result<(), String> {
    if !cfg.open {
        return Err("AI 未启用，请先在「基础配置 → AI」中开启".to_string());
    }
    if cfg.base_url.trim().is_empty() {
        return Err("未配置 AI 接口地址，请先在「基础配置 → AI」中填写".to_string());
    }
    if for_complete && !cfg.inline_complete {
        return Err("未开启代码补全".to_string());
    }
    Ok(())
}

// ===================== 协作链路：流式推送 / 终止 / 审批 =====================

/// 一轮生成的推送上下文：`stream_id` 为空表示不推送（单轮工具调用 / 内联补全等）。
#[derive(Clone)]
struct Emitter {
    stream_id: String,
    session_id: String,
}

impl Emitter {
    fn none() -> Self {
        Emitter {
            stream_id: String::new(),
            session_id: String::new(),
        }
    }
    fn enabled(&self) -> bool {
        !self.stream_id.is_empty()
    }
    fn send(&self, type_name: &str, mut data: Value) {
        if !self.enabled() {
            return;
        }
        if let Some(o) = data.as_object_mut() {
            o.insert("id".to_string(), json!(self.stream_id));
            o.insert("session_id".to_string(), json!(self.session_id));
        }
        nebula_engine::runtime_bus::broadcast(type_name, &data);
    }
    fn reasoning(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.send(
            "ai_stream_delta",
            json!({ "kind": "reasoning", "text": text }),
        );
    }
    fn content(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.send(
            "ai_stream_delta",
            json!({ "kind": "content", "text": text }),
        );
    }
    fn retry(&self, reason: &str, attempt: u64, seconds: u64) {
        self.send(
            "ai_stream_delta",
            json!({
                "kind": "retry",
                "reason": reason,
                "attempt": attempt,
                "seconds": seconds,
            }),
        );
    }
    fn dic_run(&self, data: Value) {
        self.send("ai_stream_dic_run", data);
    }
    fn file_changed(&self, data: Value) {
        self.send("ai_file_changed", data);
    }
    fn file_diff(&self, path: &str, lines: &[usize]) {
        if !self.enabled() {
            return;
        }
        self.send(
            "ai_file_diff",
            json!({ "session_id": self.session_id, "path": path, "changed_lines": lines }),
        );
    }
}

/// 工具执行上下文：归属任务、所属流、权限模式与终止标记。
#[derive(Clone)]
struct ToolCtx {
    session_id: String,
    emitter: Emitter,
    permission: String,
    cancel: Option<Arc<AtomicBool>>,
}

impl ToolCtx {
    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
    }
}

/// 在途生成：`stream_id -> (session_id, 终止标记)`。
static CANCELS: Lazy<Mutex<HashMap<String, (String, Arc<AtomicBool>)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn cancel_register(stream_id: &str, session_id: &str) -> Option<Arc<AtomicBool>> {
    if stream_id.trim().is_empty() {
        return None;
    }
    let flag = Arc::new(AtomicBool::new(false));
    CANCELS.lock().unwrap().insert(
        stream_id.to_string(),
        (session_id.to_string(), flag.clone()),
    );
    Some(flag)
}

fn cancel_unregister(stream_id: &str) {
    if stream_id.trim().is_empty() {
        return;
    }
    CANCELS.lock().unwrap().remove(stream_id);
}

/// 终止指定流（或该任务的全部在途流）的生成：返回命中的流数量。
fn cancel_streams(stream_id: &str, session_id: &str) -> usize {
    let map = CANCELS.lock().unwrap();
    let mut hit = 0;
    for (sid, (owner, flag)) in map.iter() {
        let by_stream = !stream_id.trim().is_empty() && sid == stream_id;
        let by_session =
            stream_id.trim().is_empty() && !session_id.trim().is_empty() && owner == session_id;
        if by_stream || by_session {
            flag.store(true, Ordering::Relaxed);
            hit += 1;
        }
    }
    hit
}

/// 等待人工放行的工具调用。
struct PendingApproval {
    session_id: String,
    tool: String,
    args: String,
    time: i64,
    decision: Option<bool>,
}

static APPROVALS: Lazy<(Mutex<HashMap<String, PendingApproval>>, Condvar)> =
    Lazy::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

const APPROVAL_TIMEOUT_SECS: u64 = 600;

/// 当前权限模式下该工具是否需要人工放行。
/// - `full`：全部放行
/// - `auto`：项目内读写与运行放行，仅删除 / 重命名 / 移动等破坏性操作需确认
/// - `manual`：只读工具放行，写入 / 运行 / 破坏性操作每次确认
fn tool_needs_approval(mode: &str, tool: &str) -> bool {
    match mode {
        "full" => false,
        "auto" => matches!(tool, "delete_file" | "rename_file" | "move_file"),
        _ => matches!(
            tool,
            "write_file"
                | "save_dic"
                | "save_dic_ir"
                | "edit_dic"
                | "delete_file"
                | "rename_file"
                | "move_file"
                | "run_dic"
                | "run_web_dic"
        ),
    }
}

fn approval_list(session_id: &str) -> Vec<Value> {
    let map = APPROVALS.0.lock().unwrap();
    let mut list: Vec<Value> = map
        .iter()
        .filter(|(_, p)| {
            p.decision.is_none() && (session_id.is_empty() || p.session_id == session_id)
        })
        .map(|(id, p)| {
            json!({
                "id": id,
                "session_id": p.session_id,
                "tool": p.tool,
                "args": p.args,
                "time": p.time,
            })
        })
        .collect();
    list.sort_by(|a, b| {
        let ta = a.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
        let tb = b.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
        ta.cmp(&tb)
    });
    list
}

/// 前端答复审批（WS 单向消息 `ai_tool_approval_result`）。
pub(crate) fn resolve_tool_approval(data: &Value) {
    let id = data.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    if id.is_empty() {
        return;
    }
    let allow = data.get("allow").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut map = APPROVALS.0.lock().unwrap();
    if let Some(p) = map.get_mut(id) {
        p.decision = Some(allow);
        APPROVALS.1.notify_all();
    }
}

/// 阻塞等待用户放行该工具调用（支持终止与超时）。返回 `Ok(true)` 表示允许。
fn wait_tool_approval(ctx: &ToolCtx, tool: &str, args: &str) -> Result<bool, String> {
    let id = new_id("apr");
    {
        let mut map = APPROVALS.0.lock().unwrap();
        map.insert(
            id.clone(),
            PendingApproval {
                session_id: ctx.session_id.clone(),
                tool: tool.to_string(),
                args: args.to_string(),
                time: now_secs(),
                decision: None,
            },
        );
    }
    ctx.emitter.send(
        "ai_tool_approval",
        json!({
            "id": id,
            "session_id": ctx.session_id,
            "tool": tool,
            "args": args,
            "time": now_secs(),
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(APPROVAL_TIMEOUT_SECS);
    let mut map = APPROVALS.0.lock().unwrap();
    loop {
        if ctx.cancelled() {
            map.remove(&id);
            return Err("已终止生成".to_string());
        }
        if let Some(decision) = map.get(&id).and_then(|p| p.decision) {
            map.remove(&id);
            return Ok(decision);
        }
        let (guard, _) = APPROVALS
            .1
            .wait_timeout(map, Duration::from_millis(200))
            .unwrap();
        map = guard;
        if Instant::now() >= deadline {
            map.remove(&id);
            return Err("等待授权超时".to_string());
        }
    }
}

// ===================== OpenAI 兼容调用 =====================

// finish_reason 用于识别上游截断（length），保留字段以对齐上游响应结构。
struct ChatResp {
    content: String,
    reasoning: String,
    tool_calls: Vec<Value>,
    finish_reason: String,
}

/// 上游调用错误：区分可重试（限流 / 过载 / 网络抖动）与致命错误。
#[derive(Debug)]
struct UpstreamErr {
    msg: String,
    retryable: bool,
    retry_after: Option<u64>,
}

fn upstream_err(msg: String) -> UpstreamErr {
    UpstreamErr {
        msg,
        retryable: false,
        retry_after: None,
    }
}

fn openai_chat(
    cfg: &AiCfg,
    model: &str,
    messages: &[Value],
    tools: Option<&[Value]>,
    tool_choice: &str,
    emitter: &Emitter,
) -> Result<ChatResp, String> {
    let base = cfg.base_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err("未配置 AI 接口地址".to_string());
    }
    let endpoint = if base.ends_with("/chat/completions") {
        base
    } else {
        format!("{}/chat/completions", base)
    };
    let model = {
        let m = model.trim();
        if !m.is_empty() {
            m.to_string()
        } else if !cfg.model.trim().is_empty() {
            cfg.model.trim().to_string()
        } else {
            DEFAULT_AI_MODEL.to_string()
        }
    };

    let mut payload = json!({ "model": model, "messages": messages, "stream": true });
    if cfg.max_tokens > 0 {
        payload["max_tokens"] = json!(cfg.max_tokens);
    }
    if cfg.reasoning && !cfg.reasoning_effort.trim().is_empty() {
        payload["reasoning_effort"] = json!(cfg.reasoning_effort.trim());
    }
    if let Some(t) = tools {
        if !t.is_empty() {
            payload["tools"] = json!(t);
            if !tool_choice.is_empty() {
                payload["tool_choice"] = json!(tool_choice);
            }
        }
    }

    const MAX_ATTEMPTS: u64 = 3;
    let mut last_err = String::from("AI 请求失败");
    for attempt in 1..=MAX_ATTEMPTS {
        match openai_chat_once(cfg, &endpoint, &payload, emitter) {
            Ok(r) => return Ok(r),
            Err(e) => {
                last_err = e.msg.clone();
                if e.retryable && attempt < MAX_ATTEMPTS {
                    // 指数退避：1s / 2s；上游给了 Retry-After 时以它为准（最多 10s）
                    let secs = e.retry_after.unwrap_or(1 << (attempt - 1)).clamp(1, 10);
                    emitter.retry(&e.msg, attempt, secs);
                    std::thread::sleep(Duration::from_secs(secs));
                    continue;
                }
                return Err(e.msg);
            }
        }
    }
    Err(last_err)
}

fn openai_chat_once(
    cfg: &AiCfg,
    endpoint: &str,
    payload: &Value,
    emitter: &Emitter,
) -> Result<ChatResp, UpstreamErr> {
    let timeout = if cfg.timeout > 0 {
        cfg.timeout as u64
    } else {
        120
    };
    let mut req = ureq::post(endpoint)
        .set("Content-Type", "application/json")
        .set("Accept", "text/event-stream, application/json")
        .timeout(Duration::from_secs(timeout.max(30)));
    if !cfg.api_key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
    }

    match req.send_json(payload.clone()) {
        Ok(resp) => read_chat_body(resp, emitter),
        Err(ureq::Error::Status(code, resp)) => {
            let retry_after = resp
                .header("Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let msg = resp
                .into_json::<Value>()
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| {
                            v.get("message")
                                .and_then(|m| m.as_str())
                                .map(|s| s.to_string())
                        })
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("AI 接口返回 HTTP {}", code));
            Err(UpstreamErr {
                msg,
                retryable: matches!(code, 408 | 429 | 500 | 502 | 503 | 504),
                retry_after,
            })
        }
        Err(e) => Err(UpstreamErr {
            msg: format!("AI 接口请求失败: {}", e),
            retryable: true,
            retry_after: None,
        }),
    }
}

/// 读取上游响应：优先按 SSE 增量解析，遇到非流式 JSON 时整体解析兜底。
fn read_chat_body(resp: ureq::Response, emitter: &Emitter) -> Result<ChatResp, UpstreamErr> {
    let is_sse = resp
        .header("Content-Type")
        .map(|v| v.to_lowercase().contains("text/event-stream"))
        .unwrap_or(false);
    let mut reader = BufReader::new(resp.into_reader());
    let mut first = String::new();
    loop {
        first.clear();
        match reader.read_line(&mut first) {
            Ok(0) => break,
            Ok(_) => {
                let t = first.trim_end();
                if t.is_empty() || t.starts_with(':') {
                    continue;
                }
                if t.starts_with("data:") {
                    return parse_sse_chat(reader, first.clone(), emitter);
                }
                if t.starts_with('{') || t.starts_with('[') {
                    let mut body = first.clone();
                    if reader.read_to_string(&mut body).is_err() {
                        return Err(upstream_err("AI 响应读取失败".to_string()));
                    }
                    return parse_chat_json(&body, emitter);
                }
                if is_sse {
                    return parse_sse_chat(reader, first.clone(), emitter);
                }
            }
            Err(e) => {
                return Err(upstream_err(format!("AI 响应读取失败: {}", e)));
            }
        }
    }
    Err(upstream_err("AI 返回空响应".to_string()))
}

fn parse_chat_json(body: &str, emitter: &Emitter) -> Result<ChatResp, UpstreamErr> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| upstream_err(format!("AI 响应解析失败: {}", e)))?;
    if let Some(err) = v.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("上游返回错误")
            .to_string();
        return Err(upstream_err(msg));
    }
    let choice = v
        .get("choices")
        .and_then(|c| c.get(0))
        .cloned()
        .unwrap_or(Value::Null);
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let content = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let reasoning = message
        .get("reasoning_content")
        .and_then(|c| c.as_str())
        .or_else(|| message.get("reasoning").and_then(|c| c.as_str()))
        .unwrap_or("")
        .to_string();
    if !reasoning.is_empty() {
        emitter.reasoning(&reasoning);
    }
    let mut tool_calls = message
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    tool_calls.retain(|tc| {
        tc.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .map(|n| !n.trim().is_empty())
            .unwrap_or(false)
    });
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    Ok(ChatResp {
        content,
        reasoning,
        tool_calls,
        finish_reason,
    })
}

/// 把 SSE 中的工具调用增量按 index 合并进结果列表。
fn merge_tool_delta(calls: &mut Vec<Value>, tc: &Value) {
    let idx = tc
        .get("index")
        .and_then(|v| v.as_u64())
        .unwrap_or(calls.len() as u64) as usize;
    while calls.len() <= idx {
        calls.push(json!({ "type": "function", "function": { "name": "", "arguments": "" } }));
    }
    let slot = &mut calls[idx];
    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
        if !id.trim().is_empty() {
            slot["id"] = json!(id);
        }
    }
    if let Some(f) = tc.get("function") {
        if let Some(n) = f.get("name").and_then(|v| v.as_str()) {
            if !n.trim().is_empty() {
                slot["function"]["name"] = json!(n);
            }
        }
        if let Some(a) = f.get("arguments").and_then(|v| v.as_str()) {
            let cur = slot["function"]["arguments"]
                .as_str()
                .unwrap_or("")
                .to_string();
            slot["function"]["arguments"] = json!(format!("{}{}", cur, a));
        }
    }
}

/// 解析 SSE 流；`first` 是已经读到的第一行（以 `data:` 开头）。
fn parse_sse_chat(
    mut reader: BufReader<Box<dyn std::io::Read + Send + Sync + 'static>>,
    first: String,
    emitter: &Emitter,
) -> Result<ChatResp, UpstreamErr> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: Vec<Value> = Vec::new();
    let mut finish_reason = String::new();
    let mut line = first;
    loop {
        let payload = line.trim_end();
        if let Some(data) = payload.strip_prefix("data:") {
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            if !data.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(data) {
                    if let Some(err) = v.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("上游流式返回错误")
                            .to_string();
                        return Err(upstream_err(msg));
                    }
                    if let Some(choice) = v.get("choices").and_then(|c| c.get(0)) {
                        if let Some(delta) = choice.get("delta") {
                            if let Some(t) = delta
                                .get("reasoning_content")
                                .and_then(|x| x.as_str())
                                .or_else(|| delta.get("reasoning").and_then(|x| x.as_str()))
                            {
                                reasoning.push_str(t);
                                emitter.reasoning(t);
                            }
                            if let Some(t) = delta.get("content").and_then(|x| x.as_str()) {
                                content.push_str(t);
                            }
                            if let Some(list) = delta.get("tool_calls").and_then(|x| x.as_array()) {
                                for tc in list {
                                    merge_tool_delta(&mut calls, tc);
                                }
                            }
                        }
                        if let Some(fr) = choice.get("finish_reason").and_then(|x| x.as_str()) {
                            if !fr.is_empty() {
                                finish_reason = fr.to_string();
                            }
                        }
                    }
                }
                // 非 JSON 行（心跳 / 注释 / 分片残留）直接忽略，不中断整轮
            }
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                // 已产出的内容保留：读超时不丢弃已生成的部分
                if content.trim().is_empty() && calls.is_empty() {
                    return Err(upstream_err(format!("AI 流式读取失败: {}", e)));
                }
                break;
            }
        }
    }
    calls.retain(|tc| {
        tc.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .map(|n| !n.trim().is_empty())
            .unwrap_or(false)
    });
    Ok(ChatResp {
        content,
        reasoning,
        tool_calls: calls,
        finish_reason,
    })
}

// ===================== 会话存储 =====================

struct SessionsStore {
    loaded: bool,
    map: HashMap<String, Value>,
}

static SESSIONS: Lazy<Mutex<SessionsStore>> = Lazy::new(|| {
    Mutex::new(SessionsStore {
        loaded: false,
        map: HashMap::new(),
    })
});

fn sessions_file() -> PathBuf {
    ai_dir().join("sessions.json")
}

fn normalize_session(sess: &mut Value) {
    let obj = sess.as_object_mut().unwrap();
    let title = obj
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let title = if title.is_empty() { "新任务" } else { title };
    let title = opt_str_of(title, SESSION_TITLE_MAX_RUNES);
    obj.insert("title".to_string(), json!(title));
    obj.entry("dic_path".to_string()).or_insert(json!(""));
    obj.entry("system".to_string()).or_insert(json!(""));
    obj.entry("model".to_string())
        .or_insert(json!(DEFAULT_AI_MODEL));
    let cm = obj
        .get("context_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_string();
    obj.insert(
        "context_mode".to_string(),
        json!(normalize_context_mode(&cm)),
    );
    let agent_id = obj
        .get("agent_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let agent_id = if agent_id.is_empty() {
        default_agent_id()
    } else {
        agent_id
    };
    obj.insert("agent_id".to_string(), json!(agent_id));
    let pm = obj
        .get("permission_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    obj.insert(
        "permission_mode".to_string(),
        json!(normalize_permission_mode(&pm)),
    );
    obj.entry("auto_continue".to_string())
        .or_insert(json!(true));
    obj.entry("auto_continue_max".to_string())
        .or_insert(json!(DEFAULT_AI_AUTO_CONTINUE_MAX));
    obj.entry("memory".to_string()).or_insert(json!(""));
    let rm = obj
        .get("reasoning_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    obj.insert(
        "reasoning_mode".to_string(),
        json!(normalize_reasoning_mode(&rm)),
    );
    obj.entry("reasoning_effort".to_string())
        .or_insert(json!(""));
    obj.entry("reasoning_model".to_string())
        .or_insert(json!(""));
    if !obj.get("messages").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("messages".to_string(), json!([]));
    }
    let total = obj
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let mut compacted = obj
        .get("compacted_up_to")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if compacted < 0 {
        compacted = 0;
    }
    if compacted as usize > total {
        compacted = total as i64;
    }
    obj.insert("compacted_up_to".to_string(), json!(compacted));
    obj.entry("created_at".to_string())
        .or_insert(json!(now_secs()));
    obj.entry("updated_at".to_string())
        .or_insert(json!(now_secs()));
    // 历史遗留的草稿消息标记为中断（进程重启 / 上一轮未收尾）
    if let Some(msgs) = obj.get_mut("messages").and_then(|v| v.as_array_mut()) {
        for m in msgs.iter_mut() {
            if let Some(mo) = m.as_object_mut() {
                let draft = mo.get("draft").and_then(|v| v.as_bool()).unwrap_or(false);
                if draft {
                    mo.insert("interrupted".to_string(), json!(true));
                }
                mo.remove("draft");
            }
        }
    }
}

fn opt_str_of(s: &str, max: usize) -> String {
    let rs: Vec<char> = s.chars().collect();
    if rs.len() <= max {
        s.to_string()
    } else {
        let head: String = rs[..max].iter().collect();
        format!("{}…", head)
    }
}

fn normalize_context_mode(m: &str) -> String {
    match m.trim() {
        "always" | "never" => m.trim().to_string(),
        _ => "auto".to_string(),
    }
}

fn normalize_permission_mode(m: &str) -> String {
    match m.trim() {
        "manual" | "full" => m.trim().to_string(),
        _ => "auto".to_string(),
    }
}

fn normalize_reasoning_mode(m: &str) -> String {
    match m.trim() {
        "on" | "off" => m.trim().to_string(),
        _ => "inherit".to_string(),
    }
}

fn ensure_sessions_loaded(store: &mut SessionsStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    store.map.clear();
    let Some(v) = read_json_file(&sessions_file()) else {
        return;
    };
    if let Some(list) = v.get("sessions").and_then(|x| x.as_array()) {
        for item in list {
            let mut sess = item.clone();
            let id = sess
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() {
                continue;
            }
            normalize_session(&mut sess);
            store.map.insert(id, sess);
        }
    }
}

fn sessions_sorted_list(store: &SessionsStore) -> Vec<Value> {
    let mut list: Vec<Value> = store.map.values().cloned().collect();
    list.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    list
}

fn save_sessions(store: &SessionsStore) {
    let list = sessions_sorted_list(store);
    write_json_file(&sessions_file(), &json!({ "version": 1, "sessions": list }));
}

fn session_meta(sess: &Value) -> Value {
    let msg_count = sess
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let has_memory = sess
        .get("memory")
        .and_then(|v| v.as_str())
        .map(|m| !m.trim().is_empty())
        .unwrap_or(false);
    json!({
        "id": sess.get("id").cloned().unwrap_or(json!("")),
        "title": sess.get("title").cloned().unwrap_or(json!("")),
        "dic_path": sess.get("dic_path").cloned().unwrap_or(json!("")),
        "model": sess.get("model").cloned().unwrap_or(json!("")),
        "context_mode": sess.get("context_mode").cloned().unwrap_or(json!("auto")),
        "agent_id": sess.get("agent_id").cloned().unwrap_or(json!("")),
        "message_count": msg_count,
        "has_memory": has_memory,
        "compacted_up_to": sess.get("compacted_up_to").cloned().unwrap_or(json!(0)),
        "updated_at": sess.get("updated_at").cloned().unwrap_or(json!(0)),
    })
}

fn session_title(title: &str, first_msg: &str) -> String {
    let mut t = title.trim().to_string();
    if t.is_empty() {
        t = first_msg.trim().to_string();
    }
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return "新任务".to_string();
    }
    opt_str_of(&t, TITLE_MAX_RUNES)
}

// ---------- 上下文估算 ----------

fn estimate_tokens(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    let mut ascii = 0i64;
    let mut wide = 0i64;
    for c in s.chars() {
        if (c as u32) < 128 {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii / 4 + wide
}

fn context_limit(model: &str) -> i64 {
    let _ = model;
    if DEFAULT_AI_CONTEXT_LENGTH > 0 {
        DEFAULT_AI_CONTEXT_LENGTH
    } else {
        DEFAULT_AI_CONTEXT_LENGTH
    }
}

fn session_usage(sess: &Value, model: &str) -> Value {
    let up_to = sess
        .get("compacted_up_to")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .max(0) as usize;
    let memory = sess
        .get("memory")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut used = estimate_tokens(&memory);
    let msgs = sess
        .get("messages")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for m in msgs.iter().skip(up_to) {
        used += estimate_tokens(m.get("content").and_then(|v| v.as_str()).unwrap_or(""));
        let imgs = m
            .get("images")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        used += 1500 * imgs as i64;
    }
    let limit = context_limit(model);
    let ratio = if limit > 0 {
        ((used as f64 / limit as f64) * 10000.0).round() / 10000.0
    } else {
        0.0
    };
    json!({
        "used_tokens": used,
        "context_length": limit,
        "ratio": ratio,
        "compacted_up_to": up_to,
        "message_count": msgs.len(),
        "pending_messages": msgs.len().saturating_sub(up_to),
    })
}

// ===================== 智能体存储 =====================

struct AgentsStore {
    loaded: bool,
    map: HashMap<String, Value>,
}

static AGENTS: Lazy<Mutex<AgentsStore>> = Lazy::new(|| {
    Mutex::new(AgentsStore {
        loaded: false,
        map: HashMap::new(),
    })
});

fn agents_file() -> PathBuf {
    ai_dir().join("agents.json")
}

fn builtin_agents() -> Vec<Value> {
    let mk = |id: &str, name: &str, prompt: &str| {
        json!({
            "id": id,
            "name": name,
            "system": "",
            "prompt": prompt,
            "skills": [BUILTIN_SKILL_TOOLS, BUILTIN_SKILL_SYNTAX],
            "model": "",
            "context_mode": "auto",
            "reasoning_mode": "inherit",
            "reasoning_effort": "",
            "reasoning_model": "",
            "builtin": true,
            "created_at": 0,
            "updated_at": 0,
        })
    };
    vec![
        mk(
            "builtin:all",
            "综合词库",
            "【当前智能体：综合词库】同时负责网页词库 .wn、机器人词库 .n、API 接口词库 .n：先按文件类型与落点目录判断场景，再动手，不要按某一类硬写；读写文件与运行前读取「词库工具能力」技能，写代码前按「词库语法结构」逐条复核。",
        ),
        mk(
            "builtin:web",
            "网页词库",
            "【当前智能体：网页词库】只负责网页词库 .wn：产出文件一律以 .wn 结尾；遇到 .n 场景先用 switch_agent 交接给对应智能体。",
        ),
        mk(
            "builtin:bot",
            "机器人词库",
            "【当前智能体：机器人词库】负责机器人 .n 词库（机器人账号路径 dic/ 目录，靠用户发消息触发）；功能与娱乐类词条一律不写 [f]main。",
        ),
        mk(
            "builtin:api",
            "API词库",
            "【当前智能体：API词库】负责被 HTTP 访问的 .n 接口词库（网站根目录，由 system/router.n 以 main 触发）；必须写 [f]main 触发词。",
        ),
    ]
}

fn normalize_agent(a: &mut Value) {
    let obj = a.as_object_mut().unwrap();
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let name = if name.is_empty() {
        "未命名智能体"
    } else {
        name
    };
    obj.insert(
        "name".to_string(),
        json!(opt_str_of(name, AGENT_NAME_MAX_RUNES)),
    );
    let system = obj
        .get("system")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    obj.insert(
        "system".to_string(),
        json!(clip_runes(&system, AGENT_SYSTEM_MAX_RUNES)),
    );
    let prompt = obj
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    obj.insert(
        "prompt".to_string(),
        json!(clip_runes(&prompt, AGENT_PROMPT_MAX_RUNES)),
    );
    if !obj.get("skills").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("skills".to_string(), json!([]));
    }
    obj.entry("model".to_string()).or_insert(json!(""));
    let cm = obj
        .get("context_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_string();
    obj.insert(
        "context_mode".to_string(),
        json!(normalize_context_mode(&cm)),
    );
    let rm = obj
        .get("reasoning_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("inherit")
        .to_string();
    obj.insert(
        "reasoning_mode".to_string(),
        json!(normalize_reasoning_mode(&rm)),
    );
    obj.entry("reasoning_effort".to_string())
        .or_insert(json!(""));
    obj.entry("reasoning_model".to_string())
        .or_insert(json!(""));
    obj.entry("created_at".to_string())
        .or_insert(json!(now_secs()));
    obj.entry("updated_at".to_string())
        .or_insert(json!(now_secs()));
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    obj.insert(
        "builtin".to_string(),
        json!(id.starts_with(BUILTIN_AGENT_ID_PREFIX)),
    );
}

fn seed_builtin_agents(store: &mut AgentsStore) {
    let now = now_secs();
    let mut changed = false;
    for (i, b) in builtin_agents().into_iter().enumerate() {
        let id = b
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !store.map.contains_key(&id) {
            let mut a = b.clone();
            let ts = now - i as i64;
            a["created_at"] = json!(ts);
            a["updated_at"] = json!(ts);
            normalize_agent(&mut a);
            store.map.insert(id, a);
            changed = true;
        }
    }
    if changed {
        save_agents(store);
    }
}

fn ensure_agents_loaded(store: &mut AgentsStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    store.map.clear();
    if let Some(v) = read_json_file(&agents_file()) {
        if let Some(list) = v.get("agents").and_then(|x| x.as_array()) {
            for item in list {
                let mut a = item.clone();
                let id = a
                    .get("id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                normalize_agent(&mut a);
                store.map.insert(id, a);
            }
        }
    }
    seed_builtin_agents(store);
}

fn save_agents(store: &AgentsStore) {
    let mut list: Vec<Value> = store.map.values().cloned().collect();
    list.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    write_json_file(&agents_file(), &json!({ "version": 1, "agents": list }));
}

fn default_agent_id() -> String {
    if let Some(id) = env_str("NEBULA_AI_DEFAULT_AGENT") {
        return id;
    }
    "builtin:all".to_string()
}

fn agent_by_id(id: &str) -> Value {
    let key = id.trim();
    let mut store = AGENTS.lock().unwrap();
    ensure_agents_loaded(&mut store);
    if key.is_empty() {
        return store
            .map
            .get(&default_agent_id())
            .cloned()
            .unwrap_or_else(|| {
                store
                    .map
                    .values()
                    .next()
                    .cloned()
                    .unwrap_or(json!({ "id": "", "name": "" }))
            });
    }
    store
        .map
        .get(key)
        .cloned()
        .unwrap_or_else(|| json!({ "id": "", "name": "" }))
}

fn apply_agent_preset(sess: &mut Value, agent: &Value) {
    let obj = sess.as_object_mut().unwrap();
    let system = agent.get("system").cloned().unwrap_or(json!(""));
    let mut model = agent
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if model.is_empty() {
        // 智能体未指定模型：沿用任务已选模型，否则取面板当前模型
        let cur = obj
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        model = if cur.is_empty() {
            default_session_model()
        } else {
            cur
        };
    }
    obj.insert("system".to_string(), system);
    obj.insert("model".to_string(), json!(model));
    obj.insert(
        "context_mode".to_string(),
        agent.get("context_mode").cloned().unwrap_or(json!("auto")),
    );
    obj.insert(
        "reasoning_mode".to_string(),
        agent
            .get("reasoning_mode")
            .cloned()
            .unwrap_or(json!("inherit")),
    );
    obj.insert(
        "reasoning_effort".to_string(),
        agent.get("reasoning_effort").cloned().unwrap_or(json!("")),
    );
    obj.insert(
        "reasoning_model".to_string(),
        agent.get("reasoning_model").cloned().unwrap_or(json!("")),
    );
}

// ===================== 技能存储 =====================

struct SkillsStore {
    loaded: bool,
    map: HashMap<String, Value>,
}

static SKILLS: Lazy<Mutex<SkillsStore>> = Lazy::new(|| {
    Mutex::new(SkillsStore {
        loaded: false,
        map: HashMap::new(),
    })
});

fn skills_file() -> PathBuf {
    ai_dir().join("skills.json")
}

fn parse_skill_file(text: &str) -> Option<(String, String, String)> {
    let norm = text.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    if lines.is_empty() || lines[0].trim() != "---" {
        return None;
    }
    let mut name = String::new();
    let mut desc = String::new();
    let mut end = None;
    for (i, line) in lines.iter().enumerate().skip(1) {
        if line.trim() == "---" {
            end = Some(i);
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "name" => name = v.trim().to_string(),
                "description" => desc = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let end = end?;
    if name.is_empty() {
        return None;
    }
    let body = lines[end + 1..].join("\n");
    Some((name, desc, body.trim().to_string()))
}

fn builtin_skills() -> Vec<Value> {
    let mut out = Vec::new();
    // 内置技能从**内嵌资源**读取，不落盘。
    let entries = crate::assets::list("skills");
    for rel in entries {
        if !rel.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let Some(data) = crate::assets::read(&rel) else {
            continue;
        };
        let text = String::from_utf8_lossy(data).into_owned();
        let Some((name, desc, body)) = parse_skill_file(&text) else {
            continue;
        };
        if body.is_empty() {
            continue;
        }
        out.push(json!({
            "id": format!("{}{}", BUILTIN_SKILL_ID_PREFIX, name),
            "name": name,
            "description": desc,
            "content": body,
            "builtin": true,
            "created_at": 0,
            "updated_at": 0,
        }));
    }
    out
}

fn normalize_skill(s: &mut Value) {
    let obj = s.as_object_mut().unwrap();
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let name = if name.is_empty() {
        "未命名技能"
    } else {
        name
    };
    obj.insert(
        "name".to_string(),
        json!(opt_str_of(name, SKILL_NAME_MAX_RUNES)),
    );
    let desc = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    obj.insert(
        "description".to_string(),
        json!(clip_runes(&desc, SKILL_DESC_MAX_RUNES)),
    );
    let content = obj
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    obj.insert(
        "content".to_string(),
        json!(clip_runes(&content, SKILL_CONTENT_MAX_RUNES)),
    );
    obj.entry("created_at".to_string())
        .or_insert(json!(now_secs()));
    obj.entry("updated_at".to_string())
        .or_insert(json!(now_secs()));
}

fn ensure_skills_loaded(store: &mut SkillsStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    store.map.clear();
    if let Some(v) = read_json_file(&skills_file()) {
        if let Some(list) = v.get("skills").and_then(|x| x.as_array()) {
            for item in list {
                let mut sk = item.clone();
                let id = sk
                    .get("id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                normalize_skill(&mut sk);
                store.map.insert(id, sk);
            }
        }
    }
}

fn save_skills(store: &SkillsStore) {
    let mut list: Vec<Value> = store.map.values().cloned().collect();
    list.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    write_json_file(&skills_file(), &json!({ "version": 1, "skills": list }));
}

fn user_skill_list(store: &SkillsStore) -> Vec<Value> {
    let mut list: Vec<Value> = store.map.values().cloned().collect();
    list.sort_by(|a, b| {
        let ta = a.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    list
}

fn all_skill_list(store: &SkillsStore) -> Vec<Value> {
    let mut out = builtin_skills();
    out.extend(user_skill_list(store));
    out
}

fn find_skill_by_name(name: &str) -> Option<Value> {
    let key = name.trim();
    if key.is_empty() {
        return None;
    }
    for b in builtin_skills() {
        if b.get("name")
            .and_then(|v| v.as_str())
            .map(|n| n.eq_ignore_ascii_case(key))
            .unwrap_or(false)
        {
            return Some(b);
        }
    }
    let mut store = SKILLS.lock().unwrap();
    ensure_skills_loaded(&mut store);
    store
        .map
        .values()
        .find(|s| {
            s.get("name")
                .and_then(|v| v.as_str())
                .map(|n| n.trim().eq_ignore_ascii_case(key))
                .unwrap_or(false)
        })
        .cloned()
}

// ===================== 项目记忆 / 任务布局 =====================

struct MemoryStore {
    loaded: bool,
    content: String,
    updated_at: i64,
}

static MEMORY: Lazy<Mutex<MemoryStore>> = Lazy::new(|| {
    Mutex::new(MemoryStore {
        loaded: false,
        content: String::new(),
        updated_at: 0,
    })
});

fn memory_file() -> PathBuf {
    ai_dir().join("memory.json")
}

fn ensure_memory_loaded(store: &mut MemoryStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    if let Some(v) = read_json_file(&memory_file()) {
        store.content = v
            .get("content")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        store.updated_at = v.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
    }
}

struct LayoutStore {
    loaded: bool,
    data: Value,
}

static LAYOUT: Lazy<Mutex<LayoutStore>> = Lazy::new(|| {
    Mutex::new(LayoutStore {
        loaded: false,
        data: json!({ "version": 1, "drawers": [], "order": {} }),
    })
});

fn layout_file() -> PathBuf {
    ai_dir().join("task_layout.json")
}

fn ensure_layout_loaded(store: &mut LayoutStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    if let Some(v) = read_json_file(&layout_file()) {
        let mut data = v;
        if !data.get("version").is_some() {
            data["version"] = json!(1);
        }
        if !data.get("drawers").map(|x| x.is_array()).unwrap_or(false) {
            data["drawers"] = json!([]);
        }
        if !data.get("order").map(|x| x.is_object()).unwrap_or(false) {
            data["order"] = json!({});
        }
        store.data = data;
    }
}

fn normalize_layout(input: Option<&Value>) -> Value {
    let mut out = json!({ "version": 1, "drawers": [], "order": {} });
    let Some(inp) = input else {
        return out;
    };
    let mut seen_drawer: Vec<String> = Vec::new();
    let mut drawers = Vec::new();
    if let Some(ds) = inp.get("drawers").and_then(|x| x.as_array()) {
        for d in ds {
            let id = d
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id.is_empty() || seen_drawer.contains(&id) {
                continue;
            }
            let mut name = d
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                name = "未命名抽屉".to_string();
            }
            seen_drawer.push(id.clone());
            drawers.push(json!({ "id": id, "name": opt_str_of(&name, 30) }));
        }
    }
    out["drawers"] = json!(drawers);

    let mut order = serde_json::Map::new();
    let mut seen_item: Vec<String> = Vec::new();
    if let Some(map) = inp.get("order").and_then(|x| x.as_object()) {
        for (container, ids) in map {
            if !container.is_empty() && !seen_drawer.contains(container) {
                continue;
            }
            let mut list = Vec::new();
            if let Some(ids) = ids.as_array() {
                for sid in ids {
                    let sid = sid.as_str().unwrap_or("").trim().to_string();
                    if sid.is_empty() || seen_item.contains(&sid) {
                        continue;
                    }
                    seen_item.push(sid.clone());
                    list.push(json!(sid));
                }
            }
            order.insert(container.clone(), json!(list));
        }
    }
    out["order"] = Value::Object(order);
    out
}

// ===================== 文件改动记录 =====================

fn changes_file() -> PathBuf {
    ai_dir().join("file_changes.json")
}

fn changes_key(session_id: &str, path: &str) -> String {
    format!("{}\u{0}{}", session_id, path)
}

struct ChangesStore {
    loaded: bool,
    map: HashMap<String, Value>,
}

static CHANGES: Lazy<Mutex<ChangesStore>> = Lazy::new(|| {
    Mutex::new(ChangesStore {
        loaded: false,
        map: HashMap::new(),
    })
});

fn ensure_changes_loaded(store: &mut ChangesStore) {
    if store.loaded {
        return;
    }
    store.loaded = true;
    store.map.clear();
    if let Some(v) = read_json_file(&changes_file()) {
        if let Some(list) = v.get("changes").and_then(|x| x.as_array()) {
            for item in list {
                let session = item
                    .get("session_id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let path = item
                    .get("path")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                if session.is_empty() || path.is_empty() {
                    continue;
                }
                store.map.insert(changes_key(&session, &path), item.clone());
            }
        }
    }
}

fn save_changes(store: &ChangesStore) {
    let mut list: Vec<Value> = store.map.values().cloned().collect();
    list.sort_by(|a, b| {
        let ta = a.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    write_json_file(&changes_file(), &json!({ "version": 1, "changes": list }));
}

fn change_list(session_id: &str) -> Vec<Value> {
    let mut store = CHANGES.lock().unwrap();
    ensure_changes_loaded(&mut store);
    let mut list: Vec<Value> = store
        .map
        .values()
        .filter(|c| {
            c.get("session_id")
                .and_then(|v| v.as_str())
                .map(|s| s == session_id)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    list.sort_by(|a, b| {
        let ta = a.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
        let tb = b.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
        tb.cmp(&ta)
    });
    list
}

fn remove_session_changes(session_id: &str) {
    let mut store = CHANGES.lock().unwrap();
    ensure_changes_loaded(&mut store);
    let keys: Vec<String> = store
        .map
        .iter()
        .filter(|(_, c)| {
            c.get("session_id")
                .and_then(|v| v.as_str())
                .map(|s| s == session_id)
                .unwrap_or(false)
        })
        .map(|(k, _)| k.clone())
        .collect();
    if keys.is_empty() {
        return;
    }
    for k in keys {
        store.map.remove(&k);
    }
    save_changes(&store);
}

fn change_confirm(session_id: &str, path: &str) -> i64 {
    let mut store = CHANGES.lock().unwrap();
    ensure_changes_loaded(&mut store);
    let mut confirmed = 0i64;
    if !path.is_empty() {
        if store.map.remove(&changes_key(session_id, path)).is_some() {
            confirmed = 1;
        }
    } else {
        let keys: Vec<String> = store
            .map
            .iter()
            .filter(|(_, c)| {
                c.get("session_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s == session_id)
                    .unwrap_or(false)
            })
            .map(|(k, _)| k.clone())
            .collect();
        confirmed = keys.len() as i64;
        for k in keys {
            store.map.remove(&k);
        }
    }
    if confirmed > 0 {
        save_changes(&store);
    }
    confirmed
}

fn change_revert(session_id: &str, path: &str) -> Result<(), String> {
    let mut store = CHANGES.lock().unwrap();
    ensure_changes_loaded(&mut store);
    let key = changes_key(session_id, path);
    let Some(c) = store.map.get(&key).cloned() else {
        return Err("该文件没有可回撤的 AI 改动记录".to_string());
    };
    if c.get("no_snapshot")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err("该文件改动前的内容未保存快照（二进制或体积过大），无法回撤".to_string());
    }
    let orig_exists = c
        .get("orig_exists")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if orig_exists {
        let content = c
            .get("orig_content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let full = abs_of(path);
        if let Some(parent) = full.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        write_atomic(&full, content.as_bytes()).map_err(|e| format!("回撤写入失败: {}", e))?;
    } else {
        let full = abs_of(path);
        if full.is_dir() {
            let _ = std::fs::remove_dir_all(&full);
        } else {
            let _ = std::fs::remove_file(&full);
        }
    }
    store.map.remove(&key);
    save_changes(&store);
    Ok(())
}

// ===================== 落盘 / 改动快照 / 逐行 diff =====================

/// 改动前内容的快照上限：超过则不存快照（仍可看到改动，但无法回撤）。
const CHANGE_SNAPSHOT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// 原子写入：先写同目录临时文件，再替换目标；失败时尽量保留原文件。
fn write_atomic(full: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = full.parent().unwrap_or(Path::new("."));
    let name = full
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let stamp = now_millis();
    let tmp = dir.join(format!(".{}.{}.tmp", name, stamp));
    std::fs::write(&tmp, bytes)?;
    if full.exists() {
        // Windows 下 rename 不能覆盖已存在文件：先挪到备份，成功后再清理
        let bak = dir.join(format!(".{}.{}.bak", name, stamp));
        if std::fs::rename(full, &bak).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return std::fs::write(full, bytes);
        }
        match std::fs::rename(&tmp, full) {
            Ok(_) => {
                let _ = std::fs::remove_file(&bak);
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::rename(&bak, full);
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    } else {
        match std::fs::rename(&tmp, full) {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

/// 计算新内容中相对旧内容发生变化的行号（1 起）。大文件退化为首尾裁剪的粗粒度区间。
fn changed_line_numbers(old: &str, new: &str) -> Vec<usize> {
    if old == new {
        return Vec::new();
    }
    let a: Vec<&str> = old.split('\n').collect();
    let b: Vec<&str> = new.split('\n').collect();
    let (n, m) = (a.len(), b.len());
    // LCS 内存上限约 4M 单元（~16MB），超过则退化为粗粒度 diff
    if n.saturating_mul(m) > 4_000_000 {
        let mut start = 0usize;
        while start < n && start < m && a[start] == b[start] {
            start += 1;
        }
        let mut end = 0usize;
        while end < n.saturating_sub(start)
            && end < m.saturating_sub(start)
            && a[n - 1 - end] == b[m - 1 - end]
        {
            end += 1;
        }
        let hi = m.saturating_sub(end);
        return if start < hi {
            (start + 1..=hi).collect()
        } else {
            Vec::new()
        };
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            dp[i][j] = if a[i - 1] == b[j - 1] {
                dp[i - 1][j - 1] + 1
            } else {
                dp[i - 1][j].max(dp[i][j - 1])
            };
        }
    }
    let mut matched = vec![false; m];
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if a[i - 1] == b[j - 1] {
            matched[j - 1] = true;
            i -= 1;
            j -= 1;
        } else if dp[i - 1][j] >= dp[i][j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    (1..=m).filter(|k| !matched[k - 1]).collect()
}

/// 记录本任务对该文件的改动（同一文件保留任务内最早的原内容，供回撤）。
fn record_file_change(
    ctx: &ToolCtx,
    path: &str,
    action: &str,
    before: Option<&str>,
    after: Option<&str>,
) {
    if ctx.session_id.is_empty() || path.is_empty() {
        return;
    }
    let key = changes_key(&ctx.session_id, path);
    let lines = changed_line_numbers(before.unwrap_or(""), after.unwrap_or(""));
    let mut store = CHANGES.lock().unwrap();
    ensure_changes_loaded(&mut store);
    let now = now_secs();
    if let Some(item) = store.map.get_mut(&key) {
        item["action"] = json!(action);
        item["time"] = json!(now);
        item["changed_lines"] = json!(lines);
        save_changes(&store);
        return;
    }
    let (orig_exists, orig_content, no_snapshot) = match before {
        Some(b) if b.len() <= CHANGE_SNAPSHOT_MAX_BYTES => (true, json!(b), false),
        Some(_) => (true, json!(""), true),
        None => (false, json!(""), false),
    };
    store.map.insert(
        key,
        json!({
            "session_id": ctx.session_id,
            "path": path,
            "action": action,
            "time": now,
            "orig_exists": orig_exists,
            "orig_content": orig_content,
            "no_snapshot": no_snapshot,
            "changed_lines": lines,
        }),
    );
    save_changes(&store);
}

/// 记录并推送一次文件改动（含逐行 diff 与保存诊断）。
fn push_file_change(
    ctx: &ToolCtx,
    action: &str,
    path: &str,
    new_path: &str,
    before: Option<&str>,
    after: Option<&str>,
    warnings: Option<&[nebula_engine::model::BuildWarning]>,
) {
    let lines = changed_line_numbers(before.unwrap_or(""), after.unwrap_or(""));
    record_file_change(ctx, path, action, before, after);
    let mut data = json!({
        "action": action,
        "path": path,
        "session_id": ctx.session_id,
    });
    if !new_path.is_empty() {
        data["new_path"] = json!(new_path);
    }
    if let Some(w) = warnings {
        data["warnings"] = json!(warnings_json(w));
    }
    ctx.emitter.file_changed(data);
    ctx.emitter.file_diff(path, &lines);
}

// ===================== 工具定义 =====================

fn tool_def(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": desc,
            "parameters": {
                "type": "object",
                "properties": props,
                "required": required,
            }
        }
    })
}

fn str_prop(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}
fn bool_prop(desc: &str) -> Value {
    json!({ "type": "boolean", "description": desc })
}
fn int_prop(desc: &str) -> Value {
    json!({ "type": "integer", "description": desc })
}
fn str_list_prop(desc: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": desc })
}

fn tool_definitions() -> Vec<Value> {
    vec![
        tool_def(
            "list_files",
            "列出应用目录下某个目录的直接子项。path 留空表示应用目录根。",
            json!({ "path": str_prop("目录路径（相对应用目录）。留空表示应用目录根。") }),
            &[],
        ),
        tool_def(
            "search_files",
            "按名称搜索应用目录下的文件或文件夹。",
            json!({
                "path": str_prop("搜索起始目录（相对应用目录）。留空表示应用目录根。"),
                "keyword": str_prop("名称关键字；留空表示匹配全部。"),
                "deep": bool_prop("是否递归搜索子目录，默认 false。"),
            }),
            &["keyword"],
        ),
        tool_def(
            "read_file",
            "读取应用目录下的文本文件内容。词库（.n）请改用 read_dic。",
            json!({ "path": str_prop("文件路径（相对应用目录）") }),
            &["path"],
        ),
        tool_def(
            "write_file",
            "创建或覆盖应用目录下的文本文件（自动创建上级目录）。词库（.n/.wn）请改用 save_dic。",
            json!({
                "path": str_prop("文件路径（相对应用目录）"),
                "content": str_prop("要写入的完整文件内容"),
            }),
            &["path", "content"],
        ),
        tool_def(
            "delete_file",
            "删除应用目录下的文件或文件夹（文件夹递归删除），不可恢复。",
            json!({ "path": str_prop("要删除的路径（相对应用目录）") }),
            &["path"],
        ),
        tool_def(
            "rename_file",
            "重命名应用目录下的文件或文件夹（仅改同目录下的名称）。",
            json!({
                "path": str_prop("原路径（相对应用目录）"),
                "new_name": str_prop("新名称（不含路径分隔符）"),
            }),
            &["path", "new_name"],
        ),
        tool_def(
            "move_file",
            "把一个或多个文件/文件夹移动到目标目录。",
            json!({
                "paths": str_list_prop("要移动的路径列表（相对应用目录）"),
                "target": str_prop("目标目录（相对应用目录），留空表示应用目录根"),
            }),
            &["paths"],
        ),
        tool_def(
            "read_dic",
            "读取词库文件完整代码并返回编译诊断（error/warning）。",
            json!({ "path": str_prop("词库路径（相对应用目录，.n 或 .wn 结尾）") }),
            &["path"],
        ),
        tool_def(
            "search_docs",
            "在内置说明文档里搜索关键词，返回命中处小节的原文。多个关键词用空格分隔（要求同时出现）。",
            json!({ "keyword": str_prop("要搜索的关键词，如 读文件、画布 导出") }),
            &["keyword"],
        ),
        tool_def(
            "read_dic_doc",
            "读取内置说明文档。不传 doc 时返回文档清单；传 doc 时返回该篇正文。",
            json!({ "doc": str_prop("要读取的文档：资源路径或标题；留空则返回全部文档清单") }),
            &[],
        ),
        tool_def(
            "read_skill",
            "读取指定技能的完整内容（步骤与约定）。",
            json!({ "name": str_prop("技能名称") }),
            &["name"],
        ),
        tool_def(
            "save_dic",
            "保存词库文件（覆盖写入）。.n 保存后自动重新编译并返回诊断与函数/类/触发词清单；保存前做语法规范校验，不合格拒绝写入。小范围修改请优先用 edit_dic，避免整文件重写导致意外丢改。",
            json!({
                "path": str_prop("词库路径（相对应用目录，.n 或 .wn 结尾）"),
                "content": str_prop("要保存的完整词库代码"),
            }),
            &["path", "content"],
        ),
        tool_def(
            "edit_dic",
            "对词库做精确局部替换：old_string 必须与文件现有内容唯一匹配（包含缩进与空行），将其替换为 new_string。小改动优先用本工具，避免整文件重写；替换后自动编译并返回诊断。",
            json!({
                "path": str_prop("词库路径（相对应用目录，.n 或 .wn 结尾）"),
                "old_string": str_prop("要被替换的原文（必须与文件内容一致且唯一；建议带足上下文行）"),
                "new_string": str_prop("替换后的新内容；留空表示删除该段"),
                "replace_all": bool_prop("是否替换全部匹配（默认 false；为 false 时多处匹配会拒绝写入）"),
            }),
            &["path", "old_string"],
        ),
        tool_def(
            "save_dic_ir",
            "保存 .n 词库的结构化 JSON 中间表示（ir），由后端转成 .n 源码后保存编译。",
            json!({
                "path": str_prop("词库路径（相对应用目录，.n 结尾）"),
                "ir": { "type": "object", "description": "词库的 JSON 中间表示" },
            }),
            &["path", "ir"],
        ),
        tool_def(
            "check_dic",
            "编译检查 .n 词库，返回诊断与函数/类/触发词清单；不修改文件。",
            json!({ "path": str_prop("词库路径（相对应用目录，.n 或 .wn 结尾）") }),
            &["path"],
        ),
        tool_def(
            "run_dic",
            "运行 .n 词库并返回输出与运行诊断。存在 error 级编译诊断时会拒绝运行。",
            json!({
                "path": str_prop("词库路径（相对应用目录，.n 结尾）"),
                "trigger": str_prop("触发词，默认 main（执行 [f]main）"),
                "timeout": int_prop("运行超时秒数，默认 15，最大 60"),
            }),
            &["path"],
        ),
        tool_def(
            "run_web_dic",
            "运行网页词库 .wn（本地模拟执行）：执行内联块与脚本块后完成模板渲染，返回最终 HTML。",
            json!({ "path": str_prop("网页词库路径（相对应用目录，.wn 结尾）") }),
            &["path"],
        ),
        tool_def(
            "view_image",
            "查看一个图片来源，给出格式、宽高、体积与颜色数据。",
            json!({
                "source": str_prop("图片来源：应用目录内相对路径、data URI 或 http(s) 地址"),
                "grid": bool_prop("是否输出分区域色块网格，默认 false"),
            }),
            &["source"],
        ),
        tool_def(
            "switch_agent",
            "把当前任务交给另一个智能体并继续。不传 agent 时返回可选智能体清单。",
            json!({ "agent": str_prop("目标智能体的名称或 ID；留空表示只查询可选智能体") }),
            &[],
        ),
    ]
}

// ===================== 词库编译与清单 =====================

fn warnings_json(warnings: &[nebula_engine::model::BuildWarning]) -> Vec<Value> {
    warnings
        .iter()
        .map(|w| {
            json!({
                "code": w.code,
                "line": w.line,
                "column": w.column,
                "text": w.text,
                "level": w.level,
                "file": w.file,
            })
        })
        .collect()
}

/// 汇总 error 级编译诊断（行号 + 说明），用于在写盘前拦截不可编译内容。
fn error_diagnostics(warnings: &[nebula_engine::model::BuildWarning]) -> (usize, String) {
    let list: Vec<String> = warnings
        .iter()
        .filter(|w| w.level == "error")
        .map(|w| format!("第 {} 行 [{}] {}", w.line, w.code, w.text))
        .collect();
    (list.len(), list.join("\n"))
}

fn is_reserved_trigger(t: &str) -> bool {
    t.starts_with("初始化") || t == nebula_engine::model::HEADER_TRIGGER
}

fn func_name(trigger: &str) -> String {
    match trigger.find("->") {
        Some(i) => trigger[..i].to_string(),
        None => trigger.to_string(),
    }
}

fn compile_manifest(
    data: &nebula_engine::model::BuildValue,
) -> (Vec<String>, serde_json::Map<String, Value>, Vec<String>) {
    let mut funcs: Vec<String> = Vec::new();
    let mut triggers: Vec<String> = Vec::new();
    let mut classes: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut seen_func: Vec<String> = Vec::new();
    let mut seen_trigger: Vec<String> = Vec::new();

    let push = |list: &mut Vec<String>, seen: &mut Vec<String>, name: &str| {
        let name = name.trim().to_string();
        if name.is_empty() || seen.contains(&name) {
            return;
        }
        seen.push(name.clone());
        list.push(name);
    };

    for item in data.dic.iter() {
        if item.trigger == nebula_engine::model::HEADER_TRIGGER {
            continue;
        }
        push(&mut triggers, &mut seen_trigger, &item.trigger);
    }
    for (category, list) in data.dic_funcs.iter() {
        for item in list.iter() {
            if category == "函数" || category == "公开函数" {
                if is_reserved_trigger(&item.trigger) {
                    continue;
                }
                let n = func_name(&item.trigger);
                push(&mut funcs, &mut seen_func, &n);
            } else {
                push(
                    &mut triggers,
                    &mut seen_trigger,
                    &format!("[{}]{}", category, item.trigger),
                );
            }
        }
    }
    for (name, cls) in data.class.iter() {
        let mut methods: Vec<String> = Vec::new();
        let mut seen_method: Vec<String> = Vec::new();
        for (category, list) in cls.dic_funcs.iter() {
            for item in list.iter() {
                if category == "函数" {
                    let n = func_name(&item.trigger);
                    push(&mut methods, &mut seen_method, &n);
                } else {
                    push(
                        &mut triggers,
                        &mut seen_trigger,
                        &format!("[{}:{}]{}", category, name, item.trigger),
                    );
                }
            }
        }
        methods.sort();
        classes.insert(name.clone(), json!(methods));
    }
    for name in data.my_func.keys() {
        push(&mut funcs, &mut seen_func, name);
    }
    funcs.sort();
    triggers.sort();
    (funcs, classes, triggers)
}

fn clip_list(list: &[String]) -> Vec<Value> {
    list.iter().take(DIC_LIST_MAX).map(|s| json!(s)).collect()
}

fn manifest_fields(
    funcs: &[String],
    classes: &serde_json::Map<String, Value>,
    triggers: &[String],
) -> (Value, String) {
    let clipped = funcs.len() > DIC_LIST_MAX || triggers.len() > DIC_LIST_MAX;
    let fields = json!({
        "functions": clip_list(funcs),
        "functionCount": funcs.len(),
        "classes": Value::Object(classes.clone()),
        "classCount": classes.len(),
        "triggers": clip_list(triggers),
        "triggerCount": triggers.len(),
    });
    if clipped {
        (
            fields,
            format!(
                "清单过长，函数 / 类方法 / 触发词各只列出前 {} 项；实际共 {} 个函数、{} 个类、{} 个触发词。",
                DIC_LIST_MAX,
                funcs.len(),
                classes.len(),
                triggers.len()
            ),
        )
    } else {
        (fields, String::new())
    }
}

// ===================== 文档（内置 docs，内嵌只读） =====================

/// 内置文档相对路径清单（相对 `docs/`，以 `/` 分隔），按路径排序。
fn collect_docs() -> Vec<String> {
    let mut out: Vec<String> = crate::assets::list("docs")
        .into_iter()
        .filter_map(|p| p.strip_prefix("docs/").map(|s| s.to_string()))
        .filter(|p| p.to_ascii_lowercase().ends_with(".md"))
        .collect();
    out.sort();
    out
}

/// 读取一篇内置文档（入参为相对 `docs/` 的路径）。
fn read_doc(rel: &str) -> Option<String> {
    crate::assets::read(&format!("docs/{}", rel)).map(|b| String::from_utf8_lossy(b).into_owned())
}

/// 由相对路径取文档标题（去目录、去 `.md`、去序号前缀）。
fn doc_title(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = name.strip_suffix(".md").unwrap_or(name);
    let s = stem.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
    if s.is_empty() {
        stem.to_string()
    } else {
        s.to_string()
    }
}

// ===================== 工具执行 =====================

fn tool_result(v: Value) -> String {
    serde_json::to_string(&v).unwrap_or_else(|_| "{\"error\":\"工具结果序列化失败\"}".to_string())
}

fn tool_fail(msg: &str) -> String {
    tool_result(json!({ "error": msg }))
}

fn args_of(args_json: &str) -> Value {
    if args_json.trim().is_empty() {
        return json!({});
    }
    serde_json::from_str(args_json).unwrap_or(json!({}))
}

fn exec_tool(name: &str, args_json: &str, ctx: &ToolCtx) -> (String, String) {
    if ctx.cancelled() {
        return (tool_fail("已终止生成"), "已终止".to_string());
    }
    if tool_needs_approval(&ctx.permission, name) {
        match wait_tool_approval(ctx, name, args_json) {
            Ok(true) => {}
            Ok(false) => {
                return (
                    tool_fail("用户拒绝了该工具调用。请先说明原因或换一种不需要改动磁盘的方案"),
                    "用户已拒绝".to_string(),
                )
            }
            Err(e) => {
                return (tool_fail(&e), format!("未执行：{}", e));
            }
        }
    }
    match name {
        "list_files" => tool_list_files(args_json),
        "search_files" => tool_search_files(args_json),
        "read_file" => tool_read_file(args_json),
        "write_file" => tool_write_file(args_json, ctx),
        "delete_file" => tool_delete_file(args_json, ctx),
        "rename_file" => tool_rename_file(args_json, ctx),
        "move_file" => tool_move_file(args_json, ctx),
        "read_dic" => tool_read_dic(args_json),
        "search_docs" => tool_search_docs(args_json),
        "read_dic_doc" => tool_read_dic_doc(args_json),
        "read_skill" => tool_read_skill(args_json),
        "save_dic" => tool_save_dic(args_json, ctx),
        "edit_dic" => tool_edit_dic(args_json, ctx),
        "save_dic_ir" => tool_save_dic_ir(args_json, ctx),
        "check_dic" => tool_check_dic(args_json),
        "run_dic" => tool_run_dic(args_json, ctx),
        "run_web_dic" => tool_run_web_dic(args_json, ctx),
        "view_image" => tool_view_image(args_json),
        "switch_agent" => tool_switch_agent(args_json, &ctx.session_id),
        _ => (
            tool_fail(&format!("未知工具: {}", name)),
            format!("未知工具 {}", name),
        ),
    }
}

fn file_entry(name: &str, path: String, dir: bool, size: u64) -> Value {
    json!({ "name": name, "path": path, "dir": dir, "size": size })
}

fn tool_list_files(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let dir = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_rel_path(&dir) {
        return (
            tool_fail("目录路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    let root = if dir.is_empty() {
        app_dir()
    } else {
        abs_of(&dir)
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return (tool_fail("读取目录失败"), "读取目录失败".to_string());
    };
    let mut entries: Vec<Value> = Vec::new();
    for e in rd.filter_map(|e| e.ok()) {
        let meta = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let name = e.file_name().to_string_lossy().to_string();
        let path = format!("{}/{}", dir, name).replace("//", "/");
        entries.push(file_entry(&name, path, meta.is_dir(), meta.len()));
    }
    entries.sort_by(|a, b| {
        let da = a.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        let db = b.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        if da != db {
            return db.cmp(&da);
        }
        let na = a
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let nb = b
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        na.cmp(&nb)
    });
    let show = if dir.is_empty() {
        "（应用目录根）".to_string()
    } else {
        dir.clone()
    };
    (
        tool_result(json!({ "path": dir, "entries": entries })),
        format!("列出 {}，共 {} 项", show, entries.len()),
    )
}

fn tool_search_files(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let dir = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let keyword = a
        .get("keyword")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let deep = a.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
    if !check_rel_path(&dir) {
        return (
            tool_fail("目录路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    let root = if dir.is_empty() {
        app_dir()
    } else {
        abs_of(&dir)
    };
    let mut entries: Vec<Value> = Vec::new();
    let matches = |n: &str| keyword.is_empty() || n.to_lowercase().contains(&keyword);
    if deep {
        let mut stack = vec![root.clone()];
        while let Some(cur) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&cur) else {
                continue;
            };
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                let is_dir = p.is_dir();
                if is_dir {
                    stack.push(p.clone());
                }
                if !matches(&name) {
                    continue;
                }
                let rel = p
                    .strip_prefix(app_dir())
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| name.clone());
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                entries.push(file_entry(&name, rel, is_dir, size));
            }
        }
    } else {
        let Ok(rd) = std::fs::read_dir(&root) else {
            return (tool_fail("读取目录失败"), "读取目录失败".to_string());
        };
        for e in rd.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_string();
            if !matches(&name) {
                continue;
            }
            let is_dir = e.path().is_dir();
            let path = format!("{}/{}", dir, name).replace("//", "/");
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            entries.push(file_entry(&name, path, is_dir, size));
        }
    }
    entries.sort_by(|a, b| {
        let na = a
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let nb = b
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        na.cmp(&nb)
    });
    (
        tool_result(
            json!({ "keyword": a.get("keyword").cloned().unwrap_or(json!("")), "entries": entries }),
        ),
        format!("搜索「{}」命中 {} 项", keyword, entries.len()),
    )
}

fn tool_read_file(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_rel_path(&p) {
        return (
            tool_fail("文件路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    let full = abs_of(&p);
    let Ok(data) = std::fs::read(&full) else {
        return (
            tool_fail(&format!("文件读取失败: {}", p)),
            format!("读取失败 {}", p),
        );
    };
    let content = match String::from_utf8(data.clone()) {
        Ok(c) => c,
        Err(_) => {
            return (
                tool_result(
                    json!({ "path": p, "size": data.len(), "binary": true, "note": "这是二进制文件，无法作为文本读取" }),
                ),
                format!("读取二进制文件 {}", p),
            )
        }
    };
    let mut out = content.clone();
    let mut truncated = false;
    if rune_len(&out) > TOOL_READ_MAX_RUNES {
        out = clip_runes(&out, TOOL_READ_MAX_RUNES);
        truncated = true;
    }
    (
        tool_result(
            json!({ "path": p, "size": data.len(), "content": out, "truncated": truncated }),
        ),
        format!("读取 {}（{} 字节）", p, data.len()),
    )
}

fn tool_write_file(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let content = a
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !check_rel_path(&p) {
        return (
            tool_fail("文件路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    if check_dic_or_web_path(&p) {
        // 词库必须走带语法校验与编译诊断的保存通道，避免绕过 lint 写入不可编译内容
        return (
            tool_fail(
                "词库文件不能用 write_file 写入，请改用 save_dic（整文件）或 edit_dic（局部替换）",
            ),
            "请改用 save_dic/edit_dic".to_string(),
        );
    }
    let full = abs_of(&p);
    let before = std::fs::read_to_string(&full).ok();
    let created = !full.exists();
    if let Some(parent) = full.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return (tool_fail("创建目录失败"), format!("写入失败 {}", p));
        }
    }
    if let Err(e) = write_atomic(&full, content.as_bytes()) {
        return (
            tool_fail(&format!("文件写入失败: {}", e)),
            format!("写入失败 {}", p),
        );
    }
    push_file_change(
        ctx,
        "write",
        &p,
        "",
        before.as_deref(),
        Some(&content),
        None,
    );
    let action = if created { "已创建" } else { "已写入" };
    (
        tool_result(
            json!({ "status": "ok", "path": p, "created": created, "bytes": content.len() }),
        ),
        format!("{} {}（{} 字节）", action, p, content.len()),
    )
}

fn tool_delete_file(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_rel_path(&p) || p.is_empty() {
        return (
            tool_fail("路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    let full = abs_of(&p);
    let is_dir = full.is_dir();
    let before = if is_dir {
        None
    } else {
        std::fs::read_to_string(&full).ok()
    };
    let res = if is_dir {
        std::fs::remove_dir_all(&full)
    } else {
        std::fs::remove_file(&full)
    };
    if let Err(e) = res {
        return (
            tool_fail(&format!("删除失败: {}", e)),
            format!("删除失败 {}", p),
        );
    }
    if !is_dir {
        push_file_change(ctx, "delete", &p, "", before.as_deref(), None, None);
    }
    (
        tool_result(json!({ "status": "ok", "path": p })),
        format!("已删除 {}", p),
    )
}

fn tool_rename_file(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let new_name = a
        .get("new_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_rel_path(&p) {
        return (
            tool_fail("路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    if new_name.is_empty()
        || new_name == "."
        || new_name == ".."
        || new_name.contains('/')
        || new_name.contains('\\')
    {
        return (tool_fail("新名称不合法"), format!("重命名失败 {}", p));
    }
    let old_full = abs_of(&p);
    if !old_full.exists() {
        return (tool_fail("原文件不存在"), format!("重命名失败 {}", p));
    }
    let new_full = old_full.parent().unwrap_or(Path::new(".")).join(&new_name);
    if new_full.exists() {
        return (tool_fail("已存在同名项"), format!("重命名失败 {}", p));
    }
    if let Err(e) = std::fs::rename(&old_full, &new_full) {
        return (
            tool_fail(&format!("重命名失败: {}", e)),
            format!("重命名失败 {}", p),
        );
    }
    let dir = p
        .rsplit_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_default();
    let new_path = format!("{}/{}", dir, new_name).replace("//", "/");
    ctx.emitter.file_changed(json!({
        "action": "rename",
        "path": p,
        "new_path": new_path,
        "session_id": ctx.session_id,
    }));
    (
        tool_result(json!({ "status": "ok", "path": new_path })),
        format!("{} 已重命名为 {}", p, new_name),
    )
}

fn tool_move_file(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let paths: Vec<String> = a
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    if paths.is_empty() {
        return (tool_fail("未指定要移动的路径"), "移动失败".to_string());
    }
    for p in &paths {
        if !check_rel_path(p) {
            return (
                tool_fail(&format!("源路径不合法: {}", p)),
                "路径不合法".to_string(),
            );
        }
    }
    let target = a
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !target.is_empty() && !check_rel_path(&target) {
        return (tool_fail("目标路径不合法"), "路径不合法".to_string());
    }
    let target_dir = abs_of(&target);
    if std::fs::create_dir_all(&target_dir).is_err() {
        return (tool_fail("创建目标目录失败"), "移动失败".to_string());
    }
    for p in &paths {
        let src = abs_of(p);
        let base = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let dst = target_dir.join(&base);
        if src == dst {
            continue;
        }
        if dst.exists() {
            return (
                tool_fail(&format!("目标已存在同名项: {}", base)),
                "移动失败".to_string(),
            );
        }
        if let Err(e) = std::fs::rename(&src, &dst) {
            return (
                tool_fail(&format!("移动失败: {}", e)),
                "移动失败".to_string(),
            );
        }
        let rel = dst
            .strip_prefix(app_dir())
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        ctx.emitter.file_changed(json!({
            "action": "move",
            "path": p,
            "new_path": rel,
            "session_id": ctx.session_id,
        }));
    }
    (
        tool_result(json!({ "status": "ok", "paths": paths, "target": target })),
        format!("已移动 {} 项到 {}", paths.len(), target),
    )
}

fn tool_read_dic(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_dic_or_web_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n / .wn 结尾"),
            "路径不合法".to_string(),
        );
    }
    if check_web_dic_path(&p) {
        let full = abs_of(&p);
        let Ok(content) = std::fs::read_to_string(&full) else {
            return (
                tool_fail(&format!("网页词库文件不存在: {}", p)),
                format!("词库不存在 {}", p),
            );
        };
        let warns = nebula_engine::dic_debug::web_check(&full.to_string_lossy());
        let mut out = content.clone();
        if rune_len(&out) > TOOL_READ_MAX_RUNES {
            out = clip_runes(&out, TOOL_READ_MAX_RUNES);
        }
        return (
            tool_result(json!({ "path": p, "content": out, "warnings": warns, "kind": "web" })),
            format!(
                "读取网页词库 {}（{} 字符，{} 条诊断）",
                p,
                rune_len(&content),
                warns.len()
            ),
        );
    }
    let Ok(content) = std::fs::read_to_string(abs_of(&p)) else {
        return (
            tool_fail(&format!("词库文件不存在: {}", p)),
            format!("词库不存在 {}", p),
        );
    };
    let dic = NebulaDic::from_text(&p, &content);
    let warnings = warnings_json(&dic.data.warnings);
    let (funcs, classes, triggers) = compile_manifest(&dic.data);
    let (fields, note) = manifest_fields(&funcs, &classes, &triggers);
    let mut out = content.clone();
    if rune_len(&out) > TOOL_READ_MAX_RUNES {
        out = clip_runes(&out, TOOL_READ_MAX_RUNES);
    }
    let mut resp = json!({ "path": p, "content": out, "warnings": warnings });
    if let Value::Object(ref mut o) = resp {
        if let Value::Object(f) = fields {
            for (k, v) in f {
                o.insert(k, v);
            }
        }
        if !note.is_empty() {
            o.insert("note".to_string(), json!(note));
        }
    }
    (
        tool_result(resp),
        format!(
            "读取词库 {}（{} 字符，{} 条编译诊断）",
            p,
            rune_len(&content),
            dic.data.warnings.len()
        ),
    )
}

fn tool_search_docs(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let kw = a
        .get("keyword")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if kw.is_empty() {
        return (tool_fail("请提供要搜索的关键词"), "缺少关键词".to_string());
    }
    let keywords: Vec<String> = kw
        .split(|c| matches!(c, ' ' | '\t' | ',' | '，' | '、'))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let files = collect_docs();
    let mut hits: Vec<Value> = Vec::new();
    for rel in files {
        let Some(text) = read_doc(&rel) else { continue };
        let norm = text.replace("\r\n", "\n");
        let lower = norm.to_lowercase();
        if !keywords.iter().all(|k| lower.contains(&k.to_lowercase())) {
            continue;
        }
        // 取命中位置所在小节（就近截取；按字符边界回退，避免多字节边界 panic）
        let first = keywords
            .first()
            .map(|k| lower.find(&k.to_lowercase()).unwrap_or(0))
            .unwrap_or(0)
            .min(norm.len());
        let first = (0..=first)
            .rev()
            .find(|&i| norm.is_char_boundary(i))
            .unwrap_or(0);
        let start = norm[..first].rfind("\n#").map(|i| i + 1).unwrap_or(0);
        let slice: String = norm[start..].chars().take(2000).collect();
        hits.push(json!({
            "doc": rel,
            "title": doc_title(&rel),
            "section": slice,
        }));
        if hits.len() >= 20 {
            break;
        }
    }
    if hits.is_empty() {
        return (
            tool_result(
                json!({ "keyword": kw, "count": 0, "hits": [], "hint": "没有命中的小节。可只保留函数名或换更短的关键词重试；要浏览全部篇章用 read_dic_doc（不传 doc）。" }),
            ),
            format!("检索文档「{}」无命中", kw),
        );
    }
    (
        tool_result(json!({ "keyword": kw, "count": hits.len(), "hits": hits })),
        format!("检索文档「{}」命中 {} 节", kw, hits.len()),
    )
}

fn tool_read_dic_doc(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let name = a
        .get("doc")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let files = collect_docs();
    if name.is_empty() {
        let docs: Vec<Value> = files
            .iter()
            .map(|rel| {
                let chars = read_doc(rel).map(|t| rune_len(&t)).unwrap_or(0);
                json!({ "path": rel, "title": doc_title(rel), "chars": chars })
            })
            .collect();
        return (
            tool_result(json!({ "docs": docs })),
            format!("列出内置文档（{} 篇）", docs.len()),
        );
    }
    let target = files
        .iter()
        .find(|rel| rel.as_str() == name || doc_title(rel) == name || rel.ends_with(&name));
    let Some(rel) = target else {
        return (
            tool_fail(&format!("文档不存在: {}", name)),
            format!("文档不存在 {}", name),
        );
    };
    let Some(text) = read_doc(rel) else {
        return (tool_fail("文档读取失败"), format!("文档不存在 {}", name));
    };
    let mut content = text.clone();
    let mut truncated = false;
    if rune_len(&content) > TOOL_READ_MAX_RUNES {
        content = clip_runes(&content, TOOL_READ_MAX_RUNES);
        truncated = true;
    }
    (
        tool_result(
            json!({ "doc": rel, "title": doc_title(rel), "content": content, "truncated": truncated }),
        ),
        format!("阅读文档《{}》（{} 字符）", doc_title(rel), rune_len(&text)),
    )
}

fn tool_read_skill(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let name = a
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return (tool_fail("请提供技能名称"), "缺少技能名称".to_string());
    }
    let Some(skill) = find_skill_by_name(&name) else {
        return (
            tool_fail(&format!(
                "技能不存在：{}（请使用「可用技能」清单中的名称）",
                name
            )),
            "技能不存在".to_string(),
        );
    };
    let content = skill
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut out = content.clone();
    let mut truncated = false;
    if rune_len(&out) > TOOL_READ_MAX_RUNES {
        out = clip_runes(&out, TOOL_READ_MAX_RUNES);
        truncated = true;
    }
    (
        tool_result(
            json!({ "name": skill.get("name").cloned().unwrap_or(json!("")), "content": out, "truncated": truncated }),
        ),
        format!("读取技能「{}」（{} 字符）", name, rune_len(&content)),
    )
}

/// 判断一行是否开启文本框块，返回其定界符：`"""`（文本框）/ `'''`（纯文本框）。
/// 开启行可带变量名前缀（`变量名:"""`）与行间分隔符后缀（`"""分隔符`）。
fn text_block_open(line: &str) -> Option<&'static str> {
    if line.starts_with("\"\"\"") || line.contains(":\"\"\"") {
        return Some("\"\"\"");
    }
    if line.starts_with("'''") || line.contains(":'''") {
        return Some("'''");
    }
    None
}

fn dic_lint(content: &str) -> Vec<String> {
    let norm = content.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    let mut problems: Vec<String> = Vec::new();
    let is_open = |line: &str| {
        line.contains(":函数>")
            || [
                "如果>",
                "循环>",
                "死循环>",
                "判断循环>",
                "匹配>",
                "遍历>",
                "JSON>",
                "函数>",
                "#:执行函数>",
                "#:>>>",
            ]
            .iter()
            .any(|p| line.starts_with(p))
    };
    let is_close = |line: &str| {
        ["<如果", "<循环", "<匹配", "<遍历", "<JSON", "<函数"]
            .iter()
            .any(|p| line.starts_with(p))
    };
    let empty_block_line = |line_no: usize| {
        format!(
            "第 {} 行：块结构内部出现空行，空行会把块从中截断导致内部代码不执行，请删除该空行",
            line_no
        )
    };
    // 预扫描：统计块深度，并跟踪文本框（`"""`/`'''`，开闭同符）是否闭合。
    let mut depth = 0i32;
    let mut text_delim: Option<&'static str> = None;
    for raw in &lines {
        let line = raw.trim();
        if let Some(d) = text_delim {
            if line == d {
                text_delim = None;
            }
            continue;
        }
        if let Some(d) = text_block_open(line) {
            text_delim = Some(d);
            continue;
        }
        if is_close(line) {
            if depth > 0 {
                depth -= 1;
            }
            continue;
        }
        if is_open(line) {
            depth += 1;
        }
    }
    let balanced = depth == 0 && text_delim.is_none();
    depth = 0;
    text_delim = None;
    for (idx, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        let line_no = idx + 1;
        if let Some(d) = text_delim {
            // 文本框内部：只识别各自的闭合行；空行会截断块，需提示。
            if line == d {
                text_delim = None;
            } else if line.is_empty() && balanced {
                problems.push(empty_block_line(line_no));
            }
            continue;
        }
        if line.is_empty() {
            if balanced && depth > 0 {
                problems.push(empty_block_line(line_no));
            }
            continue;
        }
        if line.starts_with("#引入=") {
            problems.push(format!(
                "第 {} 行：`#引入=` 已移除，请改用 `$引入 目标$`",
                line_no
            ));
        }
        if line.starts_with('#')
            && !line.starts_with("#引入=")
            && !line.starts_with("#:")
            && !line.starts_with("#{")
        {
            problems.push(format!(
                "第 {} 行：把 # 当成了注释；本语言没有 # 注释，分段标题请改用 //",
                line_no
            ));
        }
        if (line.starts_with("[函数") || line.starts_with("[内部"))
            && idx > 0
            && !lines[idx - 1].trim().is_empty()
        {
            problems.push(format!(
                "第 {} 行：触发词上方缺少空行，会被并入头部或上一条词条导致失效；请在它上方补一个空行",
                line_no
            ));
        }
        if let Some(d) = text_block_open(line) {
            text_delim = Some(d);
            continue;
        }
        if is_close(line) {
            if depth > 0 {
                depth -= 1;
            }
            continue;
        }
        if is_open(line) {
            depth += 1;
        }
    }
    problems
}

fn tool_save_dic(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let content = a
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !check_dic_or_web_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n / .wn 结尾"),
            "路径不合法".to_string(),
        );
    }
    if check_web_dic_path(&p) {
        let full = abs_of(&p);
        let before = std::fs::read_to_string(&full).ok();
        if let Some(parent) = full.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = write_atomic(&full, content.as_bytes()) {
            return (
                tool_fail(&format!("保存失败: {}", e)),
                format!("保存失败 {}", p),
            );
        }
        let warns = nebula_engine::dic_debug::web_check(&full.to_string_lossy());
        ctx.emitter.file_changed(json!({
            "action": "save",
            "path": p,
            "session_id": ctx.session_id,
            "warnings": warns.clone(),
        }));
        ctx.emitter.file_diff(
            &p,
            &changed_line_numbers(before.as_deref().unwrap_or(""), &content),
        );
        record_file_change(ctx, &p, "save", before.as_deref(), Some(&content));
        return (
            tool_result(json!({ "status": "ok", "path": p, "warnings": warns, "kind": "web" })),
            format!("已保存网页词库 {}（{} 条诊断）", p, warns.len()),
        );
    }
    let problems = dic_lint(&content);
    if !problems.is_empty() {
        return (
            tool_result(json!({
                "status": "rejected",
                "path": p,
                "error": format!(
                    "词库内容不符合语法规范，已拒绝写入（磁盘文件未改动）。请逐条修正下列问题后，用修正后的完整内容再次调用保存工具：\n{}",
                    problems.join("\n")
                ),
            })),
            format!("词库内容不规范，已拒绝保存（{} 处问题）", problems.len()),
        );
    }
    // 编译预览：存在 error 级诊断时拒绝落盘，保证磁盘上的词库始终可编译
    let probe = NebulaDic::from_text(&p, &content);
    let (preview_errors, preview_text) = error_diagnostics(&probe.data.warnings);
    if preview_errors > 0 {
        return (
            tool_result(json!({
                "status": "rejected",
                "path": p,
                "error": format!(
                    "词库编译存在 {} 个错误，已拒绝写入（磁盘文件未改动）。请逐条修正后重试：\n{}",
                    preview_errors, preview_text
                ),
            })),
            format!("编译有 {} 个错误，已拒绝写入", preview_errors),
        );
    }
    let full = abs_of(&p);
    let before = std::fs::read_to_string(&full).ok();
    if let Some(parent) = full.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = write_atomic(&full, content.as_bytes()) {
        return (
            tool_fail(&format!("保存失败: {}", e)),
            format!("保存失败 {}", p),
        );
    }
    let dic = probe;
    let warnings = dic.data.warnings.clone();
    let warnings_v = warnings_json(&warnings);
    let err_count = warnings.iter().filter(|w| w.level == "error").count();
    push_file_change(
        ctx,
        "save",
        &p,
        "",
        before.as_deref(),
        Some(&content),
        Some(&warnings),
    );
    let (funcs, classes, triggers) = compile_manifest(&dic.data);
    let (fields, note) = manifest_fields(&funcs, &classes, &triggers);
    let mut resp =
        json!({ "status": "ok", "path": p, "warnings": warnings_v, "errorCount": err_count });
    if let Value::Object(ref mut o) = resp {
        if let Value::Object(f) = fields {
            for (k, v) in f {
                o.insert(k, v);
            }
        }
        if !note.is_empty() {
            o.insert("note".to_string(), json!(note));
        }
    }
    let brief = if err_count > 0 {
        resp["status"] = json!("saved_with_errors");
        format!("已保存词库 {}（{} 个编译错误）", p, err_count)
    } else if !warnings.is_empty() {
        format!("已保存词库 {}（{} 条编译警告）", p, warnings.len())
    } else {
        format!("已保存词库 {}（无编译诊断）", p)
    };
    (tool_result(resp), brief)
}

/// 多行缩进容错匹配：逐行 trim 后比较，返回所有命中的字节区间。
fn find_trimmed_spans(content: &str, old: &str) -> Vec<(usize, usize)> {
    let old_norm = old.replace("\r\n", "\n");
    let old_trim = old_norm.strip_suffix('\n').unwrap_or(&old_norm);
    let old_lines: Vec<&str> = old_trim.split('\n').map(|l| l.trim()).collect();
    if old_lines.len() < 2 {
        return Vec::new();
    }
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    let mut pos = 0usize;
    while pos <= content.len() {
        let end = content[pos..]
            .find('\n')
            .map(|i| pos + i + 1)
            .unwrap_or(content.len());
        let raw = &content[pos..end];
        spans.push((pos, end, raw.trim_end_matches(['\r', '\n'])));
        if end >= content.len() {
            break;
        }
        pos = end;
    }
    let mut hits = Vec::new();
    if spans.len() < old_lines.len() {
        return hits;
    }
    for i in 0..=(spans.len() - old_lines.len()) {
        let ok = old_lines
            .iter()
            .enumerate()
            .all(|(j, want)| spans[i + j].2.trim() == *want);
        if ok {
            hits.push((spans[i].0, spans[i + old_lines.len() - 1].1));
        }
    }
    hits
}

/// 精确局部替换：优先原文唯一匹配；其次兼容文件 CRLF 换行；最后做多行缩进容错。
/// 返回（新内容、替换次数、匹配方式）。
fn apply_text_edit(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<(String, usize, &'static str), String> {
    if old.is_empty() {
        return Err("old_string 不能为空".to_string());
    }
    let count = content.matches(old).count();
    if count > 0 {
        if count > 1 && !replace_all {
            return Err(format!(
                "old_string 在文件中出现 {} 次，无法唯一定位。请补充上下文行，或设置 replace_all=true",
                count
            ));
        }
        let out = if replace_all {
            content.replace(old, new)
        } else {
            content.replacen(old, new, 1)
        };
        return Ok((out, count, "exact"));
    }
    if content.contains("\r\n") {
        let old_crlf = old.replace("\r\n", "\n").replace('\n', "\r\n");
        let new_crlf = new.replace("\r\n", "\n").replace('\n', "\r\n");
        let count = content.matches(&old_crlf).count();
        if count > 0 {
            if count > 1 && !replace_all {
                return Err(format!(
                    "old_string 在文件中出现 {} 次，无法唯一定位。请补充上下文行，或设置 replace_all=true",
                    count
                ));
            }
            let out = if replace_all {
                content.replace(&old_crlf, &new_crlf)
            } else {
                content.replacen(&old_crlf, &new_crlf, 1)
            };
            return Ok((out, count, "crlf"));
        }
    }
    let spans = find_trimmed_spans(content, old);
    match spans.len() {
        1 => {
            let (start, end) = spans[0];
            // 命中区间按整行结束，替换内容若不带换行需补回行尾，避免把下一行粘上来
            let line_end = if content[..end].ends_with("\r\n") {
                "\r\n"
            } else if content[..end].ends_with('\n') {
                "\n"
            } else {
                ""
            };
            let mut out = String::with_capacity(content.len() + new.len());
            out.push_str(&content[..start]);
            out.push_str(new);
            if !new.is_empty() && !new.ends_with('\n') && !line_end.is_empty() {
                out.push_str(line_end);
            }
            out.push_str(&content[end..]);
            Ok((out, 1, "trimmed"))
        }
        n if n > 1 => Err(format!(
            "old_string 忽略缩进后有 {} 处匹配，无法唯一定位。请补充上下文行",
            n
        )),
        _ => Err("未找到与 old_string 匹配的代码。请先用 read_dic 查看当前内容，确保 old_string 与文件一致（含缩进与空行）；如需整体重写请用 save_dic".to_string()),
    }
}

fn tool_edit_dic(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let old = a
        .get("old_string")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let new = a
        .get("new_string")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let replace_all = a
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !check_dic_or_web_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n / .wn 结尾"),
            "路径不合法".to_string(),
        );
    }
    let full = abs_of(&p);
    let Ok(content) = std::fs::read_to_string(&full) else {
        return (
            tool_fail(&format!("词库读取失败（文件不存在或不是文本）: {}", p)),
            format!("读取失败 {}", p),
        );
    };
    let (updated, replaced, mode) = match apply_text_edit(&content, &old, &new, replace_all) {
        Ok(v) => v,
        Err(e) => {
            return (
                tool_result(json!({ "status": "rejected", "path": p, "error": e })),
                "替换未执行".to_string(),
            )
        }
    };
    if updated == content {
        return (
            tool_result(json!({ "status": "ok", "path": p, "replaced": 0, "mode": mode })),
            format!("{} 内容未变化", p),
        );
    }
    let is_web = check_web_dic_path(&p);
    if !is_web {
        let problems = dic_lint(&updated);
        if !problems.is_empty() {
            return (
                tool_result(json!({
                    "status": "rejected",
                    "path": p,
                    "error": format!(
                        "替换后词库不符合语法规范，已拒绝写入（磁盘文件未改动）：\n{}",
                        problems.join("\n")
                    ),
                })),
                format!("替换后不规范，已拒绝写入（{} 处问题）", problems.len()),
            );
        }
        // 编译预览：有 error 级诊断时拒绝落盘
        let probe = NebulaDic::from_text(&p, &updated);
        let (preview_errors, preview_text) = error_diagnostics(&probe.data.warnings);
        if preview_errors > 0 {
            return (
                tool_result(json!({
                    "status": "rejected",
                    "path": p,
                    "error": format!(
                        "替换后词库编译存在 {} 个错误，已拒绝写入（磁盘文件未改动）。请逐条修正后重试：\n{}",
                        preview_errors, preview_text
                    ),
                })),
                format!("替换后编译有 {} 个错误，已拒绝写入", preview_errors),
            );
        }
    }
    if let Err(e) = write_atomic(&full, updated.as_bytes()) {
        return (
            tool_fail(&format!("保存失败: {}", e)),
            format!("保存失败 {}", p),
        );
    }
    let changed = changed_line_numbers(&content, &updated);
    if is_web {
        let warns = nebula_engine::dic_debug::web_check(&full.to_string_lossy());
        let warn_count = warns.len();
        ctx.emitter.file_changed(json!({
            "action": "save",
            "path": p,
            "session_id": ctx.session_id,
            "warnings": warns.clone(),
        }));
        ctx.emitter.file_diff(&p, &changed);
        record_file_change(ctx, &p, "save", Some(&content), Some(&updated));
        return (
            tool_result(json!({
                "status": "ok",
                "path": p,
                "replaced": replaced,
                "mode": mode,
                "changedLines": changed,
                "warnings": warns,
                "kind": "web",
            })),
            format!(
                "已精确替换 {} 处并保存网页词库 {}（{} 条诊断）",
                replaced, p, warn_count
            ),
        );
    }
    let dic = NebulaDic::from_text(&p, &updated);
    let warnings = dic.data.warnings.clone();
    let warnings_v = warnings_json(&warnings);
    let err_count = warnings.iter().filter(|w| w.level == "error").count();
    push_file_change(
        ctx,
        "save",
        &p,
        "",
        Some(&content),
        Some(&updated),
        Some(&warnings),
    );
    let mut resp = json!({
        "status": "ok",
        "path": p,
        "replaced": replaced,
        "mode": mode,
        "changedLines": changed,
        "warnings": warnings_v,
        "errorCount": err_count,
    });
    if let Value::Object(ref mut o) = resp {
        let (funcs, classes, triggers) = compile_manifest(&dic.data);
        let (fields, note) = manifest_fields(&funcs, &classes, &triggers);
        if let Value::Object(f) = fields {
            for (k, v) in f {
                o.insert(k, v);
            }
        }
        if !note.is_empty() {
            o.insert("note".to_string(), json!(note));
        }
    }
    let brief = if err_count > 0 {
        format!(
            "已替换 {} 处并保存 {}（{} 个编译错误）",
            replaced, p, err_count
        )
    } else if !warnings.is_empty() {
        format!(
            "已替换 {} 处并保存 {}（{} 条编译警告）",
            replaced,
            p,
            warnings.len()
        )
    } else {
        format!("已替换 {} 处并保存 {}（无编译诊断）", replaced, p)
    };
    (tool_result(resp), brief)
}

fn tool_check_dic(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_dic_or_web_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n / .wn 结尾"),
            "路径不合法".to_string(),
        );
    }
    if check_web_dic_path(&p) {
        let full = abs_of(&p);
        if !full.exists() {
            return (
                tool_fail(&format!("网页词库文件不存在: {}", p)),
                format!("词库不存在 {}", p),
            );
        }
        let warns = nebula_engine::dic_debug::web_check(&full.to_string_lossy());
        let err_count = warns.len();
        return (
            tool_result(
                json!({ "path": p, "warnings": warns, "errorCount": err_count, "kind": "web" }),
            ),
            format!("网页词库检查 {}：{} 条诊断", p, err_count),
        );
    }
    let full = abs_of(&p);
    if !full.exists() {
        return (
            tool_fail(&format!("词库文件不存在: {}", p)),
            format!("词库不存在 {}", p),
        );
    }
    let Ok(content) = std::fs::read_to_string(&full) else {
        return (tool_fail("词库读取失败"), format!("读取失败 {}", p));
    };
    let dic = NebulaDic::from_text(&p, &content);
    let warnings = dic.data.warnings.clone();
    let err_count = warnings.iter().filter(|w| w.level == "error").count();
    let (funcs, classes, triggers) = compile_manifest(&dic.data);
    let (fields, note) = manifest_fields(&funcs, &classes, &triggers);
    let mut resp =
        json!({ "path": p, "warnings": warnings_json(&warnings), "errorCount": err_count });
    if let Value::Object(ref mut o) = resp {
        if let Value::Object(f) = fields {
            for (k, v) in f {
                o.insert(k, v);
            }
        }
        if !note.is_empty() {
            o.insert("note".to_string(), json!(note));
        }
    }
    (
        tool_result(resp),
        format!(
            "编译检查 {}：{} 个错误，{} 条诊断，{} 个函数，{} 个类，{} 个触发词",
            p,
            err_count,
            warnings.len(),
            funcs.len(),
            classes.len(),
            triggers.len()
        ),
    )
}

fn tool_run_dic(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_dic_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n 结尾"),
            "路径不合法".to_string(),
        );
    }
    let full = abs_of(&p);
    let Ok(dic) = NebulaDic::from_file(&full.to_string_lossy()) else {
        return (
            tool_fail(&format!("词库加载失败: {}", p)),
            format!("运行失败 {}", p),
        );
    };
    let warnings = dic.data.warnings.clone();
    if warnings.iter().any(|w| w.level == "error") {
        let data = json!({
            "path": p,
            "compileError": "编译存在错误，无法运行",
            "warnings": warnings_json(&warnings),
        });
        ctx.emitter.dic_run(data.clone());
        return (tool_result(data), "词库编译存在错误，未运行".to_string());
    }
    let mut timeout = a.get("timeout").and_then(|v| v.as_i64()).unwrap_or(15);
    if timeout <= 0 {
        timeout = 15;
    }
    if timeout > 60 {
        timeout = 60;
    }
    let trigger = {
        let t = a
            .get("trigger")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if t.is_empty() {
            "main".to_string()
        } else {
            t.to_string()
        }
    };
    let arc = Arc::new(dic);
    let outcome = dic_run_timeout(&arc, &trigger, (timeout as u64) * 1000);
    let mut resp = json!({
        "path": p.clone(),
        "output": clip_runes(&outcome.output, TOOL_OUTPUT_MAX_RUNES),
        "timedOut": outcome.timed_out,
    });
    if !warnings.is_empty() {
        resp["warnings"] = json!(warnings_json(&warnings));
    }
    ctx.emitter.dic_run(resp.clone());
    let mut brief = format!("已运行 {}", p);
    if outcome.timed_out {
        brief.push_str("（超时）");
    }
    (tool_result(resp), brief)
}

/// 结构化 JSON IR → `.n` 源码并保存（对齐控制面板 `gen_dic_from_ir` + 保存流程）。
fn tool_save_dic_ir(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_dic_path(&p) {
        return (
            tool_fail("词库路径不合法，需为应用目录内的相对路径且以 .n 结尾"),
            "路径不合法".to_string(),
        );
    }
    let Some(ir_v) = a.get("ir").cloned() else {
        return (
            tool_fail("缺少 ir 参数（结构化词库 JSON）"),
            "缺少 ir".to_string(),
        );
    };
    let ir: nebula_engine::ir::Ir = match serde_json::from_value(ir_v) {
        Ok(v) => v,
        Err(e) => {
            return (
                tool_fail(&format!("ir 解析失败: {}", e)),
                "ir 解析失败".to_string(),
            )
        }
    };
    let code = nebula_engine::ir::ir_to_nebula(&ir);
    // 复用 save_dic 的校验与落盘流程。
    tool_save_dic(&json!({ "path": p, "content": code }).to_string(), ctx)
}

/// 运行网页词库 `.wn`（本地渲染上下文，返回 HTML/响应体）。
fn tool_run_web_dic(args_json: &str, ctx: &ToolCtx) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_web_dic_path(&p) {
        return (
            tool_fail("路径不合法，需为应用目录内的相对路径且以 .wn 结尾"),
            "路径不合法".to_string(),
        );
    }
    // 可变参数：页面级全局变量（对象，值取字符串）。
    let mut vars: Vec<(String, String)> = Vec::new();
    if let Some(obj) = a.get("vars").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            vars.push((k.clone(), s));
        }
    }
    let full = abs_of(&p);
    let warns = nebula_engine::dic_debug::web_check(&full.to_string_lossy());
    match nebula_engine::webdic::render_local(&full.to_string_lossy(), &vars) {
        Ok(out) => {
            let body = String::from_utf8_lossy(&out.body).to_string();
            let data = json!({
                "path": p.clone(),
                "webDic": true,
                "status": out.status,
                "contentType": out.content_type,
                "output": clip_runes(&body, TOOL_OUTPUT_MAX_RUNES),
                "warnings": warns,
            });
            ctx.emitter.dic_run(data.clone());
            (
                tool_result(data),
                format!("已运行网页词库 {}（{} 字节）", p, out.body.len()),
            )
        }
        Err(e) => {
            let data = json!({
                "path": p.clone(),
                "webDic": true,
                "compileError": format!("运行失败: {}", e),
                "warnings": warns,
            });
            ctx.emitter.dic_run(data);
            (
                tool_fail(&format!("运行失败: {}", e)),
                format!("运行失败 {}", p),
            )
        }
    }
}

/// 查看图片信息（宽/高/大小/平均颜色）。
fn tool_view_image(args_json: &str) -> (String, String) {
    let a = args_of(args_json);
    let p = a
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !check_rel_path(&p) {
        return (
            tool_fail("路径不合法，只能使用应用目录内的相对路径"),
            "路径不合法".to_string(),
        );
    }
    let full = abs_of(&p);
    let Ok(bytes) = std::fs::read(&full) else {
        return (
            tool_fail(&format!("读取图片失败: {}", p)),
            format!("读取失败 {}", p),
        );
    };
    match image::load_from_memory(&bytes) {
        Ok(img) => {
            let (w, h) = (img.width(), img.height());
            let rgba = img.to_rgba8();
            let (mut rs, mut gs, mut bs, mut n) = (0u64, 0u64, 0u64, 0u64);
            for px in rgba.pixels() {
                rs += px[0] as u64;
                gs += px[1] as u64;
                bs += px[2] as u64;
                n += 1;
            }
            let avg = if n > 0 {
                format!(
                    "#{:02X}{:02X}{:02X}",
                    (rs / n) as u8,
                    (gs / n) as u8,
                    (bs / n) as u8
                )
            } else {
                String::new()
            };
            (
                tool_result(json!({
                    "path": p, "width": w, "height": h,
                    "bytes": bytes.len(), "avgColor": avg,
                })),
                format!("图片 {}：{}x{}", p, w, h),
            )
        }
        Err(e) => (
            tool_fail(&format!("解码图片失败: {}", e)),
            format!("解码失败 {}", p),
        ),
    }
}

fn tool_switch_agent(args_json: &str, session_id: &str) -> (String, String) {
    let a = args_of(args_json);
    let want = a
        .get("agent")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if session_id.trim().is_empty() {
        return (
            tool_fail("无法确定当前任务，未能切换智能体"),
            "无法切换".to_string(),
        );
    }
    // 可选智能体清单
    let list = {
        let mut store = AGENTS.lock().unwrap();
        ensure_agents_loaded(&mut store);
        let mut list: Vec<Value> = store
            .map
            .values()
            .map(|x| {
                json!({
                    "id": x.get("id").cloned().unwrap_or(json!("")),
                    "name": x.get("name").cloned().unwrap_or(json!("")),
                    "builtin": x.get("builtin").cloned().unwrap_or(json!(false)),
                })
            })
            .collect();
        list.sort_by(|p, q| {
            let a = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let b = q.get("name").and_then(|v| v.as_str()).unwrap_or("");
            a.cmp(b)
        });
        list
    };
    if want.is_empty() {
        return (
            tool_result(
                json!({ "agents": list, "note": "请从中选定目标智能体后再次调用本工具，并传其名称（或 id）。" }),
            ),
            "列出可选智能体".to_string(),
        );
    }
    let matched = match_agent(&list, &want);
    let Some(target) = matched else {
        return (
            tool_result(
                json!({ "error": format!("未找到唯一匹配的智能体: {}，请改用清单中的准确名称或 id", want), "agents": list }),
            ),
            "未找到智能体".to_string(),
        );
    };
    let target_id = target
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target_name = target
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // 套用智能体预设到任务
    let agent = agent_by_id(&target_id);
    let mut store = SESSIONS.lock().unwrap();
    ensure_sessions_loaded(&mut store);
    let Some(sess) = store.map.get_mut(session_id.trim()) else {
        return (tool_fail("任务不存在"), "切换失败".to_string());
    };
    sess["agent_id"] = json!(target_id);
    apply_agent_preset(sess, &agent);
    sess["updated_at"] = json!(now_secs());
    save_sessions(&store);
    (
        tool_result(json!({
            "status": "ok",
            "agent": { "id": target_id, "name": target_name, "builtin": agent.get("builtin").cloned().unwrap_or(json!(false)) },
            "note": format!("任务已转交「{}」，请按它的职责继续。", target_name),
        })),
        format!("已切换到 {}", target_name),
    )
}

fn match_agent(list: &[Value], want: &str) -> Option<Value> {
    for a in list {
        if a.get("id").and_then(|v| v.as_str()) == Some(want) {
            return Some(a.clone());
        }
    }
    for a in list {
        if a.get("name")
            .and_then(|v| v.as_str())
            .map(|n| n.eq_ignore_ascii_case(want))
            .unwrap_or(false)
        {
            return Some(a.clone());
        }
    }
    let lower = want.to_lowercase();
    let mut hit: Option<Value> = None;
    for a in list {
        let n = a
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let id = a
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        if !n.contains(&lower) && !id.contains(&lower) {
            continue;
        }
        if hit.is_some() {
            return None;
        }
        hit = Some(a.clone());
    }
    hit
}

// ===================== 带工具的多轮对话 =====================

fn normalize_tool_calls(calls: &mut Vec<Value>) {
    for tc in calls.iter_mut() {
        if let Some(obj) = tc.as_object_mut() {
            if !obj.contains_key("type") {
                obj.insert("type".to_string(), json!("function"));
            }
            if obj
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                obj.insert("id".to_string(), json!(new_id("call_")));
            }
        }
    }
}

fn chat_with_tools(
    cfg: &AiCfg,
    model: &str,
    messages: &[Value],
    ctx: &ToolCtx,
) -> Result<(String, String, bool), String> {
    let tools = tool_definitions();
    let mut work: Vec<Value> = messages.to_vec();
    let mut reasoning_all = String::new();

    for round in 0..TOOL_MAX_ROUNDS {
        if ctx.cancelled() {
            return Ok((String::new(), reasoning_all, true));
        }
        let last = round + 1 == TOOL_MAX_ROUNDS;
        let round_tools: Option<&[Value]> = if last { None } else { Some(&tools) };
        if last {
            // 最后一轮禁用工具：明确告知模型直接收尾，避免把工具调用 JSON 当正文输出
            work.push(json!({
                "role": "system",
                "content": "工具调用轮数已达上限，本轮不能再调用工具。请直接用文字输出最终结果；若尚未完成，请说明已完成部分、剩余事项和最后一条错误信息。"
            }));
        }
        let resp = openai_chat(
            cfg,
            model,
            &work,
            round_tools,
            if last { "" } else { "auto" },
            &ctx.emitter,
        )?;
        let round_reasoning = resp.reasoning.trim().to_string();
        if !round_reasoning.is_empty() {
            if !reasoning_all.is_empty() && !reasoning_all.ends_with("\n\n") {
                reasoning_all.push_str("\n\n");
            }
            reasoning_all.push_str(&round_reasoning);
        }
        if ctx.cancelled() {
            return Ok((resp.content, reasoning_all, true));
        }
        let mut calls = resp.tool_calls.clone();
        normalize_tool_calls(&mut calls);
        if calls.is_empty() {
            // 末轮正文：一次性推给前端增量渲染（上游正文不逐字转发，避免多轮串写）
            let mut content = resp.content;
            if resp.finish_reason == "length" {
                if !content.trim().is_empty() {
                    content.push_str("\n\n");
                }
                content.push_str("（输出达到长度上限被截断，回复「继续」可按上文接着处理）");
            }
            ctx.emitter.content(&content);
            return Ok((content, reasoning_all, false));
        }
        // 调工具前的说明并入思考区，最终回答只保留末轮正文
        if !resp.content.trim().is_empty() {
            let block = format!("{}\n\n", resp.content.trim());
            reasoning_all.push_str(&block);
            ctx.emitter.reasoning(&block);
        }
        work.push(json!({
            "role": "assistant",
            "content": resp.content,
            "tool_calls": calls,
        }));
        for call in &calls {
            if ctx.cancelled() {
                return Ok((String::new(), reasoning_all, true));
            }
            let fname = call
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let args = call
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(|n| n.as_str())
                .unwrap_or("{}")
                .to_string();
            let id = call
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let (result, brief) = exec_tool(&fname, &args, ctx);
            let line = format!("▸ 调用工具 {}\n  {}\n\n", fname, brief);
            reasoning_all.push_str(&line);
            ctx.emitter.reasoning(&line);
            work.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "name": fname,
                "content": result,
            }));
            if ctx.cancelled() {
                return Ok((String::new(), reasoning_all, true));
            }
        }
    }
    Ok((
        format!(
            "已达到工具调用轮数上限（{} 轮），请回复「继续」让我接着处理。",
            TOOL_MAX_ROUNDS
        ),
        reasoning_all,
        false,
    ))
}

// ===================== 内联补全 =====================

fn tail_lines(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let lines: Vec<&str> = s.split('\n').collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

fn head_lines(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let lines: Vec<&str> = s.split('\n').collect();
    lines[..lines.len().min(n)].join("\n")
}

fn build_complete_prompt(path: &str, prefix: &str, suffix: &str) -> String {
    let prefix = tail_lines(prefix, 120);
    let suffix = head_lines(suffix, 30);
    if prefix.trim().is_empty() && suffix.trim().is_empty() {
        return String::new();
    }
    let name = {
        let p = path.trim().replace('\\', "/");
        if p.is_empty() {
            "词库文件".to_string()
        } else {
            p
        }
    };
    let mut sb = String::new();
    sb.push_str(&format!("词库文件：{}\n\n", name));
    if !prefix.is_empty() {
        sb.push_str(&format!("光标之前的代码：\n```\n{}\n```\n\n", prefix));
    }
    if !suffix.is_empty() {
        sb.push_str(&format!("光标之后的代码：\n```\n{}\n```\n\n", suffix));
    }
    sb.push_str("请只输出应插入到【光标处】的代码。");
    sb
}

fn clean_complete(s: &str) -> String {
    let mut t = s.trim().to_string();
    if t.is_empty() {
        return t;
    }
    if t.starts_with("```") {
        if let Some(i) = t.find('\n') {
            t = t[i + 1..].to_string();
        } else {
            t = String::new();
        }
        t = t.trim().trim_end_matches("```").trim().to_string();
    }
    for marker in ["<|光标|>", "【光标处】", "[光标]"] {
        if let Some(i) = t.rfind(marker) {
            t = t[i + marker.len()..].trim().to_string();
        }
    }
    t
}

// ===================== 会话相关功能 =====================

fn summarize_memory(
    cfg: &AiCfg,
    model: &str,
    memory: &str,
    old: &[Value],
) -> Result<String, String> {
    let mut sb = String::new();
    if !memory.trim().is_empty() {
        sb.push_str("已有的任务记忆（请在此基础上补充更新，不要丢失关键信息）：\n");
        sb.push_str(memory.trim());
        sb.push_str("\n\n");
    }
    sb.push_str("需要归纳的新增对话记录：\n");
    for m in old {
        let role = if m.get("role").and_then(|v| v.as_str()) == Some("assistant") {
            "AI"
        } else {
            "用户"
        };
        let content = m
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if content.is_empty() {
            continue;
        }
        sb.push_str(&format!("{}：{}\n", role, clip_runes(content, 2000)));
    }
    let system = "你是对话记忆压缩助手。请把用户提供的对话记录归纳为简洁、结构化的「任务记忆」，供后续对话持续参考。\
要求：1. 只输出记忆正文，不要任何前言、解释或 Markdown 代码围栏；2. 保留关键结论、已确定的方案、待办事项、涉及的文件与函数名、用户偏好与约束；\
3. 合并重复信息，删除寒暄与无关内容；4. 使用中文，条目式呈现，控制在 800 字以内。";
    let msgs = vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": sb }),
    ];
    let resp = openai_chat(cfg, model, &msgs, None, "", &Emitter::none())?;
    Ok(resp.content.trim().to_string())
}

fn compress_session(id: &str, cfg: &AiCfg) -> Result<(bool, String, i64, i64), String> {
    let (total, prev, memory, model, old) = {
        let mut store = SESSIONS.lock().unwrap();
        ensure_sessions_loaded(&mut store);
        let Some(sess) = store.map.get(id) else {
            return Ok((false, String::new(), 0, 0));
        };
        let msgs = sess
            .get("messages")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let total = msgs.len();
        let prev = sess
            .get("compacted_up_to")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .clamp(0, total as i64);
        let memory = sess
            .get("memory")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let model = sess
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let cut = total as i64 - SESSION_KEEP_MESSAGES as i64;
        if cut <= prev {
            return Ok((false, memory, prev, total as i64));
        }
        let old: Vec<Value> = msgs[prev as usize..cut as usize].to_vec();
        (total, prev, memory, model, old)
    };

    check_ready(cfg, false)?;
    let summary = summarize_memory(cfg, &model, &memory, &old)?;
    if summary.is_empty() {
        return Ok((false, memory, prev, total as i64));
    }
    let mut store = SESSIONS.lock().unwrap();
    ensure_sessions_loaded(&mut store);
    let Some(sess) = store.map.get_mut(id) else {
        return Ok((false, memory, prev, total as i64));
    };
    let now_total = sess
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as i64)
        .unwrap_or(0);
    let now_prev = sess
        .get("compacted_up_to")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if now_total != total as i64 || now_prev != prev {
        return Ok((false, memory, prev, total as i64));
    }
    let cut = total as i64 - SESSION_KEEP_MESSAGES as i64;
    let clipped = clip_runes(&summary, SESSION_MEMORY_MAX_RUNES);
    sess["memory"] = json!(clipped);
    sess["compacted_up_to"] = json!(cut);
    sess["updated_at"] = json!(now_secs());
    let mem_out = clipped;
    save_sessions(&store);
    Ok((true, mem_out, cut, total as i64))
}

// ===================== 图片 =====================

fn image_ext(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(".png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(".jpg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(".gif")
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some(".webp")
    } else if data.starts_with(b"BM") {
        Some(".bmp")
    } else {
        None
    }
}

fn session_image_subdir(session_id: &str) -> String {
    let mut b = String::new();
    for c in session_id.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            b.push(c);
            if b.len() >= 64 {
                break;
            }
        }
    }
    if b.is_empty() {
        "common".to_string()
    } else {
        b
    }
}

// ===================== 会话 API 处理 =====================

fn handle_session(req: &nebula_engine::ApiRequest) -> nebula_engine::ApiResponse {
    match req.type_name.as_str() {
        "ai_chat" => ai_chat(req),

        "list_ai_sessions" => {
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let list: Vec<Value> = sessions_sorted_list(&store)
                .iter()
                .map(session_meta)
                .collect();
            ok(json!({ "list": list }))
        }

        "get_ai_session" => {
            let id = s(req, "id");
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let Some(sess) = store.map.get(&id).cloned() else {
                return err("任务不存在");
            };
            let model = sess
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            ok(json!({
                "session": sess,
                "usage": session_usage(store.map.get(&id).unwrap(), &model),
            }))
        }

        "create_ai_session" => {
            let now = now_secs();
            let model = {
                let m = s(req, "model");
                if m.trim().is_empty() {
                    default_session_model()
                } else {
                    m
                }
            };
            let mut sess = json!({
                "id": new_id("ai"),
                "title": session_title(&s(req, "title"), ""),
                "dic_path": s(req, "dic_path").trim().to_string(),
                "system": s(req, "system").trim().to_string(),
                "model": model,
                "context_mode": "auto",
                "permission_mode": DEFAULT_AI_PERMISSION_MODE,
                "auto_continue": true,
                "auto_continue_max": DEFAULT_AI_AUTO_CONTINUE_MAX,
                "reasoning_mode": "inherit",
                "messages": [],
                "created_at": now,
                "updated_at": now,
            });
            let agent_id = s(req, "agent_id").trim().to_string();
            let agent = agent_by_id(&agent_id);
            let resolved = agent
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            sess["agent_id"] = json!(resolved.clone());
            if resolved.eq_ignore_ascii_case(&agent_id) {
                apply_agent_preset(&mut sess, &agent);
            }
            normalize_session(&mut sess);
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let id = sess
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            store.map.insert(id, sess.clone());
            save_sessions(&store);
            ok(json!({ "session": sess }))
        }

        "save_ai_session" => {
            let id = s(req, "id");
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let Some(sess) = store.map.get_mut(&id) else {
                return err("任务不存在");
            };
            let d = &req.data;
            if let Some(v) = opt_str(d, "title") {
                sess["title"] = json!(session_title(&v, ""));
            }
            if let Some(v) = opt_str(d, "dic_path") {
                sess["dic_path"] = json!(v.trim().to_string());
            }
            if let Some(v) = opt_str(d, "system") {
                sess["system"] = json!(v.trim().to_string());
            }
            if let Some(v) = opt_str(d, "model") {
                let m = if v.trim().is_empty() {
                    default_session_model()
                } else {
                    v.trim().to_string()
                };
                sess["model"] = json!(m);
            }
            if let Some(v) = opt_str(d, "context_mode") {
                sess["context_mode"] = json!(normalize_context_mode(&v));
            }
            if let Some(v) = opt_str(d, "memory") {
                sess["memory"] = json!(clip_runes(v.trim(), SESSION_MEMORY_MAX_RUNES));
            }
            if let Some(v) = opt_str(d, "permission_mode") {
                sess["permission_mode"] = json!(normalize_permission_mode(&v));
            }
            if let Some(v) = d.get("auto_continue").and_then(|x| x.as_bool()) {
                sess["auto_continue"] = json!(v);
            }
            if let Some(v) = d.get("auto_continue_max").and_then(|x| x.as_i64()) {
                sess["auto_continue_max"] = json!(v.max(0));
            }
            if let Some(v) = opt_str(d, "reasoning_mode") {
                sess["reasoning_mode"] = json!(normalize_reasoning_mode(&v));
            }
            if let Some(v) = opt_str(d, "reasoning_effort") {
                sess["reasoning_effort"] = json!(v);
            }
            if let Some(v) = opt_str(d, "reasoning_model") {
                sess["reasoning_model"] = json!(v.trim().to_string());
            }
            sess["updated_at"] = json!(now_secs());
            save_sessions(&store);
            ok(json!({}))
        }

        "delete_ai_session" => {
            let id = s(req, "id");
            {
                let mut store = SESSIONS.lock().unwrap();
                ensure_sessions_loaded(&mut store);
                store.map.remove(&id);
                save_sessions(&store);
            }
            remove_session_changes(&id);
            let _ = std::fs::remove_dir_all(images_dir().join(session_image_subdir(&id)));
            ok(json!({}))
        }

        "clear_ai_session" => {
            let id = s(req, "id");
            {
                let mut store = SESSIONS.lock().unwrap();
                ensure_sessions_loaded(&mut store);
                if let Some(sess) = store.map.get_mut(&id) {
                    sess["messages"] = json!([]);
                    sess["memory"] = json!("");
                    sess["compacted_up_to"] = json!(0);
                    sess["updated_at"] = json!(now_secs());
                    save_sessions(&store);
                }
            }
            let _ = std::fs::remove_dir_all(images_dir().join(session_image_subdir(&id)));
            ok(json!({}))
        }

        "truncate_ai_messages" => {
            let id = s(req, "id");
            let keep = i(req, "keep").max(0) as usize;
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let Some(sess) = store.map.get_mut(&id) else {
                return err("任务不存在");
            };
            let msgs = sess
                .get("messages")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if keep < msgs.len() {
                sess["messages"] = json!(msgs[..keep].to_vec());
                let compacted = sess
                    .get("compacted_up_to")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if compacted > keep as i64 {
                    sess["compacted_up_to"] = json!(0);
                }
            }
            sess["updated_at"] = json!(now_secs());
            save_sessions(&store);
            ok(json!({}))
        }

        "compress_ai_session" => {
            let id = s(req, "id");
            let cfg = cfg_from_request(req);
            match compress_session(&id, &cfg) {
                Ok((compressed, memory, up_to, count)) => ok(json!({
                    "compressed": compressed,
                    "memory": memory,
                    "compacted_up_to": up_to,
                    "message_count": count,
                })),
                Err(e) => err(e),
            }
        }

        "export_ai_sessions" => {
            let store = SESSIONS.lock().unwrap();
            let mut store = store;
            ensure_sessions_loaded(&mut store);
            let data = json!({ "version": 1, "sessions": sessions_sorted_list(&store) });
            let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string());
            ok(json!({ "data": text }))
        }

        "import_ai_sessions" => {
            let raw = s(req, "data");
            if raw.trim().is_empty() {
                return err("导入内容为空");
            }
            let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let list: Vec<Value> =
                if let Some(l) = parsed.get("sessions").and_then(|x| x.as_array()) {
                    l.clone()
                } else if let Some(l) = parsed.as_array() {
                    l.clone()
                } else {
                    return err("导入内容不是有效的任务数据");
                };
            if list.is_empty() {
                return err("导入内容中没有任务");
            }
            let now = now_secs();
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let mut count = 0;
            for item in list {
                let mut sess = item;
                sess["id"] = json!(new_id("ai"));
                normalize_session(&mut sess);
                if sess.get("created_at").and_then(|v| v.as_i64()).unwrap_or(0) == 0 {
                    sess["created_at"] = json!(now);
                }
                if sess.get("updated_at").and_then(|v| v.as_i64()).unwrap_or(0) == 0 {
                    sess["updated_at"] = sess.get("created_at").cloned().unwrap_or(json!(now));
                }
                let id = sess
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                store.map.insert(id, sess);
                count += 1;
            }
            save_sessions(&store);
            ok(json!({ "count": count }))
        }

        "cancel_ai_chat" => {
            // 只置终止标记：上游 HTTP 调用无法强杀，当前轮返回后按已产出内容收尾
            let stream_id = s(req, "stream_id");
            let session_id = s(req, "session_id");
            let hit = cancel_streams(&stream_id, &session_id);
            ok(json!({ "cancelled": hit > 0, "count": hit }))
        }

        "list_ai_file_changes" => {
            let session_id = s(req, "session_id").trim().to_string();
            ok(json!({ "list": change_list(&session_id) }))
        }

        "revert_ai_file_changes" => {
            let session_id = s(req, "session_id").trim().to_string();
            if session_id.is_empty() {
                return err("缺少任务标识");
            }
            let path = s(req, "path").trim().to_string();
            if !path.is_empty() {
                match change_revert(&session_id, &path) {
                    Ok(_) => ok(json!({ "reverted": [path] })),
                    Err(e) => err(e),
                }
            } else {
                let list = change_list(&session_id);
                let mut done = 0;
                let mut fails: Vec<String> = Vec::new();
                for c in list {
                    let p = c
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    match change_revert(&session_id, &p) {
                        Ok(_) => done += 1,
                        Err(e) => fails.push(format!("{}：{}", p, e)),
                    }
                }
                ok(json!({ "reverted_count": done, "fails": fails }))
            }
        }

        "confirm_ai_file_changes" => {
            let session_id = s(req, "session_id").trim().to_string();
            if session_id.is_empty() {
                return err("缺少任务标识");
            }
            let path = s(req, "path").trim().to_string();
            let confirmed = change_confirm(&session_id, &path);
            if !path.is_empty() && confirmed == 0 {
                return err("该文件没有待确认的改动");
            }
            ok(json!({ "confirmed_count": confirmed }))
        }

        "list_ai_approvals" => {
            let session_id = s(req, "session_id");
            ok(json!({ "list": approval_list(&session_id) }))
        }

        "ai_upload_image" => {
            let session_id = s(req, "session_id");
            let mut raw = s(req, "data").trim().to_string();
            if raw.starts_with("data:") {
                if let Some(i) = raw.find(',') {
                    raw = raw[i + 1..].to_string();
                }
            }
            let Ok(data) = base64::engine::general_purpose::STANDARD.decode(raw.as_bytes()) else {
                return err("图片数据解析失败");
            };
            if data.is_empty() {
                return err("图片数据解析失败");
            }
            let Some(ext) = image_ext(&data) else {
                return err("仅支持图片文件");
            };
            if data.len() > IMAGE_MAX_BYTES {
                return err(format!("单张图片不能超过 {}MB", IMAGE_MAX_BYTES >> 20));
            }
            let sub = session_image_subdir(&session_id);
            let name = format!(
                "img{}_{}{}",
                now_millis(),
                &uuid::Uuid::new_v4().simple().to_string()[..8],
                ext
            );
            let full = images_dir().join(&sub).join(&name);
            write_text_file(&full, "");
            if let Some(parent) = full.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&full, &data).is_err() {
                return err("图片保存失败");
            }
            ok(json!({ "path": full.to_string_lossy().replace('\\', "/") }))
        }

        "get_ai_memory" => {
            let mut store = MEMORY.lock().unwrap();
            ensure_memory_loaded(&mut store);
            ok(json!({ "content": store.content, "updated_at": store.updated_at }))
        }

        "save_ai_memory" => {
            let content = clip_runes(s(req, "content").trim(), 20000);
            let at = now_secs();
            let mut store = MEMORY.lock().unwrap();
            ensure_memory_loaded(&mut store);
            store.content = content.clone();
            store.updated_at = at;
            write_json_file(
                &memory_file(),
                &json!({ "version": 1, "content": content, "updated_at": at }),
            );
            ok(json!({ "updated_at": at }))
        }

        "get_ai_task_layout" => {
            let mut store = LAYOUT.lock().unwrap();
            ensure_layout_loaded(&mut store);
            ok(json!({ "layout": store.data.clone() }))
        }

        "save_ai_task_layout" => {
            let layout = req.data.get("layout").cloned();
            let normalized = normalize_layout(layout.as_ref());
            let mut store = LAYOUT.lock().unwrap();
            ensure_layout_loaded(&mut store);
            store.data = normalized.clone();
            write_json_file(&layout_file(), &normalized);
            ok(json!({}))
        }

        _ => err("invalid type"),
    }
}

// ===================== ai_chat / ai_complete =====================

fn ai_chat(req: &nebula_engine::ApiRequest) -> nebula_engine::ApiResponse {
    let cfg = cfg_from_request(req);
    if let Err(e) = check_ready(&cfg, false) {
        return err(e);
    }

    let session_id = s(req, "session_id").trim().to_string();
    if session_id.is_empty() {
        // 无状态单轮对话（兼容连接测试等调用）
        let messages = arr(req, "messages");
        if messages.is_empty() {
            return err("消息不能为空");
        }
        let mut system = s(req, "system").trim().to_string();
        if system.is_empty() {
            system = AI_DIC_SYSTEM_PROMPT.to_string();
        }
        let mut msgs: Vec<Value> = vec![json!({ "role": "system", "content": system })];
        msgs.extend(messages);
        let model = s(req, "model");
        return match openai_chat(&cfg, &model, &msgs, None, "", &Emitter::none()) {
            Ok(r) => ok(json!({ "content": r.content })),
            Err(e) => err(e),
        };
    }

    let message = s(req, "message");
    let images = arr(req, "images");
    let title = s(req, "title");
    let dic_path = s(req, "dic_path");
    let sys_override = s(req, "system");
    let model_override = s(req, "model");
    let stream_id = s(req, "stream_id").trim().to_string();

    let (history, base_system, sess_model, memory, permission) = {
        let mut store = SESSIONS.lock().unwrap();
        ensure_sessions_loaded(&mut store);
        let now = now_secs();
        if !store.map.contains_key(&session_id) {
            let mut sess = json!({
                "id": session_id,
                "title": "新任务",
                "model": default_session_model(),
                "context_mode": "auto",
                "permission_mode": DEFAULT_AI_PERMISSION_MODE,
                "auto_continue": true,
                "auto_continue_max": DEFAULT_AI_AUTO_CONTINUE_MAX,
                "reasoning_mode": "inherit",
                "messages": [],
                "created_at": now,
                "updated_at": now,
            });
            normalize_session(&mut sess);
            store.map.insert(session_id.clone(), sess);
        }
        let sess = store.map.get_mut(&session_id).unwrap();
        if !message.trim().is_empty() || !images.is_empty() {
            let msg = json!({
                "role": "user",
                "content": message.trim(),
                "images": images,
                "time": now,
            });
            let msgs = sess
                .get_mut("messages")
                .and_then(|v| v.as_array_mut())
                .unwrap();
            msgs.push(msg);
            let cur_title = sess
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if cur_title.is_empty() || cur_title == "新任务" {
                let first = if message.trim().is_empty() {
                    "图片消息"
                } else {
                    message.trim()
                };
                sess["title"] = json!(session_title(&title, first));
            }
        }
        if !dic_path.trim().is_empty() {
            sess["dic_path"] = json!(dic_path.trim().to_string());
        }
        sess["updated_at"] = json!(now);
        let history = sess
            .get("messages")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let base_system = {
            let s = sess
                .get("system")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !s.is_empty() {
                s
            } else {
                sys_override.trim().to_string()
            }
        };
        let sess_model = {
            let m = sess
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !m.is_empty() {
                m
            } else {
                model_override.trim().to_string()
            }
        };
        let memory = sess
            .get("memory")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let permission = sess
            .get("permission_mode")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_AI_PERMISSION_MODE)
            .to_string();
        // 追加消息后先落盘，保证不丢消息
        save_sessions(&store);
        (history, base_system, sess_model, memory, permission)
    };

    if history.is_empty() {
        return err("消息不能为空");
    }
    if history
        .last()
        .and_then(|m| m.get("role"))
        .and_then(|v| v.as_str())
        != Some("user")
    {
        return err("请先发送一条消息");
    }

    let base_system = if base_system.trim().is_empty() {
        AI_DIC_SYSTEM_PROMPT.to_string()
    } else {
        base_system
    };

    // 组装消息：system + 历史（跳过已折叠部分）
    let compacted = {
        let mut store = SESSIONS.lock().unwrap();
        ensure_sessions_loaded(&mut store);
        store
            .map
            .get(&session_id)
            .and_then(|s| s.get("compacted_up_to"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .max(0) as usize
    };
    let mut system_text = base_system;
    if !memory.trim().is_empty() {
        system_text.push_str("\n\n【任务记忆（较早对话的摘要，供持续参考）】\n");
        system_text.push_str(memory.trim());
    }
    let project_memory = {
        let mut store = MEMORY.lock().unwrap();
        ensure_memory_loaded(&mut store);
        store.content.clone()
    };
    if !project_memory.trim().is_empty() {
        system_text.push_str("\n\n【项目记忆（全局，所有任务共享，供持续参考）】\n");
        system_text.push_str(project_memory.trim());
    }

    let mut msgs: Vec<Value> = vec![json!({ "role": "system", "content": system_text })];
    for m in history.iter().skip(compacted) {
        let role = if m.get("role").and_then(|v| v.as_str()) == Some("assistant") {
            "assistant"
        } else {
            "user"
        };
        msgs.push(json!({
            "role": role,
            "content": m.get("content").and_then(|v| v.as_str()).unwrap_or(""),
        }));
    }

    let emitter = Emitter {
        stream_id: stream_id.clone(),
        session_id: session_id.clone(),
    };
    let cancel = cancel_register(&stream_id, &session_id);
    let ctx = ToolCtx {
        session_id: session_id.clone(),
        emitter: emitter.clone(),
        permission,
        cancel,
    };
    emitter.send("ai_stream_start", json!({}));

    let (mut content, reasoning, terminated) = match chat_with_tools(&cfg, &sess_model, &msgs, &ctx)
    {
        Ok(v) => v,
        Err(e) => {
            emitter.send("ai_stream_error", json!({ "error": e.clone() }));
            cancel_unregister(&stream_id);
            return err(e);
        }
    };
    if terminated {
        content = if content.trim().is_empty() {
            "（已终止生成）".to_string()
        } else {
            format!("{}\n\n（已终止生成）", content.trim_end())
        };
    }

    // 收尾：把 assistant 回复写入会话
    let session_snapshot = {
        let mut store = SESSIONS.lock().unwrap();
        ensure_sessions_loaded(&mut store);
        if let Some(sess) = store.map.get_mut(&session_id) {
            let code = extract_code(&content);
            let msg = json!({
                "role": "assistant",
                "content": content.trim(),
                "reasoning": clip_runes(reasoning.trim(), 8000),
                "code": code,
                "time": now_secs(),
            });
            if let Some(msgs) = sess.get_mut("messages").and_then(|v| v.as_array_mut()) {
                msgs.push(msg);
            }
            sess["updated_at"] = json!(now_secs());
            save_sessions(&store);
            let snapshot = store.map.get(&session_id).cloned();
            snapshot
        } else {
            None
        }
    };
    cancel_unregister(&stream_id);

    let usage = session_snapshot
        .as_ref()
        .map(|s| session_usage(s, &sess_model))
        .unwrap_or(json!(null));

    emitter.send(
        "ai_stream_end",
        json!({
            "content": content,
            "code": extract_code(&content),
            "reasoning": reasoning,
            "terminated": terminated,
        }),
    );

    ok(json!({
        "terminated": terminated,
        "content": content,
        "code": extract_code(&content),
        "reasoning": reasoning,
        "session_id": session_id,
        "session": session_snapshot,
        "usage": usage,
    }))
}

static CODE_RE: Lazy<regex::Regex> =
    Lazy::new(|| regex::Regex::new(r"(?s)```[a-zA-Z0-9_-]*\n(.*?)```").unwrap());

fn extract_code(text: &str) -> String {
    if let Some(c) = CODE_RE.captures(text) {
        if let Some(m) = c.get(1) {
            return m
                .as_str()
                .trim_end_matches(['\n', ' ', '\t', '\r'])
                .to_string();
        }
    }
    String::new()
}

fn handle_complete(req: &nebula_engine::ApiRequest) -> nebula_engine::ApiResponse {
    let cfg = cfg_from_request(req);
    if let Err(e) = check_ready(&cfg, true) {
        return ok(json!({ "status": "disabled", "error": e }));
    }
    let prompt = build_complete_prompt(&s(req, "path"), &s(req, "prefix"), &s(req, "suffix"));
    if prompt.is_empty() {
        return ok(json!({ "content": "" }));
    }
    let msgs = vec![
        json!({ "role": "system", "content": AI_COMPLETE_SYSTEM_PROMPT }),
        json!({ "role": "user", "content": prompt }),
    ];
    match openai_chat(&cfg, "", &msgs, None, "", &Emitter::none()) {
        Ok(r) => ok(json!({ "content": clean_complete(&r.content) })),
        Err(e) => ok(json!({ "status": "error", "error": e })),
    }
}

// ===================== 智能体 / 技能 API 处理 =====================

fn handle_agent(req: &nebula_engine::ApiRequest) -> nebula_engine::ApiResponse {
    match req.type_name.as_str() {
        "list_ai_agents" => {
            let mut store = AGENTS.lock().unwrap();
            ensure_agents_loaded(&mut store);
            let mut list: Vec<Value> = store.map.values().cloned().collect();
            list.sort_by(|a, b| {
                let ta = a.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
                let tb = b.get("updated_at").and_then(|x| x.as_i64()).unwrap_or(0);
                tb.cmp(&ta)
            });
            ok(json!({ "list": list, "default_id": default_agent_id() }))
        }

        "save_ai_agent" => {
            let id = s(req, "id").trim().to_string();
            let now = now_secs();
            let mut store = AGENTS.lock().unwrap();
            ensure_agents_loaded(&mut store);
            let key = if id.is_empty() {
                new_id("ag")
            } else {
                id.clone()
            };
            let entry = store.map.entry(key.clone()).or_insert_with(|| {
                json!({
                    "id": key,
                    "created_at": now,
                })
            });
            entry["name"] = json!(s(req, "name"));
            entry["system"] = json!(s(req, "system"));
            entry["prompt"] = json!(s(req, "prompt"));
            entry["skills"] = json!(arr(req, "skills"));
            entry["model"] = json!(s(req, "model"));
            entry["context_mode"] = json!(s(req, "context_mode"));
            entry["reasoning_mode"] = json!(s(req, "reasoning_mode"));
            entry["reasoning_effort"] = json!(s(req, "reasoning_effort"));
            entry["reasoning_model"] = json!(s(req, "reasoning_model"));
            entry["updated_at"] = json!(now);
            normalize_agent(entry);
            let is_builtin = entry
                .get("builtin")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_builtin {
                entry["prompt_edited"] = json!(true);
            }
            let snap = entry.clone();
            save_agents(&store);
            ok(json!({ "agent": snap }))
        }

        "delete_ai_agent" => {
            let id = s(req, "id").trim().to_string();
            if id.starts_with(BUILTIN_AGENT_ID_PREFIX) {
                return err("内置智能体不可删除");
            }
            let mut store = AGENTS.lock().unwrap();
            ensure_agents_loaded(&mut store);
            store.map.remove(&id);
            save_agents(&store);
            ok(json!({}))
        }

        "set_session_agent" => {
            let id = s(req, "id").trim().to_string();
            let session_id = s(req, "session_id").trim().to_string();
            let dic_path = s(req, "dic_path").trim().to_string();
            let agent = {
                let mut store = AGENTS.lock().unwrap();
                ensure_agents_loaded(&mut store);
                match store.map.get(&id) {
                    Some(a) => a.clone(),
                    None => return err("智能体不存在"),
                }
            };
            let mut store = SESSIONS.lock().unwrap();
            ensure_sessions_loaded(&mut store);
            let Some(sess) = store.map.get_mut(&session_id) else {
                return err("任务不存在");
            };
            sess["agent_id"] = json!(id);
            apply_agent_preset(sess, &agent);
            if !dic_path.is_empty() {
                sess["dic_path"] = json!(dic_path);
            }
            sess["updated_at"] = json!(now_secs());
            let sess_snap = sess.clone();
            save_sessions(&store);
            ok(json!({ "agent": agent, "session": sess_snap }))
        }

        _ => err("invalid type"),
    }
}

fn handle_skill(req: &nebula_engine::ApiRequest) -> nebula_engine::ApiResponse {
    match req.type_name.as_str() {
        "list_ai_skills" => {
            let mut store = SKILLS.lock().unwrap();
            ensure_skills_loaded(&mut store);
            ok(json!({ "list": all_skill_list(&store) }))
        }

        "save_ai_skill" => {
            let id = s(req, "id").trim().to_string();
            let name = s(req, "name");
            if name.trim().is_empty() {
                return err("请填写技能名称");
            }
            if id.starts_with(BUILTIN_SKILL_ID_PREFIX) {
                return err("应用内置技能不可修改");
            }
            if find_skill_by_name(&name).is_some() {
                return err(format!(
                    "「{}」是应用内置技能名称，请换一个名称",
                    name.trim()
                ));
            }
            let now = now_secs();
            let mut store = SKILLS.lock().unwrap();
            ensure_skills_loaded(&mut store);
            let key = if id.is_empty() {
                new_id("sk")
            } else {
                id.clone()
            };
            let entry = store.map.entry(key.clone()).or_insert_with(|| {
                json!({
                    "id": key,
                    "created_at": now,
                })
            });
            entry["name"] = json!(name);
            entry["description"] = json!(s(req, "description"));
            entry["content"] = json!(s(req, "content"));
            entry["updated_at"] = json!(now);
            normalize_skill(entry);
            let snap = entry.clone();
            save_skills(&store);
            ok(json!({ "skill": snap }))
        }

        "delete_ai_skill" => {
            let id = s(req, "id").trim().to_string();
            let mut store = SKILLS.lock().unwrap();
            ensure_skills_loaded(&mut store);
            store.map.remove(&id);
            save_skills(&store);
            ok(json!({}))
        }

        _ => err("invalid type"),
    }
}

// ===================== 注册 =====================

pub fn register(ctx: &PluginContext) {
    // AI 会话与工具
    reg(
        ctx,
        &[
            "ai_chat",
            "list_ai_sessions",
            "get_ai_session",
            "create_ai_session",
            "save_ai_session",
            "delete_ai_session",
            "clear_ai_session",
            "truncate_ai_messages",
            "compress_ai_session",
            "export_ai_sessions",
            "import_ai_sessions",
            "cancel_ai_chat",
            "list_ai_file_changes",
            "revert_ai_file_changes",
            "confirm_ai_file_changes",
            "ai_upload_image",
            "get_ai_memory",
            "save_ai_memory",
            "get_ai_task_layout",
            "save_ai_task_layout",
            // 该 type 未在 init 列表注册，此处补齐以对齐前端调用
            "list_ai_approvals",
        ],
        |req| handle_session(req),
    );
    // AI 智能体
    reg(
        ctx,
        &[
            "list_ai_agents",
            "save_ai_agent",
            "delete_ai_agent",
            "set_session_agent",
        ],
        |req| handle_agent(req),
    );
    // AI 技能
    reg(
        ctx,
        &["list_ai_skills", "save_ai_skill", "delete_ai_skill"],
        |req| handle_skill(req),
    );
    // AI 内联补全
    reg(ctx, &["ai_complete"], |req| handle_complete(req));
}

// 保留未使用的常量引用，避免死代码告警（IMAGE_MAX_PER_MESSAGE / b 将在后续工具审批与多模态接入）
#[allow(dead_code)]
fn _unused_refs(req: &nebula_engine::ApiRequest) -> bool {
    b(req, "grid") && IMAGE_MAX_PER_MESSAGE > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nebula_ai_test_{}_{}",
            std::process::id(),
            now_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn edit_exact_unique() {
        let src = "fn a\n    x = 1\nend\n";
        let (out, n, mode) = apply_text_edit(src, "x = 1", "x = 2", false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(mode, "exact");
        assert_eq!(out, "fn a\n    x = 2\nend\n");
    }

    #[test]
    fn edit_rejects_ambiguous_without_replace_all() {
        let src = "x = 1\nx = 1\n";
        let err = apply_text_edit(src, "x = 1", "x = 2", false).unwrap_err();
        assert!(err.contains("出现 2 次"), "unexpected: {}", err);
    }

    #[test]
    fn edit_replace_all() {
        let src = "x = 1\nx = 1\n";
        let (out, n, _) = apply_text_edit(src, "x = 1", "x = 2", true).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "x = 2\nx = 2\n");
    }

    #[test]
    fn edit_crlf_file_with_lf_old_string() {
        let src = "fn a\r\n    x = 1\r\nend\r\n";
        let (out, n, mode) =
            apply_text_edit(src, "fn a\n    x = 1", "fn a\n    x = 9", false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(mode, "crlf");
        assert_eq!(out, "fn a\r\n    x = 9\r\nend\r\n");
    }

    #[test]
    fn edit_trimmed_unique_keeps_line_break() {
        let src = "fn a\n    x = 1\n    y = 2\nend\n";
        let (out, n, mode) = apply_text_edit(src, "x = 1\ny = 2", "z = 3", false).unwrap();
        assert_eq!(n, 1);
        assert_eq!(mode, "trimmed");
        assert_eq!(out, "fn a\nz = 3\nend\n");
    }

    #[test]
    fn edit_trimmed_ambiguous_rejected() {
        let src = "  a = 1\n    b = 2\n---\n a = 1\n  b = 2\n";
        let err = apply_text_edit(src, "a = 1\nb = 2", "c = 3", false).unwrap_err();
        assert!(err.contains("2 处匹配"), "unexpected: {}", err);
    }

    #[test]
    fn edit_not_found() {
        let err = apply_text_edit("a\nb\n", "not-there\nlines", "x", false).unwrap_err();
        assert!(err.contains("未找到"), "unexpected: {}", err);
    }

    #[test]
    fn edit_empty_old_rejected() {
        assert!(apply_text_edit("a\n", "", "x", false).is_err());
    }

    #[test]
    fn diff_reports_changed_lines() {
        assert_eq!(
            changed_line_numbers("a\nb\nc\n", "a\nb\nc\n"),
            Vec::<usize>::new()
        );
        assert_eq!(changed_line_numbers("a\nb\nc\n", "a\nB\nc\n"), vec![2]);
        assert_eq!(changed_line_numbers("a\nc\n", "a\nb\nc\n"), vec![2]);
        // 中间插入 + 末尾修改，LCS 只标记真正变化的行
        assert_eq!(changed_line_numbers("a\nb\nc", "a\nX\nb\nc\nY"), vec![2, 5]);
    }

    #[test]
    fn diff_large_falls_back_to_coarse() {
        let old = (0..3000)
            .map(|i| format!("line {}", i))
            .collect::<Vec<_>>()
            .join("\n");
        let mut lines: Vec<String> = (0..3000).map(|i| format!("line {}", i)).collect();
        lines[1500] = "changed".to_string();
        let new = lines.join("\n");
        let out = changed_line_numbers(&old, &new);
        assert!(
            out.contains(&1501),
            "coarse diff should cover change: {:?}",
            out
        );
    }

    #[test]
    fn approval_matrix() {
        assert!(!tool_needs_approval("full", "save_dic"));
        assert!(!tool_needs_approval("auto", "save_dic"));
        assert!(!tool_needs_approval("auto", "edit_dic"));
        assert!(tool_needs_approval("auto", "delete_file"));
        assert!(!tool_needs_approval("auto", "read_dic"));
        assert!(!tool_needs_approval("manual", "read_dic"));
        assert!(tool_needs_approval("manual", "save_dic"));
        assert!(tool_needs_approval("manual", "run_dic"));
    }

    #[test]
    fn atomic_write_replaces_existing() {
        let p = temp_file("dic.n");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn tool_definitions_are_unique_and_include_edit() {
        let defs = tool_definitions();
        let mut names: Vec<String> = defs
            .iter()
            .map(|d| {
                d.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        names.sort();
        let mut uniq = names.clone();
        uniq.dedup();
        assert_eq!(names, uniq, "工具名重复");
        assert!(names.iter().any(|n| n == "edit_dic"));
        assert!(names.iter().any(|n| n == "save_dic"));
    }

    #[test]
    fn non_stream_response_is_parsed() {
        let body = r#"{
            "choices": [{
                "message": {
                    "content": "hello",
                    "reasoning_content": "think",
                    "tool_calls": [
                        {"id": "c1", "type": "function", "function": {"name": "read_dic", "arguments": "{\"path\":\"a.n\"}"}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        }"#;
        let r = parse_chat_json(body, &Emitter::none()).unwrap();
        assert_eq!(r.content, "hello");
        assert_eq!(r.reasoning, "think");
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!(r.tool_calls.len(), 1);
    }

    #[test]
    fn sse_tool_call_deltas_merge() {
        let mut calls: Vec<Value> = Vec::new();
        merge_tool_delta(
            &mut calls,
            &json!({"index": 0, "id": "call_1", "function": {"name": "edit_dic", "arguments": "{\"path\":"}}),
        );
        merge_tool_delta(
            &mut calls,
            &json!({"index": 0, "function": {"arguments": "\"a.n\"}"}}),
        );
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["id"], json!("call_1"));
        assert_eq!(calls[0]["function"]["name"], json!("edit_dic"));
        assert_eq!(
            calls[0]["function"]["arguments"],
            json!("{\"path\":\"a.n\"}")
        );
    }

    #[test]
    fn write_file_rejects_dic_paths() {
        let ctx = ToolCtx {
            session_id: String::new(),
            emitter: Emitter::none(),
            permission: "full".to_string(),
            cancel: None,
        };
        let (res, brief) = tool_write_file(r#"{"path":"x.n","content":"a"}"#, &ctx);
        assert!(res.contains("save_dic"), "unexpected: {}", res);
        assert!(brief.contains("save_dic"));
        let (res2, _) = tool_write_file(r#"{"path":"x.wn","content":"a"}"#, &ctx);
        assert!(res2.contains("save_dic"));
    }

    #[test]
    fn sse_stream_parses_reasoning_content_and_tools() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"想\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"你\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_dic\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.n\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]\n",
        );
        let mut parts = sse.splitn(2, '\n');
        let first = format!("{}\n", parts.next().unwrap());
        let rest = parts.next().unwrap().as_bytes().to_vec();
        let reader = BufReader::new(
            Box::new(std::io::Cursor::new(rest)) as Box<dyn Read + Send + Sync + 'static>
        );
        let r = parse_sse_chat(reader, first, &Emitter::none()).unwrap();
        assert_eq!(r.reasoning, "想");
        assert_eq!(r.content, "你");
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0]["function"]["name"], json!("read_dic"));
        assert_eq!(
            r.tool_calls[0]["function"]["arguments"],
            json!("{\"path\":\"a.n\"}")
        );
    }
}
