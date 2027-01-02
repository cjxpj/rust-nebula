//! 预编译检测：vars 类规则。

use crate::lang::syntax::parse_trigger_prefix;
use crate::runtime::core::model::BuildWarning;
use std::collections::{HashMap, HashSet};

use super::calls::assigns_value;
use super::data::plain_read_target;
use super::syntax::is_empty_output_line;
use crate::lang::parser::shared::{code_lines, for_each_code_line, is_code_entry, is_library_path};
#[derive(Default)]
pub(crate) struct VarScope {
    pub(crate) names: HashSet<String>,
    pub(crate) dyn_prefixes: Vec<String>,
    pub(crate) allow_unknown: bool,
}

impl VarScope {
    fn declare(&mut self, key: &str) {
        let key = key.trim();
        if key.is_empty() || key.starts_with('.') || key.starts_with('*') || key.contains('.') {
            return;
        }
        if let Some(p) = key.find('%') {
            let prefix = key[..p].trim();
            if !prefix.is_empty() {
                self.dyn_prefixes.push(prefix.to_string());
            }
            return;
        }
        self.names.insert(key.to_string());
    }

    /// 声明 [函数]名 参数 的参数变量：命名参数与 参数1..N。
    fn declare_param_rule(&mut self, rule: &str) {
        let spec = crate::runtime::core::inputs::parse_param_spec(rule);
        for (i, p) in spec.names.iter().enumerate() {
            self.names.insert(p.name.clone());
            self.names.insert(format!("参数{}", i + 1));
        }
        if let Some(rest) = &spec.rest {
            self.names.insert(rest.name.clone());
            // 变长参数后仍可按位置读 `%参数N%`，个数由调用方决定。
            self.dyn_prefixes.push("参数".to_string());
        }
        if let Some(max) = spec.max {
            for i in 1..=max {
                self.names.insert(format!("参数{}", i));
            }
        } else if spec.names.is_empty() {
            if let Some(bound) = rule.trim().strip_suffix("..") {
                if let Ok(n) = bound.trim().parse::<usize>() {
                    for i in 1..=n {
                        self.names.insert(format!("参数{}", i));
                    }
                }
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.names.contains(name)
            || self
                .dyn_prefixes
                .iter()
                .any(|p| name.starts_with(p.as_str()))
    }
}

/// 块头保留名：如果: / 如果是: / 匹配: 等会被 lex_assign 误认成赋值。
pub(crate) fn is_block_key(key: &str) -> bool {
    matches!(
        key,
        "如果"
            | "如果是"
            | "否则如果"
            | "否则"
            | "匹配"
            | "循环"
            | "遍历"
            | "条件循环"
            | "try"
            | "执行函数"
            | "函数"
            | "测试"
    )
}

/// 循环框头里的变量声明部分：返回（框类型, 去掉声明前缀与内部标记后的头）。
pub(crate) fn loop_head_of(t: &str) -> Option<(&'static str, &str)> {
    let bare = t.strip_prefix("let ").unwrap_or(t);
    for (marker, kind) in [
        (crate::lang::syntax::LOOP_OPEN, "loop"),
        (crate::lang::syntax::EACH_OPEN, "each"),
        (crate::lang::syntax::FOREVER_OPEN, "forever"),
    ] {
        if let Some(rest) = t.strip_prefix(marker).or_else(|| bare.strip_prefix(marker)) {
            return Some((kind, rest.strip_prefix("let ").unwrap_or(rest)));
        }
    }
    for (marker, kind) in [
        ("循环:", "loop"),
        ("遍历:", "each"),
        ("条件循环:", "forever"),
    ] {
        if let Some(rest) = bare.strip_prefix(marker) {
            return Some((kind, rest.trim_end_matches(':')));
        }
    }
    None
}

/// 库作用域赋值键：`.变量:值` 或 `pub .变量:值` / `pub const .变量:值`（剥掉前导点，多值赋值按逗号拆开）。
pub(crate) fn dot_assign_keys(t: &str) -> Vec<String> {
    let a = match crate::lang::syntax::lex_dot_assign(t) {
        Some(a) => a,
        None => match crate::lang::syntax::lex_assign(t) {
            Some(a) if a.lib_scope => a,
            _ => return Vec::new(),
        },
    };
    a.key
        .split(',')
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect()
}

pub(crate) fn collect_var_scope(lines: &[String]) -> VarScope {
    let mut s = VarScope::default();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        // 变量名恰好是 `匹配` 的赋值（内部标记形态）：仍然声明该变量。
        if crate::lang::syntax::match_assign_rest(t).is_some() {
            s.declare("匹配");
        }
        if t.contains("$全局变量") || (t.contains("继承") && t.contains("$执行词库")) {
            s.allow_unknown = true;
        }
        if let Some((kind, rest)) = loop_head_of(t) {
            match kind {
                "each" => {
                    if let Some((names, _)) = rest.split_once('=') {
                        for n in names.split(',') {
                            s.declare(n);
                        }
                    }
                }
                "loop" => {
                    if let Some((name, _)) = rest.split_once('=') {
                        s.declare(name);
                    }
                }
                _ => {
                    let name = rest.trim();
                    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        s.declare(name);
                    }
                }
            }
        } else if let Some(rest) = t.strip_prefix("try=") {
            s.declare(rest.trim_end_matches(':'));
        } else if let Some(normalized) = crate::lang::syntax::indent_async_assign(t) {
            if let Some((key, _)) = normalized.split_once(':') {
                // `#:` 是匿名异步，不产生变量。
                if key.trim() != "#" {
                    s.declare(key);
                }
            }
        }
        if t.starts_with('[') {
            let (category, class, param, rest) = parse_trigger_prefix(t);
            // 类名在类内指向当前实例（`%类名.成员%`），按已知名字处理。
            if !class.is_empty() {
                s.declare(&class);
            }
            if matches!(category.as_str(), "JSON" | "公开JSON") {
                s.declare(&rest);
            }
            // `[变量]名` / `[公开变量]名`（顶层）：`%名%` 读到的是变量函数，不算未声明。
            if matches!(category.as_str(), "变量" | "公开变量") && class.is_empty() {
                s.declare(&rest);
            }
            if !param.is_empty() {
                s.declare_param_rule(&param);
            }
        }
        if let Some(rest) = t.strip_prefix("如果:") {
            // 初始化语句 `如果:赋值;条件`：初始化里声明的变量计入作用域。
            if let Some((init, _)) = crate::lang::syntax::split_if_init(rest.trim()) {
                if let Some(a) = crate::lang::syntax::lex_assign(init) {
                    if !a.key.is_empty() && !is_block_key(&a.key) {
                        for key in a.key.split(',') {
                            let key = key.trim().trim_start_matches('*');
                            if !key.is_empty() {
                                s.declare(key);
                            }
                        }
                    }
                }
            }
        }
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if !a.key.is_empty() && !is_block_key(&a.key) {
                for key in a.key.split(',') {
                    // `*变量:值` 创建 / 写入指针变量，声明的是去掉 `*` 后的变量名。
                    let key = key.trim().trim_start_matches('*');
                    if !key.is_empty() {
                        s.declare(key);
                    }
                }
            }
            // 函数框头 `变量:[函数]甲 乙:默认值 => 类型`：参数名计入作用域。
            if a.op == crate::lang::syntax::AssignOp::Value {
                let rest = a
                    .value
                    .trim()
                    .strip_prefix(crate::lang::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"));
                if let Some(rest) = rest {
                    let header = crate::lang::syntax::parse_func_box_header(rest);
                    s.declare_param_rule(&header.params);
                }
            }
        }
        for key in dot_assign_keys(t) {
            s.declare(&key);
        }
    });
    s
}

