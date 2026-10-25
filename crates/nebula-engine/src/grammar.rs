//! 机器可读的语法清单（工具链单一来源）。
//!
//! `docs/nebula.ebnf` 是给人看的形式语法，本模块是它的**机器可读镜像**：
//! 块头字面量、词条类别、赋值算子与诊断码集中在这里输出，编辑器补全 / 格式化 /
//! 文档生成都消费同一份数据，避免前端与解析器各自维护关键字表而漂移。
//!
//! 一致性由 `tests/grammar_spec.rs` 保证：
//! - 每个块头字面量必须出现在 `docs/nebula.ebnf`；
//! - 每个诊断码必须出现在 `docs/semantics.md`；
//! - 标记为 `completion` 的块头必须出现在前端补全表 `frontend/src/monacoNebula.js`。

use serde::Serialize;

/// 完整语法清单。
#[derive(Debug, Clone, Serialize)]
pub struct GrammarSpec {
    /// 词库语言版本（与引擎公开发布同步）。
    pub version: &'static str,
    /// 块头 / 段标记。
    pub block_heads: Vec<BlockHead>,
    /// `[...]` 词条类别（含缩写别名）。
    pub entry_categories: Vec<&'static str>,
    /// 赋值算子（按最长匹配优先书写）。
    pub assign_ops: Vec<&'static str>,
    /// 稳定诊断码。
    pub diagnostics: Vec<Diagnostic>,
}

/// 一个块头 / 段标记。
#[derive(Debug, Clone, Serialize)]
pub struct BlockHead {
    /// 源码里的开启字面量（缩进写法的末尾含空格）。
    pub open: &'static str,
    /// 旧配对写法的关闭行；缩进写法为空串。
    pub close: &'static str,
    /// 是否出现在编辑器补全表。
    pub completion: bool,
    /// 一句话说明。
    pub desc: &'static str,
}

/// 一个诊断码。
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub level: &'static str,
    pub desc: &'static str,
}

const fn head(
    open: &'static str,
    close: &'static str,
    completion: bool,
    desc: &'static str,
) -> BlockHead {
    BlockHead {
        open,
        close,
        completion,
        desc,
    }
}

