//! 系统辅助内置函数：输出捕获 / 延迟 / 重启 / HTML 解析与编码 / Markdown 转 HTML。

use std::collections::HashMap;
#[cfg(not(target_os = "android"))]
use std::time::Duration;

#[cfg(feature = "html")]
use html5ever::parse_document;
#[cfg(feature = "html")]
use html5ever::tendril::TendrilSink;
#[cfg(feature = "html")]
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::base::error::Result;
use crate::builtins::{err};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

#[cfg(feature = "html")]
/// 内置函数「HTML解析」实现。
pub(crate) fn html_parse_value(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    html_parse(d, false)
}

#[cfg(feature = "html")]
/// 内置函数「HTML文本」实现。
pub(crate) fn html_inner_text(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    html_parse(d, true)
}

/// 内置函数「HTML编码」实现。
pub(crate) fn html_encode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(html_escape(&d.inputs.string(1))))
}

/// 内置函数「HTML解码」实现。
pub(crate) fn html_decode(
    d: &mut crate::runtime::core::inputs::DicInputs,
) -> crate::base::error::Result<crate::runtime::core::value::Value> {
    Ok(Value::Str(html_unescape(&d.inputs.string(1))))
}

/// 捕获输出：返回当前执行上下文累计的输出缓冲内容。
pub(crate) fn capture_output(d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Str(d.output.get()))
}

/// 拦截输出：清空当前输出缓冲并返回空串。
pub(crate) fn intercept_output(d: &mut DicInputs) -> Result<Value> {
    d.output.clear();
    Ok(Value::Str(String::new()))
}

/// 数值参数判定：仅接受整数或可解析为整数的字符串。
fn input_int_ok(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => crate::runtime::core::value::number::to_i64_lossy(n),
        Some(Value::Str(s)) => crate::runtime::core::value::number::to_i64_checked(
            &Value::Str(s.clone()),
            i64::MIN,
            i64::MAX,
        )
        .ok(),
        _ => None,
    }
}

/// 延迟 <毫秒|s|m|h|d|整点|整分>：睡眠。
pub(crate) fn app_sleep(d: &mut DicInputs) -> Result<Value> {
    let ms = if let Some(ms) = input_int_ok(d.inputs.get(1)) {
        ms.max(0) as u64
    } else {
        match d.inputs.string(1).as_str() {
            "s" | "一秒" => 1000,
            "m" | "一分" => 60_000,
            "h" | "一小时" => 3_600_000,
            "d" | "一天" => 86_400_000,
            "整点" => {
                use chrono::Timelike;
                let now = chrono::Local::now();
                let into_hour = now.minute() as u64 * 60_000
                    + now.second() as u64 * 1000
                    + now.timestamp_subsec_millis() as u64;
                3_600_000 - into_hour
            }
            "整分" => {
                use chrono::Timelike;
                let now = chrono::Local::now();
                let into_min = now.second() as u64 * 1000 + now.timestamp_subsec_millis() as u64;
                60_000 - into_min
            }
            _ => return Err(err("传入参数要为毫秒")),
        }
    };
    crate::security::quota::sleep_ms(ms).map_err(err)?;
    Ok(Value::Str(String::new()))
}

/// 重启前等待在途连接结束的上限：面板重启以快速恢复为先，长下载 / 长连接直接中断。
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
const RESTART_DRAIN_MS: u64 = 3_000;

/// 当前可执行文件路径；Linux 下程序文件被原地升级替换后，`/proc/self/exe` 会带
/// ` (deleted)` 后缀，去掉后缀指回路径上的新文件，重启后才能跑到新版本。
#[cfg(not(target_arch = "wasm32"))]
fn current_exe_path() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe().map_err(|e| err(format!("无法找到程序路径: {}", e)))?;
    if !exe.exists() {
        if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
            if let Some(real) = name.strip_suffix(" (deleted)") {
                let candidate = exe.with_file_name(real);
                if candidate.exists() {
                    return Ok(candidate);
                }
            }
        }
    }
    Ok(exe)
}

