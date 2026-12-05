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
    GrammarSpec {
        version: crate::VERSION,
        block_heads: vec![
            head(
                "如果:",
                "如果尾",
                true,
                "如果:条件",
                "判断框（`如果:条件`；裸 `如果:` 恒真；只能用 `如果尾` 闭合，可折叠写 `如果尾xN`）",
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
                "匹配框（分支写 `如果是:值` / `否则`，用 `结束` 闭合）",
            ),
            head(
                "如果是:",
                "",
                true,
                "如果是:值",
                "匹配框的分支（`如果是:值`，多值用 `|` 分隔；裸 `如果是:` 为无条件 / 贯穿分支）",
            ),
            head(
                "循环:",
                "结束",
                true,
                "循环:i=3",
                "次数 / 区间循环（`循环:变量=次数`，变量从 0 递增到 次数-1；可写 `let` / `var` 前缀控制循环变量作用域，用 `结束` 闭合）",
            ),
            head(
                "条件循环:",
                "结束",
                true,
                "条件循环:%x%<3",
                "条件循环（`条件循环:条件`；裸头为无限循环；可写 `let` / `var` 前缀，用 `结束` 闭合）",
            ),
            head(
                "遍历:",
                "结束",
                true,
                "遍历:键,值=%数据%",
                "遍历框（`遍历:键,值=数据`；可写 `let` / `var` 前缀控制键值变量作用域，用 `结束` 闭合）",
            ),
            head(
                "JSON:",
                "结束",
                true,
                "JSON:变量={}",
                "JSON 框（`JSON:变量={}` / `JSON:变量=[]`，用 `结束` 闭合；正文 `键=值` 按文本、`键:=值` 按 JSON 值。`[JSON]` 结构体用 `键:值` / `键::值`，另有 `键:?` / `键:@结构体名` 声明可缺省与嵌套类型）",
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
                "[变量",
                "",
                true,
                "[变量]名",
                "变量函数头（`[变量]名`；读取 `%名%` 且没有同名真实变量时执行正文，输出作为值，仅本库可读）",
            ),
            head(
                "[公开变量",
                "",
                true,
                "[公开变量]名",
                "公开变量函数头（本库可裸名读，引入方写 `%库名.名%`）",
            ),
            head(
                "[变量:",
                "",
                true,
                "[变量:类]名",
                "类成员变量函数头（`%对象.名%` 执行正文，等价只读属性）",
            ),
            head(
                "[装饰器",
                "",
                true,
                "[装饰器]名 参数1",
                "装饰器声明（`[装饰器]名 参数1`；正文输出 true / false，构建期决定目标词条是否注册）",
            ),
            head(
                "[JSON",
                "",
                true,
                "[JSON]用户",
                "JSON 结构体头（正文写 `键:值` / `键::值` 行；不支持参数，`变量:@名称` 复制出可赋值实例）",
            ),
            head(
                "[函数:",
                "",
                true,
                "[函数:类]方法",
                "类方法头（`[函数:类名]名 参数1`；`new` 为构造方法）",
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
                "[类型函数:",
                "",
                true,
                "[类型函数:文本]首字母 参数1",
                "类型函数（`$变量.方法 参数$`，仅本库可见；接收者用 `本值` 读取）",
            ),
            head(
                "[公开类型函数:",
                "",
                true,
                "[公开类型函数:列表]去重 参数1",
                "公开类型函数（`$变量.方法 参数$`，其他库可见）",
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
                "链式赋值段（`#:` 前缀为异步变体，`异步=变量:语句` / `异步=变量:函数名` 返回待执行任务对象；块体写 `异步=变量:[函数]` … `结束`）",
            ),
            head(
                "try=",
                "结束",
                true,
                "try=错:",
                "报错捕获框（`try=变量:`，用 `结束` 闭合）",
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
        ],
        entry_categories: vec![
            "函数",
            "装饰器",
            "公开函数",
            "广播函数",
            "变量",
            "公开变量",
            "JSON",
            "公开JSON",
            "内部",
            "测试",
            "继承",
            "静态",
            "类型函数",
            "公开类型函数",
            "属性",
            "接口",
            "实现",
            "枚举",
            "F",
            "G",
            "L",
        ],
        assign_ops: vec!["+::", "::", ":", "+:", "-:", "*:", "/:"],
        diagnostics: crate::diagnostic::CODES
            .iter()
            .map(|info| Diagnostic {
                code: info.code,
                level: info.severity.as_str(),
                desc: info.title,
            })
            .collect(),
    }
}

/// 语法清单的 JSON 表示（供前端补全 / 格式化 / 文档生成直接消费）。
pub fn spec_json() -> &'static str {
    static JSON: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    JSON.get_or_init(|| serde_json::to_string_pretty(&spec()).unwrap_or_else(|_| "{}".to_string()))
}