/// 构造完整语法清单（每次调用新建；调用方按需缓存）。
pub fn spec() -> GrammarSpec {
    use crate::diagnostic::code as c;
    GrammarSpec {
        version: crate::VERSION,
        block_heads: vec![
            // 判断
            head("如果:", "", true, "判断框（`如果:条件`；裸 `如果:` 恒真）"),
            head("如果 ", "", true, "判断框的兼容写法（`如果 条件:`）"),
            head(
                "否则如果:",
                "",
                true,
                "判断框的否则如果分支（`否则如果:条件`）",
            ),
            head(
                "否则如果 ",
                "",
                true,
                "否则如果分支的兼容写法（`否则如果 条件:`）",
            ),
            head("否则:", "", true, "判断框的否则分支"),
            // 匹配
            head(
                "匹配:",
                "",
                true,
                "匹配框（缩进分支，分支写 `如果:值` / `否则`）",
            ),
            // 循环
            head("循环 ", "", true, "次数 / 区间循环（`循环 变量=次数:`）"),
            head(
                "条件循环:",
                "",
                true,
                "条件循环（`条件循环:条件`；裸头为无限循环，纯标识符为计数变量）",
            ),
            head(
                "条件循环 ",
                "",
                true,
                "条件循环的兼容写法（`条件循环 条件:`）",
            ),
            head(
                "死循环:",
                "",
                true,
                "无限循环的旧写法（`条件循环:` 的兼容别名）",
            ),
            head(
                "死循环 ",
                "",
                true,
                "条件循环的旧写法（`条件循环 条件:` 的兼容别名）",
            ),
            head("遍历 ", "", true, "遍历框（`遍历 键,值=数据:`）"),
            head("遍历:", "", true, "遍历框的冒号写法（`遍历:键,值=数据`）"),
            // JSON
            head(
                "JSON:",
                "",
                true,
                "JSON 框（`JSON:变量={}` / `JSON:变量=[]`）",
            ),
            head("JSON>{", "}", false, "JSON 对象字面量框"),
            head("JSON>[", "]", false, "JSON 数组字面量框"),
            // 文本
            head("\"\"\"", "\"\"\"", true, "文本框（内容做 `%变量%` 插值）"),
            head("'''", "'''", true, "纯文本框（内容原样）"),
            // 函数 / 链式
            head("[函数", "", true, "函数头（`[函数]名(参数)`）"),
            head(">>>", "<<<", false, "链式赋值段（`#:` 前缀为异步变体）"),
            // 测试
            head("try ", "", true, "报错捕获框（`try 变量:`）"),
            // 原始段
            head("#{", "}#", false, "原始多行段"),
        ],
        entry_categories: vec!["函数", "公开函数", "私有函数", "内部", "new", "F", "G", "L"],
        assign_ops: vec![":$:", ":%:", "::", ":", "+:", "-:", "*:", "/:"],
        diagnostics: vec![
            Diagnostic {
                code: c::HEADER_ENTRY_DEF,
                level: "warning",
                desc: "词条定义写在头部，会被并入头部中间件",
            },
            Diagnostic {
                code: c::TEXTBOX_JSON,
                level: "warning",
                desc: "文本框内容是合法 JSON，建议改用 JSON 框",
            },
            Diagnostic {
                code: c::LOOP_COUNT_REQUIRED,
                level: "error",
                desc: "循环头缺少 `=` 次数",
            },
            Diagnostic {
                code: c::UNCLOSED_DOLLAR,
                level: "error",
                desc: "`$...$` 未闭合",
            },
            Diagnostic {
                code: c::RESOURCE_LOAD_FAILED,
                level: "error",
                desc: "资源加载失败",
            },
            Diagnostic {
                code: c::IMPORT_FAILED,
                level: "error",
                desc: "引入失败",
            },
            Diagnostic {
                code: c::LIB_PRIVATE_CONFLICT,
                level: "warning",
                desc: "库私有函数与本词库同名冲突",
            },
            Diagnostic {
                code: c::IMPORT_WARNING,
                level: "warning",
                desc: "引入链警告",
            },
            Diagnostic {
                code: c::IMPORT_ERROR,
                level: "error",
                desc: "引入链错误",
            },
            Diagnostic {
                code: c::INDENT_IF_INDENT,
                level: "error",
                desc: "缩进不符合 Python 式规则",
            },
            Diagnostic {
                code: c::UNDEFINED_VAR,
                level: "warning",
                desc: "读取了从未声明 / 赋值的变量",
            },
            Diagnostic {
                code: c::UNDEFINED_FUNC,
                level: "warning",
                desc: "调用了不存在的函数",
            },
            Diagnostic {
                code: c::INVALID_FUNC_PARAM,
                level: "error",
                desc: "函数头括号内只允许命名参数",
            },
            Diagnostic {
                code: c::UNUSED_VAR,
                level: "warning",
                desc: "变量只赋值、从未被引用",
            },
            Diagnostic {
                code: c::REGEX_CHAR_CLASS,
                level: "warning",
                desc: "方括号像个正则字符类，却会被当作算术求值",
            },
            Diagnostic {
                code: c::TOO_MANY_ARGS,
                level: "warning",
                desc: "调用实参个数超过函数声明上限",
            },
        ],
    }
}

/// 语法清单的 JSON 表示（供前端补全 / 格式化 / 文档生成直接消费）。
///
/// 首次调用后缓存：清单是编译期常量，无需每次重新构造与序列化。
pub fn spec_json() -> &'static str {
    static JSON: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    JSON.get_or_init(|| serde_json::to_string_pretty(&spec()).unwrap_or_else(|_| "{}".to_string()))
}