/// 重启前停机：关闭监听并短暂排空、执行停机钩子（数据库 / 日志 / 锁），最后排空并还原
/// stdout 捕获，保证新进程继承的是真实终端而不是本进程即将失效的捕获管道。
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn shutdown_before_restart() {
    use std::io::Write as _;

    let drain = Duration::from_millis(crate::host::settings::shutdown_drain_ms().min(RESTART_DRAIN_MS));
    if !crate::net::http::shutdown_and_drain(drain) {
        eprintln!("[重启] HTTP 未在 {} ms 内排空，继续重启", drain.as_millis());
    }
    if let Err(e) = crate::host::shutdown::register_builtins() {
        eprintln!("[重启] 内置停机钩子注册失败：{}", e.message);
    }
    let report = crate::host::shutdown::run_all(crate::host::shutdown::HOOK_TIMEOUT);
    for (name, msg) in &report.failed {
        eprintln!("[重启] 停机钩子失败：{}：{}", name, msg);
    }
    for name in &report.timed_out {
        eprintln!("[重启] 停机钩子超时：{}", name);
    }
    let _ = std::io::stdout().flush();
    crate::host::console::flush_stdout_capture();
}

/// 重启：优雅停机后以当前可执行文件与参数重新启动。
/// Unix 原地 exec 替换进程镜像（PID 不变，容器 / systemd / 终端下都不留孤儿）；
/// Windows 无法 exec，起新进程后退出自身。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn restart_process(_d: &mut DicInputs) -> Result<Value> {
    let exe = current_exe_path()?;
    if !exe.is_file() {
        return Err(err(format!("重启失败: 程序文件不存在: {}", exe.display())));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::os::unix::process::CommandExt;
        shutdown_before_restart();
        // exec 成功即替换当前进程，不返回；失败才回到这里。
        let e = std::process::Command::new(&exe).args(&args).exec();
        Err(err(format!("重启失败: {}", e)))
    }
    #[cfg(target_os = "android")]
    {
        let _ = args;
        Err(err("重启失败: Android 宿主不支持重启进程"))
    }
    #[cfg(windows)]
    {
        // 先关监听释放端口，避免子进程启动时端口仍被本进程占用。
        shutdown_before_restart();
        let mut cmd = std::process::Command::new(&exe);
        cmd.args(&args)
            .stdin(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit());
        cmd.spawn().map_err(|e| err(format!("重启失败: {}", e)))?;
        std::process::exit(0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = args;
        Err(err("重启失败: 当前平台不支持重启"))
    }
}

/// 重启：wasm 没有可执行文件与子进程，直接报错。
#[cfg(target_arch = "wasm32")]
pub(crate) fn restart_process(_d: &mut DicInputs) -> Result<Value> {
    Err(err("重启失败: 当前平台不支持重启"))
}

#[derive(serde::Serialize)]
#[cfg(feature = "html")]
struct HtmlAttrJson {
    #[serde(rename = "Namespace")]
    namespace: String,
    #[serde(rename = "Key")]
    key: String,
    #[serde(rename = "Val")]
    val: String,
}

#[derive(serde::Serialize)]
#[cfg(feature = "html")]
struct HtmlNodeJson {
    #[serde(rename = "类型")]
    typ: String,
    #[serde(rename = "数据")]
    data: String,
    #[serde(rename = "文本", skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(rename = "属性", skip_serializing_if = "Vec::is_empty")]
    attrs: Vec<HtmlAttrJson>,
    #[serde(rename = "列表", skip_serializing_if = "Vec::is_empty")]
    children: Vec<HtmlNodeJson>,
}

/// 用 html5ever 解析为完整文档 DOM（自动补全 html/head/body）。
#[cfg(feature = "html")]
pub(crate) fn parse_html(input: &str) -> Result<RcDom> {
    Ok(parse_document(RcDom::default(), Default::default()).one(input))
}

/// 递归取节点内部所有文本。
#[cfg(feature = "html")]
pub(crate) fn inner_text(node: &Handle) -> String {
    if let NodeData::Text { contents } = &node.data {
        return contents.borrow().to_string();
    }
    let mut s = String::new();
    for c in node.children.borrow().iter() {
        s.push_str(&inner_text(c));
    }
    s
}

#[cfg(feature = "html")]
fn find_all_by_path(node: &Handle, path: &[String]) -> Vec<Handle> {
    if path.is_empty() {
        return vec![node.clone()];
    }
    let mut result = Vec::new();
    for c in node.children.borrow().iter() {
        if let NodeData::Element { name, .. } = &c.data {
            if &*name.local == path[0].as_str() {
                result.extend(find_all_by_path(c, &path[1..]));
            }
        }
    }
    result
}

