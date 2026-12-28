use std::collections::{HashMap, HashSet};

use regex::Regex;

use crate::runtime::core::value::Value;

#[derive(Clone, Debug, Default)]
pub struct DebugResult {
    pub output: String,
    pub vars: Vec<(String, String)>,
    pub globals: Vec<(String, String)>,
    pub warnings: Vec<String>,
    pub resp_headers: Vec<(String, String)>,
    pub hit: bool,
}

/// 按词库文本调试运行（控制面板编辑器里未落盘的内容也能跑）。
pub fn run_text_debug(text: &str, trigger: &str, timeout_ms: u64) -> Result<DebugResult, String> {
    crate::init();
    let _ = crate::net::http::take_response_headers();
    let _ = crate::net::http::take_response_cookies();

    let snap = crate::runtime::dict::runner::dic_run_snapshot_timeout(text, trigger, timeout_ms);
    if snap.timed_out {
        return Err(format!(
            "执行超时（{} 毫秒）：词库未在限定时间内结束，已中断等待",
            timeout_ms
        ));
    }

    let mut warnings: Vec<String> = snap.warnings.iter().map(fmt_build_warning).collect();
    if snap.fell_back {
        warnings.push(trigger_miss_warning(trigger));
    }

    let mut merged = snap.globals.clone();
    for (k, v) in &snap.p {
        merged.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let mut resp_headers = sorted_headers(crate::net::http::take_response_headers());
    for line in crate::net::http::take_response_cookies() {
        resp_headers.push(("Set-Cookie".to_string(), line));
    }
    Ok(DebugResult {
        output: snap.output,
        vars: vars_to_vec(&merged),
        globals: vars_to_vec(&snap.globals),
        warnings,
        resp_headers,
        hit: !snap.fell_back,
    })
}

/// 以本地请求上下文渲染网页词库。
pub fn web_local_render(path: &str) -> Result<(u16, String, Vec<u8>), String> {
    let out = crate::net::webdic::render_local(path, &[])?;
    Ok((out.status, out.content_type, out.body))
}

/// 以本地请求上下文渲染内存里的网页词库文本（控制面板临时网页词库）。
pub fn web_local_render_text(path: &str, text: &str) -> Result<(u16, String, Vec<u8>), String> {
    let out = crate::net::webdic::render_local_text(path, text, &[])?;
    Ok((out.status, out.content_type, out.body))
}

/// 编译诊断 → 展示文本：统一走 diagnostic::Diagnostic，保留旧格式。
fn fmt_build_warning(w: &crate::runtime::core::model::BuildWarning) -> String {
    crate::lang::diagnostic::Diagnostic::from_warning(w).render_compact()
}

/// 触发词未命中告警。
pub fn trigger_miss_warning(trigger: &str) -> String {
    if trigger.trim().is_empty() {
        "触发词为空，未命中任何词条；如需执行某个词条，请在运行配置里把「触发文本」填成该词条的触发词。"
            .to_string()
    } else {
        format!(
            "触发词「{}」未命中任何词条；如需执行某个词条，请在运行配置里把「触发文本」改成该词条的触发词。",
            trigger
        )
    }
}

/// 响应头按名称排序，保证展示顺序稳定。
fn sorted_headers(map: HashMap<String, String>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = map.into_iter().collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 网页词库（.wn）静态检查： 1. <?n ... ?> 内联块闭合； 2. 执行块内 如果: / 如果尾 配对； 3. 执行块内调用了不存在的内置函数； 4. $引入 目标$ 目标文件不存在； 5. <script type="nebul…
pub fn web_check(path: &str) -> Vec<String> {
    crate::init();
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return vec![format!("无法读取：{}", e)],
    };
    web_check_text(path, &text)
}

/// 网页词库文本静态检查（面板临时网页词库不落盘时直接检查内存文本）。
pub fn web_check_text(path: &str, text: &str) -> Vec<String> {
    crate::init();

    let mut warns: Vec<(usize, String)> = Vec::new();
    let blocks = collect_web_blocks(text, &mut warns);
    let defined = collect_defined_funcs(text);

    for b in &blocks {
        check_inline_if_pairing(&b.lines, &mut warns);
        check_unknown_funcs(&b.lines, &defined, &mut warns);
        if b.is_script {
            check_script_compiles(path, &b.lines, &mut warns);
        }
    }

    check_import_files(path, text, &mut warns);

    dedupe_sorted(warns)
}

struct WebBlock {
    is_script: bool,
    lines: Vec<(usize, String)>,
}

/// 扫描原文里的全部执行块。内联块缺少 ?> 时记录告警。
fn collect_web_blocks(text: &str, warns: &mut Vec<(usize, String)>) -> Vec<WebBlock> {
    let mut blocks = Vec::new();

    let open_re = Regex::new(r"(?is)<script\b[^>]*>").unwrap();
    let close_re = Regex::new(r"(?is)</script\s*>").unwrap();
    for m in open_re.find_iter(text) {
        let tag = m.as_str();
        let is_nebula = tag_attr(tag, "type")
            .map(|t| t.eq_ignore_ascii_case("nebula"))
            .unwrap_or(false);
        if !is_nebula {
            continue;
        }
        let content_start = m.end();
        let content_end = match close_re.find(&text[content_start..]) {
            Some(c) => content_start + c.start(),
            None => text.len(),
        };
        let lines = block_lines(text, content_start, content_end);
        blocks.push(WebBlock {
            is_script: true,
            lines,
        });
    }

    let mut pos = 0usize;
    loop {
        let Some(rel) = text[pos..].find("<?n") else {
            break;
        };
        let open = pos + rel;
        let after = open + 3;
        match text[after..].find("?>") {
            Some(ci) => {
                let content_end = after + ci;
                let lines = block_lines(text, after, content_end);
                blocks.push(WebBlock {
                    is_script: false,
                    lines,
                });
                pos = content_end + 2;
            }
            None => {
                warns.push((
                    line_of(text, open),
                    format!(
                        "第 {} 行：内联执行块 `<?n` 缺少结束标记 `?>`，整块不会执行，且从这里起的剩余内容都会原样输出到页面；请补上 `?>`",
                        line_of(text, open)
                    ),
                ));
                break;
            }
        }
    }

    blocks
}

/// 取原文区间 [start, end) 的行（行号 1-based），去掉行首缩进与首尾空行。
fn block_lines(text: &str, start: usize, end: usize) -> Vec<(usize, String)> {
    let base = line_of(text, start);
    let mut out: Vec<(usize, String)> = text[start..end]
        .split('\n')
        .enumerate()
        .map(|(i, raw)| {
            let l = raw
                .trim_end_matches('\r')
                .trim_start_matches([' ', '\t'])
                .to_string();
            (base + i, l)
        })
        .collect();
    while out
        .first()
        .map(|(_, l)| l.trim().is_empty())
        .unwrap_or(false)
    {
        out.remove(0);
    }
    while out
        .last()
        .map(|(_, l)| l.trim().is_empty())
        .unwrap_or(false)
    {
        out.pop();
    }
    out
}

/// 偏移量对应的 1-based 行号。
fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    1 + text.as_bytes()[..end]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
}

