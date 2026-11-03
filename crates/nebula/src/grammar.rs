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
    /// 一行能被解析器识别的样例（用于语法清单与实现的一致性校验）。
    pub sample: &'static str,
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
    sample: &'static str,
    desc: &'static str,
) -> BlockHead {
    BlockHead {
        open,
        close,
        completion,
        sample,
        desc,
    }
}

/// 构造完整语法清单（每次调用新建；调用方按需缓存）。
pub fn spec() -> GrammarSpec {
    use crate::diagnostic::code as c;
    GrammarSpec {
        version: crate::VERSION,
        block_heads: vec![
            head(
                "如果:",
                "如果尾",
                true,
                "如果:条件",
                "判断框（`如果:条件`；裸 `如果:` 恒真；只能用 `如果尾` 闭合；文件末尾可省略）",
            ),
            head(
                "否则如果:",
                "",
                true,
                "否则如果:条件",
                "判断框的否则如果分支（`否则如果:条件`）",
            ),
            head(
                "否则",
                "",
                true,
                "否则",
                "判断框 / 匹配框的否则分支（`否则`）",
            ),
            head(
                "匹配:",
                "结束",
                true,
                "匹配:%值%",
                "匹配框（分支写 `如果:值` / `否则`，用 `结束` 闭合）",
            ),
            head(
                "循环:",
                "结束",
                true,
                "循环:i=3",
                "次数 / 区间循环（`循环:变量=次数`，用 `结束` 闭合）",
            ),
            head(
                "条件循环:",
                "结束",
                true,
                "条件循环:%x%<3",
                "条件循环（`条件循环:条件`；裸头为无限循环，纯标识符为计数变量，用 `结束` 闭合）",
            ),
            head(
                "遍历:",
                "结束",
                true,
                "遍历:键,值=%数据%",
                "遍历框（`遍历:键,值=数据`，用 `结束` 闭合）",
            ),
            head(
                "遍历 并发",
                "结束",
                true,
                "遍历 并发 %数据% 为 项:",
                "并发遍历（`遍历 并发 数据 为 变量:`；输出按输入顺序拼接，用 `结束` 闭合）",
            ),
            head(
                "JSON:",
                "结束",
                true,
                "JSON:变量={}",
                "JSON 框（`JSON:变量={}` / `JSON:变量=[]`，用 `结束` 闭合；`键:=?` 可缺省，`键:=@结构体名` 只在 `[JSON]` 定义里声明字段类型）",
            ),
            head(
                "\"\"\"",
                "\"\"\"",
                true,
                "\"\"\"",
                "文本框（内容做 `%变量%` 插值）",
            ),
            head("'''", "'''", true, "'''", "纯文本框（内容原样）"),
            head(
                "[函数",
                "",
                true,
                "[函数]名 甲",
                "函数头（`[函数]名 参数1 参数2`）",
            ),
            head(
                "[JSON",
                "",
                true,
                "[JSON]用户",
                "JSON 结构体头（正文写 `键=值` 行；不支持参数，`变量:@名称` 复制出可赋值实例）",
            ),
            head(
                "[函数:",
                "",
                true,
                "[函数:类]方法",
                "类方法头（`[函数:类名]名 参数1`；`new` 为构造方法）",
            ),
            head(
                "[成员:",
                "",
                true,
                "[成员:类]生命",
                "类成员头（`[成员:类名]成员名`，下一行缩进为默认值）",
            ),
            head(
                "[私有成员:",
                "",
                true,
                "[私有成员:类]密码",
                "类私有成员头（`[私有成员:类名]成员名`；实例外部不可读写）",
            ),
            head(
                "[私有函数:",
                "",
                true,
                "[私有函数:类]方法",
                "类私有方法头（`[私有函数:类名]方法名`；仅实例内部可调用）",
            ),
            head(
                "[继承:",
                "",
                true,
                "[继承:子类]父类",
                "类继承头（`[继承:子类]父类`）",
            ),
            head(
                "[静态:",
                "",
                true,
                "[静态:类]名字",
                "类静态值（`%类.名字%` 读取，实例不持有）",
            ),
            head(
                "[静态函数:",
                "",
                true,
                "[静态函数:类]方法 参数1",
                "类静态函数（`$类.方法 参数$`，不绑定实例）",
            ),
            head(
                "[属性:",
                "",
                true,
                "[属性:类]生命",
                "属性访问器（正文写 `读` / `写` 块）",
            ),
            head(
                "[接口:",
                "",
                true,
                "[接口:可打印]",
                "接口声明（编译期方法签名契约）",
            ),
            head(
                "[实现:",
                "",
                true,
                "[实现:类]可打印",
                "接口实现声明（`check_dic` 校验方法齐全）",
            ),
            head(
                "[枚举:",
                "",
                true,
                "[枚举:颜色]",
                "枚举声明（正文每个变体一行：`变体` 或 `变体 载荷字段1 载荷字段2`）",
            ),
            head(
                ">>>",
                "<<<",
                false,
                "变量:>>>",
                "链式赋值段（`#:` 前缀为异步变体）",
            ),
            head(
                "try ",
                "结束",
                true,
                "try 错:",
                "报错捕获框（`try 变量:`，用 `结束` 闭合）",
            ),
            head(
                "finally:",
                "结束",
                true,
                "finally:",
                "清理框（紧跟 `try`，用 `结束` 闭合）",
            ),
            head(
                "事务:",
                "结束",
                true,
                "事务: %连接%",
                "事务块（正文正常结束自动提交，报错 / 提前退出自动回滚，用 `结束` 闭合）",
            ),
            head(
                "提交:",
                "结束",
                true,
                "提交:",
                "事务块提交成功后执行的分支（用 `结束` 闭合）",
            ),
            head(
                "回滚 ",
                "结束",
                true,
                "回滚 错:",
                "事务块正文报错时执行的分支（变量收到错误对象，用 `结束` 闭合）",
            ),
            head(
                "并发:",
                "结束",
                true,
                "并发:",
                "结构化并发块（默认快速失败，用 `结束` 闭合）",
            ),
            head(
                "并发 快速失败:",
                "结束",
                true,
                "并发 快速失败:",
                "并发块：任一单元失败即取消其余单元（用 `结束` 闭合）",
            ),
            head(
                "并发 全部:",
                "结束",
                true,
                "并发 全部:",
                "并发块：跑完所有单元再汇总错误（用 `结束` 闭合）",
            ),
        ],
        entry_categories: vec![
            "函数",
            "公开函数",
            "私有函数",
            "广播函数",
            "JSON",
            "公开JSON",
            "内部",
            "测试",
            "new",
            "成员",
            "私有成员",
            "继承",
            "静态",
            "静态函数",
            "属性",
            "接口",
            "实现",
            "枚举",
            "F",
            "G",
            "L",
        ],
        assign_ops: vec!["+::", "::", ":", "+:", "-:", "*:", "/:"],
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
                desc: "函数头只允许空格分隔的命名参数",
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
