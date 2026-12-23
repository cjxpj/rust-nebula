//! 词库调试执行：`$调试执行`。
//!
//! 面板「调试运行」要的是「编译 → 按触发词执行 → 收集输出 / 分段 / 警告」一整套，
//! 其中超时控制、输出分段、网页词库渲染都在引擎内部；词库侧只协议，所以把整套能力
//! 收敛成一个原语，返回前端调试面板直接可用的 JSON。

use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value as Json};

use crate::base::error::EngineError;
use crate::builtins::reg;
use crate::runtime::core::value::Value;

/// 文档示例沙箱：函数名包含这些片段的调用一律拦截。
const DOC_DENY_STEMS: &[&str] = &[
    "文件",
    "目录",
    "路径",
    "网络",
    "访问",
    "请求",
    "下载",
    "上传",
    "邮件",
    "数据库",
    "mongodb",
    "MongoDB",
    "redis",
    "Redis",
    "SQL",
    "终端",
    "Shell",
    "进程",
    "线程",
    "服务器",
    "WS",
    "WebSocket",
    "定时",
    "任务",
    "插件",
    "扩展",
    "注入",
    "执行",
    "设备",
    "通知",
    "剪贴板",
    "浏览器",
    "截图",
    "音频",
    "视频",
    "短信",
    "电话",
    "重启",
    "关机",
    "注册表",
    "FTP",
    "SFTP",
    "SSH",
    "压缩",
    "解压",
    "发送",
    "接收",
    "监听",
    "连接",
    "端口",
    "环境变量",
];

/// 文档示例沙箱：这些函数名本身视为有副作用。
const DOC_DENY_NAMES: &[&str] = &["读", "写", "重命名", "复制粘贴", "全局变量"];