/// 取标签属性值（支持 a="x" / a='x' / a=x，大小写不敏感）。
fn tag_attr(tag: &str, name: &str) -> Option<String> {
    let pattern = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(tag)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| m.as_str().to_string())
}

/// 收集全文里用 [函数]名称 参数 定义过的函数名（避免把自定义函数误判为「不存在」）。
fn collect_defined_funcs(text: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("[函数") {
            if let Some(idx) = rest.find(']') {
                let tail = rest[idx + 1..].trim();
                let raw = tail.split(['(', ' ', '\t']).next().unwrap_or("");
                let name = raw.trim();
                if !name.is_empty() {
                    set.insert(name.to_string());
                }
            }
        }
    }
    set
}

/// 执行块内闭合行配对检查：判断块只认 `如果尾`，其它块用 `结束`。
fn check_inline_if_pairing(lines: &[(usize, String)], warns: &mut Vec<(usize, String)>) {
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for (no, line) in lines {
        let t = line.trim();
        if let Some(count) = crate::lang::syntax::close_repeat(t, "如果尾") {
            for _ in 0..count {
                match stack.iter().rposition(|(_, is_if)| *is_if) {
                    Some(pos) => {
                        stack.truncate(pos);
                    }
                    None => {
                        warns.push((
                            *no,
                            format!("第 {} 行：多余的 `如果尾`（没有匹配的 `如果:条件`）", no),
                        ));
                        break;
                    }
                }
            }
        } else if let Some(count) = crate::lang::syntax::close_repeat(t, "结束") {
            for _ in 0..count {
                match stack.pop() {
                    Some((_, true)) => warns.push((
                        *no,
                        format!(
                            "第 {} 行：判断块只能用 `如果尾` 闭合（`结束` 只闭合其它块）",
                            no
                        ),
                    )),
                    Some((_, false)) => {}
                    None => {
                        warns.push((*no, format!("第 {} 行：多余的 `结束`（没有打开的块）", no)));
                        break;
                    }
                }
            }
        } else if crate::lang::syntax::python_if_header(t).is_some() || crate::lang::syntax::is_bare_if(t) {
            stack.push((*no, true));
        } else if let Some(is_if) = crate::lang::syntax::end_block_is_if(t) {
            stack.push((*no, is_if));
        } else if crate::lang::syntax::python_elif_header(t).is_some() {
            if !stack.iter().any(|(_, is_if)| *is_if) {
                warns.push((
                    *no,
                    format!("第 {} 行：`否则如果:条件` 没有匹配的 `如果:条件`", no),
                ));
            }
        } else if crate::lang::syntax::python_else_header(t).is_some() {
            if !stack.iter().any(|(_, is_if)| *is_if) {
                warns.push((*no, format!("第 {} 行：`否则` 没有匹配的 `如果:条件`", no)));
            }
        }
    }
    // 执行块末尾仍开着的块按隐式收尾处理，不再补报「块未闭合」。
}

