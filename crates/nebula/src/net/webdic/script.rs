use super::*;

/// 网页词库渲染主流程： 1. 统一换行符； 2. 先执行 <?n ... ?> 内联块（HTML 解析之前，结果就地插回）； 3. 执行 <script type="nebula"> 脚本块，收集模板数据，并移除这些脚本； 4. 用收集到的数…
pub(super) fn run_web_dic(text: &str, block_dic: &Arc<BuildValue>, g: &Arc<Val>) -> String {
    let src = normalize_newlines(text);

    let after_inline =
        crate::runtime::num::count::replace_processed_content(&src, "<?n", "?>", &|block: &str| {
            let lines = prepare_block(block);
            run_block(block_dic, g, &lines).0
        });

    let (stripped, scripts) = extract_nebula_scripts(&after_inline);
    let mut data: HashMap<String, Value> = HashMap::new();
    for s in scripts {
        let lines = prepare_block(&s.text);
        let (out, vars) = run_block(block_dic, g, &lines);
        match s.id {
            Some(id) => {
                data.insert(id, Value::Str(out));
            }
            None => {
                for (k, v) in vars {
                    data.insert(k, v);
                }
            }
        }
    }

    render_template(&stripped, &data)
}

/// 单个执行块： 每个块用独立执行帧（隐式赋值落本块），页面级变量挂在 g（实例根），并挂载网页词库内置函数。
pub(super) fn run_block(
    dic: &Arc<BuildValue>,
    g: &Arc<Val>,
    lines: &[String],
) -> (String, HashMap<String, Value>) {
    let p = Val::arc();
    p.set_call_frame(true);
    // 页面脚本块不是函数：隐式赋值仍按「最近定义处」写页面级变量（如 `响应状态:404`）。
    p.set_assign_parent(Some(g.clone()));
    let ctx = ExecCtx {
        dic: dic.clone(),
        val: DicVal {
            scope: {
                p.set_parent(Some(g.clone()));
                p
            },
        },
        sys: SysState::new(),
        output: SingleValue::arc(),
        trigger: false,
        cur_line: AtomicI64::new(0),
        owner: None,
        caller_p: None,
    };
    let (body, line_nums, _) = crate::lang::syntax::normalize_indent_if(lines, &[], 1);
    let _func_index =
        crate::runtime::render::template::enter_func_index(dic.get_func_index(), dic.clone(), ctx.val.root());
    let out = dic_run_line_boundary(&ctx, &body, &line_nums);
    (out, ctx.val.scope.get_all())
}

/// 构造网页词库执行用的空词库（仅挂载请求级内置函数）。
pub(super) fn block_dic(funcs: HashMap<String, NasFunc>) -> Arc<BuildValue> {
    let mut bv = BuildValue::new();
    bv.my_func = funcs;
    Arc::new(bv)
}

/// 把换行符统一为 \n。
pub(super) fn normalize_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// 执行块正文预处理。
pub(super) fn prepare_block(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = trimmed
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    while lines.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.remove(0);
    }
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    trim_web_script_indent(lines)
}

/// 去掉脚本块共有的行首缩进（保留相对缩进，供 Nebula2 缩进块使用）， //@关闭缩进 ~ //@启用缩进 之间的缩进原样保留。
pub(super) fn trim_web_script_indent(lines: Vec<String>) -> Vec<String> {
    let mut suojin = false;
    let mut min_indent = usize::MAX;
    for line in &lines {
        let trimmed = line.trim_start_matches([' ', '\t']);
        match trimmed {
            "//@关闭缩进" => {
                suojin = true;
                continue;
            }
            "//@启用缩进" => {
                suojin = false;
                continue;
            }
            _ => {}
        }
        if suojin || trimmed.is_empty() {
            continue;
        }
        min_indent = min_indent.min(leading_ws_chars(line));
    }
    if min_indent == usize::MAX {
        min_indent = 0;
    }

    let mut out = Vec::with_capacity(lines.len());
    suojin = false;
    for line in lines {
        let trimmed = line.trim_start_matches([' ', '\t']);
        match trimmed {
            "//@关闭缩进" => {
                suojin = true;
                out.push(trimmed.to_string());
                continue;
            }
            "//@启用缩进" => {
                suojin = false;
                out.push(trimmed.to_string());
                continue;
            }
            _ => {}
        }
        if suojin {
            out.push(line);
        } else {
            out.push(dedent_by(line, min_indent));
        }
    }
    out
}

