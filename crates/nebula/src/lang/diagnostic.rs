pub mod code {
    pub const GENERIC: &str = "NEB0000";
    pub const HEADER_ENTRY_DEF: &str = "NEB0001";
    pub const TEXTBOX_JSON: &str = "NEB0002";
    pub const LOOP_COUNT_REQUIRED: &str = "NEB0003";
    pub const UNCLOSED_DOLLAR: &str = "NEB0004";
    pub const RESOURCE_LOAD_FAILED: &str = "NEB0005";
    pub const IMPORT_FAILED: &str = "NEB0006";
    pub const LIB_PRIVATE_CONFLICT: &str = "NEB0008";
    pub const IMPORT_WARNING: &str = "NEB0009";
    pub const IMPORT_ERROR: &str = "NEB0010";
    pub const INDENT_IF_INDENT: &str = "NEB0011";
    pub const UNDEFINED_VAR: &str = "NEB0015";
    pub const UNDEFINED_FUNC: &str = "NEB0016";
    pub const INVALID_FUNC_PARAM: &str = "NEB0018";
    pub const UNUSED_VAR: &str = "NEB0019";
    pub const REGEX_CHAR_CLASS: &str = "NEB0020";
    pub const TOO_MANY_ARGS: &str = "NEB0021";
    pub const EXT_LOAD_FAILED: &str = "NEB0022";
    pub const DEP_MISMATCH: &str = "NEB0023";
    /// `$引入` 写在头部之外：不引入任何内容，也不报错。
    pub const IMPORT_OUTSIDE_HEADER: &str = "NEB0025";
    /// `@名称` 在本库找不到：运行期作右值时按空对象起步，其他位置原样输出成文本。
    pub const UNKNOWN_STRUCT_REF: &str = "NEB0026";
    pub const UNCLOSED_CALL: &str = "NEB0031";
    pub const UNCLOSED_STRING: &str = "NEB0033";
    pub const INVALID_ESCAPE: &str = "NEB0034";
    pub const STRING_CALL: &str = "NEB0035";
    pub const CALC_SEMANTICS: &str = "NEB0036";
    pub const FINALLY_USAGE: &str = "NEB0038";
    pub const MODULE_ALIAS: &str = "NEB0039";
    pub const UNREACHABLE_PATTERN: &str = "NEB0040";
    pub const LOOP_RANGE_REVERSED: &str = "NEB0041";
    /// 范围循环只写了一半（`0~` / `~5`）：缺失端运行时按 1 兜底，实际区间与预期不符。
    pub const LOOP_RANGE_MISSING_BOUND: &str = "NEB0091";
    pub const CALC_SHORTCUT: &str = "NEB0042";
    pub const IF_CONDITION_SPACE: &str = "NEB0043";
    pub const BRACKET_SPACE: &str = "NEB0044";
    pub const LOOP_COUNT_ZERO: &str = "NEB0046";
    pub const TYPE_MISMATCH: &str = "NEB0051";
    pub const UNKNOWN_TYPE: &str = "NEB0052";
    pub const MISSING_FIELD: &str = "NEB0053";
    pub const EXTRA_FIELD: &str = "NEB0054";
    pub const CALL_DEPTH_EXCEEDED: &str = "NEB0055";
    pub const MISSING_RETURN_TYPE: &str = "NEB0056";
    pub const INTERFACE_METHOD_MISSING: &str = "NEB0075";
    pub const INTERFACE_SIGNATURE_MISMATCH: &str = "NEB0076";
    pub const INTERFACE_UNKNOWN: &str = "NEB0077";
    pub const ENUM_INVALID: &str = "NEB0080";
    pub const ENUM_MATCH_INCOMPLETE: &str = "NEB0081";
    pub const DECORATOR_UNKNOWN: &str = "NEB0082";
    pub const DECORATOR_INVALID: &str = "NEB0083";
    /// 类型方法调用未命中，或方法名含点号（疑似链式调用）。
    pub const TYPE_METHOD_MISSING: &str = "NEB0085";
    /// 自定义类型方法与内置类型方法同名（内置优先，自定义不生效）。
    pub const TYPE_METHOD_SHADOWED: &str = "NEB0086";
    /// 注册指令写法无效：位置、格式或重名问题。
    pub const REGISTER_INVALID: &str = "NEB0087";
    /// 函数头下一行是空行：函数体为空。
    pub const EMPTY_FUNCTION: &str = "NEB0088";
    /// 函数正文最后一条有效语句是 `返回` / `return`：等价于直接输出 / 自然结束。
    pub const TAIL_RETURN: &str = "NEB0090";
    /// 块没闭合就遇到词条头：后面的词条会被并进块里。
    pub const ENTRY_IN_BLOCK: &str = "NEB0089";
    /// 赋值只为下一行输出：`a:$函数$` + `%a%` 可直接合并成 `$函数$`。
    pub const REDUNDANT_ASSIGN_OUTPUT: &str = "NEB0092";
    /// `$JSON设置` / `$JSON设置文本` 的键是固定名：可直接写 `变量.键:值`。
    pub const JSON_MEMBER_SHORTCUT: &str = "NEB0093";
    /// 结构块闭合后紧跟同一变量的字段写入：可直接并进块内。
    pub const MEMBER_AFTER_STRUCT_BLOCK: &str = "NEB0094";
    /// 赋值右侧方括号里只有一个变量引用：方括号不求值，中间变量还可能纯属多余。
    pub const BARE_BRACKET_ASSIGN: &str = "NEB0095";
    /// 范围循环起点写死 0：`循环:i=0~N` 与次数写法 `循环:i=N` 等价。
    pub const LOOP_ZERO_START: &str = "NEB0096";
    /// 匿名结构块紧跟无值 `返回`：可合并成 `返回 @{ … }`。
    pub const STRUCT_BLOCK_BEFORE_RETURN: &str = "NEB0097";
    /// 条件里的 `==true` 多余：函数结果 / 比较式本身就是布尔。
    pub const REDUNDANT_TRUE_COMPARE: &str = "NEB0098";
    /// `如果:[a==a]` 把方括号当逻辑分组：运行期会先剥掉这对括号，直接写 `如果:a==a`。
    pub const COND_BRACKET_GROUP: &str = "NEB0099";
    /// 触发词手写 `^` 开头 / `$` 结尾：匹配时引擎已经按整条消息包成 `^…$`，锚点冗余。
    pub const TRIGGER_ANCHOR: &str = "NEB0100";
    /// 库的 `适配版本` 与当前引擎适配号不一致：库落后要更新库，库超前要更新引擎。
    pub const LIB_ADAPTER_MISMATCH: &str = "NEB0101";
    /// 条件里的 `!=true` 可写成单目 `!`：函数结果本身就是布尔。
    pub const NEGATED_TRUE_COMPARE: &str = "NEB0102";
    /// `$JSON解析 %源% 键…$`（每层一个参数）的结果只读取一次：读取处可直接写 `%源.键%`。
    pub const JSON_READ_SHORTCUT: &str = "NEB0103";
    /// 赋值右侧是函数参数、左值只是别名：后面读取处可直接用参数。
    pub const REDUNDANT_ALIAS_ASSIGN: &str = "NEB0104";
    /// 变量只声明为空、之后从未赋值，却被读取：不承载任何值，直接空输出即可。
    pub const EMPTY_VAR: &str = "NEB0105";
    /// 默认值赋值后紧跟同变量「非空覆盖」块：可合并成 `[...]` 里的 elvis。
    pub const DEFAULT_IF_TERNARY: &str = "NEB0106";
    /// 空声明 `变量:` 紧跟同变量非空赋值：第一行是多余的预赋值，删掉即可。
    pub const REDUNDANT_EMPTY_DECL: &str = "NEB0107";
    /// 连续多行给不同变量赋同一个值：可合并成逗号分隔的多值赋值。
    pub const SAME_VALUE_ASSIGN: &str = "NEB0108";
    /// 结构体复制后逐字段赋值、最后整体追加进数组：可合并成追加对象块。
    pub const STRUCT_COPY_APPEND_BLOCK: &str = "NEB0109";
    /// 外层判断体只套一条嵌套判断：两个条件可合并成一条 `&&` 条件。
    pub const NESTED_IF_MERGE: &str = "NEB0110";
    /// 同一对象建好后连续写字段（`变量.键:值` / `$JSON设置[$]` / `.成员:` 简写）：可一次写进建对象的块。
    pub const STRUCT_BLOCK_FIELD_MERGE: &str = "NEB0111";
    /// 同一文件里同名顶层函数被定义了多次：运行期只命中先定义的那份。
    pub const DUPLICATE_FUNCTION: &str = "NEB0112";
    /// 裸输出行紧跟无值 `返回`：可合并成 `返回 <输出>`。
    pub const OUTPUT_BEFORE_RETURN: &str = "NEB0113";
    /// 文件末尾连续的 `如果尾` / `结尾`：文件末尾开着的块会自动收尾，末尾闭合行多余。
    pub const TAIL_BLOCK_CLOSE: &str = "NEB0114";
    /// 跨库读取了目标库未公开（私有）的库作用域变量：运行期按未定义处理。
    pub const LIB_VAR_PRIVATE: &str = "NEB0115";
    /// 库作用域变量 / 常量声明写法无效或可见性重复声明。
    pub const LIB_VAR_DECL: &str = "NEB0116";
    /// `$计算` 的运算符是固定写法：可直接写 `[...]` 表达式。
    pub const CALC_TO_BRACKET: &str = "NEB0118";
    /// 单行 JSON 值赋值只用于紧接着的 `目标+:%变量%` 整体追加：可直接写进追加里。
    pub const REDUNDANT_APPEND_ASSIGN: &str = "NEB0119";
    /// 算术方括号赋值只用于下一行判断：可直接写进条件里。
    pub const REDUNDANT_COND_ASSIGN: &str = "NEB0120";
    /// 修改了 const / pub const 声明的常量：初始化后不可再赋值或写入。
    pub const CONST_REASSIGN: &str = "NEB0121";
    /// 调用了标记为实验性的内置函数：接口可能随时调整或移除。
    pub const BUILTIN_EXPERIMENTAL_CALL: &str = "NEB0122";
    /// 调用了已废弃的内置函数：请改用推荐替代项。
    pub const BUILTIN_DEPRECATED_CALL: &str = "NEB0123";
    /// 调用了返回 `结果` 的函数却丢弃结果值：没有处理失败分支。
    pub const RESULT_DISCARDED: &str = "NEB0124";
    /// `$?函数$` 出现在顶层词条或声明返回非 `结果` 类型的函数内。
    pub const QUESTION_OUTSIDE_RESULT_FN: &str = "NEB0125";
    /// `$JSON存在 %对象% 键$` 判断顶层键存在性：条件里可直接写 `键 in %对象%`。
    pub const JSON_EXISTS_IN: &str = "NEB0126";
    /// `let` 赋了值却从未被修改：推荐改用 `const` 赋值。
    pub const LET_SHOULD_BE_CONST: &str = "NEB0127";
    /// `$...$` 里双引号包住的实参不含空格：双引号只用于保留空格，去掉即可。
    pub const REDUNDANT_QUOTES: &str = "NEB0128";
    /// 赋值右侧只写了 `""`：裸赋值里双引号只是普通字符，不是空文本，空值留空写 `变量:`。
    pub const EMPTY_QUOTES_ASSIGN: &str = "NEB0129";
    /// 参数默认值引用的变量没有库作用域赋值：运行期默认值只在库作用域插值，找不到原样输出。
    pub const PARAM_DEFAULT_VAR: &str = "NEB0130";
    /// 函数值回调（`%函数@名%`）里写模块变量：回调帧按注册点快照重建，写入不跨回调保留。
    pub const CALLBACK_MODULE_WRITE: &str = "NEB0131";

    /// 全部诊断码常量。新增常量必须同步登记到 `CODES`，单测会校验。
    pub const ALL: &[&str] = &[
        GENERIC,
        HEADER_ENTRY_DEF,
        TEXTBOX_JSON,
        LOOP_COUNT_REQUIRED,
        UNCLOSED_DOLLAR,
        RESOURCE_LOAD_FAILED,
        IMPORT_FAILED,
        LIB_PRIVATE_CONFLICT,
        IMPORT_WARNING,
        IMPORT_ERROR,
        INDENT_IF_INDENT,
        UNDEFINED_VAR,
        UNDEFINED_FUNC,
        INVALID_FUNC_PARAM,
        UNUSED_VAR,
        REGEX_CHAR_CLASS,
        TOO_MANY_ARGS,
        EXT_LOAD_FAILED,
        DEP_MISMATCH,
        IMPORT_OUTSIDE_HEADER,
        UNKNOWN_STRUCT_REF,
        UNCLOSED_CALL,
        UNCLOSED_STRING,
        INVALID_ESCAPE,
        STRING_CALL,
        CALC_SEMANTICS,
        FINALLY_USAGE,
        MODULE_ALIAS,
        UNREACHABLE_PATTERN,
        LOOP_RANGE_REVERSED,
        LOOP_RANGE_MISSING_BOUND,
        CALC_SHORTCUT,
        IF_CONDITION_SPACE,
        BRACKET_SPACE,
        LOOP_COUNT_ZERO,
        TYPE_MISMATCH,
        UNKNOWN_TYPE,
        MISSING_FIELD,
        EXTRA_FIELD,
        CALL_DEPTH_EXCEEDED,
        MISSING_RETURN_TYPE,
        INTERFACE_METHOD_MISSING,
        INTERFACE_SIGNATURE_MISMATCH,
        INTERFACE_UNKNOWN,
        ENUM_INVALID,
        ENUM_MATCH_INCOMPLETE,
        DECORATOR_UNKNOWN,
        DECORATOR_INVALID,
        TYPE_METHOD_MISSING,
        TYPE_METHOD_SHADOWED,
        REGISTER_INVALID,
        EMPTY_FUNCTION,
        ENTRY_IN_BLOCK,
        TAIL_RETURN,
        REDUNDANT_ASSIGN_OUTPUT,
        JSON_MEMBER_SHORTCUT,
        MEMBER_AFTER_STRUCT_BLOCK,
        BARE_BRACKET_ASSIGN,
        LOOP_ZERO_START,
        STRUCT_BLOCK_BEFORE_RETURN,
        REDUNDANT_TRUE_COMPARE,
        COND_BRACKET_GROUP,
        TRIGGER_ANCHOR,
        LIB_ADAPTER_MISMATCH,
        NEGATED_TRUE_COMPARE,
        JSON_READ_SHORTCUT,
        REDUNDANT_ALIAS_ASSIGN,
        EMPTY_VAR,
        DEFAULT_IF_TERNARY,
        REDUNDANT_EMPTY_DECL,
        SAME_VALUE_ASSIGN,
        STRUCT_COPY_APPEND_BLOCK,
        NESTED_IF_MERGE,
        STRUCT_BLOCK_FIELD_MERGE,
        DUPLICATE_FUNCTION,
        OUTPUT_BEFORE_RETURN,
        TAIL_BLOCK_CLOSE,
        LIB_VAR_PRIVATE,
        LIB_VAR_DECL,
        CALC_TO_BRACKET,
        REDUNDANT_APPEND_ASSIGN,
        REDUNDANT_COND_ASSIGN,
        CONST_REASSIGN,
        BUILTIN_EXPERIMENTAL_CALL,
        BUILTIN_DEPRECATED_CALL,
        RESULT_DISCARDED,
        QUESTION_OUTSIDE_RESULT_FN,
        JSON_EXISTS_IN,
        LET_SHOULD_BE_CONST,
        REDUNDANT_QUOTES,
        EMPTY_QUOTES_ASSIGN,
        PARAM_DEFAULT_VAR,
        CALLBACK_MODULE_WRITE,
    ];
}

