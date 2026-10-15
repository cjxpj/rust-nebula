//! 词库源码（`.n`）解析：把源码行编译为 `BuildValue`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::imports::ImportStack;
use crate::model::{BuildDic, BuildValue, BuildWarning, DicClass, MIDDLEWARE_TRIGGER};
use crate::util::val_text_test;
use crate::value::Val;

fn trim_left_ws(line: &str) -> String {
    line.trim_start_matches([' ', '\t']).to_string()
}

fn is_func_call_line(line: &str) -> bool {
    line.len() > 2 && line.starts_with('$') && line.ends_with('$')
}

fn is_head_line(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    if line.starts_with("//@") {
        return true;
    }
    if line.starts_with("#引入=") {
        return true;
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        return true;
    }
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let rest = line[idx + 1..].trim();
            if rest.starts_with("$引入 ") && rest.ends_with('$') {
                return true;
            }
        }
    }
    if is_func_call_line(line) {
        return true;
    }
    let (vt, key, _) = val_text_test(line);
    vt != 0 && !key.is_empty()
}

/// 判断「全文无空行」的文件是否应按头部初始化脚本解析。
pub fn first_head_like_line(lines: &[String]) -> bool {
    for raw in lines {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("/*")
            || (line.starts_with("//") && !line.starts_with("//@"))
        {
            continue;
        }
        if is_head_line(line) {
            return true;
        }
        return crate::ast::block_open(line).is_some();
    }
    false
}

/// 解析触发词行首的 `[]` 前缀。
/// 返回（类别、类名、参数规则、去掉前缀后的触发词）。
pub fn parse_trigger_prefix(line: &str) -> (String, String, String, String) {
    if !line.starts_with('[') {
        return (String::new(), String::new(), String::new(), line.to_string());
    }
    let end = match line.find(']') {
        Some(e) => e,
        None => return (String::new(), String::new(), String::new(), line.to_string()),
    };
    if end <= 1 {
        return (String::new(), String::new(), String::new(), line.to_string());
    }
    let mut tag = line[1..end].to_string();
    let rest = line[end + 1..].to_string();

    let mut param = String::new();
    if let Some((before, after)) = tag.split_once('=') {
        let b = before.to_string();
        let a = after.to_string();
        tag = b;
        param = a;
    }
    let (mut category, class) = match tag.split_once(':') {
        Some((b, a)) => (b.to_string(), a.to_string()),
        None => (tag.clone(), String::new()),
    };
    match category.as_str() {
        "F" | "f" => category = "函数".to_string(),
        "L" | "l" => category = "内部".to_string(),
        _ => {}
    }
    (category, class, param, rest)
}

/// 判断一行是否为词条定义行（`[函数=L]名` / `[内部]名` / `[函数:类]名` 等）。
/// 用于提示「定义被头部中间件吞并」。普通触发词名（含 `[名字]` 之类）不计为定义。
fn is_entry_definition_line(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with('[') {
        return false;
    }
    let (category, class, param, _rest) = parse_trigger_prefix(t);
    category == "函数" || category == "内部" || !class.is_empty() || (!category.is_empty() && !param.is_empty())
}

/// 解析引入行（里程碑 1 仅识别，不加载）。
pub fn parse_import_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if let Some(target) = line.strip_prefix("#引入=") {
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        return Some((String::new(), target.to_string()));
    }
    // 变量:$引入 目标$
    if let Some(idx) = line.find(':') {
        if idx > 0 {
            let name = line[..idx].trim();
            let rest = line[idx + 1..].trim();
            if !name.is_empty() && rest.starts_with("$引入 ") && rest.ends_with('$') {
                let target = rest["$引入 ".len()..rest.len() - 1].trim();
                if !target.is_empty() {
                    return Some((name.to_string(), target.to_string()));
                }
            }
        }
    }
    if line.starts_with("$引入 ") && line.ends_with('$') {
        let target = line["$引入 ".len()..line.len() - 1].trim();
        if !target.is_empty() {
            return Some((String::new(), target.to_string()));
        }
    }
    None
}

/// 类构建器。
#[derive(Default)]
struct ClassBuild {
    funcs: HashMap<String, Vec<Arc<BuildDic>>>,
}