/// 系统注入 / 保留变量：不需要在词库里声明。
pub(crate) fn is_global_var(name: &str) -> bool {
    if name.starts_with('_') || name.ends_with('_') {
        return true;
    }
    if matches!(
        name,
        "本值"
            | "触发"
            | "触发词"
            | "报错"
            | "工作目录"
            | "程序目录"
            | "库目录"
            | "Class"
            | "事件"
            | "事件名"
            | "事件数据"
            | "来源"
            | "群号"
            | "QQ"
            | "昵称"
            | "主人"
            | "频道"
            | "频道私信"
            | "头像"
            | "消息"
            | "消息类型"
            | "类型"
            | "数据"
            | "内容"
            | "连接"
            | "地址"
            | "状态"
            | "当前上下文"
            | "时间"
            | "发送者"
            | "接收者"
            | "账号"
            | "群名"
            | "群主"
            | "权限"
            | "引用"
            | "图片"
            | "语音"
            | "视频"
            | "文件"
            | "卡片"
            | "合并转发"
            | "请求"
            | "响应"
            | "请求数据"
            | "响应数据"
            | "方法"
            | "路径"
            | "查询"
            | "正文"
            | "头部"
            | "Cookie"
            | "会话"
            | "用户"
            | "余额"
            | "错误"
            | "错误信息"
            | "标题"
            | "描述"
            | "版本"
            | "适配版本"
            | "本机IP"
            | "菜单"
            | "路由"
            | "接口"
            | "网站根目录"
            | "WS连接数据"
            | "响应状态"
            | "输出头部"
            | "访问数据"
            | "get"
            | "post"
            | "请求租户"
            | "请求方法"
            | "请求路径"
            | "请求体"
            | "远端地址"
            | "请求参数"
            | "路径参数"
            | "请求头"
            | "ws"
    ) {
        return true;
    }
    for prefix in ["参数", "括号", "val", "AT", "AtName", "事件", "类型"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// 从 %...% 段里取出「变量基名」；成员访问取点号前的实例名。
pub(crate) fn var_base_name(seg: &str) -> Option<&str> {
    let mut s = seg.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    while let Some(rest) = s.strip_prefix('*') {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix('&') {
        s = rest.trim();
    }
    if let Some(rest) = s.strip_prefix("TYPE@") {
        s = rest;
    }
    if let Some((base, _)) = s.split_once('.') {
        s = base.trim();
    }
    if s.is_empty() || s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !s.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(s)
}

/// 返回一行里的（字节下标, %...% 段内容）。
pub(crate) fn var_refs(line: &str) -> Vec<(usize, String)> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        let mut bs = 0usize;
        let mut j = i;
        while j > 0 && b[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 1 {
            i += 1;
            continue;
        }
        let Some(rel) = line[i + 1..].find('%') else {
            break;
        };
        let end = i + 1 + rel;
        out.push((i, line[i + 1..end].to_string()));
        i = end + 1;
    }
    out
}

/// 标记哪些行参与静态检查（未定义变量 / 函数）：头部脚本 + 代码词条正文。
pub(crate) fn static_check_lines(lines: &[String]) -> Vec<bool> {
    let head_end = crate::lang::syntax::first_blank_outside_block(lines).unwrap_or(lines.len());
    let mut out = vec![true; lines.len()];
    let mut tracker = crate::lang::syntax::BlockTracker::new();
    let mut at_entry_start = head_end < lines.len();
    let mut in_code = false;
    for (i, raw) in lines.iter().enumerate() {
        if i < head_end {
            tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, i + 1));
            continue;
        }
        let t = raw.trim();
        if t.is_empty() {
            let next = crate::lang::syntax::next_code_line(lines, i + 1);
            if next.is_some() && !tracker.is_open_at_blank(next) {
                at_entry_start = true;
                in_code = false;
                tracker = crate::lang::syntax::BlockTracker::new();
            }
            out[i] = in_code;
            continue;
        }
        if at_entry_start {
            at_entry_start = false;
            in_code = crate::lang::syntax::parse_entry_head(t).is_some_and(|h| is_code_entry(&h));
        }
        out[i] = in_code;
        tracker.feed_with_next(raw, crate::lang::syntax::next_nonblank_line(lines, i + 1));
    }
    out
}

pub(crate) fn check_undefined_vars(
    lines: &[String],
    scope: &VarScope,
    modules: &HashSet<String>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if scope.allow_unknown {
        return;
    }
    let checked = static_check_lines(lines);
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        if !checked.get(idx).copied().unwrap_or(true) {
            return;
        }
        let t = raw.trim();
        for (pos, seg) in var_refs(t) {
            let Some(name) = var_base_name(&seg) else {
                continue;
            };
            // `%库名.变量%`：库名限定读取不按本地变量检查。
            if seg.contains('.') && modules.contains(name) {
                continue;
            }
            if is_global_var(name) || scope.has(name) || !reported.insert(name.to_string()) {
                continue;
            }
            let mut msg = format!(
                "`%{}%` 在本词库内没有声明或赋值：运行期会原样输出 `%{}%`；若来自其他执行链路，请先显式赋值（引入库模块变量请写 `%库名.变量%`）",
                name, name
            );
            if let Some(near) =
                crate::lang::diagnostic::nearest_name(name, scope.names.iter().map(|s| s.as_str()))
            {
                msg.push_str(&format!("；是否想写 `%{}%`？", near));
            }
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::UNDEFINED_VAR,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + pos),
                msg,
            ));
        }
    });
}

/// 跨库读取私有库作用域变量：编译期 warning，运行期按未定义处理。
pub(crate) fn check_private_lib_var_reads(
    lines: &[String],
    source_lib: Option<&str>,
    scope: &VarScope,
    module_public: &HashMap<String, HashSet<String>>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if module_public.is_empty() {
        return;
    }
    let checked = static_check_lines(lines);
    let mut reported: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |idx, raw| {
        if !checked.get(idx).copied().unwrap_or(true) {
            return;
        }
        let t = raw.trim();
        for (pos, seg) in var_refs(t) {
            let Some((lib, var)) = seg.split_once('.') else {
                continue;
            };
            if var.is_empty() || var.contains('.') || source_lib == Some(lib) || scope.has(lib) {
                continue;
            }
            let Some(public) = module_public.get(lib) else {
                continue;
            };
            if public.contains(var) {
                continue;
            }
            let key = format!("{}.{}", lib, var);
            if !reported.insert(key.clone()) {
                continue;
            }
            let msg = format!(
                "`%{}%` 读取的是库「{}」未公开的库作用域变量「{}」：跨库读取需要在目标库写 `pub .{}:值` 声明公开（变量函数写 `[公开变量]{}`）；运行期会按未定义处理",
                key, lib, var, var, var
            );
            warnings.push(BuildWarning::new(
                crate::lang::diagnostic::code::LIB_VAR_PRIVATE,
                "warning",
                dic_path,
                (idx + 1) as i64,
                crate::lang::diagnostic::column_at(raw, raw.len() - raw.trim_start().len() + pos),
                msg,
            ));
        }
    });
}

