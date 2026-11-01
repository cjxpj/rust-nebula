# 语言服务器（nebula-cli lsp）

Nebula 自带一个最小可用的语言服务器，通过标准输入输出使用 LSP（Language Server Protocol）的 JSON-RPC 2.0 帧通信。实现位于 crates/nebula/src/lsp.rs，CLI 入口为：

~~~bash
nebula-cli lsp
~~~

服务启动后只向 stdout 写 LSP 帧，不打印日志；调试信息请写到 stderr。stdout 一旦混入普通文本，编辑器会判定协议错误。

## 支持的能力

| 能力 | LSP 方法 | 说明 |
| --- | --- | --- |
| 打开/关闭/保存同步 | textDocument/didOpen、didClose、didSave | 全量同步（change = 1） |
| 编辑同步 | textDocument/didChange | 每次变更发送完整文本 |
| 诊断 | textDocument/publishDiagnostics | 打开、修改、保存时推送；关闭时清空 |
| 补全 | textDocument/completion | 触发字符：$ % . 空格 |
| 悬停 | textDocument/hover | 内置函数签名、本地词条、关键字说明 |
| 跳转定义 | textDocument/definition | 当前文档内的函数/类方法/词条 |
| 查找引用 | textDocument/references | 当前文档内所有同名 token（包含定义行） |
| 重命名 | textDocument/prepareRename、textDocument/rename | 当前文档内按词边界替换同名标识符，返回 WorkspaceEdit |
| 工作区符号 | workspace/symbol | 扫描所有已打开文档的词条，支持 query 过滤 |
| 签名帮助 | textDocument/signatureHelp | `$...$` 内显示本地词条或内置函数的参数规则 |
| 文档符号 | textDocument/documentSymbol | 函数、类、类方法、成员 |
| 格式化 | textDocument/formatting | 返回覆盖全文的单个 TextEdit |

初始化响应声明：

- textDocumentSync.openClose = true
- textDocumentSync.change = 1（全量）
- textDocumentSync.save.includeText = true
- completionProvider.triggerCharacters = ["$", "%", ".", " "]
- hoverProvider / definitionProvider / referencesProvider / documentSymbolProvider / documentFormattingProvider = true
- renameProvider.prepareProvider = true / workspaceSymbolProvider = true
- signatureHelpProvider.triggerCharacters = ["$", " "]

## 诊断

诊断复用引擎的编译期检查 crate::runner::check_dic，因此和 CLI/面板看到的是同一套 NEB0011、NEB0015、NEB0016 等规则。

- BuildWarning 的行列从 1 基转换为 LSP 的 0 基；列按 UTF-16 code unit 计算（中文、emoji 不会错位）。
- severity：error → 1，warning → 2；code 使用诊断码（如 NEB0011）；source 为 nebula。
- 文档为空或超过 1 MiB 时跳过诊断，避免大文件卡住编辑器；解析整体失败时给出一条 error 诊断。
- 诊断是推送式（publishDiagnostics），没有实现 pull diagnostics。

## 补全

补全按当前光标所在行的前缀过滤，来源包括：

- 关键字/块头：如果:、否则如果:、否则、匹配:、循环:、条件循环:、遍历:、try、finally、引入、函数、类、返回。
- 全部内置函数（来自 crate::funcs）。
- 当前文档内的函数与类方法；类方法标签为 类.方法。
- 当前文档内 let/var/const 声明和 %变量% 出现过的变量名。

每条补全项带 label、kind、detail、insertText、sortText。补全只基于当前文档，不读取 $引入 的库文件。

## 悬停、定义、引用、重命名、符号

- 悬停：先找本地词条定义（显示签名与「定义于第 N 行」），再找内置函数（显示参数规则），最后找关键字说明。
- 定义：只解析当前文档；支持 类.方法 形式的 token。
- 引用：扫描当前文档所有出现位置，包含定义行；没有实现 includeDeclaration 过滤。
- 重命名：`prepareRename` 返回光标处的标识符占位；`rename` 在当前文档内按词边界替换同名标识符（不会把 `辅助` 命中到 `辅助工具` 里）。新名字必须是非数字开头的字母/数字/下划线（含中文），否则不产生编辑。
- 工作区符号：扫描所有已打开文档的词条头；类方法名为 `类.方法`，并带 `containerName`。query 按名称子串过滤（不区分大小写）。
- 签名帮助：光标位于 `$...$` 内时，取第一个 token 作为名称；本地词条显示 `[类别]名字 参数`，内置函数显示 `$名字 参数规则$`，找不到时返回 `null`。
- 文档符号：按词条头解析；普通函数 kind=12、类方法 kind=6、成员 kind=8。类声明当前也按普通函数类符号处理（kind=12）。

## 格式化

格式化复用 nebula-cli fmt 的 format_dic / format_web_dic：.wn 走网页词库格式化，其余走词库格式化。返回一个覆盖整个文档的 TextEdit，由编辑器应用；服务本身不写磁盘。

## 限制（当前最小闭环）

- 只索引已打开的文档，不做跨文件/跨库索引；$引入 的库函数不会出现在补全、定义、引用、重命名里。
- 工作区符号同样只覆盖已打开文档，不是磁盘级索引。
- 不支持语义高亮、code action、文档链接。
- 没有增量解析缓存；每次 didChange 重新解析全文。
- 引用包含定义行，且不区分读写；重命名按纯文本词边界替换，不区分字符串/注释里的同名文本。
- 格式化不读取 .editorconfig，缩进固定 4 空格。
- 不是 VS Code 扩展：vscode-nebula 目前只有语法高亮和格式化命令，需要通用 LSP 客户端把 nebula-cli lsp 接进来。

## 编辑器接入

以支持通用 LSP 客户端的编辑器为例，语言 id 用 nebula，文件后缀 .n / .wn，启动命令：

~~~text
nebula-cli lsp
~~~

工作目录建议设为词库根目录；服务器当前不依赖 cwd，但后续跨文件索引会使用它。

## 测试

~~~bash
CARGO_TARGET_DIR=target-check cargo test -p nebula --test lsp -- --test-threads=1
~~~

集成测试覆盖：初始化能力、打开诊断、修改后清空诊断、内置/本地补全、内置/本地悬停、定义与引用、重命名（含非法新名字）、工作区符号过滤、签名帮助、文档符号、格式化返回全文编辑。