/// 若该行开启文本框（`"""` / `'''`，可带变量名前缀），返回（定界符, 变量名）；
/// 变量名为空表示无变量名的普通输出框。
fn text_box_open(line: &str) -> Option<(&'static str, String)> {
    if line.starts_with("\"\"\"") {
        return Some(("\"\"\"", String::new()));
    }
    if line.starts_with("'''") {
        return Some(("'''", String::new()));
    }
    let (vt, vp, vs) = val_text_test(line);
    if vt == 6 {
        if vs.starts_with("\"\"\"") {
            return Some(("\"\"\"", vp));
        }
        if vs.starts_with("'''") {
            return Some(("'''", vp));
        }
    }
    None
}

/// 预扫描循环框开启行：`循环>` 必须携带 `=` 指定次数（`循环>变量=次数` / `循环>变量=起始~结束`）。
/// 不带 `=` 的 `循环>变量` 报错（死循环请写 `死循环>`）；文本框 / 块注释 / 原样块内的内容不参与校验。
fn check_loop_count_required(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
    while i < lines.len() {
        let t = lines[i].trim();
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            i += 1;
            continue;
        }
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过以免误报。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        // `判断循环>` 不是本规则的对象（它以 `循环>` 结尾，但开头不匹配）。
        if let Some(rest) = t.strip_prefix("循环>") {
            // `循环>10`：自动匹配整数次数，合法（不带 `=`）。
            if !rest.contains('=') && rest.trim().parse::<i64>().is_err() {
                warnings.push(BuildWarning {
                    line: (i + 1) as i64,
                    file: dic_path.to_string(),
                    text: "循环框缺少 `=`：必须写 `循环>变量=次数`、`循环>整数次数`（如 `循环>10`）或 `循环>变量=起始~结束`；永不自动退出的循环请改用 `死循环>` … `<循环`".to_string(),
                    level: "error".to_string(),
                });
            }
        }
        i += 1;
    }
}

/// 报错：`$...$` 函数段未闭合（缺少结尾 `$`）。
///
/// 未闭合时引擎会把该段整体当作普通文本原样输出（如 `元素:$取前字符 1 %元素%$` 漏掉结尾 `$`
/// 后 `%元素首%` 会变成字面量），极易造成「函数没执行」的隐性 bug，故编译期直接报错。
///
/// 跳过：块注释、行注释整行、`#{`…`}#` 运行块、文本框（`"""` / `'''`）内容；
/// 且仅当未配对的 `$` 后面紧跟「函数名首字符」（非空白、非数字）时才判定，避免把
/// `价格:$100`、`发送 $ 符号` 这类普通文本误判为调用段。
fn check_unclosed_dollar(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    let mut in_comment = false;
    let mut in_runall = false;
    while i < lines.len() {
        let t = lines[i].trim();
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            i += 1;
            continue;
        }
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        if t.starts_with("//") {
            i += 1;
            continue;
        }
        // 文本框（`"""` / `'''`）内容按字面处理，整段跳过。
        if let Some((delim, _)) = text_box_open(t) {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim() != delim {
                j += 1;
            }
            i = j + 1;
            continue;
        }
        if has_unclosed_dollar(t) {
            warnings.push(BuildWarning {
                line: (i + 1) as i64,
                file: dic_path.to_string(),
                text: "`$...$` 未闭合（缺少结尾 `$`）：该段会被当作普通文本原样输出、函数不会执行；请补上结尾 `$`".to_string(),
                level: "error".to_string(),
            });
        }
        i += 1;
    }
}

/// 文本里是否存在「未配对的 `$`」且其后紧跟疑似函数名首字符。
/// 转义判定与 [`crate::interp`] 的 `find_unescaped` 一致：前置连续反斜杠为**偶数**才算未转义。
fn has_unclosed_dollar(s: &str) -> bool {
    let b = s.as_bytes();
    let mut count = 0usize;
    let mut callable = false;
    for i in 0..b.len() {
        if b[i] != b'$' {
            continue;
        }
        let mut bs = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs % 2 != 0 {
            continue; // `\$` 转义
        }
        count += 1;
        if let Some(&n) = b.get(i + 1) {
            if !n.is_ascii_whitespace() && !n.is_ascii_digit() && n != b'$' && n != b'\\' {
                callable = true;
            }
        }
    }
    count % 2 == 1 && callable
}