/// 库作用域变量声明检查：`let .变量` 报错、`pub` 写法非法报错；同一文件同一变量公开与私有重复声明报错。
pub(crate) fn check_lib_var_decls(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    let is_head = |k: usize| {
        !in_text_box.get(k).copied().unwrap_or(false)
            && crate::toolkit::precompile::lint::indent_width(&lines[k]) == 0
            && crate::lang::syntax::is_any_entry_head_line(&lines[k])
    };
    let warn = |warnings: &mut Vec<BuildWarning>, idx: usize, raw: &str, msg: String| {
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::LIB_VAR_DECL,
            "error",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            msg,
        ));
    };
    let mut public: HashMap<String, usize> = HashMap::new();
    let mut private: HashMap<String, usize> = HashMap::new();
    let first_head = (0..lines.len())
        .find(|&k| is_head(k))
        .unwrap_or(lines.len());
    let init_bounds = (0..lines.len()).find_map(|k| {
        if !is_head(k) {
            return None;
        }
        crate::lang::syntax::parse_entry_head(lines[k].trim())
            .filter(|h| h.name == "初始化")
            .map(|_| {
                let end = (k + 1..lines.len())
                    .find(|&j| is_head(j))
                    .unwrap_or(lines.len());
                (k + 1, end)
            })
    });
    let in_module_decl_scope =
        |k: usize| k < first_head || init_bounds.map(|(s, e)| k >= s && k < e).unwrap_or(false);
    for (idx, raw) in lines.iter().enumerate() {
        if in_text_box.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        // `let .变量` 不支持。
        if let Some(rest) = t.strip_prefix("let ") {
            let rest = rest.trim_start();
            if rest.starts_with('.') && !rest.starts_with("..") {
                warn(
                    warnings,
                    idx,
                    raw,
                    "`let .变量` 不支持：公开库作用域变量写 `pub .变量:值`，公开常量写 `pub const .变量:值`"
                        .to_string(),
                );
            }
        }
        // 函数列表会被注入写入，只能用 `pub .变量=JSON{函数}` 公开。
        if t.starts_with("pub const ")
            && t.split_once('=')
                .is_some_and(|(_, rhs)| crate::lang::types::is_func_list_type(rhs))
        {
            warn(
                warnings,
                idx,
                raw,
                format!(
                    "公开函数列表请写 `pub .变量={}`（`pub const .` 会锁定，注入无法写入）",
                    crate::lang::types::FUNC_LIST_TYPE
                ),
            );
            continue;
        }
        // `pub` 只能用于 `pub .变量` / `pub const .变量`。
        if let Some(rest) = t.strip_prefix("pub ") {
            let rest = rest.trim_start();
            let valid = rest.starts_with('.')
                || (rest.starts_with("const ")
                    && rest["const ".len()..].trim_start().starts_with('.'));
            if !valid {
                warn(
                    warnings,
                    idx,
                    raw,
                    "`pub` 只能声明公开库变量 / 常量：写 `pub .变量:值` 或 `pub const .变量:值`"
                        .to_string(),
                );
                continue;
            }
        }
        if let Some((name, is_public)) = crate::lang::syntax::lex_func_list_decl(t) {
            if is_public {
                public.entry(name).or_insert(idx);
            } else if in_module_decl_scope(idx) {
                private.entry(name).or_insert(idx);
            }
            continue;
        }
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            let keys: Vec<String> = a
                .key
                .split(',')
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())
                .collect();
            if keys.is_empty()
                || !keys
                    .iter()
                    .all(|k| crate::runtime::core::value::is_static_var_name(k))
            {
                continue;
            }
            if a.lib_scope {
                for key in keys {
                    public.entry(key).or_insert(idx);
                }
            } else if a.decl == crate::lang::syntax::Decl::None && in_module_decl_scope(idx) {
                for key in keys {
                    private.entry(key).or_insert(idx);
                }
            }
            continue;
        }
        let dot_keys = dot_assign_keys(t);
        if !dot_keys.is_empty() && in_module_decl_scope(idx) {
            for key in dot_keys {
                private.entry(key).or_insert(idx);
            }
        }
    }
    for (name, &idx) in &public {
        if let Some(&p_idx) = private.get(name) {
            if p_idx < idx {
                let raw = lines.get(idx).map(String::as_str).unwrap_or("");
                warn(
                    warnings,
                    idx,
                    raw,
                    format!(
                        "库作用域变量「{}」不能同时以公开（`pub .{}`）和私有（`.{}` / 隐式赋值）重复声明",
                        name, name, name
                    ),
                );
            }
        }
    }
}

/// 死代码检查：赋值后从未被引用的变量报一次 warning。
pub(crate) fn check_unused_vars(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    if lines.iter().any(|l| {
        let t = l.trim();
        t.contains("$执行词库") || t.contains("$执行词库文件")
    }) {
        return;
    }
    let mut excluded: HashSet<usize> = HashSet::new();
    if is_library_path(dic_path) {
        let head_end = match crate::lang::syntax::first_blank_outside_block(lines) {
            Some(i) => i,
            None if crate::lang::syntax::first_head_like_line(lines) => lines.len(),
            None => 0,
        };
        excluded.extend(0..head_end);
        let mut in_excluded_entry = false;
        for_each_code_line(lines, |idx, raw| {
            let t = raw.trim();
            if t.starts_with('[') {
                let (category, class, _, name) = parse_trigger_prefix(t);
                let name = name.trim();
                in_excluded_entry = category == "内部"
                    || (matches!(category.as_str(), "函数" | "公开函数")
                        && class.is_empty()
                        && (name == "初始化" || name.starts_with("库初始化::")));
            }
            if in_excluded_entry {
                excluded.insert(idx);
            }
        });
    }
    let mut skip: HashSet<String> = HashSet::new();
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        if !t.starts_with('[') {
            return;
        }
        let (_, _, param, _) = parse_trigger_prefix(t);
        if !param.is_empty() {
            let spec = crate::runtime::core::inputs::parse_param_spec(&param);
            for (i, p) in spec.names.iter().enumerate() {
                skip.insert(p.name.clone());
                skip.insert(format!("参数{}", i + 1));
            }
            if let Some(rest) = &spec.rest {
                skip.insert(rest.name.clone());
            }
            if let Some(max) = spec.max {
                for i in 1..=max {
                    skip.insert(format!("参数{}", i));
                }
            }
        }
    });

    let mut first: HashMap<String, usize> = HashMap::new();
    let mut assigned: HashMap<String, usize> = HashMap::new();
    let mut in_json = false;
    for_each_code_line(lines, |idx, raw| {
        if excluded.contains(&idx) {
            return;
        }
        let t = raw.trim();
        if t.starts_with('[') {
            let (category, _, _, _) = parse_trigger_prefix(t);
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            return;
        }
        // `[JSON]` 正文的 `键=类型:默认值` / `键:默认值` 是结构体字段声明，不是变量赋值：
        // 字段只作为 JSON 键存在，不会以 `%键%` 读取，不参与只赋不读判断。
        if in_json {
            return;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            return;
        };
        // 库内（含 [JSON] 模板字段）的隐式赋值写库模块，可能被库内其它文件读取：
        // 文件级看不到跨文件引用，不做只赋不读判断；显式 let 的本地变量仍照常检查。
        if is_library_path(dic_path) && a.decl == crate::lang::syntax::Decl::None {
            return;
        }
        for key in a.key.split(',') {
            let key = key.trim();
            if key.is_empty()
                || key.starts_with('.')
                || key.starts_with('*')
                || key.contains('%')
                || key.contains('.')
                || is_block_key(key)
                || key.chars().all(|c| c.is_ascii_digit())
            {
                continue;
            }
            first.entry(key.to_string()).or_insert(idx);
            *assigned.entry(key.to_string()).or_default() += 1;
        }
    });

    let mut mentions: HashMap<String, usize> = first.keys().map(|k| (k.clone(), 0)).collect();
    let mut count_mentions = |raw: &str| {
        for tok in raw.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
            if let Some(n) = mentions.get_mut(tok) {
                *n += 1;
            }
        }
    };
    for_each_code_line(lines, |_, raw| count_mentions(raw));
    crate::lang::parser::shared::for_each_interpolated_text_line(lines, |raw| count_mentions(raw));

    let mut items: Vec<(&String, &usize)> = first.iter().collect();
    items.sort_by_key(|(_, idx)| **idx);
    for (name, idx) in items {
        if name == "_" || name == "忽" || skip.contains(name) || is_global_var(name) {
            continue;
        }
        let used = mentions.get(name).copied().unwrap_or(0);
        let declared = assigned.get(name).copied().unwrap_or(0);
        if used > declared {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::UNUSED_VAR,
            "warning",
            dic_path,
            (*idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[*idx]),
            format!(
                "`{}` 只有赋值、从未被引用：可能是死代码；若通过动态名字或其他词库读取，可忽略本提示",
                name
            ),
        ));
    }
}