#[cfg(feature = "html")]
fn is_text_only(node: &Handle) -> bool {
    !node
        .children
        .borrow()
        .iter()
        .any(|c| matches!(c.data, NodeData::Element { .. }))
}

#[cfg(feature = "html")]
fn to_json_node(node: &Handle) -> HtmlNodeJson {
    let (typ, data) = match &node.data {
        NodeData::Document => ("未知", String::new()),
        NodeData::Doctype { name, .. } => ("HTML", name.to_string()),
        NodeData::Text { contents } => ("文本", contents.borrow().to_string()),
        NodeData::Comment { contents } => ("注释", contents.to_string()),
        NodeData::Element { name, .. } => ("元素", String::from(&*name.local)),
        NodeData::ProcessingInstruction { target, .. } => ("未知", target.to_string()),
    };
    let mut attrs: Vec<HtmlAttrJson> = Vec::new();
    if let NodeData::Element { attrs: a, .. } = &node.data {
        for attr in a.borrow().iter() {
            let key = match &attr.name.prefix {
                Some(p) => format!("{}:{}", &**p, &*attr.name.local),
                None => String::from(&*attr.name.local),
            };
            attrs.push(HtmlAttrJson {
                namespace: String::from(&*attr.name.ns),
                key,
                val: attr.value.to_string(),
            });
        }
        attrs.sort_by(|x, y| x.key.cmp(&y.key));
    }
    let children: Vec<HtmlNodeJson> = node.children.borrow().iter().map(to_json_node).collect();
    HtmlNodeJson {
        typ: typ.to_string(),
        data,
        text: inner_text(node),
        attrs,
        children,
    }
}

#[cfg(feature = "html")]
fn escape_go_json(s: String) -> String {
    s.replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[cfg(feature = "html")]
fn json_pretty<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(escape_go_json)
        .map_err(|e| err(format!("转换JSON时出错: {}", e)))
}

#[cfg(feature = "html")]
fn json_compact<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v)
        .map(escape_go_json)
        .map_err(|e| err(format!("转换JSON时出错: {}", e)))
}

#[cfg(feature = "html")]
fn marshal_result(node: &Handle) -> Result<String> {
    if is_text_only(node) {
        Ok(inner_text(node))
    } else {
        json_pretty(&to_json_node(node))
    }
}

#[cfg(feature = "html")]
fn parse_path_and_query(doc: &Handle, path: &[String]) -> Result<String> {
    if let Some(last) = path.last() {
        if let Ok(idx) = last.parse::<i64>() {
            let nodes = find_all_by_path(doc, &path[..path.len() - 1]);
            if idx < 0 || idx as usize >= nodes.len() {
                return Ok(String::new());
            }
            return marshal_result(&nodes[idx as usize]);
        }
    }
    let nodes = find_all_by_path(doc, path);
    if nodes.is_empty() {
        return Ok("[]".to_string());
    }
    if is_text_only(&nodes[0]) {
        let texts: Vec<String> = nodes.iter().map(inner_text).collect();
        return json_compact(&texts);
    }
    let list: Vec<HtmlNodeJson> = nodes.iter().map(to_json_node).collect();
    json_pretty(&list)
}