/// 预扫描文本框块：内容本身是合法 JSON 对象/数组时给出告警，建议改用新建 JSON 框
/// （`变量:{` / `变量:[` … `}` / `]`）。仅针对赋值形式（带变量名）：无变量名的输出框
/// 换成 JSON 框后不再输出，语义不同，不提示。
fn warn_text_box_json(lines: &[String], dic_path: &str, warnings: &mut Vec<BuildWarning>) {
    let mut i = 0usize;
    // 块注释与原样块（`… #{`…`}#`）内的 `"""` / `'''` 不是文本框，整段跳过以免误报。
    let mut in_comment = false;
    let mut in_runall = false;
    while i < lines.len() {
        let t = lines[i].trim();
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if t.starts_with("/*") {
            if !t.contains("*/") {
                in_comment = true;
            }
            i += 1;
            continue;
        }
        if in_runall {
            if t == "}#" {
                in_runall = false;
            }
            i += 1;
            continue;
        }
        if t.ends_with("#{") {
            in_runall = true;
            i += 1;
            continue;
        }
        let Some((delim, var_name)) = text_box_open(t) else {
            i += 1;
            continue;
        };
        let start = i;
        let mut content: Vec<String> = Vec::new();
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim() != delim {
            content.push(lines[j].trim().to_string());
            j += 1;
        }
        let closed = j < lines.len();
        if closed && !var_name.is_empty() && !content.is_empty() {
            let joined = content.join("\n");
            // 含 `%变量%` / `$函数$` 时文本框会插值/执行，而 JSON 框按字面解析，语义不同，不提示。
            if !joined.contains('%') && !joined.contains('$') {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined) {
                    if v.is_object() || v.is_array() {
                        let (open, close) = if v.is_array() { ("[", "]") } else { ("{", "}") };
                        let head = format!("{}:{}", var_name, open);
                        warnings.push(BuildWarning {
                            line: (start + 1) as i64,
                            file: dic_path.to_string(),
                            text: format!(
                                "文本框内容是一段合法 JSON，建议改用新建 JSON 框（`{}` … `{}`）直接书写，更直观且不用手工拼 JSON 文本",
                                head, close
                            ),
                            level: "warning".to_string(),
                        });
                    }
                }
            }
        }
        i = if closed { j + 1 } else { lines.len() };
    }
}