/// 执行块内调用了不存在的内置函数； 请求级注入函数（设置头部 / GET / POST）与块内自定义函数视为已定义。
fn check_unknown_funcs(
    lines: &[(usize, String)],
    defined: &HashSet<String>,
    warns: &mut Vec<(usize, String)>,
) {
    for (no, line) in lines {
        let t = line.trim();
        if !is_func_call_line(t) {
            continue;
        }
        let name = call_name(t);
        if name.is_empty() || name.contains(['.', '%', '(', ')', ',', '"', '\'']) {
            continue;
        }
        if defined.contains(&name) || crate::builtins::has_func(&name) {
            continue;
        }
        warns.push((
            *no,
            format!(
                "第 {} 行：调用了不存在的内置函数 `{}`（请检查函数名拼写）",
                no, name
            ),
        ));
    }
}

/// 整行是否为一个 $函数 …$ 调用（要求整行就是调用，避免误判 JS / 文案里的零散 $）。
fn is_func_call_line(line: &str) -> bool {
    line.len() > 2 && line.starts_with('$') && line.ends_with('$') && !line.contains(['<', '>'])
}

/// 从 $函数 参数…$ 里取函数名（首个空白前的词）。
fn call_name(line: &str) -> String {
    let inner = &line[1..line.len() - 1];
    inner.split_whitespace().next().unwrap_or("").to_string()
}

/// 脚本块可编译检查：用词库编译器编译块正文，报告 error 级诊断。
fn check_script_compiles(path: &str, lines: &[(usize, String)], warns: &mut Vec<(usize, String)>) {
    if lines.is_empty() {
        return;
    }
    let body: Vec<String> = lines.iter().map(|(_, l)| l.clone()).collect();
    let bv = crate::lang::parser::build_dic(path, &body);
    for w in &bv.warnings {
        if w.level != "error" {
            continue;
        }
        let no = if w.line > 0 {
            lines
                .get((w.line - 1) as usize)
                .map(|(n, _)| *n)
                .unwrap_or(0)
        } else {
            0
        };
        if no > 0 {
            warns.push((
                no,
                format!(
                    "第 {} 行：`<script type=\"nebula\">` 脚本块无法编译：{}",
                    no, w.text
                ),
            ));
        } else {
            warns.push((
                0,
                format!("`<script type=\"nebula\">` 脚本块无法编译：{}", w.text),
            ));
        }
    }
}