pub fn register() {
    // 参数：路径 触发词 超时秒 文档沙箱 内联模式 内联源码 变量JSON。
    // 返回调试结果 JSON 文本；致命错误用 Err（调用方转成 status=error）。
    reg("调试执行", 7, false, |d| {
        let path = d.inputs.string(1).trim().to_string();
        let trigger = d.inputs.string(2);
        let timeout_secs = match d.inputs.string(3).trim() {
            "" => 0,
            s => s
                .parse::<i64>()
                .map_err(|_| EngineError::new(format!("参数错误：超时秒需要整数，实际 {}", s)))?,
        };
        let sandbox = d.inputs.bool(4);
        let inline_mode = d.inputs.bool(5);
        let inline = d.inputs.string(6);
        // 变量表允许直接传结构（Map / List），统一转成 JSON 文本再解析。
        let vars_json = crate::runtime::core::value::convert::any_to_string(&d.inputs.get_cloned(7));

        let mut timeout_ms = if timeout_secs > 0 {
            (timeout_secs as u64) * 1000
        } else {
            0
        };
        // 文档示例必须短超时，避免示例里误写死循环把面板拖住。
        if sandbox && (timeout_ms == 0 || timeout_ms > 5000) {
            timeout_ms = 5000;
        }

        // 网页词库：按页面渲染，不走触发词；内联模式直接渲染内存文本。
        // 下面的路径只是源码身份（相对导入 / 断点）用的虚拟路径，不会读写这个文件。
        if path.to_lowercase().ends_with(".wn") {
            let body = if inline_mode {
                let rel = if path.is_empty() {
                    "private/doc_example.wn"
                } else {
                    path.as_str()
                };
                web_debug_text(rel, &inline, timeout_ms).map_err(EngineError::new)?
            } else {
                let full = resolve_rel(&path).map_err(EngineError::new)?;
                web_debug(&path, &full.to_string_lossy(), timeout_ms).map_err(EngineError::new)?
            };
            return Ok(Value::Str(body.to_string()));
        }

        // 空路径只允许出现在内联模式：此时它只是虚拟源码身份，不读磁盘。
        // 非内联模式必须给出真实路径，避免空路径悄悄落到默认文件上被执行。
        if path.is_empty() && !inline_mode {
            return Err(EngineError::new("词库路径不能为空"));
        }
        let rel = if path.is_empty() {
            "private/doc_example.n"
        } else {
            path.as_str()
        };
        let full = resolve_rel(rel).map_err(EngineError::new)?;
        let full_str = full.to_string_lossy().to_string();
        let content = if inline_mode {
            inline
        } else {
            std::fs::read_to_string(&full)
                .map_err(|e| EngineError::new(format!("词库加载失败: {e}")))?
        };

        if sandbox {
            let blocked = doc_sandbox_blocked(&content);
            if !blocked.is_empty() {
                return Ok(Value::Str(
                    json!({
                        "output": "",
                        "timedOut": false,
                        "segments": [],
                        "compileError": format!(
                            "文档示例沙箱模式已拦截可能产生副作用的调用：{}（仅允许纯计算类函数）",
                            blocked.join("、")
                        ),
                        "hit": true,
                        "vars": [],
                    })
                    .to_string(),
                ));
            }
        }

        let dic = if inline_mode {
            crate::NebulaDic::from_text(&full_str, &content)
        } else {
            crate::NebulaDic::from_file(&full_str)
                .map_err(|e| EngineError::new(format!("词库加载失败: {e}")))?
        };

        if dic.data.warnings.iter().any(|w| w.level == "error") {
            return Ok(Value::Str(
                json!({
                    "output": "",
                    "timedOut": false,
                    "segments": [],
                    "warnings": warnings_json(&dic.data.warnings),
                    "compileError": compile_error_text(&dic.data.warnings, &full_str),
                    "vars": [],
                })
                .to_string(),
            ));
        }

        // 运行前注入变量（调试面板的「全局变量」）。
        if !vars_json.trim().is_empty() {
            if let Ok(Json::Object(m)) = serde_json::from_str::<Json>(&vars_json) {
                for (k, v) in m {
                    let text = match v {
                        Json::String(s) => s,
                        other => other.to_string(),
                    };
                    dic.val.root().set(&k, Value::Str(text));
                }
            }
        }

        let _ = crate::net::http::take_response_headers();
        let arc = Arc::new(dic);
        let outcome = crate::runtime::dict::runner::dic_run_snapshot_timeout_dic(&arc, &trigger, timeout_ms);
        let resp_headers: Vec<Json> = crate::net::http::take_response_headers()
            .into_iter()
            .map(|(k, v)| json!({ "key": k, "value": v }))
            .collect();

        let mut output = outcome.output;
        let mut fell_back = outcome.fell_back;
        // 纯文本文件（例如整份文件只写一行 `ok`）：解析器会把它当作「触发词 ok + 空正文」，
        // 默认触发词 main 什么都跑不到。这类文件按正文执行一次，让顶层文本照常产生输出。
        if output.is_empty()
            && fell_back
            && !content.trim().is_empty()
            && plain_text_dic(&arc, &full_str)
        {
            output = run_plain_text(&full_str, &content, timeout_ms);
            if !output.is_empty() {
                fell_back = false;
            }
        }
        let segments = crate::runtime::render::output_segments::parse(&output);
        // 与暂停现场同名的三组作用域（函数名 / 文件作用域 / 库作用域），供面板左侧变量列表展示。
        let var_scopes = crate::toolkit::debug::vars::scopes_from_maps(
            &outcome.func,
            &outcome.p,
            &outcome.globals,
            &outcome.lib,
        );
        let mut resp = json!({
            "output": output,
            "timedOut": outcome.timed_out,
            "segments": segments,
            "respStatus": "200",
            "respHeaders": resp_headers,
            "hit": !fell_back,
            "vars": scopes_json(&var_scopes),
        });

        let mut warnings = warnings_json(&arc.data.warnings);
        if fell_back && !sandbox && !inline_mode {
            if let Some(arr) = warnings.as_array_mut() {
                arr.push(json!({
                    "line": 0,
                    "file": "",
                    "text": crate::toolkit::debug::dic::trigger_miss_warning(&trigger),
                    "level": "warning",
                }));
            }
        }
        if warnings.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            resp["warnings"] = warnings;
        }
        if let Some(n) = error_line(&resp["output"].as_str().unwrap_or("")) {
            resp["errorLine"] = json!(n);
        }
        Ok(Value::Str(resp.to_string()))
    });

    // 词库回归测试：发现并运行 [测试] 词条，返回逐条结果。参数：路径 过滤词 超时秒。
    // 与 `调试执行` 共用路径校验（拒绝对路径 / .. / 非 .n）；测试词条用 with_tests 编译，
    // 否则发布编译会剥离 [测试]。逐条独立执行，一条失败不影响下一条。
    reg("测试词库", 3, false, |d| {
        let path = d.inputs.string(1).trim().to_string();
        let filter = d.inputs.string(2).trim().to_string();
        let timeout_secs = match d.inputs.string(3).trim() {
            "" => 30,
            s => s
                .parse::<u64>()
                .map_err(|_| {
                    EngineError::new(format!("参数错误：超时秒需要非负整数，实际 {}", s))
                })?,
        };
        let full = resolve_rel(&path).map_err(EngineError::new)?;
        // 加载仍用原始相对路径：[测试] 词条的 source_path 与相对引入都按它解析，
        // 传绝对路径会让 dic_funcs 的归属判定走到另一分支，发现不到测试词条。
        // 但相对路径是按进程 cwd 读的，必须确认它与刚才校验过的 app_dir 路径是同一个文件，
        // 否则 cwd 下的同名 .n 会成为绕过边界校验的入口。
        ensure_same_file(&path, &full)?;
        let full_str = path.clone();
        // with_tests 会禁用编译缓存，所以整个词库只编译一次，各条测试复用同一份只读产物；
        // 每条测试的作用域由 `dic_run_test` 内部新建，互不影响。
        let dic = Arc::new(
            crate::NebulaDic::from_file_with_tests(&full_str)
                .map_err(|e| EngineError::new(format!("词库加载失败: {e}")))?,
        );
        if dic.data.warnings.iter().any(|w| w.level == "error") {
            return Ok(Value::Str(
                json!({
                    "tests": [], "total": 0, "passed": 0, "failed": 0,
                    "compileError": compile_error_text(&dic.data.warnings, &full_str),
                })
                .to_string(),
            ));
        }
        // `*` 表示全部：词库里空字符串实参 `""` 会让整行原样输出，不能让调用方传空。
        let all = filter.is_empty() || filter == "*";
        let names: Vec<String> = crate::runtime::dict::runner::dic_list_tests(&dic)
            .into_iter()
            .filter(|n| all || n.contains(&filter))
            .collect();
        let timeout = Duration::from_secs(timeout_secs.max(1).min(3600));
        let mut results = Vec::new();
        for name in &names {
            // 每条测试单独线程 + 超时：死循环测试不能拖死 AI 整个工具循环。
            let dic = dic.clone();
            let n = name.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::runtime::dict::runner::dic_run_test(&dic, &n));
            });
            let outcome = rx.recv_timeout(timeout).ok().flatten();
            results.push(match outcome {
                Some(o) => json!({
                    "name": o.name,
                    "passed": o.passed,
                    "error": o.error,
                    "output": o.output,
                    "duration_ms": o.duration_ms,
                    "timedOut": false,
                }),
                None => json!({
                    "name": name,
                    "passed": false,
                    "error": format!("测试超时（{} 秒）", timeout.as_secs()),
                    "output": "",
                    "duration_ms": 0,
                    "timedOut": true,
                }),
            });
        }
        let failed = results
            .iter()
            .filter(|r| !r["passed"].as_bool().unwrap_or(false))
            .count();
        Ok(Value::Str(
            json!({
                "tests": results,
                "total": results.len(),
                "passed": results.len() - failed,
                "failed": failed,
                "compileError": "",
            })
            .to_string(),
        ))
    });

    // 词库规则检查：复用 CLI lint 的同一套规则（T1-xxx / T2-xxx / T3-xxx）。
    // 参数：路径 内联源码（可空） strict（true 时追加静默失效检查）；内联模式走虚拟路径，不读磁盘。
    reg("词库规则检查", 3, false, |d| {
        let path = d.inputs.string(1).trim().to_string();
        let inline = d.inputs.string(2);
        let strict = d.inputs.bool(3);
        let (text, display) = if !inline.is_empty() {
            let rel = if path.is_empty() {
                "private/ai_check.n".to_string()
            } else {
                path.clone()
            };
            (inline, rel)
        } else {
            let full = resolve_rel(&path).map_err(EngineError::new)?;
            let body = std::fs::read_to_string(&full)
                .map_err(|e| EngineError::new(format!("词库加载失败: {e}")))?;
            (body, path)
        };
        let findings = if strict {
            crate::toolkit::precompile::lint::lint_text_strict(&text, false)
        } else {
            crate::toolkit::precompile::lint::lint_text(&text, false)
        };
        let rows: Vec<Json> = findings
            .iter()
            .map(|f| {
                json!({
                    "code": f.code,
                    "level": f.severity.as_str(),
                    "line": f.line,
                    "column": f.column,
                    "message": f.message,
                    "snippet": f.snippet,
                })
            })
            .collect();
        let errors = rows.iter().filter(|r| r["level"] == "error").count();
        Ok(Value::Str(
            json!({
                "path": display,
                "findings": rows,
                "count": findings.len(),
                "errors": errors,
            })
            .to_string(),
        ))
    });

    // 预编译检查：编译期静态诊断（NEB 诊断），只保留当前文件的告警，供面板编辑器实时标注。
    // 参数：路径 内联源码（可空） strict（true 时把可证明的问题提升为 error）；内联模式不读磁盘。
    reg("预编译检查", 3, false, |d| {
        let path = d.inputs.string(1).trim().to_string();
        let inline = d.inputs.string(2);
        let strict = d.inputs.bool(3);
        let (text, display) = if !inline.is_empty() {
            let rel = if path.is_empty() {
                "private/ai_check.n".to_string()
            } else {
                path.clone()
            };
            (inline, rel)
        } else {
            let full = resolve_rel(&path).map_err(EngineError::new)?;
            let body = std::fs::read_to_string(&full)
                .map_err(|e| EngineError::new(format!("词库加载失败: {e}")))?;
            (body, path)
        };
        let checked = if strict {
            crate::runtime::dict::runner::check_dic_strict(&display, &text)
        } else {
            crate::runtime::dict::runner::check_dic(&display, &text)
        };
        let (rows, error) = match checked {
            Ok(ws) => {
                let ws = current_file_warnings(ws, &display);
                (warnings_json(&ws), String::new())
            }
            Err(e) => (Json::Array(Vec::new()), e.to_string()),
        };
        let count = rows.as_array().map(|a| a.len()).unwrap_or(0);
        let errors = rows
            .as_array()
            .map(|a| a.iter().filter(|r| r["level"] == "error").count())
            .unwrap_or(0);
        Ok(Value::Str(
            json!({
                "path": display,
                "warnings": rows,
                "count": count,
                "errors": errors,
                "error": error,
            })
            .to_string(),
        ))
    });
}