/// 把字节下标换算为 1 起算的字符列号（UTF-8 安全）。
pub fn column_at(line: &str, byte_idx: usize) -> i64 {
    let idx = byte_idx.min(line.len());
    let mut idx = idx;
    while idx > 0 && !line.is_char_boundary(idx) {
        idx -= 1;
    }
    line[..idx].chars().count() as i64 + 1
}

/// 行首空白（空格 / 制表符）之后的 1 起算列号。
pub fn indent_column(line: &str) -> i64 {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent = line.len() - trimmed.len();
    column_at(line, indent)
}

/// 在候选名中找与 target 最接近的一个，用于拼写纠错提示。
pub fn nearest_name<T, I>(target: &str, candidates: I) -> Option<String>
where
    T: AsRef<str>,
    I: IntoIterator<Item = T>,
{
    let t: Vec<char> = target.chars().collect();
    if t.is_empty() {
        return None;
    }
    let limit = if t.len() <= 3 { 1 } else { 2 };
    let mut best: Option<(usize, String)> = None;
    for c in candidates {
        let c = c.as_ref();
        if c.is_empty() || c == target {
            continue;
        }
        let cs: Vec<char> = c.chars().collect();
        if cs.len().abs_diff(t.len()) > limit {
            continue;
        }
        let d = levenshtein(&t, &cs);
        if d <= limit && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
            best = Some((d, c.to_string()));
        }
    }
    best.map(|(_, s)| s)
}