/// 空变量：`x:` 只声明为空、之后再也没有赋值，后面又整行 / 整段输出 `%x%`（NEB0105）。
///
/// 这种变量不承载任何值，输出只会得到空：失败 / 无内容的分支直接写 `返回`，
/// 函数末尾直接结束即可。与 NEB0019 互补：那边管「赋了值没人读」，这里管「没人赋值却有人输出」。
/// 只看同一个词条、只看 `%x%` 独占一行（或 `返回 %x%`）的写法：`x:` 会把变量重置成空文本，
/// 同词条里没再赋非空值时，这些输出一定是空。`%x%` 当空实参（`$临时读 键 %x%$`）是另一回事，不报。
pub(crate) fn check_empty_var_reads(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut decls: Vec<(String, usize)> = Vec::new();
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::lang::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || !a.value.trim().is_empty() {
            return;
        }
        // 块头 / 动态键 / 解构写法不是普通空变量。
        for key in a.key.split(',') {
            let key = key.trim();
            if plain_read_target(key) && !is_block_key(key) {
                decls.push((key.to_string(), idx));
            }
        }
    });
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    for (name, idx) in decls {
        if name == "_" || name == "忽" || is_global_var(&name) {
            continue;
        }
        let (start, end) = entry_bounds(lines, idx);
        // 同名参数本来就能直接读取，这行空赋值只是影子变量：交给未使用检查，不在这里报。
        if entry_params(lines.get(start).map(String::as_str).unwrap_or_default())
            .iter()
            .any(|p| p == &name)
        {
            continue;
        }
        // 同一词条里重新赋过非空值（普通赋值 / 复合赋值 / 原样文本）：不是空占位。
        if (start..end).any(|k| {
            k != idx
                && !in_text_box.get(k).copied().unwrap_or(false)
                && assigns_value(lines[k].trim(), &name)
        }) {
            continue;
        }
        // 只认「整行就是 %x%」或「返回 %x%」：这才是把空值当输出用、可以直接删掉的写法。
        if !(idx + 1..end).any(|k| {
            !in_text_box.get(k).copied().unwrap_or(false)
                && is_empty_output_line(lines[k].trim(), &name)
        }) {
            continue;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::EMPTY_VAR,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(&lines[idx]),
            format!(
                "`{name}` 在本词条里只声明为空（`{name}:`）、之后没再赋值，却被整行输出：看到的永远只是空；删掉这个变量，失败 / 无内容的分支直接写 `返回`，函数末尾直接结束，需要空实参时再单独处理"
            ),
        ));
    }
}

/// 空声明紧跟同变量非空赋值（NEB0107）：
///
/// ```text
/// 文:
/// 文:$!事.发送 %类型% %请求数据%$
/// ```
///
/// 空声明只把变量重置为空、下一行立刻覆盖成非空值，中间没有任何读取，第一行是多余的预赋值。
/// 只认相邻两行（中间不隔空行 / 注释）、同缩进、两行都没有显式 `let` 声明；
/// 下一行是复合赋值（会读旧值）、或右值引用了同名变量时不报。
pub(crate) fn check_redundant_empty_decl(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    for_each_code_line(lines, |idx, raw| {
        let Some(a) = crate::lang::syntax::lex_assign(raw.trim()) else {
            return;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || !a.value.trim().is_empty() {
            return;
        }
        // 显式声明可能影响作用域（`let`），删掉这行会改语义。
        if a.decl != crate::lang::syntax::Decl::None {
            return;
        }
        let key = a.key.trim();
        if !plain_read_target(key) || is_block_key(key) || is_global_var(key) {
            return;
        }
        let Some(next) = lines.get(idx + 1) else {
            return;
        };
        let Some(b) = crate::lang::syntax::lex_assign(next.trim()) else {
            return;
        };
        if b.decl != crate::lang::syntax::Decl::None
            || b.key.trim() != key
            || b.value.trim().is_empty()
        {
            return;
        }
        // 复合赋值会读旧值；普通赋值 / 原样文本 / 实例化都会直接覆盖。
        if !matches!(
            b.op,
            crate::lang::syntax::AssignOp::Value
                | crate::lang::syntax::AssignOp::RawText
                | crate::lang::syntax::AssignOp::New
        ) {
            return;
        }
        // 右值引用同名变量（`%key%` / `%key.字段%`）：空重置会改变取值。
        if b.value.contains(&format!("%{key}")) {
            return;
        }
        // 缩进不同：下一行可能在块里（不一定执行），空重置可能是有意为之。
        if crate::lang::diagnostic::indent_column(next)
            != crate::lang::diagnostic::indent_column(raw)
        {
            return;
        }
        warnings.push(BuildWarning::new(
            crate::lang::diagnostic::code::REDUNDANT_EMPTY_DECL,
            "warning",
            dic_path,
            (idx + 1) as i64,
            crate::lang::diagnostic::indent_column(raw),
            format!(
                "`{key}:` 是多余的预赋值：下一行 `{}` 立刻覆盖成非空值，期间没有任何读取，删掉本行输出与作用域都不变",
                next.trim()
            ),
        ));
    });
}

/// `变量:""` 的双引号不是字符串语法（NEB0129）：裸赋值里双引号只是普通字符，
/// 赋的是两个引号字符，不是空文本。空值留空写 `变量:`，确实要两个引号字符写 `变量::""`。
/// `[...]` 字符串字面量、`@{}` 对象块正文与 `[JSON]` 字段默认值不检查。
pub(crate) fn check_empty_quotes_assign(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let code = code_lines(lines);
    let mut in_json = false;
    let mut data_blocks: Vec<DataBlock> = Vec::new();
    for (idx, t) in &code {
        if let Some(block) = data_blocks.last_mut() {
            if block.feed(t) {
                data_blocks.pop();
                continue;
            }
        }
        if !data_blocks.is_empty() {
            if matches!(data_blocks.last(), Some(DataBlock::Brace(_))) {
                if let Some(nested) = data_block_open(t) {
                    data_blocks.push(nested);
                }
            }
            continue;
        }
        if t.starts_with('[') {
            let (category, _, _, _) = crate::lang::syntax::parse_trigger_prefix(t);
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            continue;
        }
        if let Some(block) = data_block_open(t) {
            data_blocks.push(block);
            continue;
        }
        if in_json {
            continue;
        }
        let Some(a) = crate::lang::syntax::lex_assign(t) else {
            continue;
        };
        if a.op != crate::lang::syntax::AssignOp::Value || a.value.trim() != "\"\"" {
            continue;
        }
        let key = a.key.trim();
        if key.is_empty() || is_block_key(key) {
            continue;
        }
        let raw = &lines[*idx];
        let col = raw
            .rfind("\"\"")
            .map(|p| crate::lang::diagnostic::column_at(raw, p))
            .unwrap_or_else(|| crate::lang::diagnostic::indent_column(raw));
        let empty_form = t.strip_suffix("\"\"").unwrap_or(t).trim_end();
        warnings.push(
            BuildWarning::new(
                crate::lang::diagnostic::code::EMPTY_QUOTES_ASSIGN,
                "warning",
                dic_path,
                (*idx + 1) as i64,
                col,
                format!(
                    "`{t}` 里的双引号不是字符串语法：裸赋值时双引号只是普通字符，这样赋的是两个引号字符 `\"\"`，不是空文本；要空值请留空写 `{empty_form}`，确实要两个引号字符写 `{key}::\"\"`"
                ),
            )
            .with_length(2),
        );
    }
}

/// 同值连续赋值的一行：变量名、右值原文、声明关键字、库作用域前缀、缩进列。
pub(crate) struct SameValueAssign {
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) decl: crate::lang::syntax::Decl,
    /// 合并后的写法前缀：`.` / `pub .` / `pub const .`，普通赋值为空串。
    pub(crate) prefix: &'static str,
    pub(crate) indent: i64,
}