/// 编译词库源码为 `BuildValue`。
pub fn build_dic(dic_path: &str, lines: &[String]) -> BuildValue {
    let mut warnings: Vec<BuildWarning> = Vec::new();
    let mut stack = ImportStack::new(&crate::layout::private_root_rel(dic_path));
    let mut resources: HashMap<String, crate::value::Value> = HashMap::new();
    let once_resources: HashSet<String> = HashSet::new();
    // None=关闭；Some(once) 表示处于 //@资源(false) / //@一次性资源(true) 的多行资源块中。
    let mut resource_block: Option<bool> = None;
    let mut dic_text: Vec<Arc<BuildDic>> = Vec::new();
    let mut chajian_text: HashMap<String, Vec<Arc<BuildDic>>> = HashMap::new();
    let mut class_text: HashMap<String, ClassBuild> = HashMap::new();

    let mut dic_trigger = String::new();
    let mut dic_trigger_line: i64 = 0;
    let mut dic_texts: Vec<String> = Vec::new();
    let mut dic_text_line_nums: Vec<i64> = Vec::new();

    let mut neibu = false;
    let mut special = String::new();
    let mut build_category = String::new();

    let mut chajian = false;
    let mut runheadtext: Vec<String> = Vec::new();
    let mut runhead_line_nums: Vec<i64> = Vec::new();
    let mut runhead;
    let mut zhushi = false;
    let mut duohang = false;
    let mut class_n = String::new();
    let mut f_run_all = false;
    let mut suojin = false;
    let mut f_header_name = String::new();
    let mut f_param_rule = String::new();

    let mut pending_comment: Vec<String> = Vec::new();
    let mut current_func_desc = String::new();

    let lines_num = lines.len().saturating_sub(1);

    // 头部区域判定
    let mut has_blank = false;
    runhead = false;
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() {
            has_blank = true;
            runhead = i > 0;
            break;
        }
    }
    if !has_blank && first_head_like_line(lines) {
        runhead = true;
    }

    // 告警：头部（首个空行之前）内若出现词条定义行（[函数]/[内部]/[类…]），该定义会被并入
    // 头部中间件、不会被注册为独立词条。此处额外给出编译期告警，
    // 便于排查「函数未注册」类问题。
    if runhead {
        let mut in_block = false;
        for (i, raw) in lines.iter().enumerate() {
            let t = raw.trim();
            if t.is_empty() {
                break;
            }
            if in_block {
                if t.contains("*/") {
                    in_block = false;
                }
                continue;
            }
            if t.starts_with("/*") {
                if !t.contains("*/") {
                    in_block = true;
                }
                continue;
            }
            if t.starts_with("//") {
                continue;
            }
            if is_entry_definition_line(raw) {
                warnings.push(BuildWarning {
                    line: (i + 1) as i64,
                    file: dic_path.to_string(),
                    text: "词条定义位于文件头部（首个空行之前），会被并入 _中间件 而不注册为独立词条；如需注册为词条，请在文件开头留一个空行".to_string(),
                    level: "warning".to_string(),
                });
            }
        }
    }

    // 告警：文本框（`"""` / `'''`）内容若是合法 JSON 对象/数组，建议改用新建 JSON 框。
    warn_text_box_json(lines, dic_path, &mut warnings);

    // 报错：`循环>` 必须携带 `=` 指定次数（不带 `=` 的死循环已禁止）。
    check_loop_count_required(lines, dic_path, &mut warnings);

    // 报错：`$...$` 函数段未闭合（缺结尾 `$`，会退化成普通文本）。
    check_unclosed_dollar(lines, dic_path, &mut warnings);

    for dic_i in 0..lines.len() {
        let mut line = lines[dic_i].clone();
        if !line.is_empty() && !suojin {
            line = trim_left_ws(&line);
        }

        // 块注释
        if zhushi {
            if line.ends_with("*/") {
                zhushi = false;
                let content = line[..line.len() - 2].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            } else {
                let content = line.trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }
        if line.starts_with("/*") {
            if let Some(idx) = line[2..].find("*/") {
                let content = line[2..2 + idx].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            } else {
                zhushi = true;
                let content = line[2..].trim();
                if !content.is_empty() {
                    pending_comment.push(content.to_string());
                }
            }
            continue;
        }

        // 多行 //@资源 / //@一次性资源 块：指令单独一行后，后续「变量名:路径」行逐个声明资源。
        if let Some(once) = resource_block {
            if line.is_empty() || line.starts_with("//") {
                resource_block = None;
            } else if let Some((name, rel)) = line.split_once(':') {
                let name = name.trim().to_string();
                let rel = rel.trim().to_string();
                if let Err(e) = stack.load_resource(dic_path, &name, &rel, &mut resources, once) {
                    warnings.push(BuildWarning {
                        line: (dic_i + 1) as i64,
                        file: dic_path.to_string(),
                        text: format!("资源加载失败：{}", e),
                        level: "error".to_string(),
                    });
                }
                continue;
            } else {
                resource_block = None;
            }
        }

        // 注释行与预编译指令
        if line.len() > 2 && line.starts_with("//") {
            match line.as_str() {
                "//@关闭缩进" => suojin = true,
                "//@启用缩进" => suojin = false,
                _ => {}
            }
            if let Some(rest) = line.strip_prefix("//@函数头=") {
                f_header_name = rest.to_string();
            }
            if line.trim() == "//@资源" || line.trim() == "//@一次性资源" {
                resource_block = Some(line.trim() == "//@一次性资源");
            }
            if !line.starts_with("//@") {
                pending_comment.push(line[2..].trim().to_string());
            }
            continue;
        }

        // 头部区域
        if runhead {
            if let Some((var_name, target)) = parse_import_line(&line) {
                match stack.load_import(dic_path, &target, &f_header_name) {
                    Ok(li) => {
                        if !var_name.is_empty() && !li.is_dir {
                            // 赋予值形式：变量:$引入 目标$ → 导入全部函数组成包并返回实例
                            class_text.insert(
                                var_name.clone(),
                                ClassBuild {
                                    funcs: li.value.dic_funcs.clone(),
                                },
                            );
                            runheadtext.push(format!("{}:$new {}$", var_name, var_name));
                            runhead_line_nums.push((dic_i + 1) as i64);
                        } else {
                            for (k, v) in li.value.dic_funcs.iter() {
                                chajian_text
                                    .entry(k.clone())
                                    .or_default()
                                    .extend(v.iter().cloned());
                            }
                            for (k, c) in li.value.class.iter() {
                                class_text.entry(k.clone()).or_insert_with(|| ClassBuild {
                                    funcs: (*c.dic_funcs).clone(),
                                });
                            }
                            warnings.extend(li.value.warnings.iter().cloned());
                        }
                    }
                    Err(e) => warnings.push(BuildWarning {
                        line: (dic_i + 1) as i64,
                        file: dic_path.to_string(),
                        text: format!("引入失败：{}", e),
                        level: "error".to_string(),
                    }),
                }
                continue;
            }
            if line.is_empty() {
                runhead = false;
                continue;
            }
            runheadtext.push(line.clone());
            runhead_line_nums.push((dic_i + 1) as i64);
            continue;
        }

        // 正文
        if !line.is_empty() || (line.is_empty() && duohang) || (line.is_empty() && f_run_all) {
            if !dic_trigger.is_empty() {
                if f_run_all {
                    if line == "}#" {
                        f_run_all = false;
                    } else {
                        dic_texts.push(line.clone());
                        dic_text_line_nums.push((dic_i + 1) as i64);
                    }
                } else {
                    if !duohang && line == "<?n" {
                        duohang = true;
                        continue;
                    }
                    if duohang && line == "?>" {
                        duohang = false;
                    } else {
                        dic_texts.push(line.clone());
                        dic_text_line_nums.push((dic_i + 1) as i64);
                    }
                }
            } else {
                dic_trigger = line.clone();
                dic_trigger_line = (dic_i + 1) as i64;

                let (category, class, param, rest) = parse_trigger_prefix(&line);
                match category.as_str() {
                    "函数" | "私有函数" => {
                        chajian = true;
                        class_n = class;
                        build_category = category.clone();
                        f_param_rule = param;
                        dic_trigger = if !f_header_name.is_empty() {
                            format!("{}{}", f_header_name, rest)
                        } else {
                            rest
                        };
                    }
                    "内部" => {
                        neibu = true;
                        class_n = class;
                        build_category = "内部".to_string();
                        dic_trigger = rest;
                    }
                    "" => {}
                    _ => {
                        special = category.clone();
                        class_n = class;
                        build_category = category;
                        dic_trigger = rest;
                    }
                }

                if build_category == "函数" {
                    current_func_desc = pending_comment.join("\n");
                } else {
                    current_func_desc.clear();
                }
                pending_comment.clear();

                if let Some(stripped) = dic_trigger.strip_suffix(" #{") {
                    f_run_all = true;
                    dic_trigger = stripped.to_string();
                }
            }
        }

        if !dic_trigger.is_empty() {
            if line.is_empty() && f_run_all {
                continue;
            }
            if line.is_empty() && duohang {
                continue;
            }
            if line.is_empty() || dic_i == lines_num {
                let item = Arc::new(BuildDic {
                    trigger: dic_trigger.clone(),
                    text: dic_texts.clone(),
                    line_nums: dic_text_line_nums.clone(),
                    param_rule: f_param_rule.clone(),
                    desc: current_func_desc.clone(),
                    trigger_line: dic_trigger_line,
                    compiled: Arc::new(std::sync::Mutex::new(None)),
                });
                if neibu {
                    neibu = false;
                    push_func(&mut chajian_text, &mut class_text, &class_n, &build_category, item);
                } else if chajian {
                    chajian = false;
                    push_func(&mut chajian_text, &mut class_text, &class_n, &build_category, item);
                } else if !special.is_empty() {
                    special.clear();
                    push_func(&mut chajian_text, &mut class_text, &class_n, &build_category, item);
                } else {
                    dic_text.push(item);
                }
                dic_trigger.clear();
                dic_trigger_line = 0;
                class_n.clear();
                build_category.clear();
                f_param_rule.clear();
                current_func_desc.clear();
                dic_texts.clear();
                dic_text_line_nums.clear();
            }
        }
    }

    // 头部中间件
    if !runheadtext.is_empty() {
        let has_middleware = chajian_text
            .get("函数")
            .map(|v| v.iter().any(|f| f.trigger == MIDDLEWARE_TRIGGER))
            .unwrap_or(false);
        if has_middleware {
            warnings.push(BuildWarning {
                line: runhead_line_nums.first().copied().unwrap_or(0),
                file: dic_path.to_string(),
                text: "头部中间件 与 [f]_中间件 二选一：已定义 [f]_中间件，头部中间件被覆盖忽略"
                    .to_string(),
                level: "warning".to_string(),
            });
        } else {
            let head = Arc::new(BuildDic {
                trigger: MIDDLEWARE_TRIGGER.to_string(),
                text: runheadtext,
                line_nums: runhead_line_nums,
                param_rule: String::new(),
                desc: String::new(),
                trigger_line: 0,
                compiled: Arc::new(std::sync::Mutex::new(None)),
            });
            chajian_text.entry("函数".to_string()).or_default().push(head);
        }
    }

    // 自动引入库（引擎 / 插件内嵌自带库，如 `assets/lib/*.n`）：函数 / 类并入本词库，任何词库可直接调用。
    // 在最后并入 → 词库自身定义与显式 `$引入` 的同名函数优先（函数查找取首个命中）。
    for lib in crate::imports::auto_import_values() {
        for (category, funcs) in lib.dic_funcs.iter() {
            let list = chajian_text.entry(category.clone()).or_default();
            for f in funcs {
                // 库的生命周期词条（`_初始化` / `_中间件`）不并入，避免替别的词库跑初始化。
                if f.trigger == crate::model::INIT_TRIGGER || f.trigger == crate::model::MIDDLEWARE_TRIGGER
                {
                    continue;
                }
                if !list.iter().any(|x| x.trigger == f.trigger) {
                    list.push(f.clone());
                }
            }
        }
        for (name, cls) in lib.class.iter() {
            class_text.entry(name.clone()).or_insert_with(|| ClassBuild {
                funcs: (*cls.dic_funcs).clone(),
            });
        }
        // 库自身的报错（越界 / 引入失败等）透传给使用它的词库，便于排查。
        warnings.extend(lib.warnings.iter().filter(|w| w.level == "error").cloned());
    }

    // 组装 Class
    let mut class: HashMap<String, Arc<DicClass>> = HashMap::new();
    for (name, cb) in class_text {
        let local_value = Val::arc();
        // 显式携带类名（供继承/私有判定用，避免靠 dic_funcs 的 Arc 同一性反查）。
        local_value.set_class_name(Some(name.clone()));
        class.insert(
            name,
            Arc::new(DicClass {
                local_value,
                dic_funcs: Arc::new(cb.funcs),
                fn_map: Arc::new(HashMap::new()),
            }),
        );
    }

    BuildValue {
        dic: dic_text,
        dic_funcs: chajian_text,
        class,
        my_func: HashMap::new(),
        bot_imports: Vec::new(),
        warnings: {
            let mut w = warnings;
            w.extend(stack.warnings.iter().cloned());
            w.extend(stack.errors.iter().cloned());
            w
        },
        resources,
        once_resources,
        deps: stack.deps.clone(),
        dir: String::new(),
        sandbox: false,
        sandbox_funcs: HashSet::new(),
        sandbox_allow: HashSet::new(),
        in_header: std::sync::atomic::AtomicBool::new(false),
        func_index: std::sync::Mutex::new(None),
        trigger_index: std::sync::Mutex::new(None),
        class_values: std::sync::Mutex::new(None),
        callable_names: std::sync::Mutex::new(None),
        fold_env: std::sync::Mutex::new(None),
        method_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
    }
}

fn push_func(
    chajian_text: &mut HashMap<String, Vec<Arc<BuildDic>>>,
    class_text: &mut HashMap<String, ClassBuild>,
    class_n: &str,
    category: &str,
    item: Arc<BuildDic>,
) {
    if !class_n.is_empty() {
        let cb = class_text.entry(class_n.to_string()).or_default();
        cb.funcs.entry(category.to_string()).or_default().push(item);
    } else {
        chajian_text
            .entry(category.to_string())
            .or_default()
            .push(item);
    }
}