/// 只保留当前文件的编译诊断：词库包会连带编译引入的文件，那些行列号与当前文档无关。
fn current_file_warnings(
    ws: Vec<crate::runtime::core::model::BuildWarning>,
    path: &str,
) -> Vec<crate::runtime::core::model::BuildWarning> {
    let cur = crate::runtime::dict::imports::app_rel_path(path).unwrap_or_else(|| path.to_string());
    ws.into_iter()
        .filter(|w| {
            if w.file.trim().is_empty() {
                return true;
            }
            match crate::runtime::dict::imports::app_rel_path(&w.file) {
                Some(file) => file == cur,
                None => w.file == path || w.file == cur,
            }
        })
        .collect()
}

/// 纯文本词库：本文件没有带正文的词条、也没有函数 / 词条头定义（例如整份文件只写一行 `ok`）。
///
/// 解析器对「没有块外空行、首行又不像头部语句」的文件按「触发词 + 正文」处理，单行文本
/// 于是变成一个正文为空的触发词；调试运行默认用触发词 main，结果什么都没有跑到。
fn plain_text_dic(d: &crate::NebulaDic, path: &str) -> bool {
    let own_has_body = d
        .data
        .dic
        .iter()
        .any(|e| e.source_path.as_ref() == path && e.text.iter().any(|l| !l.trim().is_empty()));
    if own_has_body {
        return false;
    }
    !d.data
        .dic_funcs
        .values()
        .flatten()
        .any(|e| e.source_path.as_ref() == path)
}