#[cfg(feature = "html")]
fn collect_path(inputs: &crate::runtime::core::inputs::Args, from: usize) -> Vec<String> {
    inputs.list[from.min(inputs.list.len())..]
        .iter()
        .filter_map(|v| match v {
            Value::Str(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(feature = "html")]
fn html_parse(d: &mut DicInputs, text_mode: bool) -> Result<Value> {
    let dom = parse_html(&d.inputs.string(1))?;
    let path = collect_path(&d.inputs, 2);
    if !path.is_empty() {
        if text_mode {
            let nodes = find_all_by_path(&dom.document, &path);
            if nodes.is_empty() {
                return Ok(Value::Str(String::new()));
            }
            return Ok(Value::Str(inner_text(&nodes[0])));
        }
        return Ok(Value::Str(parse_path_and_query(&dom.document, &path)?));
    }
    if text_mode {
        return Ok(Value::Str(inner_text(&dom.document)));
    }
    Ok(Value::Str(json_pretty(&to_json_node(&dom.document))?))
}

#[cfg(feature = "markdown")]
pub(crate) fn markdown_to_html(d: &mut DicInputs) -> Result<Value> {
    let mut options = comrak::Options::default();
    // 放行 raw HTML（GitHub 行为：`<p align="center">` 等直接参与渲染），
    // 产物统一过下方白名单净化；未放行的内容按 GitHub 同款策略剥除。
    options.render.r#unsafe = true;
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    let html = comrak::markdown_to_html(&d.inputs.string(1), &options);
    Ok(Value::Str(sanitize_markdown_html(&html)))
}

/// GitHub 风格 raw HTML 白名单净化。
///
/// 面板文档、公开文档页与默认路由的 .md 都经 `$MD转HTML$` 渲染后由前端 `v-html` 直出，
/// 其中库文档可能来自云端第三方仓库，属于不可信输入。策略对齐 GitHub：
/// 常见展示标签与属性放行（含 `align`），其余一律剥除——
/// script/style 连内容删除；iframe/form/video 等未知标签拆壳留文本；
/// on* 事件属性、style、id、非 `language-*` 的 class 全部剥掉；
/// 链接/图片 URL 只认 http/https/mailto 与相对地址（拦截 javascript:/data: 等）。
///
/// 白名单按 `crate::builtins::md_allowlist` 的常量**显式全量**构建，不依赖 ammonia 默认值；
/// `doc --check` 据同一份常量校验函数文档里的全集清单（见 `doccheck::check_md_allowlist`）。
#[cfg(feature = "markdown")]
fn sanitize_markdown_html(html: &str) -> String {
    use crate::builtins::md_allowlist;
    let mut b = ammonia::Builder::default();
    b.tags(md_allowlist::TAGS.iter().copied().collect());
    b.clean_content_tags(md_allowlist::CLEAN_CONTENT_TAGS.iter().copied().collect());
    b.generic_attributes(md_allowlist::GENERIC_ATTRS.iter().copied().collect());
    b.tag_attributes(
        md_allowlist::TAG_ATTRS
            .iter()
            .map(|(tag, attrs)| (*tag, attrs.iter().copied().collect()))
            .collect(),
    );
    // 任务清单：把 type 强制成 checkbox，裸 <input> 不会变成可输入的文本框。
    b.set_tag_attribute_value("input", "type", "checkbox");
    // class 只放行代码块语言标记（<code class="language-n">，前端按语言高亮依赖它），
    // 其余 class 一律剥掉，避免借面板既有 class 钩子伪装 UI。
    b.attribute_filter(|_element, attribute, value| {
        if attribute != "class" {
            return Some(value.into());
        }
        let kept: Vec<&str> = value
            .split_whitespace()
            .filter(|c| c.len() > "language-".len() && c.starts_with("language-"))
            .collect();
        if kept.is_empty() {
            None
        } else {
            Some(kept.join(" ").into())
        }
    });
    // a/img 的协议白名单与 GitHub 相同；相对地址（文档互链、#锚点、图片）始终放行。
    b.url_schemes(md_allowlist::URL_SCHEMES.iter().copied().collect());
    b.clean(html).to_string()
}

/// HTML 转义（< > & " '）。
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            _ => out.push(c),
        }
    }
    out
}

static ENTITIES: once_cell::sync::Lazy<HashMap<&'static str, &'static str>> =
    once_cell::sync::Lazy::new(|| {
        let mut m = HashMap::with_capacity(entities::ENTITIES.len());
        for e in entities::ENTITIES.iter() {
            if let Some(name) = e.entity.strip_prefix('&') {
                m.insert(name, e.characters);
            }
        }
        m
    });

static LONGEST_ENTITY_WITHOUT_SEMICOLON: once_cell::sync::Lazy<usize> =
    once_cell::sync::Lazy::new(|| {
        ENTITIES
            .keys()
            .filter(|k| !k.ends_with(';'))
            .map(|k| k.len())
            .max()
            .unwrap_or(0)
    });