/// 正文不是赋值的数据块（结构块 / 原样 JSON 块 / 值链）。
pub(crate) enum DataBlock {
    /// 结构块：闭合行是单独的 `}` / `]`。
    Brace(char),
    /// 原样 JSON 文本块：按行尾 `{` / `[` 与单独 `}` / `]` 计算嵌套。
    Json(i32),
    /// 值链：固定闭合行 `<<<`。
    Line(&'static str),
}

impl DataBlock {
    /// 吃进一行，返回是否已闭合。
    pub(crate) fn feed(&mut self, t: &str) -> bool {
        match self {
            DataBlock::Brace(c) => t.len() == 1 && t.starts_with(*c),
            DataBlock::Json(depth) => {
                if t.ends_with('{') || t.ends_with('[') {
                    *depth += 1;
                }
                if matches!(t, "}" | "]" | "}," | "],") {
                    *depth -= 1;
                }
                *depth <= 0 && (t == "}" || t == "]")
            }
            DataBlock::Line(close) => t == *close,
        }
    }
}

/// 识别数据块开启行。
pub(crate) fn data_block_open(t: &str) -> Option<DataBlock> {
    if t == "#:>>>" {
        return Some(DataBlock::Line("<<<"));
    }
    if let Some(a) = crate::lang::syntax::lex_assign(t) {
        if a.op == crate::lang::syntax::AssignOp::Value {
            match a.value.trim() {
                ">>>" => return Some(DataBlock::Line("<<<")),
                "{" | "[" => return Some(DataBlock::Json(1)),
                _ => {}
            }
        }
    }
    if let Some(kind) = crate::lang::syntax::struct_block_open(t) {
        return Some(match kind {
            crate::lang::syntax::StructBlockKind::InlineJson => DataBlock::Json(1),
            other => DataBlock::Brace(other.closer()),
        });
    }
    None
}

/// 同值赋值的候选行：普通赋值 / 库作用域声明（`.变量`、`pub .变量`）、单变量名、右值是纯值（不含调用 / 值链 / 结构复制）。
pub(crate) fn same_value_assign_part(t: &str, indent: i64) -> Option<SameValueAssign> {
    // 块开启行（如果 / 循环 / 匹配 / 事务 / 函数框 / 值链 / 文本框…）不是赋值。
    if crate::lang::syntax::block_open(t).is_some()
        || crate::lang::syntax::python_if_header(t).is_some()
        || crate::lang::syntax::is_bare_if(t)
    {
        return None;
    }
    let (a, prefix) = match crate::lang::syntax::lex_assign(t) {
        Some(a) => {
            let prefix = if a.lib_scope {
                if a.decl == crate::lang::syntax::Decl::Const {
                    "pub const ."
                } else {
                    "pub ."
                }
            } else {
                ""
            };
            (a, prefix)
        }
        None => (crate::lang::syntax::lex_dot_assign(t)?, "."),
    };
    if a.op != crate::lang::syntax::AssignOp::Value {
        return None;
    }
    // 带类型标注的赋值合并后会丢掉 `=类型`，不提示。
    if a.ty.is_some() {
        return None;
    }
    let key = a.key.trim();
    if !plain_read_target(key) {
        return None;
    }
    // 含调用的右值合并后只求值一次，结果可能不同；值链 / 结构复制 / 文本框合并后会变语义。
    // 空声明（`甲:` / `乙:`）常用于预留变量，保持原样，不提示。
    if a.value.is_empty()
        || a.value.contains('$')
        || a.value.contains(">>>")
        || a.value.starts_with('@')
        || a.value.starts_with("#:")
        || a.value.starts_with("\"\"\"")
        || a.value.starts_with("'''")
    {
        return None;
    }
    Some(SameValueAssign {
        key: key.to_string(),
        value: a.value,
        decl: a.decl,
        prefix,
        indent,
    })
}

/// 合并后 `:` 前变量名列表的最大 UTF-8 字节数：超过后不再提示合并（一行塞太多变量名反而难读）。
const MAX_MERGED_KEY_BYTES: usize = 64;

/// 连续多行给不同变量赋同一个值（NEB0108）：
///
/// ```text
/// 横:0
/// 纵:0
/// 宽:0
/// 高:0
/// ```
///
/// 等价于多值赋值 `横,纵,宽,高:0`（右值只求值一次）；库作用域声明合并成 `.横,.纵:0` / `pub .横,.纵:0`。
/// 只认相邻代码行、同缩进、同声明关键字与同前缀、右值原文相同；右值含 `$` / `>>>`、
/// 以 `@` / `#:` / 文本框开头、或本身是块开启行时不提示：合并后会改求值次数或语义。
/// 合并后 `:` 前变量名列表超过 [`MAX_MERGED_KEY_BYTES`] 字节时不提示。
/// `[JSON]` 结构体正文、结构块 / 原样 JSON 块 / 值链正文里的 `键:值` 不是赋值，整段跳过。
pub(crate) fn check_same_value_assigns(
    lines: &[String],
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let code = code_lines(lines);
    let mut in_json = false;
    let mut data_blocks: Vec<DataBlock> = Vec::new();
    let mut candidates: Vec<(usize, SameValueAssign)> = Vec::new();
    for (idx, t) in &code {
        if let Some(block) = data_blocks.last_mut() {
            if block.feed(t) {
                data_blocks.pop();
                continue;
            }
        }
        if !data_blocks.is_empty() {
            // 结构块里的嵌套数据块（`键:@名{` / `键:{` 等）也要入栈，闭合后再回到外层正文。
            if matches!(data_blocks.last(), Some(DataBlock::Brace(_))) {
                if let Some(nested) = data_block_open(t) {
                    data_blocks.push(nested);
                }
            }
            continue;
        }
        if t.starts_with('[') {
            let (category, _, _, _) = crate::lang::syntax::parse_trigger_prefix(t);
            in_json = matches!(category.as_str(), "JSON" | "公开JSON");
            continue;
        }
        if let Some(block) = data_block_open(t) {
            data_blocks.push(block);
            continue;
        }
        if in_json {
            continue;
        }
        let indent = crate::lang::diagnostic::indent_column(&lines[*idx]);
        if let Some(a) = same_value_assign_part(t, indent) {
            candidates.push((*idx, a));
        }
    }
    let mut pos = 0usize;
    while pos < candidates.len() {
        let (start, first) = &candidates[pos];
        // 相邻（中间不隔空行 / 注释）、同缩进、同声明、右值原文相同、键不重复。
        let mut end = pos + 1;
        let mut keys: Vec<&str> = vec![first.key.as_str()];
        while end < candidates.len() {
            let (idx, cur) = &candidates[end];
            if *idx != candidates[end - 1].0 + 1
                || cur.value != first.value
                || cur.decl != first.decl
                || cur.prefix != first.prefix
                || cur.indent != first.indent
                || keys.contains(&cur.key.as_str())
            {
                break;
            }
            keys.push(cur.key.as_str());
            end += 1;
        }
        if keys.len() >= 2 {
            let head = first.prefix.trim_end_matches('.');
            let mark = if first.prefix.is_empty() { "" } else { "." };
            let merged = keys
                .iter()
                .map(|k| format!("{mark}{k}"))
                .collect::<Vec<_>>()
                .join(",");
            // 合并后 `:` 前的变量名列表（含库作用域前缀、前导点与逗号）过长时不提示。
            if head.len() + merged.len() <= MAX_MERGED_KEY_BYTES {
                warnings.push(BuildWarning::new(
                    crate::lang::diagnostic::code::SAME_VALUE_ASSIGN,
                    "warning",
                    dic_path,
                    (*start + 1) as i64,
                    first.indent,
                    format!(
                        "连续 {} 行给不同变量赋同一个值：可合并成一行 `{}{}:{}`",
                        keys.len(),
                        head,
                        merged,
                        first.value
                    ),
                ));
            }
            pos = end;
            continue;
        }
        pos += 1;
    }
}

/// 模块级变量名：第一个词条前的顶层赋值，以及 `[f]初始化` 词条里的赋值（含 `.变量` 显式库作用域赋值）。
pub(crate) fn module_scope_keys(lines: &[String]) -> HashSet<String> {
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    let is_head = |k: usize| {
        !in_text_box.get(k).copied().unwrap_or(false)
            && crate::toolkit::precompile::lint::indent_width(&lines[k]) == 0
            && crate::lang::syntax::is_any_entry_head_line(&lines[k])
    };
    let mut keys = HashSet::new();
    let first_head = (0..lines.len())
        .find(|&k| is_head(k))
        .unwrap_or(lines.len());
    for (idx, line) in lines[..first_head].iter().enumerate() {
        if in_text_box.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let t = line.trim();
        if let Some(a) = crate::lang::syntax::lex_assign(t) {
            for key in a.key.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                keys.insert(key.to_string());
            }
        }
        for key in dot_assign_keys(t) {
            keys.insert(key);
        }
    }
    let init_head = (0..lines.len()).find(|&k| {
        is_head(k)
            && crate::lang::syntax::parse_entry_head(lines[k].trim())
                .is_some_and(|h| h.name == "初始化")
    });
    if let Some(head) = init_head {
        let end = (head + 1..lines.len())
            .find(|&k| is_head(k))
            .unwrap_or(lines.len());
        for (idx, line) in lines.iter().enumerate().take(end).skip(head + 1) {
            if in_text_box.get(idx).copied().unwrap_or(false) {
                continue;
            }
            let t = line.trim();
            if let Some(a) = crate::lang::syntax::lex_assign(t) {
                for key in a.key.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                    keys.insert(key.to_string());
                }
            }
            for key in dot_assign_keys(t) {
                keys.insert(key);
            }
        }
    }
    keys
}