/// 把整段源码当作单个触发词的正文执行（与 REPL 一致）：纯文本文件运行当前文件时直接产出内容。
fn run_plain_text(path: &str, content: &str, timeout_ms: u64) -> String {
    const SYNTH_TRIGGER: &str = "__面板运行__";
    let body = format!(
        "\n{SYNTH_TRIGGER}\n{}\n",
        content.trim_end_matches(['\r', '\n'])
    );
    let dic = Arc::new(crate::NebulaDic::from_text(path, &body));
    crate::runtime::dict::runner::dic_run_timeout(&dic, SYNTH_TRIGGER, timeout_ms).output
}

/// 解析数据目录下的相对路径，拒绝绝对路径、`..`、非 `.n` / `.wn` 文件与指向目录外的符号链接。
pub(crate) fn resolve_rel(rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err("词库路径不能为空".to_string());
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err("词库路径不合法".to_string());
    }
    for c in p.components() {
        match c {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("词库路径不合法".to_string())
            }
            _ => {}
        }
    }
    // 调试只针对词库文件：限定 .n / .wn，避免借调试执行读取数据目录里的其它文件。
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("n") | Some("wn")) {
        return Err("调试执行只支持 .n / .wn 词库".to_string());
    }
    let base = crate::base::paths::app_dir_path();
    // 词法检查拦不住符号链接：解析链接后必须仍落在数据目录内，避免调试执行读到目录外的文件。
    let base_real = crate::security::sandbox::normalize_path(&base);
    let target_real = crate::security::sandbox::normalize_path(&base.join(p));
    if !crate::security::sandbox::path_prefix_match(
        &crate::security::sandbox::path_key(&target_real),
        &crate::security::sandbox::path_key(&base_real),
    ) {
        return Err("词库路径不合法".to_string());
    }
    Ok(base.join(p))
}