const REPLACEMENT_TABLE: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// HTML 实体反转义：支持全量 HTML5 命名实体、数字实体与 Windows-1252 替换。
pub(crate) fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut src = 0usize;
    while src < b.len() {
        if b[src] != b'&' {
            out.push(b[src]);
            src += 1;
            continue;
        }
        let (consumed, replacement) = unescape_entity(b, src);
        out.extend_from_slice(&replacement);
        src += consumed;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn unescape_entity(b: &[u8], src: usize) -> (usize, Vec<u8>) {
    let s = &b[src..];
    let mut i = 1usize;
    if s.len() <= 1 {
        return (1, vec![b'&']);
    }
    if s[i] == b'#' {
        if s.len() <= 3 {
            return (1, vec![b'&']);
        }
        i += 1;
        let mut hex = false;
        if s[i] == b'x' || s[i] == b'X' {
            hex = true;
            i += 1;
        }
        let mut x: u32 = 0;
        while i < s.len() {
            let c = s[i];
            i += 1;
            let digit = if hex {
                match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                }
            } else if c.is_ascii_digit() {
                Some(c - b'0')
            } else {
                None
            };
            if let Some(d) = digit {
                x = x
                    .wrapping_mul(if hex { 16 } else { 10 })
                    .wrapping_add(d as u32);
                continue;
            }
            if c != b';' {
                i -= 1;
            }
            break;
        }
        if i <= 3 {
            return (1, vec![b'&']);
        }
        let ch = if (0x80..=0x9F).contains(&x) {
            REPLACEMENT_TABLE[(x - 0x80) as usize]
        } else if x == 0 || (0xD800..=0xDFFF).contains(&x) || x > 0x10FFFF {
            '\u{FFFD}'
        } else {
            char::from_u32(x).unwrap_or('\u{FFFD}')
        };
        let mut buf = [0u8; 4];
        return (i, ch.encode_utf8(&mut buf).as_bytes().to_vec());
    }
    while i < s.len() {
        let c = s[i];
        i += 1;
        if c.is_ascii_alphanumeric() {
            continue;
        }
        if c != b';' {
            i -= 1;
        }
        break;
    }
    let name = match std::str::from_utf8(&s[1..i]) {
        Ok(n) => n,
        Err(_) => return (i, s[..i].to_vec()),
    };
    if !name.is_empty() {
        if let Some(v) = ENTITIES.get(name) {
            return (i, v.as_bytes().to_vec());
        }
        let mut max_len = i.saturating_sub(2);
        if max_len > *LONGEST_ENTITY_WITHOUT_SEMICOLON {
            max_len = *LONGEST_ENTITY_WITHOUT_SEMICOLON;
        }
        let mut j = max_len;
        while j > 1 {
            if let Ok(sub) = std::str::from_utf8(&s[1..1 + j]) {
                if let Some(v) = ENTITIES.get(sub) {
                    if v.chars().count() == 1 {
                        return (j + 1, v.as_bytes().to_vec());
                    }
                }
            }
            j -= 1;
        }
    }
    (i, s[..i].to_vec())
}

#[cfg(test)]
mod tests {
    use crate::{dic_run, init, NebulaDic};

    fn run(src: &str) -> String {
        init();
        let d = NebulaDic::from_text("t.n", src);
        dic_run(&d, "main")
    }

    #[cfg(feature = "html")]
    #[test]
    fn html_parse_path_returns_text_array() {
        let out =
            run("\n[f]main\nh:<ul><li>a</li><li>b</li></ul>\n$HTML解析 %h% html body ul li$\n");
        assert_eq!(out, "[\"a\",\"b\"]", "got {:?}", out);
    }

