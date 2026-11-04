use serde::{Deserialize, Serialize};

use crate::syntax::AssignOp;
use crate::util::val_text_test;

const IR_INDENT: &str = "    ";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ir {
    #[serde(default)]
    pub header: Vec<IrStmt>,
    #[serde(default)]
    pub entries: Vec<IrEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IrEntry {
    pub kind: String,
    pub name: String,
    #[serde(
        rename = "className",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub class_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    #[serde(default)]
    pub body: Vec<IrStmt>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IrStmt {
    pub t: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub v: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub op: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cond: String,
    #[serde(rename = "do", default, skip_serializing_if = "Vec::is_empty")]
    pub do_: Vec<IrStmt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elifs: Vec<IrIfBranch>,
    #[serde(rename = "else", default, skip_serializing_if = "Vec::is_empty")]
    pub else_: Vec<IrStmt>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expr: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<IrCase>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub def: Vec<IrStmt>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub var: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub count: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub val: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sep: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<IrStmt>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IrCase {
    pub v: String,
    #[serde(default)]
    pub body: Vec<IrStmt>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IrIfBranch {
    pub cond: String,
    #[serde(default)]
    pub body: Vec<IrStmt>,
}

/// 赋值操作符 → 冒号后缀（赋值 名:值 / 追加 名+:值 / 文本追加 名+::值 / 相减 名-:值 / 原样 名::值）。
fn assign_suffix(op: &str) -> &'static str {
    match op {
        "set" => ":",
        "add" => "+:",
        "addRaw" => "+::",
        "sub" => "-:",
        "raw" => "::",
        _ => ":",
    }
}

/// 循环语句的 `var ` 前缀（`mode=var` 表示循环变量回写外层作用域）。
fn loop_decl_prefix(s: &IrStmt) -> &'static str {
    if s.mode == "var" {
        "var "
    } else {
        ""
    }
}

/// 剥掉循环框头的 `var ` 标记：返回（是否 var, 去掉标记的框头）。
///
/// 归一化后的框头把标记写在最前面（`LOOP_OPEN + var i=3` / `EACH_OPEN + var k,v=data`），
/// 未归一化的原始行则写在框头之前（`var 循环:i=3`），这里两种都接受。
fn split_ir_loop_decl(open: &str) -> (bool, String) {
    for marker in [
        crate::syntax::FOREVER_OPEN,
        crate::syntax::LOOP_OPEN,
        crate::syntax::EACH_OPEN,
    ] {
        if let Some(rest) = open.strip_prefix(marker) {
            if let Some(rest) = rest.strip_prefix("var ") {
                return (true, format!("{marker}{rest}"));
            }
            return (false, open.to_string());
        }
    }
    if let Some(rest) = open.strip_prefix("var ") {
        (true, rest.to_string())
    } else if let Some(rest) = open.strip_prefix("let ") {
        (false, rest.to_string())
    } else {
        (false, open.to_string())
    }
}

/// IRToNebula：把 IR 序列化为 .n 源码。
pub fn ir_to_nebula(ir: &Ir) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !ir.header.is_empty() {
        lines.extend(stmts_to_lines(&ir.header, 0));
        lines.push(String::new());
    } else if !ir.entries.is_empty() {
        lines.push(String::new());
    }
    for (i, e) in ir.entries.iter().enumerate() {
        lines.push(entry_trigger(e));
        lines.extend(stmts_to_lines(&e.body, 0));
        if i < ir.entries.len() - 1 {
            lines.push(String::new());
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.join("\n") + "\n"
}

/// entryTrigger：词条触发词行（普通 / 函数 / 内部 / 类方法）。
fn entry_trigger(e: &IrEntry) -> String {
    let params = if e.rule.is_empty() {
        String::new()
    } else {
        format!(" {}", e.rule)
    };
    match e.kind.as_str() {
        "func" => format!("[函数]{}{}", e.name, params),
        "public_func" => format!("[公开函数]{}{}", e.name, params),
        "broadcast_func" => format!("[广播函数]{}{}", e.name, params),
        "inner" => format!("[内部]{}", e.name),
        "func_class" => format!("[函数:{}]{}{}", e.class_name, e.name, params),
        "inner_class" => format!("[内部:{}]{}", e.class_name, e.name),
        _ => e.name.clone(),
    }
}

/// 缩进块正文：块内空行属于块内容（见 pkg/管理面板/文档/0-词库语法/00-Nebula2.md、semantics.md），原样保留。
fn block_body(stmts: &[IrStmt], indent: usize) -> Vec<String> {
    stmts_to_lines(stmts, indent)
}

/// stmtsToLines：把语句数组序列化为行数组（indent 为缩进层数）。
fn stmts_to_lines(stmts: &[IrStmt], indent: usize) -> Vec<String> {
    let pad = IR_INDENT.repeat(indent);
    let mut lines: Vec<String> = Vec::new();
    for s in stmts {
        match s.t.as_str() {
            "output" => lines.push(format!("{}{}", pad, s.v)),
            "assign" => {
                let sfx = assign_suffix(&s.op);
                lines.push(format!("{}{}{}{}", pad, s.name, sfx, s.v));
            }
            "raw" => {
                if s.text.is_empty() {
                    lines.push(String::new());
                } else {
                    lines.push(format!("{}{}", pad, s.text));
                }
            }
            "comment" => lines.push(format!("{}// {}", pad, s.text)),
            "import" => {
                if !s.name.is_empty() {
                    lines.push(format!("{}{}:$引入 {}$", pad, s.name, s.path));
                } else {
                    lines.push(format!("{}$引入 {}$", pad, s.path));
                }
            }
            "importGlobal" => lines.push(format!("{}$引入 {}$", pad, s.path)),
            "if" => {
                if s.cond.is_empty() {
                    lines.push(format!("{}如果:", pad));
                } else {
                    lines.push(format!("{}如果:{}", pad, s.cond.trim_end_matches(':')));
                }
                // 块统一用 `结束` 收尾，正文缩进只影响排版。
                lines.extend(block_body(&s.do_, indent + 1));
                for e in &s.elifs {
                    lines.push(format!("{}否则如果:{}", pad, e.cond.trim_end_matches(':')));
                    lines.extend(block_body(&e.body, indent + 1));
                }
                if !s.else_.is_empty() {
                    lines.push(format!("{}否则", pad));
                    lines.extend(block_body(&s.else_, indent + 1));
                }
                lines.push(format!("{}结束", pad));
            }
            "match" => {
                lines.push(format!("{}匹配:{}", pad, s.expr));
                let branch_pad = IR_INDENT.repeat(indent + 1);
                for c in &s.cases {
                    lines.push(format!("{}如果:{}", branch_pad, c.v));
                    lines.extend(block_body(&c.body, indent + 2));
                }
                if !s.def.is_empty() {
                    lines.push(format!("{}否则", branch_pad));
                    lines.extend(block_body(&s.def, indent + 2));
                }
                lines.push(format!("{}结束", pad));
            }
            "loopCount" => {
                let decl = loop_decl_prefix(s);
                let head = if s.var.is_empty() {
                    format!("循环:{}", s.count)
                } else {
                    format!("循环:{}={}", s.var, s.count)
                };
                lines.push(format!("{}{}{}", pad, decl, head));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "loopRange" => {
                let decl = loop_decl_prefix(s);
                lines.push(format!("{}{}循环:{}={}~{}", pad, decl, s.var, s.from, s.to));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "loopWhile" => {
                let decl = loop_decl_prefix(s);
                lines.push(format!("{}{}条件循环:{}", pad, decl, s.cond));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "loopForever" => {
                let decl = loop_decl_prefix(s);
                let head = if s.var.is_empty() {
                    "条件循环:".to_string()
                } else {
                    format!("条件循环:{}", s.var)
                };
                lines.push(format!("{}{}{}", pad, decl, head));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "foreach" => {
                let decl = if s.kind == "var" { "var " } else { "" };
                let head = if s.mode == "kv" {
                    format!("{},{}", s.key, s.val)
                } else {
                    s.val.clone()
                };
                lines.push(format!("{}{}遍历:{}={}", pad, decl, head, s.target));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "break" => lines.push(format!("{}>中断", pad)),
            "continue" => lines.push(format!("{}>跳过", pad)),
            "return" => {
                if s.text.is_empty() {
                    lines.push(format!("{}返回", pad));
                } else {
                    lines.push(format!("{}返回 {}", pad, s.text));
                }
            }
            "stopLoop" => lines.push(format!("{}>终止循环", pad)),
            "stopForeach" => lines.push(format!("{}>终止遍历", pad)),
            "json" => {
                let kind = if s.kind == "arr" { "[]" } else { "{}" };
                lines.push(format!("{}JSON:{}={}", pad, s.name, kind));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            "kv" => lines.push(format!("{}{}{}{}", pad, s.key, s.mode, s.v)),
            "textblock" => {
                let delim = if s.kind == "raw" { "'''" } else { "\"\"\"" };
                if s.name.is_empty() {
                    lines.push(format!("{}{}{}", pad, delim, s.sep));
                } else {
                    lines.push(format!("{}{}:{}{}", pad, s.name, delim, s.sep));
                }
                lines.extend(stmts_to_lines(&s.body, indent + 1));
                lines.push(format!("{}{}", pad, delim));
            }
            "try" => {
                lines.push(format!("{}try={}:", pad, s.name));
                lines.extend(block_body(&s.body, indent + 1));
                lines.push(format!("{}结束", pad));
            }
            _ => {}
        }
    }
    lines
}

/// NebulaToIR：把 .n 词库源码反向解析为 IR。
pub fn nebula_to_ir(src: &str) -> Ir {
    let raw_lines = split_source_lines(src);
    if raw_lines.is_empty() {
        return Ir::default();
    }
    // 含块的源码统一展开后再做 IR 解析；不含块的文件保持原样。
    let lines = if crate::syntax::has_block_syntax(&raw_lines) {
        crate::syntax::expand_end_blocks(&raw_lines, &[]).0
    } else {
        raw_lines
    };

    let blank = crate::syntax::first_blank_outside_block(&lines)
        .map(|i| i as i64)
        .unwrap_or(-1);

    let mut ir = Ir::default();
    let body_start: usize;
    if blank > 0 {
        ir.header = parse_stmts(&normalize_lines(&lines[..blank as usize]));
        body_start = skip_blank_run(&lines, blank as usize);
    } else if blank == 0 {
        body_start = skip_blank_run(&lines, 0);
    } else {
        if first_head_like_line(&lines) {
            ir.header = parse_stmts(&normalize_lines(&lines));
            return ir;
        }
        body_start = 0;
    }

    ir.entries = parse_entries(&lines[body_start..]);
    ir
}

/// splitSourceLines：按行切分源码：CRLF / 单个 CR 统一为 LF，并去掉末尾空行。
fn split_source_lines(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = normalized.split('\n').map(|s| s.to_string()).collect();
    if let Some(last) = lines.last() {
        if last.is_empty() {
            lines.pop();
        }
    }
    lines
}

/// 用编译器同一套 Nebula2 归一化把缩进块改写为扁平框标记（如果:… / `LOOP_CLOSE` …），
/// 这样下面的旧式框解析（format_open / find_block_end）无需再认缩进。
fn normalize_lines(lines: &[String]) -> Vec<String> {
    if lines.is_empty() {
        return Vec::new();
    }
    crate::syntax::normalize_expanded_if(lines, &[], 1, Vec::new()).0
}

/// skipBlankRun：跳过从 i 起的连续空行，返回首个非空行下标。
fn skip_blank_run(lines: &[String], mut i: usize) -> usize {
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    i
}

/// 去掉行首空格与制表符。
fn trim_leading_blank(line: &str) -> String {
    line.trim_start_matches([' ', '\t']).to_string()
}

/// parseEntries：把正文行解析为词条列表。
fn parse_entries(lines: &[String]) -> Vec<IrEntry> {
    let mut entries: Vec<IrEntry> = Vec::new();
    for chunk in split_entry_chunks(lines) {
        // 空行切词条要在缩进信息完整的原始行上做（BlockTracker 依赖缩进）；
        // 解析单个词条前再交给编译器的同一套归一化，保证 Nebula2 缩进块被展开。
        let chunk = normalize_lines(&chunk);
        entries.extend(chunk_to_entries(&chunk));
    }
    entries
}

fn flush_chunk(chunks: &mut Vec<Vec<String>>, cur: &mut Vec<String>) {
    if !cur.is_empty() {
        chunks.push(std::mem::take(cur));
    }
}

/// splitEntryChunks：按「空行 + 多行块（#{...}# / <?n...?> / 多行注释）」把正文切成词条块。
fn split_entry_chunks(lines: &[String]) -> Vec<Vec<String>> {
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut state = "normal";
    let mut tracker = crate::syntax::BlockTracker::new();

    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();

        match state {
            "hashbrace" => {
                cur.push(raw.clone());
                if t == "}#" {
                    flush_chunk(&mut chunks, &mut cur);
                    state = "normal";
                }
                continue;
            }
            "qmark" => {
                cur.push(raw.clone());
                if t == "?>" {
                    flush_chunk(&mut chunks, &mut cur);
                    state = "normal";
                }
                continue;
            }
            "blockcomment" => {
                cur.push(raw.clone());
                if t.ends_with("*/") {
                    state = "normal";
                }
                continue;
            }
            _ => {}
        }

        if t.is_empty() {
            if tracker.is_open_at_blank(crate::syntax::next_code_line(lines, i + 1)) {
                cur.push(raw.clone());
            } else {
                flush_chunk(&mut chunks, &mut cur);
            }
            continue;
        }
        if t == "<?n" {
            cur.push(raw.clone());
            state = "qmark";
            continue;
        }
        if is_block_comment_open(t) {
            cur.push(raw.clone());
            state = "blockcomment";
            continue;
        }
        cur.push(raw.clone());
        tracker.feed_with_next(raw, crate::syntax::next_nonblank_line(lines, i + 1));
        if t.ends_with(" #{") {
            state = "hashbrace";
        }
    }
    flush_chunk(&mut chunks, &mut cur);
    chunks
}

/// chunkToEntries：把一个词条块切成条目：块首的纯注释行单独成条， 其余以首个非注释行作为触发词。
fn chunk_to_entries(chunk: &[String]) -> Vec<IrEntry> {
    if chunk.is_empty() {
        return Vec::new();
    }
    let j = first_non_comment_line(chunk);
    if j < 0 {
        return vec![comment_entry(chunk)];
    }
    let j = j as usize;
    if j > 0 {
        let mut out = vec![comment_entry(&chunk[..j])];
        out.extend(build_entry_from_chunk(&chunk[j..]));
        return out;
    }
    build_entry_from_chunk(chunk)
}

/// firstNonCommentLine：返回块内首个非注释行的下标（整块都是注释行时返回 -1）。
fn first_non_comment_line(chunk: &[String]) -> i32 {
    let mut i = 0usize;
    while i < chunk.len() {
        let t = chunk[i].trim().to_string();
        if !is_comment_line(&t) {
            return i as i32;
        }
        if is_block_comment_open(&t) {
            while i < chunk.len() && !chunk[i].trim().contains("*/") {
                i += 1;
            }
            if i >= chunk.len() {
                return -1;
            }
        }
        i += 1;
    }
    -1
}

/// commentEntry：把一段纯注释行转成词条：首行作触发词（原样输出），其余行按注释语句解析。
fn comment_entry(lines: &[String]) -> IrEntry {
    if lines.is_empty() {
        return IrEntry {
            kind: "normal".to_string(),
            ..Default::default()
        };
    }
    let body: Vec<IrStmt> = lines[1..]
        .iter()
        .map(|l| comment_stmt_of(&trim_leading_blank(l)))
        .collect();
    IrEntry {
        kind: "normal".to_string(),
        name: trim_leading_blank(&lines[0]),
        body,
        ..Default::default()
    }
}

/// commentStmtOf：注释行 → IR 语句（// 形式转 comment，其余如 /* */ 转 raw 原样保留）。
fn comment_stmt_of(line: &str) -> IrStmt {
    if let Some(rest) = line.strip_prefix("// ") {
        return IrStmt {
            t: "comment".to_string(),
            text: rest.to_string(),
            ..Default::default()
        };
    }
    IrStmt {
        t: "raw".to_string(),
        text: line.to_string(),
        ..Default::default()
    }
}

/// isCommentLine：判断是否为注释行（// 、/*、*/ 开头）。
fn is_comment_line(t: &str) -> bool {
    t.starts_with("//") || t.starts_with("/*") || t.starts_with("*/")
}

/// isBlockCommentOpen：判断是否为「未在本行闭合的跨行注释起始行」。
fn is_block_comment_open(t: &str) -> bool {
    let t2 = t.trim_start_matches([' ', '\t']);
    t2.starts_with("/*") && !t2[2..].contains("*/")
}

/// buildEntryFromChunk：由词条块生成词条：首行是触发词，其余行为正文。
fn build_entry_from_chunk(chunk: &[String]) -> Vec<IrEntry> {
    if chunk.is_empty() {
        return Vec::new();
    }
    let trigger = trim_leading_blank(&chunk[0]);
    let (kind, class_name, name, rule) = parse_entry_trigger(&trigger);
    vec![IrEntry {
        kind,
        class_name,
        name,
        rule,
        body: parse_stmts(&chunk[1..]),
    }]
}

/// parseEntryTrigger：解析触发词行的 [类别] 前缀。
fn parse_entry_trigger(line: &str) -> (String, String, String, String) {
    let t = trim_leading_blank(line);
    if !t.starts_with('[') {
        return ("normal".to_string(), String::new(), t, String::new());
    }
    let end = match t.find(']') {
        Some(e) if e > 1 => e,
        _ => return ("normal".to_string(), String::new(), t, String::new()),
    };
    let tag = &t[1..end];
    let rest = &t[end + 1..];
    let mut category = tag.to_string();
    let mut class = String::new();
    if let Some(idx) = tag.find(':') {
        category = tag[..idx].to_string();
        class = tag[idx + 1..].to_string();
    }
    match normalize_trigger_category(&category).as_str() {
        "函数" => {
            let (name, rule) = split_name_params(rest);
            if !class.is_empty() {
                return ("func_class".to_string(), class, name, rule);
            }
            ("func".to_string(), String::new(), name, rule)
        }
        "公开函数" => {
            let (name, rule) = split_name_params(rest);
            if !class.is_empty() {
                return ("func_class".to_string(), class, name, rule);
            }
            ("public_func".to_string(), String::new(), name, rule)
        }
        "广播函数" => {
            let (name, rule) = split_name_params(rest);
            if !class.is_empty() {
                return ("broadcast_func".to_string(), class, name, rule);
            }
            ("broadcast_func".to_string(), String::new(), name, rule)
        }
        "内部" => {
            if !class.is_empty() {
                return (
                    "inner_class".to_string(),
                    class,
                    rest.to_string(),
                    String::new(),
                );
            }
            (
                "inner".to_string(),
                String::new(),
                rest.to_string(),
                String::new(),
            )
        }
        _ => ("normal".to_string(), String::new(), t, String::new()),
    }
}

/// 拆出 名称 参数1 参数2 里的参数；名称是第一个词（` #{` 紧跟名称）。
fn split_name_params(rest: &str) -> (String, String) {
    let (clean, _) = crate::syntax::split_return_annotation(rest);
    let (body, tail) = match clean.strip_suffix(" #{") {
        Some(b) => (b.trim_end(), " #{"),
        None => (clean.as_str(), ""),
    };
    let body = body.trim_start();
    let mut parts = body.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("").trim_end();
    let rule = parts.next().unwrap_or("").trim();
    (format!("{}{}", name, tail), rule.to_string())
}

/// normalizeTriggerCategory：把触发词类别缩写归一为全称。
fn normalize_trigger_category(category: &str) -> String {
    match category {
        "F" | "f" => "函数".to_string(),
        "G" | "g" => "公开函数".to_string(),
        "L" | "l" => "内部".to_string(),
        _ => category.to_string(),
    }
}

/// parseStmts：把若干行解析为语句列表。
fn parse_stmts(lines: &[String]) -> Vec<IrStmt> {
    parse_stmts_ctx(lines, false)
}

/// parseStmtsCtx：解析语句列表；in_json 表示当前处于 JSON 框内（此时「键=值 / 键:=值」按 kv 处理）。
fn parse_stmts_ctx(lines: &[String], in_json: bool) -> Vec<IrStmt> {
    let mut out: Vec<IrStmt> = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let raw = &lines[i];
        let t = trim_leading_blank(raw);

        if t.trim().is_empty() {
            out.push(IrStmt {
                t: "raw".to_string(),
                ..Default::default()
            });
            i += 1;
            continue;
        }

        if is_block_comment_open(&t) {
            let mut j = i + 1;
            while j < lines.len() && !trim_leading_blank(&lines[j]).contains("*/") {
                j += 1;
            }
            if j >= lines.len() {
                j = lines.len() - 1;
            }
            append_raw(&mut out, lines, i, j);
            i = j + 1;
            continue;
        }

        if if_header_cond(&t).is_some() {
            if let Some((s, end)) = parse_if_chain(lines, i) {
                out.push(s);
                i = end + 1;
                continue;
            }
        }

        if let Some(f) = format_open(&t) {
            let end = find_block_end(lines, i);
            if end > i as i32 {
                let endu = end as usize;
                match build_block_stmt(&f, lines, i, endu) {
                    Some(s) => out.push(s),
                    None => append_raw(&mut out, lines, i, endu),
                }
                i = endu + 1;
                continue;
            }
        }

        if in_json {
            if let Some(s) = kv_stmt(&t) {
                out.push(s);
                i += 1;
                continue;
            }
        }

        out.push(leaf_stmt(&t));
        i += 1;
    }
    out
}

/// 判断块条件头：`如果:条件` → 条件文本；裸 `如果:` 返回空串。
/// 结尾冒号写法已移除，带结尾冒号时返回 None。
fn if_header_cond(line: &str) -> Option<String> {
    let rest = line.strip_prefix("如果:")?;
    let cond = rest.trim();
    if cond.ends_with(':') {
        return None;
    }
    Some(cond.to_string())
}

/// 否则如果头：`否则如果:条件` → 条件文本；带结尾冒号时返回 None。
fn else_if_header_cond(line: &str) -> Option<String> {
    let rest = line.strip_prefix("否则如果:")?;
    let cond = rest.trim();
    (!cond.is_empty() && !cond.ends_with(':')).then(|| cond.to_string())
}

/// 否则分支：只认扁平写法 `否则`。
fn is_else_header(line: &str) -> bool {
    line == "否则"
}

/// 找扁平化 if 链的配对的 `如果尾`：嵌套 if 递归跳过，其它框交给 find_block_end 整体跳过。
fn find_if_end(lines: &[String], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < lines.len() {
        let t = trim_leading_blank(&lines[i]);
        if t == "如果尾" {
            return Some(i);
        }
        if if_header_cond(&t).is_some() {
            i = find_if_end(lines, i)? + 1;
            continue;
        }
        if format_open(&t).is_some() {
            let end = find_block_end(lines, i);
            if end > i as i32 {
                i = end as usize + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// 把归一化后的扁平 if 链（如果:… / 否则如果:… / 否则 / 如果尾）解析成一条 if 语句。
///
/// 嵌套 if 与循环 / 匹配 / try / JSON / 文本框等框整段原样收进当前分支，交给 parse_stmts 递归解析；
/// 这样各分支的 `否则` 不会被误当成外层分支。
fn parse_if_chain(lines: &[String], start: usize) -> Option<(IrStmt, usize)> {
    let first = if_header_cond(&trim_leading_blank(&lines[start]))?;
    let mut parts: Vec<(Option<String>, Vec<String>)> = vec![(Some(first), Vec::new())];
    let mut i = start + 1;
    while i < lines.len() {
        let t = trim_leading_blank(&lines[i]);
        if t == "如果尾" {
            let (cond, body) = &parts[0];
            let mut s = IrStmt {
                t: "if".to_string(),
                cond: cond.clone().unwrap_or_default(),
                do_: parse_stmts(body),
                ..Default::default()
            };
            for (cond, body) in parts.iter().skip(1) {
                match cond {
                    Some(c) => s.elifs.push(IrIfBranch {
                        cond: c.clone(),
                        body: parse_stmts(body),
                    }),
                    None => s.else_ = parse_stmts(body),
                }
            }
            return Some((s, i));
        }
        if if_header_cond(&t).is_some() {
            let end = find_if_end(lines, i)?;
            parts.last_mut()?.1.extend_from_slice(&lines[i..=end]);
            i = end + 1;
            continue;
        }
        if let Some(c) = else_if_header_cond(&t) {
            if parts.iter().any(|(c, _)| c.is_none()) {
                return None;
            }
            parts.push((Some(c), Vec::new()));
            i += 1;
            continue;
        }
        if is_else_header(&t) {
            if parts.iter().any(|(c, _)| c.is_none()) {
                return None;
            }
            parts.push((None, Vec::new()));
            i += 1;
            continue;
        }
        if format_open(&t).is_some() {
            let end = find_block_end(lines, i);
            if end > i as i32 {
                parts
                    .last_mut()?
                    .1
                    .extend_from_slice(&lines[i..=end as usize]);
                i = end as usize + 1;
                continue;
            }
        }
        parts.last_mut()?.1.push(lines[i].clone());
        i += 1;
    }
    None
}

/// appendRaw：把 lines[from..=to] 逐行原样追加为 raw 语句。
fn append_raw(out: &mut Vec<IrStmt>, lines: &[String], from: usize, to: usize) {
    for k in from..=to {
        out.push(IrStmt {
            t: "raw".to_string(),
            text: trim_leading_blank(&lines[k]),
            ..Default::default()
        });
    }
}

/// ValTextKeyScan：按变量名规则扫描 text 开头的键名，返回键名及紧随其后的剩余部分。
fn val_text_key_scan(text: &str) -> (String, String) {
    let i = crate::util::scan_key_prefix(text);
    (text[..i].to_string(), text[i..].to_string())
}

/// kvStmt：把 JSON 框内的「键=值 / 键:=值」解析为 kv 语句。
fn kv_stmt(t: &str) -> Option<IrStmt> {
    let (key, rest) = val_text_key_scan(t);
    if key.is_empty() {
        return None;
    }
    if let Some(v) = rest.strip_prefix(":=") {
        return Some(IrStmt {
            t: "kv".to_string(),
            key,
            mode: ":=".to_string(),
            v: v.to_string(),
            ..Default::default()
        });
    }
    if let Some(v) = rest.strip_prefix('=') {
        return Some(IrStmt {
            t: "kv".to_string(),
            key,
            mode: "=".to_string(),
            v: v.to_string(),
            ..Default::default()
        });
    }
    None
}

/// leafStmt：把单行解析为语句：识别赋值、引入、动作、注释等， 无法识别的行降级为 output（原样输出文本），保证内容不丢。
fn leaf_stmt(t: &str) -> IrStmt {
    if t.trim().is_empty() {
        return IrStmt {
            t: "raw".to_string(),
            ..Default::default()
        };
    }
    if t == "}#" || t == "<?n" || t == "?>" {
        return raw_stmt(t);
    }
    if t.starts_with("/*") || t.starts_with("*/") {
        return raw_stmt(t);
    }
    if let Some(rest) = t.strip_prefix("// ") {
        return IrStmt {
            t: "comment".to_string(),
            text: rest.to_string(),
            ..Default::default()
        };
    }
    if t.starts_with("//") {
        return raw_stmt(t);
    }
    for p in ["如果:", "否则如果:", "否则", "如果尾", "#:"] {
        if t.starts_with(p) {
            return raw_stmt(t);
        }
    }
    if crate::syntax::python_if_header(t).is_some()
        || crate::syntax::python_elif_header(t).is_some()
        || crate::syntax::python_else_header(t).is_some()
        || crate::syntax::python_block_header(t).is_some()
    {
        return raw_stmt(t);
    }
    if let Some(rest) = t.strip_prefix("$引入 ") {
        if let Some(p) = rest.strip_suffix('$') {
            if !p.is_empty() && p == p.trim() {
                return IrStmt {
                    t: "import".to_string(),
                    path: p.to_string(),
                    ..Default::default()
                };
            }
        }
    }
    if let Some(idx) = t.find(":$引入 ") {
        if idx > 0 && t.ends_with('$') {
            let name = &t[..idx];
            let p = &t[idx + ":$引入 ".len()..t.len() - 1];
            if name == name.trim() && !p.is_empty() && p == p.trim() {
                return IrStmt {
                    t: "import".to_string(),
                    name: name.to_string(),
                    path: p.to_string(),
                    ..Default::default()
                };
            }
        }
    }
    if crate::syntax::is_call_line(t) {
        return raw_stmt(t);
    }
    match t {
        ">中断" | "break" => return simple_stmt("break"),
        ">跳过" => return simple_stmt("continue"),
        "返回" | "return" => return simple_stmt("return"),
        ">终止循环" => return simple_stmt("stopLoop"),
        ">终止遍历" => return simple_stmt("stopForeach"),
        _ => {}
    }
    if let Some(rest) = t
        .strip_prefix("返回 ")
        .or_else(|| t.strip_prefix("return "))
    {
        return IrStmt {
            t: "return".to_string(),
            text: rest.to_string(),
            ..Default::default()
        };
    }
    let (op, key, val) = val_text_test(t);
    if let Some(op) = op {
        if !key.is_empty() {
            return match op {
                AssignOp::Dec => assign_named(key, "sub", val),
                AssignOp::Inc => assign_named(key, "add", val),
                AssignOp::IncRawText => assign_named(key, "addRaw", val),
                AssignOp::RawText => assign_named(key, "raw", val),
                AssignOp::Value => assign_named(key, "set", val),
                _ => raw_stmt(t),
            };
        }
    }
    IrStmt {
        t: "output".to_string(),
        v: t.to_string(),
        ..Default::default()
    }
}

fn raw_stmt(text: &str) -> IrStmt {
    IrStmt {
        t: "raw".to_string(),
        text: text.to_string(),
        ..Default::default()
    }
}

fn simple_stmt(t: &str) -> IrStmt {
    IrStmt {
        t: t.to_string(),
        ..Default::default()
    }
}

fn assign_named(name: String, op: &str, v: String) -> IrStmt {
    IrStmt {
        t: "assign".to_string(),
        name,
        op: op.to_string(),
        v,
        ..Default::default()
    }
}

#[derive(Debug, Clone, Default)]
struct FormatFrame {
    kind: String,
    leaf: bool,
    #[allow(dead_code)]
    json: String,
    depth: i32,
}

fn frame(kind: &str, leaf: bool) -> FormatFrame {
    FormatFrame {
        kind: kind.to_string(),
        leaf,
        json: String::new(),
        depth: 0,
    }
}

/// formatOpen：识别「框开启」行。
fn format_open(line: &str) -> Option<FormatFrame> {
    let nbytes = line.len();
    if nbytes > crate::syntax::MATCH_OPEN.len() && line.starts_with(crate::syntax::MATCH_OPEN) {
        return Some(frame("match", false));
    }
    if line.starts_with(crate::syntax::FOREVER_OPEN) {
        return Some(frame("for", false));
    }
    if line.starts_with(crate::syntax::LOOP_OPEN) {
        return Some(frame("for", false));
    }
    if line.starts_with(crate::syntax::EACH_OPEN) {
        return Some(frame("foreach", false));
    }
    if line.starts_with("\"\"\"") {
        return Some(frame("valText", true));
    }
    if line.starts_with("'''") {
        return Some(frame("valTextr", true));
    }
    if line == format!("{}[", crate::syntax::JSON_OPEN) {
        return Some(FormatFrame {
            kind: "newJson".to_string(),
            leaf: true,
            json: "[".to_string(),
            depth: 0,
        });
    }
    if line == format!("{}{{", crate::syntax::JSON_OPEN) {
        return Some(FormatFrame {
            kind: "newJson".to_string(),
            leaf: true,
            json: "{".to_string(),
            depth: 0,
        });
    }
    if line.starts_with(crate::syntax::JSON_OPEN) {
        return Some(frame("json", true));
    }
    if line == "#:>>>" {
        return Some(frame("valChain", true));
    }

    let (op, vk, vv) = val_text_test(line);
    if op == Some(AssignOp::Value) {
        if !vk.is_empty() && vv.starts_with(crate::syntax::FUNC_OPEN) {
            return Some(frame("func", false));
        }
        if !vk.is_empty() && vv.starts_with(crate::syntax::TRY_OPEN) {
            return Some(frame("try", false));
        }
        if vv == "{" || vv == "[" {
            if !vk.contains('.') {
                let closer_json = vv.clone();
                return Some(FormatFrame {
                    kind: "varNewJson".to_string(),
                    leaf: true,
                    json: closer_json,
                    depth: 0,
                });
            }
        } else {
            match vv.as_str() {
                ">>>" => return Some(frame("valChain", true)),
                _ => {}
            }
        }
        if vv.starts_with("\"\"\"") {
            return Some(frame("valText", true));
        }
        if vv.starts_with("'''") {
            return Some(frame("valTextr", true));
        }
    }
    None
}

/// formatBranch：判断 line 是否为栈顶框的分支行。
fn format_branch(f: &FormatFrame, line: &str) -> bool {
    match f.kind.as_str() {
        "match" => {
            let t = line.strip_prefix('>').unwrap_or(line);
            t.starts_with("如果:") || t == "否则"
        }
        _ => false,
    }
}

/// formatCloseKind：返回框关闭标记对应的框类型。
fn format_close_kind(line: &str) -> Option<&'static str> {
    if line == crate::syntax::MATCH_CLOSE {
        return Some("match");
    }
    if line == crate::syntax::FUNC_CLOSE {
        return Some("func");
    }
    if line == crate::syntax::LOOP_CLOSE {
        return Some("for");
    }
    if line == crate::syntax::EACH_CLOSE {
        return Some("foreach");
    }
    if line == crate::syntax::TRY_CLOSE {
        return Some("try");
    }
    None
}

/// formatLeafClosed：判断叶子框内的当前行是否为该框的关闭行。
fn format_leaf_closed(f: &mut FormatFrame, line: &str) -> bool {
    match f.kind.as_str() {
        "json" => line == crate::syntax::JSON_CLOSE,
        "newJson" | "varNewJson" => {
            if line.ends_with('{') || line.ends_with('[') {
                f.depth += 1;
            }
            if line == "}" || line == "]" || line == "}," || line == "]," {
                f.depth -= 1;
                if f.depth == 0 && (line == "}" || line == "]") {
                    return true;
                }
            }
            false
        }
        "valChain" => line == "<<<",
        "valText" => line == "\"\"\"",
        "valTextr" => line == "'''",
        _ => false,
    }
}

/// findBlockEnd：从 start 处的框开启行出发，返回与之配对的关闭行下标；未找到返回 -1。
fn find_block_end(lines: &[String], start: usize) -> i32 {
    let mut f = match format_open(&trim_leading_blank(&lines[start])) {
        Some(f) => f,
        None => return -1,
    };
    f.depth = 1;
    let mut stack: Vec<FormatFrame> = vec![f];

    let mut i = start + 1;
    while i < lines.len() {
        let line = trim_leading_blank(&lines[i]);
        let depth = stack.len();
        if depth == 0 {
            return (i - 1) as i32;
        }
        if stack[depth - 1].leaf {
            if format_leaf_closed(&mut stack[depth - 1], &line) {
                stack.truncate(depth - 1);
            }
            if stack.is_empty() {
                return i as i32;
            }
            i += 1;
            continue;
        }
        if let Some(kind) = format_close_kind(&line) {
            if stack[depth - 1].kind == kind {
                stack.truncate(depth - 1);
                if stack.is_empty() {
                    return i as i32;
                }
                i += 1;
                continue;
            }
        }
        if format_branch(&stack[depth - 1], &line) {
            i += 1;
            continue;
        }
        if let Some(mut nf) = format_open(&line) {
            nf.depth = 1;
            stack.push(nf);
        }
        i += 1;
    }
    -1
}

/// topLevelSplit：在顶层按 is_marker 切分段：命中行作为 marker 单独返回，不进入任何段。
fn top_level_split(
    lines: &[String],
    is_marker: &dyn Fn(&str) -> bool,
) -> (Vec<Vec<String>>, Vec<String>) {
    let mut segs: Vec<Vec<String>> = vec![Vec::new()];
    let mut markers: Vec<String> = Vec::new();
    let mut stack: Vec<FormatFrame> = Vec::new();

    for raw in lines {
        let line = trim_leading_blank(raw);
        if stack.is_empty() && is_marker(&line) {
            markers.push(line);
            segs.push(Vec::new());
            continue;
        }
        segs.last_mut().unwrap().push(raw.clone());

        let depth = stack.len();
        if depth > 0 && stack[depth - 1].leaf {
            if format_leaf_closed(&mut stack[depth - 1], &line) {
                stack.truncate(depth - 1);
            }
            continue;
        }
        if let Some(kind) = format_close_kind(&line) {
            if depth > 0 && stack[depth - 1].kind == kind {
                stack.truncate(depth - 1);
                continue;
            }
        }
        if depth > 0 && format_branch(&stack[depth - 1], &line) {
            continue;
        }
        if let Some(mut nf) = format_open(&line) {
            nf.depth = 1;
            stack.push(nf);
        }
    }
    (segs, markers)
}

/// buildBlockStmt：尝试把 lines[start..end]（含开闭标记）转成一条块语句。
fn build_block_stmt(f: &FormatFrame, lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    match f.kind.as_str() {
        "match" => build_match_stmt(lines, start, end),
        "for" => build_loop_stmt(lines, start, end),
        "foreach" => build_foreach_stmt(lines, start, end),
        "valText" => build_val_text_stmt(lines, start, end, false),
        "valTextr" => build_val_text_stmt(lines, start, end, true),
        "json" => build_json_stmt(lines, start, end),
        "try" => build_try_stmt(lines, start, end),
        _ => None,
    }
}

/// buildMatchStmt：构建匹配框语句。
fn build_match_stmt(lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    let open = trim_leading_blank(&lines[start]);
    let inner = &lines[start + 1..end];
    let (segs, markers) = top_level_split(inner, &|l: &str| {
        let t = l.strip_prefix('>').unwrap_or(l);
        t.starts_with("如果:") || t == "否则"
    });
    if !segs[0].is_empty() {
        return None;
    }

    let mut cases: Vec<IrCase> = Vec::new();
    let mut def: Vec<IrStmt> = Vec::new();
    for (i, m) in markers.iter().enumerate() {
        let body = &segs[i + 1];
        if m == "否则" {
            if i != markers.len() - 1 || !def.is_empty() || body.is_empty() {
                return None;
            }
            def = parse_stmts(body);
            continue;
        }
        if !m.starts_with("如果:") || !def.is_empty() {
            return None;
        }
        cases.push(IrCase {
            v: m["如果:".len()..].to_string(),
            body: parse_stmts(body),
        });
    }
    if cases.is_empty() && def.is_empty() {
        return None;
    }
    Some(IrStmt {
        t: "match".to_string(),
        expr: open
            .strip_prefix(crate::syntax::MATCH_OPEN)
            .unwrap_or(&open)
            .to_string(),
        cases,
        def,
        ..Default::default()
    })
}

/// buildLoopStmt：构建循环框语句（条件循环 / 次数循环 / 区间循环）。
fn build_loop_stmt(lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    let open_raw = trim_leading_blank(&lines[start]);
    let (var_scope, open) = split_ir_loop_decl(&open_raw);
    let inner = &lines[start + 1..end];

    let mut s;
    if let Some(rest) = open.strip_prefix(crate::syntax::FOREVER_OPEN) {
        let rest = rest.trim();
        if rest.is_empty() || rest.chars().all(|c| c.is_alphanumeric() || c == '_') {
            s = IrStmt {
                t: "loopForever".to_string(),
                var: rest.to_string(),
                ..Default::default()
            };
        } else {
            s = IrStmt {
                t: "loopWhile".to_string(),
                cond: rest.to_string(),
                ..Default::default()
            };
        }
    } else {
        let rest = open.strip_prefix(crate::syntax::LOOP_OPEN).unwrap_or(&open);
        if !rest.contains('=') && rest.trim().parse::<i64>().is_ok() {
            s = IrStmt {
                t: "loopCount".to_string(),
                var: String::new(),
                count: rest.trim().to_string(),
                ..Default::default()
            };
        } else {
            let Some(eq) = rest.find('=') else {
                return None;
            };
            let var_name = &rest[..eq];
            let val = &rest[eq + 1..];
            if let Some(idx) = val.find('~') {
                s = IrStmt {
                    t: "loopRange".to_string(),
                    var: var_name.to_string(),
                    from: val[..idx].to_string(),
                    to: val[idx + 1..].to_string(),
                    ..Default::default()
                };
            } else {
                s = IrStmt {
                    t: "loopCount".to_string(),
                    var: var_name.to_string(),
                    count: val.to_string(),
                    ..Default::default()
                };
            }
        }
    }
    if var_scope {
        s.mode = "var".to_string();
    }
    s.body = parse_stmts(inner);
    Some(s)
}

/// buildForeachStmt：构建遍历框语句。
fn build_foreach_stmt(lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    let open_raw = trim_leading_blank(&lines[start]);
    let (var_scope, open) = split_ir_loop_decl(&open_raw);
    let rest = open.strip_prefix(crate::syntax::EACH_OPEN).unwrap_or(&open);
    let (head, target) = rest.split_once('=')?;

    let mut s = IrStmt {
        t: "foreach".to_string(),
        target: target.to_string(),
        body: parse_stmts(&lines[start + 1..end]),
        ..Default::default()
    };
    if var_scope {
        s.kind = "var".to_string();
    }
    if let Some(c) = head.find(',') {
        let key = &head[..c];
        let val = &head[c + 1..];
        if key.is_empty() || val.is_empty() {
            return None;
        }
        s.mode = "kv".to_string();
        s.key = key.to_string();
        s.val = val.to_string();
    } else {
        s.mode = "v".to_string();
        s.val = head.to_string();
    }
    Some(s)
}

/// buildTextStmt：构建文本框语句（变量名:"""分隔符 … """ / 变量名:'''分隔符 … '''）。
fn build_val_text_stmt(lines: &[String], start: usize, end: usize, raw: bool) -> Option<IrStmt> {
    let open = trim_leading_blank(&lines[start]);
    let delim = if raw { "'''" } else { "\"\"\"" };
    let (op, name, val) = val_text_test(&open);
    if op != Some(AssignOp::Value) || name.is_empty() || !val.starts_with(delim) {
        return None;
    }
    Some(IrStmt {
        t: "textblock".to_string(),
        name,
        sep: val.strip_prefix(delim).unwrap_or("").to_string(),
        kind: if raw {
            "raw".to_string()
        } else {
            String::new()
        },
        body: parse_stmts(&lines[start + 1..end]),
        ..Default::default()
    })
}

/// buildTryStmt：构建测试框语句（`变量名:TRY_OPEN` ... `TRY_CLOSE`）。
fn build_try_stmt(lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    let open = trim_leading_blank(&lines[start]);
    let (op, name, val) = val_text_test(&open);
    if op != Some(AssignOp::Value) || name.is_empty() || val != crate::syntax::TRY_OPEN {
        return None;
    }
    Some(IrStmt {
        t: "try".to_string(),
        name,
        body: parse_stmts(&lines[start + 1..end]),
        ..Default::default()
    })
}

/// buildJsonStmt：构建 JSON 框语句（`JSON_OPEN + 变量名={}` / `JSON_OPEN + 变量名=[]`）。
fn build_json_stmt(lines: &[String], start: usize, end: usize) -> Option<IrStmt> {
    let open = trim_leading_blank(&lines[start]);
    let rest = open.strip_prefix(crate::syntax::JSON_OPEN).unwrap_or(&open);
    let eq = match rest.find('=') {
        Some(e) if e > 0 => e,
        _ => return None,
    };
    let name = &rest[..eq];
    let kind = match &rest[eq + 1..] {
        "{}" => "obj",
        "[]" => "arr",
        _ => return None,
    };
    Some(IrStmt {
        t: "json".to_string(),
        name: name.to_string(),
        kind: kind.to_string(),
        body: parse_stmts_ctx(&lines[start + 1..end], true),
        ..Default::default()
    })
}

/// FirstHeadLikeLine：判断「全文无空行」的文件是否应按头部初始化脚本解析。
fn first_head_like_line(lines: &[String]) -> bool {
    crate::syntax::first_head_like_line(lines)
}