/// 参数默认值里的变量引用只按库作用域插值（`.变量:值` / `pub .变量:值` / 顶层与
/// `[f]初始化` 赋值 / `[变量]` 变量函数）；本文件找不到对应来源时警告运行期会原样输出 `%变量%`。
pub(crate) fn check_param_default_vars(
    lines: &[String],
    modules: &HashSet<String>,
    dic_path: &str,
    warnings: &mut Vec<BuildWarning>,
) {
    let mut lib_keys = module_scope_keys(lines);
    for_each_code_line(lines, |_, raw| {
        let t = raw.trim();
        for key in dot_assign_keys(t) {
            lib_keys.insert(key);
        }
        // `[变量]名` / `[公开变量]名` 读取时执行正文，默认值插值同样能取到。
        if t.starts_with('[') {
            let (category, class, _, name) = parse_trigger_prefix(t);
            if class.is_empty() && matches!(category.as_str(), "变量" | "公开变量") {
                let name = name.trim();
                if !name.is_empty() {
                    lib_keys.insert(name.to_string());
                }
            }
        }
    });
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    let mut reported: HashSet<String> = HashSet::new();
    for (idx, raw) in lines.iter().enumerate() {
        if in_text_box.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
            continue;
        }
        let mut rules: Vec<String> = Vec::new();
        if t.starts_with('[') {
            if let Some(head) = crate::lang::syntax::parse_entry_head(t) {
                if !head.param.is_empty()
                    && matches!(
                        head.category.as_str(),
                        "函数" | "公开函数" | "广播函数" | "装饰器" | "类型函数" | "公开类型函数"
                    )
                {
                    rules.push(head.param.clone());
                }
            }
        } else if let Some(a) = crate::lang::syntax::lex_assign(t) {
            if a.op == crate::lang::syntax::AssignOp::Value {
                if let Some(rest) = a
                    .value
                    .trim()
                    .strip_prefix(crate::lang::syntax::FUNC_OPEN)
                    .or_else(|| a.value.trim().strip_prefix("[函数]"))
                {
                    let header = crate::lang::syntax::parse_func_box_header(rest);
                    if !header.params.trim().is_empty() {
                        rules.push(header.params);
                    }
                }
            }
        }
        for rule in rules {
            let spec = crate::runtime::core::inputs::parse_param_spec(&rule);
            for p in &spec.names {
                let Some(d) = &p.default else {
                    continue;
                };
                for (_, seg) in var_refs(d) {
                    let Some(name) = var_base_name(&seg) else {
                        continue;
                    };
                    if is_global_var(name) {
                        continue;
                    }
                    if seg.contains('.') && modules.contains(name) {
                        continue;
                    }
                    if lib_keys.contains(name) || !reported.insert(name.to_string()) {
                        continue;
                    }
                    let needle = format!("%{}%", seg);
                    let pos = raw
                        .find(&needle)
                        .unwrap_or_else(|| raw.find('%').unwrap_or(0));
                    warnings.push(BuildWarning::new(
                        crate::lang::diagnostic::code::PARAM_DEFAULT_VAR,
                        "warning",
                        dic_path,
                        (idx + 1) as i64,
                        crate::lang::diagnostic::column_at(raw, pos),
                        format!(
                            "参数「{}」的默认值引用了 `{}`，但本文件没有对应的库作用域赋值（`.{}:值` / `pub .{}:值` / 顶层或 `[f]初始化` 赋值）：默认值只按库作用域插值，运行期会原样输出 `{}`；需要其它值请显式传参",
                            p.name, needle, name, name, needle
                        ),
                    ));
                }
            }
        }
    }
}
/// 词条范围 `[start, end)`：由缩进 0 的 `[类别]名称` 词条头划分，找不到时取整段。
pub(crate) fn entry_bounds(lines: &[String], idx: usize) -> (usize, usize) {
    let in_text_box =
        crate::lang::parser::shared::text_box_body_mask(lines.iter().map(String::as_str));
    let is_head = |k: usize| {
        !in_text_box.get(k).copied().unwrap_or(false)
            && crate::toolkit::precompile::lint::indent_width(&lines[k]) == 0
            && crate::lang::syntax::is_any_entry_head_line(&lines[k])
    };
    let start = (0..idx).rev().find(|&k| is_head(k)).unwrap_or(0);
    let end = (idx + 1..lines.len())
        .find(|&k| is_head(k))
        .unwrap_or(lines.len());
    (start, end)
}