/// 确认「按 cwd 读的相对路径」与「按数据目录校验的绝对路径」是同一个文件。
///
/// `resolve_rel` 把边界锁定在数据目录内，但 `NebulaDic::from_file_opts` 会先按进程 cwd
/// 读相对路径。cwd 下若存在同名 `.n`，校验的是数据目录、加载的却是另一个文件，
/// 边界校验就会被绕过。任一侧读不到时不做判断，交给后续加载报错。
fn ensure_same_file(raw: &str, app_abs: &Path) -> Result<(), EngineError> {
    if let (Ok(cwd_abs), Ok(app_abs)) = (std::fs::canonicalize(raw), std::fs::canonicalize(app_abs))
    {
        if cwd_abs != app_abs {
            return Err(EngineError::new("词库路径必须指向数据目录内的文件"));
        }
    }
    Ok(())
}

/// 把错误级编译诊断拼成多行文本：带诊断码、文件与行列位置，便于直接定位。
fn compile_error_text(ws: &[crate::runtime::core::model::BuildWarning], fallback_file: &str) -> String {
    let errors: Vec<&crate::runtime::core::model::BuildWarning> =
        ws.iter().filter(|w| w.level == "error").collect();
    let mut out = format!("编译存在错误，无法运行（共 {} 处）：", errors.len());
    for (i, w) in errors.iter().enumerate() {
        let file = display_file(&w.file, fallback_file);
        let mut pos = file;
        if w.line > 0 {
            if !pos.is_empty() {
                pos.push(' ');
            }
            pos.push_str(&format!("第 {} 行", w.line));
            if w.column > 1 {
                pos.push_str(&format!("第 {} 列", w.column));
            }
        }
        if pos.is_empty() {
            out.push_str(&format!("\n{}. [{}] {}", i + 1, w.code, w.text));
        } else {
            out.push_str(&format!("\n{}. [{}] {}：{}", i + 1, w.code, pos, w.text));
        }
    }
    out
}

/// 诊断里的词库路径统一显示为虚拟路径（private/... / pkg/...），便于面板对齐编辑器。
fn display_file(file: &str, fallback: &str) -> String {
    let raw = if file.trim().is_empty() {
        fallback
    } else {
        file
    };
    crate::runtime::dict::imports::app_rel_path(raw).unwrap_or_else(|| raw.to_string())
}

fn warnings_json(ws: &[crate::runtime::core::model::BuildWarning]) -> Json {
    Json::Array(
        ws.iter()
            .map(|w| {
                json!({
                    "code": w.code,
                    "line": w.line,
                    "column": w.column,
                    "file": display_file(&w.file, ""),
                    "text": w.text,
                    "level": w.level,
                })
            })
            .collect(),
    )
}

