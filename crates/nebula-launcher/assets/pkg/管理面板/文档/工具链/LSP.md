# 语言服务器（nebula-cli lsp）

最小可用语言服务器，在标准输入输出上用 LSP JSON-RPC 2.0 帧通信；实现位于 `crates/nebula/src/lsp.rs`。

```bash
nebula-cli lsp
```

只向 stdout 写 LSP 帧、不打印日志；调试信息写 stderr，stdout 混入普通文本会被判协议错误。

## 能力

| 能力 | LSP 方法 |
| --- | --- |
| 打开/关闭/保存/编辑同步 | didOpen、didClose、didSave、didChange（全量，change = 1） |
| 诊断 | publishDiagnostics（打开 / 修改 / 保存推送，关闭清空） |
| 补全 | completion（触发字符 `$` `%` `.` 空格） |
| 悬停 | hover（内置函数签名、本地词条、关键字） |
| 定义 | definition（当前文档的函数 / 类方法 / 词条） |
| 引用 | references（当前文档同名 token，含定义行） |
| 重命名 | prepareRename、rename（按词边界替换，返回 WorkspaceEdit） |
| 工作区符号 | workspace/symbol（已打开文档词条，query 过滤） |
| 签名帮助 | signatureHelp（`$...$` 内参数规则） |
| 文档符号 | documentSymbol（函数、类、类方法、成员） |
| 格式化 | formatting（单个覆盖全文的 TextEdit） |

```text
初始化声明：全量同步（change = 1）/ save.includeText / openClose
completion 触发字符 ["$", "%", ".", " "]；signatureHelp 触发字符 ["$", " "]
hover / definition / references / documentSymbol / documentFormatting / rename 的 prepareProvider / workspaceSymbol = true
```

## 诊断

复用 `crate::runner::check_dic`，与 CLI / 面板同一套 `NEB0011` / `NEB0015` / `NEB0016` 规则。

- 行列 1 基 → LSP 0 基，列按 UTF-16 code unit 计；severity error → 1、warning → 2，code 用诊断码，source 为 `nebula`
- 空文档或超过 1 MiB 跳过；解析整体失败给一条 error；推送式，无 pull diagnostics

## 补全

按当前行前缀过滤：关键字 / 块头（`如果:`、`否则如果:`、`否则`、`匹配:`、`循环:`、`条件循环:`、`遍历:`、`try`、`finally`、`引入`、`函数`、`类`、`返回`）、全部内置函数、当前文档函数与类方法（标签 `类.方法`）、`let`/`var`/`const` 与 `%变量%` 的名字。

每项带 `label`、`kind`、`detail`、`insertText`、`sortText`；不读 `$引入` 的库文件。

## 悬停、定义、引用、重命名、符号

- 悬停：本地词条签名 + 行号 → 内置函数参数规则 → 关键字说明
- 定义：只解析当前文档，支持 `类.方法`
- 引用：当前文档所有位置（含定义行），无 `includeDeclaration` 过滤
- 重命名：按词边界替换（`辅助` 不命中 `辅助工具`），新名字须为非数字开头的字母 / 数字 / 下划线（含中文）
- 工作区符号：已打开文档的词条头，类方法 `类.方法` + `containerName`，query 子串不区分大小写
- 签名帮助：`$...$` 内取首个 token；本地词条 `[类别]名字 参数`，内置函数 `$名字 参数规则$`，找不到返回 `null`
- 文档符号：普通函数 kind=12、类方法 6、成员 8

## 格式化

复用 `nebula-cli fmt` 的 `format_dic` / `format_web_dic`（`.wn` 走网页词库格式化），返回覆盖全文的 `TextEdit`，不写磁盘。

## 限制

- 只索引已打开文档，不跨文件 / 跨库；`$引入` 的库函数不参与补全、定义、引用、重命名
- 无语义高亮、code action、文档链接；无增量缓存，每次 `didChange` 重解析全文
- 引用含定义行、不分读写；重命名按纯文本词边界替换（字符串 / 注释内也换）
- 格式化不读 `.editorconfig`，缩进固定 4 空格
- 不是 VS Code 扩展：`vscode-nebula` 只有语法高亮与格式化，需通用 LSP 客户端接入

## 编辑器接入

```text
nebula-cli lsp        // 语言 id：nebula；后缀：.n / .wn
```

工作目录建议设为词库根目录（当前不依赖 cwd，后续跨文件索引会使用）。

## 测试

```bash
CARGO_TARGET_DIR=target-check cargo test -p nebula --test lsp -- --test-threads=1
```

覆盖初始化能力、诊断、补全与悬停、定义 / 引用 / 重命名、工作区符号、签名帮助、文档符号、格式化。