/// 词条头声明的参数名（`[函数]名 参数1 参数2:默认`）；非函数类词条返回空。
pub(crate) fn entry_params(head: &str) -> Vec<String> {
    let Some(h) = crate::lang::syntax::parse_entry_head(head.trim()) else {
        return Vec::new();
    };
    let spec = crate::runtime::core::inputs::parse_param_spec(&h.param);
    let mut names: Vec<String> = spec.names.into_iter().map(|p| p.name).collect();
    if let Some(rest) = spec.rest {
        names.push(rest.name);
    }
    names
}

/// 一行是否给变量写值：赋值 / 复合赋值 / 字段写入 / 循环绑定 / try 捕获 / JSON 函数改写。
pub(crate) fn line_writes_var(t: &str, name: &str) -> bool {
    if t.is_empty() {
        return false;
    }
    let dot_keys = dot_assign_keys(t);
    if !dot_keys.is_empty() {
        return dot_keys.iter().any(|k| k == name);
    }
    if crate::lang::syntax::json_member_write_path(t).is_some_and(|(base, ..)| base == name) {
        return true;
    }
    if crate::lang::syntax::json_member_append_path(t).is_some_and(|(base, ..)| base == name) {
        return true;
    }
    for call in [
        "$JSON设置 %",
        "$JSON设置文本 %",
        "$JSON追加 %",
        "$JSON追加文本 %",
    ] {
        if let Some(rest) = t.split_once(call).map(|(_, rest)| rest) {
            // 第一个实参是 `%变量%` / `%变量.字段%`：按变量基名判断有没有被改写。
            if let Some(end) = rest.find('%') {
                let base = rest[..end]
                    .split(['.', '['])
                    .next()
                    .unwrap_or_default()
                    .trim();
                if base == name {
                    return true;
                }
            }
        }
    }
    if let Some(rest) = t.strip_prefix("try=") {
        if rest.trim_end_matches(':').trim() == name {
            return true;
        }
    }
    if let Some((kind, rest)) = loop_head_of(t) {
        match kind {
            "each" => {
                if let Some((names, _)) = rest.split_once('=') {
                    if names.split(',').any(|n| n.trim() == name) {
                        return true;
                    }
                }
            }
            "loop" => {
                if let Some((n, _)) = rest.split_once('=') {
                    if n.trim() == name {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    crate::lang::syntax::lex_assign(t).is_some_and(|a| a.key.split(',').any(|k| k.trim() == name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::core::model::BuildWarning;

    /// 以固定测试词库名构建并返回预编译警告。
    fn build(src: &str) -> Vec<BuildWarning> {
        crate::init();
        crate::lang::parser::build_dic(
            "测试.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings
    }

    fn has_code(warnings: &[BuildWarning], code: &str) -> bool {
        warnings.iter().any(|w| w.code == code)
    }

    /// 只报告从未声明 / 赋值的变量；参数、成员、全局变量不误报。
    #[test]
    fn undefined_var_warns_once_and_skips_known_names() {
        let src = r#"a:1

    [函数]测试 甲 乙
    let 局部:%参数1%
    结果:%a%%b%%局部%%参数2%%对象.成员%%_魔术_%

    [函数:对象]取
    %对象.成员%
    "#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::UNDEFINED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告未声明的 b：{:?}", hits);
        assert!(hits[0].text.contains("%b%"), "{}", hits[0].text);
    }

    /// $全局变量$ / 继承场景无法静态枚举变量来源：整体放行，避免误报。
    #[test]
    fn dynamic_variable_sources_disable_check() {
        let src = "$全局变量 业务状态 开启$\n\n[函数]入口\n%业务状态%\n";
        let w = build(src);
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNDEFINED_VAR));
    }

    /// WS 会话词库由引擎注入 `%ws%`，`websocket/` 目录下不报未定义变量。
    #[test]
    fn websocket_session_vars_are_injected() {
        crate::init();
        let src = "\n[内部]连接成功\n服务器WS:%ws%\n";
        let w = crate::lang::parser::build_dic(
            "private/websocket/server.n",
            &src.lines().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
        .warnings;
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNDEFINED_VAR));
    }

    /// API 词库由引擎注入请求上下文（路径不限 public/）：请求变量不报未定义，隐式响应变量不报只赋不读。
    #[test]
    fn api_dict_skips_injected_vars_and_implicit_response_vars() {
        crate::init();
        let src = "$设置头部 Content-Type application/json;charset=UTF-8$\n\
名字:$get 名字 访客$\n\
响应状态:200\n\
输出头部:{}\n\
\n\
[f]main\n\
{\"名字\":\"%名字%\",\"ip\":\"%访问数据.ip%\",\"查询\":\"%get.名字%\",\"表\":\"%post.名字%\",\"方法\":\"%请求方法%\"}\n";
        let lines: Vec<String> = src.lines().map(|s| s.to_string()).collect();
        let w = crate::lang::parser::build_dic("private/路由/接口.n", &lines).warnings;
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::UNDEFINED_VAR),
            "{:?}",
            w
        );
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::UNUSED_VAR),
            "{:?}",
            w
        );
    }

    /// 死代码：只赋不读的变量报一次 UNUSED_VAR；参数 / 已引用变量不报。
    #[test]
    fn unused_var_warns_once_and_skips_params() {
        let src = r#"已用:1

    [函数]入口 甲
    未用:2
    局部:%甲%%已用%
    %局部%
    "#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::UNUSED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告 未用：{:?}", hits);
        assert!(hits[0].text.contains("未用"), "{}", hits[0].text);
    }

    /// `[JSON]` 正文的字段（含 `键?=` 可缺省声明、`键=@结构体` 类型声明）是结构体字段，
    /// 不是变量赋值：不会报只赋不读。
    #[test]
    fn unused_var_skips_json_struct_fields() {
        let src = r#"[JSON]上下文
来源?=
robot?=
名称:甲
子=@上下文

[函数]入口
未用:1
"#;
        let w = build(src);
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::UNUSED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告普通变量 未用：{:?}", hits);
        assert!(hits[0].text.contains("未用"), "{}", hits[0].text);
    }

    /// 变量名以独立 token 出现在动态读取处（$临时读 名$）时，不报死代码。
    #[test]
    fn unused_var_skips_dynamic_name_mentions() {
        let src = "[函数]入口\n动态:1\n$临时读 动态$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNUSED_VAR));
    }

    /// $执行词库$ 会把调用方变量快照交给子词库：整体跳过死代码检查。
    #[test]
    fn exec_dic_disables_unused_check() {
        let src = "[函数]入口\n留着:1\n$执行词库 子.n$\n";
        let w = build(src);
        assert!(!has_code(&w, crate::lang::diagnostic::code::UNUSED_VAR));
    }

    /// 库文件：头部 / [内部] 事件词条 / 模块初始化词条的赋值不判死（可能被同库其他文件引用）；
    /// 隐式赋值写库模块，也不判死；显式 let 的本地变量照查。
    #[test]
    fn unused_var_library_skips_header_and_module_init() {
        let lines: Vec<String> = [
            "头部变量:1",
            "",
            "[f]初始化",
            "init变量:2",
            "",
            "[内部]连接成功",
            "内变:4",
            "",
            "[函数]普通",
            "let 死变量:3",
            "%参数1%",
            "",
            "[函数]写模块",
            "模块变量:5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let w = crate::lang::parser::build_dic("pkg/测试库/main.n", &lines).warnings;
        let hits: Vec<&BuildWarning> = w
            .iter()
            .filter(|x| x.code == crate::lang::diagnostic::code::UNUSED_VAR)
            .collect();
        assert_eq!(hits.len(), 1, "只应报告普通词条里的 死变量：{:?}", hits);
        assert!(hits[0].text.contains("死变量"), "{}", hits[0].text);
    }

    /// 可选库源码放在仓库根 cloud-pkg/<库名>/，与内置 pkg/<库名>/ 一样按库内文件检查。
    #[test]
    fn library_checks_apply_to_cloud_pkg_sources() {
        assert!(is_library_path("pkg/测试库/main.n"));
        assert!(is_library_path("E:/repo/cloud-pkg/Ngrok/main.n"));
        assert!(is_library_path(
            "/e:/repo/cloud-pkg/QQ官方机器人/协议/main.n"
        ));
        assert!(is_library_path("cloud-pkg/云湖机器人/子目录/main.n"));
        assert!(!is_library_path("E:/repo/cloud-pkg/main.n"));
        assert!(!is_library_path("E:/repo/notes/main.n"));

        let lines: Vec<String> = ["[f]入口", "未定义:%外部变量%", "只赋不读:1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        crate::init();
        let w = crate::lang::parser::build_dic("E:/repo/cloud-pkg/测试库/子文件/main.n", &lines)
            .warnings;
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::UNDEFINED_VAR),
            "{:?}",
            w
        );
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::UNUSED_VAR),
            "{:?}",
            w
        );
    }

    /// 迁移到 cloud-pkg 的库不得再报跨文件变量误判（真实文件回归）。
    #[test]
    fn cloud_pkg_real_sources_have_no_cross_file_false_positives() {
        let root = std::env::var("NEBULA_CLOUD_LIBS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cloud-pkg")
            });
        for rel in [
            "Ngrok/入口.n",
            "云湖机器人/注册管理面板.n",
            "QQ官方机器人/令牌.n",
            "QQ官方机器人/协议/入口.n",
            "QQ官方机器人/接口/入口.n",
            "Secluded机器人/协议/入口.n",
        ] {
            let path = root.join(rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            crate::init();
            let warnings =
                crate::runtime::dict::runner::check_dic(&path.to_string_lossy(), &text).unwrap();
            let false_positives: Vec<&BuildWarning> = warnings
                .iter()
                .filter(|w| {
                    w.code == crate::lang::diagnostic::code::UNDEFINED_VAR
                        || w.code == crate::lang::diagnostic::code::UNUSED_VAR
                })
                .collect();
            assert!(false_positives.is_empty(), "{rel}: {false_positives:?}");
        }
    }

    /// `'''` / `"""` 文本框正文不是代码：类型检查、库变量声明检查与空变量检查都不误判。
    #[test]
    fn precompile_ignores_text_box_content() {
        let typed = "[函数]取 => 数值\nlet x=数值:1\na:'''\n返回 \"abc\"\nx:坏值\n'''\nx\n";
        let w = build(typed);
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::TYPE_MISMATCH),
            "{:?}",
            w
        );

        let decls = "[f]main\na:'''\npub 不是声明\nlet .变量:1\n'''\na:%a%\n";
        let w = build(decls);
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::LIB_VAR_DECL),
            "{:?}",
            w
        );

        let empty = "[f]main\nx:\na:'''\n%x%\n'''\n";
        let w = build(empty);
        assert!(
            !has_code(&w, crate::lang::diagnostic::code::EMPTY_VAR),
            "{:?}",
            w
        );
    }

    /// `"""` 文本框正文里的 `%变量%` 会在运行期插值，算作变量引用；`'''` 原文块不算。
    #[test]
    fn interpolated_text_box_marks_var_used() {
        let src = "[f]main\n问候:你好\na:\"\"\"\n%问候%\n\"\"\"\n%a%\n";
        let w = build(src);
        assert!(
            !w.iter()
                .any(|x| x.code == crate::lang::diagnostic::code::UNUSED_VAR
                    && x.text.contains("问候")),
            "{:?}",
            w
        );
    }

    /// `变量:""` 的双引号只是普通字符：提示不是空文本、空值留空；字符串字面量与数据块不误报。
    #[test]
    fn empty_quotes_assign_warns_and_suggests_blank() {
        let hits = |src: &str| -> Vec<BuildWarning> {
            build(src)
                .into_iter()
                .filter(|w| w.code == crate::lang::diagnostic::code::EMPTY_QUOTES_ASSIGN)
                .collect()
        };
        let warn = hits("[f]main\n甲:\"\"\nlet 乙=文本:\"\"\n丙: \"\"\n");
        assert_eq!(
            warn.len(),
            3,
            "{:?}",
            warn.iter().map(|w| &w.text).collect::<Vec<_>>()
        );
        assert!(warn[0].text.contains("`甲:\"\"`"), "{}", warn[0].text);
        assert!(warn[0].text.contains("写 `甲:`"), "{}", warn[0].text);
        assert_eq!(warn[0].line, 2);
        assert_eq!(warn[0].column, 3, "列号应指向双引号：{:?}", warn[0]);
        assert!(warn[1].text.contains("`let 乙=文本:`"), "{}", warn[1].text);

        let skip = "[f]main\n空:[\"\"]\n空白:\" \"\n文本:\"abc\"\n原样::\"\"\n[函数]取\n@{\n    键:\"\"\n}\n[JSON]结构\n键:\"\"\n";
        assert!(hits(skip).is_empty(), "{:?}", hits(skip));
    }

    /// 参数默认值引用变量只在有库作用域赋值（或变量函数）时不警告；否则警告会原样输出。
    #[test]
    fn param_default_var_requires_lib_scope_assign() {
        let hits = |src: &str| -> Vec<BuildWarning> {
            build(src)
                .into_iter()
                .filter(|w| w.code == crate::lang::diagnostic::code::PARAM_DEFAULT_VAR)
                .collect()
        };
        let missing = "[函数]测试 甲 乙:%a%\n[%甲%]|[%乙%]\n\n[f]main\n$测试 一$\n";
        let w = hits(missing);
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].text.contains("%a%"), "{}", w[0].text);
        assert_eq!(w[0].line, 1);

        // 函数框头同样检查
        let boxed = "[f]main\n回:[函数]甲 乙:%a%\n%甲%|%乙%\n结尾\n$回 一$\n";
        assert_eq!(hits(boxed).len(), 1, "{:?}", hits(boxed));

        // 顶层 / `.变量` / `[f]初始化` / 变量函数 / 全部都是来源
        let ok = "a:1\n\n[函数]甲 乙:%a%\n%乙%\n\n[f]main\n.b:2\n$取数 一$\n\n[函数]取数 甲 乙:%b% 丙:%c%\n%乙%%丙%\n\n[f]初始化\n.c:3\n\n[变量]v\n值\n\n[函数]取号 甲 乙:%v%\n%乙%\n";
        assert!(
            hits(ok).is_empty(),
            "未触发的警告：{:?}",
            hits(ok).iter().map(|w| &w.text).collect::<Vec<_>>()
        );
        // `$全局变量` / 魔术变量不警告；同函数参数无库作用域赋值仍警告
        let globals =
            "[函数]甲 乙:%时间% 丙:%全局某%\n%乙%%丙%\n\n[f]main\n$全局变量 全局某 1$\n$甲 一$\n";
        let g = hits(globals);
        assert_eq!(g.len(), 1, "{:?}", g);
        assert!(g[0].text.contains("%全局某%"), "{}", g[0].text);
    }
}