/// 从输出里抽 `(line:12)` 形式的出错行号。
fn error_line(output: &str) -> Option<i64> {
    let start = output.find("(line:")?;
    let rest = &output[start + 6..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

/// 网页词库调试：渲染一次页面，返回与原生一致的字段。
/// DAP 的提示会写「请用分页参数 start/count 查看」，面板快照没有分页接口，
/// 直接透传会给出做不到的操作指引。
fn panel_note(note: &Option<String>) -> Option<String> {
    note.as_ref()
        .map(|text| text.replace("请用分页参数 start/count 查看", "请缩小词库范围或减少变量"))
}

/// DAP 作用域快照 → 面板变量列表的树形结构（children 可逐层折叠）。
fn scopes_json(scopes: &[crate::toolkit::debug::ScopeSnapshot]) -> Json {
    Json::Array(
        scopes
            .iter()
            .map(|scope| {
                json!({
                    "key": scope.key,
                    "name": scope.name,
                    "note": panel_note(&scope.note),
                    "vars": scope.vars.iter().map(var_json).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn var_json(var: &crate::toolkit::debug::VarSnapshot) -> Json {
    let shown = match panel_note(&var.note) {
        Some(note) => format!("{}（{}）", var.shown, note),
        None => var.shown.clone(),
    };
    json!({
        "name": var.name,
        "v": shown,
        "type": var.type_name,
        "children": var.children.iter().map(var_json).collect::<Vec<_>>(),
    })
}

fn web_debug(path: &str, full: &str, timeout_ms: u64) -> Result<Json, String> {
    let warnings = web_warnings(path, crate::toolkit::debug::dic::web_check(full));
    let run = if timeout_ms == 0 {
        crate::toolkit::debug::dic::web_local_render(full)
    } else {
        web_render_timeout(full.to_string(), timeout_ms)
    };
    web_result(path, warnings, run)
}

fn web_debug_text(path: &str, text: &str, timeout_ms: u64) -> Result<Json, String> {
    let warnings = web_warnings(path, crate::toolkit::debug::dic::web_check_text(path, text));
    let run = if timeout_ms == 0 {
        crate::toolkit::debug::dic::web_local_render_text(path, text)
    } else {
        web_render_text_timeout(path.to_string(), text.to_string(), timeout_ms)
    };
    web_result(path, warnings, run)
}

fn web_warnings(path: &str, warns: Vec<String>) -> Json {
    Json::Array(
        warns
            .iter()
            .map(|w| {
                let line = w
                    .strip_prefix("第 ")
                    .and_then(|r| r.split(" 行").next())
                    .and_then(|n| n.trim().parse::<i64>().ok())
                    .unwrap_or(0);
                json!({ "line": line, "file": path, "text": w, "level": "warning" })
            })
            .collect(),
    )
}

fn web_result(
    path: &str,
    warnings: Json,
    run: Result<(u16, String, Vec<u8>), String>,
) -> Result<Json, String> {
    match run {
        Ok((status, _content_type, body)) => {
            let output = String::from_utf8_lossy(&body).into_owned();
            let segments = crate::runtime::render::output_segments::parse(&output);
            Ok(json!({
                "path": path,
                "output": output,
                "warnings": warnings,
                "timedOut": false,
                "segments": segments,
                "webDic": true,
                "respStatus": status.to_string(),
                "respHeaders": [],
                "scriptBlockCount": 0,
                "templateKeys": [],
                "renderNote": "",
                "vars": [],
            }))
        }
        Err(e) if e.contains("超时") => Ok(json!({
            "path": path,
            "output": "",
            "warnings": warnings,
            "timedOut": true,
            "segments": [],
            "webDic": true,
            "respStatus": "200",
            "respHeaders": [],
            "scriptBlockCount": 0,
            "templateKeys": [],
            "renderNote": "",
            "vars": [],
        })),
        Err(e) => Err(format!("词库加载失败: {e}")),
    }
}

fn web_render_timeout(path: String, timeout_ms: u64) -> Result<(u16, String, Vec<u8>), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::toolkit::debug::dic::web_local_render(&path));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(r) => r,
        Err(_) => Err("执行超时".to_string()),
    }
}

fn web_render_text_timeout(
    path: String,
    text: String,
    timeout_ms: u64,
) -> Result<(u16, String, Vec<u8>), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::toolkit::debug::dic::web_local_render_text(&path, &text));
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(r) => r,
        Err(_) => Err("执行超时".to_string()),
    }
}

/// 文档示例沙箱：扫内置高危名单 + 按片段拦截带副作用的函数名。
fn doc_sandbox_blocked(text: &str) -> Vec<String> {
    let mut hit: std::collections::BTreeSet<String> =
        crate::security::sandbox::scan(text).into_iter().collect();
    for line in text.split('\n') {
        let line = match line.find("//") {
            Some(i) => &line[..i],
            None => line,
        };
        let mut rest = line;
        while let Some(start) = rest.find('$') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('$') else {
                break;
            };
            let name = &after[..end];
            if !name.is_empty()
                && !name.chars().any(char::is_whitespace)
                && (DOC_DENY_NAMES.contains(&name)
                    || DOC_DENY_STEMS.iter().any(|s| name.contains(s)))
            {
                hit.insert(name.to_string());
            }
            rest = &after[end + 1..];
        }
    }
    hit.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_error_text_lists_location_and_skips_warnings() {
        let ws = vec![
            crate::runtime::core::model::BuildWarning::new(
                "NEB0019",
                "warning",
                "private/a.n",
                1,
                1,
                "未定义变量",
            ),
            crate::runtime::core::model::BuildWarning::new("NEB0011", "error", "private/a.n", 3, 5, "块结构错误"),
        ];
        let text = compile_error_text(&ws, "private/fallback.n");
        assert!(
            text.starts_with("编译存在错误，无法运行（共 1 处）"),
            "{text}"
        );
        assert!(
            text.contains("[NEB0011] private/a.n 第 3 行第 5 列：块结构错误"),
            "{text}"
        );
        assert!(!text.contains("未定义变量"), "{text}");
    }

    #[test]
    fn panel_note_drops_dap_pagination_hint() {
        let note = Some(
            "超过调试器每层上限（共 9 项，最多显示 8 项），请用分页参数 start/count 查看"
                .to_string(),
        );
        let fixed = panel_note(&note).expect("提示应保留");
        assert!(fixed.contains("请缩小词库范围或减少变量"), "{fixed}");
        assert!(!fixed.contains("start/count"), "{fixed}");
        assert!(panel_note(&None).is_none());
    }

    #[test]
    fn vars_snapshot_groups_by_func_file_and_lib_and_masks_secrets() {
        use indexmap::IndexMap;
        use std::collections::HashMap;

        let mut locals: HashMap<String, Value> = HashMap::new();
        locals.insert("甲".to_string(), Value::number(1.0));
        locals.insert("参数1".to_string(), Value::Str("你好".to_string()));
        let mut map = IndexMap::new();
        map.insert("名字".to_string(), Value::Str("小明".to_string()));
        map.insert("密码".to_string(), Value::Str("secret".to_string()));
        locals.insert("m".to_string(), Value::map(map));

        let mut file_vars: HashMap<String, Value> = HashMap::new();
        file_vars.insert("文件变量".to_string(), Value::number(2.0));
        let mut lib_vars: HashMap<String, Value> = HashMap::new();
        lib_vars.insert("库变量".to_string(), Value::number(3.0));

        let scopes = crate::toolkit::debug::vars::scopes_from_maps("main", &locals, &file_vars, &lib_vars);
        assert_eq!(scopes.len(), 3, "应有函数/文件/库作用域：{scopes:?}");
        assert_eq!(scopes[0].name, "main");
        assert_eq!(scopes[0].key, "func");
        assert_eq!(scopes[1].name, "文件作用域变量");
        assert_eq!(scopes[1].key, "file");
        assert_eq!(scopes[2].name, "库作用域变量");
        assert_eq!(scopes[2].key, "lib");

        let rendered = scopes_json(&scopes).to_string();
        assert!(
            rendered.contains("main") && rendered.contains("文件作用域变量") && rendered.contains("库作用域变量")
        );
        assert!(rendered.contains("小明"), "映射子项应可展开：{rendered}");
        assert!(rendered.contains("<已脱敏>"), "敏感字段应脱敏：{rendered}");
        assert!(
            !rendered.contains("secret"),
            "敏感值不应出现在快照里：{rendered}"
        );
    }
}