/// 按字符计算的编辑距离（词库名多为中文 / 混合标识符，按字节算会放大距离）。
fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// 诊断级别。与 BuildWarning.level 的字符串保持一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "错误",
            Severity::Warning => "警告",
            Severity::Info => "提示",
        }
    }

    pub fn from_level(level: &str) -> Severity {
        match level {
            "error" => Severity::Error,
            "info" => Severity::Info,
            _ => Severity::Warning,
        }
    }
}

/// 诊断码的静态元信息：级别、标题、修复提示。
/// 新增诊断码时必须同时登记到这里，codes_are_unique 与 all_codes_have_info 会兜底。
#[derive(Debug, Clone, Copy)]
pub struct CodeInfo {
    pub code: &'static str,
    pub severity: Severity,
    pub title: &'static str,
    pub hint: &'static str,
}

pub const CODES: &[CodeInfo] = &[
    CodeInfo { code: code::GENERIC, severity: Severity::Warning, title: "通用诊断", hint: "查看同条消息中的具体原因。" },
    CodeInfo { code: code::HEADER_ENTRY_DEF, severity: Severity::Warning, title: "头部词条定义", hint: "把词条移到头部之后的正文，避免被并入中间件。" },
    CodeInfo { code: code::TEXTBOX_JSON, severity: Severity::Warning, title: "文本框内容是 JSON", hint: "改用 `变量:{ … }` / `变量:[ … ]` 原样 JSON 框或 `变量:@{}` 结构块。" },
    CodeInfo { code: code::LOOP_COUNT_REQUIRED, severity: Severity::Error, title: "循环缺少次数", hint: "写成 循环:i=次数，并用 结尾 闭合。" },
    CodeInfo { code: code::UNCLOSED_DOLLAR, severity: Severity::Error, title: "未闭合的 $ 调用", hint: "补上结尾的 $；$...$ 不能跨行或嵌套。" },
    CodeInfo { code: code::RESOURCE_LOAD_FAILED, severity: Severity::Error, title: "资源加载失败", hint: "检查路径、权限与文件是否存在。" },
    CodeInfo { code: code::IMPORT_FAILED, severity: Severity::Error, title: "引入失败", hint: "检查 $引入 目标与库版本。" },
    CodeInfo { code: code::LIB_PRIVATE_CONFLICT, severity: Severity::Warning, title: "库私有成员冲突", hint: "重命名其中一个私有成员，或改用公开函数。" },
    CodeInfo { code: code::IMPORT_WARNING, severity: Severity::Warning, title: "引入警告", hint: "检查库依赖与引入链，必要时清理缓存重建。" },
    CodeInfo { code: code::IMPORT_ERROR, severity: Severity::Error, title: "引入错误", hint: "检查被引入词库的语法与依赖。" },
    CodeInfo { code: code::INDENT_IF_INDENT, severity: Severity::Error, title: "块结构错误", hint: "如果块用 `如果尾` 闭合，其它块用 `结尾`；`如果:` / `否则如果:` 的条件末尾不要再加冒号。" },
    CodeInfo { code: code::UNDEFINED_VAR, severity: Severity::Warning, title: "未定义变量", hint: "先赋值再读取，或检查变量名拼写。" },
    CodeInfo { code: code::UNDEFINED_FUNC, severity: Severity::Warning, title: "未知函数", hint: "检查函数名/库是否引入，或用 $列出内置函数$ 查找。" },
    CodeInfo { code: code::INVALID_FUNC_PARAM, severity: Severity::Error, title: "函数参数不合法", hint: "参数用空格分隔：带类型写 `名=类型`，默认值写 `名:默认值`，同时写 `名=类型:默认值`；变长参数写末尾 `...名称` / `...名称=类型`。" },
    CodeInfo { code: code::UNUSED_VAR, severity: Severity::Warning, title: "未使用变量", hint: "删除未使用变量，或确认是否漏用了 %变量% 插值。" },
    CodeInfo { code: code::REGEX_CHAR_CLASS, severity: Severity::Warning, title: "正则字符类写法可疑", hint: "字符类应写成 [0-9]；在表达式中注意与算术方括号区分。" },
    CodeInfo { code: code::TOO_MANY_ARGS, severity: Severity::Warning, title: "实参数量超出", hint: "检查函数签名，或把多余参数合并为列表/映射。" },
    CodeInfo { code: code::EXT_LOAD_FAILED, severity: Severity::Error, title: "扩展加载失败", hint: "检查 DLL 架构、依赖与 settings.rs 的 ALLOW_EXTENSIONS。" },
    CodeInfo { code: code::DEP_MISMATCH, severity: Severity::Error, title: "依赖版本不匹配", hint: "调整 nebula.ini 版本约束，或更新 lock 文件。" },
    CodeInfo { code: code::IMPORT_OUTSIDE_HEADER, severity: Severity::Warning, title: "$引入 不在头部", hint: "把 $引入 移到文件最前面（第一个块外空行之前）；如果是删掉某个引入，请连该行一起删除，别留下空行把头部截断。" },
    CodeInfo { code: code::UNKNOWN_STRUCT_REF, severity: Severity::Warning, title: "@ 结构体未找到", hint: "检查 [JSON]名称 是否拼错，或声明它的库是否漏了 $引入；运行期作右值时按空对象起步（结构块照样建 JSON），其他位置原样输出成文本而不报错。" },
    CodeInfo { code: code::UNCLOSED_CALL, severity: Severity::Error, title: "未闭合的调用", hint: "检查 $函数 参数$ 的结尾 $。" },
    CodeInfo { code: code::UNCLOSED_STRING, severity: Severity::Error, title: "字符串未闭合", hint: "补上结尾的双引号，或检查转义是否吃掉了引号。" },
    CodeInfo { code: code::INVALID_ESCAPE, severity: Severity::Error, title: "非法转义", hint: "只支持反斜杠转义：双引号、反斜杠、n、t、r、0。" },
    CodeInfo { code: code::STRING_CALL, severity: Severity::Warning, title: "字符串内嵌调用", hint: "$...$ 不进入字符串；先求值到变量，再用 %变量% 或 + 拼接。" },
    CodeInfo { code: code::CALC_SEMANTICS, severity: Severity::Warning, title: "计算语义变更", hint: "符号表达式有标准优先级（先乘除后加减）；需要按参数顺序求值时拆成多次 $计算$。" },
    CodeInfo { code: code::FINALLY_USAGE, severity: Severity::Warning, title: "finally 使用错误", hint: "finally: 必须紧跟在 `try=变量:` 块的 `结尾` 之后（缩进写法要求同缩进）；finally 内的 返回/break 会覆盖原有结果，应放到 try 之后。" },
    CodeInfo { code: code::MODULE_ALIAS, severity: Severity::Error, title: "模块引入写法无效", hint: "绑定模块名统一写 `变量:$引入 目标$`；注入函数不支持赋予值。" },
    CodeInfo { code: code::UNREACHABLE_PATTERN, severity: Severity::Warning, title: "模式分支不可达", hint: "删除重复模式；通配 _ / 绑定 / 否则 之后不要再写分支。" },
    CodeInfo { code: code::LOOP_RANGE_REVERSED, severity: Severity::Error, title: "范围循环不会执行", hint: "循环:i=起始~终止 含起点、不含终点；起点大于等于终点时循环体一次都不执行，需要倒序请改写起点/终点或用 条件循环:。" },
    CodeInfo { code: code::CALC_SHORTCUT, severity: Severity::Warning, title: "可用复合赋值", hint: "自增 / 自减 / 追加直接写 `变量+:值`、`变量-:值`、`变量*:值`、`变量/:值`；`$JSON追加` 同样可写 `变量+:值`；值是完整 JSON 对象时写成 `变量+:@{}` 块更易读。" },
    CodeInfo { code: code::IF_CONDITION_SPACE, severity: Severity::Warning, title: "条件或块头包含空格", hint: "`如果:` / `否则如果:` / `条件循环:` / `匹配:` / `循环:` / `遍历:` 的头部不要写空格：空格会参与文本判断、变量名或表达式拆分（如 `匹配: 5` 匹配不到 `5`、`循环:i = 2` 的变量名变成 `i `、`遍历:i, 项=…` 读不到 `%项%`）；`$...$` 内的空格与条件里 `in` 运算符两侧的空格不受影响。请写成 `如果:%a%==1`、`条件循环:%轮%<%上限%`、`遍历:i,项=%数据%`。" },
    CodeInfo { code: code::BRACKET_SPACE, severity: Severity::Warning, title: "方括号表达式包含空格", hint: "`[...]` 作为表达式时不要写空格：写成 `[1000*%秒%]`，不要写 `[1000 * %秒%]`；字符串与原始字面量内的空格不受影响。" },
    CodeInfo { code: code::LOOP_COUNT_ZERO, severity: Severity::Warning, title: "循环次数为 0", hint: "次数默认就是 0，循环体不会执行；请填写实际次数，需要无限循环请改用 `条件循环:`。" },
    CodeInfo { code: code::TYPE_MISMATCH, severity: Severity::Warning, title: "类型不匹配", hint: "实参无法转换成参数声明的类型；检查调用处的值，或用 任意 放宽标注。列表 / 映射 / `@结构体` 等结构化值不能传给 `文本` 参数，需要文本时先转成文本，或把参数标成 `JSON{文本:任意}` / `@[文本]` / `任意`。" },
    CodeInfo { code: code::UNKNOWN_TYPE, severity: Severity::Error, title: "未知类型", hint: "可用类型：任意/文本/数值/布尔/字节/时间，以及 *T（指针，单独 * 为任意指针）、@[T]、{K:V}、JSON[T]、JSON{K:V}、@{字段:T}、T?（可空，如 `文本?`）、A|B；函数头 <T> 声明的类型变量也可用。" },
    CodeInfo { code: code::MISSING_FIELD, severity: Severity::Warning, title: "缺少字段", hint: "结构类型要求字段存在；在映射或 JSON 中补上该字段，或把字段标成可选 T?。" },
    CodeInfo { code: code::EXTRA_FIELD, severity: Severity::Warning, title: "多余字段", hint: "结构类型默认只校验声明字段；多余字段可用映射类型 {文本:任意} 或 任意 接收。" },
    CodeInfo { code: code::CALL_DEPTH_EXCEEDED, severity: Severity::Error, title: "调用层级过深", hint: "检查递归是否有终止条件；可用全局变量 MAX_CALL_DEPTH 调整上限，或用执行器 设置调用深度 收紧。" },
    CodeInfo { code: code::MISSING_RETURN_TYPE, severity: Severity::Error, title: "函数缺少返回类型", hint: "开启严格返回类型标注后，函数头必须写 `=> 类型`；不需要返回值时写 `=> 任意`。" },
    CodeInfo { code: code::INTERFACE_METHOD_MISSING, severity: Severity::Error, title: "接口方法缺失", hint: "实现接口的类必须提供接口声明的每个方法，或在父类链上继承该方法。" },
    CodeInfo { code: code::INTERFACE_SIGNATURE_MISMATCH, severity: Severity::Error, title: "接口签名不匹配", hint: "实现方法的参数个数与返回类型必须与接口成员签名一致；不需要约束时省略括号或 => 类型。" },
    CodeInfo { code: code::INTERFACE_UNKNOWN, severity: Severity::Error, title: "未知接口", hint: "[实现:类]接口 只能引用 [接口:名] 声明过的接口；检查接口名拼写。" },
    CodeInfo { code: code::ENUM_INVALID, severity: Severity::Error, title: "枚举声明无效", hint: "[枚举:名] 后每个变体另起一行，写 `变体` 或 `变体 载荷字段1 载荷字段2`；枚举至少一个变体，名字不能与类同名，变体与字段不能重复。" },
    CodeInfo { code: code::ENUM_MATCH_INCOMPLETE, severity: Severity::Warning, title: "枚举匹配未覆盖全部变体", hint: "匹配 :%值.变体% 时补齐所有变体分支，或末尾写 `否则` / `如果是:_` 兜底；枚举新增变体后，这里的缺项会随之增加。" },
    CodeInfo { code: code::DECORATOR_UNKNOWN, severity: Severity::Error, title: "装饰器未声明", hint: "先写 `[装饰器]名称 参数...`（收集函数指针写 `[装饰器:变量名]名称`）；`@$名称 参数...$` 必须能解析到同文件或已引入库的装饰器。" },
    CodeInfo { code: code::DECORATOR_INVALID, severity: Severity::Error, title: "装饰器用法无效", hint: "`@$名称 参数...$` 必须紧邻下一个顶层函数词条；装饰器不能用于 JSON 结构体、类方法，也不能再被装饰。" },
    CodeInfo { code: code::TYPE_METHOD_MISSING, severity: Severity::Error, title: "类型方法调用无效", hint: "`$变量.方法$` 不支持链式调用：先把中间结果赋给变量；方法名写错时会明确报错，取对象键请用 `%变量.键%`。" },
    CodeInfo { code: code::TYPE_METHOD_SHADOWED, severity: Severity::Warning, title: "类型方法与内置方法重名", hint: "内置类型方法优先且不可覆盖：请给自定义方法改名。" },
    CodeInfo { code: code::REGISTER_INVALID, severity: Severity::Error, title: "注册用法无效", hint: "`//@注册 目标 [别名 名]`（`//@注入` 等价）必须紧邻顶层 `[函数]` / `[公开函数]`，把函数注册进库作用域函数列表变量（`变量` / `库.变量`，类型写 `JSON{函数}`）或已引入库的公开命名空间（`库`，可重命名）；多个库内可调用名写在函数头 `[f]a|b|c`。" },
    CodeInfo { code: code::EMPTY_FUNCTION, severity: Severity::Warning, title: "空函数", hint: "函数头下一行是空行，空行会直接结束函数体；请在下一行开始写函数体，不需要实现时删除该函数或写一行注释。" },
    CodeInfo { code: code::ENTRY_IN_BLOCK, severity: Severity::Warning, title: "块未闭合就遇到词条头", hint: "块没闭合且中间没有空行就写下一个词条头时，`[f]` / `[函数]` / `[测试]` 等词条会被整段并进块内，运行期不存在；请在词条头之前补上 `如果尾` 或 `结尾`，或用空行分隔两个词条（空行后紧跟词条头时当前词条的块会自动收尾）。" },
    CodeInfo { code: code::TAIL_RETURN, severity: Severity::Warning, title: "函数结尾返回多余", hint: "函数正文最后一行是 `返回` / `return`（带值或不带值）都是多余收尾：函数走到正文末尾本来就会结束，并把累积的输出作为返回值带出；无值 `返回` 不改变结果，直接删掉即可，带值 `返回 值` 可直接写 `值` 作为输出行。`返回` 位于末尾只剩 `如果尾` / `结尾` 闭合行的分支内也同理。若正文只有一条无值 `返回`，它等价于空函数，应删除整个函数或写一行注释占位；循环 / 事务内的返回、后面还有语句的返回、以及块展开自动生成的返回都不报。" },
    CodeInfo { code: code::LOOP_RANGE_MISSING_BOUND, severity: Severity::Error, title: "范围循环缺少边界", hint: "范围循环要写全 `循环:i=起始~终止`（含起点、不含终点），`~` 两边都不能空着；只写 `0~` 时终点缺省，运行时按 1 补成 `0~1`，实际只跑一轮（i=0），和预期区间完全不同。补全端点即可（如 `循环:i=0~%上%`）；范围写法与次数写法等价：`循环:i=0~%上%` 等同于 `循环:i=%上%`。" },
    CodeInfo { code: code::REDUNDANT_ASSIGN_OUTPUT, severity: Severity::Warning, title: "赋值只为输出", hint: "`$函数$` 单写一行就会输出返回值，省略变量名的结构块（`@名{ … }` / `@{ … }`）也会在块结束处输出实例：`a:$函数$` 或 `a:@名{ … }` 紧跟一行 `%a%` 时，可直接删掉变量名与这行输出；`a:%变量%` 紧跟 `%a%` 时只提示输出行可直接写 `%变量%`（赋值可能同时在写库状态，保留）。单行结构体复制 `a:@名` 没有等价输出写法，只有 `%a%` 后紧跟 `返回` 时提示合并成 `返回 @名{}`；带参数的 `a:@名 参数...` 可直接写 `@名 参数...`（裸行结构体实例会输出）。本词条前面已读过 `%a%`、或这个值在后面重新赋值前还会被读取（含复合赋值 `a+:值`、`a.字段:值`）时确实需要中转，不报；`%a%` 后紧跟 `返回` 时该分支已结束，可合并成 `返回 @{ … }` / `返回 @名{}` / `返回 $函数$` / `返回 %变量%`。" },
    CodeInfo { code: code::JSON_MEMBER_SHORTCUT, severity: Severity::Warning, title: "可用点路径赋值", hint: "`变量:$JSON设置 %变量% 键 值$` 可写成 `变量.键:值`；`$JSON设置文本` 对应 `变量.键::值`（按字符串写）。键是字面名时才提示，键来自 `%变量%` 的动态写法保持原样。" },
    CodeInfo { code: code::MEMBER_AFTER_STRUCT_BLOCK, severity: Severity::Warning, title: "字段可并入结构块", hint: "结构块 `变量:@名{ … }` / `变量:@{ … }` 的直接子行会展开成 `变量.键:值`，所以块闭合后再写 `变量.键:值` / `变量.键::值` 与写在块内完全等价：把 `键:值` / `键::值` 挪进块里即可，块内省略变量名，也少一次 JSON 读写。" },
    CodeInfo { code: code::BARE_BRACKET_ASSIGN, severity: Severity::Warning, title: "方括号里只有一个变量", hint: "`变量:[%原变量%]` 的方括号不是算术表达式：文本行里 `[...]` 不求值、原样保留方括号，赋值路径却会算一遍，同一写法两种结果。去掉方括号写 `变量:%原变量%`；确实要算就把运算写全（`[%原变量%+0]`）。这个中间变量若只当循环上界，直接写 `循环:i=%原变量%`，整行都可删。" },
    CodeInfo { code: code::LOOP_ZERO_START, severity: Severity::Warning, title: "循环起点 0 可省略", hint: "范围写法 `循环:i=0~N` 与次数写法 `循环:i=N` 完全等价（都从 0 开始跑 N 次），起点是 0 时直接写次数即可；起点不为 0（如 `2~%上%`）才需要范围写法。" },
    CodeInfo { code: code::STRUCT_BLOCK_BEFORE_RETURN, severity: Severity::Warning, title: "结构块可并入返回", hint: "匿名结构块（`@{ … }` / `@名{ … }`）紧跟无值 `返回`：块在闭合处先输出实例、`返回` 再把输出当返回值带出，两步可合成 `返回 @{ … }`——闭合处直接返回实例，少一行也不依赖「输出即返回值」这条隐式规则。函数正文末尾那条 `返回` 归 NEB0090 管（建议删掉），带变量名的块（`出:@{ … }`）闭合时不输出实例、两种写法不等价，都不报。" },
    CodeInfo { code: code::REDUNDANT_TRUE_COMPARE, severity: Severity::Warning, title: "`==true` 可省略", hint: "条件以 `$函数$` / 比较式收尾时结果本来就是 `true` / `false`，`如果:X` 与 `如果:X==true` 完全等价，去掉 `==true` 即可。`%变量%==true` 不报：裸条件 `如果:%变量%` 只把 `true` / `1` 当真（`abc`、`2` 之类都是假），和 `==true` 的字符串比较不是一回事，去掉会改语义。`!=true` 归 NEB0102（可改写成 `!` 前缀）。" },
    CodeInfo { code: code::COND_BRACKET_GROUP, severity: Severity::Warning, title: "条件不必用方括号", hint: "条件本身就是逻辑表达式，不需要再用 `[]` 分组：引擎会先剥掉最外层这对括号，所以 `如果:[%a%==1]` 与 `如果:%a%==1` 完全等价，直接去掉方括号即可；`否则如果:` / `条件循环:` 同理。括号里写三目（`?` / `:`）、按位 `&` / `|`、或逻辑 `&&` / `||` / `!` 时不报：那一路交给算术表达式求值器，真值与按位规则和条件解析不完全等价，去掉括号可能改语义。" },
    CodeInfo { code: code::TRIGGER_ANCHOR, severity: Severity::Warning, title: "触发词不必写 `^` / `$`", hint: "触发词匹配的是整条消息：正则分支由引擎自己包成 `^…$`，纯文本触发词直接全等比较。所以 `^开猜$` 与 `开猜` 命中范围完全相同，手写的锚点是冗余的；触发词里带 `|` 交替时还会被拆成各自贴边的分支（`^甲|乙$` 变成前缀 / 后缀都能命中），去掉锚点即可。" },
    CodeInfo { code: code::LIB_ADAPTER_MISMATCH, severity: Severity::Warning, title: "库适配版本与引擎不一致", hint: "库根 nebula.ini 的 `适配版本 = N` 声明它按哪一代引擎能力编写，当前引擎适配号见 `%适配版本%`。N 小于引擎适配号说明库没跟上引擎更新，请更新库；N 大于引擎适配号说明库要求更新的引擎，请升级引擎。只在破坏性变更时递增适配号，与产品版本号无关。" },
    CodeInfo { code: code::NEGATED_TRUE_COMPARE, severity: Severity::Warning, title: "`!=true` 可写成 `!`", hint: "条件以 `$函数$` 收尾时结果本来就是 `true` / `false`：`如果:$检查$!=true` 与 `如果:!$检查$` 完全等价，改写成单目 `!` 前缀即可。`%变量%!=true` 不报：裸 `!%变量%` 只把 `true` / `1` 当真（`1` 取反是假），和 `!=true` 的字符串比较不是一回事，改写会改语义；比字面量、尾部不是 `$…$` 的写法也不报。" },
    CodeInfo { code: code::JSON_READ_SHORTCUT, severity: Severity::Warning, title: "可用点路径取值", hint: "右值是单个 `$JSON解析 %源% 键…$`（每层一个参数）、结果变量在词条里只被读取一次时，读取处可直接写 `%源.键%`，删掉这行赋值。键来自 `%变量%`、键含非标识符字符、结果被读取多次、结果变量还有复合赋值 / 字段写入、或源变量之后被重新赋值时不提示：内联后取值时机变了。`%源.键%` 返回文本视图（Map / List 会转成文本），需要保留真实结构继续传参时保留 `$JSON解析$`。相邻多行 `$JSON解析 %同一源% …$` 视为成批取字段，整组不提示。" },
    CodeInfo { code: code::REDUNDANT_ALIAS_ASSIGN, severity: Severity::Warning, title: "赋值只是复制参数", hint: "赋值右侧是单个函数参数、左值在本词条里只被读取、且参数与左值之后都没有再赋值时，这行只是给参数起个别名：把后面读取 `%左值%` 的地方直接换成 `%参数%`，删掉赋值即可。参数被重新赋值、左值还有复合赋值 / 字段写入 / `$JSON设置$` 之类的修改、或左值只在下一行裸输出（交给 NEB0092）时不提示。" },
    CodeInfo { code: code::EMPTY_VAR, severity: Severity::Warning, title: "无用变量", hint: "`变量:` 只是把它赋成空文本，本词条里之后再没赋过值，后面却整行输出 `%变量%`（或 `返回 %变量%`）：看到的永远只是空。删掉这个变量，失败 / 无内容的分支直接写 `返回`，函数末尾直接结束即可。`%变量%` 当空实参（`$临时读 键 %变量%$`）属于另一件事，不报；变量在别处赋过非空值也不报。" },
    CodeInfo { code: code::DEFAULT_IF_TERNARY, severity: Severity::Warning, title: "默认值可改用三目", hint: "`变量:0` 后紧跟 `如果:%源%!=` / `变量:%源%` / `如果尾` 时，源为空取默认、非空取源值，正好是 `[...]` 里的 elvis：合并成 `变量:[%源%?:0]`，四行变一行，空文本 / 缺失回退、其余原样取值（按文本）。只建议默认值写成标准 `0` 的兜底：源值文本 `\"0\"` 会被 elvis 当假而回退到 0，和原来「保留 0」输出一致；默认值为空文本 / 其它文本时两者可能不同，不提示。`0.0` / `00` / `0+1-1` / `\"0\"` 这些赋值原文可能被展示，也不当标准 0；源值是对象 / 列表（Map / List）时 `[...]` 会转成文本、不做结构复制，保持原写法。" },
    CodeInfo { code: code::REDUNDANT_EMPTY_DECL, severity: Severity::Warning, title: "多余的预赋值", hint: "`变量:` 的空声明下一行就重新赋值为非空（`变量:值`）：第一行只把变量重置为空、随即被覆盖，中间没有任何读取，属于多余的预赋值，直接删掉即可，输出与作用域都不变。下一行是复合赋值（`+:` / `-:` 等，会读旧值）、右值引用了同名变量（`%变量%` / `%变量.字段%`）、两行缩进不同（下一行可能在块里、不一定执行）、或声明用了显式 `let`（作用域可能受声明影响）时不提示。" },
    CodeInfo { code: code::SAME_VALUE_ASSIGN, severity: Severity::Warning, title: "同值赋值可合并", hint: "连续几行给不同变量赋同一个值（`横:0` / `纵:0` / `宽:0` / `高:0`）时，可合并成一行多值赋值 `横,纵,宽,高:0`：右值只求值一次，每个变量都写入同一个值；库作用域声明同理（`.甲:0` / `.乙:0` 合并成 `.甲,.乙:0`，`pub .` / `pub const .` 写法按原前缀合并）；每个变量名 ≤ 64 字节，合并后合计长度不额外限制。右值整段是 `$调用$` 时写多键会变成 JSON 数组解构，含 `$` 的右值合并后会少求值一次，值链 / 结构块 / 文本框写法合并后会变语义，都不提示；空声明（`甲:` / `乙:`）常用于预留变量，也不提示；`[JSON]` 结构体正文与结构块 / JSON 块正文里的 `键:值` 不是赋值，不提示。" },
    CodeInfo { code: code::STRUCT_COPY_APPEND_BLOCK, severity: Severity::Warning, title: "结构体可改追加块", hint: "`let 项:@名`（含空实例 `let 项:@名{}`）复制结构体后逐字段赋 `项.键:值` / `项.键::值`，最后用 `列+:%项%` 整体追加进数组：可合并成追加对象块 `列+:@名{ … }`——块内直接写 `键:值` / `键::值`（省略变量名），闭合处把复制好的实例追加进数组，少一次 JSON 读写。字段值里读了这个变量本身、变量在追加后还会被用、字段写入与追加不同缩进（可能在分支里）、结构体未声明、追加的不是纯变量引用时都不提示。带参数的 `库:@名 参数...` 紧跟 `果+:%库%` 时，可直接写 `果+:@名 参数...`，同样省掉中间变量。" },
    CodeInfo { code: code::NESTED_IF_MERGE, severity: Severity::Warning, title: "嵌套判断可合并", hint: "外层判断 `如果:a` 的块体只有一条缩进更深的 `如果:b`、两层都没有 `否则` / `否则如果` 时，等价于 `如果:a&&b`：合并后少一层缩进和一条 `如果尾`。条件里含 `||` / `|` / 方括号 / 括号 / 三目 / `$调用$` 时不提示：合并会改变运算符优先级、方括号求值路径，或让原本不执行的条件被提前求值；外层块体还有别的语句、或内层 `如果尾` 后不是紧跟外层 `如果尾` 时也不提示。" },
    CodeInfo { code: code::STRUCT_BLOCK_FIELD_MERGE, severity: Severity::Warning, title: "字段写入可并进结构块", hint: "`变量:@名` / `变量:@名{}` 复制出实例后连续写同一个变量的字段——`变量.键:值` / `变量.键::值`，以及 `类名.成员:%变量%` 之后对成员的 `$JSON设置` / `$JSON设置文本`——这些字段可以直接写进建对象的结构块 `变量:@名{ … }`：块内直接写 `键:值` / `键::值`（省略变量名），少一次 JSON 读写。只统计同一缩进、紧邻的连续写入；空实例 `变量:@名{}` 与裸复制 `变量:@名` 后只写一处字段也提示；字段值里读了这个变量本身、结构块正文、复制行带 `let` / `const` 声明前缀时都不提示；写完紧跟 `列+:%变量%` 时，结构体已声明交给「结构体可改追加块」（NEB0109），否则按追加对象块写法提示。" },
    CodeInfo { code: code::DUPLICATE_FUNCTION, severity: Severity::Warning, title: "函数重复定义", hint: "同一个词库文件里同名顶层 `[函数]` / `[公开函数]` 只保留先定义的那份（函数表按定义顺序查找），后面的定义不会生效：删除或重命名重复的函数；多名称可写在函数头 `[f]a|b|c`。`[广播函数]` 同名会全部执行，不在检查范围。" },
    CodeInfo { code: code::OUTPUT_BEFORE_RETURN, severity: Severity::Warning, title: "裸输出可并入返回", hint: "单独一行的 `$函数$` 或带参数的结构体实例 `@名 参数...` 紧跟无值 `返回`：输出行先输出、`返回` 再把输出当返回值带出，可合并成 `返回 <输出>` 并删掉 `返回` 行，少一行也不依赖「输出即返回值」这条隐式规则。函数正文末尾那条 `返回` 归 NEB0090（建议整行删掉）、`返回 值`、`%变量%` 裸输出（交给 NEB0092）、匿名结构块（交给 NEB0097）都不报；同一词条上方已有别的裸输出行时 `返回` 本来就在带出上方输出，也不报。" },
    CodeInfo { code: code::TAIL_BLOCK_CLOSE, severity: Severity::Warning, title: "词条 / 文件末尾多余的闭合行", hint: "词条末尾（空行后紧跟下一个词条头）和文件末尾仍开着的块按隐式收尾处理：末尾连续的 `如果尾` / `结尾`（含 `如果尾xN` / `结尾xN` 折叠写法）可以省略，删掉后块体会延伸到空行 / 文件末尾，结果一致。闭合行后还有本词条正文语句时不能省略，不报。" },
    CodeInfo { code: code::LIB_VAR_PRIVATE, severity: Severity::Warning, title: "跨库读取私有库变量", hint: "库作用域变量默认私有：跨库读取需要在目标库用 `pub .变量:值` 声明公开（变量函数则写 `[公开变量]名`）；私有变量在运行期按未定义处理，读取结果为空、不会暴露原值。" },
    CodeInfo { code: code::LIB_VAR_DECL, severity: Severity::Error, title: "库作用域变量声明无效", hint: "公开库作用域变量写 `pub .变量:值`（可复合赋值或带类型标注），公开且锁定的库常量写 `pub const .变量:值`（初始化后不可再改写）；`let .变量` 不支持；`pub` 后必须跟 `.变量` 或 `const .变量`；函数列表只能写 `pub .变量=JSON{函数}`。同一变量不能先以私有方式声明再写公开声明。" },
    CodeInfo { code: code::CALC_TO_BRACKET, severity: Severity::Warning, title: "`$计算` 可改用方括号", hint: "`$计算` 的运算符是固定写法（不是 `%变量%`）时，表达式可直接写 `[...]`：如 `$计算 %a% + 1$` 写成 `[%a%+1]`；中文运算符可换成对应符号（`加/减/乘/除/除余/幂/按位与/按位或/异或/左移/右移` 对应 `+ - * / % ^ & | 异或 << >>`）。`整除` / `根号` / `四舍五入` 没有等价的方括号写法，不提示；运算符由 `%变量%` 决定时才保留 `$计算$`。" },
    CodeInfo { code: code::REDUNDANT_APPEND_ASSIGN, severity: Severity::Warning, title: "赋值只用于追加", hint: "`项:{…}` / `项:[…]` 单行内联 JSON 值赋值后，下一行只用 `列+:%项%` 把它整体追加进数组时，可直接写 `列+:{…}` / `列+:[…]`，省掉中间变量。变量在本词条里前面已读过、追加之后还会被读取、两行缩进不同（追加可能在分支里）、右值含 `$` 调用 / `@` 结构体 / 值链 / 文本框、或值不是单行 JSON 对象 / 数组时不提示；结构体复制追加交给 NEB0109，不重复报。" },
    CodeInfo { code: code::REDUNDANT_COND_ASSIGN, severity: Severity::Warning, title: "赋值只用于条件", hint: "`差:[%今%-%刷%]` 这类方括号算术赋值后，下一行判断 `如果:%差%<120` 只读这一次时，可直接把算式写进条件 `如果:[%今%-%刷%]<120`，删掉中间变量。只认单行 `[…]` 算术表达式（不含 `$` 调用、不是单个变量引用）、下一行是同缩进的 `如果:` / `否则如果:` / `条件循环:` 且 `%变量%` 在条件里恰好读一次并参与比较；变量在本词条里前面写过 / 读过、条件之后还会被读取、声明在模块作用域（顶层 / `[f]初始化`）、条件只是裸 `%变量%` 判断时不提示。" },
    CodeInfo { code: code::CONST_REASSIGN, severity: Severity::Error, title: "修改了常量", hint: "`const 变量:值` / `pub const .变量:值` 声明的常量初始化后即锁定，之后普通赋值、复合赋值、重复声明、字段 / JSON 写入在运行期都会被忽略并保持原值；删掉对常量的写入，确实需要可变变量时把声明改为 `let 变量:值` 或 `pub .变量:值`。" },
    CodeInfo { code: code::BUILTIN_EXPERIMENTAL_CALL, severity: Severity::Warning, title: "调用了实验性内置函数", hint: "该内置函数标记为实验性，接口可能随时调整或移除且不升适配号；生产代码请改用稳定替代项，或确认可接受变更风险。" },
    CodeInfo { code: code::BUILTIN_DEPRECATED_CALL, severity: Severity::Warning, title: "调用了已废弃内置函数", hint: "该内置函数已标记废弃，请按提示改用推荐替代项；废弃函数至少保留一个次版本。" },
    CodeInfo { code: code::RESULT_DISCARDED, severity: Severity::Warning, title: "丢弃了结果值", hint: "调用的函数返回 `结果`，失败分支不会触发 try；请读取 `%结果.成功%` / `%结果.错误%`，或用 `$?函数$` 把失败传播给当前函数，或显式 `$抛出 %结果.错误%$`。" },
    CodeInfo { code: code::QUESTION_OUTSIDE_RESULT_FN, severity: Severity::Warning, title: "? 传播位置无效", hint: "`$?函数$` 只能写在返回类型为 `结果` / `结果<T>`（或未标注）的函数、方法、函数框内；顶层词条与声明返回 `文本` 等非结果类型的函数无法用 `?` 提前返回失败结果。" },
    CodeInfo { code: code::JSON_EXISTS_IN, severity: Severity::Warning, title: "`$JSON存在` 可改用 `in`", hint: "条件里判断对象的顶层键是否存在时可直接写 `键 in %对象%`（否定写 `!(键 in %对象%)`）；`$JSON存在 %对象% 键$` 后紧跟 `如果:%变量%==true`（或 `==false` / `!=true`）时也可合并成这一条条件，省掉中间变量。只提示字面单层键（字母、数字、下划线，不含 `.`）：`$JSON存在` 会把键按 `.` 拆成路径，路径判断仍保留 `$JSON存在 对象 键.路径$`。" },
    CodeInfo { code: code::LET_SHOULD_BE_CONST, severity: Severity::Warning, title: "`let` 可改用 `const`", hint: "`let 变量:值` 赋值后在本词条内从未被再次赋值、复合赋值、写字段或 JSON 改写，说明绑定不需要可变：推荐改为 `const 变量:值`，初始化后即锁定，避免之后被误改。变量只声明为空（`let 变量:`）、位于顶层 / `[f]初始化`（库作用域可能被其它词条或库内其它文件改写）、文件含 `$执行词库$` 时不提示。" },
    CodeInfo { code: code::REDUNDANT_QUOTES, severity: Severity::Warning, title: "多余的双引号", hint: "`$...$` 里的双引号只用于把含空格的整段包成一个实参（`$函数 \"含 空格\"$`），引号本身不进值；实参（含具名实参 `名:\"值\"`）里没有空格时去掉双引号写法完全等价。空引号 `\"\"`、含 `$` / `\\` / `\"` / `[` / `]` / 原始字面量等特殊字符的实参不提示。" },
    CodeInfo { code: code::EMPTY_QUOTES_ASSIGN, severity: Severity::Warning, title: "`\"\"` 不是空文本", hint: "Nebula 的裸赋值没有字符串语法：`变量:\"\"` 里的双引号只是普通字符，赋的是两个引号字符，不是空文本。要空值直接留空写 `变量:`；需要字符串字面量时写在 `[...]` 里（如 `变量:[\"\"]`）；确实要两个引号字符则写 `变量::\"\"` 原样文本。`[...]` 里、`@{}` 对象块正文、`[JSON]` 结构体字段默认值中的 `\"\"` 不提示。" },
    CodeInfo { code: code::PARAM_DEFAULT_VAR, severity: Severity::Warning, title: "参数默认值引用非库作用域变量", hint: "参数默认值只在库作用域里插值一次：可读 `.变量:值` / `pub .变量:值` / 顶层与 `[f]初始化` 赋值以及 `[变量]` 变量函数；调用方局部变量、同函数其它参数与全局变量都读不到，找不到的 `%变量%` 会原样输出成字面量。要按调用现场取值请显式传参，或把变量放到库作用域。" },
    CodeInfo { code: code::CALLBACK_MODULE_WRITE, severity: Severity::Warning, title: "回调里写模块变量不会保留", hint: "以 `%函数@名%` 传出的函数值（WS 会话 / 事件监听 / UI 动作 / 高阶函数回调等）每次调用都按注册点作用域的快照重建回调帧，回调内对模块变量（顶层赋值、`[f]初始化` 里的赋值、`.变量` / `pub .变量` 库作用域变量）的写入随本次回调结束丢弃，下一次回调或别的线程都读不到；WS 会话与 `事件.监听` 的回调帧是全新快照，父链不回真实模块，连被调函数里的模块变量写入也会丢。跨回调 / 跨线程共享状态请改用进程级 `$临时写$` / `$临时读$`（可带过期秒数）或 `$全局变量$`；仅在本次回调内临时使用的变量请用 `let` 声明在回调内部。" },
];