    #[cfg(feature = "html")]
    #[test]
    fn html_text_returns_inner_text() {
        let out = run("\n[f]main\nh:<ul><li>a</li><li>b</li></ul>\n$HTML文本 %h%$\n");
        assert_eq!(out, "ab", "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_basic() {
        let out = run("\n[f]main\n$MD转HTML **bold**$\n");
        assert_eq!(out, "<p><strong>bold</strong></p>\n", "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_gfm_table() {
        let out = run("\n[f]main\nm:| a | b |~~| --- | --- |~~| 1 | 2 |\nm:$替换 %m% ~~ \"\\n\"$\n$MD转HTML %m%$\n");
        assert!(out.contains("<table>"), "got {:?}", out);
        assert!(out.contains("<td>1</td>"), "got {:?}", out);
        assert!(!out.contains("| --- |"), "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_link_destination_space() {
        let plain = run("\n[f]main\n$MD转HTML [查看](#a b)$\n");
        assert!(!plain.contains("<a "), "got {:?}", plain);
        let encoded = run("\n[f]main\n$MD转HTML [查看](#a%20b)$\n");
        assert!(
            encoded.contains("<a href=\"#a%20b\" rel=\"noopener noreferrer\">查看</a>"),
            "got {:?}",
            encoded
        );
    }

    // raw HTML 白名单净化：GitHub 风格放行展示标签，剥掉脚本/事件/危险协议。
    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_raw_html_align_kept() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n<p align=\"center\">标题甲</p>\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(
            out.contains("<p align=\"center\">标题甲</p>"),
            "got {:?}",
            out
        );
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_details_summary_kept() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n<details><summary>展开</summary>内容</details>\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(
            out.contains("<details><summary>展开</summary>内容</details>"),
            "got {:?}",
            out
        );
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_tasklist_checkbox_kept() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n- [ ] 甲\n- [x] 乙\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(out.contains("type=\"checkbox\""), "got {:?}", out);
        assert!(out.contains("checked=\"\""), "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_keeps_code_language_class() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n```n\n甲乙丙\n```\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(out.contains("<code class=\"language-n\">"), "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_strips_style_and_foreign_class() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n<div style=\"color:red\" class=\"box\" markdown=\"1\">内文</div>\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(out.contains("<div>内文</div>"), "got {:?}", out);
        assert!(!out.contains("style="), "got {:?}", out);
        assert!(!out.contains("class=\"box\""), "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_removes_script_and_event_handlers() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n<script>alert(1)</script>\n<img src=\"x.png\" onerror=\"alert(1)\">\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(!out.contains("script"), "got {:?}", out);
        assert!(!out.contains("onerror"), "got {:?}", out);
        assert!(out.contains("<img src=\"x.png\">"), "got {:?}", out);
    }

    #[cfg(feature = "markdown")]
    #[test]
    fn markdown_to_html_drops_javascript_links() {
        let out = run(
            "\n[f]main\nm:\"\"\"\n[点我](javascript:alert(1))\n\"\"\"\n$MD转HTML %m%$\n",
        );
        assert!(
            out.contains("<a rel=\"noopener noreferrer\">点我</a>"),
            "got {:?}",
            out
        );
        assert!(!out.contains("javascript"), "got {:?}", out);
    }

    #[test]
    fn html_encode_matches_native_golden() {
        let esc = |s: &str| run(&format!("\n[f]main\nh:{}\n$HTML编码 %h%$\n", s));
        assert_eq!(esc("a&b<c>d\"e'f"), "a&amp;b&lt;c&gt;d&#34;e&#39;f");
        assert_eq!(esc("纯文本"), "纯文本");
    }

    #[test]
    fn delay_millis() {
        let out = run("\n[f]main\n$延迟 1$\nok\n");
        assert_eq!(out, "ok", "got {:?}", out);
    }

    #[test]
    fn capture_and_intercept_output_do_not_error() {
        let out = run("\n[f]main\n$捕获输出$\n$拦截输出$\nok\n");
        assert_eq!(out, "ok", "got {:?}", out);
    }

    #[test]
    fn html_unescape_full_entities() {
        let unesc = |s: &str| run(&format!("\n[f]main\nh:{}\n$HTML解码 %h%$\n", s));
        assert_eq!(
            unesc("&copy; &euro; &hellip; &NotEqualTilde;"),
            "\u{00A9} \u{20AC} \u{2026} \u{2242}\u{0338}"
        );
        assert_eq!(unesc("&amp &nbsp &copy"), "& \u{00A0} \u{00A9}");
        assert_eq!(
            unesc("&#225; &#xE1; &#x80; &#0;"),
            "\u{00E1} \u{00E1} \u{20AC} \u{FFFD}"
        );
        assert_eq!(unesc("&notin;"), "\u{2209}");
        assert_eq!(unesc("&notin"), "\u{00AC}in");
        assert_eq!(unesc("&zzz;"), "&zzz;");
    }
}
