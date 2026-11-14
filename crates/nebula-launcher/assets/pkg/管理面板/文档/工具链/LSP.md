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
| 悬停 | hover（内置函数签名、本地词条、关键字、变量类型静态预测） |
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

按当前行前缀过滤：关键字 / 块头（`如果:`、`否则如果:`、`否则`、`匹配:`、`如果是:`、`循环:`、`条件循环:`、`遍历:`、`try`、`finally`、`引入`、`函数`、`类`、`返回`）、全部内置函数、当前文档函数与类方法（标签 `类.方法`）、`let`/`var`/`const` 与 `%变量%` 的名字。

每项带 `label`、`kind`、`detail`、`insertText`、`sortText`；不读 `$引入` 的库文件。

## 悬停、定义、引用、重命名、符号

- 悬停：本地词条签名 + 行号 → 内置函数参数规则 → 关键字说明 → 变量类型静态预测（`%变量%`、赋值目标、`$变量.方法$` 接收者；推断不出显示「任意」）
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
- 服务端无语义高亮 / code action / 文档链接；无增量缓存，每次 `didChange` 重解析全文
- 引用含定义行、不分读写；重命名按纯文本词边界替换（字符串 / 注释内也换）
- 格式化不读 `.editorconfig`，按源码已有缩进统一成 4 空格
- `formatting` 请求必须带 `position`（服务端复用了 `doc_position`），否则静默返回空数组
- 服务端不提供 code action；快速修复（格式化 / 忽略诊断码）由 VS Code 插件侧提供

## 编辑器接入

```text
nebula-cli lsp        // 语言 id：nebula；后缀：.n / .wn
```

工作目录建议设为词库根目录（当前不依赖 cwd，后续跨文件索引会使用）。

## VS Code 插件（vscode-nebula）

插件自带零依赖 LSP 客户端，直接启动 `nebula-cli lsp`，无需额外安装 npm 包或通用 LSP 客户端：

| 来源 | 能力 |
| --- | --- |
| TextMate 语法 | `.n` 词条头 / 块结构 / 赋值 / `$调用$` / `%插值%` / 文本框 / 指令高亮；`.wn` 的 `<?n ?>`、`<script type="nebula">`、`{{.键}}` 嵌入高亮 |
| 服务端 | 预编译诊断、补全、悬停、定义、引用、重命名、文档 / 工作区符号、签名帮助、格式化 |
| 插件侧 | 诊断去重、按码表补标题与处理建议、环境类 `NEB*` 过滤 / 降级、忽略诊断码、快速修复、「问题」面板展示 |
| 命令兜底 | `nebula-cli lint --json`、`nebula-host -check`、`nebula-cli fmt` / `nebula-host -format`；LSP 不可用时仍可检查与格式化 |
| 断点调试 | 调试类型 `nebula` → `nebula-cli dap --stdio`，提供断点 / 单步 / 栈帧 / 变量视图；与 LSP 是两条独立链路 |

- 二进制查找顺序：设置 `nebula.cliPath` / `nebula.hostPath` → 工作区 `target/{release,debug}`、`dist/*` → PATH。
  `dist/nebula.exe` 是启动器，**不认** `-check` / `-format`，插件不会误用它。
- 命令：`Nebula: 重启语言服务器`、`格式化当前词库`、`检查当前词库（lint）`、`预编译检测当前词库（-check）`、`查看语言服务器日志`。
- 格式化走 VS Code 的格式化 provider，`Shift+Alt+F` 与 `editor.formatOnSave` 均可直接用。
- 校验：`node vscode-nebula/test/smoke.js`（静态清单 / 诊断归一化 / 扩展激活模拟 / 真实 LSP 端到端）。
- 诊断码说明由 `vscode-nebula/tools/sync-codes.js` 从 `crates/nebula/src/diagnostic.rs` 生成，引擎新增码后跑 `npm run sync:codes`。

## 测试

```bash
CARGO_TARGET_DIR=target-check cargo test -p nebula --test lsp -- --test-threads=1
```

覆盖初始化能力、诊断、补全与悬停、定义 / 引用 / 重命名、工作区符号、签名帮助、文档符号、格式化。