/// 按诊断码查静态元信息。
pub fn info(code: &str) -> Option<&'static CodeInfo> {
    CODES.iter().find(|c| c.code == code)
}

/// 结构化诊断。BuildWarning、LSP、CLI 与调试面板共用这一模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub file: String,
    pub line: i64,
    pub column: i64,
    /// 诊断覆盖的字符数；0 表示未知。
    pub length: i64,
    pub message: String,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn new(
        code: impl Into<String>,
        severity: Severity,
        file: impl Into<String>,
        line: i64,
        column: i64,
        message: impl Into<String>,
    ) -> Diagnostic {
        let code = code.into();
        let hint = info(&code).map(|c| c.hint.to_string());
        Diagnostic {
            code,
            severity,
            file: file.into(),
            line,
            column,
            length: 0,
            message: message.into(),
            hint,
        }
    }

    /// 从编译期 BuildWarning 转换；级别以实际记录为准，避免把可升级的警告误标为错误。
    pub fn from_warning(w: &crate::runtime::core::model::BuildWarning) -> Diagnostic {
        Diagnostic {
            code: w.code.clone(),
            severity: Severity::from_level(&w.level),
            file: w.file.clone(),
            line: w.line,
            column: w.column,
            length: w.length,
            message: w.text.clone(),
            hint: info(&w.code).map(|c| c.hint.to_string()),
        }
    }

    /// 单行紧凑格式（兼容旧调试面板输出）。
    pub fn render_compact(&self) -> String {
        if self.line > 0 {
            format!(
                "[{}] 第 {} 行第 {} 列（{}）：{}",
                self.code,
                self.line,
                self.column,
                self.severity.label(),
                self.message
            )
        } else if self.file.is_empty() {
            format!(
                "[{}] {}：{}",
                self.code,
                self.severity.label(),
                self.message
            )
        } else {
            format!(
                "[{}] {}（{}）：{}",
                self.code,
                self.severity.label(),
                self.file,
                self.message
            )
        }
    }

    /// 多行格式；带文件与修复提示，供 CLI/LSP 使用。
    pub fn render(&self) -> String {
        let mut out = String::new();
        if !self.file.is_empty() {
            out.push_str(&format!(
                "{}:{}:{}: ",
                self.file,
                self.line.max(1),
                self.column.max(1)
            ));
        }
        out.push_str(&self.render_compact());
        if let Some(hint) = &self.hint {
            if !hint.is_empty() {
                out.push_str("\n  提示：");
                out.push_str(hint);
            }
        }
        out
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.code,
            "severity": self.severity.as_str(),
            "file": self.file,
            "line": self.line,
            "column": self.column,
            "length": self.length,
            "message": self.message,
            "hint": self.hint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_name_finds_close_typo() {
        let names = ["计算", "名字", "全局变量"];
        assert_eq!(nearest_name("记算", names).as_deref(), Some("计算"));
        assert_eq!(nearest_name("名子", names).as_deref(), Some("名字"));
        assert_eq!(nearest_name("完全无关", names), None);
    }

    #[test]
    fn nearest_name_skips_long_distance() {
        assert_eq!(nearest_name("abc", ["abcde"]), None);
        assert_eq!(nearest_name("abc", ["abd"]).as_deref(), Some("abd"));
        assert_eq!(nearest_name("abcd", ["abce"]).as_deref(), Some("abce"));
    }

    #[test]
    fn codes_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in CODES {
            assert!(seen.insert(c.code), "重复诊断码: {}", c.code);
        }
    }

    #[test]
    fn all_code_constants_have_info() {
        for code in code::ALL {
            let info = info(code).unwrap_or_else(|| panic!("诊断码常量 {code} 未登记到 CODES"));
            assert!(!info.title.is_empty());
            assert!(!info.hint.is_empty());
        }
        assert_eq!(
            code::ALL.len(),
            CODES.len(),
            "code::ALL 与 CODES 数量必须一致"
        );
    }

    #[test]
    fn warning_to_diagnostic_keeps_location_and_level() {
        let w = crate::runtime::core::model::BuildWarning::new(
            code::UNDEFINED_VAR,
            "warning",
            "demo.n",
            3,
            7,
            "未定义变量：名字",
        );
        let d = Diagnostic::from_warning(&w);
        assert_eq!(d.severity, Severity::Warning);
        assert_eq!(d.line, 3);
        assert_eq!(d.column, 7);
        assert_eq!(d.code, code::UNDEFINED_VAR);
        assert!(d.render_compact().contains("第 3 行第 7 列"));
        assert!(d.render().contains("提示："));
        assert_eq!(d.to_json()["code"], code::UNDEFINED_VAR);
    }

    #[test]
    fn unknown_code_still_renders() {
        let d = Diagnostic::new("NEB9999", Severity::Error, "x.n", 1, 1, "自定义");
        assert!(d.hint.is_none());
        assert!(d.render_compact().contains("NEB9999"));
    }
}