/// $引入 目标$ 目标文件不存在检查。
fn check_import_files(path: &str, text: &str, warns: &mut Vec<(usize, String)>) {
    let dic_dir = std::path::Path::new(path).parent();
    for (i, raw) in text.lines().enumerate() {
        let no = i + 1;
        let Some((_, target)) = crate::lang::parser::parse_import_line(raw) else {
            continue;
        };
        if import_exists(&target, path, dic_dir) {
            continue;
        }
        warns.push((
            no,
            format!("第 {} 行：`$引入` 的目标文件不存在：{}", no, target),
        ));
    }
}

/// 引入目标是否存在：目录含成员 .n 即视为词库包；普通目标只在 pkg/ 下解析，
/// `@/` 目标相对当前词库所属库根（不在库内时相对当前词库目录）。
fn import_exists(
    target: &str,
    path: &str,
    dic_dir: Option<&std::path::Path>,
) -> bool {
    let t = target.trim();
    if t.is_empty() || t.ends_with(".n") || t.ends_with("/*") {
        return false;
    }
    if let Some(rest) = t.strip_prefix("@/") {
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            return false;
        }
        let base = crate::runtime::dict::imports::lib_root_of(path)
            .map(|root| crate::runtime::dict::imports::import_target_abs(&root))
            .or_else(|| dic_dir.filter(|d| !d.as_os_str().is_empty()).map(|d| d.to_path_buf()));
        return base.is_some_and(|b| {
            crate::runtime::dict::imports::is_package_dir(&b.join(rest).to_string_lossy())
                || b.join(format!("{rest}.n")).is_file()
        });
    }
    if t.starts_with('@') {
        return false;
    }
    let rel = t.trim_start_matches("./").trim_matches('/');
    let Some(first) = rel.split('/').find(|s| !s.is_empty()) else {
        return false;
    };
    let has = |root: std::path::PathBuf| {
        let lib = root.join(first);
        crate::runtime::dict::imports::is_package_dir(&lib.to_string_lossy())
            && crate::runtime::dict::imports::is_package_dir(&root.join(rel).to_string_lossy())
    };
    has(crate::base::paths::pkg_root())
        || crate::base::paths::cloud_pkg_root().is_some_and(&has)
}

/// 去重并按行号稳定排序，输出展示文本。
fn dedupe_sorted(warns: Vec<(usize, String)>) -> Vec<String> {
    let mut seen: HashSet<(usize, String)> = HashSet::new();
    let mut out: Vec<(usize, String)> = Vec::new();
    for w in warns {
        if seen.insert(w.clone()) {
            out.push(w);
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out.into_iter().map(|(_, t)| t).collect()
}

/// 把变量表转成（名称, 文本）列表，供面板展示。
pub fn vars_to_vec(map: &HashMap<String, Value>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = map
        .iter()
        .map(|(k, val)| (k.clone(), value_text(val)))
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 值 → 展示文本（对齐词库 %变量% 的输出形态）。
pub fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => crate::runtime::core::value::number::fmt(n),
        Value::Str(s) => s.clone(),
        Value::Bytes(b) => String::from_utf8_lossy(b).to_string(),
        Value::Time(t) => t.format("%Y-%m-%d %H:%M:%S").to_string(),
        Value::Error(e) => e.text(),
        Value::Result(r) => r.text(),
        Value::List(items) => {
            let parts: Vec<String> = items.iter().map(|v| value_text(&v)).collect();
            parts.join(",")
        }
        Value::Tuple(items) => {
            let parts: Vec<String> = items.iter().map(value_text).collect();
            parts.join(",")
        }
        Value::Map(_) => v.to_json().to_string(),
        Value::Class(_) | Value::Func(_) => "[对象]".to_string(),
        Value::Ptr(_) => "[指针]".to_string(),
        Value::Task(_) => "[任务]".to_string(),
    }
}