/// 行首空白字符数（空格 / 制表符各计 1）。
pub(super) fn leading_ws_chars(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

/// 去掉行首最多 n 个空白字符，保留其余相对缩进。
pub(super) fn dedent_by(line: String, n: usize) -> String {
    let take = leading_ws_chars(&line).min(n);
    line.chars().skip(take).collect()
}

pub(super) struct ScriptBlock {
    pub(super) id: Option<String>,
    pub(super) text: String,
}

/// 抽取 <script type="nebula"> 块：返回「移除这些块后的 HTML」与需要执行的块列表。
pub(super) fn extract_nebula_scripts(html: &str) -> (String, Vec<ScriptBlock>) {
    let mut stack: Vec<String> = Vec::new();
    let mut remove: Vec<(usize, usize)> = Vec::new();
    let mut exec: Vec<ScriptBlock> = Vec::new();
    let mut i = 0usize;

    while i < html.len() {
        let Some(rel) = html[i..].find('<') else {
            break;
        };
        i += rel;
        if html[i..].starts_with("<!--") {
            i = match html[i..].find("-->") {
                Some(r) => i + r + 3,
                None => html.len(),
            };
            continue;
        }
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            i = match html[i..].find('>') {
                Some(r) => i + r + 1,
                None => html.len(),
            };
            continue;
        }
        let Some(gt) = html[i..].find('>') else { break };
        let tag_end = i + gt + 1;
        let inner = &html[i + 1..i + gt];

        if let Some(rest) = inner.strip_prefix('/') {
            let name = tag_name_of(rest);
            while let Some(top) = stack.pop() {
                if top == name {
                    break;
                }
            }
            i = tag_end;
            continue;
        }

        let name = tag_name_of(inner);
        if name.is_empty() {
            i = tag_end;
            continue;
        }

        if name == "script" {
            let attrs = &inner[name.len()..];
            let is_nebula = attr_value(attrs, "type")
                .map(|t| t.eq_ignore_ascii_case("nebula"))
                .unwrap_or(false);
            let (content, next) = split_raw_text(html, tag_end, "script");
            if is_nebula {
                remove.push((i, next));
                let top_level = stack
                    .iter()
                    .all(|n| n == "html" || n == "head" || n == "body");
                if top_level {
                    exec.push(ScriptBlock {
                        id: attr_value(attrs, "id").filter(|s| !s.is_empty()),
                        text: content,
                    });
                }
            }
            i = next;
            continue;
        }

        let self_closing = inner.trim_end().ends_with('/');
        if !self_closing && !VOID_ELEMENTS.contains(&name.as_str()) {
            stack.push(name.clone());
        }
        if name == "style" || name == "textarea" || name == "title" {
            let (_, next) = split_raw_text(html, tag_end, &name);
            while let Some(top) = stack.pop() {
                if top == name {
                    break;
                }
            }
            i = next;
            continue;
        }
        i = tag_end;
    }

    let mut out = String::with_capacity(html.len());
    let mut last = 0usize;
    for (s, e) in remove {
        if s < last {
            continue;
        }
        out.push_str(&html[last..s]);
        last = e;
    }
    out.push_str(&html[last..]);
    (out, exec)
}

pub(super) const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 取标签名（小写；遇空白 / / 截断）。
pub(super) fn tag_name_of(s: &str) -> String {
    let s = s.trim_start();
    let end = s
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(s.len());
    s[..end].to_ascii_lowercase()
}

/// 从 start 起取原始文本元素（script/style/textarea/title）的正文与「</name> 之后」的下标； 没有结束标签时正文取到末尾。
pub(super) fn split_raw_text(html: &str, start: usize, name: &str) -> (String, usize) {
    let rest = &html[start..];
    let needle = format!("</{}", name);
    match find_ci(rest, &needle) {
        Some(rel) => {
            let content_end = start + rel;
            let after = html[content_end..]
                .find('>')
                .map(|r| content_end + r + 1)
                .unwrap_or(html.len());
            (html[start..content_end].to_string(), after)
        }
        None => (rest.to_string(), html.len()),
    }
}

/// 大小写不敏感查找（ASCII）。
pub(super) fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=h.len() - n.len() {
        if (0..n.len()).all(|k| h[i + k].to_ascii_lowercase() == n[k].to_ascii_lowercase()) {
            return Some(i);
        }
    }
    None
}

/// 取标签属性值（支持 a="x" / a='x' / a=x，大小写不敏感）。
pub(super) fn attr_value(attrs: &str, name: &str) -> Option<String> {
    let pattern = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
        regex::escape(name)
    );
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(attrs)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| m.as_str().to_string())
}
