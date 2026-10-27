use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct GrammarSpec {
    pub version: &'static str,
    pub block_heads: Vec<BlockHead>,
    pub entry_categories: Vec<&'static str>,
    pub assign_ops: Vec<&'static str>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockHead {
    pub open: &'static str,
    pub close: &'static str,
    pub completion: bool,
    pub desc: &'static str,
}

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
            head("如果:", "", true, "判断框（`如果:条件`；裸 `如果:` 恒真）"),
            head(
                "否则如果:",
                "",
                true,
                "判断框的否则如果分支（`否则如果:条件`）",
            ),
            head("否则:", "", true, "判断框的否则分支"),
            head(
                "匹配:",
                "",
                true,
                "匹配框（缩进分支，分支写 `如果:值` / `否则`）",
            ),
            head("循环:", "", true, "次数 / 区间循环（`循环:变量=次数`）"),
            head(
                "条件循环:",
                "",
                true,
                "条件循环（`条件循环:条件`；裸头为无限循环，纯标识符为计数变量）",
            ),
            head("遍历:", "", true, "遍历框（`遍历:键,值=数据`）"),
            head(
                "JSON:",
                "",
                true,
                "JSON 框（`JSON:变量={}` / `JSON:变量=[]`）",
            ),
            head("\"\"\"", "\"\"\"", true, "文本框（内容做 `%变量%` 插值）"),
            head("'''", "'''", true, "纯文本框（内容原样）"),
            head("[函数", "", true, "函数头（`[函数]名(参数)`）"),
            head(
                "[函数:",
                "",
                true,
                "类方法头（`[函数:类名]名(参数)`；`new` 为构造方法）",
            ),
            head(
                "[成员:",
                "",
                true,
                "类成员头（`[成员:类名]成员名`，下一行缩进为默认值）",
            ),
            head(
                "[私有成员:",
                "",
                true,
                "类私有成员头（`[私有成员:类名]成员名`；实例外部不可读写）",
            ),
            head(
                "[私有函数:",
                "",
                true,
                "类私有方法头（`[私有函数:类名]方法名`；仅实例内部可调用）",
            ),
            head("[继承:", "", true, "类继承头（`[继承:子类]父类`）"),
            head(">>>", "<<<", false, "链式赋值段（`#:` 前缀为异步变体）"),
            head("try ", "", true, "报错捕获框（`try 变量:`）"),
        ],
        entry_categories: vec![
            "函数",
            "公开函数",
            "私有函数",
            "广播函数",
            "内部",
            "测试",
            "new",
            "成员",
            "私有成员",
            "继承",
            "F",
            "G",
            "L",
        ],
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
            Diagnostic {
                code: c::NESTED_CALL,
                level: "error",
                desc: "`$...$` 不能嵌套在 `[...]` 中",
            },
            Diagnostic {
                code: c::LEGACY_SYNTAX,
                level: "error",
                desc: "旧块语法已移除，只保留 Nebula2 缩进写法",
            },
        ],
    }
}

/// 语法清单的 JSON 表示（供前端补全 / 格式化 / 文档生成直接消费）。
pub fn spec_json() -> &'static str {
    static JSON: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    JSON.get_or_init(|| serde_json::to_string_pretty(&spec()).unwrap_or_else(|_| "{}".to_string()))
}
